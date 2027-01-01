// SPDX-License-Identifier: GPL-2.0-or-later

//! Handle & Capability Core (`WP-07`, `AC-01`, `AC-04`).
//!
//! Provides Domain-local primary [`HandleTable`], separate [`CapabilitySpace`],
//! shared [`RevocationAuthority`], crate-sealed linearized effect commit, and
//! failure-atomic staged `Move`/`Derive` transfer coordination.

pub mod capability;
pub mod handle;
#[cfg(test)]
mod prop_tests;
#[cfg(test)]
mod tests;
pub mod transfer;

use core::sync::atomic::{AtomicU32, Ordering};

use crate::sync::{LockRank, SyncError, TaskLock};

pub use capability::{
    CapScope, CapSlotState, CapToken, CapabilitySpace, LineageNodeRef, LineageState,
    MAX_CAPS_PER_DOMAIN, MAX_LINEAGE_NODES, RIGHT_CONTROL, RIGHT_DERIVE, RIGHT_QUERY, RIGHT_READ,
    RIGHT_TRANSFER, RIGHT_USE, RIGHT_WRITE, ResourceRights, RevocationAuthority,
    supported_rights_mask,
};
use handle::ClosePreflight;
pub use handle::{
    CloseOutcome, HandleSlotState, HandleTable, HandleToken, MAX_HANDLES_PER_DOMAIN,
    MAX_IN_FLIGHT_REFS, OperationLease,
};
pub use transfer::{
    AckOutcome, CommitTransferResult, MAX_TRANSFER_RESERVATIONS, QuarantinedTransferInfo,
    TransferCoordinator, TransferMode, TransferTxId, TransferTxState, abort_transfer,
    acknowledge_transfer, commit_transfer, complete_committed_transfer,
    inspect_quarantined_transfer, reclaim_abandoned_installed, recover_quarantined_transfer,
    reserve_transfer_destination, reserve_transfer_source,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapError {
    InvalidHandle,
    StaleHandle,
    WrongDomain,
    AccessDenied,
    UnsupportedRight,
    Revoked,
    ResourceClosing,
    ResourceQuarantined,
    CapacityExceeded,
    TransferNotCommitted,
    TransferCommitted,
    ResourceLost,
    InProgress,
    ArithmeticOverflow,
    SyncViolation(SyncError),
}

impl From<SyncError> for CapError {
    fn from(e: SyncError) -> Self {
        Self::SyncViolation(e)
    }
}

/// Execution Domain identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DomainId(pub u32);

/// Subsystem resource class (`AC-01 §2`). No universal Base Object exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u16)]
pub enum ResourceKind {
    None = 0,
    MemoryObject = 1,
    Channel = 2,
    Endpoint = 3,
    Process = 4,
    Thread = 5,
    Waitable = 6,
    DiagnosticSink = 7,
    Console = 8,
    SystemDiag = 9,
    SelfTest = 10,
    SystemPower = 11,
}

/// Opaque subsystem-owned resource identity (`AUTH-002`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResourceIdentity {
    pub kind: ResourceKind,
    pub id: u64,
    pub generation: u32,
}

impl ResourceIdentity {
    pub const fn none() -> Self {
        Self {
            kind: ResourceKind::None,
            id: 0,
            generation: 0,
        }
    }

    pub const fn new(kind: ResourceKind, id: u64, generation: u32) -> Self {
        Self {
            kind,
            id,
            generation,
        }
    }
}

/// Crate-private seal preventing external crates from passing arbitrary closures
/// into `commit_effect` while still allowing sibling Kernel resource modules
/// (`pmm`, `vmm`, future `ipc`, etc.) to implement [`ResourceEffectCommit`].
pub(crate) mod sealed {
    pub trait KernelSubsystemSealed {}
}

/// Crate-sealed, bounded, non-blocking resource commit operation (`AC-01 §4`).
///
/// Only trusted Kernel resource-owning modules inside `ferrum-kernel` may
/// implement [`sealed::KernelSubsystemSealed`] + [`ResourceEffectCommit`].
/// Resource subsystems retain full semantics while Capability validation stays
/// serialized inside `CAP_DOMAIN -> REVOCATION`.
pub trait ResourceEffectCommit: sealed::KernelSubsystemSealed {
    type Output;

    /// Executes the bounded, non-blocking externally visible effect inside the
    /// revocation/effect serialization window. Must not block, schedule, copy
    /// user memory, wait on devices, or acquire lower-rank locks.
    fn execute_bounded(&mut self, resource: &ResourceIdentity) -> Self::Output;
}

