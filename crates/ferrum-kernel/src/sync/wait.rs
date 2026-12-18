// SPDX-License-Identifier: GPL-2.0-or-later

//! Scheduler-independent bounded wait-state foundation (`WP06-09`).
//!
//! Prevents Lost Wakeup via `register_waiter*` -> condition recheck -> `poll_outcome`/`consume_outcome`.
//! Single-winner terminal transitions (`Waiting -> {Woken, Cancelled, TimedOut}`) with generational
//! [`WaitToken`]s prevent dangling waiter identities and double completion.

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
struct WaitSlot {
    state: WaitState,
    generation: u32,
    deadline_ns: Option<u64>,
}

impl WaitSlot {
    const fn empty() -> Self {
        Self {
            state: WaitState::Empty,
            generation: 1,
            deadline_ns: None,
        }
    }
}

struct WaitQueueInner {
    slots: [WaitSlot; MAX_WAITERS],
    active_waiters: usize,
}

impl WaitQueueInner {
    const fn new() -> Self {
        Self {
            slots: [WaitSlot::empty(); MAX_WAITERS],
            active_waiters: 0,
        }
    }

    fn validate_slot(&self, token: WaitToken) -> Result<usize, SyncError> {
        let idx = token.slot_idx as usize;
        if idx >= MAX_WAITERS {
            return Err(SyncError::StaleWaitToken);
        }
        let slot = &self.slots[idx];
        if slot.state == WaitState::Empty || slot.generation != token.generation {
            return Err(SyncError::StaleWaitToken);
        }
        Ok(idx)
    }

    fn retire_slot(&mut self, idx: usize) {
        let next_gen = self.slots[idx].generation.wrapping_add(1).max(1);
        self.slots[idx] = WaitSlot {
            state: WaitState::Empty,
            generation: next_gen,
            deadline_ns: None,
        };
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
        let generation = guard.slots[idx].generation;
        guard.slots[idx] = WaitSlot {
            state: WaitState::Waiting,
            generation,
            deadline_ns,
        };
        guard.active_waiters += 1;
        Ok(WaitToken {
            slot_idx: idx as u16,
            generation,
        })
    }

    /// Enforces the no-block-while-locked contract (`WP06-07`) and checks whether
    /// `token` has already reached a terminal state (`Woken`, `Cancelled`, `TimedOut`).
    pub fn commit_or_poll(&self, token: WaitToken) -> Result<Option<WaitOutcome>, SyncError> {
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
            WaitState::Empty => None,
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
            WaitState::Empty => return Err(SyncError::StaleWaitToken),
        };
        guard.retire_slot(idx);
        Ok(Some(outcome))
    }

    /// Wakes the oldest `Waiting` waiter (`Waiting -> Woken`), returning `true` if one was woken.
    pub fn wake_one(&self) -> Result<bool, SyncError> {
        let mut guard = self.inner.try_lock()?;
        for slot in &mut guard.slots {
            if slot.state == WaitState::Waiting {
                slot.state = WaitState::Woken;
                guard.active_waiters -= 1;
                return Ok(true);
            }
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
}

impl Default for WaitQueue {
    fn default() -> Self {
        Self::new()
    }
}
