// SPDX-License-Identifier: GPL-2.0-or-later

//! Bounded Inter-Process Communication (IPC) Core (`WP-09`, `AC-04`).
//!
//! Provides point-to-point Channels, Domain-bound Endpoints, bounded FIFO
//! directional queues with per-Thread quotas, generational Completion tokens,
//! crate-sealed Capability transfer integration with WP-07, WaitQueue/Scheduler
//! integration, and fail-closed peer-loss/quarantine recovery.

pub mod channel;
pub mod frame;
#[cfg(test)]
mod tests;

use core::sync::atomic::{AtomicBool, Ordering};

use crate::cap::handle::HandleSlotState;
use crate::cap::transfer::commit_transfer_with_hook;
use crate::cap::{
    CapError, CapScope, CapToken, DomainId, HandleToken, OperationLease, RIGHT_CONTROL,
    RIGHT_DERIVE, RIGHT_READ, RIGHT_USE, RIGHT_WRITE, ResourceEffectCommit, ResourceIdentity,
    ResourceKind, ResourceRights, RevocationAuthority, TransferCoordinator, TransferMode,
    TransferTxId, abort_transfer, acknowledge_transfer, complete_committed_transfer,
    inspect_quarantined_transfer, reclaim_abandoned_installed, recover_quarantined_transfer,
    reserve_transfer_destination, reserve_transfer_source, sealed,
};
use crate::domain::{DomainError, DomainManager, ManagedDomainId};
use crate::init_state::INIT_STATE;
use crate::sched::{SchedError, Scheduler, WaitBlockResult};
use crate::sync::{SyncError, WaitOutcome};
use crate::thread::{ThreadId, ThreadManager};

pub use channel::{
    ChannelId, ChannelLifecycleState, CompletionOutcome, CompletionSlotState, EndpointId,
    EndpointLifecycleState, EndpointSide, MAX_CHANNELS, MAX_COMPLETIONS_PER_DIRECTION,
    MAX_MESSAGES_PER_DIRECTION, MAX_OUTSTANDING_PER_SENDER, MAX_SENDERS_PER_DIRECTION,
    MessageSlotState, QueueReservationToken,
};
use channel::{ChannelSlot, EndpointMeta};
pub use frame::{
    DeliveredMessage, FrameError, IPC_FLAG_HAS_CAP, IPC_FLAG_HAS_DEADLINE, IPC_PROTOCOL_ID,
    IPC_PROTOCOL_VERSION, IPC_SUPPORTED_FLAGS, IpcMessage, IpcMessageHeader, MAX_INLINE_PAYLOAD,
    TransferredCapability,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IpcError {
    NotInitialized,
    AlreadyInitialized,
    CapacityExceeded,
    WouldBlock,
    QueueFull,
    SenderQuotaExceeded,
    PeerLost,
    EndpointClosed,
    ChannelClosing,
    ChannelQuarantined,
    StaleChannel,
    StaleEndpoint,
    StaleCompletion,
    InvalidMessage,
    InvalidRights,
    DomainMismatch,
    QuiescencePending,
    AlreadyTerminal,
    NotFound,
    ArithmeticOverflow,
    Capability(CapError),
    Sync(SyncError),
    Sched(SchedError),
    Domain(DomainError),
}

impl From<FrameError> for IpcError {
    fn from(_: FrameError) -> Self {
        Self::InvalidMessage
    }
}

impl From<CapError> for IpcError {
    fn from(e: CapError) -> Self {
        match e {
            CapError::WrongDomain => Self::DomainMismatch,
            CapError::AccessDenied | CapError::UnsupportedRight => Self::InvalidRights,
            CapError::SyncViolation(s) => Self::Sync(s),
            other => Self::Capability(other),
        }
    }
}

impl From<SyncError> for IpcError {
    fn from(e: SyncError) -> Self {
        Self::Sync(e)
    }
}

impl From<SchedError> for IpcError {
    fn from(e: SchedError) -> Self {
        Self::Sched(e)
    }
}

impl From<DomainError> for IpcError {
    fn from(e: DomainError) -> Self {
        Self::Domain(e)
    }
}

/// Caller-supplied Endpoint authority bundle (`AUTH-001`: Handle + Cap + Lease).
#[derive(Debug, Clone, Copy)]
pub struct EndpointAuth<'a> {
    pub domain: ManagedDomainId,
    pub endpoint: EndpointId,
    pub handle: HandleToken,
    pub cap: CapToken,
    pub lease: &'a OperationLease,
}

/// Returned when creating a point-to-point Channel pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChannelPair {
    pub channel: ChannelId,
    pub ep_a: EndpointId,
    pub handle_a: HandleToken,
    pub cap_a: CapToken,
    pub ep_b: EndpointId,
    pub handle_b: HandleToken,
    pub cap_b: CapToken,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IpcWaitCondition {
    Readable,
    Writable,
    Completion,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IpcWaitResult {
    ConditionReady,
    Blocked {
        token: crate::sync::WaitToken,
        prev_rsp_ptr: *mut u64,
        next_rsp: u64,
    },
    AlreadyWoken(WaitOutcome),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DomainIpcCloseReport {
    pub closed_channels: usize,
    pub pending_quiescence: usize,
    pub quarantined_channels: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChannelQuarantineInfo {
    pub state: ChannelLifecycleState,
    pub quarantined_transfers: usize,
    pub tx_ids: [Option<TransferTxId>; MAX_MESSAGES_PER_DIRECTION * 2],
}

/// Collected committed transfer records requiring WP-07 resolution outside `IPC_CHANNEL`.
struct PendingTxCleanup {
    tx_ids: [Option<TransferTxId>; MAX_MESSAGES_PER_DIRECTION * 2],
    len: usize,
}

impl PendingTxCleanup {
    const fn new() -> Self {
        Self {
            tx_ids: [None; MAX_MESSAGES_PER_DIRECTION * 2],
            len: 0,
        }
    }

    fn push(&mut self, tx_id: TransferTxId) {
        if self.len < self.tx_ids.len() {
            self.tx_ids[self.len] = Some(tx_id);
            self.len += 1;
        }
    }
}

struct SendEffect<'a> {
    slot: &'a ChannelSlot,
    ep: EndpointId,
    sender_thread: ThreadId,
    msg: IpcMessage,
    deadline_ns: Option<u64>,
    result: Option<Result<channel::CompletionToken, IpcError>>,
}

impl sealed::KernelSubsystemSealed for SendEffect<'_> {}

impl ResourceEffectCommit for SendEffect<'_> {
    type Output = Result<channel::CompletionToken, IpcError>;

    fn execute_bounded(&mut self, _resource: &ResourceIdentity) -> Self::Output {
        let res = self
            .slot
            .lock
            .try_lock()
            .map_err(IpcError::Sync)
            .and_then(|mut ch| {
                let side = ch.validate_endpoint(self.ep)?;
                if ch.endpoints[self.ep.side.peer() as usize].state
                    != EndpointLifecycleState::Active
                {
                    return Err(IpcError::PeerLost);
                }
                let dir = EndpointSide::from_idx(side).send_dir();
                let (m_slot, _m_gen, c_slot, c_gen) = ch.dirs[dir].enqueue_slot(
                    self.ep.domain_id,
                    self.sender_thread,
                    self.msg,
                    self.deadline_ns,
                    MessageSlotState::Visible,
                )?;
                let _ = m_slot;
                Ok(channel::CompletionToken {
                    channel_slot: self.ep.channel_slot,
                    channel_gen: self.ep.channel_gen,
                    dir: dir as u8,
                    comp_slot: c_slot,
                    comp_gen: c_gen,
                    sender_domain: self.ep.domain_id,
                    sender_thread: self.sender_thread,
                })
            });
        self.result = Some(res);
        res
    }
}

type ReceiveEffectOutput = Result<Option<(DeliveredMessage, Option<TransferTxId>)>, IpcError>;

struct ReceiveEffect<'a> {
    slot: &'a ChannelSlot,
    ep: EndpointId,
    result: Option<ReceiveEffectOutput>,
}

