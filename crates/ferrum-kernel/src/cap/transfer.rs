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
use super::handle::{CloseOutcome, HandleSlotState, HandleToken};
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuarantinedTransferInfo {
    pub tx_id: TransferTxId,
    pub sender_domain: DomainId,
    pub receiver_domain: DomainId,
    pub dst_handle_slot: u16,
    pub dst_handle_gen: u32,
    pub dst_cap_slot: u16,
    pub dst_cap_gen: u32,
    pub resource: ResourceIdentity,
    pub is_move: bool,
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
    fail_rollback_once: bool,
    #[cfg(test)]
    fail_cleanup_src_once: bool,
    #[cfg(test)]
    fail_cleanup_dst_once: bool,
    #[cfg(test)]
    fail_ack_once: bool,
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
            fail_rollback_once: false,
            #[cfg(test)]
            fail_cleanup_src_once: false,
            #[cfg(test)]
            fail_cleanup_dst_once: false,
            #[cfg(test)]
            fail_ack_once: false,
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

    /// Returns `true` if `tx_id` is still live/unresolved in the coordinator
    /// (failing closed as `true` if the coordinator lock is contended).
    pub(crate) fn is_tx_unresolved(&self, tx_id: TransferTxId) -> bool {
        self.with_inner(|c| c.validate_tx(tx_id).is_ok())
            .unwrap_or(true)
    }

    /// Returns the current transaction state for `tx_id` during IPC recovery.
    pub(crate) fn tx_state_for_recovery(
        &self,
        tx_id: TransferTxId,
    ) -> Result<TransferTxState, CapError> {
        self.with_inner(|c| {
            let idx = c.validate_tx(tx_id)?;
            Ok(c.records[idx].state)
        })?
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
    pub(crate) fn inject_rollback_failure_once(&self) {
        let _ = self.with_inner(|c| c.fail_rollback_once = true);
    }

    #[cfg(test)]
    pub(crate) fn inject_cleanup_failures(&self, fail_dst: bool, fail_src: bool) {
        let _ = self.with_inner(|c| {
            c.fail_cleanup_dst_once = fail_dst;
            c.fail_cleanup_src_once = fail_src;
        });
    }

    #[cfg(test)]
    pub(crate) fn inject_ack_failure_once(&self) {
        let _ = self.with_inner(|c| c.fail_ack_once = true);
    }

    #[cfg(test)]
    pub(crate) fn installed_handle_for_test(&self, tx_id: TransferTxId) -> Option<HandleToken> {
        self.with_inner(|c| {
            let idx = c.validate_tx(tx_id).ok()?;
            c.records[idx].installed_handle
        })
        .ok()
        .flatten()
    }

    #[cfg(test)]
    pub(crate) fn tx_state_for_test(
        &self,
        tx_id: TransferTxId,
    ) -> Result<TransferTxState, CapError> {
        self.tx_state_for_recovery(tx_id)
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
    commit_transfer_with_hook(coord, sender, receiver, revocation, tx_id, |_, _| Ok(()))
}

/// Crate-sealed [`commit_transfer`] variant allowing a sibling Kernel subsystem
/// (such as WP-09 IPC) to validate its own Endpoint authority and bind the
/// committed transfer inside the exact `TRANSFER_COORD -> CAP_DOMAIN -> REVOCATION`
/// irreversible commit window before source authority is consumed.
pub(crate) fn commit_transfer_with_hook<F>(
    coord: &TransferCoordinator,
    sender: &DomainAuthority,
    receiver: &DomainAuthority,
    revocation: &RevocationAuthority,
    tx_id: TransferTxId,
    pre_commit_hook: F,
) -> Result<CommitTransferResult, CapError>
where
    F: FnOnce(
        &crate::cap::DomainAuthorityInner,
        &crate::cap::capability::RevocationAuthorityInner,
    ) -> Result<(), CapError>,
{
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

        // Irreversible commit point (coord -> sender -> revocation -> [optional IPC_CHANNEL]).
        let commit_res: Result<(), CapError> = sender.with_inner(|s_dom| {
            revocation.with_authority(|rev| {
                pre_commit_hook(s_dom, rev)?;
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
        let fail_rollback_once = {
            #[cfg(test)]
            {
                let v = c.fail_rollback_once;
                c.fail_rollback_once = false;
                v
            }
            #[cfg(not(test))]
            {
                false
            }
        };

        match install_into_receiver(
            receiver,
            &c.records[tx_idx],
            fail_handle_once,
            fail_rollback_once,
        ) {
            Ok((handle, cap)) => {
                c.records[tx_idx].state = TransferTxState::InstalledPendingAcknowledgment;
                c.records[tx_idx].installed_handle = Some(handle);
                c.records[tx_idx].installed_cap = Some(cap);
                Ok(CommitTransferResult::InstalledPendingAck { tx_id, handle, cap })
            }
            Err(InstallError::RolledBack(_)) => {
                Ok(CommitTransferResult::CommittedPendingInstall { tx_id })
            }
            Err(InstallError::RollbackFailed) => {
                c.records[tx_idx].state = TransferTxState::Quarantined;
                Err(CapError::ResourceQuarantined)
            }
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
            TransferTxState::Quarantined => Err(CapError::ResourceQuarantined),
            TransferTxState::InstalledPendingAcknowledgment => {
                let (Some(h), Some(cap)) = (rec.installed_handle, rec.installed_cap) else {
                    c.records[tx_idx].state = TransferTxState::Quarantined;
                    return Err(CapError::ResourceQuarantined);
                };
                Ok((h, cap))
            }
            TransferTxState::Committed => {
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
                let fail_rollback_once = {
                    #[cfg(test)]
                    {
                        let v = c.fail_rollback_once;
                        c.fail_rollback_once = false;
                        v
                    }
                    #[cfg(not(test))]
                    {
                        false
                    }
                };
                match install_into_receiver(receiver, &rec, fail_handle_once, fail_rollback_once) {
                    Ok((handle, cap)) => {
                        c.records[tx_idx].state = TransferTxState::InstalledPendingAcknowledgment;
                        c.records[tx_idx].installed_handle = Some(handle);
                        c.records[tx_idx].installed_cap = Some(cap);
                        Ok((handle, cap))
                    }
                    Err(InstallError::RolledBack(e)) => Err(e),
                    Err(InstallError::RollbackFailed) => {
                        c.records[tx_idx].state = TransferTxState::Quarantined;
                        Err(CapError::ResourceQuarantined)
                    }
                }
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
        #[cfg(test)]
        if c.fail_ack_once {
            c.fail_ack_once = false;
            return Err(CapError::InProgress);
        }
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

/// Deliberately cancels an unacknowledged `InstalledPendingAcknowledgment` transfer
/// by failure-safely closing and revoking the installed receiver authority before
/// retiring the coordinator record.
///
/// Never treats abandonment as acknowledgment (`last_acked_gen` is NOT set) and never
/// retires the coordinator record while receiver authority remains live or in-flight.
pub fn reclaim_abandoned_installed(
    coord: &TransferCoordinator,
    receiver: &DomainAuthority,
    revocation: &RevocationAuthority,
    tx_id: TransferTxId,
) -> Result<(), CapError> {
    coord.with_inner(|c| {
        let tx_idx = c.validate_tx(tx_id)?;
        let rec = c.records[tx_idx];
        if rec.state != TransferTxState::InstalledPendingAcknowledgment {
            return Err(CapError::TransferNotCommitted);
        }
        if rec.receiver_domain != receiver.domain_id() {
            return Err(CapError::WrongDomain);
        }
        let Some(installed_handle) = rec.installed_handle else {
            c.records[tx_idx].state = TransferTxState::Quarantined;
            return Err(CapError::ResourceQuarantined);
        };
        let Some(installed_cap) = rec.installed_cap else {
            c.records[tx_idx].state = TransferTxState::Quarantined;
            return Err(CapError::ResourceQuarantined);
        };

        // Check handle state before closing so an in-flight lease fails with `InProgress`
        // without leaving the handle `Closing` if cancellation is rejected, and an
        // already-closed/revoked installed handle can still retire the coordinator record.
        enum CancelAction {
            CloseNow,
            AlreadyClosed,
        }
        let action = receiver.with_inner(|r_dom| {
            let h_idx = installed_handle.slot_idx as usize;
            if h_idx >= super::handle::MAX_HANDLES_PER_DOMAIN {
                return Err(CapError::InvalidHandle);
            }
            let h_slot = r_dom.handles.slot_ref(h_idx);
            if h_slot.generation != installed_handle.generation
                || matches!(
                    h_slot.state,
                    HandleSlotState::Empty | HandleSlotState::Retired
                )
            {
                let c_ref = CapSlotRef {
                    slot_idx: installed_cap.slot_idx,
                    generation: installed_cap.generation,
                };
                if r_dom.caps.get_by_ref(c_ref).is_ok() {
                    return Err(CapError::ResourceQuarantined);
                }
                return Ok(CancelAction::AlreadyClosed);
            }
            if h_slot.in_flight_refs > 0 {
                return Err(CapError::InProgress);
            }
            Ok(CancelAction::CloseNow)
        })??;

        match action {
            CancelAction::AlreadyClosed => {
                c.records[tx_idx].installed_handle = None;
                c.records[tx_idx].installed_cap = None;
                c.retire_or_advance_tx(tx_idx, None);
                Ok(())
            }
            CancelAction::CloseNow => {
                match receiver.close_handle(revocation, installed_handle, None)? {
                    CloseOutcome::Closed => {
                        c.records[tx_idx].installed_handle = None;
                        c.records[tx_idx].installed_cap = None;
                        c.retire_or_advance_tx(tx_idx, None);
                        Ok(())
                    }
                    CloseOutcome::DeferredInProgress { .. } => Err(CapError::InProgress),
                }
            }
        }
    })?
}

/// Bounded read-only inspection of a `Quarantined` transfer transaction.
pub fn inspect_quarantined_transfer(
    coord: &TransferCoordinator,
    tx_id: TransferTxId,
) -> Result<QuarantinedTransferInfo, CapError> {
    coord.with_inner(|c| {
        let tx_idx = c.validate_tx(tx_id)?;
        let rec = c.records[tx_idx];
        if rec.state != TransferTxState::Quarantined {
            return Err(CapError::TransferNotCommitted);
        }
        Ok(QuarantinedTransferInfo {
            tx_id,
            sender_domain: rec.sender_domain,
            receiver_domain: rec.receiver_domain,
            dst_handle_slot: rec.dst_handle_slot,
            dst_handle_gen: rec.dst_handle_gen,
            dst_cap_slot: rec.dst_cap_slot,
            dst_cap_gen: rec.dst_cap_gen,
            resource: rec.resource,
            is_move: rec.is_move,
        })
    })?
}

/// Explicit bounded recovery path for a `Quarantined` transfer transaction:
/// cleans up any partially committed receiver Handle/Capability slots and
/// closes/prunes the associated Lineage node before retiring the coordinator record.
pub fn recover_quarantined_transfer(
    coord: &TransferCoordinator,
    receiver: &DomainAuthority,
    revocation: &RevocationAuthority,
    tx_id: TransferTxId,
) -> Result<(), CapError> {
    coord.with_inner(|c| {
        let tx_idx = c.validate_tx(tx_id)?;
        let rec = c.records[tx_idx];
        if rec.state != TransferTxState::Quarantined {
            return Err(CapError::TransferNotCommitted);
        }
        if rec.receiver_domain != receiver.domain_id() {
            return Err(CapError::WrongDomain);
        }

        receiver.with_inner(|r_dom| {
            // 1. Preflight destination Handle and Capability slots without mutating either.
            enum HandleCleanup {
                None,
                AbortReserved,
                CloseLive(usize),
            }
            enum CapCleanup {
                None,
                AbortReserved,
                RetireActive(CapSlotRef),
            }

            let h_cleanup = {
                let h_idx = rec.dst_handle_slot as usize;
                if h_idx >= super::handle::MAX_HANDLES_PER_DOMAIN {
                    return Err(CapError::InvalidHandle);
                }
                let h_slot = r_dom.handles.slot_ref(h_idx);
                if h_slot.generation != rec.dst_handle_gen {
                    HandleCleanup::None
                } else {
                    match h_slot.state {
                        HandleSlotState::Reserved => HandleCleanup::AbortReserved,
                        HandleSlotState::Live => {
                            if h_slot.in_flight_refs > 0 {
                                return Err(CapError::InProgress);
                            }
                            HandleCleanup::CloseLive(h_idx)
                        }
                        HandleSlotState::Closing => return Err(CapError::InProgress),
                        HandleSlotState::Empty
                        | HandleSlotState::Retired
                        | HandleSlotState::TransferPending => HandleCleanup::None,
                    }
                }
            };

            let c_cleanup = {
                let c_idx = rec.dst_cap_slot as usize;
                if c_idx >= super::capability::MAX_CAPS_PER_DOMAIN {
                    return Err(CapError::InvalidHandle);
                }
                let c_ref = CapSlotRef {
                    slot_idx: rec.dst_cap_slot,
                    generation: rec.dst_cap_gen,
                };
                if r_dom
                    .caps
                    .check_reserved(rec.dst_cap_slot, rec.dst_cap_gen)
                    .is_ok()
                {
                    CapCleanup::AbortReserved
                } else if r_dom.caps.get_by_ref(c_ref).is_ok() {
                    CapCleanup::RetireActive(c_ref)
                } else {
                    CapCleanup::None
                }
            };

            // 2. Revoke/close the committed lineage grant FIRST (`COORD -> CAP_DOMAIN -> REVOCATION`),
            //    leaving receiver Handle/Capability slots untouched if Revocation fails or epoch overflows.
            revocation.with_authority(|rev| match rev.close_grant_and_prune(rec.lineage) {
                Ok(()) | Err(CapError::StaleHandle) => Ok(()),
                Err(e) => Err(e),
            })??;

            // 3. Lineage revocation succeeded: apply prevalidated bounded receiver slot cleanups.
            match h_cleanup {
                HandleCleanup::None => {}
                HandleCleanup::AbortReserved => {
                    r_dom
                        .handles
                        .abort_reserved(rec.dst_handle_slot, rec.dst_handle_gen)?;
                }
                HandleCleanup::CloseLive(h_idx) => {
                    r_dom.handles.commit_immediate_close(h_idx);
                }
            }
            match c_cleanup {
                CapCleanup::None => {}
                CapCleanup::AbortReserved => {
                    r_dom
                        .caps
                        .abort_reserved(rec.dst_cap_slot, rec.dst_cap_gen)?;
                }
                CapCleanup::RetireActive(c_ref) => {
                    r_dom.caps.retire_or_advance_slot(c_ref)?;
                }
            }

            Ok::<(), CapError>(())
        })??;

        c.retire_or_advance_tx(tx_idx, None);
        Ok(())
    })?
}

enum InstallError {
    RolledBack(CapError),
    RollbackFailed,
}

/// Atomically installs into BOTH pre-reserved receiver slots under `receiver`'s lock.
/// Distinguishes ordinary rollback (`RolledBack`) from rollback/invariant failure
/// (`RollbackFailed`), which transitions the transaction to `Quarantined`.
fn install_into_receiver(
    receiver: &DomainAuthority,
    rec: &TransferTxRecord,
    fail_handle_once: bool,
    fail_rollback_once: bool,
) -> Result<(HandleToken, CapToken), InstallError> {
    receiver
        .with_inner(|r_dom| {
            r_dom
                .caps
                .check_reserved(rec.dst_cap_slot, rec.dst_cap_gen)
                .map_err(InstallError::RolledBack)?;
            r_dom
                .handles
                .check_reserved(rec.dst_handle_slot, rec.dst_handle_gen)
                .map_err(InstallError::RolledBack)?;

            let (cap_tok, cap_ref) = r_dom
                .caps
                .commit_reserved(
                    rec.dst_cap_slot,
                    rec.dst_cap_gen,
                    rec.resource,
                    rec.rights,
                    rec.scope,
                    rec.lineage,
                )
                .map_err(InstallError::RolledBack)?;

            if fail_handle_once {
                if fail_rollback_once
                    || r_dom
                        .caps
                        .rollback_to_reserved(rec.dst_cap_slot, rec.dst_cap_gen)
                        .is_err()
                {
                    return Err(InstallError::RollbackFailed);
                }
                return Err(InstallError::RolledBack(CapError::InProgress));
            }

            match r_dom.handles.commit_reserved(
                rec.dst_handle_slot,
                rec.dst_handle_gen,
                rec.resource,
                Some(cap_ref),
            ) {
                Ok(h_tok) => Ok((h_tok, cap_tok)),
                Err(e) => {
                    if fail_rollback_once
                        || r_dom
                            .caps
                            .rollback_to_reserved(rec.dst_cap_slot, rec.dst_cap_gen)
                            .is_err()
                    {
                        Err(InstallError::RollbackFailed)
                    } else {
                        Err(InstallError::RolledBack(e))
                    }
                }
            }
        })
        .map_err(InstallError::RolledBack)?
}
