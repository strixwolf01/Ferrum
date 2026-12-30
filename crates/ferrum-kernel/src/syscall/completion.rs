// SPDX-License-Identifier: GPL-2.0-or-later

//! Domain-scoped `UserCompletionTable` and FIFO `DomainRecvRecoveryTable`
//! (`WP-10-DESIGN.md` §7.2, §11).

#[cfg(test)]
use core::sync::atomic::{AtomicBool, AtomicUsize};
use core::sync::atomic::{AtomicU8, AtomicU32, AtomicU64, Ordering};

use crate::cap::HandleToken;
use crate::domain::{DomainManager, MAX_DOMAINS, ManagedDomainId};
use crate::ipc::channel::CompletionToken;
use crate::ipc::{DeliveredMessage, EndpointId, IpcError, IpcManager};
use crate::sync::{LockRank, TaskLock};

use super::abi::{
    ABI_VERSION_1, ERR_ALREADY_TERMINAL, ERR_CAPACITY_EXCEEDED, ERR_DOMAIN_CLOSING,
    ERR_DOMAIN_MISMATCH, ERR_INTERNAL, ERR_INVALID_ARG, ERR_OVERFLOW, ERR_QUIESCENCE_PENDING,
    ERR_STALE_COMPLETION, UserCompletionToken, validate_completion_token,
};

pub const MAX_USER_COMPLETION_ENTRIES: usize = 128;
pub const MAX_PENDING_RECV_DELIVERIES: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompletionEntryState {
    Empty,
    Reserved,
    Active,
    Retiring,
}

#[derive(Clone, Copy)]
struct CompletionEntry {
    state: CompletionEntryState,
    active_ops: u16,
    /// Bitmask of currently active logical leases (`bit k == 1` iff lease `k` is live).
    /// Invariant: `active_ops == active_lease_mask.count_ones() as u16`.
    active_lease_mask: u32,
    consume_claimed: bool,
    consume_retry_pending: bool,
    copy_out_pending: bool,
    issuing_domain: ManagedDomainId,
    token_lo: u64,
    token_hi: u64,
    request_cookie: u64,
    internal_token: Option<CompletionToken>,
}

impl CompletionEntry {
    const fn empty() -> Self {
        Self {
            state: CompletionEntryState::Empty,
            active_ops: 0,
            active_lease_mask: 0,
            consume_claimed: false,
            consume_retry_pending: false,
            copy_out_pending: false,
            issuing_domain: ManagedDomainId {
                slot_idx: 0,
                generation: 0,
            },
            token_lo: 0,
            token_hi: 0,
            request_cookie: 0,
            internal_token: None,
        }
    }

    fn alloc_lease_bit(&mut self) -> Result<u8, u64> {
        let free = !self.active_lease_mask;
        if free == 0 {
            return Err(ERR_CAPACITY_EXCEEDED);
        }
        let bit = free.trailing_zeros() as u8;
        self.active_lease_mask |= 1u32 << bit;
        self.active_ops = self.active_lease_mask.count_ones() as u16;
        Ok(bit)
    }

    fn release_lease_bit(&mut self, bit: u8) {
        if bit < 32 {
            self.active_lease_mask &= !(1u32 << bit);
            self.active_ops = self.active_lease_mask.count_ones() as u16;
        }
    }
}

/// Logical operation/reservation lease handle referencing one `UserCompletionTable` slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompletionLeaseToken {
    pub slot_idx: usize,
    pub token_lo: u64,
    pub token_hi: u64,
    pub lease_bit: u8,
    pub internal_token: Option<CompletionToken>,
}

pub struct UserCompletionTableInner {
    entries: [CompletionEntry; MAX_USER_COMPLETION_ENTRIES],
    domain_closing: [bool; MAX_DOMAINS],
    next_handle_id: u64,
    next_issue_epoch: u64,
}

impl UserCompletionTableInner {
    pub const fn new() -> Self {
        Self {
            entries: [CompletionEntry::empty(); MAX_USER_COMPLETION_ENTRIES],
            domain_closing: [false; MAX_DOMAINS],
            next_handle_id: 1,
            next_issue_epoch: 1,
        }
    }

    pub fn reopen_domain_slot(&mut self, slot_idx: usize) {
        if slot_idx < MAX_DOMAINS {
            self.domain_closing[slot_idx] = false;
        }
    }

    /// Pre-reserves a `Reserved` slot with `active_ops = 1` before `SYS_IPC_SEND` commits.
    pub fn reserve_send(
        &mut self,
        dom: ManagedDomainId,
        request_cookie: u64,
    ) -> Result<CompletionLeaseToken, u64> {
        let d_idx = dom.slot_idx as usize;
        if d_idx >= MAX_DOMAINS || self.domain_closing[d_idx] {
            return Err(ERR_DOMAIN_CLOSING);
        }
        if request_cookie != 0
            && self.entries.iter().any(|e| {
                matches!(
                    e.state,
                    CompletionEntryState::Reserved | CompletionEntryState::Active
                ) && e.issuing_domain == dom
                    && e.request_cookie == request_cookie
            })
        {
            return Err(ERR_INVALID_ARG);
        }
        let Some(idx) = self
            .entries
            .iter()
            .position(|e| e.state == CompletionEntryState::Empty && e.active_ops == 0)
        else {
            return Err(ERR_CAPACITY_EXCEEDED);
        };
        let next_lo = self.next_handle_id.checked_add(1).ok_or(ERR_OVERFLOW)?;
        let next_hi = self.next_issue_epoch.checked_add(1).ok_or(ERR_OVERFLOW)?;
        let token_lo = self.next_handle_id;
        let token_hi = self.next_issue_epoch;
        self.next_handle_id = next_lo;
        self.next_issue_epoch = next_hi;

        self.entries[idx] = CompletionEntry {
            state: CompletionEntryState::Reserved,
            active_ops: 1,
            active_lease_mask: 1u32 << 0,
            consume_claimed: false,
            consume_retry_pending: false,
            copy_out_pending: false,
            issuing_domain: dom,
            token_lo,
            token_hi,
            request_cookie,
            internal_token: None,
        };
        Ok(CompletionLeaseToken {
            slot_idx: idx,
            token_lo,
            token_hi,
            lease_bit: 0,
            internal_token: None,
        })
    }

