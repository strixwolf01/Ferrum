// SPDX-License-Identifier: GPL-2.0-or-later

//! Domain-local Primary Handle Table (`WP-07`, `AC-01 §3`).
//!
//! Issues opaque, table-bound [`HandleToken`]s with checked generation advancement,
//! bounded in-flight operation leases, and non-blocking deferred close semantics.

use super::capability::CapSlotRef;
use super::{CapError, DomainId, ResourceIdentity};

pub const MAX_HANDLES_PER_DOMAIN: usize = 64;
pub const MAX_IN_FLIGHT_REFS: u16 = 64;

/// Opaque, Domain-local Handle identifier (`AUTH-001`). Never exposes raw pointers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HandleToken {
    pub(crate) domain_id: DomainId,
    pub(crate) slot_idx: u16,
    pub(crate) generation: u32,
}

impl HandleToken {
    pub const fn domain_id(self) -> DomainId {
        self.domain_id
    }
}

/// Bounded in-flight operation lease protecting resource lifetime during an operation.
///
/// An `OperationLease` does **not** preserve revoked capability authority (`AC-01 §4`).
#[derive(Debug, PartialEq, Eq)]
pub struct OperationLease {
    pub(crate) domain_id: DomainId,
    pub(crate) slot_idx: u16,
    pub(crate) generation: u32,
    pub(crate) resource: ResourceIdentity,
}