impl sealed::KernelSubsystemSealed for ReceiveEffect<'_> {}

impl ResourceEffectCommit for ReceiveEffect<'_> {
    type Output = ReceiveEffectOutput;

    fn execute_bounded(&mut self, _resource: &ResourceIdentity) -> Self::Output {
        let res = self
            .slot
            .lock
            .try_lock()
            .map_err(IpcError::Sync)
            .and_then(|mut ch| {
                let side = ch.validate_endpoint(self.ep)?;
                let dir = EndpointSide::from_idx(side).recv_dir();
                let Some((_slot_idx, popped)) = ch.dirs[dir].pop_oldest_visible() else {
                    return Ok(None);
                };
                let delivered = DeliveredMessage {
                    header: popped.msg.header,
                    payload: popped.msg.payload,
                    payload_len: popped.msg.actual_len,
                    accepted_seq: popped.accepted_seq,
                    transferred_cap: popped.installed_cap,
                };
                Ok(Some((delivered, popped.tx_id)))
            });
        self.result = Some(res);
        res
    }
}

struct ReserveQueueEffect<'a> {
    slot: &'a ChannelSlot,
    ep: EndpointId,
    sender_thread: ThreadId,
    msg: IpcMessage,
    deadline_ns: Option<u64>,
}

impl sealed::KernelSubsystemSealed for ReserveQueueEffect<'_> {}

impl ResourceEffectCommit for ReserveQueueEffect<'_> {
    type Output = Result<QueueReservationToken, IpcError>;

    fn execute_bounded(&mut self, _resource: &ResourceIdentity) -> Self::Output {
        self.slot
            .lock
            .try_lock()
            .map_err(IpcError::Sync)
            .and_then(|mut ch| {
                let side = ch.validate_endpoint(self.ep)?;
                if ch.endpoints[self.ep.side.peer() as usize].state
                    != EndpointLifecycleState::Active
                {
                    return Err(IpcError::PeerLost);
                }
                let dir = EndpointSide::from_idx(side).send_dir();
                let (m_slot, m_gen, c_slot, c_gen) = ch.dirs[dir].enqueue_slot(
                    self.ep.domain_id,
                    self.sender_thread,
                    self.msg,
                    self.deadline_ns,
                    MessageSlotState::ReservedPreCommit,
                )?;
                Ok(QueueReservationToken {
                    channel_slot: self.ep.channel_slot,
                    channel_gen: self.ep.channel_gen,
                    dir: dir as u8,
                    msg_slot: m_slot,
                    msg_gen: m_gen,
                    comp_slot: c_slot,
                    comp_gen: c_gen,
                    sender_thread: self.sender_thread,
                })
            })
    }
}

impl EndpointSide {
    const fn from_idx(idx: usize) -> Self {
        if idx == 0 { Self::A } else { Self::B }
    }
}

/// Address-stable bounded IPC subsystem manager (`MAX_CHANNELS = 16`).
///
/// Must reside at a stable address while Threads may block on its `WaitQueue`s;
/// runtime code uses [`IPC_MANAGER`].
pub struct IpcManager {
    initialized: AtomicBool,
    channels: [ChannelSlot; MAX_CHANNELS],
}

impl IpcManager {
    pub const fn new() -> Self {
        Self {
            initialized: AtomicBool::new(false),
            channels: [const { ChannelSlot::new() }; MAX_CHANNELS],
        }
    }

    /// Initializes the IPC manager (host tests & direct initialization).
    pub fn init(&self) -> Result<(), IpcError> {
        if self.initialized.swap(true, Ordering::AcqRel) {
            return Err(IpcError::AlreadyInitialized);
        }
        Ok(())
    }

    /// Dependency-driven runtime initialization requiring active interrupts (`WP-03`+).
    pub fn init_runtime(&self) -> Result<(), IpcError> {
        if !INIT_STATE.is_interrupts_active() {
            return Err(IpcError::NotInitialized);
        }
        self.init()
    }

    fn require_init(&self) -> Result<(), IpcError> {
        if !self.initialized.load(Ordering::Acquire) {
            return Err(IpcError::NotInitialized);
        }
        Ok(())
    }

    fn channel_slot(&self, slot_idx: u16) -> Result<&ChannelSlot, IpcError> {
        self.channels
            .get(slot_idx as usize)
            .ok_or(IpcError::StaleChannel)
    }

