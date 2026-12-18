// SPDX-License-Identifier: GPL-2.0-or-later

//! Staged Capability Transfer primitives (`Move` and `Derive`) (`WP-07`, `AC-01 §5`, `AC-04 §6`).
//!
//! Designed for future WP-09 composition (`reserve_source` -> Channel reservation ->
//! `reserve_destination` -> `commit_transfer`) without reversing lock order or holding
//! locks across blocking work.

use super::capability::{
    CapScope, CapSlotRef, CapSlotState, LineageNodeRef, LineageState, RIGHT_DERIVE, RIGHT_TRANSFER,
    ResourceRights, RevocationAuthority,
};
use super::handle::{HandleSlotState, HandleToken};
use super::{CapError, DomainAuthority, DomainId, ResourceIdentity};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferMode {
    Move,
    Derive {
        rights: ResourceRights,
        scope: CapScope,
    },
}

/// Sender-side staged reservation. Must be either committed or aborted.
#[derive(Debug, PartialEq, Eq)]
pub struct SourceTransferReservation {
    pub(crate) sender_domain: DomainId,
    pub(crate) handle_slot_idx: u16,
    pub(crate) handle_generation: u32,
    pub(crate) cap_ref: CapSlotRef,
    pub(crate) resource: ResourceIdentity,
    pub(crate) rights: ResourceRights,
    pub(crate) scope: CapScope,
    pub(crate) lineage: LineageNodeRef,
    pub(crate) is_move: bool,
}

/// Receiver-side staged Handle + Capability slot reservation (invisible until commit).
#[derive(Debug, PartialEq, Eq)]
pub struct DestTransferReservation {
    pub(crate) receiver_domain: DomainId,
    pub(crate) handle_slot_idx: u16,
    pub(crate) handle_generation: u32,
    pub(crate) cap_slot_idx: u16,
    pub(crate) cap_generation: u32,
}

/// Step 1: Validates `source_handle`, `TRANSFER` (and `DERIVE` if deriving),
/// and reserves sender authority without exposing anything to the receiver.
pub fn reserve_transfer_source(
    sender: &DomainAuthority,
    revocation: &RevocationAuthority,
    source_handle: HandleToken,
    mode: TransferMode,
) -> Result<SourceTransferReservation, CapError> {
    sender.with_inner(|dom| {
        let h_idx = dom.handles.validate_token(source_handle)?;
        if dom.handles.slot_ref(h_idx).state != HandleSlotState::Live {
            return Err(CapError::InvalidHandle);
        }
        let Some(cap_ref) = dom.handles.slot_ref(h_idx).cap_link else {
            return Err(CapError::AccessDenied);
        };
        let cap = *dom.caps.get_by_ref(cap_ref)?;
        if cap.state != CapSlotState::Active {
            return Err(CapError::InProgress);
        }
        let transfer_req = ResourceRights::new(cap.resource.kind, RIGHT_TRANSFER)?;
        if !cap.rights.contains(transfer_req) {
            return Err(CapError::AccessDenied);
        }

        revocation.with_authority(|rev| {
            rev.validate_active(cap.lineage)?;
            match mode {
                TransferMode::Move => {
                    dom.handles.slot_mut(h_idx).state = HandleSlotState::TransferPending;
                    dom.caps.get_mut_by_ref(cap_ref)?.state = CapSlotState::TransferPending;
                    Ok(SourceTransferReservation {
                        sender_domain: dom.domain_id,
                        handle_slot_idx: source_handle.slot_idx,
                        handle_generation: source_handle.generation,
                        cap_ref,
                        resource: cap.resource,
                        rights: cap.rights,
                        scope: cap.scope,
                        lineage: cap.lineage,
                        is_move: true,
                    })
                }
                TransferMode::Derive { rights, scope } => {
                    let derive_req = ResourceRights::new(cap.resource.kind, RIGHT_DERIVE)?;
                    if !cap.rights.contains(derive_req) {
                        return Err(CapError::AccessDenied);
                    }
                    if !rights.is_subset_of(cap.rights) || !scope.is_narrower_or_equal(&cap.scope) {
                        return Err(CapError::AccessDenied);
                    }
                    let child_lineage = rev.alloc_child(cap.lineage, LineageState::Reserved)?;
                    Ok(SourceTransferReservation {
                        sender_domain: dom.domain_id,
                        handle_slot_idx: source_handle.slot_idx,
                        handle_generation: source_handle.generation,
                        cap_ref,
                        resource: cap.resource,
                        rights,
                        scope,
                        lineage: child_lineage,
                        is_move: false,
                    })
                }
            }
        })?
    })?
}

