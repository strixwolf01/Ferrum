// SPDX-License-Identifier: GPL-2.0-or-later

//! Bounded point-to-point IPC Channel, Endpoint, DirectionQueue, Completion,
//! and WaitQueue storage (`WP-09`, `AC-04`).

use crate::cap::{DomainId, ResourceIdentity, ResourceKind, TransferTxId};
use crate::sched::Scheduler;
use crate::sync::{LockRank, TaskLock, WaitQueue};
use crate::thread::{MAX_THREADS, ThreadId, ThreadManager};

use super::IpcError;
use super::frame::{IpcMessage, TransferredCapability};

/// Maximum concurrent IPC Channels (`WP-09` first-slice limit).
pub const MAX_CHANNELS: usize = 16;

/// Maximum queued messages per Channel direction (`WP-09` first-slice limit).
pub const MAX_MESSAGES_PER_DIRECTION: usize = 16;

/// Maximum completion records per Channel direction (`WP-09` first-slice limit).
pub const MAX_COMPLETIONS_PER_DIRECTION: usize = 32;

/// Maximum sender accounting entries per direction (`MAX_THREADS`).
pub const MAX_SENDERS_PER_DIRECTION: usize = MAX_THREADS;

/// Maximum outstanding accepted/reserved messages per sender `ThreadId` per direction.
/// Ensures no single Thread can monopolize a 16-entry queue (`AC-04 §4`).
pub const MAX_OUTSTANDING_PER_SENDER: u8 = 4;

/// Which side of a point-to-point Channel an Endpoint occupies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum EndpointSide {
    A = 0,
    B = 1,
}

impl EndpointSide {
    pub const fn peer(self) -> Self {
        match self {
            Self::A => Self::B,
            Self::B => Self::A,
        }
    }

    pub const fn send_dir(self) -> usize {
        self as usize
    }

    pub const fn recv_dir(self) -> usize {
        self.peer() as usize
    }
}

/// Opaque, generational Channel identity (distinct from [`EndpointId`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChannelId {
    pub(crate) slot_idx: u16,
    pub(crate) generation: u32,
}

impl ChannelId {
    pub const fn slot_idx(self) -> u16 {
        self.slot_idx
    }

    pub const fn generation(self) -> u32 {
        self.generation
    }
}

/// Opaque, generational Endpoint instance identity bound to one Execution Domain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EndpointId {
    pub(crate) channel_slot: u16,
    pub(crate) channel_gen: u32,
    pub(crate) side: EndpointSide,
    pub(crate) endpoint_gen: u32,
    pub(crate) domain_id: DomainId,
}

impl EndpointId {
    /// Converts this Endpoint identity into a `ResourceIdentity` (`ResourceKind::Endpoint`).
    /// Encodes `channel_slot`, `channel_gen`, and `side` in `id`, and `endpoint_gen` in `generation`
    /// so Endpoint identity is distinct from `ChannelId` and rejects stale generations.
    pub const fn to_resource_identity(self) -> ResourceIdentity {
        let encoded_id = ((self.channel_gen as u64) << 17)
            | ((self.channel_slot as u64) << 1)
            | (self.side as u64);
        ResourceIdentity::new(ResourceKind::Endpoint, encoded_id, self.endpoint_gen)
    }

    pub const fn from_resource_identity(
        res: ResourceIdentity,
        domain_id: DomainId,
    ) -> Option<Self> {
        if !matches!(res.kind, ResourceKind::Endpoint) {
            return None;
        }
        let side = match res.id & 1 {
            0 => EndpointSide::A,
            _ => EndpointSide::B,
        };
        let channel_slot = ((res.id >> 1) & 0xFFFF) as u16;
        let channel_gen = (res.id >> 17) as u32;
        Some(Self {
            channel_slot,
            channel_gen,
            side,
            endpoint_gen: res.generation,
            domain_id,
        })
    }

    pub const fn channel_id(self) -> ChannelId {
        ChannelId {
            slot_idx: self.channel_slot,
            generation: self.channel_gen,
        }
    }

    pub const fn side(self) -> EndpointSide {
        self.side
    }

    pub const fn domain_id(self) -> DomainId {
        self.domain_id
    }

    pub const fn endpoint_generation(self) -> u32 {
        self.endpoint_gen
    }
}

