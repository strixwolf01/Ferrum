// SPDX-License-Identifier: GPL-2.0-or-later

//! Single-core synchronization core (`WP-06`, `AC-06 §6.1`).
//!
//! Provides checked preemption control, non-recursive `TaskLock<T>` and `IrqLock<T>`,
//! global `LockRank` / Debug lockdep validation, no-block-while-locked enforcement,
//! Hard IRQ / NMI / Fatal context isolation, and bounded `WaitQueue` primitives.

pub mod lock;
pub mod preempt;
pub mod rank;
#[cfg(test)]
mod tests;
pub mod wait;

use core::marker::PhantomData;
use core::sync::atomic::{AtomicBool, AtomicU16, AtomicU32, Ordering};

pub use lock::{IrqLock, IrqLockGuard, TaskLock, TaskLockGuard};
pub use preempt::{
    PreemptGuard, PreemptState, clear_reschedule, preempt_count, preempt_disable, preempt_enable,
    preemptible, request_reschedule, reschedule_pending,
};
pub use rank::{LockRank, LockTracker, MAX_HELD_LOCKS};
pub use wait::{MAX_WAITERS, WaitOutcome, WaitQueue, WaitState, WaitToken};

/// Synchronization and wait-state failure modes (`WP06-12`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncError {
    BusyOrRecursive,
    RankViolation,
    RecursiveLock,
    LockDepthOverflow,
    LockReleaseMismatch,
    PreemptOverflow,
    PreemptUnderflow,
    ForbiddenInHardIrq,
    ForbiddenInNmiOrFatal,
    BlockingWhileLocked,
    WaiterCapacityExhausted,
    StaleWaitToken,
    InvalidWaitTransition,
}

/// CPU-local synchronization state for the single-core Kernel.
pub struct CpuSyncState {
    pub preempt: PreemptState,
    pub locks: LockTracker,
    hard_irq_depth: AtomicU32,
    nmi_depth: AtomicU32,
    fatal_active: AtomicBool,
    irq_lock_depth: AtomicU16,
    irq_lock_saved_if: AtomicBool,
    #[cfg(not(all(target_arch = "x86_64", target_os = "none")))]
    sim_if: AtomicBool,
}

impl CpuSyncState {
    pub const fn new() -> Self {
        Self {
            preempt: PreemptState::new(),
            locks: LockTracker::new(),
            hard_irq_depth: AtomicU32::new(0),
            nmi_depth: AtomicU32::new(0),
            fatal_active: AtomicBool::new(false),
            irq_lock_depth: AtomicU16::new(0),
            irq_lock_saved_if: AtomicBool::new(false),
            #[cfg(not(all(target_arch = "x86_64", target_os = "none")))]
            sim_if: AtomicBool::new(true),
        }
    }

    pub(crate) fn enter_irq_lock(&self) -> Result<(), SyncError> {
        let was_if = save_and_disable_local_if();
        let depth = self.irq_lock_depth.load(Ordering::Relaxed);
        let Some(next) = depth.checked_add(1) else {
            if depth == 0 {
                restore_local_if(was_if);
            }
            return Err(SyncError::LockDepthOverflow);
        };
        if depth == 0 {
            self.irq_lock_saved_if.store(was_if, Ordering::Relaxed);
        }
        self.irq_lock_depth.store(next, Ordering::Relaxed);
        Ok(())
    }

    pub(crate) fn exit_irq_lock(&self) {
        let depth = self.irq_lock_depth.load(Ordering::Relaxed);
        let next = depth.saturating_sub(1);
        self.irq_lock_depth.store(next, Ordering::Relaxed);
        if next == 0 {
            let saved = self.irq_lock_saved_if.load(Ordering::Relaxed);
            restore_local_if(saved);
        }
    }

    pub fn in_hard_irq(&self) -> bool {
        self.hard_irq_depth.load(Ordering::Relaxed) > 0
    }

    pub fn in_nmi_or_fatal(&self) -> bool {
        self.nmi_depth.load(Ordering::Relaxed) > 0 || self.fatal_active.load(Ordering::Relaxed)
    }

    pub fn active_locks(&self) -> u16 {
        self.locks.active_count()
    }
}

impl Default for CpuSyncState {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(not(test))]
static KERNEL_CPU_SYNC: CpuSyncState = CpuSyncState::new();

#[cfg(test)]
std::thread_local! {
    static TEST_CPU_SYNC: CpuSyncState = const { CpuSyncState::new() };
}