    /// Aborts a `Reserved` send before IPC commit and releases its reservation lease.
    pub fn abort_send_reservation(&mut self, lease: CompletionLeaseToken) {
        if lease.slot_idx >= MAX_USER_COMPLETION_ENTRIES {
            return;
        }
        let e = &mut self.entries[lease.slot_idx];
        if e.token_lo != lease.token_lo || e.token_hi != lease.token_hi {
            return;
        }
        e.state = CompletionEntryState::Retiring;
        e.internal_token = None;
        e.copy_out_pending = false;
        e.request_cookie = 0;
        e.release_lease_bit(lease.lease_bit);
        if e.active_ops == 0 && !e.consume_retry_pending {
            *e = CompletionEntry::empty();
        }
    }

    /// Binds a committed internal `CompletionToken` into the pre-reserved entry.
    /// Returns `Ok(Some(user_token))` if active, or `Ok(None)` if Domain teardown
    /// moved the entry to `Retiring` while `send` was in flight (caller skips copy-out
    /// and retains the internal token for teardown reclamation).
    pub fn bind_completion(
        &mut self,
        lease: &mut CompletionLeaseToken,
        internal: CompletionToken,
    ) -> Result<Option<UserCompletionToken>, u64> {
        if lease.slot_idx >= MAX_USER_COMPLETION_ENTRIES {
            return Err(ERR_INTERNAL);
        }
        let e = &mut self.entries[lease.slot_idx];
        if e.token_lo != lease.token_lo || e.token_hi != lease.token_hi {
            return Err(ERR_STALE_COMPLETION);
        }
        e.internal_token = Some(internal);
        lease.internal_token = Some(internal);
        match e.state {
            CompletionEntryState::Reserved => {
                e.state = CompletionEntryState::Active;
                Ok(Some(UserCompletionToken {
                    size: 24,
                    version: ABI_VERSION_1,
                    token_lo: e.token_lo,
                    token_hi: e.token_hi,
                }))
            }
            CompletionEntryState::Retiring => {
                e.copy_out_pending = false;
                e.consume_retry_pending = true;
                Ok(None)
            }
            _ => Err(ERR_STALE_COMPLETION),
        }
    }

    /// Finalizes initial send copy-out result and releases the reservation lease.
    pub fn finish_send_copy_out(&mut self, lease: CompletionLeaseToken, copy_ok: bool) {
        if lease.slot_idx >= MAX_USER_COMPLETION_ENTRIES {
            return;
        }
        let e = &mut self.entries[lease.slot_idx];
        if e.token_lo != lease.token_lo || e.token_hi != lease.token_hi {
            return;
        }
        if e.state == CompletionEntryState::Active {
            if copy_ok {
                e.copy_out_pending = false;
                e.request_cookie = 0;
            } else {
                e.copy_out_pending = true;
            }
        }
        e.release_lease_bit(lease.lease_bit);
        if e.state == CompletionEntryState::Retiring
            && e.active_ops == 0
            && !e.consume_retry_pending
        {
            *e = CompletionEntry::empty();
        }
    }

    /// Looks up a Domain-owned `copy_out_pending` send completion by `request_cookie`
    /// and acquires an operation lease for copy-out retry (survives issuing Thread exit).
    pub fn claim_pending_send(
        &mut self,
        dom: ManagedDomainId,
        request_cookie: u64,
    ) -> Result<(CompletionLeaseToken, UserCompletionToken), u64> {
        if request_cookie == 0 {
            return Err(ERR_INVALID_ARG);
        }
        let d_idx = dom.slot_idx as usize;
        if d_idx >= MAX_DOMAINS || self.domain_closing[d_idx] {
            return Err(ERR_DOMAIN_CLOSING);
        }
        let Some(idx) = self.entries.iter().position(|e| {
            e.state == CompletionEntryState::Active
                && e.issuing_domain == dom
                && e.copy_out_pending
                && e.request_cookie == request_cookie
        }) else {
            return Err(ERR_STALE_COMPLETION);
        };
        let e = &mut self.entries[idx];
        let lease_bit = e.alloc_lease_bit()?;
        let lease = CompletionLeaseToken {
            slot_idx: idx,
            token_lo: e.token_lo,
            token_hi: e.token_hi,
            lease_bit,
            internal_token: e.internal_token,
        };
        let tok = UserCompletionToken {
            size: 24,
            version: ABI_VERSION_1,
            token_lo: e.token_lo,
            token_hi: e.token_hi,
        };
        Ok((lease, tok))
    }

