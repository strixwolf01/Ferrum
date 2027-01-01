// SPDX-License-Identifier: GPL-2.0-or-later

//! Execution Domain Manager (`WP-08`, `AC-02 §1, §8`, `DOM-001`–`DOM-003`).
//!
//! Each Execution Domain is the authority boundary owning its WP-07
//! [`DomainAuthority`] (`HandleTable` + `CapabilitySpace`). Closing a Domain
//! enforces an explicit admission barrier before revocation, non-blocking
//! lease drain, and retryable cleanup; Kernel workers use a separate Kernel
//! authority context and never inherit a User `CapabilitySpace`.

use crate::cap::{
    CapError, CapScope, CapToken, CloseOutcome, DomainAuthority, DomainId, HandleSlotState,
    HandleToken, MAX_HANDLES_PER_DOMAIN, OperationLease, ResourceEffectCommit, ResourceIdentity,
    ResourceRights, RevocationAuthority,
};
use crate::sync::{LockRank, SyncError, TaskLock};
use crate::thread::ProcessRef;

pub const MAX_DOMAINS: usize = 16;
const MAX_DOMAIN_GENERATION: u32 = 0x0FFF_FFFF;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ManagedDomainId {
    pub(crate) slot_idx: u16,
    pub(crate) generation: u32,
}

impl ManagedDomainId {
    pub const fn domain_id(self) -> DomainId {
        DomainId(((self.generation & MAX_DOMAIN_GENERATION) << 4) | (self.slot_idx as u32 & 0xF))
    }

    pub const fn slot_idx(self) -> u16 {
        self.slot_idx
    }

    pub const fn generation(self) -> u32 {
        self.generation
    }

    pub const fn from_raw(slot_idx: u16, generation: u32) -> Self {
        Self {
            slot_idx,
            generation,
        }
    }

