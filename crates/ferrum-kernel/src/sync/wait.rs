// SPDX-License-Identifier: GPL-2.0-or-later

//! Scheduler-independent bounded wait-state foundation (`WP06-09`).
//!
//! Supplies bounded waiter registration, condition recheck (`check_blocking_and_poll`),
//! single-winner terminal-state publication (`Waiting -> {Woken, Cancelled, TimedOut}`),
//! and generational [`WaitToken`] outcome consumption. Does **not** itself make sleeping
//! safe; actual lost-wakeup prevention requires WP-08's atomic Scheduler handshake
//! synchronizing waiter-side blocked-state commitment with wake-side runnable-state
//! publication.

use super::lock::IrqLock;
use super::rank::LockRank;
use super::{SyncError, check_may_block};

pub const MAX_WAITERS: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitState {
    Empty,
    Waiting,
    Woken,
    Cancelled,
    TimedOut,
    Retired,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitOutcome {
    Woken,
    Cancelled,
    TimedOut,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WaitToken {
    slot_idx: u16,
    generation: u32,
}

#[derive(Clone, Copy)]
pub(crate) struct WaitSlot {
    pub(crate) state: WaitState,
    pub(crate) generation: u32,
    pub(crate) seq: u64,
    pub(crate) deadline_ns: Option<u64>,
    pub(crate) waiter_thread: Option<(u16, u32)>,
}

impl WaitSlot {
    const fn empty() -> Self {
        Self {
            state: WaitState::Empty,
            generation: 1,
            seq: 0,
            deadline_ns: None,
            waiter_thread: None,
        }
    }
}

pub(crate) struct WaitQueueInner {
    pub(crate) slots: [WaitSlot; MAX_WAITERS],
    pub(crate) active_waiters: usize,
    pub(crate) next_seq: u64,
}

impl WaitQueueInner {
    const fn new() -> Self {
        Self {
            slots: [WaitSlot::empty(); MAX_WAITERS],
            active_waiters: 0,
            next_seq: 1,
        }
    }

    pub(crate) fn validate_slot(&self, token: WaitToken) -> Result<usize, SyncError> {
        let idx = token.slot_idx as usize;
        if idx >= MAX_WAITERS {
            return Err(SyncError::StaleWaitToken);
        }
        let slot = &self.slots[idx];
        if slot.state == WaitState::Empty
            || slot.state == WaitState::Retired
            || slot.generation != token.generation
        {
            return Err(SyncError::StaleWaitToken);
        }
        Ok(idx)
    }

    pub(crate) fn retire_slot(&mut self, idx: usize) {
        if let Some(next_gen) = self.slots[idx].generation.checked_add(1) {
            self.slots[idx] = WaitSlot {
                state: WaitState::Empty,
                generation: next_gen,
                seq: 0,
                deadline_ns: None,
                waiter_thread: None,
            };
        } else {
            self.slots[idx] = WaitSlot {
                state: WaitState::Retired,
                generation: u32::MAX,
                seq: 0,
                deadline_ns: None,
                waiter_thread: None,
            };
        }
    }
}

/// Bounded, IRQ-safe wait-state queue (`MAX_WAITERS = 32`).
pub struct WaitQueue {
    inner: IrqLock<WaitQueueInner>,
}

impl WaitQueue {
    pub const fn new() -> Self {
        Self {
            inner: IrqLock::new(LockRank::WAIT_QUEUE, WaitQueueInner::new()),
        }
    }

    pub(crate) fn with_locked_inner<R>(
        &self,
        f: impl FnOnce(&mut WaitQueueInner) -> R,
    ) -> Result<R, SyncError> {
        let mut guard = self.inner.try_lock()?;
        Ok(f(&mut guard))
    }

    /// Registers a waiter without a deadline.
    pub fn register_waiter(&self) -> Result<WaitToken, SyncError> {
        self.register_waiter_with_deadline(None)
    }

    /// Registers a waiter with an optional monotonic deadline (`deadline_ns`).
    pub fn register_waiter_with_deadline(
        &self,
        deadline_ns: Option<u64>,
    ) -> Result<WaitToken, SyncError> {
        let mut guard = self.inner.try_lock()?;
        let Some(idx) = guard.slots.iter().position(|s| s.state == WaitState::Empty) else {
            return Err(SyncError::WaiterCapacityExhausted);
        };
        let Some(seq) = guard.next_seq.checked_add(1) else {
            return Err(SyncError::WaiterCapacityExhausted);
        };
        let assigned_seq = guard.next_seq;
        guard.next_seq = seq;
        let generation = guard.slots[idx].generation;
        guard.slots[idx] = WaitSlot {
            state: WaitState::Waiting,
            generation,
            seq: assigned_seq,
            deadline_ns,
            waiter_thread: None,
        };
        guard.active_waiters += 1;
        Ok(WaitToken {
            slot_idx: idx as u16,
            generation,
        })
    }

    /// Enforces the no-block-while-locked contract (`WP06-07`) and checks whether
    /// `token` has already reached a terminal state (`Woken`, `Cancelled`, `TimedOut`).
    ///
    /// **WP-08 boundary:** Returning `Ok(None)` does NOT commit a Thread to a
    /// Scheduler blocked state. Callers must NOT sleep on `Ok(None)` without
    /// WP-08's atomic scheduler handshake.
    pub fn check_blocking_and_poll(
        &self,
        token: WaitToken,
    ) -> Result<Option<WaitOutcome>, SyncError> {
        check_may_block()?;
        self.poll_outcome(token)
    }

    /// Queries the current terminal outcome of `token` without consuming the slot.
    pub fn poll_outcome(&self, token: WaitToken) -> Result<Option<WaitOutcome>, SyncError> {
        let guard = self.inner.try_lock()?;
        let idx = guard.validate_slot(token)?;
        Ok(match guard.slots[idx].state {
            WaitState::Waiting => None,
            WaitState::Woken => Some(WaitOutcome::Woken),
            WaitState::Cancelled => Some(WaitOutcome::Cancelled),
            WaitState::TimedOut => Some(WaitOutcome::TimedOut),
            WaitState::Empty | WaitState::Retired => None,
        })
    }

    /// Consumes a terminal outcome and retires `token` so it cannot complete twice.
    pub fn consume_outcome(&self, token: WaitToken) -> Result<Option<WaitOutcome>, SyncError> {
        let mut guard = self.inner.try_lock()?;
        let idx = guard.validate_slot(token)?;
        let outcome = match guard.slots[idx].state {
            WaitState::Waiting => return Ok(None),
            WaitState::Woken => WaitOutcome::Woken,
            WaitState::Cancelled => WaitOutcome::Cancelled,
            WaitState::TimedOut => WaitOutcome::TimedOut,
            WaitState::Empty | WaitState::Retired => return Err(SyncError::StaleWaitToken),
        };
        guard.retire_slot(idx);
        Ok(Some(outcome))
    }

    /// Wakes the oldest `Waiting` waiter in FIFO registration order (`Waiting -> Woken`),
    /// returning `true` if one was woken.
    pub fn wake_one(&self) -> Result<bool, SyncError> {
        let mut guard = self.inner.try_lock()?;
        let mut oldest_idx: Option<usize> = None;
        let mut oldest_seq = u64::MAX;
        for (idx, slot) in guard.slots.iter().enumerate() {
            if slot.state == WaitState::Waiting && slot.seq < oldest_seq {
                oldest_seq = slot.seq;
                oldest_idx = Some(idx);
            }
        }
        if let Some(idx) = oldest_idx {
            guard.slots[idx].state = WaitState::Woken;
            guard.active_waiters -= 1;
            return Ok(true);
        }
        Ok(false)
    }

    /// Wakes all `Waiting` waiters (`Waiting -> Woken`), returning how many transitioned.
    pub fn wake_all(&self) -> Result<usize, SyncError> {
        let mut guard = self.inner.try_lock()?;
        let mut woken = 0usize;
        for slot in &mut guard.slots {
            if slot.state == WaitState::Waiting {
                slot.state = WaitState::Woken;
                woken += 1;
            }
        }
        guard.active_waiters -= woken;
        Ok(woken)
    }

    /// Retires an **unbound** waiter slot exactly once across any state
    /// (`Waiting`, `Woken`, `Cancelled`, or `TimedOut`), decrementing
    /// `active_waiters` only when the slot was still `Waiting`, advancing
    /// generation (or retiring permanently at `u32::MAX`), and refusing to
    /// retire any slot already bound to a `Blocked` Thread.
    pub fn retire_unbound(&self, token: WaitToken) -> Result<(), SyncError> {
        let mut guard = self.inner.try_lock()?;
        let idx = guard.validate_slot(token)?;
        if guard.slots[idx].waiter_thread.is_some() {
            return Err(SyncError::InvalidWaitTransition);
        }
        match guard.slots[idx].state {
            WaitState::Waiting => {
                guard.active_waiters -= 1;
                guard.retire_slot(idx);
                Ok(())
            }
            WaitState::Woken | WaitState::Cancelled | WaitState::TimedOut => {
                guard.retire_slot(idx);
                Ok(())
            }
            WaitState::Empty | WaitState::Retired => Err(SyncError::StaleWaitToken),
        }
    }

    /// Cancels a `Waiting` waiter (`Waiting -> Cancelled`) and immediately retires its
    /// slot (advancing generation, or permanently retiring at `u32::MAX`) so no
    /// capacity is leaked on `ConditionReady` or aborted pre-block waits.
    pub fn cancel_and_retire(&self, token: WaitToken) -> Result<(), SyncError> {
        let mut guard = self.inner.try_lock()?;
        let idx = guard.validate_slot(token)?;
        if guard.slots[idx].state != WaitState::Waiting {
            return Err(SyncError::InvalidWaitTransition);
        }
        guard.active_waiters -= 1;
        guard.retire_slot(idx);
        Ok(())
    }

    /// Cancels a `Waiting` waiter (`Waiting -> Cancelled`).
    ///
    /// Returns `Err(SyncError::InvalidWaitTransition)` if `token` already reached
    /// another terminal state (`Woken`, `Cancelled`, `TimedOut`).
    pub fn cancel(&self, token: WaitToken) -> Result<(), SyncError> {
        let mut guard = self.inner.try_lock()?;
        let idx = guard.validate_slot(token)?;
        if guard.slots[idx].state != WaitState::Waiting {
            return Err(SyncError::InvalidWaitTransition);
        }
        guard.slots[idx].state = WaitState::Cancelled;
        guard.active_waiters -= 1;
        Ok(())
    }

    /// Transitions all `Waiting` waiters with `deadline_ns <= now_ns` to `TimedOut`.
    pub fn expire_timeouts(&self, now_ns: u64) -> Result<usize, SyncError> {
        let mut guard = self.inner.try_lock()?;
        let mut expired = 0usize;
        for slot in &mut guard.slots {
            if slot.state == WaitState::Waiting
                && let Some(deadline) = slot.deadline_ns
                && now_ns >= deadline
            {
                slot.state = WaitState::TimedOut;
                expired += 1;
            }
        }
        guard.active_waiters -= expired;
        Ok(expired)
    }

    pub fn active_waiting_count(&self) -> Result<usize, SyncError> {
        Ok(self.inner.try_lock()?.active_waiters)
    }

    #[cfg(test)]
    pub(crate) fn force_max_generation_for_test(&self, slot_idx: usize) {
        if let Ok(mut guard) = self.inner.try_lock()
            && slot_idx < MAX_WAITERS
            && guard.slots[slot_idx].state == WaitState::Empty
        {
            guard.slots[slot_idx].generation = u32::MAX;
        }
    }

    #[cfg(test)]
    pub(crate) fn slot_state_for_test(&self, slot_idx: usize) -> WaitState {
        self.inner.try_lock().unwrap().slots[slot_idx].state
    }
}

impl Default for WaitQueue {
    fn default() -> Self {
        Self::new()
    }
}
