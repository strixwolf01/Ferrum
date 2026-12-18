// SPDX-License-Identifier: GPL-2.0-or-later

//! Monotonic WP-02 initialization state machine (`WP02-37`).

use core::sync::atomic::{AtomicBool, AtomicU8, Ordering};

/// Monotonic early-boot initialization states.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum InitState {
    EntryReceived = 0,
    EntryStabilized = 1,
    BootContractValidated = 2,
    ArchitectureInitialized = 3,
    ExceptionReady = 4,
    InterruptControllerReady = 5,
    TimerReady = 6,
    InterruptsActive = 7,
    PmmReady = 8,
    VmmReady = 9,
}

impl InitState {
    const fn from_u8(v: u8) -> Self {
        match v {
            0 => Self::EntryReceived,
            1 => Self::EntryStabilized,
            2 => Self::BootContractValidated,
            3 => Self::ArchitectureInitialized,
            4 => Self::ExceptionReady,
            5 => Self::InterruptControllerReady,
            6 => Self::TimerReady,
            7 => Self::InterruptsActive,
            8 => Self::PmmReady,
            _ => Self::VmmReady,
        }
    }
}

/// Errors returned by [`InitStateMachine::advance`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InitStateError {
    AlreadyFailed,
    InvalidTransition { from: InitState, to: InitState },
}

/// Single-core monotonic state publication slot.
pub struct InitStateMachine {
    state: AtomicU8,
    failed: AtomicBool,
}

impl InitStateMachine {
    pub const fn new() -> Self {
        Self {
            state: AtomicU8::new(InitState::EntryReceived as u8),
            failed: AtomicBool::new(false),
        }
    }

    pub fn current(&self) -> InitState {
        InitState::from_u8(self.state.load(Ordering::Acquire))
    }

    pub fn is_failed(&self) -> bool {
        self.failed.load(Ordering::Acquire)
    }

    pub fn is_exception_ready(&self) -> bool {
        !self.is_failed() && (self.current() as u8) >= (InitState::ExceptionReady as u8)
    }

    pub fn is_interrupts_active(&self) -> bool {
        !self.is_failed() && (self.current() as u8) >= (InitState::InterruptsActive as u8)
    }

    pub fn is_pmm_ready(&self) -> bool {
        !self.is_failed() && (self.current() as u8) >= (InitState::PmmReady as u8)
    }

    pub fn is_vmm_ready(&self) -> bool {
        !self.is_failed() && self.current() == InitState::VmmReady
    }

    /// Advances exactly one step forward; rejects skips, regressions, and
    /// any transition after [`Self::mark_failed`].
    pub fn advance(&self, next: InitState) -> Result<InitState, InitStateError> {
        if self.failed.load(Ordering::Acquire) {
            return Err(InitStateError::AlreadyFailed);
        }
        let cur_u8 = self.state.load(Ordering::Acquire);
        let cur = InitState::from_u8(cur_u8);
        if (next as u8) != cur_u8 + 1 {
            return Err(InitStateError::InvalidTransition {
                from: cur,
                to: next,
            });
        }
        if self
            .state
            .compare_exchange(cur_u8, next as u8, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Err(InitStateError::InvalidTransition {
                from: self.current(),
                to: next,
            });
        }
        Ok(next)
    }

    /// Seals the state machine in a failed state so no later state can publish.
    pub fn mark_failed(&self) {
        self.failed.store(true, Ordering::Release);
    }
}

impl Default for InitStateMachine {
    fn default() -> Self {
        Self::new()
    }
}

/// Global WP-02 initialization state machine.
pub static INIT_STATE: InitStateMachine = InitStateMachine::new();

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn init_state_monotonic_progression_and_invalid_transitions() {
        let sm = InitStateMachine::new();
        assert_eq!(sm.current(), InitState::EntryReceived);
        assert!(!sm.is_exception_ready());

        // Skipping EntryStabilized fails.
        assert_eq!(
            sm.advance(InitState::BootContractValidated),
            Err(InitStateError::InvalidTransition {
                from: InitState::EntryReceived,
                to: InitState::BootContractValidated,
            })
        );

        assert_eq!(
            sm.advance(InitState::EntryStabilized),
            Ok(InitState::EntryStabilized)
        );
        assert_eq!(
            sm.advance(InitState::BootContractValidated),
            Ok(InitState::BootContractValidated)
        );
        // Regression fails.
        assert_eq!(
            sm.advance(InitState::EntryStabilized),
            Err(InitStateError::InvalidTransition {
                from: InitState::BootContractValidated,
                to: InitState::EntryStabilized,
            })
        );
        assert_eq!(
            sm.advance(InitState::ArchitectureInitialized),
            Ok(InitState::ArchitectureInitialized)
        );
        assert_eq!(
            sm.advance(InitState::ExceptionReady),
            Ok(InitState::ExceptionReady)
        );
        assert!(sm.is_exception_ready());
    }

    #[test]
    fn init_state_failure_prevents_later_publication() {
        let sm = InitStateMachine::new();
        assert!(sm.advance(InitState::EntryStabilized).is_ok());
        sm.mark_failed();
        assert_eq!(
            sm.advance(InitState::BootContractValidated),
            Err(InitStateError::AlreadyFailed)
        );
        assert!(!sm.is_exception_ready());
    }
}