pub(crate) fn with_cpu_sync<R>(f: impl FnOnce(&CpuSyncState) -> R) -> R {
    #[cfg(not(test))]
    {
        f(&KERNEL_CPU_SYNC)
    }
    #[cfg(test)]
    {
        TEST_CPU_SYNC.with(f)
    }
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub(crate) fn save_and_disable_local_if() -> bool {
    crate::irq::save_and_disable_interrupts()
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub(crate) fn restore_local_if(was_if: bool) {
    crate::irq::restore_interrupts(was_if);
}

#[cfg(not(all(target_arch = "x86_64", target_os = "none")))]
pub(crate) fn save_and_disable_local_if() -> bool {
    with_cpu_sync(|cpu| cpu.sim_if.swap(false, Ordering::Relaxed))
}

#[cfg(not(all(target_arch = "x86_64", target_os = "none")))]
pub(crate) fn restore_local_if(was_if: bool) {
    if was_if {
        with_cpu_sync(|cpu| cpu.sim_if.store(true, Ordering::Relaxed));
    }
}

#[cfg(test)]
pub(crate) fn host_if_enabled() -> bool {
    with_cpu_sync(|cpu| cpu.sim_if.load(Ordering::Relaxed))
}

#[cfg(test)]
pub(crate) fn set_host_if(enabled: bool) {
    with_cpu_sync(|cpu| cpu.sim_if.store(enabled, Ordering::Relaxed));
}

/// RAII marker for hard interrupt dispatch (`WP06-03`, `WP06-10`).
pub struct HardIrqContextGuard {
    _not_send: PhantomData<*mut ()>,
}

/// Enters hard IRQ context on the current CPU.
pub fn enter_hard_irq() -> HardIrqContextGuard {
    with_cpu_sync(|cpu| {
        let cur = cpu.hard_irq_depth.load(Ordering::Relaxed);
        cpu.hard_irq_depth
            .store(cur.saturating_add(1), Ordering::Relaxed);
    });
    HardIrqContextGuard {
        _not_send: PhantomData,
    }
}

impl Drop for HardIrqContextGuard {
    fn drop(&mut self) {
        with_cpu_sync(|cpu| {
            let cur = cpu.hard_irq_depth.load(Ordering::Relaxed);
            cpu.hard_irq_depth
                .store(cur.saturating_sub(1), Ordering::Relaxed);
        });
    }
}

/// Returns `true` if the current CPU is executing inside [`enter_hard_irq`].
pub fn in_hard_irq() -> bool {
    with_cpu_sync(|cpu| cpu.in_hard_irq())
}

/// Returns `true` if the current CPU is executing in NMI or fatal context.
pub fn in_nmi_or_fatal() -> bool {
    with_cpu_sync(|cpu| cpu.in_nmi_or_fatal())
}

/// Marks fatal exception/panic context (`WP06-10`), forbidding ordinary lock acquisition.
pub fn enter_fatal() {
    with_cpu_sync(|cpu| cpu.fatal_active.store(true, Ordering::Relaxed));
}

/// RAII marker for NMI context (used in isolation tests; real NMI stays lock-free).
pub struct NmiContextGuard {
    _not_send: PhantomData<*mut ()>,
}

pub fn enter_nmi() -> NmiContextGuard {
    with_cpu_sync(|cpu| {
        let cur = cpu.nmi_depth.load(Ordering::Relaxed);
        cpu.nmi_depth
            .store(cur.saturating_add(1), Ordering::Relaxed);
    });
    NmiContextGuard {
        _not_send: PhantomData,
    }
}

impl Drop for NmiContextGuard {
    fn drop(&mut self) {
        with_cpu_sync(|cpu| {
            let cur = cpu.nmi_depth.load(Ordering::Relaxed);
            cpu.nmi_depth
                .store(cur.saturating_sub(1), Ordering::Relaxed);
        });
    }
}

/// Enforces the no-block-while-locked / no-block-in-IRQ contract (`WP06-07`).
pub fn check_may_block() -> Result<(), SyncError> {
    with_cpu_sync(|cpu| {
        if cpu.in_nmi_or_fatal() {
            return Err(SyncError::ForbiddenInNmiOrFatal);
        }
        if cpu.in_hard_irq() {
            return Err(SyncError::ForbiddenInHardIrq);
        }
        if cpu.active_locks() > 0 || cpu.preempt.count() > 0 {
            return Err(SyncError::BlockingWhileLocked);
        }
        Ok(())
    })
}

/// Future WP-08 scheduler dispatch hook (`WP06-07`).
pub fn check_may_schedule() -> Result<(), SyncError> {
    check_may_block()
}

/// Future WP-10 user-copy boundary hook (`WP06-07`).
pub fn check_may_user_copy() -> Result<(), SyncError> {
    check_may_block()
}

/// Future driver device-wait hook (`WP06-07`).
pub fn check_may_wait_device() -> Result<(), SyncError> {
    check_may_block()
}
