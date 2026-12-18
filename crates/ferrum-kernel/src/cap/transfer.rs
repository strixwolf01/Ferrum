// SPDX-License-Identifier: GPL-2.0-or-later

//! Failure-atomic staged Capability Transfer (`Move` and `Derive`) (`WP-07`, `AC-01 §5`, `AC-04 §6`).
//!
//! Transaction state machine (`TransferTxState`):
//! `Empty -> Prepared -> ReadyToCommit -> Committed -> InstalledPendingAcknowledgment -> Acknowledged -> Empty|Retired`,
//! with retryable pre-commit `Aborting -> Aborted -> Empty|Retired` and fail-closed `Quarantined`.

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
    Prepared,
    ReadyToCommit,
    Aborting,
    Aborted,
    Committed,
    InstalledPendingAcknowledgment,
    Acknowledged,
    Quarantined,
    Retired,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommitTransferResult {
    InstalledPendingAck {
        tx_id: TransferTxId,
        handle: HandleToken,
        cap: CapToken,
    },
    CommittedPendingInstall {
        tx_id: TransferTxId,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AckOutcome {
    Acknowledged,
    AlreadyAcknowledged,
}

#[derive(Clone, Copy)]
struct TransferTxRecord {
    state: TransferTxState,
    generation: u32,
    last_acked_gen: u32,
    sender_domain: DomainId,
    receiver_domain: DomainId,
    src_handle_slot: u16,
    src_handle_gen: u32,
    src_cap_ref: CapSlotRef,
    dst_handle_slot: u16,
    dst_handle_gen: u32,
    dst_cap_slot: u16,
    dst_cap_gen: u32,
    installed_handle: Option<HandleToken>,
    installed_cap: Option<CapToken>,
    dst_cleaned: bool,
    src_cleaned: bool,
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
            last_acked_gen: 0,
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
            installed_handle: None,
            installed_cap: None,
            dst_cleaned: false,
            src_cleaned: false,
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
    #[cfg(test)]
    fail_handle_commit_after_cap_once: bool,
    #[cfg(test)]
    fail_cleanup_src_once: bool,
    #[cfg(test)]
    fail_cleanup_dst_once: bool,
}

impl TransferCoordinatorInner {
    const fn new() -> Self {
        Self {
            records: [TransferTxRecord::empty(); MAX_TRANSFER_RESERVATIONS],
            #[cfg(test)]
            fail_post_commit_install_once: false,
            #[cfg(test)]
            fail_handle_commit_after_cap_once: false,
            #[cfg(test)]
            fail_cleanup_src_once: false,
            #[cfg(test)]
            fail_cleanup_dst_once: false,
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

    fn retire_or_advance_tx(&mut self, idx: usize, acked_gen: Option<u32>) {
        let last_acked_gen = acked_gen.unwrap_or(self.records[idx].last_acked_gen);
        if let Some(next_gen) = self.records[idx].generation.checked_add(1) {
            self.records[idx] = TransferTxRecord::empty();
            self.records[idx].generation = next_gen;
            self.records[idx].last_acked_gen = last_acked_gen;
        } else {
            self.records[idx] = TransferTxRecord::empty();
            self.records[idx].state = TransferTxState::Retired;
            self.records[idx].generation = u32::MAX;
            self.records[idx].last_acked_gen = last_acked_gen;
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
    #[allow(dead_code)]
    pub(crate) fn inject_post_commit_install_failure_once(&self) {
        let _ = self.with_inner(|c| c.fail_post_commit_install_once = true);
    }

    #[cfg(test)]
    pub(crate) fn inject_handle_commit_after_cap_failure_once(&self) {
        let _ = self.with_inner(|c| c.fail_handle_commit_after_cap_once = true);
    }

    #[cfg(test)]
    pub(crate) fn inject_cleanup_failures(&self, fail_dst: bool, fail_src: bool) {
        let _ = self.with_inner(|c| {
            c.fail_cleanup_dst_once = fail_dst;
            c.fail_cleanup_src_once = fail_src;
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

/// Step 1: Validates `(source_handle, source_cap)` and allocates a staged `Prepared`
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
                    state: TransferTxState::Prepared,
                    generation: tx_gen,
                    last_acked_gen: c.records[tx_idx].last_acked_gen,
                    sender_domain: dom.domain_id,
                    receiver_domain: DomainId(0),
                    src_handle_slot: source_handle.slot_idx,
                    src_handle_gen: source_handle.generation,
                    src_cap_ref: cap_ref,
                    dst_handle_slot: 0,
                    dst_handle_gen: 0,
                    dst_cap_slot: 0,
                    dst_cap_gen: 0,
                    installed_handle: None,
                    installed_cap: None,
                    dst_cleaned: true,
                    src_cleaned: false,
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
        if c.records[tx_idx].state != TransferTxState::Prepared {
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
            rec.dst_cleaned = false;
            Ok(())
        })?
    })?
}

fn run_pre_commit_cleanup(
    c: &mut TransferCoordinatorInner,
    tx_idx: usize,
    sender: &DomainAuthority,
    receiver: Option<&DomainAuthority>,
    revocation: &RevocationAuthority,
) -> Result<(), CapError> {
    c.records[tx_idx].state = TransferTxState::Aborting;
    let rec = c.records[tx_idx];

    if !rec.dst_cleaned {
        #[cfg(test)]
        if c.fail_cleanup_dst_once {
            c.fail_cleanup_dst_once = false;
            return Err(CapError::InProgress);
        }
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
        c.records[tx_idx].dst_cleaned = true;
    }

    if !rec.src_cleaned {
        #[cfg(test)]
        if c.fail_cleanup_src_once {
            c.fail_cleanup_src_once = false;
            return Err(CapError::InProgress);
        }
        sender.with_inner(|s_dom| {
            if rec.is_move {
                let h_idx = rec.src_handle_slot as usize;
                let h_slot = s_dom.handles.slot_mut(h_idx);
                if h_slot.state != HandleSlotState::TransferPending
                    || h_slot.generation != rec.src_handle_gen
                {
                    return Err(CapError::StaleHandle);
                }
                let cap_slot = s_dom.caps.get_mut_by_ref(rec.src_cap_ref)?;
                if cap_slot.state != CapSlotState::TransferPending {
                    return Err(CapError::StaleHandle);
                }
                h_slot.state = HandleSlotState::Live;
                cap_slot.state = CapSlotState::Active;
                Ok(())
            } else {
                revocation.with_authority(|rev| rev.release_unlinked_reserved(rec.lineage))?
            }
        })??;
        c.records[tx_idx].src_cleaned = true;
    }

    c.records[tx_idx].state = TransferTxState::Aborted;
    c.retire_or_advance_tx(tx_idx, None);
    Ok(())
}

/// Idempotent, retryable abort of a pre-commit transfer reservation.
/// Never retires the record until both destination and source cleanup succeed.
pub fn abort_transfer(
    coord: &TransferCoordinator,
    sender: &DomainAuthority,
    receiver: Option<&DomainAuthority>,
    revocation: &RevocationAuthority,
    tx_id: TransferTxId,
) -> Result<(), CapError> {
    coord.with_inner(|c| {
        let tx_idx = c.validate_tx(tx_id)?;
        let state = c.records[tx_idx].state;
        if matches!(
            state,
            TransferTxState::Committed
                | TransferTxState::InstalledPendingAcknowledgment
                | TransferTxState::Acknowledged
        ) {
            return Err(CapError::TransferCommitted);
        }
        if state == TransferTxState::Quarantined {
            return Err(CapError::ResourceQuarantined);
        }
        if c.records[tx_idx].sender_domain != sender.domain_id() {
            return Err(CapError::WrongDomain);
        }
        run_pre_commit_cleanup(c, tx_idx, sender, receiver, revocation)
    })?
}

/// Step 3: Failure-atomic commit with one irreversible commit point (`Committed`).
///
/// On success, returns `InstalledPendingAck { tx_id, handle, cap }`; the caller
/// must invoke [`acknowledge_transfer`] to retire `tx_id`. If post-commit receiver
/// installation fails, returns `CommittedPendingInstall { tx_id }` for idempotent
/// recovery via [`complete_committed_transfer`].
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
        if matches!(
            rec.state,
            TransferTxState::Committed
                | TransferTxState::InstalledPendingAcknowledgment
                | TransferTxState::Acknowledged
        ) {
            return Err(CapError::TransferCommitted);
        }
        if rec.state != TransferTxState::ReadyToCommit {
            return Err(CapError::TransferNotCommitted);
        }
        if rec.sender_domain != sender.domain_id() || rec.receiver_domain != receiver.domain_id() {
            return Err(CapError::WrongDomain);
        }

        // Pre-commit check: verify receiver lock & BOTH reserved slots BEFORE irreversible commit.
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
                    Ok(())
                } else {
                    rev.activate_reserved(rec.lineage)
                }
            })?
        })?;

        if let Err(e) = commit_res {
            // Pre-commit failure: run failure-safe cleanup; remain `Aborting` if cleanup fails!
            let _ = run_pre_commit_cleanup(c, tx_idx, sender, Some(receiver), revocation);
            return Err(e);
        }

        // Irreversible commit point crossed: latch `Committed`.
        c.records[tx_idx].state = TransferTxState::Committed;

        #[cfg(test)]
        if c.fail_post_commit_install_once {
            c.fail_post_commit_install_once = false;
            return Ok(CommitTransferResult::CommittedPendingInstall { tx_id });
        }

        let fail_handle_once = {
            #[cfg(test)]
            {
                let v = c.fail_handle_commit_after_cap_once;
                c.fail_handle_commit_after_cap_once = false;
                v
            }
            #[cfg(not(test))]
            {
                false
            }
        };

        match install_into_receiver(receiver, &c.records[tx_idx], fail_handle_once) {
            Ok((handle, cap)) => {
                c.records[tx_idx].state = TransferTxState::InstalledPendingAcknowledgment;
                c.records[tx_idx].installed_handle = Some(handle);
                c.records[tx_idx].installed_cap = Some(cap);
                Ok(CommitTransferResult::InstalledPendingAck { tx_id, handle, cap })
            }
            Err(_) => Ok(CommitTransferResult::CommittedPendingInstall { tx_id }),
        }
    })?
}

