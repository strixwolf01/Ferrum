// SPDX-License-Identifier: GPL-2.0-or-later

//! Non-recursive single-core `TaskLock<T>` (`WP06-03`) and `IrqLock<T>` (`WP06-04`).
//!
//! Both lock types use non-spinning `compare_exchange` (`Acquire`/`Release`),
//! `!Send` RAII guards, and global `LockRank` validation.

use core::cell::UnsafeCell;
use core::marker::PhantomData;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicBool, Ordering};

use super::preempt::{preempt_disable, preempt_enable};
use super::rank::LockRank;
use super::{SyncError, restore_local_if, save_and_disable_local_if, with_cpu_sync};

/// Non-recursive preemption-disabled lock for schedulable Kernel contexts (`WP06-03`).
///
/// Hard IRQ, NMI, and Fatal contexts are rejected.
pub struct TaskLock<T> {
    locked: AtomicBool,
    rank: LockRank,
    data: UnsafeCell<T>,
}

// SAFETY: Exclusive mutable access to `data` is enforced by `locked` (`Acquire`/`Release`),
// preemption disable, task-context gating, and `!Send` `TaskLockGuard` lifetimes.
unsafe impl<T: Send> Sync for TaskLock<T> {}

impl<T> TaskLock<T> {
    pub const fn new(rank: LockRank, data: T) -> Self {
        Self {
            locked: AtomicBool::new(false),
            rank,
            data: UnsafeCell::new(data),
        }
    }

    pub const fn rank(&self) -> LockRank {
        self.rank
    }

    pub fn is_locked(&self) -> bool {
        self.locked.load(Ordering::Acquire)
    }

    /// Acquires exclusive ownership without spinning.
    ///
    /// Restores preemption state cleanly on any error.
    pub fn try_lock(&self) -> Result<TaskLockGuard<'_, T>, SyncError> {
        let (in_nmi_fatal, in_irq) =
            with_cpu_sync(|cpu| (cpu.in_nmi_or_fatal(), cpu.in_hard_irq()));
        if in_nmi_fatal {
            return Err(SyncError::ForbiddenInNmiOrFatal);
        }
        if in_irq {
            return Err(SyncError::ForbiddenInHardIrq);
        }

        preempt_disable()?;
        let was_if = save_and_disable_local_if();
        if self
            .locked
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            restore_local_if(was_if);
            let _ = preempt_enable();
            return Err(SyncError::BusyOrRecursive);
        }

        let lock_ptr = (self as *const Self) as usize;
        if let Err(e) = with_cpu_sync(|cpu| cpu.locks.acquire(self.rank, lock_ptr)) {
            self.locked.store(false, Ordering::Release);
            restore_local_if(was_if);
            let _ = preempt_enable();
            return Err(e);
        }
        restore_local_if(was_if);

        Ok(TaskLockGuard {
            lock: self,
            _not_send: PhantomData,
        })
    }
}

/// RAII guard for [`TaskLock<T>`]. Releases ownership and restores preemption on drop.
pub struct TaskLockGuard<'a, T> {
    lock: &'a TaskLock<T>,
    _not_send: PhantomData<*mut ()>,
}

impl<T> Deref for TaskLockGuard<'_, T> {
    type Target = T;

    fn deref(&self) -> &Self::Target {
        // SAFETY: `TaskLockGuard` holds exclusive access to `self.lock.data`.
        unsafe { &*self.lock.data.get() }
    }
}

impl<T> DerefMut for TaskLockGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        // SAFETY: `TaskLockGuard` holds exclusive access to `self.lock.data`.
        unsafe { &mut *self.lock.data.get() }
    }
}

impl<T> Drop for TaskLockGuard<'_, T> {
    fn drop(&mut self) {
        let lock_ptr = (self.lock as *const TaskLock<T>) as usize;
        let was_if = save_and_disable_local_if();
        let _ = with_cpu_sync(|cpu| cpu.locks.release(lock_ptr));
        self.lock.locked.store(false, Ordering::Release);
        restore_local_if(was_if);
        let _ = preempt_enable();
    }
}

/// Non-recursive IRQ-safe lock for state shared with hard interrupt handlers (`WP06-04`).
///
/// Saves and disables local maskable interrupts (`IF`) on acquisition and restores
/// the exact prior `IF` on error or drop. **Not NMI-safe** (`cli` does not mask NMI).
pub struct IrqLock<T> {
    locked: AtomicBool,
    rank: LockRank,
    data: UnsafeCell<T>,
}

// SAFETY: Exclusive mutable access to `data` is enforced by `locked` (`Acquire`/`Release`),
// local interrupt disable (`IF=0`), NMI/Fatal gating, and `!Send` `IrqLockGuard` lifetimes.
unsafe impl<T: Send> Sync for IrqLock<T> {}

impl<T> IrqLock<T> {
    pub const fn new(rank: LockRank, data: T) -> Self {
        Self {
            locked: AtomicBool::new(false),
            rank,
            data: UnsafeCell::new(data),
        }
    }

    pub const fn rank(&self) -> LockRank {
        self.rank
    }

    pub fn is_locked(&self) -> bool {
        self.locked.load(Ordering::Acquire)
    }

    /// Acquires exclusive ownership with local interrupts disabled (`IF=0`).
    ///
    /// Tracks `IrqLock` nesting in `CpuSyncState` so `IF` remains disabled until
    /// the last `IrqLockGuard` is dropped (even under non-LIFO drop order) and
    /// restores the exact saved `IF` on any error.
    pub fn try_lock(&self) -> Result<IrqLockGuard<'_, T>, SyncError> {
        if with_cpu_sync(|cpu| cpu.in_nmi_or_fatal()) {
            return Err(SyncError::ForbiddenInNmiOrFatal);
        }

        with_cpu_sync(|cpu| cpu.enter_irq_lock())?;
        if self
            .locked
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            with_cpu_sync(|cpu| cpu.exit_irq_lock());
            return Err(SyncError::BusyOrRecursive);
        }

        let lock_ptr = (self as *const Self) as usize;
        if let Err(e) = with_cpu_sync(|cpu| cpu.locks.acquire(self.rank, lock_ptr)) {
            self.locked.store(false, Ordering::Release);
            with_cpu_sync(|cpu| cpu.exit_irq_lock());
            return Err(e);
        }

        Ok(IrqLockGuard {
            lock: self,
            _not_send: PhantomData,
        })
    }
}

/// RAII guard for [`IrqLock<T>`]. Releases ownership and restores exact prior `IF`
/// when the outermost active `IrqLock` exits.
pub struct IrqLockGuard<'a, T> {
    lock: &'a IrqLock<T>,
    _not_send: PhantomData<*mut ()>,
}

impl<T> Deref for IrqLockGuard<'_, T> {
    type Target = T;

    fn deref(&self) -> &Self::Target {
        // SAFETY: `IrqLockGuard` holds exclusive access to `self.lock.data`.
        unsafe { &*self.lock.data.get() }
    }
}

impl<T> DerefMut for IrqLockGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        // SAFETY: `IrqLockGuard` holds exclusive access to `self.lock.data`.
        unsafe { &mut *self.lock.data.get() }
    }
}

impl<T> Drop for IrqLockGuard<'_, T> {
    fn drop(&mut self) {
        let lock_ptr = (self.lock as *const IrqLock<T>) as usize;
        let _ = with_cpu_sync(|cpu| cpu.locks.release(lock_ptr));
        self.lock.locked.store(false, Ordering::Release);
        with_cpu_sync(|cpu| cpu.exit_irq_lock());
    }
}