/// Built-in bounded effect probe returning the validated resource ID.
pub struct ResourceAuditEffect;

impl sealed::KernelSubsystemSealed for ResourceAuditEffect {}

impl ResourceEffectCommit for ResourceAuditEffect {
    type Output = u64;

    fn execute_bounded(&mut self, resource: &ResourceIdentity) -> u64 {
        resource.id
    }
}

pub struct DomainAuthorityInner {
    pub domain_id: DomainId,
    pub handles: HandleTable,
    pub caps: CapabilitySpace,
}

impl DomainAuthorityInner {
    pub const fn new(domain_id: DomainId) -> Self {
        Self {
            domain_id,
            handles: HandleTable::new(domain_id),
            caps: CapabilitySpace::new(domain_id),
        }
    }

    #[cfg(test)]
    pub(crate) fn debug_verify_invariants(&self) {
        self.handles.debug_verify_invariants();
        let mut linked_caps = [false; MAX_CAPS_PER_DOMAIN];
        for h in self.handles.slots_iter() {
            if matches!(
                h.state,
                HandleSlotState::Live | HandleSlotState::TransferPending | HandleSlotState::Closing
            ) && let Some(c_ref) = h.cap_link
            {
                let c = self
                    .caps
                    .get_by_ref(c_ref)
                    .expect("live/closing handle must point to valid cap");
                assert_eq!(c.resource, h.resource);
                assert!(
                    !linked_caps[c_ref.slot_idx as usize],
                    "cap referenced by multiple handles"
                );
                linked_caps[c_ref.slot_idx as usize] = true;
            }
        }
        for (idx, c) in self.caps.slots_iter().iter().enumerate() {
            if matches!(
                c.state,
                CapSlotState::Active | CapSlotState::TransferPending
            ) {
                assert!(
                    linked_caps[idx],
                    "orphaned active/pending Capability without owning Handle"
                );
            }
        }
    }
}

/// Per-Execution-Domain authority boundary owning one primary [`HandleTable`]
/// and one [`CapabilitySpace`] under [`TaskLock`] (`LockRank::CAP_DOMAIN`).
pub struct DomainAuthority {
    domain_id: AtomicU32,
    inner: TaskLock<DomainAuthorityInner>,
}

impl DomainAuthority {
    pub const fn new(domain_id: DomainId) -> Self {
        Self {
            domain_id: AtomicU32::new(domain_id.0),
            inner: TaskLock::new(LockRank::CAP_DOMAIN, DomainAuthorityInner::new(domain_id)),
        }
    }

    pub fn domain_id(&self) -> DomainId {
        DomainId(self.domain_id.load(Ordering::Acquire))
    }

    /// Rebinds an empty/closed `DomainAuthority` to `new_id` when a managed
    /// Domain slot is allocated or reused. Preserves any `Retired` slots.
    pub(crate) fn rebind_domain_id(&self, new_id: DomainId) -> Result<(), CapError> {
        let mut guard = self.inner.try_lock()?;
        if guard.handles.live_count() != 0 {
            return Err(CapError::InProgress);
        }
        self.domain_id.store(new_id.0, Ordering::Release);
        guard.domain_id = new_id;
        guard.handles.set_domain_id(new_id);
        guard.caps.set_domain_id(new_id);
        Ok(())
    }

    pub(crate) fn with_inner<R>(
        &self,
        f: impl FnOnce(&mut DomainAuthorityInner) -> R,
    ) -> Result<R, CapError> {
        let mut guard = self.inner.try_lock()?;
        Ok(f(&mut guard))
    }

    /// Inserts a Handle + paired root Capability for `resource` into this Domain.
    pub fn grant_root(
        &self,
        revocation: &RevocationAuthority,
        resource: ResourceIdentity,
        rights: ResourceRights,
        scope: CapScope,
    ) -> Result<(HandleToken, CapToken), CapError> {
        self.with_inner(|dom| {
            if rights.kind() != resource.kind {
                return Err(CapError::UnsupportedRight);
            }
            if !dom.handles.has_empty_slot() || !dom.caps.has_empty_slot() {
                return Err(CapError::CapacityExceeded);
            }
            let lineage = revocation.with_authority(|rev| rev.alloc_root())??;
            let (cap_tok, cap_ref) = dom.caps.insert(resource, rights, scope, lineage)?;
            let h_tok = dom.handles.insert(resource, Some(cap_ref))?;
            Ok((h_tok, cap_tok))
        })?
    }

    /// Inserts a bare Handle *without* Capability authority (used to test `AUTH-001` denial).
    pub fn insert_unprivileged_handle(
        &self,
        resource: ResourceIdentity,
    ) -> Result<HandleToken, CapError> {
        self.with_inner(|dom| dom.handles.insert(resource, None))?
    }