    /// Creates a point-to-point Channel connecting `dom_a` and `dom_b` and grants
    /// root `ResourceKind::Endpoint` Capabilities in each Domain.
    pub fn create_channel_pair(
        &self,
        domains: &DomainManager,
        revocation: &RevocationAuthority,
        dom_a: ManagedDomainId,
        dom_b: ManagedDomainId,
    ) -> Result<ChannelPair, IpcError> {
        self.require_init()?;
        if !domains.is_active(dom_a)? || !domains.is_active(dom_b)? {
            return Err(IpcError::DomainMismatch);
        }
        let dom_a_id = dom_a.domain_id();
        let dom_b_id = dom_b.domain_id();

        let mut allocated: Option<(usize, u32, u32, u32)> = None;
        for (idx, slot) in self.channels.iter().enumerate() {
            let mut ch = slot.lock.try_lock()?;
            if ch.state == ChannelLifecycleState::Empty {
                ch.state = ChannelLifecycleState::Constructing;
                let ch_gen = ch.generation;
                let ep_a_gen = ch.endpoints[0].generation;
                let ep_b_gen = ch.endpoints[1].generation;
                ch.endpoints[0] = EndpointMeta {
                    state: EndpointLifecycleState::Active,
                    generation: ep_a_gen,
                    domain_id: dom_a_id,
                };
                ch.endpoints[1] = EndpointMeta {
                    state: EndpointLifecycleState::Active,
                    generation: ep_b_gen,
                    domain_id: dom_b_id,
                };
                ch.dirs[0].reset_for_new_channel();
                ch.dirs[1].reset_for_new_channel();
                allocated = Some((idx, ch_gen, ep_a_gen, ep_b_gen));
                break;
            }
        }
        let Some((ch_idx, ch_gen, ep_a_gen, ep_b_gen)) = allocated else {
            return Err(IpcError::CapacityExceeded);
        };

        let ep_a = EndpointId {
            channel_slot: ch_idx as u16,
            channel_gen: ch_gen,
            side: EndpointSide::A,
            endpoint_gen: ep_a_gen,
            domain_id: dom_a_id,
        };
        let ep_b = EndpointId {
            channel_slot: ch_idx as u16,
            channel_gen: ch_gen,
            side: EndpointSide::B,
            endpoint_gen: ep_b_gen,
            domain_id: dom_b_id,
        };

        let ep_rights = ResourceRights::new(
            ResourceKind::Endpoint,
            RIGHT_USE | RIGHT_READ | RIGHT_WRITE | RIGHT_CONTROL | RIGHT_DERIVE,
        )?;

        let (handle_a, cap_a) = match domains.grant_root(
            revocation,
            dom_a,
            ep_a.to_resource_identity(),
            ep_rights,
            CapScope::Full,
        ) {
            Ok(v) => v,
            Err(e) => {
                self.rollback_constructing_channel(ch_idx);
                return Err(e.into());
            }
        };

        let (handle_b, cap_b) = match domains.grant_root(
            revocation,
            dom_b,
            ep_b.to_resource_identity(),
            ep_rights,
            CapScope::Full,
        ) {
            Ok(v) => v,
            Err(e) => {
                if let Ok(auth_a) = domains.authority(dom_a) {
                    let _ = auth_a.close_handle(revocation, handle_a, None);
                }
                self.rollback_constructing_channel(ch_idx);
                return Err(e.into());
            }
        };

        let mut ch = self.channels[ch_idx].lock.try_lock()?;
        if ch.state != ChannelLifecycleState::Constructing || ch.generation != ch_gen {
            return Err(IpcError::StaleChannel);
        }
        ch.state = ChannelLifecycleState::Active;
        Ok(ChannelPair {
            channel: ChannelId {
                slot_idx: ch_idx as u16,
                generation: ch_gen,
            },
            ep_a,
            handle_a,
            cap_a,
            ep_b,
            handle_b,
            cap_b,
        })
    }

    fn rollback_constructing_channel(&self, ch_idx: usize) {
        if let Ok(mut ch) = self.channels[ch_idx].lock.try_lock() {
            ch.endpoints[0].state = EndpointLifecycleState::Empty;
            ch.endpoints[1].state = EndpointLifecycleState::Empty;
            ch.state = match ch.generation.checked_add(1) {
                Some(next) => {
                    ch.generation = next;
                    ChannelLifecycleState::Empty
                }
                None => ChannelLifecycleState::Retired,
            };
        }
    }

    /// Derives a narrower Endpoint Capability within the same Execution Domain.
    pub fn derive_endpoint_cap(
        &self,
        domains: &DomainManager,
        revocation: &RevocationAuthority,
        dom: ManagedDomainId,
        src_handle: HandleToken,
        src_cap: CapToken,
        rights: ResourceRights,
    ) -> Result<(HandleToken, CapToken), IpcError> {
        self.require_init()?;
        if rights.kind() != ResourceKind::Endpoint {
            return Err(IpcError::InvalidRights);
        }
        domains
            .authority(dom)?
            .derive_local(revocation, src_handle, src_cap, rights, CapScope::Full)
            .map_err(IpcError::from)
    }

    /// Non-blocking asynchronous send (`CAP_DOMAIN -> REVOCATION -> IPC_CHANNEL`).
    #[allow(clippy::too_many_arguments)]
    pub fn send_async(
        &self,
        domains: &DomainManager,
        revocation: &RevocationAuthority,
        ep_auth: &EndpointAuth<'_>,
        sender_thread: ThreadId,
        msg: IpcMessage,
        deadline_ns: Option<u64>,
    ) -> Result<channel::CompletionToken, IpcError> {
        self.send_async_inner(
            domains,
            revocation,
            ep_auth,
            sender_thread,
            msg,
            deadline_ns,
            None,
        )
    }

