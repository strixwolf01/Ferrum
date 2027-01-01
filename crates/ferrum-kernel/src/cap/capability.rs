// SPDX-License-Identifier: GPL-2.0-or-later

//! Capability Space, resource-specific rights/scope validation, and bounded
//! subtree revocation (`WP-07`, `AC-01 §4–§6`).

use crate::sync::{LockRank, TaskLock};

use super::{CapError, DomainId, ResourceIdentity, ResourceKind};

pub const MAX_CAPS_PER_DOMAIN: usize = 64;
pub const MAX_LINEAGE_NODES: usize = 128;

/// Semantic rights bits (`AC-01 §4`). Validated per [`ResourceKind`] — never
/// imposed uniformly across unrelated resource classes.
pub const RIGHT_USE: u32 = 1 << 0;
pub const RIGHT_READ: u32 = 1 << 1;
pub const RIGHT_WRITE: u32 = 1 << 2;
pub const RIGHT_CONTROL: u32 = 1 << 3;
pub const RIGHT_TRANSFER: u32 = 1 << 4;
pub const RIGHT_DERIVE: u32 = 1 << 5;
pub const RIGHT_QUERY: u32 = 1 << 6;

/// Returns the supported rights mask for a given [`ResourceKind`].
pub const fn supported_rights_mask(kind: ResourceKind) -> u32 {
    match kind {
        ResourceKind::MemoryObject => {
            RIGHT_READ | RIGHT_WRITE | RIGHT_CONTROL | RIGHT_TRANSFER | RIGHT_DERIVE
        }
        ResourceKind::Channel => {
            RIGHT_USE | RIGHT_READ | RIGHT_WRITE | RIGHT_CONTROL | RIGHT_TRANSFER | RIGHT_DERIVE
        }
        ResourceKind::Endpoint => {
            RIGHT_USE | RIGHT_READ | RIGHT_WRITE | RIGHT_CONTROL | RIGHT_DERIVE
        }
        ResourceKind::Process | ResourceKind::Thread => {
            RIGHT_CONTROL | RIGHT_TRANSFER | RIGHT_DERIVE
        }
        ResourceKind::Waitable => RIGHT_USE | RIGHT_CONTROL | RIGHT_TRANSFER | RIGHT_DERIVE,
        ResourceKind::DiagnosticSink => RIGHT_USE | RIGHT_WRITE | RIGHT_DERIVE,
        ResourceKind::Console => {
            RIGHT_QUERY | RIGHT_WRITE | RIGHT_READ | RIGHT_CONTROL | RIGHT_DERIVE
        }
        ResourceKind::SystemDiag => RIGHT_QUERY | RIGHT_DERIVE,
        ResourceKind::SelfTest => RIGHT_USE | RIGHT_DERIVE,
        ResourceKind::SystemPower => RIGHT_CONTROL | RIGHT_DERIVE,
        ResourceKind::None => 0,
    }
}

/// Resource-specific rights set (`AC-01 §4`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResourceRights {
    kind: ResourceKind,
    bits: u32,
}

impl ResourceRights {
    pub const fn new(kind: ResourceKind, bits: u32) -> Result<Self, CapError> {
        let mask = supported_rights_mask(kind);
        if (bits & !mask) != 0 {
            return Err(CapError::UnsupportedRight);
        }
        Ok(Self { kind, bits })
    }

    pub(crate) const fn none() -> Self {
        Self {
            kind: ResourceKind::None,
            bits: 0,
        }
    }

    pub const fn kind(self) -> ResourceKind {
        self.kind
    }

    pub const fn bits(self) -> u32 {
        self.bits
    }

    pub const fn contains(self, required: Self) -> bool {
        self.kind as u16 == required.kind as u16 && (self.bits & required.bits) == required.bits
    }

    /// `AUTH-004`: derived rights must be a subset of source rights for the same class.
    pub const fn is_subset_of(self, parent: Self) -> bool {
        self.kind as u16 == parent.kind as u16 && (self.bits & !parent.bits) == 0
    }
}