    /// Derives a narrower Capability + local Handle inside this Domain (`AUTH-004`).
    pub fn derive_local(
        &self,
        revocation: &RevocationAuthority,
        source_handle: HandleToken,
        source_cap: CapToken,
        rights: ResourceRights,
        scope: CapScope,
    ) -> Result<(HandleToken, CapToken), CapError> {
        if source_handle.domain_id != self.domain_id() || source_cap.domain_id != self.domain_id() {
            return Err(CapError::WrongDomain);
        }
        self.with_inner(|dom| {
            if !dom.handles.has_empty_slot() || !dom.caps.has_empty_slot() {
                return Err(CapError::CapacityExceeded);
            }
            let h_idx = dom.handles.validate_token(source_handle)?;
            if dom.handles.slot_ref(h_idx).state != HandleSlotState::Live {
                return Err(CapError::InvalidHandle);
            }
            let Some(src_cap_ref) = dom.handles.slot_ref(h_idx).cap_link else {
                return Err(CapError::AccessDenied);
            };
            if src_cap_ref.slot_idx != source_cap.slot_idx
                || src_cap_ref.generation != source_cap.generation
            {
                return Err(CapError::AccessDenied);
            }
            let src_cap = *dom.caps.get_by_ref(src_cap_ref)?;
            let derive_req = ResourceRights::new(src_cap.resource.kind, RIGHT_DERIVE)?;
            if !src_cap.rights.contains(derive_req) {
                return Err(CapError::AccessDenied);
            }
            if !rights.is_subset_of(src_cap.rights) || !scope.is_narrower_or_equal(&src_cap.scope) {
                return Err(CapError::AccessDenied);
            }
            let child_lineage = revocation
                .with_authority(|rev| rev.alloc_child(src_cap.lineage, LineageState::Active))??;
            let (cap_tok, cap_ref) =
                dom.caps
                    .insert(src_cap.resource, rights, scope, child_lineage)?;
            let h_tok = dom.handles.insert(src_cap.resource, Some(cap_ref))?;
            Ok((h_tok, cap_tok))
        })?
    }

    /// Acquires an [`OperationLease`] for `handle` (validates table, generation, and live state).
    pub fn lookup_lease(&self, handle: HandleToken) -> Result<OperationLease, CapError> {
        self.with_inner(|dom| dom.handles.lookup(handle))?
    }

    /// Releases an [`OperationLease`], returning the unconsumed `OperationLease`
    /// in `Err((err, lease))` if lock acquisition or epoch advancement fails so
    /// the caller can safely retry without stranding `in_flight_refs`.
    pub fn release_lease(
        &self,
        revocation: &RevocationAuthority,
        lease: OperationLease,
    ) -> Result<bool, (CapError, OperationLease)> {
        let mut dom = match self.inner.try_lock() {
            Ok(g) => g,
            Err(e) => return Err((CapError::from(e), lease)),
        };
        let (idx, next_refs, close_now, cap_link) =
            match dom.handles.preflight_release_lease(&lease) {
                Ok(v) => v,
                Err(e) => return Err((e, lease)),
            };
        if close_now && let Some(cap_ref) = cap_link {
            let lineage = match dom.caps.get_by_ref(cap_ref) {
                Ok(s) => s.lineage,
                Err(e) => return Err((e, lease)),
            };
            match revocation.with_authority(|rev| rev.close_grant_and_prune(lineage)) {
                Ok(Ok(())) => {}
                Ok(Err(e)) | Err(e) => return Err((e, lease)),
            }
            if let Err(e) = dom.caps.retire_or_advance_slot(cap_ref) {
                return Err((e, lease));
            }
        }
        dom.handles.commit_release_lease(idx, next_refs, close_now);
        Ok(close_now)
    }