impl OperationLease {
    pub const fn resource(&self) -> ResourceIdentity {
        self.resource
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseOutcome {
    Closed,
    DeferredInProgress { remaining_refs: u16 },
}

pub(crate) enum ClosePreflight {
    AlreadyClosing {
        remaining_refs: u16,
    },
    Defer {
        idx: usize,
        remaining_refs: u16,
    },
    Immediate {
        idx: usize,
        cap_link: Option<CapSlotRef>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandleSlotState {
    Empty,
    Reserved,
    Live,
    TransferPending,
    Closing,
    Retired,
}

#[derive(Clone, Copy)]
pub(crate) struct HandleSlot {
    pub(crate) state: HandleSlotState,
    pub(crate) generation: u32,
    pub(crate) resource: ResourceIdentity,
    pub(crate) cap_link: Option<CapSlotRef>,
    pub(crate) in_flight_refs: u16,
}

impl HandleSlot {
    const fn empty() -> Self {
        Self {
            state: HandleSlotState::Empty,
            generation: 1,
            resource: ResourceIdentity::none(),
            cap_link: None,
            in_flight_refs: 0,
        }
    }
}

/// Bounded, zero-heap primary Handle Table owned by one Execution Domain.
pub struct HandleTable {
    domain_id: DomainId,
    slots: [HandleSlot; MAX_HANDLES_PER_DOMAIN],
    live_count: usize,
}

impl HandleTable {
    pub const fn new(domain_id: DomainId) -> Self {
        Self {
            domain_id,
            slots: [HandleSlot::empty(); MAX_HANDLES_PER_DOMAIN],
            live_count: 0,
        }
    }

    pub const fn domain_id(&self) -> DomainId {
        self.domain_id
    }

    pub(crate) fn set_domain_id(&mut self, domain_id: DomainId) {
        self.domain_id = domain_id;
    }

    pub const fn live_count(&self) -> usize {
        self.live_count
    }

    pub(crate) fn has_empty_slot(&self) -> bool {
        self.slots.iter().any(|s| s.state == HandleSlotState::Empty)
    }

    pub(crate) fn check_reserved(&self, slot_idx: u16, generation: u32) -> Result<(), CapError> {
        let idx = slot_idx as usize;
        if idx >= MAX_HANDLES_PER_DOMAIN {
            return Err(CapError::InvalidHandle);
        }
        let slot = &self.slots[idx];
        if slot.state != HandleSlotState::Reserved || slot.generation != generation {
            return Err(CapError::StaleHandle);
        }
        Ok(())
    }

    pub(crate) fn consume_live_slot(&mut self, idx: usize) -> Result<(), CapError> {
        if idx >= MAX_HANDLES_PER_DOMAIN {
            return Err(CapError::InvalidHandle);
        }
        if !matches!(
            self.slots[idx].state,
            HandleSlotState::Live | HandleSlotState::TransferPending
        ) {
            return Err(CapError::StaleHandle);
        }
        self.live_count = self
            .live_count
            .checked_sub(1)
            .ok_or(CapError::ArithmeticOverflow)?;
        self.retire_or_advance_slot(idx);
        Ok(())
    }

    pub(crate) fn insert(
        &mut self,
        resource: ResourceIdentity,
        cap_link: Option<CapSlotRef>,
    ) -> Result<HandleToken, CapError> {
        let Some(idx) = self
            .slots
            .iter()
            .position(|s| s.state == HandleSlotState::Empty)
        else {
            return Err(CapError::CapacityExceeded);
        };
        let generation = self.slots[idx].generation;
        self.slots[idx] = HandleSlot {
            state: HandleSlotState::Live,
            generation,
            resource,
            cap_link,
            in_flight_refs: 0,
        };
        self.live_count += 1;
        Ok(HandleToken {
            domain_id: self.domain_id,
            slot_idx: idx as u16,
            generation,
        })
    }

    pub(crate) fn reserve_slot(&mut self) -> Result<(u16, u32), CapError> {
        let Some(idx) = self
            .slots
            .iter()
            .position(|s| s.state == HandleSlotState::Empty)
        else {
            return Err(CapError::CapacityExceeded);
        };
        let generation = self.slots[idx].generation;
        self.slots[idx].state = HandleSlotState::Reserved;
        self.slots[idx].resource = ResourceIdentity::none();
        self.slots[idx].cap_link = None;
        self.slots[idx].in_flight_refs = 0;
        Ok((idx as u16, generation))
    }

    pub(crate) fn commit_reserved(
        &mut self,
        slot_idx: u16,
        generation: u32,
        resource: ResourceIdentity,
        cap_link: Option<CapSlotRef>,
    ) -> Result<HandleToken, CapError> {
        let idx = slot_idx as usize;
        if idx >= MAX_HANDLES_PER_DOMAIN {
            return Err(CapError::InvalidHandle);
        }
        let slot = &mut self.slots[idx];
        if slot.state != HandleSlotState::Reserved || slot.generation != generation {
            return Err(CapError::StaleHandle);
        }
        slot.state = HandleSlotState::Live;
        slot.resource = resource;
        slot.cap_link = cap_link;
        slot.in_flight_refs = 0;
        self.live_count += 1;
        Ok(HandleToken {
            domain_id: self.domain_id,
            slot_idx,
            generation,
        })
    }

    pub(crate) fn abort_reserved(
        &mut self,
        slot_idx: u16,
        generation: u32,
    ) -> Result<(), CapError> {
        let idx = slot_idx as usize;
        if idx >= MAX_HANDLES_PER_DOMAIN {
            return Err(CapError::InvalidHandle);
        }
        let slot = &mut self.slots[idx];
        if slot.state != HandleSlotState::Reserved || slot.generation != generation {
            return Err(CapError::StaleHandle);
        }
        slot.state = HandleSlotState::Empty;
        Ok(())
    }

    pub(crate) fn validate_token(&self, token: HandleToken) -> Result<usize, CapError> {
        if token.domain_id != self.domain_id {
            return Err(CapError::WrongDomain);
        }
        let idx = token.slot_idx as usize;
        if idx >= MAX_HANDLES_PER_DOMAIN {
            return Err(CapError::InvalidHandle);
        }
        let slot = &self.slots[idx];
        match slot.state {
            HandleSlotState::Empty | HandleSlotState::Reserved => {
                if slot.generation != token.generation {
                    Err(CapError::StaleHandle)
                } else {
                    Err(CapError::InvalidHandle)
                }
            }
            HandleSlotState::Retired => Err(CapError::StaleHandle),
            HandleSlotState::Closing => {
                if slot.generation == token.generation {
                    Err(CapError::ResourceClosing)
                } else {
                    Err(CapError::StaleHandle)
                }
            }
            HandleSlotState::Live | HandleSlotState::TransferPending => {
                if slot.generation == token.generation {
                    Ok(idx)
                } else {
                    Err(CapError::StaleHandle)
                }
            }
        }
    }

    pub(crate) fn lookup(&mut self, token: HandleToken) -> Result<OperationLease, CapError> {
        let idx = self.validate_token(token)?;
        let slot = &mut self.slots[idx];
        if slot.state != HandleSlotState::Live {
            return Err(CapError::InvalidHandle);
        }
        let next_refs = slot
            .in_flight_refs
            .checked_add(1)
            .filter(|&r| r <= MAX_IN_FLIGHT_REFS)
            .ok_or(CapError::CapacityExceeded)?;
        slot.in_flight_refs = next_refs;
        Ok(OperationLease {
            domain_id: self.domain_id,
            slot_idx: token.slot_idx,
            generation: token.generation,
            resource: slot.resource,
        })
    }

    pub(crate) fn preflight_release_lease(
        &self,
        lease: &OperationLease,
    ) -> Result<(usize, u16, bool, Option<CapSlotRef>), CapError> {
        if lease.domain_id != self.domain_id {
            return Err(CapError::WrongDomain);
        }
        let idx = lease.slot_idx as usize;
        if idx >= MAX_HANDLES_PER_DOMAIN {
            return Err(CapError::InvalidHandle);
        }
        let slot = &self.slots[idx];
        if !matches!(
            slot.state,
            HandleSlotState::Live | HandleSlotState::Closing | HandleSlotState::TransferPending
        ) || slot.generation != lease.generation
        {
            return Err(CapError::StaleHandle);
        }
        let next_refs = slot
            .in_flight_refs
            .checked_sub(1)
            .ok_or(CapError::ArithmeticOverflow)?;
        let close_now = slot.state == HandleSlotState::Closing && next_refs == 0;
        Ok((idx, next_refs, close_now, slot.cap_link))
    }

    pub(crate) fn commit_release_lease(&mut self, idx: usize, next_refs: u16, close_now: bool) {
        self.slots[idx].in_flight_refs = next_refs;
        if close_now {
            self.retire_or_advance_slot(idx);
        }
    }

    pub(crate) fn preflight_close(
        &self,
        token: HandleToken,
        caller_lease: Option<&OperationLease>,
    ) -> Result<ClosePreflight, CapError> {
        let idx = self.validate_token(token)?;
        let slot = &self.slots[idx];
        if slot.state == HandleSlotState::Closing {
            return Ok(ClosePreflight::AlreadyClosing {
                remaining_refs: slot.in_flight_refs,
            });
        }
        if slot.state == HandleSlotState::TransferPending {
            return Err(CapError::InProgress);
        }
        let is_self_close = caller_lease.is_some_and(|l| {
            l.domain_id == self.domain_id
                && l.slot_idx == token.slot_idx
                && l.generation == token.generation
        });
        if slot.in_flight_refs > 0 || is_self_close {
            Ok(ClosePreflight::Defer {
                idx,
                remaining_refs: slot.in_flight_refs,
            })
        } else {
            Ok(ClosePreflight::Immediate {
                idx,
                cap_link: slot.cap_link,
            })
        }
    }

    pub(crate) fn commit_defer_close(&mut self, idx: usize) {
        self.slots[idx].state = HandleSlotState::Closing;
        self.live_count -= 1;
    }

    pub(crate) fn commit_immediate_close(&mut self, idx: usize) {
        self.live_count -= 1;
        self.retire_or_advance_slot(idx);
    }

    #[cfg(test)]
    pub(crate) fn close(
        &mut self,
        token: HandleToken,
        caller_lease: Option<&OperationLease>,
    ) -> Result<(CloseOutcome, Option<CapSlotRef>), CapError> {
        match self.preflight_close(token, caller_lease)? {
            ClosePreflight::AlreadyClosing { remaining_refs } => {
                Ok((CloseOutcome::DeferredInProgress { remaining_refs }, None))
            }
            ClosePreflight::Defer {
                idx,
                remaining_refs,
            } => {
                self.commit_defer_close(idx);
                Ok((
                    CloseOutcome::DeferredInProgress { remaining_refs },
                    self.slots[idx].cap_link,
                ))
            }
            ClosePreflight::Immediate { idx, cap_link } => {
                self.commit_immediate_close(idx);
                Ok((CloseOutcome::Closed, cap_link))
            }
        }
    }

    pub(crate) fn slot_ref(&self, idx: usize) -> &HandleSlot {
        &self.slots[idx]
    }

    pub(crate) fn slot_mut(&mut self, idx: usize) -> &mut HandleSlot {
        &mut self.slots[idx]
    }

    pub(crate) fn retire_or_advance_slot(&mut self, idx: usize) {
        if let Some(next_gen) = self.slots[idx].generation.checked_add(1) {
            self.slots[idx] = HandleSlot {
                state: HandleSlotState::Empty,
                generation: next_gen,
                resource: ResourceIdentity::none(),
                cap_link: None,
                in_flight_refs: 0,
            };
        } else {
            self.slots[idx] = HandleSlot {
                state: HandleSlotState::Retired,
                generation: u32::MAX,
                resource: ResourceIdentity::none(),
                cap_link: None,
                in_flight_refs: 0,
            };
        }
    }

    #[cfg(test)]
    pub(crate) fn force_max_generation_for_test(&mut self, slot_idx: usize) {
        if slot_idx < MAX_HANDLES_PER_DOMAIN && self.slots[slot_idx].state == HandleSlotState::Empty
        {
            self.slots[slot_idx].generation = u32::MAX;
        }
    }

    #[cfg(test)]
    pub(crate) fn slot_state_for_test(&self, slot_idx: usize) -> HandleSlotState {
        self.slots[slot_idx].state
    }

    #[cfg(test)]
    pub(crate) fn debug_verify_invariants(&self) {
        let counted = self
            .slots
            .iter()
            .filter(|s| {
                matches!(
                    s.state,
                    HandleSlotState::Live | HandleSlotState::TransferPending
                )
            })
            .count();
        assert_eq!(self.live_count, counted, "HandleTable live_count mismatch");
    }

    #[cfg(test)]
    pub(crate) fn slots_iter(&self) -> &[HandleSlot; MAX_HANDLES_PER_DOMAIN] {
        &self.slots
    }
}