/// Idempotently completes installation for `Committed` transactions or returns
/// the exact previously installed `(HandleToken, CapToken)` for
/// `InstalledPendingAcknowledgment` without allocating any second slot.
pub fn complete_committed_transfer(
    coord: &TransferCoordinator,
    receiver: &DomainAuthority,
    tx_id: TransferTxId,
) -> Result<(HandleToken, CapToken), CapError> {
    coord.with_inner(|c| {
        let tx_idx = c.validate_tx(tx_id)?;
        let rec = c.records[tx_idx];
        if rec.receiver_domain != receiver.domain_id() {
            return Err(CapError::WrongDomain);
        }
        match rec.state {
            TransferTxState::InstalledPendingAcknowledgment => {
                let (Some(h), Some(cap)) = (rec.installed_handle, rec.installed_cap) else {
                    c.records[tx_idx].state = TransferTxState::Quarantined;
                    return Err(CapError::ResourceQuarantined);
                };
                Ok((h, cap))
            }
            TransferTxState::Committed => {
                let (handle, cap) = install_into_receiver(receiver, &rec, false)?;
                c.records[tx_idx].state = TransferTxState::InstalledPendingAcknowledgment;
                c.records[tx_idx].installed_handle = Some(handle);
                c.records[tx_idx].installed_cap = Some(cap);
                Ok((handle, cap))
            }
            _ => Err(CapError::TransferNotCommitted),
        }
    })?
}