    /// Bounded scan resolving a public `UserCompletionToken` for `caller_dom`
    /// and acquiring a `CompletionOpLease` (`active_ops += 1`).
    pub fn resolve_and_lease(
        &mut self,
        caller_dom: ManagedDomainId,
        req: &UserCompletionToken,
    ) -> Result<CompletionLeaseToken, u64> {
        validate_completion_token(req)?;
        let Some(idx) = self.entries.iter().position(|e| {
            e.state == CompletionEntryState::Active
                && e.token_lo == req.token_lo
                && e.token_hi == req.token_hi
        }) else {
            return Err(ERR_STALE_COMPLETION);
        };
        let e = &mut self.entries[idx];
        if e.issuing_domain != caller_dom {
            return Err(ERR_DOMAIN_MISMATCH);
        }
        let lease_bit = e.alloc_lease_bit()?;
        Ok(CompletionLeaseToken {
            slot_idx: idx,
            token_lo: e.token_lo,
            token_hi: e.token_hi,
            lease_bit,
            internal_token: e.internal_token,
        })
    }

    /// Atomically claims consumption after successful `copy_to_user`, transitioning
    /// `Active -> Retiring` so at most one caller can consume the internal completion.
    pub fn claim_consume(&mut self, lease: &CompletionLeaseToken) -> Result<CompletionToken, u64> {
        if lease.slot_idx >= MAX_USER_COMPLETION_ENTRIES {
            return Err(ERR_INTERNAL);
        }
        let e = &mut self.entries[lease.slot_idx];
        if e.token_lo != lease.token_lo || e.token_hi != lease.token_hi {
            return Err(ERR_STALE_COMPLETION);
        }
        if e.state != CompletionEntryState::Active || e.consume_claimed {
            return Err(ERR_STALE_COMPLETION);
        }
        let Some(internal) = e.internal_token else {
            return Err(ERR_INTERNAL);
        };
        e.consume_claimed = true;
        e.state = CompletionEntryState::Retiring;
        Ok(internal)
    }

    /// Records the result of `IpcManager::consume_completion` after `Retiring` and
    /// releases the caller's operation lease. On unexpected failure (`retryable = true`),
    /// preserves `Retiring` + `consume_retry_pending = true` + `internal_token`.
    pub fn finish_consume(&mut self, lease: CompletionLeaseToken, retryable_failure: bool) {
        if lease.slot_idx >= MAX_USER_COMPLETION_ENTRIES {
            return;
        }
        let e = &mut self.entries[lease.slot_idx];
        if e.token_lo != lease.token_lo || e.token_hi != lease.token_hi {
            return;
        }
        if retryable_failure {
            e.consume_retry_pending = true;
        } else {
            e.consume_retry_pending = false;
            e.internal_token = None;
        }
        e.release_lease_bit(lease.lease_bit);
        if e.state == CompletionEntryState::Retiring
            && e.active_ops == 0
            && !e.consume_retry_pending
        {
            *e = CompletionEntry::empty();
        }
    }

    pub fn release_op_lease(&mut self, lease: CompletionLeaseToken) {
        if lease.slot_idx >= MAX_USER_COMPLETION_ENTRIES {
            return;
        }
        let e = &mut self.entries[lease.slot_idx];
        if e.token_lo != lease.token_lo || e.token_hi != lease.token_hi {
            return;
        }
        e.release_lease_bit(lease.lease_bit);
        if e.state == CompletionEntryState::Retiring
            && e.active_ops == 0
            && !e.consume_retry_pending
        {
            *e = CompletionEntry::empty();
        }
    }

    /// Blocks new reservations for `dom` and marks all `Reserved`/`Active` entries `Retiring`.
    /// Returns the number of entries still pinned by active leases or pending consume retries.
    pub fn begin_domain_teardown(&mut self, dom: ManagedDomainId) -> usize {
        let d_idx = dom.slot_idx as usize;
        if d_idx < MAX_DOMAINS {
            self.domain_closing[d_idx] = true;
        }
        let mut remaining = 0usize;
        for e in &mut self.entries {
            if e.state != CompletionEntryState::Empty && e.issuing_domain == dom {
                if matches!(
                    e.state,
                    CompletionEntryState::Reserved | CompletionEntryState::Active
                ) {
                    e.state = CompletionEntryState::Retiring;
                    e.copy_out_pending = false;
                    if e.internal_token.is_some() {
                        e.consume_retry_pending = true;
                    }
                }
                if e.active_ops == 0 && !e.consume_retry_pending {
                    *e = CompletionEntry::empty();
                } else {
                    remaining += 1;
                }
            }
        }
        remaining
    }

    pub fn collect_retryable_consumes(
        &mut self,
        dom: Option<ManagedDomainId>,
    ) -> (
        [Option<CompletionLeaseToken>; MAX_USER_COMPLETION_ENTRIES],
        usize,
    ) {
        let mut out = [None; MAX_USER_COMPLETION_ENTRIES];
        let mut n = 0usize;
        for (idx, e) in self.entries.iter_mut().enumerate() {
            if e.state == CompletionEntryState::Retiring
                && e.consume_retry_pending
                && e.active_ops == 0
                && dom.is_none_or(|d| e.issuing_domain == d)
                && let Ok(lease_bit) = e.alloc_lease_bit()
            {
                out[n] = Some(CompletionLeaseToken {
                    slot_idx: idx,
                    token_lo: e.token_lo,
                    token_hi: e.token_hi,
                    lease_bit,
                    internal_token: e.internal_token,
                });
                n += 1;
            }
        }
        (out, n)
    }

    #[cfg(test)]
    pub fn entry_state_for_test(&self, idx: usize) -> CompletionEntryState {
        self.entries[idx].state
    }

    pub fn active_ops_for_test(&self, idx: usize) -> u16 {
        self.entries[idx].active_ops
    }

