// SPDX-License-Identifier: GPL-2.0-or-later

//! Domain-scoped `UserCompletionTable` and FIFO `DomainRecvRecoveryTable`
//! (`WP-10-DESIGN.md` §7.2, §11).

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
const MAX_ACTIVE_OPS_PER_ENTRY: u16 = 32;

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
}

/// Logical operation/reservation lease handle referencing one `UserCompletionTable` slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompletionLeaseToken {
    pub slot_idx: usize,
    pub token_lo: u64,
    pub token_hi: u64,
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
        e.active_ops = e.active_ops.saturating_sub(1);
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
        e.active_ops = e.active_ops.saturating_sub(1);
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
        let next_ops = e.active_ops.checked_add(1).ok_or(ERR_CAPACITY_EXCEEDED)?;
        if next_ops > MAX_ACTIVE_OPS_PER_ENTRY {
            return Err(ERR_CAPACITY_EXCEEDED);
        }
        e.active_ops = next_ops;
        let lease = CompletionLeaseToken {
            slot_idx: idx,
            token_lo: e.token_lo,
            token_hi: e.token_hi,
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
        let next_ops = e.active_ops.checked_add(1).ok_or(ERR_CAPACITY_EXCEEDED)?;
        if next_ops > MAX_ACTIVE_OPS_PER_ENTRY {
            return Err(ERR_CAPACITY_EXCEEDED);
        }
        e.active_ops = next_ops;
        Ok(CompletionLeaseToken {
            slot_idx: idx,
            token_lo: e.token_lo,
            token_hi: e.token_hi,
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
        e.active_ops = e.active_ops.saturating_sub(1);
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
        e.active_ops = e.active_ops.saturating_sub(1);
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
            {
                e.active_ops = 1;
                out[n] = Some(CompletionLeaseToken {
                    slot_idx: idx,
                    token_lo: e.token_lo,
                    token_hi: e.token_hi,
                    internal_token: e.internal_token,
                });
                n += 1;
            }
        }
        (out, n)
    }

    pub fn entry_state_for_test(&self, idx: usize) -> CompletionEntryState {
        self.entries[idx].state
    }

    pub fn active_ops_for_test(&self, idx: usize) -> u16 {
        self.entries[idx].active_ops
    }

    pub fn consume_retry_pending_for_test(&self, idx: usize) -> bool {
        self.entries[idx].consume_retry_pending
    }
}

impl Default for UserCompletionTableInner {
    fn default() -> Self {
        Self::new()
    }
}

pub struct UserCompletionTable {
    inner: TaskLock<UserCompletionTableInner>,
}

impl UserCompletionTable {
    pub const fn new() -> Self {
        Self {
            inner: TaskLock::new(LockRank::DOMAIN_MGR, UserCompletionTableInner::new()),
        }
    }

    pub fn with_table<R>(
        &self,
        f: impl FnOnce(&mut UserCompletionTableInner) -> R,
    ) -> Result<R, u64> {
        let mut guard = self.inner.try_lock().map_err(|_| ERR_INTERNAL)?;
        Ok(f(&mut guard))
    }

    /// Retries `consume_completion` on any `Retiring && consume_retry_pending` entries.
    pub fn retry_pending_consumes(
        &self,
        ipc: &IpcManager,
        dom: Option<ManagedDomainId>,
    ) -> Result<usize, u64> {
        let (list, n) = self.with_table(|t| t.collect_retryable_consumes(dom))?;
        let mut still_pending = 0usize;
        for lease in list.into_iter().take(n).flatten() {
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
            self.with_table(|t| t.finish_consume(lease, retryable))?;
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

pub struct DomainRecvRecoveryTable {
    queues: TaskLock<[DomainRecvQueue; MAX_DOMAINS]>,
}

impl DomainRecvRecoveryTable {
    pub const fn new() -> Self {
        Self {
            queues: TaskLock::new(
                LockRank::DOMAIN_MGR,
                [const { DomainRecvQueue::new() }; MAX_DOMAINS],
            ),
        }
    }

    pub fn reopen_domain_slot(&self, dom: ManagedDomainId) -> Result<(), u64> {
        let mut q = self.queues.try_lock().map_err(|_| ERR_INTERNAL)?;
        let d_idx = dom.slot_idx as usize;
        if d_idx < MAX_DOMAINS {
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
        let mut q = self.queues.try_lock().map_err(|_| ERR_INTERNAL)?;
        let d_idx = dom.slot_idx as usize;
        if d_idx >= MAX_DOMAINS {
            return Err(ERR_INVALID_ARG);
        }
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
        let mut q = self.queues.try_lock().map_err(|_| ERR_INTERNAL)?;
        let d_idx = dom.slot_idx as usize;
        if d_idx >= MAX_DOMAINS || q[d_idx].closing {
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
    pub fn finish_delivery(
        &self,
        lease: RecvLeaseToken,
        copy_ok: bool,
    ) -> Result<Option<HandleToken>, u64> {
        let mut q = self.queues.try_lock().map_err(|_| ERR_INTERNAL)?;
        if lease.dom_idx >= MAX_DOMAINS || lease.slot_idx >= MAX_PENDING_RECV_DELIVERIES {
            return Err(ERR_INTERNAL);
        }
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

    /// Closes admission for `dom`. Returns `Err(ERR_QUIESCENCE_PENDING)` while any
    /// `RecvDeliveryLease` (`active_lease == true`) is still active; otherwise drains
    /// all unclaimed `Ready` deliveries and returns their `HandleToken`s for exactly-once close.
    pub fn begin_drain_and_take_handles(
        &self,
        dom: ManagedDomainId,
    ) -> Result<([Option<HandleToken>; MAX_PENDING_RECV_DELIVERIES], usize), u64> {
        let mut q = self.queues.try_lock().map_err(|_| ERR_INTERNAL)?;
        let d_idx = dom.slot_idx as usize;
        if d_idx >= MAX_DOMAINS {
            return Err(ERR_INVALID_ARG);
        }
        q[d_idx].closing = true;
        for s in &q[d_idx].slots {
            if s.active_lease {
                return Err(ERR_QUIESCENCE_PENDING);
            }
        }
        let mut handles = [None; MAX_PENDING_RECV_DELIVERIES];
        let mut n = 0usize;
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

    pub fn slot_state_for_test(
        &self,
        dom: ManagedDomainId,
        idx: usize,
    ) -> Option<RecvDeliveryState> {
        let q = self.queues.try_lock().ok()?;
        Some(q[dom.slot_idx as usize].slots[idx].state)
    }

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