/// Explicitly acknowledges receipt of `(HandleToken, CapToken)` and retires `tx_id`.
/// Duplicate acknowledgments return `Ok(AckOutcome::AlreadyAcknowledged)`.
pub fn acknowledge_transfer(
    coord: &TransferCoordinator,
    tx_id: TransferTxId,
) -> Result<AckOutcome, CapError> {
    coord.with_inner(|c| {
        let idx = tx_id.slot_idx as usize;
        if idx >= MAX_TRANSFER_RESERVATIONS {
            return Err(CapError::InvalidHandle);
        }
        let rec = &c.records[idx];
        if rec.last_acked_gen == tx_id.generation
            && (rec.state == TransferTxState::Empty || rec.state == TransferTxState::Retired)
        {
            return Ok(AckOutcome::AlreadyAcknowledged);
        }
        let tx_idx = c.validate_tx(tx_id)?;
        if c.records[tx_idx].state != TransferTxState::InstalledPendingAcknowledgment {
            return Err(CapError::TransferNotCommitted);
        }
        c.records[tx_idx].state = TransferTxState::Acknowledged;
        c.retire_or_advance_tx(tx_idx, Some(tx_id.generation));
        Ok(AckOutcome::Acknowledged)
    })?
}

/// Reclaims an abandoned `InstalledPendingAcknowledgment` coordinator record
/// without destroying the already-installed receiver authority.
pub fn reclaim_abandoned_installed(
    coord: &TransferCoordinator,
    tx_id: TransferTxId,
) -> Result<(), CapError> {
    coord.with_inner(|c| {
        let tx_idx = c.validate_tx(tx_id)?;
        if c.records[tx_idx].state != TransferTxState::InstalledPendingAcknowledgment {
            return Err(CapError::TransferNotCommitted);
        }
        c.retire_or_advance_tx(tx_idx, Some(tx_id.generation));
        Ok(())
    })?
}

/// Atomically installs into BOTH pre-reserved receiver slots under `receiver`'s lock.
/// Rolls back `caps` to `Reserved` if `handles` commit fails, leaving zero orphan Capabilities.
fn install_into_receiver(
    receiver: &DomainAuthority,
    rec: &TransferTxRecord,
    fail_handle_once: bool,
) -> Result<(HandleToken, CapToken), CapError> {
    receiver.with_inner(|r_dom| {
        r_dom
            .caps
            .check_reserved(rec.dst_cap_slot, rec.dst_cap_gen)?;
        r_dom
            .handles
            .check_reserved(rec.dst_handle_slot, rec.dst_handle_gen)?;

        let (cap_tok, cap_ref) = r_dom.caps.commit_reserved(
            rec.dst_cap_slot,
            rec.dst_cap_gen,
            rec.resource,
            rec.rights,
            rec.scope,
            rec.lineage,
        )?;
        if fail_handle_once {
            r_dom
                .caps
                .rollback_to_reserved(rec.dst_cap_slot, rec.dst_cap_gen)?;
            return Err(CapError::InProgress);
        }
        match r_dom.handles.commit_reserved(
            rec.dst_handle_slot,
            rec.dst_handle_gen,
            rec.resource,
            Some(cap_ref),
        ) {
            Ok(h_tok) => Ok((h_tok, cap_tok)),
            Err(e) => {
                r_dom
                    .caps
                    .rollback_to_reserved(rec.dst_cap_slot, rec.dst_cap_gen)?;
                Err(e)
            }
        }
    })?
}