    /// Closes `handle`, blocking new lookups immediately and returning
    /// `DeferredInProgress` if in-flight leases or self-close are active.
    ///
    /// Both immediate and deferred close acquire `CAP_DOMAIN -> REVOCATION` and
    /// preflight/commit descendant revocation BEFORE mutating the Handle slot,
    /// so Revocation lock contention or epoch overflow leaves authority intact
    /// and retryable, and cross-Domain descendants are invalidated immediately
    /// even when in-flight `OperationLease`s remain.
    pub fn close_handle(
        &self,
        revocation: &RevocationAuthority,
        handle: HandleToken,
        caller_lease: Option<&OperationLease>,
    ) -> Result<CloseOutcome, CapError> {
        self.with_inner(
            |dom| match dom.handles.preflight_close(handle, caller_lease)? {
                ClosePreflight::AlreadyClosing { remaining_refs } => {
                    Ok(CloseOutcome::DeferredInProgress { remaining_refs })
                }
                ClosePreflight::Defer {
                    idx,
                    remaining_refs,
                } => {
                    if let Some(cap_ref) = dom.handles.slot_ref(idx).cap_link {
                        let lineage = dom.caps.get_by_ref(cap_ref)?.lineage;
                        revocation
                            .with_authority(|rev| rev.revoke_for_deferred_close(lineage))??;
                    }
                    dom.handles.commit_defer_close(idx);
                    Ok(CloseOutcome::DeferredInProgress { remaining_refs })
                }
                ClosePreflight::Immediate { idx, cap_link } => {
                    if let Some(cap_ref) = cap_link {
                        let lineage = dom.caps.get_by_ref(cap_ref)?.lineage;
                        revocation.with_authority(|rev| rev.close_grant_and_prune(lineage))??;
                        dom.caps.retire_or_advance_slot(cap_ref)?;
                    }
                    dom.handles.commit_immediate_close(idx);
                    Ok(CloseOutcome::Closed)
                }
            },
        )?
    }

    /// Revokes the Capability bound to `(handle, cap)` and every descendant in its lineage (`AUTH-008`).
    pub fn revoke_handle(
        &self,
        revocation: &RevocationAuthority,
        handle: HandleToken,
        cap: CapToken,
    ) -> Result<usize, CapError> {
        if handle.domain_id != self.domain_id() || cap.domain_id != self.domain_id() {
            return Err(CapError::WrongDomain);
        }
        self.with_inner(|dom| {
            let h_idx = dom.handles.validate_token(handle)?;
            let Some(cap_ref) = dom.handles.slot_ref(h_idx).cap_link else {
                return Err(CapError::AccessDenied);
            };
            if cap_ref.slot_idx != cap.slot_idx || cap_ref.generation != cap.generation {
                return Err(CapError::AccessDenied);
            }
            let lineage = dom.caps.get_by_ref(cap_ref)?.lineage;
            revocation.with_authority(|rev| rev.revoke_subtree(lineage))?
        })?
    }

    /// Linearized effect commit (`AC-01 §4`, `AUTH-001`, `AUTH-003`):
    /// Requires explicit [`HandleToken`], [`CapToken`], and [`OperationLease`];
    /// validates Domain, Handle/Capability binding, resource identity, rights,
    /// scope, and active lineage inside `CAP_DOMAIN -> REVOCATION` before running
    /// the crate-sealed bounded effect.
    #[allow(clippy::too_many_arguments)]
    pub fn commit_effect<E: ResourceEffectCommit>(
        &self,
        revocation: &RevocationAuthority,
        handle: HandleToken,
        cap: CapToken,
        lease: &OperationLease,
        expected_resource: ResourceIdentity,
        required_rights: ResourceRights,
        required_scope: &CapScope,
        effect: &mut E,
    ) -> Result<E::Output, CapError> {
        if lease.domain_id != self.domain_id()
            || handle.domain_id != self.domain_id()
            || cap.domain_id != self.domain_id()
        {
            return Err(CapError::WrongDomain);
        }
        if lease.slot_idx != handle.slot_idx || lease.generation != handle.generation {
            return Err(CapError::StaleHandle);
        }
        self.with_inner(|dom| {
            let h_idx = dom.handles.validate_token(handle)?;
            let h_slot = dom.handles.slot_ref(h_idx);
            if h_slot.state != HandleSlotState::Live {
                return Err(CapError::ResourceClosing);
            }
            if h_slot.resource != expected_resource {
                return Err(CapError::StaleHandle);
            }
            let Some(cap_ref) = h_slot.cap_link else {
                return Err(CapError::AccessDenied);
            };
            let cap_slot = dom.caps.get_by_ref(cap_ref)?;
            if cap_ref.slot_idx != cap.slot_idx || cap_ref.generation != cap.generation {
                return Err(CapError::AccessDenied);
            }
            if cap_slot.resource != expected_resource {
                return Err(CapError::StaleHandle);
            }
            if !cap_slot.rights.contains(required_rights)
                || !required_scope.is_narrower_or_equal(&cap_slot.scope)
            {
                return Err(CapError::AccessDenied);
            }
            revocation.with_authority(|rev| {
                rev.validate_active(cap_slot.lineage)?;
                Ok(effect.execute_bounded(&cap_slot.resource))
            })?
        })?
    }
}