    pub fn consume_retry_pending_for_test(&self, idx: usize) -> bool {
        self.entries[idx].consume_retry_pending
    }

    #[cfg(test)]
    pub(crate) fn clear_internal_token_for_test(&mut self, idx: usize) {
        if idx < MAX_USER_COMPLETION_ENTRIES {
            self.entries[idx].internal_token = None;
        }
    }
}

impl Default for UserCompletionTableInner {
    fn default() -> Self {
        Self::new()
    }
}

const CONSUME_FIN_NONE: u8 = 0;
const CONSUME_FIN_DONE: u8 = 1;
const CONSUME_FIN_RETRY: u8 = 2;

/// Lock-free, identity-checked, exactly-once deferred operation-lease release and
/// consume-finalization cell. Keyed by `(token_lo, token_hi)` and per-lease bitmask
/// `mask`, so:
/// - Releasing/finalizing the same logical `CompletionLeaseToken` twice ORs the same
///   bit (idempotent / exactly-once).
/// - A deferred operation can never decrement an unrelated lease or affect a reused slot.
struct PendingOpReleaseCell {
    token_lo: AtomicU64,
    token_hi: AtomicU64,
    mask: AtomicU32,
    consume_fin: AtomicU8,
}

impl PendingOpReleaseCell {
    const fn empty() -> Self {
        Self {
            token_lo: AtomicU64::new(0),
            token_hi: AtomicU64::new(0),
            mask: AtomicU32::new(0),
            consume_fin: AtomicU8::new(CONSUME_FIN_NONE),
        }
    }
}

pub struct UserCompletionTable {
    inner: TaskLock<UserCompletionTableInner>,
    pending_op_releases: [PendingOpReleaseCell; MAX_USER_COMPLETION_ENTRIES],
    #[cfg(test)]
    force_lock_fail: AtomicUsize,
    #[cfg(test)]
    force_release_fail: AtomicBool,
    #[cfg(test)]
    force_finish_consume_fail: AtomicBool,
}

impl UserCompletionTable {
    pub const fn new() -> Self {
        Self {
            inner: TaskLock::new(LockRank::DOMAIN_MGR, UserCompletionTableInner::new()),
            pending_op_releases: [const { PendingOpReleaseCell::empty() };
                MAX_USER_COMPLETION_ENTRIES],
            #[cfg(test)]
            force_lock_fail: AtomicUsize::new(0),
            #[cfg(test)]
            force_release_fail: AtomicBool::new(false),
            #[cfg(test)]
            force_finish_consume_fail: AtomicBool::new(false),
        }
    }

    fn drain_pending_releases(&self, guard: &mut UserCompletionTableInner) {
        for idx in 0..MAX_USER_COMPLETION_ENTRIES {
            let cell = &self.pending_op_releases[idx];
            let mask = cell.mask.swap(0, Ordering::AcqRel);
            let fin = cell.consume_fin.swap(CONSUME_FIN_NONE, Ordering::AcqRel);
            if mask == 0 && fin == CONSUME_FIN_NONE {
                continue;
            }
            let p_lo = cell.token_lo.load(Ordering::Acquire);
            let p_hi = cell.token_hi.load(Ordering::Acquire);
            let e = &mut guard.entries[idx];
            if e.token_lo == p_lo && e.token_hi == p_hi {
                match fin {
                    CONSUME_FIN_DONE => {
                        e.consume_retry_pending = false;
                        e.internal_token = None;
                    }
                    CONSUME_FIN_RETRY => {
                        e.consume_retry_pending = true;
                    }
                    _ => {}
                }
                e.active_lease_mask &= !mask;
                e.active_ops = e.active_lease_mask.count_ones() as u16;
                if e.state == CompletionEntryState::Retiring
                    && e.active_ops == 0
                    && !e.consume_retry_pending
                {
                    *e = CompletionEntry::empty();
                }
            }
        }
    }

    fn try_lock_inner(
        &self,
    ) -> Result<crate::sync::TaskLockGuard<'_, UserCompletionTableInner>, u64> {
        #[cfg(test)]
        {
            let rem = self.force_lock_fail.load(Ordering::Acquire);
            if rem > 0
                && self
                    .force_lock_fail
                    .compare_exchange(rem, rem - 1, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
            {
                return Err(ERR_INTERNAL);
            }
        }
        let mut guard = self.inner.try_lock().map_err(|_| ERR_INTERNAL)?;
        self.drain_pending_releases(&mut guard);
        Ok(guard)
    }

    pub fn with_table<R>(
        &self,
        f: impl FnOnce(&mut UserCompletionTableInner) -> R,
    ) -> Result<R, u64> {
        let mut guard = self.try_lock_inner()?;
        Ok(f(&mut guard))
    }

    /// Releases an operation lease immediately under lock; if `try_lock()` fails,
    /// records the exact `(token_lo, token_hi, lease_bit)` in `pending_op_releases`
    /// (strictly idempotent / exactly-once, drained on the next lock acquisition)
    /// and returns `Err(ERR_INTERNAL)` so the failure is never hidden.
    pub fn release_op_lease_or_defer(&self, lease: CompletionLeaseToken) -> Result<(), u64> {
        if lease.slot_idx >= MAX_USER_COMPLETION_ENTRIES || lease.lease_bit >= 32 {
            return Err(ERR_INTERNAL);
        }
        #[cfg(test)]
        let lock_res = if self.force_release_fail.swap(false, Ordering::AcqRel) {
            Err(ERR_INTERNAL)
        } else {
            self.try_lock_inner()
        };
        #[cfg(not(test))]
        let lock_res = self.try_lock_inner();
        match lock_res {
            Ok(mut guard) => {
                guard.release_op_lease(lease);
                Ok(())
            }
            Err(e) => {
                let cell = &self.pending_op_releases[lease.slot_idx];
                cell.token_lo.store(lease.token_lo, Ordering::Release);
                cell.token_hi.store(lease.token_hi, Ordering::Release);
                cell.mask
                    .fetch_or(1u32 << lease.lease_bit, Ordering::AcqRel);
                Err(e)
            }
        }
    }

