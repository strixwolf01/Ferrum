// SPDX-License-Identifier: GPL-2.0-or-later

//! Failure-atomic staged Capability Transfer (`Move` and `Derive`) (`WP-07`, `AC-01 §5`, `AC-04 §6`).
//!
//! Uses [`TransferCoordinator`] (`LockRank::TRANSFER_COORD = 35`) strictly ordered before
//! `CAP_DOMAIN (40)` and `REVOCATION (50)`, defining a single irreversible commit point and
//! recoverable [`CommitTransferResult::CommittedPendingInstall`] if post-commit installation
//! is interrupted or deferred.

use crate::sync::{LockRank, TaskLock};

use super::capability::{
    CapScope, CapSlotRef, CapSlotState, CapToken, LineageNodeRef, LineageState, RIGHT_DERIVE,
    RIGHT_TRANSFER, ResourceRights, RevocationAuthority,
};
use super::handle::{HandleSlotState, HandleToken};
use super::{CapError, DomainAuthority, DomainId, ResourceIdentity};

pub const MAX_TRANSFER_RESERVATIONS: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferMode {
    Move,
    Derive {
        rights: ResourceRights,
        scope: CapScope,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TransferTxId {
    pub(crate) slot_idx: u16,
    pub(crate) generation: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferTxState {
    Empty,
    PreparedSource,
    ReadyToCommit,
    Committed,
    Retired,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommitTransferResult {
    Installed { handle: HandleToken, cap: CapToken },
    CommittedPendingInstall { tx_id: TransferTxId },
}

#[derive(Clone, Copy)]
struct TransferTxRecord {
    state: TransferTxState,
    generation: u32,
    sender_domain: DomainId,
    receiver_domain: DomainId,
    src_handle_slot: u16,
    src_handle_gen: u32,
    src_cap_ref: CapSlotRef,
    dst_handle_slot: u16,
    dst_handle_gen: u32,
    dst_cap_slot: u16,
    dst_cap_gen: u32,
    resource: ResourceIdentity,
    rights: ResourceRights,
    scope: CapScope,
    lineage: LineageNodeRef,
    is_move: bool,
}

impl TransferTxRecord {
    const fn empty() -> Self {
        Self {
            state: TransferTxState::Empty,
            generation: 1,
            sender_domain: DomainId(0),
            receiver_domain: DomainId(0),
            src_handle_slot: 0,
            src_handle_gen: 0,
            src_cap_ref: CapSlotRef {
                slot_idx: 0,
                generation: 0,
            },
            dst_handle_slot: 0,
            dst_handle_gen: 0,
            dst_cap_slot: 0,
            dst_cap_gen: 0,
            resource: ResourceIdentity::none(),
            rights: ResourceRights::none(),
            scope: CapScope::Full,
            lineage: LineageNodeRef {
                idx: 0,
                generation: 0,
            },
            is_move: false,
        }
    }
}

pub struct TransferCoordinatorInner {
    records: [TransferTxRecord; MAX_TRANSFER_RESERVATIONS],
    #[cfg(test)]
    fail_post_commit_install_once: bool,
}

impl TransferCoordinatorInner {
    const fn new() -> Self {
        Self {
            records: [TransferTxRecord::empty(); MAX_TRANSFER_RESERVATIONS],
            #[cfg(test)]
            fail_post_commit_install_once: false,
        }
    }

    fn validate_tx(&self, tx_id: TransferTxId) -> Result<usize, CapError> {
        let idx = tx_id.slot_idx as usize;
        if idx >= MAX_TRANSFER_RESERVATIONS {
            return Err(CapError::InvalidHandle);
        }
        let rec = &self.records[idx];
        match rec.state {
            TransferTxState::Empty => {
                if rec.generation != tx_id.generation {
                    Err(CapError::StaleHandle)
                } else {
                    Err(CapError::InvalidHandle)
                }
            }
            TransferTxState::Retired => Err(CapError::StaleHandle),
            _ if rec.generation != tx_id.generation => Err(CapError::StaleHandle),
            _ => Ok(idx),
        }
    }

    fn retire_or_advance_tx(&mut self, idx: usize) {
        if let Some(next_gen) = self.records[idx].generation.checked_add(1) {
            self.records[idx] = TransferTxRecord::empty();
            self.records[idx].generation = next_gen;
        } else {
            self.records[idx] = TransferTxRecord::empty();
            self.records[idx].state = TransferTxState::Retired;
            self.records[idx].generation = u32::MAX;
        }
    }
}

/// Bounded coordinator for staged capability transfers (`LockRank::TRANSFER_COORD = 35`).
pub struct TransferCoordinator {
    inner: TaskLock<TransferCoordinatorInner>,
}

impl TransferCoordinator {
    pub const fn new() -> Self {
        Self {
            inner: TaskLock::new(LockRank::TRANSFER_COORD, TransferCoordinatorInner::new()),
        }
    }

    fn with_inner<R>(
        &self,
        f: impl FnOnce(&mut TransferCoordinatorInner) -> R,
    ) -> Result<R, CapError> {
        let mut guard = self.inner.try_lock()?;
        Ok(f(&mut guard))
    }

    #[cfg(test)]
    pub(crate) fn inject_post_commit_install_failure_once(&self) {
        let _ = self.with_inner(|c| {
            c.fail_post_commit_install_once = true;
        });
    }

    #[cfg(test)]
    pub(crate) fn tx_state_for_test(
        &self,
        tx_id: TransferTxId,
    ) -> Result<TransferTxState, CapError> {
        self.with_inner(|c| {
            let idx = c.validate_tx(tx_id)?;
            Ok(c.records[idx].state)
        })?
    }

    #[cfg(test)]
    pub(crate) fn active_tx_count_for_test(&self) -> usize {
        self.with_inner(|c| {
            c.records
                .iter()
                .filter(|r| !matches!(r.state, TransferTxState::Empty | TransferTxState::Retired))
                .count()
        })
        .unwrap()
    }
}

impl Default for TransferCoordinator {
    fn default() -> Self {
        Self::new()
    }
}

/// Step 1: Validates `(source_handle, source_cap)` and allocates a staged `PreparedSource`
/// transfer record without exposing anything to the receiver.
pub fn reserve_transfer_source(
    coord: &TransferCoordinator,
    sender: &DomainAuthority,
    revocation: &RevocationAuthority,
    source_handle: HandleToken,
    source_cap: CapToken,
    mode: TransferMode,
) -> Result<TransferTxId, CapError> {
    if source_handle.domain_id != sender.domain_id() || source_cap.domain_id != sender.domain_id() {
        return Err(CapError::WrongDomain);
    }
    coord.with_inner(|c| {
        let Some(tx_idx) = c
            .records
            .iter()
            .position(|r| r.state == TransferTxState::Empty)
        else {
            return Err(CapError::CapacityExceeded);
        };
        let tx_gen = c.records[tx_idx].generation;

        sender.with_inner(|dom| {
            let h_idx = dom.handles.validate_token(source_handle)?;
            if dom.handles.slot_ref(h_idx).state != HandleSlotState::Live {
                return Err(CapError::InvalidHandle);
            }
            let Some(cap_ref) = dom.handles.slot_ref(h_idx).cap_link else {
                return Err(CapError::AccessDenied);
            };
            if cap_ref.slot_idx != source_cap.slot_idx
                || cap_ref.generation != source_cap.generation
            {
                return Err(CapError::AccessDenied);
            }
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
                let (rights, scope, lineage, is_move) = match mode {
                    TransferMode::Move => {
                        dom.handles.slot_mut(h_idx).state = HandleSlotState::TransferPending;
                        dom.caps.get_mut_by_ref(cap_ref)?.state = CapSlotState::TransferPending;
                        (cap.rights, cap.scope, cap.lineage, true)
                    }
                    TransferMode::Derive { rights, scope } => {
                        let derive_req = ResourceRights::new(cap.resource.kind, RIGHT_DERIVE)?;
                        if !cap.rights.contains(derive_req) {
                            return Err(CapError::AccessDenied);
                        }
                        if !rights.is_subset_of(cap.rights)
                            || !scope.is_narrower_or_equal(&cap.scope)
                        {
                            return Err(CapError::AccessDenied);
                        }
                        let child_lineage = rev.alloc_child(cap.lineage, LineageState::Reserved)?;
                        (rights, scope, child_lineage, false)
                    }
                };
                c.records[tx_idx] = TransferTxRecord {
                    state: TransferTxState::PreparedSource,
                    generation: tx_gen,
                    sender_domain: dom.domain_id,
                    receiver_domain: DomainId(0),
                    src_handle_slot: source_handle.slot_idx,
                    src_handle_gen: source_handle.generation,
                    src_cap_ref: cap_ref,
                    dst_handle_slot: 0,
                    dst_handle_gen: 0,
                    dst_cap_slot: 0,
                    dst_cap_gen: 0,
                    resource: cap.resource,
                    rights,
                    scope,
                    lineage,
                    is_move,
                };
                Ok(TransferTxId {
                    slot_idx: tx_idx as u16,
                    generation: tx_gen,
                })
            })?
        })?
    })?
}

/// Step 2: Reserves receiver-local Handle and Capability slots (invisible until commit)
/// and transitions `tx_id` to `ReadyToCommit`.
pub fn reserve_transfer_destination(
    coord: &TransferCoordinator,
    receiver: &DomainAuthority,
    tx_id: TransferTxId,
) -> Result<(), CapError> {
    coord.with_inner(|c| {
        let tx_idx = c.validate_tx(tx_id)?;
        if c.records[tx_idx].state != TransferTxState::PreparedSource {
            return Err(CapError::InvalidHandle);
        }
        receiver.with_inner(|dom| {
            let (h_idx, h_gen) = dom.handles.reserve_slot()?;
            let (c_idx, c_gen) = match dom.caps.reserve_slot() {
                Ok(pair) => pair,
                Err(e) => {
                    dom.handles.abort_reserved(h_idx, h_gen)?;
                    return Err(e);
                }
            };
            let rec = &mut c.records[tx_idx];
            rec.state = TransferTxState::ReadyToCommit;
            rec.receiver_domain = dom.domain_id;
            rec.dst_handle_slot = h_idx;
            rec.dst_handle_gen = h_gen;
            rec.dst_cap_slot = c_idx;
            rec.dst_cap_gen = c_gen;
            Ok(())
        })?
    })?
}

/// Aborts a pre-commit transfer reservation, restoring sender authority and
/// releasing receiver reservations. Fails with `TransferCommitted` if already committed.
pub fn abort_transfer(
    coord: &TransferCoordinator,
    sender: &DomainAuthority,
    receiver: Option<&DomainAuthority>,
    revocation: &RevocationAuthority,
    tx_id: TransferTxId,
) -> Result<(), CapError> {
    coord.with_inner(|c| {
        let tx_idx = c.validate_tx(tx_id)?;
        let rec = c.records[tx_idx];
        if rec.state == TransferTxState::Committed {
            return Err(CapError::TransferCommitted);
        }
        if rec.sender_domain != sender.domain_id() {
            return Err(CapError::WrongDomain);
        }
        if rec.state == TransferTxState::ReadyToCommit {
            let Some(recv) = receiver else {
                return Err(CapError::WrongDomain);
            };
            if rec.receiver_domain != recv.domain_id() {
                return Err(CapError::WrongDomain);
            }
            recv.with_inner(|r_dom| {
                r_dom
                    .handles
                    .abort_reserved(rec.dst_handle_slot, rec.dst_handle_gen)?;
                r_dom
                    .caps
                    .abort_reserved(rec.dst_cap_slot, rec.dst_cap_gen)?;
                Ok::<(), CapError>(())
            })??;
        }
        sender.with_inner(|s_dom| {
            if rec.is_move {
                let h_idx = rec.src_handle_slot as usize;
                let h_slot = s_dom.handles.slot_mut(h_idx);
                if h_slot.state == HandleSlotState::TransferPending
                    && h_slot.generation == rec.src_handle_gen
                {
                    h_slot.state = HandleSlotState::Live;
                }
                if let Ok(cap_slot) = s_dom.caps.get_mut_by_ref(rec.src_cap_ref)
                    && cap_slot.state == CapSlotState::TransferPending
                {
                    cap_slot.state = CapSlotState::Active;
                }
                Ok(())
            } else {
                revocation.with_authority(|rev| rev.release_unlinked_reserved(rec.lineage))?
            }
        })??;
        c.retire_or_advance_tx(tx_idx);
        Ok(())
    })?
}

/// Step 3: Failure-atomic commit with one irreversible commit point (`Committed`).
///
/// Pre-validates receiver availability and reserved slots BEFORE mutating sender.
/// If source is revoked before the commit point, aborts cleanly leaving zero leaked
/// or duplicated authority. If post-commit receiver installation fails, retains the
/// committed record in `Committed` and returns `CommittedPendingInstall { tx_id }`
/// for idempotent recovery via [`complete_committed_transfer`].
pub fn commit_transfer(
    coord: &TransferCoordinator,
    sender: &DomainAuthority,
    receiver: &DomainAuthority,
    revocation: &RevocationAuthority,
    tx_id: TransferTxId,
) -> Result<CommitTransferResult, CapError> {
    coord.with_inner(|c| {
        let tx_idx = c.validate_tx(tx_id)?;
        let rec = c.records[tx_idx];
        if rec.state == TransferTxState::Committed {
            return Err(CapError::TransferCommitted);
        }
        if rec.state != TransferTxState::ReadyToCommit {
            return Err(CapError::TransferNotCommitted);
        }
        if rec.sender_domain != sender.domain_id() || rec.receiver_domain != receiver.domain_id() {
            return Err(CapError::WrongDomain);
        }

        // Pre-commit check: verify receiver lock & reserved slots BEFORE irreversible commit.
        receiver.with_inner(|r_dom| {
            r_dom
                .handles
                .check_reserved(rec.dst_handle_slot, rec.dst_handle_gen)?;
            r_dom.caps.check_reserved(rec.dst_cap_slot, rec.dst_cap_gen)
        })??;

        // Irreversible commit point (coord -> sender -> revocation).
        let commit_res: Result<(), CapError> = sender.with_inner(|s_dom| {
            revocation.with_authority(|rev| {
                if rec.is_move {
                    rev.validate_active(rec.lineage)?;
                    let h_idx = rec.src_handle_slot as usize;
                    let h_slot = s_dom.handles.slot_ref(h_idx);
                    if h_slot.state != HandleSlotState::TransferPending
                        || h_slot.generation != rec.src_handle_gen
                    {
                        return Err(CapError::TransferNotCommitted);
                    }
                    s_dom.handles.consume_live_slot(h_idx)?;
                    s_dom.caps.retire_or_advance_slot(rec.src_cap_ref)?;
                    Ok::<(), CapError>(())
                } else {
                    rev.activate_reserved(rec.lineage)
                }
            })?
        })?;

        if let Err(e) = commit_res {
            // Pre-commit failure (e.g., source revoked): abort cleanly with zero loss/duplication.
            let _ = receiver.with_inner(|r_dom| {
                let _ = r_dom
                    .handles
                    .abort_reserved(rec.dst_handle_slot, rec.dst_handle_gen);
                let _ = r_dom.caps.abort_reserved(rec.dst_cap_slot, rec.dst_cap_gen);
            });
            if rec.is_move {
                let _ = sender.with_inner(|s_dom| {
                    let h_idx = rec.src_handle_slot as usize;
                    let h_slot = s_dom.handles.slot_mut(h_idx);
                    if h_slot.state == HandleSlotState::TransferPending
                        && h_slot.generation == rec.src_handle_gen
                    {
                        h_slot.state = HandleSlotState::Live;
                    }
                    if let Ok(cap_slot) = s_dom.caps.get_mut_by_ref(rec.src_cap_ref)
                        && cap_slot.state == CapSlotState::TransferPending
                    {
                        cap_slot.state = CapSlotState::Active;
                    }
                });
            } else {
                let _ = revocation.with_authority(|rev| rev.release_unlinked_reserved(rec.lineage));
            }
            c.retire_or_advance_tx(tx_idx);
            return Err(e);
        }

        // Sender authority has now irreversibly transitioned: latch `Committed`.
        c.records[tx_idx].state = TransferTxState::Committed;

        #[cfg(test)]
        if c.fail_post_commit_install_once {
            c.fail_post_commit_install_once = false;
            return Ok(CommitTransferResult::CommittedPendingInstall { tx_id });
        }

        // Post-commit installation into receiver. If receiver lock or slot fails after commit,
        // `Committed` record remains intact for idempotent `complete_committed_transfer`.
        match install_into_receiver(receiver, &rec) {
            Ok((handle, cap)) => {
                c.retire_or_advance_tx(tx_idx);
                Ok(CommitTransferResult::Installed { handle, cap })
            }
            Err(_) => Ok(CommitTransferResult::CommittedPendingInstall { tx_id }),
        }
    })?
}

/// Idempotently completes installation for a transfer in `Committed` state.
pub fn complete_committed_transfer(
    coord: &TransferCoordinator,
    receiver: &DomainAuthority,
    tx_id: TransferTxId,
) -> Result<(HandleToken, CapToken), CapError> {
    coord.with_inner(|c| {
        let tx_idx = c.validate_tx(tx_id)?;
        let rec = c.records[tx_idx];
        if rec.state != TransferTxState::Committed {
            return Err(CapError::TransferNotCommitted);
        }
        if rec.receiver_domain != receiver.domain_id() {
            return Err(CapError::WrongDomain);
        }
        let installed = install_into_receiver_or_fallback(receiver, &rec)?;
        c.retire_or_advance_tx(tx_idx);
        Ok(installed)
    })?
}

fn install_into_receiver(
    receiver: &DomainAuthority,
    rec: &TransferTxRecord,
) -> Result<(HandleToken, CapToken), CapError> {
    receiver.with_inner(|r_dom| {
        let (cap_tok, cap_ref) = r_dom.caps.commit_reserved(
            rec.dst_cap_slot,
            rec.dst_cap_gen,
            rec.resource,
            rec.rights,
            rec.scope,
            rec.lineage,
        )?;
        let h_tok = r_dom.handles.commit_reserved(
            rec.dst_handle_slot,
            rec.dst_handle_gen,
            rec.resource,
            Some(cap_ref),
        )?;
        Ok((h_tok, cap_tok))
    })?
}

fn install_into_receiver_or_fallback(
    receiver: &DomainAuthority,
    rec: &TransferTxRecord,
) -> Result<(HandleToken, CapToken), CapError> {
    if let Ok(pair) = install_into_receiver(receiver, rec) {
        return Ok(pair);
    }
    receiver.with_inner(|r_dom| {
        if !r_dom.handles.has_empty_slot() || !r_dom.caps.has_empty_slot() {
            return Err(CapError::CapacityExceeded);
        }
        let (cap_tok, cap_ref) =
            r_dom
                .caps
                .insert(rec.resource, rec.rights, rec.scope, rec.lineage)?;
        let h_tok = r_dom.handles.insert(rec.resource, Some(cap_ref))?;
        Ok((h_tok, cap_tok))
    })?
}