    pub(crate) const fn from_domain_id_for_ipc(id: DomainId) -> Self {
        Self {
            slot_idx: (id.0 & 0xF) as u16,
            generation: (id.0 >> 4) & MAX_DOMAIN_GENERATION,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DomainKind {
    User,
    KernelWorker,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DomainState {
    Empty,
    Active,
    ClosingAdmission,
    Draining,
    Closed,
    IncompleteQuarantined,
    Retired,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DomainSummary {
    pub active_user: u32,
    pub active_kernel: u32,
    pub closing_or_draining: u32,
    pub quarantined: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DomainError {
    InvalidDomain,
    StaleDomain,
    CapacityExceeded,
    AdmissionClosed,
    DrainingInProgress { remaining_refs: u16 },
    IncompleteQuarantined,
    AlreadyOwned,
    UserAuthorityForbiddenForKernelWorker,
    Cap(CapError),
    Sync(SyncError),
}

impl From<CapError> for DomainError {
    fn from(value: CapError) -> Self {
        Self::Cap(value)
    }
}

impl From<SyncError> for DomainError {
    fn from(value: SyncError) -> Self {
        Self::Sync(value)
    }
}

/// Separate authority context for Kernel worker Threads (`DOM-003`).
/// Never inherits or references any User `CapabilitySpace`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KernelWorkerContext {
    pub domain_id: ManagedDomainId,
}

#[derive(Clone, Copy)]
struct DomainMeta {
    state: DomainState,
    generation: u32,
    kind: DomainKind,
    owner_process: Option<ProcessRef>,
}

impl DomainMeta {
    const fn empty() -> Self {
        Self {
            state: DomainState::Empty,
            generation: 1,
            kind: DomainKind::User,
            owner_process: None,
        }
    }
}

pub struct DomainManager {
    slots: TaskLock<[DomainMeta; MAX_DOMAINS]>,
    authorities: [DomainAuthority; MAX_DOMAINS],
}

impl DomainManager {
    pub const fn new() -> Self {
        Self {
            slots: TaskLock::new(LockRank::DOMAIN_MGR, [DomainMeta::empty(); MAX_DOMAINS]),
            authorities: [const { DomainAuthority::new(DomainId(0)) }; MAX_DOMAINS],
        }
    }

    fn validate_slot(
        slots: &[DomainMeta; MAX_DOMAINS],
        id: ManagedDomainId,
    ) -> Result<usize, DomainError> {
        let idx = id.slot_idx as usize;
        if idx >= MAX_DOMAINS {
            return Err(DomainError::InvalidDomain);
        }
        let slot = &slots[idx];
        match slot.state {
            DomainState::Empty => {
                if slot.generation != id.generation {
                    Err(DomainError::StaleDomain)
                } else {
                    Err(DomainError::InvalidDomain)
                }
            }
            DomainState::Retired => Err(DomainError::StaleDomain),
            _ if slot.generation != id.generation => Err(DomainError::StaleDomain),
            _ => Ok(idx),
        }
    }

    /// Allocates and activates a new Execution Domain (`User` or `KernelWorker`).
    pub fn create_domain(
        &self,
        kind: DomainKind,
        owner_process: Option<ProcessRef>,
    ) -> Result<ManagedDomainId, DomainError> {
        let mut slots = self.slots.try_lock()?;
        let Some(idx) = slots.iter().position(|s| s.state == DomainState::Empty) else {
            return Err(DomainError::CapacityExceeded);
        };
        let generation = slots[idx].generation;
        let id = ManagedDomainId {
            slot_idx: idx as u16,
            generation,
        };
        self.authorities[idx].rebind_domain_id(id.domain_id())?;
        slots[idx] = DomainMeta {
            state: DomainState::Active,
            generation,
            kind,
            owner_process,
        };
        Ok(id)
    }

    /// Binds `proc_ref` as the sole owning Process of a `User` Domain.
    pub fn bind_owner_process(
        &self,
        id: ManagedDomainId,
        proc_ref: ProcessRef,
    ) -> Result<(), DomainError> {
        let mut slots = self.slots.try_lock()?;
        let idx = Self::validate_slot(&slots, id)?;
        if slots[idx].state != DomainState::Active {
            return Err(DomainError::AdmissionClosed);
        }
        if slots[idx].kind != DomainKind::User {
            return Err(DomainError::UserAuthorityForbiddenForKernelWorker);
        }
        if let Some(existing) = slots[idx].owner_process
            && existing != proc_ref
        {
            return Err(DomainError::AlreadyOwned);
        }
        if slots[idx].owner_process.is_some() {
            return Err(DomainError::AlreadyOwned);
        }
        slots[idx].owner_process = Some(proc_ref);
        Ok(())
    }

    pub fn owner_process(&self, id: ManagedDomainId) -> Result<Option<ProcessRef>, DomainError> {
        let slots = self.slots.try_lock()?;
        let idx = Self::validate_slot(&slots, id)?;
        Ok(slots[idx].owner_process)
    }

    /// Creates a separate Kernel worker authority context (`DOM-003`).
    pub fn create_kernel_worker_context(&self) -> Result<KernelWorkerContext, DomainError> {
        let id = self.create_domain(DomainKind::KernelWorker, None)?;
        Ok(KernelWorkerContext { domain_id: id })
    }

    pub fn domain_state(&self, id: ManagedDomainId) -> Result<DomainState, DomainError> {
        let slots = self.slots.try_lock()?;
        let idx = Self::validate_slot(&slots, id)?;
        Ok(slots[idx].state)
    }

    pub(crate) fn is_active(&self, id: ManagedDomainId) -> Result<bool, DomainError> {
        Ok(self.domain_state(id)? == DomainState::Active)
    }

    pub(crate) fn authority(&self, id: ManagedDomainId) -> Result<&DomainAuthority, DomainError> {
        let slots = self.slots.try_lock()?;
        let idx = Self::validate_slot(&slots, id)?;
        Ok(&self.authorities[idx])
    }

    /// Executes a crate-sealed [`ResourceEffectCommit`] inside `id`'s `DomainAuthority`.
    #[allow(clippy::too_many_arguments)]
    pub fn commit_effect<E: ResourceEffectCommit>(
        &self,
        revocation: &RevocationAuthority,
        id: ManagedDomainId,
        handle: HandleToken,
        cap: CapToken,
        lease: &OperationLease,
        expected_resource: ResourceIdentity,
        required_rights: ResourceRights,
        required_scope: &CapScope,
        effect: &mut E,
    ) -> Result<E::Output, DomainError> {
        let auth = self.authority(id)?;
        Ok(auth.commit_effect(
            revocation,
            handle,
            cap,
            lease,
            expected_resource,
            required_rights,
            required_scope,
            effect,
        )?)
    }

    pub fn domain_kind(&self, id: ManagedDomainId) -> Result<DomainKind, DomainError> {
        let slots = self.slots.try_lock()?;
        let idx = Self::validate_slot(&slots, id)?;
        Ok(slots[idx].kind)
    }

    /// Grants a root capability inside `id`, enforcing the admission barrier (`Active` only)
    /// and ensuring Kernel workers never inherit User authority (`DOM-003`).
    pub fn grant_root(
        &self,
        revocation: &RevocationAuthority,
        id: ManagedDomainId,
        resource: ResourceIdentity,
        rights: ResourceRights,
        scope: CapScope,
    ) -> Result<(HandleToken, CapToken), DomainError> {
        let slots = self.slots.try_lock()?;
        let idx = Self::validate_slot(&slots, id)?;
        if slots[idx].state != DomainState::Active {
            return Err(DomainError::AdmissionClosed);
        }
        Ok(self.authorities[idx].grant_root(revocation, resource, rights, scope)?)
    }

    /// Acquires an `OperationLease` inside `id`, rejecting admissions once closing begins.
    pub fn lookup_lease(
        &self,
        id: ManagedDomainId,
        handle: HandleToken,
    ) -> Result<OperationLease, DomainError> {
        let slots = self.slots.try_lock()?;
        let idx = Self::validate_slot(&slots, id)?;
        if slots[idx].state != DomainState::Active {
            return Err(DomainError::AdmissionClosed);
        }
        Ok(self.authorities[idx].lookup_lease(handle)?)
    }

    /// Releases an `OperationLease` (allowed during `Draining` so in-flight work finishes),
    /// returning the unconsumed `OperationLease` on transient error.
    pub fn release_lease(
        &self,
        revocation: &RevocationAuthority,
        id: ManagedDomainId,
        lease: OperationLease,
    ) -> Result<bool, (DomainError, OperationLease)> {
        let slots = match self.slots.try_lock() {
            Ok(g) => g,
            Err(e) => return Err((DomainError::Sync(e), lease)),
        };
        let idx = match Self::validate_slot(&slots, id) {
            Ok(i) => i,
            Err(e) => return Err((e, lease)),
        };
        self.authorities[idx]
            .release_lease(revocation, lease)
            .map_err(|(e, l)| (DomainError::Cap(e), l))
    }

    /// Closes Domain admission (`Active -> ClosingAdmission`).
    /// Subsequent new operations and grants are rejected immediately.
    pub fn close_admission(&self, id: ManagedDomainId) -> Result<(), DomainError> {
        let mut slots = self.slots.try_lock()?;
        let idx = Self::validate_slot(&slots, id)?;
        match slots[idx].state {
            DomainState::Active => {
                slots[idx].state = DomainState::ClosingAdmission;
                Ok(())
            }
            DomainState::ClosingAdmission
            | DomainState::Draining
            | DomainState::Closed
            | DomainState::IncompleteQuarantined => Ok(()),
            DomainState::Empty | DomainState::Retired => Err(DomainError::StaleDomain),
        }
    }

    /// Staged, non-blocking Domain close (`ClosingAdmission -> Draining -> Closed`):
    /// revokes/closes all live handles without waiting synchronously under lock.
    /// Returns `Err(DrainingInProgress)` if in-flight leases remain, or
    /// `Err(IncompleteQuarantined)` if cleanup fails closed.
    pub fn drain_and_close(
        &self,
        revocation: &RevocationAuthority,
        id: ManagedDomainId,
    ) -> Result<DomainState, DomainError> {
        let mut slots = self.slots.try_lock()?;
        let idx = Self::validate_slot(&slots, id)?;
        if slots[idx].state == DomainState::Closed {
            return Ok(DomainState::Closed);
        }
        if slots[idx].state == DomainState::IncompleteQuarantined {
            return Err(DomainError::IncompleteQuarantined);
        }
        if slots[idx].state == DomainState::Active {
            slots[idx].state = DomainState::ClosingAdmission;
        }

        // Snapshot live/closing handle tokens under `CAP_DOMAIN` (`40`) without holding
        // `DomainAuthority` across arbitrary waits.
        let dom_id = id.domain_id();
        let mut live_tokens = [HandleToken {
            domain_id: dom_id,
            slot_idx: 0,
            generation: 0,
        }; MAX_HANDLES_PER_DOMAIN];
        let mut live_len = 0usize;
        let mut closing_refs = 0u16;

        self.authorities[idx].with_inner(|inner| {
            for s_idx in 0..MAX_HANDLES_PER_DOMAIN {
                let s = inner.handles.slot_ref(s_idx);
                match s.state {
                    HandleSlotState::Live => {
                        live_tokens[live_len] = HandleToken {
                            domain_id: dom_id,
                            slot_idx: s_idx as u16,
                            generation: s.generation,
                        };
                        live_len += 1;
                    }
                    HandleSlotState::Closing => {
                        closing_refs = closing_refs.saturating_add(s.in_flight_refs);
                    }
                    HandleSlotState::TransferPending => {
                        closing_refs = closing_refs.saturating_add(1);
                    }
                    HandleSlotState::Empty
                    | HandleSlotState::Reserved
                    | HandleSlotState::Retired => {}
                }
            }
        })?;

        let mut remaining_refs = closing_refs;
        let mut had_quarantine = false;
        for tok in &live_tokens[..live_len] {
            match self.authorities[idx].close_handle(revocation, *tok, None) {
                Ok(CloseOutcome::Closed) => {}
                Ok(CloseOutcome::DeferredInProgress { remaining_refs: r }) => {
                    remaining_refs = remaining_refs.saturating_add(r);
                }
                Err(CapError::StaleHandle) => {}
                Err(CapError::ResourceQuarantined | CapError::ArithmeticOverflow) => {
                    had_quarantine = true;
                }
                Err(e) => {
                    slots[idx].state = DomainState::Draining;
                    return Err(DomainError::Cap(e));
                }
            }
        }

        if had_quarantine {
            slots[idx].state = DomainState::IncompleteQuarantined;
            return Err(DomainError::IncompleteQuarantined);
        }
        if remaining_refs > 0 {
            slots[idx].state = DomainState::Draining;
            return Err(DomainError::DrainingInProgress { remaining_refs });
        }
        slots[idx].state = DomainState::Closed;
        Ok(DomainState::Closed)
    }

    /// Retires a `Closed` Domain slot (advancing generation or permanently retiring at `u32::MAX`).
    /// Does not touch its Process, other Domains, or independently owned resources.
    pub fn retire_closed_domain(&self, id: ManagedDomainId) -> Result<(), DomainError> {
        let mut slots = self.slots.try_lock()?;
        let idx = Self::validate_slot(&slots, id)?;
        if slots[idx].state != DomainState::Closed {
            return Err(DomainError::DrainingInProgress { remaining_refs: 1 });
        }
        if let Some(next_gen) = slots[idx]
            .generation
            .checked_add(1)
            .filter(|&g| g <= MAX_DOMAIN_GENERATION)
        {
            slots[idx] = DomainMeta::empty();
            slots[idx].generation = next_gen;
        } else {
            slots[idx] = DomainMeta::empty();
            slots[idx].state = DomainState::Retired;
            slots[idx].generation = MAX_DOMAIN_GENERATION;
        }
        Ok(())
    }

    /// Returns a bounded read-only count of Execution Domains by state and kind.
    pub fn summary(&self) -> Result<DomainSummary, DomainError> {
        let slots = self.slots.try_lock()?;
        let mut s = DomainSummary::default();
        for slot in slots.iter() {
            match slot.state {
                DomainState::Active => match slot.kind {
                    DomainKind::User => s.active_user = s.active_user.saturating_add(1),
                    DomainKind::KernelWorker => s.active_kernel = s.active_kernel.saturating_add(1),
                },
                DomainState::ClosingAdmission | DomainState::Draining => {
                    s.closing_or_draining = s.closing_or_draining.saturating_add(1);
                }
                DomainState::IncompleteQuarantined => {
                    s.quarantined = s.quarantined.saturating_add(1);
                }
                _ => {}
            }
        }
        Ok(s)
    }

    /// Runs a scoped closure against the Domain's `DomainAuthority` (for tests or
    /// subsystem integration), enforcing `Active` state if `require_active` is set.
    pub fn with_domain_authority<R>(
        &self,
        id: ManagedDomainId,
        require_active: bool,
        f: impl FnOnce(&DomainAuthority) -> R,
    ) -> Result<R, DomainError> {
        let slots = self.slots.try_lock()?;
        let idx = Self::validate_slot(&slots, id)?;
        if require_active && slots[idx].state != DomainState::Active {
            return Err(DomainError::AdmissionClosed);
        }
        Ok(f(&self.authorities[idx]))
    }

    #[cfg(test)]
    pub(crate) fn force_max_generation_for_test(&self, slot_idx: usize) {
        if let Ok(mut slots) = self.slots.try_lock()
            && slot_idx < MAX_DOMAINS
            && slots[slot_idx].state == DomainState::Empty
        {
            slots[slot_idx].generation = u32::MAX;
        }
    }

    #[cfg(test)]
    pub(crate) fn set_state_for_test(&self, id: ManagedDomainId, state: DomainState) {
        if let Ok(mut slots) = self.slots.try_lock()
            && (id.slot_idx as usize) < MAX_DOMAINS
            && slots[id.slot_idx as usize].generation == id.generation
        {
            slots[id.slot_idx as usize].state = state;
        }
    }
}

impl Default for DomainManager {
    fn default() -> Self {
        Self::new()
    }
}