/// Opaque, generational, sender-bound Completion token (`AC-04 §5`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompletionToken {
    pub(crate) channel_slot: u16,
    pub(crate) channel_gen: u32,
    pub(crate) dir: u8,
    pub(crate) comp_slot: u16,
    pub(crate) comp_gen: u32,
    pub(crate) sender_domain: DomainId,
    pub(crate) sender_thread: ThreadId,
}

/// Generational pre-commit Channel queue/completion reservation token for Capability transfer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QueueReservationToken {
    pub(crate) channel_slot: u16,
    pub(crate) channel_gen: u32,
    pub(crate) dir: u8,
    pub(crate) msg_slot: u16,
    pub(crate) msg_gen: u32,
    pub(crate) comp_slot: u16,
    pub(crate) comp_gen: u32,
    pub(crate) sender_thread: ThreadId,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelLifecycleState {
    Empty,
    Constructing,
    Active,
    Closing,
    Closed,
    Quarantined,
    Retired,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndpointLifecycleState {
    Empty,
    Active,
    Closed,
    Retired,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompletionOutcome {
    Completed,
    Cancelled,
    TimedOut,
    PeerLost,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompletionSlotState {
    Empty,
    InFlight,
    Terminal(CompletionOutcome),
    Retired,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompletionSlot {
    pub state: CompletionSlotState,
    pub generation: u32,
    pub sender_domain: DomainId,
    pub sender_thread: ThreadId,
    pub msg_slot: Option<u16>,
    pub msg_gen: u32,
}

impl CompletionSlot {
    pub const fn empty() -> Self {
        Self {
            state: CompletionSlotState::Empty,
            generation: 1,
            sender_domain: DomainId(0),
            sender_thread: ThreadId {
                slot_idx: 0,
                generation: 0,
            },
            msg_slot: None,
            msg_gen: 0,
        }
    }

    pub fn retire_or_advance(&mut self) {
        self.state = match self.generation.checked_add(1) {
            Some(next) => {
                self.generation = next;
                CompletionSlotState::Empty
            }
            None => CompletionSlotState::Retired,
        };
        self.msg_slot = None;
        self.msg_gen = 0;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageSlotState {
    Empty,
    ReservedPreCommit,
    CommittedInstalling,
    Visible,
    Quarantined,
}

#[derive(Debug, Clone, Copy)]
pub struct MessageSlot {
    pub state: MessageSlotState,
    pub generation: u32,
    pub accepted_seq: u64,
    pub sender_thread: ThreadId,
    pub deadline_ns: Option<u64>,
    pub comp_slot: u16,
    pub comp_gen: u32,
    pub msg: IpcMessage,
    pub tx_id: Option<TransferTxId>,
    pub installed_cap: Option<TransferredCapability>,
}

impl MessageSlot {
    pub const fn empty() -> Self {
        Self {
            state: MessageSlotState::Empty,
            generation: 1,
            accepted_seq: 0,
            sender_thread: ThreadId {
                slot_idx: 0,
                generation: 0,
            },
            deadline_ns: None,
            comp_slot: 0,
            comp_gen: 0,
            msg: IpcMessage::empty(),
            tx_id: None,
            installed_cap: None,
        }
    }

    pub fn clear_and_advance(&mut self) {
        self.generation = self.generation.saturating_add(1);
        self.state = MessageSlotState::Empty;
        self.accepted_seq = 0;
        self.deadline_ns = None;
        self.comp_slot = 0;
        self.comp_gen = 0;
        self.msg = IpcMessage::empty();
        self.tx_id = None;
        self.installed_cap = None;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SenderQuotaEntry {
    pub thread_id: Option<ThreadId>,
    pub outstanding: u8,
}

impl SenderQuotaEntry {
    pub const fn empty() -> Self {
        Self {
            thread_id: None,
            outstanding: 0,
        }
    }
}

/// Bounded directional queue (`MAX_MESSAGES_PER_DIRECTION = 16`,
/// `MAX_COMPLETIONS_PER_DIRECTION = 32`, `MAX_OUTSTANDING_PER_SENDER = 4`).
pub struct DirectionQueue {
    pub messages: [MessageSlot; MAX_MESSAGES_PER_DIRECTION],
    pub fifo_order: [u16; MAX_MESSAGES_PER_DIRECTION],
    pub fifo_len: usize,
    pub active_count: usize,
    pub next_seq: u64,
    pub completions: [CompletionSlot; MAX_COMPLETIONS_PER_DIRECTION],
    pub senders: [SenderQuotaEntry; MAX_SENDERS_PER_DIRECTION],
}

impl Default for DirectionQueue {
    fn default() -> Self {
        Self::new()
    }
}

impl DirectionQueue {
    pub const fn new() -> Self {
        Self {
            messages: [MessageSlot::empty(); MAX_MESSAGES_PER_DIRECTION],
            fifo_order: [0; MAX_MESSAGES_PER_DIRECTION],
            fifo_len: 0,
            active_count: 0,
            next_seq: 1,
            completions: [CompletionSlot::empty(); MAX_COMPLETIONS_PER_DIRECTION],
            senders: [SenderQuotaEntry::empty(); MAX_SENDERS_PER_DIRECTION],
        }
    }

    pub fn reset_for_new_channel(&mut self) {
        self.fifo_len = 0;
        self.active_count = 0;
        self.next_seq = 1;
        for m in &mut self.messages {
            if m.state != MessageSlotState::Empty {
                m.clear_and_advance();
            }
        }
        for s in &mut self.senders {
            *s = SenderQuotaEntry::empty();
        }
    }

    pub fn has_visible_message(&self) -> bool {
        self.fifo_len > 0
            && self.messages[self.fifo_order[0] as usize].state == MessageSlotState::Visible
    }

    pub fn has_writable_capacity(&self) -> bool {
        self.active_count < MAX_MESSAGES_PER_DIRECTION
            && self
                .completions
                .iter()
                .any(|c| c.state == CompletionSlotState::Empty)
    }

    pub fn has_terminal_completion(&self) -> bool {
        self.completions
            .iter()
            .any(|c| matches!(c.state, CompletionSlotState::Terminal(_)))
    }

    pub fn has_quarantined_or_active_messages(&self) -> bool {
        self.active_count > 0
            || self
                .messages
                .iter()
                .any(|m| m.state != MessageSlotState::Empty)
    }

    pub fn check_and_reserve_sender_quota(&mut self, sender: ThreadId) -> Result<usize, IpcError> {
        if let Some(pos) = self
            .senders
            .iter()
            .position(|e| e.thread_id == Some(sender))
        {
            if self.senders[pos].outstanding >= MAX_OUTSTANDING_PER_SENDER {
                return Err(IpcError::SenderQuotaExceeded);
            }
            self.senders[pos].outstanding += 1;
            return Ok(pos);
        }
        let Some(empty_pos) = self.senders.iter().position(|e| e.thread_id.is_none()) else {
            return Err(IpcError::CapacityExceeded);
        };
        self.senders[empty_pos] = SenderQuotaEntry {
            thread_id: Some(sender),
            outstanding: 1,
        };
        Ok(empty_pos)
    }

    pub fn release_sender_quota(&mut self, sender: ThreadId) {
        if let Some(pos) = self
            .senders
            .iter()
            .position(|e| e.thread_id == Some(sender))
        {
            if self.senders[pos].outstanding > 1 {
                self.senders[pos].outstanding -= 1;
            } else {
                self.senders[pos] = SenderQuotaEntry::empty();
            }
        }
    }

    pub fn alloc_completion_slot(
        &mut self,
        sender_domain: DomainId,
        sender_thread: ThreadId,
        msg_slot: u16,
        msg_gen: u32,
    ) -> Result<(u16, u32), IpcError> {
        let Some(idx) = self
            .completions
            .iter()
            .position(|c| c.state == CompletionSlotState::Empty)
        else {
            return Err(IpcError::CapacityExceeded);
        };
        let slot_gen = self.completions[idx].generation;
        self.completions[idx] = CompletionSlot {
            state: CompletionSlotState::InFlight,
            generation: slot_gen,
            sender_domain,
            sender_thread,
            msg_slot: Some(msg_slot),
            msg_gen,
        };
        Ok((idx as u16, slot_gen))
    }

    pub fn enqueue_slot(
        &mut self,
        sender_domain: DomainId,
        sender_thread: ThreadId,
        msg: IpcMessage,
        deadline_ns: Option<u64>,
        initial_state: MessageSlotState,
    ) -> Result<(u16, u32, u16, u32), IpcError> {
        if self.active_count >= MAX_MESSAGES_PER_DIRECTION
            || self.fifo_len >= MAX_MESSAGES_PER_DIRECTION
        {
            return Err(IpcError::QueueFull);
        }
        let seq = self.next_seq;
        let Some(next_seq) = seq.checked_add(1) else {
            return Err(IpcError::ArithmeticOverflow);
        };
        let Some(m_idx) = self
            .messages
            .iter()
            .position(|m| m.state == MessageSlotState::Empty)
        else {
            return Err(IpcError::QueueFull);
        };
        if !self
            .completions
            .iter()
            .any(|c| c.state == CompletionSlotState::Empty)
        {
            return Err(IpcError::CapacityExceeded);
        }

        self.check_and_reserve_sender_quota(sender_thread)?;
        let m_gen = self.messages[m_idx].generation;
        let Ok((c_idx, c_gen)) =
            self.alloc_completion_slot(sender_domain, sender_thread, m_idx as u16, m_gen)
        else {
            self.release_sender_quota(sender_thread);
            return Err(IpcError::CapacityExceeded);
        };

        self.next_seq = next_seq;
        self.messages[m_idx] = MessageSlot {
            state: initial_state,
            generation: m_gen,
            accepted_seq: seq,
            sender_thread,
            deadline_ns,
            comp_slot: c_idx,
            comp_gen: c_gen,
            msg,
            tx_id: None,
            installed_cap: None,
        };
        self.fifo_order[self.fifo_len] = m_idx as u16;
        self.fifo_len += 1;
        self.active_count += 1;
        Ok((m_idx as u16, m_gen, c_idx, c_gen))
    }

    pub fn remove_from_fifo(&mut self, msg_slot: u16) {
        if let Some(pos) = self.fifo_order[..self.fifo_len]
            .iter()
            .position(|&s| s == msg_slot)
        {
            for i in pos..(self.fifo_len - 1) {
                self.fifo_order[i] = self.fifo_order[i + 1];
            }
            self.fifo_len -= 1;
            self.fifo_order[self.fifo_len] = 0;
        }
    }

    /// Pops the oldest message iff the FIFO head (`fifo_order[0]`) is `Visible`.
    /// Never skips a `CommittedInstalling`, `ReservedPreCommit`, or `Quarantined` head.
    pub fn pop_oldest_visible(&mut self) -> Option<(u16, MessageSlot)> {
        if self.fifo_len == 0 {
            return None;
        }
        let slot_idx = self.fifo_order[0] as usize;
        if self.messages[slot_idx].state != MessageSlotState::Visible {
            return None;
        }
        for i in 0..(self.fifo_len - 1) {
            self.fifo_order[i] = self.fifo_order[i + 1];
        }
        self.fifo_len -= 1;
        self.fifo_order[self.fifo_len] = 0;
        self.active_count -= 1;

        let popped = self.messages[slot_idx];
        self.release_sender_quota(popped.sender_thread);
        self.messages[slot_idx].clear_and_advance();

        let c_idx = popped.comp_slot as usize;
        if c_idx < MAX_COMPLETIONS_PER_DIRECTION
            && self.completions[c_idx].generation == popped.comp_gen
            && self.completions[c_idx].state == CompletionSlotState::InFlight
        {
            self.completions[c_idx].state =
                CompletionSlotState::Terminal(CompletionOutcome::Completed);
            self.completions[c_idx].msg_slot = None;
        }
        Some((slot_idx as u16, popped))
    }

    pub fn set_completion_terminal(
        &mut self,
        comp_slot: usize,
        comp_gen: u32,
        outcome: CompletionOutcome,
    ) {
        if comp_slot < MAX_COMPLETIONS_PER_DIRECTION
            && self.completions[comp_slot].generation == comp_gen
            && self.completions[comp_slot].state == CompletionSlotState::InFlight
        {
            self.completions[comp_slot].state = CompletionSlotState::Terminal(outcome);
            self.completions[comp_slot].msg_slot = None;
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct EndpointMeta {
    pub state: EndpointLifecycleState,
    pub generation: u32,
    pub domain_id: DomainId,
}

impl EndpointMeta {
    pub const fn empty() -> Self {
        Self {
            state: EndpointLifecycleState::Empty,
            generation: 1,
            domain_id: DomainId(0),
        }
    }
}

/// Durable record of a delivered transfer awaiting WP-07 `acknowledge_transfer`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PendingAckRecord {
    pub tx_id: TransferTxId,
    pub dir: u8,
    pub comp_slot: u16,
    pub comp_gen: u32,
}

/// Durable record of an unresolved transfer awaiting WP-07 reclamation/recovery.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PendingReclaimRecord {
    pub tx_id: TransferTxId,
    pub receiver_domain: DomainId,
    pub dir: u8,
    pub comp_slot: u16,
    pub comp_gen: u32,
}

pub const MAX_PENDING_TRANSFER_RECORDS: usize = MAX_MESSAGES_PER_DIRECTION * 2;

pub struct ChannelInner {
    pub state: ChannelLifecycleState,
    pub generation: u32,
    pub endpoints: [EndpointMeta; 2],
    pub dirs: [DirectionQueue; 2],
    pub pending_acks: [Option<PendingAckRecord>; MAX_PENDING_TRANSFER_RECORDS],
    pub pending_reclaims: [Option<PendingReclaimRecord>; MAX_PENDING_TRANSFER_RECORDS],
    pub active_recovery_count: u16,
}

impl ChannelInner {
    pub const fn empty() -> Self {
        Self {
            state: ChannelLifecycleState::Empty,
            generation: 1,
            endpoints: [EndpointMeta::empty(), EndpointMeta::empty()],
            dirs: [DirectionQueue::new(), DirectionQueue::new()],
            pending_acks: [None; MAX_PENDING_TRANSFER_RECORDS],
            pending_reclaims: [None; MAX_PENDING_TRANSFER_RECORDS],
            active_recovery_count: 0,
        }
    }

    pub fn push_pending_ack(&mut self, rec: PendingAckRecord) -> Result<(), IpcError> {
        if let Some(slot) = self.pending_acks.iter_mut().find(|s| s.is_none()) {
            *slot = Some(rec);
            Ok(())
        } else {
            Err(IpcError::CapacityExceeded)
        }
    }

    pub fn remove_pending_ack(&mut self, tx_id: TransferTxId) {
        for slot in &mut self.pending_acks {
            if let Some(r) = slot
                && r.tx_id == tx_id
            {
                *slot = None;
            }
        }
    }

    pub fn has_pending_acks(&self) -> bool {
        self.pending_acks.iter().any(|s| s.is_some())
    }

    pub fn push_pending_reclaim(&mut self, rec: PendingReclaimRecord) -> Result<(), IpcError> {
        self.register_pending_reclaim_idempotent(rec).map(|_| ())
    }

    /// Idempotently registers `rec` in `pending_reclaims`. Returns `Ok(true)` if newly
    /// inserted, `Ok(false)` if an identical record already exists, or `Err` on
    /// identity mismatch (`PinAccountingViolation`) or capacity exhaustion.
    pub fn register_pending_reclaim_idempotent(
        &mut self,
        rec: PendingReclaimRecord,
    ) -> Result<bool, IpcError> {
        for r in self.pending_reclaims.iter().flatten() {
            if r.tx_id == rec.tx_id {
                if *r == rec {
                    return Ok(false);
                }
                return Err(IpcError::PinAccountingViolation);
            }
        }
        if let Some(slot) = self.pending_reclaims.iter_mut().find(|s| s.is_none()) {
            *slot = Some(rec);
            Ok(true)
        } else {
            Err(IpcError::CapacityExceeded)
        }
    }

    pub fn remove_pending_reclaim(&mut self, tx_id: TransferTxId) {
        for slot in &mut self.pending_reclaims {
            if let Some(r) = slot
                && r.tx_id == tx_id
            {
                *slot = None;
            }
        }
    }

    /// Validates that any `PendingReclaimRecord` matching `expected.tx_id` has identical
    /// identity and no duplicates; when `require_present` is true, an exact record must exist.
    pub fn validate_and_remove_pending_reclaim(
        &mut self,
        expected: PendingReclaimRecord,
        require_present: bool,
    ) -> bool {
        let mut match_count = 0usize;
        for slot in &self.pending_reclaims {
            if let Some(r) = slot
                && r.tx_id == expected.tx_id
            {
                if *r != expected {
                    return false;
                }
                match_count += 1;
            }
        }
        if match_count > 1 || (require_present && match_count == 0) {
            return false;
        }
        if match_count == 1 {
            self.remove_pending_reclaim(expected.tx_id);
        }
        true
    }

    pub fn has_pending_reclaims(&self) -> bool {
        self.pending_reclaims.iter().any(|s| s.is_some())
    }

    pub fn has_unresolved_completion_transfer(
        &self,
        dir: u8,
        comp_slot: u16,
        comp_gen: u32,
    ) -> bool {
        self.pending_acks
            .iter()
            .flatten()
            .any(|r| r.dir == dir && r.comp_slot == comp_slot && r.comp_gen == comp_gen)
            || self
                .pending_reclaims
                .iter()
                .flatten()
                .any(|r| r.dir == dir && r.comp_slot == comp_slot && r.comp_gen == comp_gen)
    }

    pub fn validate_endpoint(&self, ep: EndpointId) -> Result<usize, IpcError> {
        if self.generation != ep.channel_gen {
            return Err(IpcError::StaleChannel);
        }
        let side = ep.side as usize;
        let meta = &self.endpoints[side];
        if meta.generation != ep.endpoint_gen || meta.domain_id != ep.domain_id {
            return Err(IpcError::StaleEndpoint);
        }
        match self.state {
            ChannelLifecycleState::Active => {}
            ChannelLifecycleState::Closing => return Err(IpcError::ChannelClosing),
            ChannelLifecycleState::Closed => return Err(IpcError::EndpointClosed),
            ChannelLifecycleState::Quarantined => return Err(IpcError::ChannelQuarantined),
            ChannelLifecycleState::Empty
            | ChannelLifecycleState::Constructing
            | ChannelLifecycleState::Retired => return Err(IpcError::StaleChannel),
        }
        match meta.state {
            EndpointLifecycleState::Active => Ok(side),
            EndpointLifecycleState::Closed => Err(IpcError::EndpointClosed),
            EndpointLifecycleState::Empty | EndpointLifecycleState::Retired => {
                Err(IpcError::StaleEndpoint)
            }
        }
    }
}

/// Per-Channel WaitQueues owned by the IPC subsystem (`AC-04 §8`).
pub struct ChannelWaiters {
    pub readable: [WaitQueue; 2],
    pub writable: [WaitQueue; 2],
    pub completion: [WaitQueue; 2],
}

fn wake_queue(wq: &crate::sync::WaitQueue, sched_ctx: Option<(&ThreadManager, &Scheduler)>) {
    if let Some((threads, sched)) = sched_ctx {
        while let Ok(true) = sched.wake_one_waiter(threads, wq) {}
    } else {
        let _ = wq.wake_all();
    }
}

impl Default for ChannelWaiters {
    fn default() -> Self {
        Self::new()
    }
}

impl ChannelWaiters {
    pub const fn new() -> Self {
        Self {
            readable: [WaitQueue::new(), WaitQueue::new()],
            writable: [WaitQueue::new(), WaitQueue::new()],
            completion: [WaitQueue::new(), WaitQueue::new()],
        }
    }

    pub fn all_quiescent(&self) -> Result<bool, IpcError> {
        for dir in 0..2 {
            if self.readable[dir].active_waiting_count()? > 0
                || self.writable[dir].active_waiting_count()? > 0
                || self.completion[dir].active_waiting_count()? > 0
            {
                return Ok(false);
            }
        }
        Ok(true)
    }

    pub fn wake_all_directions(&self, sched_ctx: Option<(&ThreadManager, &Scheduler)>) {
        for dir in 0..2 {
            wake_queue(&self.readable[dir], sched_ctx);
            wake_queue(&self.writable[dir], sched_ctx);
            wake_queue(&self.completion[dir], sched_ctx);
        }
    }
}

pub struct ChannelSlot {
    pub lock: TaskLock<ChannelInner>,
    pub waiters: ChannelWaiters,
}

impl Default for ChannelSlot {
    fn default() -> Self {
        Self::new()
    }
}

impl ChannelSlot {
    pub const fn new() -> Self {
        Self {
            lock: TaskLock::new(LockRank::IPC_CHANNEL, ChannelInner::empty()),
            waiters: ChannelWaiters::new(),
        }
    }
}
