// SPDX-License-Identifier: GPL-2.0-or-later

//! Single-core checked preemption-disable counter and reschedule-pending flag (`WP06-02`).
//!
//! No scheduler or context switch exists in WP-06. WP-08 checks [`preemptible`]
//! and consumes [`reschedule_pending`] at safe scheduling boundaries.

use core::marker::PhantomData;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use super::{SyncError, with_cpu_sync};

/// Single-CPU preemption state.
pub struct PreemptState {
    count: AtomicU32,
    reschedule_pending: AtomicBool,
}

impl PreemptState {
    pub const fn new() -> Self {
        Self {
            count: AtomicU32::new(0),
            reschedule_pending: AtomicBool::new(false),
        }
    }

    pub fn disable(&self) -> Result<u32, SyncError> {
        let cur = self.count.load(Ordering::Relaxed);
        let next = cur.checked_add(1).ok_or(SyncError::PreemptOverflow)?;
        self.count.store(next, Ordering::Relaxed);
        Ok(next)
    }

    pub fn enable(&self) -> Result<u32, SyncError> {
        let cur = self.count.load(Ordering::Relaxed);
        let next = cur.checked_sub(1).ok_or(SyncError::PreemptUnderflow)?;
        self.count.store(next, Ordering::Relaxed);
        Ok(next)
    }

    pub fn count(&self) -> u32 {
        self.count.load(Ordering::Relaxed)
    }

    #[cfg(test)]
    pub(crate) fn set_count_for_test(&self, val: u32) {
        self.count.store(val, Ordering::Relaxed);
    }

    pub fn request_reschedule(&self) {
        self.reschedule_pending.store(true, Ordering::Release);
    }

    pub fn reschedule_pending(&self) -> bool {
        self.reschedule_pending.load(Ordering::Acquire)
    }

    pub fn clear_reschedule(&self) {
        self.reschedule_pending.store(false, Ordering::Release);
    }
}

impl Default for PreemptState {
    fn default() -> Self {
        Self::new()
    }
}

/// Disables preemption on the current CPU (checked against `u32::MAX` overflow).
pub fn preempt_disable() -> Result<u32, SyncError> {
    with_cpu_sync(|cpu| cpu.preempt.disable())
}

/// Re-enables preemption on the current CPU (checked against `0` underflow).
pub fn preempt_enable() -> Result<u32, SyncError> {
    with_cpu_sync(|cpu| cpu.preempt.enable())
}

/// Returns the current preemption-disable nesting depth.
pub fn preempt_count() -> u32 {
    with_cpu_sync(|cpu| cpu.preempt.count())
}

/// Returns `true` iff preemption is permitted on the current CPU (`preempt_count == 0`
/// and not executing in Hard IRQ, NMI, or Fatal context).
pub fn preemptible() -> bool {
    with_cpu_sync(|cpu| {
        cpu.preempt.count() == 0
            && !cpu.in_hard_irq()
            && !cpu.in_nmi_or_fatal()
            && cpu.active_locks() == 0
    })
}

/// Records a pending reschedule request; remains pending until a safe WP-08 boundary.
pub fn request_reschedule() {
    with_cpu_sync(|cpu| cpu.preempt.request_reschedule());
}

/// Returns `true` if a reschedule request is pending.
pub fn reschedule_pending() -> bool {
    with_cpu_sync(|cpu| cpu.preempt.reschedule_pending())
}

/// Clears a pending reschedule request.
pub fn clear_reschedule() {
    with_cpu_sync(|cpu| cpu.preempt.clear_reschedule());
}

/// RAII guard that disables preemption on creation and restores it on drop.
pub struct PreemptGuard {
    _not_send: PhantomData<*mut ()>,
}

impl PreemptGuard {
    pub fn enter() -> Result<Self, SyncError> {
        preempt_disable()?;
        Ok(Self {
            _not_send: PhantomData,
        })
    }
}

impl Drop for PreemptGuard {
    fn drop(&mut self) {
        let _ = preempt_enable();
    }
}