    /// Finalizes a consume operation immediately under lock; if `try_lock()` fails,
    /// durably records `(token_lo, token_hi, lease_bit, consume_fin)` in the slot's
    /// lock-free `PendingOpReleaseCell` (replayed before reuse/retirement) and returns
    /// `Err(ERR_INTERNAL)`.
    pub fn finish_consume_or_defer(
        &self,
        lease: CompletionLeaseToken,
        retryable_failure: bool,
    ) -> Result<(), u64> {
        if lease.slot_idx >= MAX_USER_COMPLETION_ENTRIES || lease.lease_bit >= 32 {
            return Err(ERR_INTERNAL);
        }
        #[cfg(test)]
        let lock_res = if self.force_finish_consume_fail.swap(false, Ordering::AcqRel) {
            Err(ERR_INTERNAL)
        } else {
            self.try_lock_inner()
        };
        #[cfg(not(test))]
        let lock_res = self.try_lock_inner();
        match lock_res {
            Ok(mut guard) => {
                guard.finish_consume(lease, retryable_failure);
                Ok(())
            }
            Err(e) => {
                let cell = &self.pending_op_releases[lease.slot_idx];
                cell.token_lo.store(lease.token_lo, Ordering::Release);
                cell.token_hi.store(lease.token_hi, Ordering::Release);
                cell.consume_fin.store(
                    if retryable_failure {
                        CONSUME_FIN_RETRY
                    } else {
                        CONSUME_FIN_DONE
                    },
                    Ordering::Release,
                );
                cell.mask
                    .fetch_or(1u32 << lease.lease_bit, Ordering::AcqRel);
                Err(e)
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn force_release_fail_once_for_test(&self) {
        self.force_release_fail.store(true, Ordering::Release);
    }

    #[cfg(test)]
    pub(crate) fn force_finish_consume_fail_once_for_test(&self) {
        self.force_finish_consume_fail
            .store(true, Ordering::Release);
    }

    #[cfg(test)]
    pub(crate) fn pending_release_mask_for_test(&self, idx: usize) -> u32 {
        self.pending_op_releases[idx].mask.load(Ordering::Acquire)
    }

    #[cfg(test)]
    pub(crate) fn pending_consume_fin_for_test(&self, idx: usize) -> u8 {
        self.pending_op_releases[idx]
            .consume_fin
            .load(Ordering::Acquire)
    }

    #[cfg(test)]
    pub(crate) fn inject_stale_pending_release_for_test(
        &self,
        idx: usize,
        token_lo: u64,
        token_hi: u64,
        mask: u32,
    ) {
        let cell = &self.pending_op_releases[idx];
        cell.token_lo.store(token_lo, Ordering::Release);
        cell.token_hi.store(token_hi, Ordering::Release);
        cell.mask.store(mask, Ordering::Release);
    }

    #[cfg(test)]
    pub(crate) fn force_lock_fail_for_test(&self, count: usize) {
        self.force_lock_fail.store(count, Ordering::Release);
    }

    /// Retries `consume_completion` on any `Retiring && consume_retry_pending` entries.
    pub fn retry_pending_consumes(
        &self,
        ipc: &IpcManager,
        dom: Option<ManagedDomainId>,
    ) -> Result<usize, u64> {
        let (list, n) = self.with_table(|t| t.collect_retryable_consumes(dom))?;
        let mut still_pending = 0usize;
        for entry in list.iter().take(n) {
            let Some(lease) = *entry else {
                continue;
            };
            let retryable = if let Some(internal) = lease.internal_token {
                match ipc.consume_completion(internal) {
                    Ok(_)
                    | Err(IpcError::AlreadyTerminal)
                    | Err(IpcError::StaleCompletion)
                    | Err(IpcError::NotFound) => false,
                    Err(IpcError::QuiescencePending) | Err(IpcError::Sync(_)) | Err(_) => {
                        still_pending += 1;
                        true
                    }
                }
            } else {
                false
            };
            self.finish_consume_or_defer(lease, retryable)?;
        }
        Ok(still_pending)
    }
}

impl Default for UserCompletionTable {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecvDeliveryState {
    Empty,
    Reserved,
    Ready,
    Delivering,
    Retired,
}

#[derive(Clone, Copy)]
struct PendingRecvSlot {
    state: RecvDeliveryState,
    ep_id: EndpointId,
    seq: u64,
    active_lease: bool,
    delivery: Option<DeliveredMessage>,
}

impl PendingRecvSlot {
    const fn empty() -> Self {
        Self {
            state: RecvDeliveryState::Empty,
            ep_id: EndpointId {
                channel_slot: 0,
                channel_gen: 0,
                side: crate::ipc::EndpointSide::A,
                endpoint_gen: 0,
                domain_id: crate::cap::DomainId(0),
            },
            seq: 0,
            active_lease: false,
            delivery: None,
        }
    }
}

struct DomainRecvQueue {
    closing: bool,
    next_seq: u64,
    slots: [PendingRecvSlot; MAX_PENDING_RECV_DELIVERIES],
}

impl DomainRecvQueue {
    const fn new() -> Self {
        Self {
            closing: false,
            next_seq: 1,
            slots: [PendingRecvSlot::empty(); MAX_PENDING_RECV_DELIVERIES],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecvLeaseToken {
    pub dom_idx: usize,
    pub slot_idx: usize,
    pub seq: u64,
}

const FINALIZE_NONE: u8 = 0;
const FINALIZE_CONSUME: u8 = 1;
const FINALIZE_REVERT: u8 = 2;

/// Lock-free per-slot pending finalization cell ensuring a `finish_delivery` call
/// that hits `TaskLock::try_lock()` failure never strands a slot in `Delivering`
/// or `active_lease == true`.
struct PendingFinalizeCell {
    seq: AtomicU64,
    op: AtomicU8,
}

impl PendingFinalizeCell {
    const fn empty() -> Self {
        Self {
            seq: AtomicU64::new(0),
            op: AtomicU8::new(FINALIZE_NONE),
        }
    }
}

pub struct DomainRecvRecoveryTable {
    queues: TaskLock<[DomainRecvQueue; MAX_DOMAINS]>,
    pending_fin: [[PendingFinalizeCell; MAX_PENDING_RECV_DELIVERIES]; MAX_DOMAINS],
    #[cfg(test)]
    force_lock_fail: AtomicUsize,
}

impl DomainRecvRecoveryTable {
    pub const fn new() -> Self {
        Self {
            queues: TaskLock::new(
                LockRank::DOMAIN_MGR,
                [const { DomainRecvQueue::new() }; MAX_DOMAINS],
            ),
            pending_fin: [const { [const { PendingFinalizeCell::empty() }; MAX_PENDING_RECV_DELIVERIES] };
                MAX_DOMAINS],
            #[cfg(test)]
            force_lock_fail: AtomicUsize::new(0),
        }
    }

    fn try_lock_queues(
        &self,
    ) -> Result<crate::sync::TaskLockGuard<'_, [DomainRecvQueue; MAX_DOMAINS]>, u64> {
        #[cfg(test)]
        {
            let rem = self.force_lock_fail.load(Ordering::Acquire);
            if rem > 0
                && self
                    .force_lock_fail
                    .compare_exchange(rem, rem - 1, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
            {
                return Err(ERR_INTERNAL);
            }
        }
        self.queues.try_lock().map_err(|_| ERR_INTERNAL)
    }

    /// Replays any lock-free deferred `finish_delivery` operations for `d_idx`.
    /// When `closing == true` and a deferred `FINALIZE_REVERT` retires a delivery
    /// carrying a transferred `HandleToken`, appends it to `out_handles` so it is
    /// closed **exactly once**.
    fn replay_pending_domain(
        &self,
        q: &mut [DomainRecvQueue; MAX_DOMAINS],
        d_idx: usize,
        out_handles: &mut Option<(
            &mut [Option<HandleToken>; MAX_PENDING_RECV_DELIVERIES],
            &mut usize,
        )>,
    ) {
        if d_idx >= MAX_DOMAINS {
            return;
        }
        let closing = q[d_idx].closing;
        for s_idx in 0..MAX_PENDING_RECV_DELIVERIES {
            let cell = &self.pending_fin[d_idx][s_idx];
            let p_op = cell.op.load(Ordering::Acquire);
            if p_op == FINALIZE_NONE {
                continue;
            }
            let p_seq = cell.seq.load(Ordering::Acquire);
            let s = &mut q[d_idx].slots[s_idx];
            if s.seq == p_seq && s.state == RecvDeliveryState::Delivering {
                match p_op {
                    FINALIZE_CONSUME => {
                        *s = PendingRecvSlot::empty();
                    }
                    FINALIZE_REVERT => {
                        if closing {
                            if let Some(h) = s
                                .delivery
                                .and_then(|d| d.transferred_cap.map(|tc| tc.handle))
                                && let Some((handles, n)) = out_handles.as_mut()
                                && **n < MAX_PENDING_RECV_DELIVERIES
                            {
                                handles[**n] = Some(h);
                                **n += 1;
                            }
                            s.delivery = None;
                            s.state = RecvDeliveryState::Retired;
                            s.active_lease = false;
                        } else {
                            s.state = RecvDeliveryState::Ready;
                            s.active_lease = false;
                        }
                    }
                    _ => {}
                }
            }
            // Clear the deferred cell only after applying it under the queue lock.
            cell.op.store(FINALIZE_NONE, Ordering::Release);
            cell.seq.store(0, Ordering::Release);
        }
    }

    pub fn reopen_domain_slot(&self, dom: ManagedDomainId) -> Result<(), u64> {
        let mut q = self.try_lock_queues()?;
        let d_idx = dom.slot_idx as usize;
        if d_idx < MAX_DOMAINS {
            for cell in &self.pending_fin[d_idx] {
                cell.op.store(FINALIZE_NONE, Ordering::Release);
                cell.seq.store(0, Ordering::Release);
            }
            q[d_idx] = DomainRecvQueue::new();
        }
        Ok(())
    }

    /// Deterministically claims the lowest-`seq` `Ready` delivery for `ep_id` (`Ready -> Delivering`).
    pub fn claim_next_ready(
        &self,
        dom: ManagedDomainId,
        ep_id: EndpointId,
    ) -> Result<Option<(RecvLeaseToken, DeliveredMessage)>, u64> {
        let mut q = self.try_lock_queues()?;
        let d_idx = dom.slot_idx as usize;
        if d_idx >= MAX_DOMAINS {
            return Err(ERR_INVALID_ARG);
        }
        self.replay_pending_domain(&mut q, d_idx, &mut None);
        if q[d_idx].closing {
            return Err(ERR_DOMAIN_CLOSING);
        }
        let mut best: Option<(usize, u64)> = None;
        for (idx, s) in q[d_idx].slots.iter().enumerate() {
            if s.state == RecvDeliveryState::Ready && s.ep_id == ep_id && !s.active_lease {
                match best {
                    None => best = Some((idx, s.seq)),
                    Some((_, bseq)) if s.seq < bseq => best = Some((idx, s.seq)),
                    _ => {}
                }
            }
        }
        let Some((s_idx, seq)) = best else {
            return Ok(None);
        };
        let slot = &mut q[d_idx].slots[s_idx];
        slot.state = RecvDeliveryState::Delivering;
        slot.active_lease = true;
        let msg = slot.delivery.ok_or(ERR_INTERNAL)?;
        Ok(Some((
            RecvLeaseToken {
                dom_idx: d_idx,
                slot_idx: s_idx,
                seq,
            },
            msg,
        )))
    }

    /// Pre-reserves a `Reserved` receive-delivery slot (`active_lease = true`) before `receive`.
    pub fn reserve_recv(
        &self,
        dom: ManagedDomainId,
        ep_id: EndpointId,
    ) -> Result<RecvLeaseToken, u64> {
        let mut q = self.try_lock_queues()?;
        let d_idx = dom.slot_idx as usize;
        if d_idx >= MAX_DOMAINS {
            return Err(ERR_DOMAIN_CLOSING);
        }
        self.replay_pending_domain(&mut q, d_idx, &mut None);
        if q[d_idx].closing {
            return Err(ERR_DOMAIN_CLOSING);
        }
        let Some(s_idx) = q[d_idx]
            .slots
            .iter()
            .position(|s| s.state == RecvDeliveryState::Empty && !s.active_lease)
        else {
            return Err(ERR_CAPACITY_EXCEEDED);
        };
        let next_seq = q[d_idx].next_seq.checked_add(1).ok_or(ERR_OVERFLOW)?;
        let seq = q[d_idx].next_seq;
        q[d_idx].next_seq = next_seq;
        q[d_idx].slots[s_idx] = PendingRecvSlot {
            state: RecvDeliveryState::Reserved,
            ep_id,
            seq,
            active_lease: true,
            delivery: None,
        };
        Ok(RecvLeaseToken {
            dom_idx: d_idx,
            slot_idx: s_idx,
            seq,
        })
    }

    pub fn abort_recv_reservation(&self, lease: RecvLeaseToken) {
        if let Ok(mut q) = self.queues.try_lock()
            && lease.dom_idx < MAX_DOMAINS
            && lease.slot_idx < MAX_PENDING_RECV_DELIVERIES
        {
            let s = &mut q[lease.dom_idx].slots[lease.slot_idx];
            if s.seq == lease.seq {
                *s = PendingRecvSlot::empty();
            }
        }
    }

    /// Publishes a committed `DeliveredMessage` into `Delivering` if Domain is still active.
    /// If Domain teardown began while `receive` was in flight, marks `Retired`, clears the
    /// lease, and returns `Err(msg.transferred_cap.map(|tc| tc.handle))` so the caller closes
    /// any installed `HandleToken` **exactly once**.
    pub fn publish_for_delivery(
        &self,
        lease: RecvLeaseToken,
        msg: DeliveredMessage,
    ) -> Result<(), Option<HandleToken>> {
        let Ok(mut q) = self.queues.try_lock() else {
            return Err(msg.transferred_cap.map(|tc| tc.handle));
        };
        if lease.dom_idx >= MAX_DOMAINS || lease.slot_idx >= MAX_PENDING_RECV_DELIVERIES {
            return Err(msg.transferred_cap.map(|tc| tc.handle));
        }
        let closing = q[lease.dom_idx].closing;
        let s = &mut q[lease.dom_idx].slots[lease.slot_idx];
        if s.seq != lease.seq {
            return Err(msg.transferred_cap.map(|tc| tc.handle));
        }
        if closing || s.state != RecvDeliveryState::Reserved {
            s.state = RecvDeliveryState::Retired;
            s.delivery = None;
            s.active_lease = false;
            return Err(msg.transferred_cap.map(|tc| tc.handle));
        }
        s.delivery = Some(msg);
        s.state = RecvDeliveryState::Delivering;
        Ok(())
    }

    /// Finishes an in-flight `Delivering` copy-out under `RecvDeliveryLease`:
    /// - `copy_ok == true`: consumes delivery (`Empty, active_lease = false`), returns `Ok(None)`.
    /// - `copy_ok == false` and Domain active: reverts `Delivering -> Ready, active_lease = false`
    ///   (same `seq` for retry), returns `Ok(None)`.
    /// - `copy_ok == false` and Domain closing: marks `Retired, active_lease = false` and returns
    ///   `Ok(Some(handle))` for **exactly-once** handle closure by the caller.
    /// - If `TaskLock::try_lock()` fails: durably records `(lease.seq, op)` in the slot's
    ///   lock-free `PendingFinalizeCell` and returns `Err(ERR_INTERNAL)` so the delivery is
    ///   never stranded and will be replayed on the next queue lock acquisition.
    pub fn finish_delivery(
        &self,
        lease: RecvLeaseToken,
        copy_ok: bool,
    ) -> Result<Option<HandleToken>, u64> {
        if lease.dom_idx >= MAX_DOMAINS || lease.slot_idx >= MAX_PENDING_RECV_DELIVERIES {
            return Err(ERR_INTERNAL);
        }
        let mut q = match self.try_lock_queues() {
            Ok(g) => g,
            Err(e) => {
                let cell = &self.pending_fin[lease.dom_idx][lease.slot_idx];
                cell.seq.store(lease.seq, Ordering::Release);
                cell.op.store(
                    if copy_ok {
                        FINALIZE_CONSUME
                    } else {
                        FINALIZE_REVERT
                    },
                    Ordering::Release,
                );
                return Err(e);
            }
        };
        self.replay_pending_domain(&mut q, lease.dom_idx, &mut None);
        let closing = q[lease.dom_idx].closing;
        let s = &mut q[lease.dom_idx].slots[lease.slot_idx];
        if s.seq != lease.seq {
            return Err(ERR_INTERNAL);
        }
        if copy_ok {
            *s = PendingRecvSlot::empty();
            return Ok(None);
        }
        if closing {
            let handle = s
                .delivery
                .and_then(|d| d.transferred_cap.map(|tc| tc.handle));
            s.delivery = None;
            s.state = RecvDeliveryState::Retired;
            s.active_lease = false;
            Ok(handle)
        } else {
            s.state = RecvDeliveryState::Ready;
            s.active_lease = false;
            Ok(None)
        }
    }

    /// Closes admission for `dom`, replays any lock-free deferred finalizations first,
    /// returns `Err(ERR_QUIESCENCE_PENDING)` while any genuine `RecvDeliveryLease`
    /// (`active_lease == true`) is still active, and otherwise drains all unclaimed
    /// `Ready` deliveries returning their `HandleToken`s for **exactly-once** closure.
    pub fn begin_drain_and_take_handles(
        &self,
        dom: ManagedDomainId,
    ) -> Result<([Option<HandleToken>; MAX_PENDING_RECV_DELIVERIES], usize), u64> {
        let mut q = self.try_lock_queues()?;
        let d_idx = dom.slot_idx as usize;
        if d_idx >= MAX_DOMAINS {
            return Err(ERR_INVALID_ARG);
        }
        q[d_idx].closing = true;
        let mut handles = [None; MAX_PENDING_RECV_DELIVERIES];
        let mut n = 0usize;
        self.replay_pending_domain(&mut q, d_idx, &mut Some((&mut handles, &mut n)));
        for s in &q[d_idx].slots {
            if s.active_lease {
                return Err(ERR_QUIESCENCE_PENDING);
            }
        }
        for s in &mut q[d_idx].slots {
            if s.state == RecvDeliveryState::Ready
                && let Some(d) = s.delivery
                && let Some(tc) = d.transferred_cap
            {
                handles[n] = Some(tc.handle);
                n += 1;
            }
            *s = PendingRecvSlot::empty();
        }
        Ok((handles, n))
    }

    #[cfg(test)]
    pub(crate) fn force_lock_fail_for_test(&self, count: usize) {
        self.force_lock_fail.store(count, Ordering::Release);
    }

    #[cfg(test)]
    pub(crate) fn has_pending_finalize_for_test(&self, dom: ManagedDomainId, idx: usize) -> bool {
        self.pending_fin[dom.slot_idx as usize][idx]
            .op
            .load(Ordering::Acquire)
            != FINALIZE_NONE
    }

    #[cfg(test)]
    pub fn slot_state_for_test(
        &self,
        dom: ManagedDomainId,
        idx: usize,
    ) -> Option<RecvDeliveryState> {
        let q = self.queues.try_lock().ok()?;
        Some(q[dom.slot_idx as usize].slots[idx].state)
    }

    #[cfg(test)]
    pub fn slot_active_lease_for_test(&self, dom: ManagedDomainId, idx: usize) -> Option<bool> {
        let q = self.queues.try_lock().ok()?;
        Some(q[dom.slot_idx as usize].slots[idx].active_lease)
    }
}

impl Default for DomainRecvRecoveryTable {
    fn default() -> Self {
        Self::new()
    }
}

pub fn map_ipc_err(e: IpcError) -> u64 {
    match e {
        IpcError::WouldBlock => super::abi::ERR_WOULD_BLOCK,
        IpcError::StaleCompletion => ERR_STALE_COMPLETION,
        IpcError::AlreadyTerminal => ERR_ALREADY_TERMINAL,
        IpcError::DomainMismatch => ERR_DOMAIN_MISMATCH,
        IpcError::CapacityExceeded | IpcError::QueueFull | IpcError::SenderQuotaExceeded => {
            ERR_CAPACITY_EXCEEDED
        }
        IpcError::QuiescencePending => ERR_QUIESCENCE_PENDING,
        IpcError::InvalidMessage | IpcError::InvalidRights => ERR_INVALID_ARG,
        IpcError::ArithmeticOverflow => ERR_OVERFLOW,
        _ => ERR_INTERNAL,
    }
}

/// Closes any unclaimed `HandleToken`s returned by `DomainRecvRecoveryTable` during teardown.
pub fn close_reclaimed_handles(
    domains: &DomainManager,
    revocation: &crate::cap::RevocationAuthority,
    dom: ManagedDomainId,
    handles: &[Option<HandleToken>],
) {
    if let Ok(auth) = domains.authority(dom) {
        for h in handles.iter().flatten() {
            let _ = auth.close_handle(revocation, *h, None);
        }
    }
}