/// Resource-specific scope constraint (`AC-01 §4–§5`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapScope {
    Full,
    Range { offset: u64, len: u64 },
    Badge(u64),
}

impl CapScope {
    /// Returns `true` iff `self` is equal to or strictly narrower than `parent`.
    pub fn is_narrower_or_equal(&self, parent: &Self) -> bool {
        match (self, parent) {
            (Self::Full, Self::Full) => true,
            (Self::Range { offset, len }, Self::Full) => offset.checked_add(*len).is_some(),
            (Self::Badge(_), Self::Full) => true,
            (
                Self::Range { offset, len },
                Self::Range {
                    offset: p_off,
                    len: p_len,
                },
            ) => {
                let Some(end) = offset.checked_add(*len) else {
                    return false;
                };
                let Some(p_end) = p_off.checked_add(*p_len) else {
                    return false;
                };
                *offset >= *p_off && end <= p_end
            }
            (Self::Badge(b), Self::Badge(pb)) => b == pb,
            _ => false,
        }
    }
}

/// Unforgeable Capability slot reference inside a Domain's [`CapabilitySpace`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CapToken {
    pub(crate) domain_id: DomainId,
    pub(crate) slot_idx: u16,
    pub(crate) generation: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CapSlotRef {
    pub(crate) slot_idx: u16,
    pub(crate) generation: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LineageNodeRef {
    pub(crate) idx: u16,
    pub(crate) generation: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineageState {
    Empty,
    Reserved,
    Active,
    Revoked,
    Retired,
}

#[derive(Clone, Copy)]
struct LineageNode {
    state: LineageState,
    generation: u32,
    grant_refs: u16,
    parent: Option<u16>,
    first_child: Option<u16>,
    next_sibling: Option<u16>,
}

impl LineageNode {
    const fn empty() -> Self {
        Self {
            state: LineageState::Empty,
            generation: 1,
            grant_refs: 0,
            parent: None,
            first_child: None,
            next_sibling: None,
        }
    }
}

/// Capability-Core-owned bounded lineage & subtree revocation authority (`AC-01 §4`, `§6`).
pub struct RevocationAuthorityInner {
    nodes: [LineageNode; MAX_LINEAGE_NODES],
    revocation_epoch: u64,
}

impl RevocationAuthorityInner {
    pub const fn new() -> Self {
        Self {
            nodes: [LineageNode::empty(); MAX_LINEAGE_NODES],
            revocation_epoch: 1,
        }
    }

    pub const fn epoch(&self) -> u64 {
        self.revocation_epoch
    }

    pub(crate) fn alloc_root(&mut self) -> Result<LineageNodeRef, CapError> {
        self.alloc_node(None, LineageState::Active)
    }

    pub(crate) fn alloc_child(
        &mut self,
        parent: LineageNodeRef,
        state: LineageState,
    ) -> Result<LineageNodeRef, CapError> {
        self.validate_active(parent)?;
        self.alloc_node(Some(parent.idx), state)
    }

    fn alloc_node(
        &mut self,
        parent: Option<u16>,
        initial_state: LineageState,
    ) -> Result<LineageNodeRef, CapError> {
        let Some(idx) = self
            .nodes
            .iter()
            .position(|n| n.state == LineageState::Empty)
        else {
            return Err(CapError::CapacityExceeded);
        };
        let generation = self.nodes[idx].generation;
        let next_sibling = parent.and_then(|p| self.nodes[p as usize].first_child);
        if let Some(p) = parent {
            self.nodes[p as usize].first_child = Some(idx as u16);
        }
        self.nodes[idx] = LineageNode {
            state: initial_state,
            generation,
            grant_refs: if initial_state == LineageState::Active {
                1
            } else {
                0
            },
            parent,
            first_child: None,
            next_sibling,
        };
        Ok(LineageNodeRef {
            idx: idx as u16,
            generation,
        })
    }

    pub(crate) fn activate_reserved(&mut self, node_ref: LineageNodeRef) -> Result<(), CapError> {
        let idx = node_ref.idx as usize;
        if idx >= MAX_LINEAGE_NODES {
            return Err(CapError::InvalidHandle);
        }
        let node = &mut self.nodes[idx];
        if node.generation != node_ref.generation {
            return Err(CapError::StaleHandle);
        }
        if node.state == LineageState::Revoked {
            return Err(CapError::Revoked);
        }
        if node.state != LineageState::Reserved {
            return Err(CapError::InvalidHandle);
        }
        let parent_opt = self.nodes[idx].parent;
        if let Some(p_idx) = parent_opt
            && self.nodes[p_idx as usize].state != LineageState::Active
        {
            self.nodes[idx].state = LineageState::Revoked;
            return Err(CapError::Revoked);
        }
        let next_refs = self.nodes[idx]
            .grant_refs
            .checked_add(1)
            .ok_or(CapError::ArithmeticOverflow)?;
        self.nodes[idx].state = LineageState::Active;
        self.nodes[idx].grant_refs = next_refs;
        Ok(())
    }

    pub(crate) fn validate_active(&self, node_ref: LineageNodeRef) -> Result<(), CapError> {
        let idx = node_ref.idx as usize;
        if idx >= MAX_LINEAGE_NODES {
            return Err(CapError::InvalidHandle);
        }
        let node = &self.nodes[idx];
        if node.generation != node_ref.generation {
            return Err(CapError::StaleHandle);
        }
        match node.state {
            LineageState::Active => Ok(()),
            LineageState::Revoked => Err(CapError::Revoked),
            LineageState::Empty | LineageState::Reserved | LineageState::Retired => {
                Err(CapError::StaleHandle)
            }
        }
    }

    /// Marks `node_ref` and every descendant in its lineage subtree `Revoked`
    /// using bounded fixed-capacity iterative DFS (`O(MAX_LINEAGE_NODES)`).
    /// Preflights `revocation_epoch.checked_add(1)` BEFORE any mutation.
    pub(crate) fn revoke_subtree(&mut self, node_ref: LineageNodeRef) -> Result<usize, CapError> {
        let root_idx = node_ref.idx as usize;
        if root_idx >= MAX_LINEAGE_NODES {
            return Err(CapError::InvalidHandle);
        }
        if self.nodes[root_idx].generation != node_ref.generation {
            return Err(CapError::StaleHandle);
        }
        if matches!(
            self.nodes[root_idx].state,
            LineageState::Empty | LineageState::Retired
        ) {
            return Err(CapError::StaleHandle);
        }
        let next_epoch = self
            .revocation_epoch
            .checked_add(1)
            .ok_or(CapError::ArithmeticOverflow)?;

        let mut stack = [0u16; MAX_LINEAGE_NODES];
        let mut sp = 0usize;
        stack[sp] = node_ref.idx;
        sp += 1;

        let mut revoked_count = 0usize;
        while sp > 0 {
            sp -= 1;
            let cur = stack[sp] as usize;
            if matches!(
                self.nodes[cur].state,
                LineageState::Active | LineageState::Reserved
            ) {
                self.nodes[cur].state = LineageState::Revoked;
                revoked_count += 1;
            }
            let mut child = self.nodes[cur].first_child;
            while let Some(c_idx) = child {
                if sp < MAX_LINEAGE_NODES {
                    stack[sp] = c_idx;
                    sp += 1;
                }
                child = self.nodes[c_idx as usize].next_sibling;
            }
        }
        self.revocation_epoch = next_epoch;
        Ok(revoked_count)
    }

    /// Immediately revokes a grant and all descendants in its subtree for a
    /// deferred Handle close while keeping `grant_refs` intact until the final
    /// `OperationLease` is released.
    ///
    /// Preflights `revocation_epoch.checked_add(1)` before any mutation whenever
    /// descendants exist. If the node is already `Revoked`, this is a no-op
    /// without advancing `revocation_epoch` again.
    pub(crate) fn revoke_for_deferred_close(
        &mut self,
        node_ref: LineageNodeRef,
    ) -> Result<(), CapError> {
        let idx = node_ref.idx as usize;
        if idx >= MAX_LINEAGE_NODES {
            return Err(CapError::InvalidHandle);
        }
        if self.nodes[idx].generation != node_ref.generation {
            return Err(CapError::StaleHandle);
        }
        if matches!(
            self.nodes[idx].state,
            LineageState::Empty | LineageState::Retired
        ) {
            return Err(CapError::StaleHandle);
        }
        if self.nodes[idx].state == LineageState::Revoked {
            return Ok(());
        }
        if self.nodes[idx].first_child.is_some() {
            let next_epoch = self
                .revocation_epoch
                .checked_add(1)
                .ok_or(CapError::ArithmeticOverflow)?;
            self.nodes[idx].state = LineageState::Revoked;
            let mut stack = [0u16; MAX_LINEAGE_NODES];
            let mut sp = 0usize;
            let mut c_opt = self.nodes[idx].first_child;
            while let Some(c) = c_opt {
                if sp < MAX_LINEAGE_NODES {
                    stack[sp] = c;
                    sp += 1;
                }
                c_opt = self.nodes[c as usize].next_sibling;
            }
            while sp > 0 {
                sp -= 1;
                let cur = stack[sp] as usize;
                if matches!(
                    self.nodes[cur].state,
                    LineageState::Active | LineageState::Reserved
                ) {
                    self.nodes[cur].state = LineageState::Revoked;
                }
                let mut ch = self.nodes[cur].first_child;
                while let Some(c_idx) = ch {
                    if sp < MAX_LINEAGE_NODES {
                        stack[sp] = c_idx;
                        sp += 1;
                    }
                    ch = self.nodes[c_idx as usize].next_sibling;
                }
            }
            self.revocation_epoch = next_epoch;
        } else {
            self.nodes[idx].state = LineageState::Revoked;
        }
        Ok(())
    }

    /// Closes a grant (`grant_refs` checked decrement) and enforces the default
    /// WP-07 parent/child lifetime policy: closing a parent invalidates all
    /// descendants in its subtree, while closing a child preserves its parent
    /// and siblings and prunes unused nodes bottom-up.
    pub(crate) fn close_grant_and_prune(
        &mut self,
        node_ref: LineageNodeRef,
    ) -> Result<(), CapError> {
        let idx = node_ref.idx as usize;
        if idx >= MAX_LINEAGE_NODES {
            return Err(CapError::InvalidHandle);
        }
        if self.nodes[idx].generation != node_ref.generation {
            return Err(CapError::StaleHandle);
        }
        if matches!(
            self.nodes[idx].state,
            LineageState::Empty | LineageState::Retired
        ) {
            return Err(CapError::StaleHandle);
        }
        let next_refs = self.nodes[idx]
            .grant_refs
            .checked_sub(1)
            .ok_or(CapError::ArithmeticOverflow)?;
        if next_refs == 0
            && self.nodes[idx].first_child.is_some()
            && self.nodes[idx].state != LineageState::Revoked
        {
            let next_epoch = self
                .revocation_epoch
                .checked_add(1)
                .ok_or(CapError::ArithmeticOverflow)?;
            self.nodes[idx].grant_refs = 0;
            self.nodes[idx].state = LineageState::Revoked;
            let mut stack = [0u16; MAX_LINEAGE_NODES];
            let mut sp = 0usize;
            let mut c_opt = self.nodes[idx].first_child;
            while let Some(c) = c_opt {
                if sp < MAX_LINEAGE_NODES {
                    stack[sp] = c;
                    sp += 1;
                }
                c_opt = self.nodes[c as usize].next_sibling;
            }
            while sp > 0 {
                sp -= 1;
                let cur = stack[sp] as usize;
                if matches!(
                    self.nodes[cur].state,
                    LineageState::Active | LineageState::Reserved
                ) {
                    self.nodes[cur].state = LineageState::Revoked;
                }
                let mut ch = self.nodes[cur].first_child;
                while let Some(c_idx) = ch {
                    if sp < MAX_LINEAGE_NODES {
                        stack[sp] = c_idx;
                        sp += 1;
                    }
                    ch = self.nodes[c_idx as usize].next_sibling;
                }
            }
            self.revocation_epoch = next_epoch;
        } else {
            self.nodes[idx].grant_refs = next_refs;
        }
        self.prune_upward_from(node_ref.idx);
        Ok(())
    }

    fn prune_upward_from(&mut self, start_idx: u16) {
        let mut cur_opt = Some(start_idx);
        while let Some(cur) = cur_opt {
            let idx = cur as usize;
            if self.nodes[idx].grant_refs > 0 || self.nodes[idx].first_child.is_some() {
                break;
            }
            if matches!(
                self.nodes[idx].state,
                LineageState::Empty | LineageState::Retired
            ) {
                break;
            }
            let parent_opt = self.nodes[idx].parent;
            let sib_opt = self.nodes[idx].next_sibling;
            if let Some(p_idx) = parent_opt {
                let mut prev: Option<u16> = None;
                let mut c_cur = self.nodes[p_idx as usize].first_child;
                while let Some(c) = c_cur {
                    if c == cur {
                        if let Some(prev_idx) = prev {
                            self.nodes[prev_idx as usize].next_sibling = sib_opt;
                        } else {
                            self.nodes[p_idx as usize].first_child = sib_opt;
                        }
                        break;
                    }
                    prev = Some(c);
                    c_cur = self.nodes[c as usize].next_sibling;
                }
            }
            if let Some(next_gen) = self.nodes[idx].generation.checked_add(1) {
                self.nodes[idx] = LineageNode {
                    state: LineageState::Empty,
                    generation: next_gen,
                    grant_refs: 0,
                    parent: None,
                    first_child: None,
                    next_sibling: None,
                };
            } else {
                self.nodes[idx] = LineageNode {
                    state: LineageState::Retired,
                    generation: u32::MAX,
                    grant_refs: 0,
                    parent: None,
                    first_child: None,
                    next_sibling: None,
                };
            }
            cur_opt = parent_opt;
        }
    }

    pub(crate) fn release_unlinked_reserved(
        &mut self,
        node_ref: LineageNodeRef,
    ) -> Result<(), CapError> {
        let idx = node_ref.idx as usize;
        if idx >= MAX_LINEAGE_NODES {
            return Err(CapError::InvalidHandle);
        }
        if self.nodes[idx].generation != node_ref.generation {
            return Err(CapError::StaleHandle);
        }
        if !matches!(
            self.nodes[idx].state,
            LineageState::Reserved | LineageState::Revoked | LineageState::Active
        ) {
            return Ok(());
        }
        self.nodes[idx].grant_refs = 0;
        self.prune_upward_from(node_ref.idx);
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn active_or_reserved_count(&self) -> usize {
        self.nodes
            .iter()
            .filter(|n| !matches!(n.state, LineageState::Empty | LineageState::Retired))
            .count()
    }

    #[cfg(test)]
    pub(crate) fn force_max_generation_for_test(&mut self, idx: usize) {
        if idx < MAX_LINEAGE_NODES && self.nodes[idx].state == LineageState::Empty {
            self.nodes[idx].generation = u32::MAX;
        }
    }

    #[cfg(test)]
    pub(crate) fn force_max_epoch_for_test(&mut self) {
        self.revocation_epoch = u64::MAX;
    }

    #[cfg(test)]
    pub(crate) fn force_max_grant_refs_for_test(&mut self, idx: usize) {
        if idx < MAX_LINEAGE_NODES {
            self.nodes[idx].grant_refs = u16::MAX;
        }
    }

    #[cfg(test)]
    pub(crate) fn grant_refs_for_test(&self, idx: usize) -> u16 {
        self.nodes[idx].grant_refs
    }

    #[cfg(test)]
    pub(crate) fn node_state_for_test(&self, idx: usize) -> LineageState {
        self.nodes[idx].state
    }

    #[cfg(test)]
    pub(crate) fn revocation_epoch_for_test(&self) -> u64 {
        self.revocation_epoch
    }
}

impl Default for RevocationAuthorityInner {
    fn default() -> Self {
        Self::new()
    }
}

/// Shared [`RevocationAuthorityInner`] protected at [`LockRank::REVOCATION`].
pub struct RevocationAuthority {
    inner: TaskLock<RevocationAuthorityInner>,
}

impl RevocationAuthority {
    pub const fn new() -> Self {
        Self {
            inner: TaskLock::new(LockRank::REVOCATION, RevocationAuthorityInner::new()),
        }
    }

    pub fn with_authority<R>(
        &self,
        f: impl FnOnce(&mut RevocationAuthorityInner) -> R,
    ) -> Result<R, CapError> {
        let mut guard = self.inner.try_lock()?;
        Ok(f(&mut guard))
    }
}

impl Default for RevocationAuthority {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapSlotState {
    Empty,
    Reserved,
    Active,
    TransferPending,
    Retired,
}

#[derive(Clone, Copy)]
pub(crate) struct CapSlot {
    pub(crate) state: CapSlotState,
    pub(crate) generation: u32,
    pub(crate) resource: ResourceIdentity,
    pub(crate) rights: ResourceRights,
    pub(crate) scope: CapScope,
    pub(crate) lineage: LineageNodeRef,
}

impl CapSlot {
    const fn empty() -> Self {
        Self {
            state: CapSlotState::Empty,
            generation: 1,
            resource: ResourceIdentity::none(),
            rights: ResourceRights {
                kind: ResourceKind::None,
                bits: 0,
            },
            scope: CapScope::Full,
            lineage: LineageNodeRef {
                idx: 0,
                generation: 0,
            },
        }
    }
}

/// Domain-owned Capability Space (`MAX_CAPS_PER_DOMAIN = 64`).
pub struct CapabilitySpace {
    domain_id: DomainId,
    slots: [CapSlot; MAX_CAPS_PER_DOMAIN],
}

impl CapabilitySpace {
    pub const fn new(domain_id: DomainId) -> Self {
        Self {
            domain_id,
            slots: [CapSlot::empty(); MAX_CAPS_PER_DOMAIN],
        }
    }

    pub(crate) fn set_domain_id(&mut self, domain_id: DomainId) {
        self.domain_id = domain_id;
    }

    pub(crate) fn slot_ref(&self, idx: usize) -> &CapSlot {
        &self.slots[idx]
    }

    pub(crate) fn insert(
        &mut self,
        resource: ResourceIdentity,
        rights: ResourceRights,
        scope: CapScope,
        lineage: LineageNodeRef,
    ) -> Result<(CapToken, CapSlotRef), CapError> {
        if rights.kind() != resource.kind {
            return Err(CapError::UnsupportedRight);
        }
        let Some(idx) = self
            .slots
            .iter()
            .position(|s| s.state == CapSlotState::Empty)
        else {
            return Err(CapError::CapacityExceeded);
        };
        let generation = self.slots[idx].generation;
        self.slots[idx] = CapSlot {
            state: CapSlotState::Active,
            generation,
            resource,
            rights,
            scope,
            lineage,
        };
        Ok((
            CapToken {
                domain_id: self.domain_id,
                slot_idx: idx as u16,
                generation,
            },
            CapSlotRef {
                slot_idx: idx as u16,
                generation,
            },
        ))
    }

    pub(crate) fn has_empty_slot(&self) -> bool {
        self.slots.iter().any(|s| s.state == CapSlotState::Empty)
    }

    pub(crate) fn check_reserved(&self, slot_idx: u16, generation: u32) -> Result<(), CapError> {
        let idx = slot_idx as usize;
        if idx >= MAX_CAPS_PER_DOMAIN {
            return Err(CapError::InvalidHandle);
        }
        let slot = &self.slots[idx];
        if slot.state != CapSlotState::Reserved || slot.generation != generation {
            return Err(CapError::StaleHandle);
        }
        Ok(())
    }

    pub(crate) fn reserve_slot(&mut self) -> Result<(u16, u32), CapError> {
        let Some(idx) = self
            .slots
            .iter()
            .position(|s| s.state == CapSlotState::Empty)
        else {
            return Err(CapError::CapacityExceeded);
        };
        let generation = self.slots[idx].generation;
        self.slots[idx].state = CapSlotState::Reserved;
        Ok((idx as u16, generation))
    }

    pub(crate) fn commit_reserved(
        &mut self,
        slot_idx: u16,
        generation: u32,
        resource: ResourceIdentity,
        rights: ResourceRights,
        scope: CapScope,
        lineage: LineageNodeRef,
    ) -> Result<(CapToken, CapSlotRef), CapError> {
        let idx = slot_idx as usize;
        if idx >= MAX_CAPS_PER_DOMAIN {
            return Err(CapError::InvalidHandle);
        }
        let slot = &mut self.slots[idx];
        if slot.state != CapSlotState::Reserved || slot.generation != generation {
            return Err(CapError::StaleHandle);
        }
        slot.state = CapSlotState::Active;
        slot.resource = resource;
        slot.rights = rights;
        slot.scope = scope;
        slot.lineage = lineage;
        Ok((
            CapToken {
                domain_id: self.domain_id,
                slot_idx,
                generation,
            },
            CapSlotRef {
                slot_idx,
                generation,
            },
        ))
    }

    pub(crate) fn rollback_to_reserved(
        &mut self,
        slot_idx: u16,
        generation: u32,
    ) -> Result<(), CapError> {
        let idx = slot_idx as usize;
        if idx >= MAX_CAPS_PER_DOMAIN
            || self.slots[idx].state != CapSlotState::Active
            || self.slots[idx].generation != generation
        {
            return Err(CapError::StaleHandle);
        }
        self.slots[idx] = CapSlot::empty();
        self.slots[idx].state = CapSlotState::Reserved;
        self.slots[idx].generation = generation;
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn slots_iter(&self) -> &[CapSlot; MAX_CAPS_PER_DOMAIN] {
        &self.slots
    }

    pub(crate) fn abort_reserved(
        &mut self,
        slot_idx: u16,
        generation: u32,
    ) -> Result<(), CapError> {
        let idx = slot_idx as usize;
        if idx >= MAX_CAPS_PER_DOMAIN {
            return Err(CapError::InvalidHandle);
        }
        let slot = &mut self.slots[idx];
        if slot.state != CapSlotState::Reserved || slot.generation != generation {
            return Err(CapError::StaleHandle);
        }
        slot.state = CapSlotState::Empty;
        Ok(())
    }

    pub(crate) fn get_by_ref(&self, cap_ref: CapSlotRef) -> Result<&CapSlot, CapError> {
        let idx = cap_ref.slot_idx as usize;
        if idx >= MAX_CAPS_PER_DOMAIN {
            return Err(CapError::InvalidHandle);
        }
        let slot = &self.slots[idx];
        if !matches!(
            slot.state,
            CapSlotState::Active | CapSlotState::TransferPending
        ) || slot.generation != cap_ref.generation
        {
            return Err(CapError::StaleHandle);
        }
        Ok(slot)
    }

    pub(crate) fn get_mut_by_ref(&mut self, cap_ref: CapSlotRef) -> Result<&mut CapSlot, CapError> {
        let idx = cap_ref.slot_idx as usize;
        if idx >= MAX_CAPS_PER_DOMAIN {
            return Err(CapError::InvalidHandle);
        }
        let slot = &mut self.slots[idx];
        if !matches!(
            slot.state,
            CapSlotState::Active | CapSlotState::TransferPending
        ) || slot.generation != cap_ref.generation
        {
            return Err(CapError::StaleHandle);
        }
        Ok(slot)
    }

    pub(crate) fn retire_or_advance_slot(&mut self, cap_ref: CapSlotRef) -> Result<(), CapError> {
        let idx = cap_ref.slot_idx as usize;
        if idx >= MAX_CAPS_PER_DOMAIN || self.slots[idx].generation != cap_ref.generation {
            return Err(CapError::StaleHandle);
        }
        if let Some(next_gen) = self.slots[idx].generation.checked_add(1) {
            self.slots[idx] = CapSlot::empty();
            self.slots[idx].generation = next_gen;
        } else {
            self.slots[idx] = CapSlot::empty();
            self.slots[idx].state = CapSlotState::Retired;
            self.slots[idx].generation = u32::MAX;
        }
        Ok(())
    }
}
