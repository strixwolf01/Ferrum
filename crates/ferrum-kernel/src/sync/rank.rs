// SPDX-License-Identifier: GPL-2.0-or-later

//! Global lock-rank ordering and Debug lockdep validation (`WP06-06`).
//!
//! Acquisition order is strictly increasing:
//! `VMM (10) -> PMM (20) -> PROCESS (25) -> DOMAIN_MGR (28) -> WAIT_QUEUE (30) -> TRANSFER_COORD (35) -> CAP_DOMAIN (40) -> REVOCATION (50) -> IPC_CHANNEL (52) -> IPC_RECOVERY (53) -> THREAD (55) -> SCHEDULER (60) -> CONSOLE_CONTROL (62) -> CONSOLE_SERIAL_TX (63) -> CONSOLE_SERIAL_RX (64) -> CONSOLE_GOP (65)`.
//! Debug builds validate rank ordering and non-recursion in fixed-capacity storage;
//! Release builds track only an `active_locks` counter.

#[cfg(debug_assertions)]
use core::cell::UnsafeCell;
#[cfg(debug_assertions)]
use core::sync::atomic::AtomicBool;
use core::sync::atomic::{AtomicU16, Ordering};

use super::SyncError;

/// Maximum simultaneously held ordinary locks tracked in Debug builds.
pub const MAX_HELD_LOCKS: usize = 8;

/// Numeric acquisition rank (`WP06-06`). Lower ranks must be acquired before higher ranks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct LockRank(pub u8);

impl LockRank {
    pub const VMM: Self = Self(10);
    pub const PMM: Self = Self(20);
    pub const PROCESS: Self = Self(25);
    pub const DOMAIN_MGR: Self = Self(28);
    pub const WAIT_QUEUE: Self = Self(30);
    pub const TRANSFER_COORD: Self = Self(35);
    pub const CAP_DOMAIN: Self = Self(40);
    pub const REVOCATION: Self = Self(50);
    pub const IPC_CHANNEL: Self = Self(52);
    pub const IPC_RECOVERY: Self = Self(53);
    pub const THREAD: Self = Self(55);
    pub const SCHEDULER: Self = Self(60);
    pub const CONSOLE_CONTROL: Self = Self(62);
    pub const CONSOLE_SERIAL_TX: Self = Self(63);
    pub const CONSOLE_SERIAL_RX: Self = Self(64);
    pub const CONSOLE_GOP: Self = Self(65);

    pub const fn new(rank: u8) -> Self {
        Self(rank)
    }

    pub const fn raw(self) -> u8 {
        self.0
    }
}

#[cfg(debug_assertions)]
#[derive(Clone, Copy)]
struct HeldLock {
    rank: LockRank,
    lock_ptr: usize,
}

#[cfg(debug_assertions)]
impl HeldLock {
    const fn empty() -> Self {
        Self {
            rank: LockRank(0),
            lock_ptr: 0,
        }
    }
}

#[cfg(debug_assertions)]
struct DebugLockStack {
    entries: [HeldLock; MAX_HELD_LOCKS],
    len: usize,
}

#[cfg(debug_assertions)]
impl DebugLockStack {
    const fn new() -> Self {
        Self {
            entries: [HeldLock::empty(); MAX_HELD_LOCKS],
            len: 0,
        }
    }

    fn push(&mut self, rank: LockRank, lock_ptr: usize) -> Result<(), SyncError> {
        for entry in &self.entries[..self.len] {
            if entry.lock_ptr == lock_ptr {
                return Err(SyncError::RecursiveLock);
            }
        }
        if self.len > 0 && rank <= self.entries[self.len - 1].rank {
            return Err(SyncError::RankViolation);
        }
        if self.len >= MAX_HELD_LOCKS {
            return Err(SyncError::LockDepthOverflow);
        }
        self.entries[self.len] = HeldLock { rank, lock_ptr };
        self.len += 1;
        Ok(())
    }

    fn pop(&mut self, lock_ptr: usize) -> Result<(), SyncError> {
        let Some(pos) = self.entries[..self.len]
            .iter()
            .position(|e| e.lock_ptr == lock_ptr)
        else {
            return Err(SyncError::LockReleaseMismatch);
        };
        for i in pos..(self.len - 1) {
            self.entries[i] = self.entries[i + 1];
        }
        self.len -= 1;
        self.entries[self.len] = HeldLock::empty();
        Ok(())
    }
}

/// Per-CPU lock-tracking state.
pub struct LockTracker {
    active_locks: AtomicU16,
    #[cfg(debug_assertions)]
    stack_busy: AtomicBool,
    #[cfg(debug_assertions)]
    stack: UnsafeCell<DebugLockStack>,
}

// SAFETY: `active_locks` is atomic; in Debug builds `stack` is serialized by `stack_busy`
// (and local interrupts are disabled around access on freestanding x86_64).
unsafe impl Sync for LockTracker {}

impl LockTracker {
    pub const fn new() -> Self {
        Self {
            active_locks: AtomicU16::new(0),
            #[cfg(debug_assertions)]
            stack_busy: AtomicBool::new(false),
            #[cfg(debug_assertions)]
            stack: UnsafeCell::new(DebugLockStack::new()),
        }
    }

    pub fn active_count(&self) -> u16 {
        self.active_locks.load(Ordering::Relaxed)
    }

    pub fn acquire(&self, rank: LockRank, lock_ptr: usize) -> Result<(), SyncError> {
        #[cfg(debug_assertions)]
        {
            #[cfg(all(target_arch = "x86_64", target_os = "none"))]
            let was_if = crate::irq::save_and_disable_interrupts();
            while self
                .stack_busy
                .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
                .is_err()
            {
                core::hint::spin_loop();
            }
            // SAFETY: `stack_busy` held exclusively (and local IRQ disabled on freestanding x86_64).
            let res = unsafe { (*self.stack.get()).push(rank, lock_ptr) };
            self.stack_busy.store(false, Ordering::Release);
            #[cfg(all(target_arch = "x86_64", target_os = "none"))]
            crate::irq::restore_interrupts(was_if);
            res?;
        }
        #[cfg(not(debug_assertions))]
        let _ = (rank, lock_ptr);

        let cur = self.active_locks.load(Ordering::Relaxed);
        let next = cur.checked_add(1).ok_or(SyncError::LockDepthOverflow)?;
        self.active_locks.store(next, Ordering::Relaxed);
        Ok(())
    }

    pub fn release(&self, lock_ptr: usize) -> Result<(), SyncError> {
        #[cfg(debug_assertions)]
        {
            #[cfg(all(target_arch = "x86_64", target_os = "none"))]
            let was_if = crate::irq::save_and_disable_interrupts();
            while self
                .stack_busy
                .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
                .is_err()
            {
                core::hint::spin_loop();
            }
            // SAFETY: `stack_busy` held exclusively (and local IRQ disabled on freestanding x86_64).
            let res = unsafe { (*self.stack.get()).pop(lock_ptr) };
            self.stack_busy.store(false, Ordering::Release);
            #[cfg(all(target_arch = "x86_64", target_os = "none"))]
            crate::irq::restore_interrupts(was_if);
            res?;
        }
        #[cfg(not(debug_assertions))]
        let _ = lock_ptr;

        let cur = self.active_locks.load(Ordering::Relaxed);
        let next = cur.checked_sub(1).ok_or(SyncError::LockReleaseMismatch)?;
        self.active_locks.store(next, Ordering::Relaxed);
        Ok(())
    }
}

impl Default for LockTracker {
    fn default() -> Self {
        Self::new()
    }
}