/// Step 2: Reserves receiver-local Handle and Capability slots (invisible to lookup).
pub fn reserve_transfer_destination(
    receiver: &DomainAuthority,
) -> Result<DestTransferReservation, CapError> {
    receiver.with_inner(|dom| {
        let (h_idx, h_gen) = dom.handles.reserve_slot()?;
        let (c_idx, c_gen) = match dom.caps.reserve_slot() {
            Ok(pair) => pair,
            Err(e) => {
                let _ = dom.handles.abort_reserved(h_idx, h_gen);
                return Err(e);
            }
        };
        Ok(DestTransferReservation {
            receiver_domain: dom.domain_id,
            handle_slot_idx: h_idx,
            handle_generation: h_gen,
            cap_slot_idx: c_idx,
            cap_generation: c_gen,
        })
    })?
}

/// Aborts a staged sender reservation, leaving sender authority completely intact.
pub fn abort_source_transfer(
    sender: &DomainAuthority,
    revocation: &RevocationAuthority,
    res: SourceTransferReservation,
) -> Result<(), CapError> {
    if res.sender_domain != sender.domain_id() {
        return Err(CapError::WrongDomain);
    }
    sender.with_inner(|dom| {
        if res.is_move {
            let h_idx = res.handle_slot_idx as usize;
            let h_slot = dom.handles.slot_mut(h_idx);
            if h_slot.state == HandleSlotState::TransferPending
                && h_slot.generation == res.handle_generation
            {
                h_slot.state = HandleSlotState::Live;
            }
            if let Ok(cap_slot) = dom.caps.get_mut_by_ref(res.cap_ref)
                && cap_slot.state == CapSlotState::TransferPending
            {
                cap_slot.state = CapSlotState::Active;
            }
            Ok(())
        } else {
            revocation.with_authority(|rev| rev.release_unlinked_reserved(res.lineage))?
        }
    })?
}

/// Aborts a staged receiver reservation without exposing any authority.
pub fn abort_destination_transfer(
    receiver: &DomainAuthority,
    res: DestTransferReservation,
) -> Result<(), CapError> {
    if res.receiver_domain != receiver.domain_id() {
        return Err(CapError::WrongDomain);
    }
    receiver.with_inner(|dom| {
        dom.handles
            .abort_reserved(res.handle_slot_idx, res.handle_generation)?;
        dom.caps
            .abort_reserved(res.cap_slot_idx, res.cap_generation)?;
        Ok(())
    })?
}

/// Step 3: Atomically commits a staged transfer, producing one unambiguous receiver
/// [`HandleToken`]. After `Move` commit, sender authority is permanently invalidated.
pub fn commit_transfer(
    sender: &DomainAuthority,
    receiver: &DomainAuthority,
    revocation: &RevocationAuthority,
    source: SourceTransferReservation,
    dest: DestTransferReservation,
) -> Result<HandleToken, CapError> {
    if source.sender_domain != sender.domain_id() || dest.receiver_domain != receiver.domain_id() {
        return Err(CapError::WrongDomain);
    }

    // Phase 1 (Sender -> RevocationAuthority): commit source atomically.
    sender.with_inner(|s_dom| {
        revocation.with_authority(|rev| {
            if source.is_move {
                rev.validate_active(source.lineage)?;
                let h_idx = source.handle_slot_idx as usize;
                let h_slot = s_dom.handles.slot_ref(h_idx);
                if h_slot.state != HandleSlotState::TransferPending
                    || h_slot.generation != source.handle_generation
                {
                    return Err(CapError::TransferNotCommitted);
                }
                s_dom.handles.retire_or_advance_slot(h_idx);
                s_dom.caps.retire_or_advance_slot(source.cap_ref)?;
                Ok(())
            } else {
                rev.activate_reserved(source.lineage)
            }
        })?
    })??;

    // Phase 2 (Receiver): publish into pre-reserved slots (guaranteed available).
    receiver.with_inner(|r_dom| {
        let (_cap_tok, cap_ref) = r_dom.caps.commit_reserved(
            dest.cap_slot_idx,
            dest.cap_generation,
            source.resource,
            source.rights,
            source.scope,
            source.lineage,
        )?;
        r_dom.handles.commit_reserved(
            dest.handle_slot_idx,
            dest.handle_generation,
            source.resource,
            Some(cap_ref),
        )
    })?
}