    /// Asynchronous send that also wakes any `Scheduler`-blocked `Readable` waiters.
    #[allow(clippy::too_many_arguments)]
    pub fn send_async_waking(
        &self,
        domains: &DomainManager,
        revocation: &RevocationAuthority,
        ep_auth: &EndpointAuth<'_>,
        sender_thread: ThreadId,
        msg: IpcMessage,
        deadline_ns: Option<u64>,
        threads: &ThreadManager,
        sched: &Scheduler,
    ) -> Result<channel::CompletionToken, IpcError> {
        self.send_async_inner(
            domains,
            revocation,
            ep_auth,
            sender_thread,
            msg,
            deadline_ns,
            Some((threads, sched)),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn send_async_inner(
        &self,
        domains: &DomainManager,
        revocation: &RevocationAuthority,
        ep_auth: &EndpointAuth<'_>,
        sender_thread: ThreadId,
        msg: IpcMessage,
        deadline_ns: Option<u64>,
        sched_ctx: Option<(&ThreadManager, &Scheduler)>,
    ) -> Result<channel::CompletionToken, IpcError> {
        self.require_init()?;
        msg.validate()?;
        if (msg.header.flags & IPC_FLAG_HAS_CAP) != 0 {
            return Err(IpcError::InvalidMessage);
        }
        if (msg.header.flags & IPC_FLAG_HAS_DEADLINE) != 0 && deadline_ns.is_none() {
            return Err(IpcError::InvalidMessage);
        }
        if ep_auth.domain.domain_id() != ep_auth.endpoint.domain_id {
            return Err(IpcError::DomainMismatch);
        }
        let slot = self.channel_slot(ep_auth.endpoint.channel_slot)?;
        let required = ResourceRights::new(ResourceKind::Endpoint, RIGHT_USE | RIGHT_WRITE)?;
        let mut effect = SendEffect {
            slot,
            ep: ep_auth.endpoint,
            sender_thread,
            msg,
            deadline_ns,
            result: None,
        };
        let token = domains
            .authority(ep_auth.domain)?
            .commit_effect(
                revocation,
                ep_auth.handle,
                ep_auth.cap,
                ep_auth.lease,
                ep_auth.endpoint.to_resource_identity(),
                required,
                &CapScope::Full,
                &mut effect,
            )
            .map_err(IpcError::from)??;
        let dir = ep_auth.endpoint.side.send_dir();
        if let Some((threads, sched)) = sched_ctx {
            while let Ok(true) = sched.wake_one_waiter(threads, &slot.waiters.readable[dir]) {}
        } else {
            let _ = slot.waiters.readable[dir].wake_all();
        }
        Ok(token)
    }

    /// Non-blocking receive (`CAP_DOMAIN -> REVOCATION -> IPC_CHANNEL`), acknowledging
    /// any attached WP-07 transfer record after releasing Channel/Domain locks.
    pub fn receive(
        &self,
        domains: &DomainManager,
        revocation: &RevocationAuthority,
        coord: &TransferCoordinator,
        ep_auth: &EndpointAuth<'_>,
    ) -> Result<Option<DeliveredMessage>, IpcError> {
        self.require_init()?;
        if ep_auth.domain.domain_id() != ep_auth.endpoint.domain_id {
            return Err(IpcError::DomainMismatch);
        }
        let slot = self.channel_slot(ep_auth.endpoint.channel_slot)?;
        let required = ResourceRights::new(ResourceKind::Endpoint, RIGHT_USE | RIGHT_READ)?;
        let mut effect = ReceiveEffect {
            slot,
            ep: ep_auth.endpoint,
            result: None,
        };
        let popped = domains
            .authority(ep_auth.domain)?
            .commit_effect(
                revocation,
                ep_auth.handle,
                ep_auth.cap,
                ep_auth.lease,
                ep_auth.endpoint.to_resource_identity(),
                required,
                &CapScope::Full,
                &mut effect,
            )
            .map_err(IpcError::from)??;

        let Some((delivered, tx_id)) = popped else {
            return Ok(None);
        };
        if let Some(tx) = tx_id {
            let _ = acknowledge_transfer(coord, tx);
        }
        let dir = ep_auth.endpoint.side.recv_dir();
        let _ = slot.waiters.writable[dir].wake_all();
        let _ = slot.waiters.completion[dir].wake_all();
        Ok(Some(delivered))
    }

    /// Asynchronous send carrying at most one Capability (`Move` or `Derive`),
    /// reusing WP-07 `TransferCoordinator` with strict `TRANSFER_COORD -> CAP_DOMAIN ->
    /// REVOCATION -> IPC_CHANNEL` commit ordering.
    #[allow(clippy::too_many_arguments)]
    pub fn send_with_transfer(
        &self,
        domains: &DomainManager,
        revocation: &RevocationAuthority,
        coord: &TransferCoordinator,
        ep_auth: &EndpointAuth<'_>,
        sender_thread: ThreadId,
        receiver_domain: ManagedDomainId,
        src_handle: HandleToken,
        src_cap: CapToken,
        src_lease: &OperationLease,
        mode: TransferMode,
        msg: IpcMessage,
        deadline_ns: Option<u64>,
    ) -> Result<channel::CompletionToken, IpcError> {
        self.require_init()?;
        msg.validate()?;
        if (msg.header.flags & IPC_FLAG_HAS_DEADLINE) != 0 && deadline_ns.is_none() {
            return Err(IpcError::InvalidMessage);
        }
        if ep_auth.domain.domain_id() != ep_auth.endpoint.domain_id {
            return Err(IpcError::DomainMismatch);
        }
        if src_lease.domain_id != ep_auth.domain.domain_id()
            || src_lease.slot_idx != src_handle.slot_idx
            || src_lease.generation != src_handle.generation
        {
            return Err(IpcError::Capability(CapError::StaleHandle));
        }
        let slot = self.channel_slot(ep_auth.endpoint.channel_slot)?;
        let peer_domain_id = {
            let ch = slot.lock.try_lock()?;
            ch.validate_endpoint(ep_auth.endpoint)?;
            let peer_side = ep_auth.endpoint.side.peer() as usize;
            if ch.endpoints[peer_side].state != EndpointLifecycleState::Active {
                return Err(IpcError::PeerLost);
            }
            ch.endpoints[peer_side].domain_id
        };
        if receiver_domain.domain_id() != peer_domain_id {
            return Err(IpcError::DomainMismatch);
        }

        // Step 1: Validate sender Endpoint write authority & reserve Channel queue + completion slot.
        let required_ep_rights =
            ResourceRights::new(ResourceKind::Endpoint, RIGHT_USE | RIGHT_WRITE)?;
        let mut reserve_effect = ReserveQueueEffect {
            slot,
            ep: ep_auth.endpoint,
            sender_thread,
            msg,
            deadline_ns,
        };
        let q_res = domains
            .authority(ep_auth.domain)?
            .commit_effect(
                revocation,
                ep_auth.handle,
                ep_auth.cap,
                ep_auth.lease,
                ep_auth.endpoint.to_resource_identity(),
                required_ep_rights,
                &CapScope::Full,
                &mut reserve_effect,
            )
            .map_err(IpcError::from)??;

        let comp_token = channel::CompletionToken {
            channel_slot: q_res.channel_slot,
            channel_gen: q_res.channel_gen,
            dir: q_res.dir,
            comp_slot: q_res.comp_slot,
            comp_gen: q_res.comp_gen,
            sender_domain: ep_auth.domain.domain_id(),
            sender_thread,
        };

        // Step 2: Prepare source transfer & reserve receiver-local Handle/Cap slots in WP-07.
        let sender_auth = domains.authority(ep_auth.domain)?;
        let receiver_auth = domains.authority(receiver_domain)?;

        let tx_id = match reserve_transfer_source(
            coord,
            sender_auth,
            revocation,
            src_handle,
            src_cap,
            mode,
        ) {
            Ok(id) => id,
            Err(e) => {
                self.abort_reserved_queue_slot(q_res);
                return Err(e.into());
            }
        };

        if let Err(e) = reserve_transfer_destination(coord, receiver_auth, tx_id) {
            let _ = abort_transfer(coord, sender_auth, Some(receiver_auth), revocation, tx_id);
            self.abort_reserved_queue_slot(q_res);
            return Err(e.into());
        }

        // Step 3: Irreversible commit point (TRANSFER_COORD 35 -> CAP_DOMAIN 40 -> REVOCATION 50 -> IPC_CHANNEL 52).
        let ep_res_id = ep_auth.endpoint.to_resource_identity();
        let commit_res = commit_transfer_with_hook(
            coord,
            sender_auth,
            receiver_auth,
            revocation,
            tx_id,
            |s_dom, rev| {
                // Re-validate Endpoint handle/cap/lease/lineage at the exact commit point.
                if ep_auth.lease.domain_id != s_dom.domain_id
                    || ep_auth.handle.domain_id != s_dom.domain_id
                    || ep_auth.cap.domain_id != s_dom.domain_id
                {
                    return Err(CapError::WrongDomain);
                }
                if ep_auth.lease.slot_idx != ep_auth.handle.slot_idx
                    || ep_auth.lease.generation != ep_auth.handle.generation
                {
                    return Err(CapError::StaleHandle);
                }
                let h_idx = s_dom.handles.validate_token(ep_auth.handle)?;
                let h_slot = s_dom.handles.slot_ref(h_idx);
                if h_slot.state != HandleSlotState::Live {
                    return Err(CapError::ResourceClosing);
                }
                if h_slot.resource != ep_res_id {
                    return Err(CapError::StaleHandle);
                }
                let cap_ref = h_slot.cap_link.ok_or(CapError::AccessDenied)?;
                let cap_slot = s_dom.caps.get_by_ref(cap_ref)?;
                if cap_ref.slot_idx != ep_auth.cap.slot_idx
                    || cap_ref.generation != ep_auth.cap.generation
                    || cap_slot.resource != ep_res_id
                    || !cap_slot.rights.contains(required_ep_rights)
                {
                    return Err(CapError::AccessDenied);
                }
                rev.validate_active(cap_slot.lineage)?;

                // Bind `tx_id` to the reserved Channel slot under IPC_CHANNEL (52).
                let mut ch = slot.lock.try_lock().map_err(CapError::SyncViolation)?;
                if ch.validate_endpoint(ep_auth.endpoint).is_err()
                    || ch.endpoints[ep_auth.endpoint.side.peer() as usize].state
                        != EndpointLifecycleState::Active
                {
                    return Err(CapError::ResourceLost);
                }
                let dir = q_res.dir as usize;
                let m_idx = q_res.msg_slot as usize;
                let m = &mut ch.dirs[dir].messages[m_idx];
                if m.state != MessageSlotState::ReservedPreCommit || m.generation != q_res.msg_gen {
                    return Err(CapError::ResourceLost);
                }
                m.state = MessageSlotState::CommittedInstalling;
                m.tx_id = Some(tx_id);
                Ok(())
            },
        );

        match commit_res {
            Ok(crate::cap::CommitTransferResult::InstalledPendingAck {
                tx_id: committed_tx,
                handle,
                cap,
            }) => {
                // Publish message as Visible with receiver-local Handle & Cap!
                let mut ch = slot.lock.try_lock()?;
                let dir = q_res.dir as usize;
                let m_idx = q_res.msg_slot as usize;
                let ch_active = ch.state == ChannelLifecycleState::Active;
                let m = &mut ch.dirs[dir].messages[m_idx];
                if m.generation == q_res.msg_gen
                    && m.state == MessageSlotState::CommittedInstalling
                    && ch_active
                {
                    m.installed_cap = Some(TransferredCapability { handle, cap });
                    m.state = MessageSlotState::Visible;
                    drop(ch);
                    let _ = slot.waiters.readable[dir].wake_all();
                    Ok(comp_token)
                } else {
                    // Channel closed concurrently right after commit: clean up abandoned install.
                    m.state = MessageSlotState::Quarantined;
                    ch.state = ChannelLifecycleState::Quarantined;
                    drop(ch);
                    let _ =
                        reclaim_abandoned_installed(coord, receiver_auth, revocation, committed_tx);
                    Err(IpcError::PeerLost)
                }
            }
            Ok(crate::cap::CommitTransferResult::CommittedPendingInstall { tx_id: _ }) => {
                // Post-commit installation failed cleanly (rolled back receiver slot).
                // Message remains CommittedInstalling (invisible to receive) and retryable
                // via `recover_transfer_install`.
                Ok(comp_token)
            }
            Err(CapError::ResourceQuarantined) => {
                let mut ch = slot.lock.try_lock()?;
                let dir = q_res.dir as usize;
                let m_idx = q_res.msg_slot as usize;
                ch.dirs[dir].messages[m_idx].state = MessageSlotState::Quarantined;
                ch.dirs[dir].set_completion_terminal(
                    q_res.comp_slot as usize,
                    q_res.comp_gen,
                    CompletionOutcome::Failed,
                );
                ch.state = ChannelLifecycleState::Quarantined;
                Err(IpcError::Capability(CapError::ResourceQuarantined))
            }
            Err(e) => {
                self.abort_reserved_queue_slot(q_res);
                Err(e.into())
            }
        }
    }

    /// Retries receiver installation for a `CommittedInstalling` transfer message.
    pub fn recover_transfer_install(
        &self,
        domains: &DomainManager,
        coord: &TransferCoordinator,
        token: channel::CompletionToken,
    ) -> Result<(), IpcError> {
        self.require_init()?;
        let slot = self.channel_slot(token.channel_slot)?;
        let (tx_id, msg_slot, msg_gen, recv_domain_id) = {
            let ch = slot.lock.try_lock()?;
            if ch.generation != token.channel_gen {
                return Err(IpcError::StaleChannel);
            }
            let dir = token.dir as usize;
            if dir >= 2 {
                return Err(IpcError::StaleCompletion);
            }
            let c_idx = token.comp_slot as usize;
            let c = ch.dirs[dir]
                .completions
                .get(c_idx)
                .ok_or(IpcError::StaleCompletion)?;
            if c.generation != token.comp_gen || c.sender_domain != token.sender_domain {
                return Err(IpcError::StaleCompletion);
            }
            let Some(m_idx) = c.msg_slot else {
                return Err(IpcError::AlreadyTerminal);
            };
            let m = &ch.dirs[dir].messages[m_idx as usize];
            if m.state != MessageSlotState::CommittedInstalling {
                return Err(IpcError::AlreadyTerminal);
            }
            let tx = m.tx_id.ok_or(IpcError::NotFound)?;
            let peer_side = EndpointSide::from_idx(dir).peer() as usize;
            (
                tx,
                m_idx as usize,
                m.generation,
                ch.endpoints[peer_side].domain_id,
            )
        };

        let recv_dom = ManagedDomainId::from_domain_id_for_ipc(recv_domain_id);
        let receiver_auth = domains.authority(recv_dom)?;
        let (handle, cap) = complete_committed_transfer(coord, receiver_auth, tx_id)?;

        let mut ch = slot.lock.try_lock()?;
        let dir = token.dir as usize;
        let m = &mut ch.dirs[dir].messages[msg_slot];
        if m.generation == msg_gen && m.state == MessageSlotState::CommittedInstalling {
            m.installed_cap = Some(TransferredCapability { handle, cap });
            m.state = MessageSlotState::Visible;
            drop(ch);
            let _ = slot.waiters.readable[dir].wake_all();
        }
        Ok(())
    }

    fn abort_reserved_queue_slot(&self, q_res: QueueReservationToken) {
        if let Ok(slot) = self.channel_slot(q_res.channel_slot)
            && let Ok(mut ch) = slot.lock.try_lock()
            && ch.generation == q_res.channel_gen
        {
            let dir = q_res.dir as usize;
            if dir < 2 {
                let m_idx = q_res.msg_slot as usize;
                if m_idx < MAX_MESSAGES_PER_DIRECTION
                    && ch.dirs[dir].messages[m_idx].state == MessageSlotState::ReservedPreCommit
                    && ch.dirs[dir].messages[m_idx].generation == q_res.msg_gen
                {
                    ch.dirs[dir].remove_from_fifo(q_res.msg_slot);
                    ch.dirs[dir].active_count = ch.dirs[dir].active_count.saturating_sub(1);
                    ch.dirs[dir].release_sender_quota(q_res.sender_thread);
                    ch.dirs[dir].messages[m_idx].clear_and_advance();
                }
                let c_idx = q_res.comp_slot as usize;
                if c_idx < MAX_COMPLETIONS_PER_DIRECTION
                    && ch.dirs[dir].completions[c_idx].generation == q_res.comp_gen
                    && ch.dirs[dir].completions[c_idx].state == CompletionSlotState::InFlight
                {
                    ch.dirs[dir].completions[c_idx].retire_or_advance();
                }
            }
        }
    }

    /// Non-destructively polls a Completion token.
    pub fn poll_completion(
        &self,
        token: channel::CompletionToken,
    ) -> Result<Option<CompletionOutcome>, IpcError> {
        self.require_init()?;
        let slot = self.channel_slot(token.channel_slot)?;
        let ch = slot.lock.try_lock()?;
        if ch.generation != token.channel_gen {
            return Err(IpcError::StaleChannel);
        }
        let dir = token.dir as usize;
        if dir >= 2 {
            return Err(IpcError::StaleCompletion);
        }
        let c = ch.dirs[dir]
            .completions
            .get(token.comp_slot as usize)
            .ok_or(IpcError::StaleCompletion)?;
        if c.generation != token.comp_gen
            || c.sender_domain != token.sender_domain
            || c.sender_thread != token.sender_thread
        {
            return Err(IpcError::StaleCompletion);
        }
        match c.state {
            CompletionSlotState::InFlight => Ok(None),
            CompletionSlotState::Terminal(out) => Ok(Some(out)),
            CompletionSlotState::Empty | CompletionSlotState::Retired => {
                Err(IpcError::StaleCompletion)
            }
        }
    }

    /// Consumes a terminal Completion record, retiring/advancing its slot generation.
    pub fn consume_completion(
        &self,
        token: channel::CompletionToken,
    ) -> Result<CompletionOutcome, IpcError> {
        self.require_init()?;
        let slot = self.channel_slot(token.channel_slot)?;
        let mut ch = slot.lock.try_lock()?;
        if ch.generation != token.channel_gen {
            return Err(IpcError::StaleChannel);
        }
        let dir = token.dir as usize;
        if dir >= 2 {
            return Err(IpcError::StaleCompletion);
        }
        let c = ch.dirs[dir]
            .completions
            .get_mut(token.comp_slot as usize)
            .ok_or(IpcError::StaleCompletion)?;
        if c.generation != token.comp_gen
            || c.sender_domain != token.sender_domain
            || c.sender_thread != token.sender_thread
        {
            return Err(IpcError::StaleCompletion);
        }
        match c.state {
            CompletionSlotState::Terminal(out) => {
                c.retire_or_advance();
                Ok(out)
            }
            CompletionSlotState::InFlight => Err(IpcError::WouldBlock),
            CompletionSlotState::Empty | CompletionSlotState::Retired => {
                Err(IpcError::StaleCompletion)
            }
        }
    }

    /// Cancels an in-flight submission. Returns the unambiguous terminal outcome
    /// (if already `Completed`/`TimedOut`/`PeerLost`, returns that existing winner).
    pub fn cancel_submission(
        &self,
        domains: Option<&DomainManager>,
        coord: Option<&TransferCoordinator>,
        revocation: Option<&RevocationAuthority>,
        token: channel::CompletionToken,
    ) -> Result<CompletionOutcome, IpcError> {
        self.require_init()?;
        let slot = self.channel_slot(token.channel_slot)?;
        let mut tx_to_reclaim: Option<(TransferTxId, DomainId)> = None;
        let outcome = {
            let mut ch = slot.lock.try_lock()?;
            if ch.generation != token.channel_gen {
                return Err(IpcError::StaleChannel);
            }
            let dir = token.dir as usize;
            if dir >= 2 {
                return Err(IpcError::StaleCompletion);
            }
            let c_idx = token.comp_slot as usize;
            let c = ch.dirs[dir]
                .completions
                .get(c_idx)
                .ok_or(IpcError::StaleCompletion)?;
            if c.generation != token.comp_gen
                || c.sender_domain != token.sender_domain
                || c.sender_thread != token.sender_thread
            {
                return Err(IpcError::StaleCompletion);
            }
            match c.state {
                CompletionSlotState::Terminal(existing) => existing,
                CompletionSlotState::InFlight => {
                    if let Some(m_idx) = c.msg_slot {
                        let m_idx = m_idx as usize;
                        let m = ch.dirs[dir].messages[m_idx];
                        if let Some(tx) = m.tx_id {
                            let peer_dom =
                                ch.endpoints[EndpointSide::from_idx(dir).peer() as usize].domain_id;
                            tx_to_reclaim = Some((tx, peer_dom));
                        }
                        ch.dirs[dir].remove_from_fifo(m_idx as u16);
                        ch.dirs[dir].active_count = ch.dirs[dir].active_count.saturating_sub(1);
                        ch.dirs[dir].release_sender_quota(m.sender_thread);
                        ch.dirs[dir].messages[m_idx].clear_and_advance();
                    }
                    ch.dirs[dir].set_completion_terminal(
                        c_idx,
                        token.comp_gen,
                        CompletionOutcome::Cancelled,
                    );
                    CompletionOutcome::Cancelled
                }
                CompletionSlotState::Empty | CompletionSlotState::Retired => {
                    return Err(IpcError::StaleCompletion);
                }
            }
        };

        if let (Some((tx, peer_dom_id)), Some(doms), Some(c), Some(rev)) =
            (tx_to_reclaim, domains, coord, revocation)
            && let Ok(recv_auth) =
                doms.authority(ManagedDomainId::from_domain_id_for_ipc(peer_dom_id))
        {
            let _ = reclaim_abandoned_installed(c, recv_auth, rev, tx);
        }
        let dir = token.dir as usize;
        let _ = slot.waiters.writable[dir].wake_all();
        let _ = slot.waiters.completion[dir].wake_all();
        Ok(outcome)
    }

    /// Expires queued messages whose monotonic `deadline_ns <= now_ns` as `TimedOut`.
    pub fn expire_deadlines(
        &self,
        domains: Option<&DomainManager>,
        coord: Option<&TransferCoordinator>,
        revocation: Option<&RevocationAuthority>,
        channel_id: ChannelId,
        now_ns: u64,
    ) -> Result<usize, IpcError> {
        self.require_init()?;
        let slot = self.channel_slot(channel_id.slot_idx)?;
        let mut cleanup = PendingTxCleanup::new();
        let mut recv_doms = [DomainId(0); 2];
        let mut expired = 0usize;
        let mut expired_dirs = [false; 2];

        {
            let mut ch = slot.lock.try_lock()?;
            if ch.generation != channel_id.generation {
                return Err(IpcError::StaleChannel);
            }
            recv_doms[0] = ch.endpoints[1].domain_id;
            recv_doms[1] = ch.endpoints[0].domain_id;
            for dir in 0..2 {
                let mut idx = 0;
                while idx < ch.dirs[dir].fifo_len {
                    let m_idx = ch.dirs[dir].fifo_order[idx] as usize;
                    let m = ch.dirs[dir].messages[m_idx];
                    if let Some(dl) = m.deadline_ns
                        && now_ns >= dl
                    {
                        if let Some(tx) = m.tx_id {
                            cleanup.push(tx);
                        }
                        ch.dirs[dir].remove_from_fifo(m_idx as u16);
                        ch.dirs[dir].active_count = ch.dirs[dir].active_count.saturating_sub(1);
                        ch.dirs[dir].release_sender_quota(m.sender_thread);
                        ch.dirs[dir].messages[m_idx].clear_and_advance();
                        ch.dirs[dir].set_completion_terminal(
                            m.comp_slot as usize,
                            m.comp_gen,
                            CompletionOutcome::TimedOut,
                        );
                        expired += 1;
                        expired_dirs[dir] = true;
                        continue;
                    }
                    idx += 1;
                }
            }
        }

        if let (Some(doms), Some(c), Some(rev)) = (domains, coord, revocation) {
            for tx in cleanup.tx_ids[..cleanup.len].iter().flatten() {
                for dom_id in recv_doms {
                    if let Ok(auth) =
                        doms.authority(ManagedDomainId::from_domain_id_for_ipc(dom_id))
                    {
                        let _ = reclaim_abandoned_installed(c, auth, rev, *tx);
                    }
                }
            }
        }

        for (dir, did_expire) in expired_dirs.iter().enumerate() {
            if *did_expire {
                let _ = slot.waiters.writable[dir].wake_all();
                let _ = slot.waiters.completion[dir].wake_all();
            }
        }
        Ok(expired)
    }

    /// Registers a Thread on an Endpoint's WaitQueue preserving the WP-06/WP-08
    /// lost-wakeup handshake (`AC-04 §8`). Never holds `IPC_CHANNEL` while calling Scheduler.
    #[allow(clippy::too_many_arguments)]
    pub fn register_waiter(
        &self,
        threads: &ThreadManager,
        sched: &Scheduler,
        ep: EndpointId,
        condition: IpcWaitCondition,
        cookie: u64,
        deadline_ns: Option<u64>,
    ) -> Result<IpcWaitResult, IpcError> {
        self.require_init()?;
        let slot = self.channel_slot(ep.channel_slot)?;
        let wq = match condition {
            IpcWaitCondition::Readable => &slot.waiters.readable[ep.side.recv_dir()],
            IpcWaitCondition::Writable => &slot.waiters.writable[ep.side.send_dir()],
            IpcWaitCondition::Completion => &slot.waiters.completion[ep.side.send_dir()],
        };

        let tok = wq.register_waiter_with_deadline(deadline_ns)?;
        let satisfied = {
            let ch = match slot.lock.try_lock() {
                Ok(g) => g,
                Err(e) => {
                    let _ = wq.cancel(tok);
                    return Err(e.into());
                }
            };
            match ch.validate_endpoint(ep) {
                Ok(_) => match condition {
                    IpcWaitCondition::Readable => ch.dirs[ep.side.recv_dir()].has_visible_message(),
                    IpcWaitCondition::Writable => {
                        ch.dirs[ep.side.send_dir()].has_writable_capacity()
                    }
                    IpcWaitCondition::Completion => {
                        ch.dirs[ep.side.send_dir()].has_terminal_completion()
                    }
                },
                Err(IpcError::PeerLost | IpcError::EndpointClosed | IpcError::ChannelClosing) => {
                    true
                }
                Err(e) => {
                    drop(ch);
                    let _ = wq.cancel(tok);
                    return Err(e);
                }
            }
        };

        if satisfied {
            let _ = wq.cancel(tok);
            return Ok(IpcWaitResult::ConditionReady);
        }

        match sched.prepare_block_on_wait(threads, wq, tok, cookie)? {
            WaitBlockResult::SwitchRequired {
                prev_rsp_ptr,
                next_rsp,
            } => Ok(IpcWaitResult::Blocked {
                token: tok,
                prev_rsp_ptr,
                next_rsp,
            }),
            WaitBlockResult::Immediate(outcome) => Ok(IpcWaitResult::AlreadyWoken(outcome)),
        }
    }

    /// Closes an Endpoint idempotently, transitioning the Channel to `Closing` -> `Closed`
    /// (or `Quarantined` if transfer cleanup fails), resolving queued undelivered messages
    /// as `PeerLost`, and waking all waiters.
    pub fn close_endpoint(
        &self,
        domains: Option<&DomainManager>,
        coord: Option<&TransferCoordinator>,
        revocation: Option<&RevocationAuthority>,
        ep: EndpointId,
    ) -> Result<ChannelLifecycleState, IpcError> {
        self.require_init()?;
        let slot = self.channel_slot(ep.channel_slot)?;
        let mut cleanup = PendingTxCleanup::new();
        let mut recv_doms = [DomainId(0); 2];

        let early_state = {
            let mut ch = slot.lock.try_lock()?;
            if ch.generation != ep.channel_gen {
                return Err(IpcError::StaleChannel);
            }
            let side = ep.side as usize;
            if ch.endpoints[side].generation != ep.endpoint_gen
                || ch.endpoints[side].domain_id != ep.domain_id
            {
                return Err(IpcError::StaleEndpoint);
            }
            if matches!(
                ch.state,
                ChannelLifecycleState::Empty
                    | ChannelLifecycleState::Constructing
                    | ChannelLifecycleState::Retired
            ) {
                return Err(IpcError::StaleChannel);
            }
            recv_doms[0] = ch.endpoints[1].domain_id;
            recv_doms[1] = ch.endpoints[0].domain_id;
            ch.endpoints[side].state = EndpointLifecycleState::Closed;
            ch.state = ChannelLifecycleState::Closing;

            for d in &mut ch.dirs {
                for m_idx in 0..MAX_MESSAGES_PER_DIRECTION {
                    let m = d.messages[m_idx];
                    if m.state != MessageSlotState::Empty {
                        if let Some(tx) = m.tx_id {
                            cleanup.push(tx);
                        }
                        if m.state != MessageSlotState::Quarantined {
                            d.set_completion_terminal(
                                m.comp_slot as usize,
                                m.comp_gen,
                                CompletionOutcome::PeerLost,
                            );
                        }
                        d.release_sender_quota(m.sender_thread);
                        d.messages[m_idx].clear_and_advance();
                    }
                }
                d.fifo_len = 0;
                d.fifo_order = [0; MAX_MESSAGES_PER_DIRECTION];
                d.active_count = 0;
                for c in &mut d.completions {
                    if c.state == CompletionSlotState::InFlight {
                        c.state = CompletionSlotState::Terminal(CompletionOutcome::PeerLost);
                        c.msg_slot = None;
                    }
                }
            }
            ch.state
        };

        let _ = early_state;
        slot.waiters.wake_all_directions(None);

        let mut quarantined = false;
        if let (Some(doms), Some(c), Some(rev)) = (domains, coord, revocation) {
            for tx in cleanup.tx_ids[..cleanup.len].iter().flatten() {
                // Attempt receiver-side reclamation first, then quarantined/pre-commit recovery.
                let mut resolved = false;
                for dom_id in recv_doms {
                    if let Ok(auth) =
                        doms.authority(ManagedDomainId::from_domain_id_for_ipc(dom_id))
                        && reclaim_abandoned_installed(c, auth, rev, *tx).is_ok()
                    {
                        resolved = true;
                        break;
                    }
                }
                if !resolved && let Ok(q_info) = inspect_quarantined_transfer(c, *tx) {
                    let r_auth = doms
                        .authority(ManagedDomainId::from_domain_id_for_ipc(
                            q_info.receiver_domain,
                        ))
                        .ok();
                    if let Some(r) = r_auth
                        && recover_quarantined_transfer(c, r, rev, *tx).is_err()
                    {
                        quarantined = true;
                    }
                }
            }
        } else if cleanup.len > 0 {
            quarantined = true;
        }

        let mut ch = slot.lock.try_lock()?;
        if ch.generation == ep.channel_gen {
            ch.state = if quarantined {
                ChannelLifecycleState::Quarantined
            } else {
                ChannelLifecycleState::Closed
            };
            Ok(ch.state)
        } else {
            Err(IpcError::StaleChannel)
        }
    }

    /// Closes all Endpoints belonging to `dom` across all Channels without a global registry.
    pub fn close_domain_endpoints(
        &self,
        domains: Option<&DomainManager>,
        coord: Option<&TransferCoordinator>,
        revocation: Option<&RevocationAuthority>,
        dom: ManagedDomainId,
    ) -> Result<DomainIpcCloseReport, IpcError> {
        self.require_init()?;
        let dom_id = dom.domain_id();
        let mut report = DomainIpcCloseReport {
            closed_channels: 0,
            pending_quiescence: 0,
            quarantined_channels: 0,
        };

        for ch_idx in 0..MAX_CHANNELS {
            let mut matching = [None; 2];
            {
                let ch = self.channels[ch_idx].lock.try_lock()?;
                if matches!(
                    ch.state,
                    ChannelLifecycleState::Active
                        | ChannelLifecycleState::Closing
                        | ChannelLifecycleState::Closed
                        | ChannelLifecycleState::Quarantined
                ) {
                    for (side_idx, ep_meta) in ch.endpoints.iter().enumerate() {
                        if ep_meta.domain_id == dom_id
                            && matches!(
                                ep_meta.state,
                                EndpointLifecycleState::Active | EndpointLifecycleState::Closed
                            )
                        {
                            matching[side_idx] = Some(EndpointId {
                                channel_slot: ch_idx as u16,
                                channel_gen: ch.generation,
                                side: EndpointSide::from_idx(side_idx),
                                endpoint_gen: ep_meta.generation,
                                domain_id: dom_id,
                            });
                        }
                    }
                }
            }

            for ep in matching.into_iter().flatten() {
                match self.close_endpoint(domains, coord, revocation, ep)? {
                    ChannelLifecycleState::Closed => {
                        let ch_id = ep.channel_id();
                        if self.retire_closed_channel(ch_id).is_err() {
                            report.pending_quiescence += 1;
                        } else {
                            report.closed_channels += 1;
                        }
                    }
                    ChannelLifecycleState::Quarantined => {
                        report.quarantined_channels += 1;
                    }
                    _ => {
                        report.pending_quiescence += 1;
                    }
                }
            }
        }
        Ok(report)
    }

    /// Retires a `Closed` Channel slot for reuse ONLY after full quiescence:
    /// zero active/quarantined messages, zero unconsumed terminal completions,
    /// and zero active WaitQueue waiters across all 6 WaitQueues.
    pub fn retire_closed_channel(&self, id: ChannelId) -> Result<(), IpcError> {
        self.require_init()?;
        let slot = self.channel_slot(id.slot_idx)?;
        if !slot.waiters.all_quiescent()? {
            return Err(IpcError::QuiescencePending);
        }
        let mut ch = slot.lock.try_lock()?;
        if ch.generation != id.generation {
            return Err(IpcError::StaleChannel);
        }
        match ch.state {
            ChannelLifecycleState::Closed => {}
            ChannelLifecycleState::Quarantined => return Err(IpcError::ChannelQuarantined),
            ChannelLifecycleState::Active | ChannelLifecycleState::Closing => {
                return Err(IpcError::QuiescencePending);
            }
            ChannelLifecycleState::Empty
            | ChannelLifecycleState::Constructing
            | ChannelLifecycleState::Retired => return Err(IpcError::StaleChannel),
        }
        for d in &ch.dirs {
            if d.has_quarantined_or_active_messages() || d.has_terminal_completion() {
                return Err(IpcError::QuiescencePending);
            }
        }
        for ep_meta in &mut ch.endpoints {
            ep_meta.generation = ep_meta.generation.saturating_add(1);
            ep_meta.state = EndpointLifecycleState::Empty;
            ep_meta.domain_id = DomainId(0);
        }
        ch.state = match ch.generation.checked_add(1) {
            Some(next) => {
                ch.generation = next;
                ChannelLifecycleState::Empty
            }
            None => ChannelLifecycleState::Retired,
        };
        Ok(())
    }

    /// Inspects a Quarantined Channel and any retained transfer records.
    pub fn inspect_quarantine(&self, id: ChannelId) -> Result<ChannelQuarantineInfo, IpcError> {
        self.require_init()?;
        let slot = self.channel_slot(id.slot_idx)?;
        let ch = slot.lock.try_lock()?;
        if ch.generation != id.generation {
            return Err(IpcError::StaleChannel);
        }
        let mut info = ChannelQuarantineInfo {
            state: ch.state,
            quarantined_transfers: 0,
            tx_ids: [None; MAX_MESSAGES_PER_DIRECTION * 2],
        };
        for d in &ch.dirs {
            for m in &d.messages {
                if m.state == MessageSlotState::Quarantined
                    && let Some(tx) = m.tx_id
                    && info.quarantined_transfers < info.tx_ids.len()
                {
                    info.tx_ids[info.quarantined_transfers] = Some(tx);
                    info.quarantined_transfers += 1;
                }
            }
        }
        Ok(info)
    }

    /// Recovers quarantined transfer records on a `Quarantined` Channel and
    /// transitions it to `Closed` once all records resolve cleanly.
    pub fn recover_quarantined_channel(
        &self,
        coord: &TransferCoordinator,
        domains: &DomainManager,
        revocation: &RevocationAuthority,
        id: ChannelId,
    ) -> Result<ChannelLifecycleState, IpcError> {
        self.require_init()?;
        let info = self.inspect_quarantine(id)?;
        if info.state != ChannelLifecycleState::Quarantined {
            return Ok(info.state);
        }
        for tx in info.tx_ids[..info.quarantined_transfers].iter().flatten() {
            let q = inspect_quarantined_transfer(coord, *tx)?;
            let r_auth =
                domains.authority(ManagedDomainId::from_domain_id_for_ipc(q.receiver_domain))?;
            recover_quarantined_transfer(coord, r_auth, revocation, *tx)?;
        }
        let slot = self.channel_slot(id.slot_idx)?;
        let mut ch = slot.lock.try_lock()?;
        if ch.generation != id.generation {
            return Err(IpcError::StaleChannel);
        }
        for d in &mut ch.dirs {
            for m_idx in 0..MAX_MESSAGES_PER_DIRECTION {
                let m = d.messages[m_idx];
                if m.state == MessageSlotState::Quarantined {
                    d.release_sender_quota(m.sender_thread);
                    d.messages[m_idx].clear_and_advance();
                }
            }
            d.fifo_len = 0;
            d.active_count = 0;
        }
        ch.state = ChannelLifecycleState::Closed;
        Ok(ch.state)
    }
}

impl Default for IpcManager {
    fn default() -> Self {
        Self::new()
    }
}

/// Global address-stable IPC subsystem instance (`WP-09`).
pub static IPC_MANAGER: IpcManager = IpcManager::new();
