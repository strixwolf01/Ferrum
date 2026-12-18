// SPDX-License-Identifier: GPL-2.0-or-later

//! Handle & Capability Core (`WP-07`, `AC-01`, `AC-04`).
//!
//! Provides Domain-local primary [`HandleTable`], separate [`CapabilitySpace`],
//! shared [`RevocationAuthority`], linearized effect commit, and staged
//! `Move`/`Derive` transfer reservations without heap allocation.

pub mod capability;
pub mod handle;
#[cfg(test)]
mod tests;
pub mod transfer;

use crate::sync::{LockRank, SyncError, TaskLock};

pub use capability::{
    CapScope, CapSlotState, CapToken, CapabilitySpace, LineageNodeRef, LineageState,
    MAX_CAPS_PER_DOMAIN, MAX_LINEAGE_NODES, RIGHT_CONTROL, RIGHT_DERIVE, RIGHT_READ,
    RIGHT_TRANSFER, RIGHT_USE, RIGHT_WRITE, ResourceRights, RevocationAuthority,
    supported_rights_mask,
};
pub use handle::{
    CloseOutcome, HandleSlotState, HandleTable, HandleToken, MAX_HANDLES_PER_DOMAIN,
    MAX_IN_FLIGHT_REFS, OperationLease,
};
pub use transfer::{
    DestTransferReservation, SourceTransferReservation, TransferMode, abort_destination_transfer,
    abort_source_transfer, commit_transfer, reserve_transfer_destination, reserve_transfer_source,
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
}

/// Per-Execution-Domain authority boundary owning one primary [`HandleTable`]
/// and one [`CapabilitySpace`] under [`TaskLock`] (`LockRank::CAP_DOMAIN`).
pub struct DomainAuthority {
    domain_id: DomainId,
    inner: TaskLock<DomainAuthorityInner>,
}

impl DomainAuthority {
    pub const fn new(domain_id: DomainId) -> Self {
        Self {
            domain_id,
            inner: TaskLock::new(LockRank::CAP_DOMAIN, DomainAuthorityInner::new(domain_id)),
        }
    }

    pub const fn domain_id(&self) -> DomainId {
        self.domain_id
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
            let lineage = revocation.with_authority(|rev| rev.alloc_root())??;
            let (cap_tok, cap_ref) = match dom.caps.insert(resource, rights, scope, lineage) {
                Ok(v) => v,
                Err(e) => {
                    let _ = revocation.with_authority(|rev| rev.release_unlinked_reserved(lineage));
                    return Err(e);
                }
            };
            match dom.handles.insert(resource, Some(cap_ref)) {
                Ok(h_tok) => Ok((h_tok, cap_tok)),
                Err(e) => {
                    let _ = dom.caps.retire_or_advance_slot(cap_ref);
                    let _ = revocation.with_authority(|rev| rev.release_unlinked_reserved(lineage));
                    Err(e)
                }
            }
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
        rights: ResourceRights,
        scope: CapScope,
    ) -> Result<(HandleToken, CapToken), CapError> {
        self.with_inner(|dom| {
            let h_idx = dom.handles.validate_token(source_handle)?;
            if dom.handles.slot_ref(h_idx).state != HandleSlotState::Live {
                return Err(CapError::InvalidHandle);
            }
            let Some(src_cap_ref) = dom.handles.slot_ref(h_idx).cap_link else {
                return Err(CapError::AccessDenied);
            };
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
                match dom
                    .caps
                    .insert(src_cap.resource, rights, scope, child_lineage)
                {
                    Ok(v) => v,
                    Err(e) => {
                        let _ = revocation
                            .with_authority(|rev| rev.release_unlinked_reserved(child_lineage));
                        return Err(e);
                    }
                };
            match dom.handles.insert(src_cap.resource, Some(cap_ref)) {
                Ok(h_tok) => Ok((h_tok, cap_tok)),
                Err(e) => {
                    let _ = dom.caps.retire_or_advance_slot(cap_ref);
                    let _ = revocation
                        .with_authority(|rev| rev.release_unlinked_reserved(child_lineage));
                    Err(e)
                }
            }
        })?
    }

    /// Acquires an [`OperationLease`] for `handle` (validates table, generation, and live state).
    pub fn lookup_lease(&self, handle: HandleToken) -> Result<OperationLease, CapError> {
        self.with_inner(|dom| dom.handles.lookup(handle))?
    }

    /// Releases an [`OperationLease`], completing deferred close if `in_flight_refs` hits `0`.
    pub fn release_lease(&self, lease: OperationLease) -> Result<bool, CapError> {
        self.with_inner(|dom| {
            let (closed, cap_link) = dom.handles.release_lease(lease)?;
            if closed && let Some(cap_ref) = cap_link {
                let _ = dom.caps.retire_or_advance_slot(cap_ref);
            }
            Ok(closed)
        })?
    }

    /// Closes `handle`, blocking new lookups immediately and returning
    /// `DeferredInProgress` if in-flight leases or self-close are active.
    pub fn close_handle(
        &self,
        handle: HandleToken,
        caller_lease: Option<&OperationLease>,
    ) -> Result<CloseOutcome, CapError> {
        self.with_inner(|dom| {
            let (outcome, cap_link) = dom.handles.close(handle, caller_lease)?;
            if outcome == CloseOutcome::Closed
                && let Some(cap_ref) = cap_link
            {
                let _ = dom.caps.retire_or_advance_slot(cap_ref);
            }
            Ok(outcome)
        })?
    }

    /// Revokes the Capability bound to `handle` and every descendant in its lineage (`AUTH-008`).
    pub fn revoke_handle(
        &self,
        revocation: &RevocationAuthority,
        handle: HandleToken,
    ) -> Result<usize, CapError> {
        self.with_inner(|dom| {
            let h_idx = dom.handles.validate_token(handle)?;
            let Some(cap_ref) = dom.handles.slot_ref(h_idx).cap_link else {
                return Err(CapError::AccessDenied);
            };
            let lineage = dom.caps.get_by_ref(cap_ref)?.lineage;
            revocation.with_authority(|rev| rev.revoke_subtree(lineage))?
        })?
    }

    /// Linearized effect commit (`AC-01 §4`, `AUTH-003`):
    /// Revalidates `lease`, `HandleToken`, `Capability`, `required_rights`, `required_scope`,
    /// and `LineageNode == Active` inside `CAP_DOMAIN -> REVOCATION` before running `effect`.
    /// No blocking, scheduling, user copy, or device wait may occur inside `effect`.
    #[allow(clippy::too_many_arguments)]
    pub fn commit_effect<R>(
        &self,
        revocation: &RevocationAuthority,
        handle: HandleToken,
        lease: &OperationLease,
        expected_resource: ResourceIdentity,
        required_rights: ResourceRights,
        required_scope: &CapScope,
        effect: impl FnOnce(&ResourceIdentity) -> R,
    ) -> Result<R, CapError> {
        if lease.domain_id != self.domain_id || handle.domain_id != self.domain_id {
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
            let cap = dom.caps.get_by_ref(cap_ref)?;
            if cap.resource != expected_resource {
                return Err(CapError::StaleHandle);
            }
            if !cap.rights.contains(required_rights)
                || !required_scope.is_narrower_or_equal(&cap.scope)
            {
                return Err(CapError::AccessDenied);
            }
            revocation.with_authority(|rev| {
                rev.validate_active(cap.lineage)?;
                Ok(effect(&cap.resource))
            })?
        })?
    }
}
