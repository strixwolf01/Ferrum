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

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crate::cap::handle::HandleSlotState;
use crate::cap::transfer::commit_transfer_with_hook;
use crate::cap::{
    CapError, CapScope, CapToken, DomainId, HandleToken, OperationLease, RIGHT_CONTROL,
    RIGHT_DERIVE, RIGHT_READ, RIGHT_USE, RIGHT_WRITE, ResourceEffectCommit, ResourceIdentity,
    ResourceKind, ResourceRights, RevocationAuthority, TransferCoordinator, TransferMode,
    TransferTxId, abort_transfer, acknowledge_transfer, complete_committed_transfer,
    reclaim_abandoned_installed, recover_quarantined_transfer, reserve_transfer_destination,
    reserve_transfer_source, sealed,
};
use crate::domain::{DomainError, DomainManager, ManagedDomainId};
use crate::init_state::INIT_STATE;
use crate::sched::{SchedError, Scheduler, WaitBlockResult};
use crate::sync::{LockRank, SyncError, TaskLock, WaitOutcome};
use crate::thread::{ThreadId, ThreadManager};

pub use channel::{
    ChannelId, ChannelLifecycleState, CompletionOutcome, CompletionSlotState, EndpointId,
    EndpointLifecycleState, EndpointSide, MAX_CHANNELS, MAX_COMPLETIONS_PER_DIRECTION,
    MAX_MESSAGES_PER_DIRECTION, MAX_OUTSTANDING_PER_SENDER, MAX_SENDERS_PER_DIRECTION,
    MessageSlotState, QueueReservationToken,
};
use channel::{
    ChannelSlot, EndpointMeta, MAX_PENDING_TRANSFER_RECORDS, PendingAckRecord, PendingReclaimRecord,
};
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
    PinAccountingViolation,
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
        plan: crate::sched::SwitchPlan,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PoppedMessage {
    delivered: DeliveredMessage,
    tx_id: Option<TransferTxId>,
}

type ReceiveEffectOutput = Result<Option<PoppedMessage>, IpcError>;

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
                // Preflight pending_acks capacity before popping a transfer-bearing head.
                if ch.dirs[dir].has_visible_message() {
                    let head_idx = ch.dirs[dir].fifo_order[0] as usize;
                    if ch.dirs[dir].messages[head_idx].tx_id.is_some()
                        && !ch.pending_acks.iter().any(|s| s.is_none())
                    {
                        return Err(IpcError::CapacityExceeded);
                    }
                }
                let Some((_slot_idx, popped)) = ch.dirs[dir].pop_oldest_visible() else {
                    return Ok(None);
                };
                if let Some(tx_id) = popped.tx_id {
                    ch.push_pending_ack(PendingAckRecord {
                        tx_id,
                        dir: dir as u8,
                        comp_slot: popped.comp_slot,
                        comp_gen: popped.comp_gen,
                    })?;
                }
                let delivered = DeliveredMessage {
                    header: popped.msg.header,
                    payload: popped.msg.payload,
                    payload_len: popped.msg.actual_len,
                    accepted_seq: popped.accepted_seq,
                    transferred_cap: popped.installed_cap,
                };
                Ok(Some(PoppedMessage {
                    delivered,
                    tx_id: popped.tx_id,
                }))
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

#[derive(Clone, Copy)]
enum LedgerContentionPoint {
    AfterInstall,
    OnPublish,
    OnPinRelease,
    OnCleanupReg,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RecoveryLedgerState {
    ActiveReserved,
    ActiveInstalled,
    CleanupPending,
    CleanupClaimed,
    PinReleasePending,
    PinReleaseClaimed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RecoveryLedgerEntry {
    state: RecoveryLedgerState,
    channel_slot: u16,
    channel_gen: u32,
    dir: u8,
    comp_slot: u16,
    comp_gen: u32,
    tx_id: TransferTxId,
    recv_domain_id: DomainId,
    owner_token: u64,
    requires_pending_reclaim: bool,
}

impl RecoveryLedgerEntry {
    fn matches_identity(&self, other: &Self) -> bool {
        self.channel_slot == other.channel_slot
            && self.channel_gen == other.channel_gen
            && self.dir == other.dir
            && self.comp_slot == other.comp_slot
            && self.comp_gen == other.comp_gen
            && self.tx_id == other.tx_id
            && self.recv_domain_id == other.recv_domain_id
    }

    fn as_pending_reclaim(&self) -> PendingReclaimRecord {
        PendingReclaimRecord {
            tx_id: self.tx_id,
            receiver_domain: self.recv_domain_id,
            dir: self.dir,
            comp_slot: self.comp_slot,
            comp_gen: self.comp_gen,
        }
    }
}

struct OwnerGuard<'a> {
    slot_owner: &'a AtomicU64,
    token: u64,
}

impl Drop for OwnerGuard<'_> {
    fn drop(&mut self) {
        // Generation-safe release: never clears a newer occupant's ownership token.
        let _ =
            self.slot_owner
                .compare_exchange(self.token, 0, Ordering::AcqRel, Ordering::Acquire);
    }
}

/// Address-stable bounded IPC subsystem manager (`MAX_CHANNELS = 16`).
///
/// Must reside at a stable address while Threads may block on its `WaitQueue`s;
/// runtime code uses [`IPC_MANAGER`].
pub struct IpcManager {
    initialized: AtomicBool,
    channels: [ChannelSlot; MAX_CHANNELS],
    recovery_ledger: TaskLock<[Option<RecoveryLedgerEntry>; MAX_PENDING_TRANSFER_RECORDS]>,
    owner_tokens: [AtomicU64; MAX_PENDING_TRANSFER_RECORDS],
    next_owner_token: AtomicU64,
    #[cfg(test)]
    force_reacquire_contention_once: AtomicBool,
    #[cfg(test)]
    force_ledger_contention_after_install_once: AtomicBool,
    #[cfg(test)]
    force_ledger_contention_on_publish_once: AtomicBool,
    #[cfg(test)]
    force_channel_contention_on_pin_release_once: AtomicBool,
    #[cfg(test)]
    force_ledger_contention_on_pin_release_once: AtomicBool,
    #[cfg(test)]
    force_channel_contention_on_cleanup_reg_once: AtomicBool,
    #[cfg(test)]
    force_ledger_contention_on_cleanup_reg_once: AtomicBool,
}

impl IpcManager {
    pub const fn new() -> Self {
        Self {
            initialized: AtomicBool::new(false),
            channels: [const { ChannelSlot::new() }; MAX_CHANNELS],
            recovery_ledger: TaskLock::new(
                LockRank::IPC_RECOVERY,
                [None; MAX_PENDING_TRANSFER_RECORDS],
            ),
            owner_tokens: [const { AtomicU64::new(0) }; MAX_PENDING_TRANSFER_RECORDS],
            next_owner_token: AtomicU64::new(1),
            #[cfg(test)]
            force_reacquire_contention_once: AtomicBool::new(false),
            #[cfg(test)]
            force_ledger_contention_after_install_once: AtomicBool::new(false),
            #[cfg(test)]
            force_ledger_contention_on_publish_once: AtomicBool::new(false),
            #[cfg(test)]
            force_channel_contention_on_pin_release_once: AtomicBool::new(false),
            #[cfg(test)]
            force_ledger_contention_on_pin_release_once: AtomicBool::new(false),
            #[cfg(test)]
            force_channel_contention_on_cleanup_reg_once: AtomicBool::new(false),
            #[cfg(test)]
            force_ledger_contention_on_cleanup_reg_once: AtomicBool::new(false),
        }
    }

    fn alloc_owner_token(&self) -> Result<u64, IpcError> {
        self.next_owner_token
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |cur| {
                cur.checked_add(1)
            })
            .map_err(|_| IpcError::ArithmeticOverflow)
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

        let Some(PoppedMessage { delivered, tx_id }) = popped else {
            return Ok(None);
        };
        if let Some(tx) = tx_id
            && acknowledge_transfer(coord, tx).is_ok()
            && let Ok(mut ch) = slot.lock.try_lock()
            && ch.generation == ep_auth.endpoint.channel_gen
        {
            ch.remove_pending_ack(tx);
        }
        let dir = ep_auth.endpoint.side.recv_dir();
        let _ = slot.waiters.writable[dir].wake_all();
        let _ = slot.waiters.completion[dir].wake_all();
        Ok(Some(delivered))
    }

    /// Idempotently retries any unacknowledged `TransferTxId` records retained
    /// on `id` after an earlier `acknowledge_transfer` failure, returning the
    /// number of still-pending acknowledgments.
    pub fn retry_pending_acks(
        &self,
        coord: &TransferCoordinator,
        id: ChannelId,
    ) -> Result<usize, IpcError> {
        self.require_init()?;
        let slot = self.channel_slot(id.slot_idx)?;
        let snapshot = {
            let ch = slot.lock.try_lock()?;
            if ch.generation != id.generation {
                return Err(IpcError::StaleChannel);
            }
            ch.pending_acks
        };
        let mut resolved = [None; MAX_PENDING_TRANSFER_RECORDS];
        for (i, rec) in snapshot.iter().enumerate() {
            if let Some(r) = rec
                && acknowledge_transfer(coord, r.tx_id).is_ok()
            {
                resolved[i] = Some(r.tx_id);
            }
        }
        let mut ch = slot.lock.try_lock()?;
        if ch.generation != id.generation {
            return Err(IpcError::StaleChannel);
        }
        for tx in resolved.into_iter().flatten() {
            ch.remove_pending_ack(tx);
        }
        Ok(ch.pending_acks.iter().flatten().count())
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

    /// Retries receiver installation for a `CommittedInstalling` transfer message,
    /// revalidating the complete Channel, Endpoint, Completion, MessageSlot, and
    /// `TransferTxId` identity after out-of-lock transfer completion.
    pub fn recover_transfer_install(
        &self,
        domains: &DomainManager,
        coord: &TransferCoordinator,
        revocation: &RevocationAuthority,
        token: channel::CompletionToken,
    ) -> Result<(), IpcError> {
        self.recover_transfer_install_inner(domains, coord, revocation, token, || {})
    }

    #[cfg(test)]
    pub(crate) fn recover_transfer_install_with_hook_for_test(
        &self,
        domains: &DomainManager,
        coord: &TransferCoordinator,
        revocation: &RevocationAuthority,
        token: channel::CompletionToken,
        after_complete_hook: impl FnOnce(),
    ) -> Result<(), IpcError> {
        self.recover_transfer_install_inner(domains, coord, revocation, token, after_complete_hook)
    }

    #[cfg(test)]
    pub(crate) fn replace_msg_tx_id_for_test(
        &self,
        token: channel::CompletionToken,
        new_tx: TransferTxId,
    ) {
        if let Ok(slot) = self.channel_slot(token.channel_slot)
            && let Ok(mut ch) = slot.lock.try_lock()
            && ch.generation == token.channel_gen
            && let Some(c) = ch.dirs[token.dir as usize]
                .completions
                .get(token.comp_slot as usize)
            && let Some(m_idx) = c.msg_slot
        {
            ch.dirs[token.dir as usize].messages[m_idx as usize].tx_id = Some(new_tx);
        }
    }

    fn recover_transfer_install_inner(
        &self,
        domains: &DomainManager,
        coord: &TransferCoordinator,
        revocation: &RevocationAuthority,
        token: channel::CompletionToken,
        after_complete_hook: impl FnOnce(),
    ) -> Result<(), IpcError> {
        self.require_init()?;
        let slot = self.channel_slot(token.channel_slot)?;
        let (tx_id, msg_slot, msg_gen, recv_domain_id, ledger_idx, owner_tok, expected_entry) = {
            let mut ch = slot.lock.try_lock()?;
            if ch.generation != token.channel_gen {
                return Err(IpcError::StaleChannel);
            }
            match ch.state {
                ChannelLifecycleState::Active => {}
                ChannelLifecycleState::Closing => return Err(IpcError::ChannelClosing),
                ChannelLifecycleState::Closed => return Err(IpcError::EndpointClosed),
                ChannelLifecycleState::Quarantined => return Err(IpcError::ChannelQuarantined),
                ChannelLifecycleState::Empty
                | ChannelLifecycleState::Constructing
                | ChannelLifecycleState::Retired => return Err(IpcError::StaleChannel),
            }
            let dir = token.dir as usize;
            if dir >= 2 {
                return Err(IpcError::StaleCompletion);
            }
            let peer_side = EndpointSide::from_idx(dir).peer() as usize;
            if ch.endpoints[dir].state != EndpointLifecycleState::Active {
                return Err(IpcError::EndpointClosed);
            }
            if ch.endpoints[peer_side].state != EndpointLifecycleState::Active {
                return Err(IpcError::PeerLost);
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
            if c.state != CompletionSlotState::InFlight {
                return Err(IpcError::AlreadyTerminal);
            }
            let Some(m_idx) = c.msg_slot else {
                return Err(IpcError::AlreadyTerminal);
            };
            let m = &ch.dirs[dir].messages[m_idx as usize];
            if m.state != MessageSlotState::CommittedInstalling {
                return Err(IpcError::AlreadyTerminal);
            }
            let tx = m.tx_id.ok_or(IpcError::NotFound)?;
            let m_gen = m.generation;
            let recv_dom_id = ch.endpoints[peer_side].domain_id;
            let next_pins = ch
                .active_recovery_count
                .checked_add(1)
                .ok_or(IpcError::CapacityExceeded)?;
            if !ch.pending_reclaims.iter().any(|s| s.is_none()) {
                return Err(IpcError::CapacityExceeded);
            }

            // Enforce at most one recovery ledger record per live TransferTxId under
            // `IPC_CHANNEL (52) -> IPC_RECOVERY (53)`.
            let mut ledger = self.recovery_ledger.try_lock()?;
            let mut candidate = RecoveryLedgerEntry {
                state: RecoveryLedgerState::ActiveReserved,
                channel_slot: token.channel_slot,
                channel_gen: token.channel_gen,
                dir: dir as u8,
                comp_slot: token.comp_slot,
                comp_gen: token.comp_gen,
                tx_id: tx,
                recv_domain_id: recv_dom_id,
                owner_token: 0,
                requires_pending_reclaim: false,
            };
            let (l_idx, owner_tok) = if let Some(existing_idx) =
                ledger.iter().position(|s| s.is_some_and(|e| e.tx_id == tx))
            {
                let existing = ledger[existing_idx].as_mut().unwrap();
                if !existing.matches_identity(&candidate) {
                    return Err(IpcError::StaleCompletion);
                }
                if self.owner_tokens[existing_idx].load(Ordering::Acquire) != 0 {
                    return Err(IpcError::Sync(SyncError::BusyOrRecursive));
                }
                match existing.state {
                    RecoveryLedgerState::ActiveReserved | RecoveryLedgerState::ActiveInstalled => {
                        let tok = self.alloc_owner_token()?;
                        existing.owner_token = tok;
                        self.owner_tokens[existing_idx].store(tok, Ordering::Release);
                        (existing_idx, tok)
                    }
                    RecoveryLedgerState::CleanupPending
                    | RecoveryLedgerState::CleanupClaimed
                    | RecoveryLedgerState::PinReleasePending
                    | RecoveryLedgerState::PinReleaseClaimed => {
                        return Err(IpcError::Sync(SyncError::BusyOrRecursive));
                    }
                }
            } else {
                let Some(free_idx) = (0..MAX_PENDING_TRANSFER_RECORDS).find(|&i| {
                    ledger[i].is_none() && self.owner_tokens[i].load(Ordering::Acquire) == 0
                }) else {
                    return Err(IpcError::CapacityExceeded);
                };
                let tok = self.alloc_owner_token()?;
                candidate.owner_token = tok;
                ledger[free_idx] = Some(candidate);
                self.owner_tokens[free_idx].store(tok, Ordering::Release);
                ch.active_recovery_count = next_pins;
                (free_idx, tok)
            };
            candidate.owner_token = owner_tok;
            (
                tx,
                m_idx as usize,
                m_gen,
                recv_dom_id,
                l_idx,
                owner_tok,
                candidate,
            )
        };
        let _owner_guard = OwnerGuard {
            slot_owner: &self.owner_tokens[ledger_idx],
            token: owner_tok,
        };

        let recv_dom = ManagedDomainId::from_domain_id_for_ipc(recv_domain_id);
        let receiver_auth = match domains.authority(recv_dom) {
            Ok(a) => a,
            Err(e) => {
                let _ = self.atomic_release_pin_and_clear_ledger(
                    slot,
                    &expected_entry,
                    ledger_idx,
                    owner_tok,
                    false,
                    RecoveryLedgerState::ActiveReserved,
                );
                return Err(e.into());
            }
        };
        let (handle, cap) = match complete_committed_transfer(coord, receiver_auth, tx_id) {
            Ok(pair) => pair,
            Err(e) => {
                let _ = self.atomic_release_pin_and_clear_ledger(
                    slot,
                    &expected_entry,
                    ledger_idx,
                    owner_tok,
                    false,
                    RecoveryLedgerState::ActiveReserved,
                );
                return Err(e.into());
            }
        };

        // Irreversible receiver installation succeeded: transition to ActiveInstalled
        // (owner_tokens[ledger_idx] remains owner_tok even if recovery_ledger is contended).
        if let Ok(mut ledger) = self.try_lock_recovery_ledger(LedgerContentionPoint::AfterInstall)
            && let Some(entry) = ledger[ledger_idx].as_mut()
            && entry.tx_id == tx_id
            && entry.owner_token == owner_tok
        {
            entry.state = RecoveryLedgerState::ActiveInstalled;
        }

        after_complete_hook();

        let dir = token.dir as usize;
        let peer_side = EndpointSide::from_idx(dir).peer() as usize;

        // Reacquire `IPC_CHANNEL` without `?` so contention NEVER orphans installed authority.
        #[cfg(test)]
        let injected_contention = self
            .force_reacquire_contention_once
            .swap(false, Ordering::AcqRel);
        #[cfg(not(test))]
        let injected_contention = false;
        let lock_res = if injected_contention {
            Err(SyncError::BusyOrRecursive)
        } else {
            slot.lock.try_lock()
        };
        let mut ch = match lock_res {
            Ok(g) => g,
            Err(sync_err) => {
                self.handle_contended_post_install(
                    slot,
                    coord,
                    receiver_auth,
                    revocation,
                    &expected_entry,
                    ledger_idx,
                    owner_tok,
                );
                return Err(IpcError::Sync(sync_err));
            }
        };

        let same_channel = ch.generation == token.channel_gen;
        let publish_check: Result<(), IpcError> = if !same_channel {
            Err(IpcError::StaleChannel)
        } else if ch.state != ChannelLifecycleState::Active {
            Err(match ch.state {
                ChannelLifecycleState::Closing => IpcError::ChannelClosing,
                ChannelLifecycleState::Closed => IpcError::EndpointClosed,
                ChannelLifecycleState::Quarantined => IpcError::ChannelQuarantined,
                _ => IpcError::StaleChannel,
            })
        } else if ch.endpoints[dir].state != EndpointLifecycleState::Active
            || ch.endpoints[dir].domain_id != token.sender_domain
        {
            Err(IpcError::EndpointClosed)
        } else if ch.endpoints[peer_side].state != EndpointLifecycleState::Active {
            Err(IpcError::PeerLost)
        } else if ch.endpoints[peer_side].domain_id != recv_domain_id {
            Err(IpcError::DomainMismatch)
        } else {
            let c_idx = token.comp_slot as usize;
            let comp_valid = ch.dirs[dir].completions.get(c_idx).is_some_and(|c| {
                c.generation == token.comp_gen
                    && c.sender_domain == token.sender_domain
                    && c.sender_thread == token.sender_thread
                    && c.state == CompletionSlotState::InFlight
                    && c.msg_slot == Some(msg_slot as u16)
            });
            let m = &ch.dirs[dir].messages[msg_slot];
            if !comp_valid
                || m.generation != msg_gen
                || m.state != MessageSlotState::CommittedInstalling
                || m.tx_id != Some(tx_id)
            {
                Err(IpcError::StaleCompletion)
            } else {
                Ok(())
            }
        };

        match publish_check {
            Ok(()) => {
                // Atomic publication under `IPC_CHANNEL (52) -> IPC_RECOVERY (53)`:
                // message becomes `Visible` ONLY if pin accounting & ledger retirement succeed.
                match self.try_lock_recovery_ledger(LedgerContentionPoint::OnPublish) {
                    Ok(mut ledger) => {
                        let ledger_valid = ledger[ledger_idx].is_some_and(|e| {
                            e.matches_identity(&expected_entry) && e.owner_token == owner_tok
                        }) && self.owner_tokens[ledger_idx]
                            .load(Ordering::Acquire)
                            == owner_tok;
                        let Some(next_pins) = ch.active_recovery_count.checked_sub(1) else {
                            ch.state = ChannelLifecycleState::Quarantined;
                            drop(ledger);
                            drop(ch);
                            self.relinquish_ledger_state(
                                ledger_idx,
                                owner_tok,
                                tx_id,
                                RecoveryLedgerState::CleanupPending,
                            );
                            return Err(IpcError::PinAccountingViolation);
                        };
                        if !ledger_valid {
                            drop(ledger);
                            drop(ch);
                            self.relinquish_ledger_state(
                                ledger_idx,
                                owner_tok,
                                tx_id,
                                RecoveryLedgerState::CleanupPending,
                            );
                            return Err(IpcError::PinAccountingViolation);
                        }
                        let m = &mut ch.dirs[dir].messages[msg_slot];
                        m.installed_cap = Some(TransferredCapability { handle, cap });
                        m.state = MessageSlotState::Visible;
                        ch.active_recovery_count = next_pins;
                        ledger[ledger_idx] = None;
                        let _ = self.owner_tokens[ledger_idx].compare_exchange(
                            owner_tok,
                            0,
                            Ordering::AcqRel,
                            Ordering::Acquire,
                        );
                        drop(ledger);
                        drop(ch);
                        let _ = slot.waiters.readable[dir].wake_all();
                        Ok(())
                    }
                    Err(sync_err) => {
                        drop(ch);
                        self.relinquish_ledger_state(
                            ledger_idx,
                            owner_tok,
                            tx_id,
                            RecoveryLedgerState::CleanupPending,
                        );
                        Err(IpcError::Sync(sync_err))
                    }
                }
            }
            Err(err) => {
                drop(ch);
                self.handle_invalid_post_install(
                    slot,
                    coord,
                    receiver_auth,
                    revocation,
                    token,
                    &expected_entry,
                    ledger_idx,
                    owner_tok,
                    same_channel,
                );
                Err(err)
            }
        }
    }

    fn try_lock_channel_pin_release<'a>(
        &self,
        slot: &'a ChannelSlot,
    ) -> Result<crate::sync::TaskLockGuard<'a, channel::ChannelInner>, SyncError> {
        #[cfg(test)]
        if self
            .force_channel_contention_on_pin_release_once
            .swap(false, Ordering::AcqRel)
        {
            return Err(SyncError::BusyOrRecursive);
        }
        slot.lock.try_lock()
    }

    fn try_lock_channel_cleanup_reg<'a>(
        &self,
        slot: &'a ChannelSlot,
    ) -> Result<crate::sync::TaskLockGuard<'a, channel::ChannelInner>, SyncError> {
        #[cfg(test)]
        if self
            .force_channel_contention_on_cleanup_reg_once
            .swap(false, Ordering::AcqRel)
        {
            return Err(SyncError::BusyOrRecursive);
        }
        slot.lock.try_lock()
    }

    fn try_lock_recovery_ledger(
        &self,
        point: LedgerContentionPoint,
    ) -> Result<
        crate::sync::TaskLockGuard<'_, [Option<RecoveryLedgerEntry>; MAX_PENDING_TRANSFER_RECORDS]>,
        SyncError,
    > {
        #[cfg(test)]
        {
            let contended = match point {
                LedgerContentionPoint::AfterInstall => self
                    .force_ledger_contention_after_install_once
                    .swap(false, Ordering::AcqRel),
                LedgerContentionPoint::OnPublish => self
                    .force_ledger_contention_on_publish_once
                    .swap(false, Ordering::AcqRel),
                LedgerContentionPoint::OnPinRelease => self
                    .force_ledger_contention_on_pin_release_once
                    .swap(false, Ordering::AcqRel),
                LedgerContentionPoint::OnCleanupReg => self
                    .force_ledger_contention_on_cleanup_reg_once
                    .swap(false, Ordering::AcqRel),
            };
            if contended {
                return Err(SyncError::BusyOrRecursive);
            }
        }
        #[cfg(not(test))]
        let _ = point;
        self.recovery_ledger.try_lock()
    }

    fn relinquish_ledger_state(
        &self,
        ledger_idx: usize,
        expected_owner_tok: u64,
        tx_id: TransferTxId,
        new_state: RecoveryLedgerState,
    ) {
        if let Ok(mut ledger) = self.recovery_ledger.try_lock()
            && let Some(entry) = ledger[ledger_idx].as_mut()
            && entry.tx_id == tx_id
            && entry.owner_token == expected_owner_tok
        {
            entry.state = new_state;
            entry.owner_token = 0;
        }
    }

    /// Atomically validates exact Channel + ledger + ownership + pin invariants and releases
    /// exactly one pin under `IPC_CHANNEL (52) -> IPC_RECOVERY (53)`. Never uses `saturating_sub`.
    fn atomic_release_pin_and_clear_ledger(
        &self,
        slot: &ChannelSlot,
        expected: &RecoveryLedgerEntry,
        ledger_idx: usize,
        expected_owner_tok: u64,
        remove_pending_reclaim: bool,
        fallback_state: RecoveryLedgerState,
    ) -> Result<(), IpcError> {
        let mut ch = match self.try_lock_channel_pin_release(slot) {
            Ok(g) => g,
            Err(sync_err) => {
                self.relinquish_ledger_state(
                    ledger_idx,
                    expected_owner_tok,
                    expected.tx_id,
                    fallback_state,
                );
                return Err(IpcError::Sync(sync_err));
            }
        };
        let mut ledger = match self.try_lock_recovery_ledger(LedgerContentionPoint::OnPinRelease) {
            Ok(g) => g,
            Err(sync_err) => {
                drop(ch);
                self.relinquish_ledger_state(
                    ledger_idx,
                    expected_owner_tok,
                    expected.tx_id,
                    fallback_state,
                );
                return Err(IpcError::Sync(sync_err));
            }
        };

        let Some(entry) = ledger[ledger_idx] else {
            return Err(IpcError::NotFound);
        };
        if !entry.matches_identity(expected)
            || entry.owner_token != expected_owner_tok
            || self.owner_tokens[ledger_idx].load(Ordering::Acquire) != expected_owner_tok
        {
            return Err(IpcError::StaleCompletion);
        }
        if ch.generation != entry.channel_gen {
            return Err(IpcError::StaleChannel);
        }
        let Some(next_pins) = ch.active_recovery_count.checked_sub(1) else {
            if !matches!(
                ch.state,
                ChannelLifecycleState::Empty | ChannelLifecycleState::Retired
            ) {
                ch.state = ChannelLifecycleState::Quarantined;
            }
            return Err(IpcError::PinAccountingViolation);
        };
        if remove_pending_reclaim
            && !ch.validate_and_remove_pending_reclaim(
                entry.as_pending_reclaim(),
                entry.requires_pending_reclaim,
            )
        {
            if !matches!(
                ch.state,
                ChannelLifecycleState::Empty | ChannelLifecycleState::Retired
            ) {
                ch.state = ChannelLifecycleState::Quarantined;
            }
            return Err(IpcError::PinAccountingViolation);
        }

        ch.active_recovery_count = next_pins;
        ledger[ledger_idx] = None;
        let _ = self.owner_tokens[ledger_idx].compare_exchange(
            expected_owner_tok,
            0,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
        Ok(())
    }

    fn resolve_installed_tx(
        coord: &TransferCoordinator,
        receiver_auth: &crate::cap::DomainAuthority,
        revocation: &RevocationAuthority,
        tx_id: TransferTxId,
    ) -> bool {
        match reclaim_abandoned_installed(coord, receiver_auth, revocation, tx_id) {
            Ok(()) => true,
            Err(CapError::TransferNotCommitted) => {
                recover_quarantined_transfer(coord, receiver_auth, revocation, tx_id).is_ok()
                    || !coord.is_tx_unresolved(tx_id)
            }
            Err(_) => !coord.is_tx_unresolved(tx_id),
        }
    }

    /// Idempotently registers `expected.as_pending_reclaim()` on `slot` and transitions the
    /// ledger entry to `CleanupPending { requires_pending_reclaim: true }` under `IPC_CHANNEL -> IPC_RECOVERY`.
    /// On contention or capacity exhaustion, rolls back any newly inserted record and preserves
    /// the caller's ledger entry and recovery pin.
    fn register_pending_reclaim_from_ledger(
        &self,
        slot: &ChannelSlot,
        expected: &RecoveryLedgerEntry,
        ledger_idx: usize,
        owner_tok: u64,
    ) -> Result<(), IpcError> {
        let mut ch = self.try_lock_channel_cleanup_reg(slot)?;
        if ch.generation != expected.channel_gen {
            return Err(IpcError::StaleChannel);
        }
        let inserted = ch.register_pending_reclaim_idempotent(expected.as_pending_reclaim())?;
        let mut ledger = match self.try_lock_recovery_ledger(LedgerContentionPoint::OnCleanupReg) {
            Ok(g) => g,
            Err(sync_err) => {
                if inserted {
                    ch.remove_pending_reclaim(expected.tx_id);
                }
                return Err(IpcError::Sync(sync_err));
            }
        };
        let Some(entry) = ledger[ledger_idx].as_mut() else {
            if inserted {
                ch.remove_pending_reclaim(expected.tx_id);
            }
            return Err(IpcError::NotFound);
        };
        if !entry.matches_identity(expected)
            || entry.owner_token != owner_tok
            || self.owner_tokens[ledger_idx].load(Ordering::Acquire) != owner_tok
        {
            if inserted {
                ch.remove_pending_reclaim(expected.tx_id);
            }
            return Err(IpcError::StaleCompletion);
        }
        entry.requires_pending_reclaim = true;
        entry.state = RecoveryLedgerState::CleanupPending;
        entry.owner_token = 0;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_contended_post_install(
        &self,
        slot: &ChannelSlot,
        coord: &TransferCoordinator,
        receiver_auth: &crate::cap::DomainAuthority,
        revocation: &RevocationAuthority,
        expected: &RecoveryLedgerEntry,
        ledger_idx: usize,
        owner_tok: u64,
    ) {
        if Self::resolve_installed_tx(coord, receiver_auth, revocation, expected.tx_id) {
            let _ = self.atomic_release_pin_and_clear_ledger(
                slot,
                expected,
                ledger_idx,
                owner_tok,
                false,
                RecoveryLedgerState::PinReleasePending,
            );
        } else if self
            .register_pending_reclaim_from_ledger(slot, expected, ledger_idx, owner_tok)
            .is_err()
        {
            self.relinquish_ledger_state(
                ledger_idx,
                owner_tok,
                expected.tx_id,
                RecoveryLedgerState::CleanupPending,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_invalid_post_install(
        &self,
        slot: &ChannelSlot,
        coord: &TransferCoordinator,
        receiver_auth: &crate::cap::DomainAuthority,
        revocation: &RevocationAuthority,
        token: channel::CompletionToken,
        expected: &RecoveryLedgerEntry,
        ledger_idx: usize,
        owner_tok: u64,
        same_channel: bool,
    ) {
        if Self::resolve_installed_tx(coord, receiver_auth, revocation, expected.tx_id) {
            let _ = self.atomic_release_pin_and_clear_ledger(
                slot,
                expected,
                ledger_idx,
                owner_tok,
                false,
                RecoveryLedgerState::PinReleasePending,
            );
            return;
        }

        // Unresolved: never restore moved sender authority and never attach to a replacement Channel.
        if same_channel
            && let Ok(mut ch) = slot.lock.try_lock()
            && ch.generation == token.channel_gen
        {
            let mut cleared = false;
            if let Ok(inserted) =
                ch.register_pending_reclaim_idempotent(expected.as_pending_reclaim())
            {
                if let Ok(mut ledger) = self.recovery_ledger.try_lock()
                    && ledger[ledger_idx]
                        .is_some_and(|e| e.matches_identity(expected) && e.owner_token == owner_tok)
                    && self.owner_tokens[ledger_idx].load(Ordering::Acquire) == owner_tok
                    && let Some(next_pins) = ch.active_recovery_count.checked_sub(1)
                {
                    ch.active_recovery_count = next_pins;
                    ledger[ledger_idx] = None;
                    let _ = self.owner_tokens[ledger_idx].compare_exchange(
                        owner_tok,
                        0,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    );
                    cleared = true;
                } else if inserted {
                    ch.remove_pending_reclaim(expected.tx_id);
                }
            }
            if matches!(
                ch.state,
                ChannelLifecycleState::Closing | ChannelLifecycleState::Closed
            ) {
                ch.state = ChannelLifecycleState::Quarantined;
            }
            drop(ch);
            if !cleared {
                self.relinquish_ledger_state(
                    ledger_idx,
                    owner_tok,
                    expected.tx_id,
                    RecoveryLedgerState::CleanupPending,
                );
            }
        } else {
            self.relinquish_ledger_state(
                ledger_idx,
                owner_tok,
                expected.tx_id,
                RecoveryLedgerState::CleanupPending,
            );
        }
    }

    /// Retries any durable `recovery_ledger` entries retained after lock contention
    /// or out-of-lock Channel lifecycle changes, returning remaining entry count.
    pub fn recover_ledger_entries(
        &self,
        domains: &DomainManager,
        coord: &TransferCoordinator,
        revocation: &RevocationAuthority,
    ) -> Result<usize, IpcError> {
        self.recover_ledger_entries_with_hook(domains, coord, revocation, || {})
    }

    #[cfg(test)]
    pub(crate) fn recover_ledger_entries_with_hook_for_test(
        &self,
        domains: &DomainManager,
        coord: &TransferCoordinator,
        revocation: &RevocationAuthority,
        after_claim_hook: impl FnOnce(),
    ) -> Result<usize, IpcError> {
        self.recover_ledger_entries_with_hook(domains, coord, revocation, after_claim_hook)
    }

    fn recover_ledger_entries_with_hook(
        &self,
        domains: &DomainManager,
        coord: &TransferCoordinator,
        revocation: &RevocationAuthority,
        after_claim_hook: impl FnOnce(),
    ) -> Result<usize, IpcError> {
        #[derive(Clone, Copy)]
        enum ClaimKind {
            Cleanup,
            PinRelease,
            InspectReserved,
        }

        self.require_init()?;
        let mut claimed: [Option<(RecoveryLedgerEntry, u64, ClaimKind)>;
            MAX_PENDING_TRANSFER_RECORDS] = [None; MAX_PENDING_TRANSFER_RECORDS];
        let mut claim_guards: [Option<OwnerGuard<'_>>; MAX_PENDING_TRANSFER_RECORDS] =
            [const { None }; MAX_PENDING_TRANSFER_RECORDS];

        {
            let mut ledger = self.recovery_ledger.try_lock()?;
            for idx in 0..MAX_PENDING_TRANSFER_RECORDS {
                if self.owner_tokens[idx].load(Ordering::Acquire) != 0 {
                    continue;
                }
                let Some(entry) = ledger[idx].as_mut() else {
                    continue;
                };
                let (claim_state, kind) = match entry.state {
                    RecoveryLedgerState::CleanupPending
                    | RecoveryLedgerState::ActiveInstalled
                    | RecoveryLedgerState::CleanupClaimed => {
                        (RecoveryLedgerState::CleanupClaimed, ClaimKind::Cleanup)
                    }
                    RecoveryLedgerState::PinReleasePending
                    | RecoveryLedgerState::PinReleaseClaimed => (
                        RecoveryLedgerState::PinReleaseClaimed,
                        ClaimKind::PinRelease,
                    ),
                    // Keep ActiveReserved intact until coordinator state is safely inspected.
                    RecoveryLedgerState::ActiveReserved => (
                        RecoveryLedgerState::ActiveReserved,
                        ClaimKind::InspectReserved,
                    ),
                };
                let tok = self.alloc_owner_token()?;
                entry.state = claim_state;
                entry.owner_token = tok;
                self.owner_tokens[idx].store(tok, Ordering::Release);
                claim_guards[idx] = Some(OwnerGuard {
                    slot_owner: &self.owner_tokens[idx],
                    token: tok,
                });
                claimed[idx] = Some((*entry, tok, kind));
            }
        }

        after_claim_hook();

        for (idx, item) in claimed.iter().enumerate() {
            let Some((mut entry, tok, kind)) = *item else {
                continue;
            };
            let run_cleanup = match kind {
                ClaimKind::Cleanup => true,
                ClaimKind::PinRelease => {
                    if let Ok(slot) = self.channel_slot(entry.channel_slot) {
                        let _ = self.atomic_release_pin_and_clear_ledger(
                            slot,
                            &entry,
                            idx,
                            tok,
                            true,
                            RecoveryLedgerState::PinReleasePending,
                        );
                    } else {
                        self.relinquish_ledger_state(
                            idx,
                            tok,
                            entry.tx_id,
                            RecoveryLedgerState::PinReleasePending,
                        );
                    }
                    false
                }
                ClaimKind::InspectReserved => match coord.tx_state_for_recovery(entry.tx_id) {
                    Ok(crate::cap::TransferTxState::Committed) => {
                        if let Ok(slot) = self.channel_slot(entry.channel_slot) {
                            let _ = self.atomic_release_pin_and_clear_ledger(
                                slot,
                                &entry,
                                idx,
                                tok,
                                true,
                                RecoveryLedgerState::PinReleasePending,
                            );
                        } else {
                            self.relinquish_ledger_state(
                                idx,
                                tok,
                                entry.tx_id,
                                RecoveryLedgerState::PinReleasePending,
                            );
                        }
                        false
                    }
                    Ok(
                        crate::cap::TransferTxState::InstalledPendingAcknowledgment
                        | crate::cap::TransferTxState::Quarantined,
                    ) => {
                        let transitioned = if let Ok(mut ledger) = self.recovery_ledger.try_lock()
                            && let Some(cur) = ledger[idx].as_mut()
                            && cur.matches_identity(&entry)
                            && cur.owner_token == tok
                        {
                            cur.state = RecoveryLedgerState::CleanupClaimed;
                            entry.state = RecoveryLedgerState::CleanupClaimed;
                            true
                        } else {
                            false
                        };
                        if !transitioned {
                            self.relinquish_ledger_state(
                                idx,
                                tok,
                                entry.tx_id,
                                RecoveryLedgerState::ActiveReserved,
                            );
                        }
                        transitioned
                    }
                    Err(CapError::SyncViolation(_)) => {
                        self.relinquish_ledger_state(
                            idx,
                            tok,
                            entry.tx_id,
                            RecoveryLedgerState::ActiveReserved,
                        );
                        false
                    }
                    Ok(_) | Err(_) => {
                        if let Ok(slot) = self.channel_slot(entry.channel_slot) {
                            let _ = self.atomic_release_pin_and_clear_ledger(
                                slot,
                                &entry,
                                idx,
                                tok,
                                true,
                                RecoveryLedgerState::PinReleasePending,
                            );
                        } else {
                            self.relinquish_ledger_state(
                                idx,
                                tok,
                                entry.tx_id,
                                RecoveryLedgerState::PinReleasePending,
                            );
                        }
                        false
                    }
                },
            };

            if run_cleanup {
                let recv_dom = ManagedDomainId::from_domain_id_for_ipc(entry.recv_domain_id);
                let mut tx_done = !coord.is_tx_unresolved(entry.tx_id);
                if !tx_done && let Ok(recv_auth) = domains.authority(recv_dom) {
                    tx_done = Self::resolve_installed_tx(coord, recv_auth, revocation, entry.tx_id);
                }
                if tx_done {
                    if let Ok(slot) = self.channel_slot(entry.channel_slot) {
                        let _ = self.atomic_release_pin_and_clear_ledger(
                            slot,
                            &entry,
                            idx,
                            tok,
                            true,
                            RecoveryLedgerState::PinReleasePending,
                        );
                    } else {
                        self.relinquish_ledger_state(
                            idx,
                            tok,
                            entry.tx_id,
                            RecoveryLedgerState::PinReleasePending,
                        );
                    }
                } else {
                    if let Ok(slot) = self.channel_slot(entry.channel_slot)
                        && let Ok(mut ch) = slot.lock.try_lock()
                        && ch.generation == entry.channel_gen
                        && matches!(
                            ch.state,
                            ChannelLifecycleState::Closing | ChannelLifecycleState::Closed
                        )
                    {
                        ch.state = ChannelLifecycleState::Quarantined;
                    }
                    self.relinquish_ledger_state(
                        idx,
                        tok,
                        entry.tx_id,
                        RecoveryLedgerState::CleanupPending,
                    );
                }
            }
        }

        drop(claim_guards);
        let ledger = self.recovery_ledger.try_lock()?;
        Ok(ledger.iter().flatten().count())
    }

    #[cfg(test)]
    pub(crate) fn fill_recovery_ledger_for_test(&self, _tx_id: TransferTxId, dom_id: DomainId) {
        if let Ok(mut ledger) = self.recovery_ledger.try_lock() {
            for (idx, slot) in ledger.iter_mut().enumerate() {
                if slot.is_none() && self.owner_tokens[idx].load(Ordering::Acquire) == 0 {
                    *slot = Some(RecoveryLedgerEntry {
                        state: RecoveryLedgerState::CleanupPending,
                        channel_slot: 0,
                        channel_gen: u32::MAX,
                        dir: 0,
                        comp_slot: 0,
                        comp_gen: 1,
                        tx_id: TransferTxId {
                            slot_idx: 100 + idx as u16,
                            generation: u32::MAX,
                        },
                        recv_domain_id: dom_id,
                        owner_token: 0,
                        requires_pending_reclaim: false,
                    });
                }
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn clear_recovery_ledger_for_test(&self) {
        if let Ok(mut ledger) = self.recovery_ledger.try_lock() {
            *ledger = [None; MAX_PENDING_TRANSFER_RECORDS];
            for tok in &self.owner_tokens {
                tok.store(0, Ordering::Release);
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn inject_reacquire_contention_once_for_test(&self) {
        self.force_reacquire_contention_once
            .store(true, Ordering::Release);
    }

    #[cfg(test)]
    pub(crate) fn inject_ledger_contention_after_install_once_for_test(&self) {
        self.force_ledger_contention_after_install_once
            .store(true, Ordering::Release);
    }

    #[cfg(test)]
    pub(crate) fn inject_ledger_contention_on_publish_once_for_test(&self) {
        self.force_ledger_contention_on_publish_once
            .store(true, Ordering::Release);
    }

    #[cfg(test)]
    pub(crate) fn inject_channel_contention_on_pin_release_once_for_test(&self) {
        self.force_channel_contention_on_pin_release_once
            .store(true, Ordering::Release);
    }

    #[cfg(test)]
    pub(crate) fn inject_ledger_contention_on_pin_release_once_for_test(&self) {
        self.force_ledger_contention_on_pin_release_once
            .store(true, Ordering::Release);
    }

    #[cfg(test)]
    pub(crate) fn inject_channel_contention_on_cleanup_reg_once_for_test(&self) {
        self.force_channel_contention_on_cleanup_reg_once
            .store(true, Ordering::Release);
    }

    #[cfg(test)]
    pub(crate) fn inject_ledger_contention_on_cleanup_reg_once_for_test(&self) {
        self.force_ledger_contention_on_cleanup_reg_once
            .store(true, Ordering::Release);
    }

    #[cfg(test)]
    pub(crate) fn register_pending_reclaim_for_test(
        &self,
        id: ChannelId,
        ledger_idx: usize,
    ) -> Result<(), IpcError> {
        let slot = self.channel_slot(id.slot_idx)?;
        let expected = self
            .recovery_ledger
            .try_lock()?
            .get(ledger_idx)
            .and_then(|s| *s)
            .ok_or(IpcError::NotFound)?;
        let tok = self.alloc_owner_token()?;
        {
            let mut ledger = self.recovery_ledger.try_lock()?;
            if let Some(e) = ledger[ledger_idx].as_mut() {
                e.owner_token = tok;
            }
            self.owner_tokens[ledger_idx].store(tok, Ordering::Release);
        }
        let _g = OwnerGuard {
            slot_owner: &self.owner_tokens[ledger_idx],
            token: tok,
        };
        let res = self.register_pending_reclaim_from_ledger(slot, &expected, ledger_idx, tok);
        if res.is_err() {
            self.relinquish_ledger_state(
                ledger_idx,
                tok,
                expected.tx_id,
                RecoveryLedgerState::CleanupPending,
            );
        }
        res
    }

    #[cfg(test)]
    pub(crate) fn set_requires_pending_reclaim_for_test(&self, idx: usize, required: bool) {
        if let Ok(mut ledger) = self.recovery_ledger.try_lock()
            && let Some(entry) = ledger[idx].as_mut()
        {
            entry.requires_pending_reclaim = required;
        }
    }

    #[cfg(test)]
    pub(crate) fn requires_pending_reclaim_for_test(&self, idx: usize) -> Option<bool> {
        self.recovery_ledger
            .try_lock()
            .ok()
            .and_then(|l| l.get(idx).and_then(|e| *e))
            .map(|e| e.requires_pending_reclaim)
    }

    #[cfg(test)]
    pub(crate) fn channel_pending_reclaim_count_for_test(&self, id: ChannelId) -> usize {
        self.channel_slot(id.slot_idx)
            .ok()
            .and_then(|s| s.lock.try_lock().ok())
            .filter(|ch| ch.generation == id.generation)
            .map(|ch| ch.pending_reclaims.iter().flatten().count())
            .unwrap_or(0)
    }

    #[cfg(test)]
    pub(crate) fn fill_pending_reclaims_for_test(&self, id: ChannelId, dom_id: DomainId) {
        if let Ok(slot) = self.channel_slot(id.slot_idx)
            && let Ok(mut ch) = slot.lock.try_lock()
            && ch.generation == id.generation
        {
            for idx in 0..MAX_PENDING_TRANSFER_RECORDS {
                let _ = ch.register_pending_reclaim_idempotent(PendingReclaimRecord {
                    tx_id: TransferTxId {
                        slot_idx: 200 + idx as u16,
                        generation: u32::MAX,
                    },
                    receiver_domain: dom_id,
                    dir: 0,
                    comp_slot: 0,
                    comp_gen: 1,
                });
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn clear_pending_reclaims_for_test(&self, id: ChannelId) {
        if let Ok(slot) = self.channel_slot(id.slot_idx)
            && let Ok(mut ch) = slot.lock.try_lock()
            && ch.generation == id.generation
        {
            ch.pending_reclaims = [None; MAX_PENDING_TRANSFER_RECORDS];
        }
    }

    #[cfg(test)]
    pub(crate) fn ledger_count_for_test(&self) -> usize {
        self.recovery_ledger
            .try_lock()
            .map(|l| l.iter().flatten().count())
            .unwrap_or(0)
    }

    #[cfg(test)]
    pub(crate) fn channel_recovery_pin_count_for_test(&self, id: ChannelId) -> usize {
        self.channel_slot(id.slot_idx)
            .ok()
            .and_then(|s| s.lock.try_lock().ok())
            .filter(|ch| ch.generation == id.generation)
            .map(|ch| ch.active_recovery_count as usize)
            .unwrap_or(0)
    }

    #[cfg(test)]
    pub(crate) fn owner_token_for_test(&self, idx: usize) -> u64 {
        self.owner_tokens[idx].load(Ordering::Acquire)
    }

    #[cfg(test)]
    pub(crate) fn drop_stale_owner_guard_for_test(&self, idx: usize, old_token: u64) {
        let guard = OwnerGuard {
            slot_owner: &self.owner_tokens[idx],
            token: old_token,
        };
        drop(guard);
    }

    #[cfg(test)]
    pub(crate) fn set_owner_token_raw_for_test(&self, idx: usize, token: u64) {
        self.owner_tokens[idx].store(token, Ordering::Release);
    }

    #[cfg(test)]
    pub(crate) fn set_channel_pin_count_for_test(&self, id: ChannelId, count: u16) {
        if let Ok(slot) = self.channel_slot(id.slot_idx)
            && let Ok(mut ch) = slot.lock.try_lock()
            && ch.generation == id.generation
        {
            ch.active_recovery_count = count;
        }
    }

    #[cfg(test)]
    pub(crate) fn corrupt_ledger_channel_gen_for_test(&self, idx: usize, new_gen: u32) {
        if let Ok(mut ledger) = self.recovery_ledger.try_lock()
            && let Some(entry) = ledger[idx].as_mut()
        {
            entry.channel_gen = new_gen;
        }
    }

    #[cfg(test)]
    pub(crate) fn force_pin_release_for_test(
        &self,
        id: ChannelId,
        ledger_idx: usize,
    ) -> Result<(), IpcError> {
        let slot = self.channel_slot(id.slot_idx)?;
        let expected = self
            .recovery_ledger
            .try_lock()?
            .get(ledger_idx)
            .and_then(|s| *s)
            .ok_or(IpcError::NotFound)?;
        let tok = self.alloc_owner_token()?;
        {
            let mut ledger = self.recovery_ledger.try_lock()?;
            if let Some(e) = ledger[ledger_idx].as_mut() {
                e.owner_token = tok;
            }
            self.owner_tokens[ledger_idx].store(tok, Ordering::Release);
        }
        let _g = OwnerGuard {
            slot_owner: &self.owner_tokens[ledger_idx],
            token: tok,
        };
        let res = self.atomic_release_pin_and_clear_ledger(
            slot,
            &expected,
            ledger_idx,
            tok,
            true,
            RecoveryLedgerState::PinReleasePending,
        );
        if res.is_err() {
            self.relinquish_ledger_state(
                ledger_idx,
                tok,
                expected.tx_id,
                RecoveryLedgerState::PinReleasePending,
            );
        }
        res
    }

    fn abort_reserved_queue_slot(&self, q_res: QueueReservationToken) {
        let mut wake_dir: Option<usize> = None;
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
                if ch.dirs[dir].has_visible_message() {
                    wake_dir = Some(dir);
                }
            }
        }
        if let Some(dir) = wake_dir
            && let Ok(slot) = self.channel_slot(q_res.channel_slot)
        {
            let _ = slot.waiters.readable[dir].wake_all();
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
        if ch.has_unresolved_completion_transfer(dir as u8, token.comp_slot, token.comp_gen) {
            return Err(IpcError::QuiescencePending);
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

    /// Resolves `pending_acks` and `pending_reclaims` on `slot` outside `IPC_CHANNEL`.
    /// Returns `Ok(true)` iff all pending transfer records were resolved and removed.
    fn resolve_pending_transfers(
        slot: &ChannelSlot,
        channel_gen: u32,
        domains: Option<&DomainManager>,
        coord: Option<&TransferCoordinator>,
        revocation: Option<&RevocationAuthority>,
    ) -> Result<bool, IpcError> {
        let (acks, reclaims) = {
            let ch = slot.lock.try_lock()?;
            if ch.generation != channel_gen {
                return Err(IpcError::StaleChannel);
            }
            (ch.pending_acks, ch.pending_reclaims)
        };

        let mut ack_done = [None; MAX_PENDING_TRANSFER_RECORDS];
        if let Some(c) = coord {
            for (i, rec) in acks.iter().enumerate() {
                if let Some(r) = rec
                    && acknowledge_transfer(c, r.tx_id).is_ok()
                {
                    ack_done[i] = Some(r.tx_id);
                }
            }
        }

        let mut reclaim_done = [None; MAX_PENDING_TRANSFER_RECORDS];
        if let (Some(doms), Some(c), Some(rev)) = (domains, coord, revocation) {
            for (i, rec) in reclaims.iter().enumerate() {
                let Some(r) = rec else {
                    continue;
                };
                let recv_dom = ManagedDomainId::from_domain_id_for_ipc(r.receiver_domain);
                let Ok(recv_auth) = doms.authority(recv_dom) else {
                    continue;
                };
                match reclaim_abandoned_installed(c, recv_auth, rev, r.tx_id) {
                    Ok(()) => {
                        reclaim_done[i] = Some(r.tx_id);
                    }
                    Err(CapError::TransferNotCommitted) => {
                        if recover_quarantined_transfer(c, recv_auth, rev, r.tx_id).is_ok()
                            || !c.is_tx_unresolved(r.tx_id)
                        {
                            reclaim_done[i] = Some(r.tx_id);
                        }
                    }
                    Err(_) => {
                        if !c.is_tx_unresolved(r.tx_id) {
                            reclaim_done[i] = Some(r.tx_id);
                        }
                    }
                }
            }
        }

        let mut ch = slot.lock.try_lock()?;
        if ch.generation != channel_gen {
            return Err(IpcError::StaleChannel);
        }
        for tx in ack_done.into_iter().flatten() {
            ch.remove_pending_ack(tx);
        }
        for tx in reclaim_done.into_iter().flatten() {
            ch.remove_pending_reclaim(tx);
        }
        Ok(!ch.has_pending_acks() && !ch.has_pending_reclaims())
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
        let mut had_tx = false;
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
                            ch.push_pending_reclaim(PendingReclaimRecord {
                                tx_id: tx,
                                receiver_domain: peer_dom,
                                dir: dir as u8,
                                comp_slot: m.comp_slot,
                                comp_gen: m.comp_gen,
                            })?;
                            had_tx = true;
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

        if had_tx {
            let _ = Self::resolve_pending_transfers(
                slot,
                token.channel_gen,
                domains,
                coord,
                revocation,
            );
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
        let mut had_tx = false;
        let mut expired = 0usize;
        let mut expired_dirs = [false; 2];

        {
            let mut ch = slot.lock.try_lock()?;
            if ch.generation != channel_id.generation {
                return Err(IpcError::StaleChannel);
            }
            let recv_doms = [ch.endpoints[1].domain_id, ch.endpoints[0].domain_id];
            for dir in 0..2 {
                let mut idx = 0;
                while idx < ch.dirs[dir].fifo_len {
                    let m_idx = ch.dirs[dir].fifo_order[idx] as usize;
                    let m = ch.dirs[dir].messages[m_idx];
                    if let Some(dl) = m.deadline_ns
                        && now_ns >= dl
                    {
                        if let Some(tx) = m.tx_id {
                            ch.push_pending_reclaim(PendingReclaimRecord {
                                tx_id: tx,
                                receiver_domain: recv_doms[dir],
                                dir: dir as u8,
                                comp_slot: m.comp_slot,
                                comp_gen: m.comp_gen,
                            })?;
                            had_tx = true;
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

        if had_tx {
            let _ = Self::resolve_pending_transfers(
                slot,
                channel_id.generation,
                domains,
                coord,
                revocation,
            );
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
                    wq.retire_unbound(tok)?;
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
                    wq.retire_unbound(tok)?;
                    return Err(e);
                }
            }
        };

        if satisfied {
            wq.retire_unbound(tok)?;
            return Ok(IpcWaitResult::ConditionReady);
        }

        match sched.prepare_block_on_wait(threads, wq, tok, cookie) {
            Ok(WaitBlockResult::SwitchRequired { plan }) => {
                Ok(IpcWaitResult::Blocked { token: tok, plan })
            }
            Ok(WaitBlockResult::Immediate(outcome)) => Ok(IpcWaitResult::AlreadyWoken(outcome)),
            Err(e) => {
                wq.retire_unbound(tok)?;
                Err(e.into())
            }
        }
    }

    /// Wakes any Scheduler-bound `Blocked` waiters on the Completion and Writable
    /// WaitQueues corresponding to `token` (and retires their WaitQueue slots safely).
    /// Attempts both queues even if the first fails, returning the first error observed.
    pub fn wake_completion_waiters(
        &self,
        token: crate::ipc::channel::CompletionToken,
        threads: &ThreadManager,
        sched: &Scheduler,
    ) -> Result<usize, IpcError> {
        self.require_init()?;
        let slot = self.channel_slot(token.channel_slot)?;
        let dir = token.dir as usize;
        if dir >= 2 {
            return Err(IpcError::StaleCompletion);
        }
        let mut woken = 0usize;
        let mut first_err: Option<IpcError> = None;
        for wq in [&slot.waiters.completion[dir], &slot.waiters.writable[dir]] {
            match sched.wake_all_waiters(threads, wq) {
                Ok(n) => woken += n,
                Err(e) if first_err.is_none() => first_err = Some(e.into()),
                Err(_) => {}
            }
        }
        if let Some(e) = first_err {
            Err(e)
        } else {
            Ok(woken)
        }
    }

    /// Wakes Scheduler-bound `Blocked` waiters on a Channel's Writable and Completion
    /// queues for the peer's receive direction (called after `receive` completes).
    /// Attempts both queues even if the first fails, returning the first error observed.
    pub fn wake_recv_completion_waiters(
        &self,
        ep: EndpointId,
        threads: &ThreadManager,
        sched: &Scheduler,
    ) -> Result<usize, IpcError> {
        self.require_init()?;
        let slot = self.channel_slot(ep.channel_slot)?;
        let dir = ep.side.recv_dir();
        let mut woken = 0usize;
        let mut first_err: Option<IpcError> = None;
        for wq in [&slot.waiters.completion[dir], &slot.waiters.writable[dir]] {
            match sched.wake_all_waiters(threads, wq) {
                Ok(n) => woken += n,
                Err(e) if first_err.is_none() => first_err = Some(e.into()),
                Err(_) => {}
            }
        }
        if let Some(e) = first_err {
            Err(e)
        } else {
            Ok(woken)
        }
    }

    /// Expires queued messages whose monotonic `deadline_ns <= now_ns` as `TimedOut`
    /// and unconditionally attempts Scheduler wakeup across `writable` and `completion`
    /// queues (so a retry after partial wakeup failure drains remaining waiters even
    /// when `expired == 0`). Returns the first Scheduler error observed without
    /// discarding terminal `TimedOut` state.
    #[allow(clippy::too_many_arguments)]
    pub fn expire_deadlines_waking(
        &self,
        domains: Option<&DomainManager>,
        coord: Option<&TransferCoordinator>,
        revocation: Option<&RevocationAuthority>,
        channel_id: ChannelId,
        now_ns: u64,
        threads: &ThreadManager,
        sched: &Scheduler,
    ) -> Result<usize, IpcError> {
        let expired = self.expire_deadlines(domains, coord, revocation, channel_id, now_ns)?;
        let slot = self.channel_slot(channel_id.slot_idx)?;
        let mut first_err: Option<IpcError> = None;
        for dir in 0..2 {
            for wq in [&slot.waiters.writable[dir], &slot.waiters.completion[dir]] {
                if let Err(e) = sched.wake_all_waiters(threads, wq)
                    && first_err.is_none()
                {
                    first_err = Some(e.into());
                }
            }
        }
        if let Some(e) = first_err {
            Err(e)
        } else {
            Ok(expired)
        }
    }

    /// Closes an Endpoint and wakes all Scheduler-bound `Blocked` waiters on every
    /// direction queue (`Readable`, `Writable`, `Completion`). Propagates the first
    /// Scheduler error observed without suppressing `channel_slot` errors or altering
    /// the already-committed Channel lifecycle state, making retries safe.
    pub fn close_endpoint_waking(
        &self,
        domains: Option<&DomainManager>,
        coord: Option<&TransferCoordinator>,
        revocation: Option<&RevocationAuthority>,
        ep: EndpointId,
        threads: &ThreadManager,
        sched: &Scheduler,
    ) -> Result<ChannelLifecycleState, IpcError> {
        let state = self.close_endpoint(domains, coord, revocation, ep)?;
        let slot = self.channel_slot(ep.channel_slot)?;
        let mut first_err: Option<IpcError> = None;
        for dir in 0..2 {
            for wq in [
                &slot.waiters.readable[dir],
                &slot.waiters.writable[dir],
                &slot.waiters.completion[dir],
            ] {
                if let Err(e) = sched.wake_all_waiters(threads, wq)
                    && first_err.is_none()
                {
                    first_err = Some(e.into());
                }
            }
        }
        if let Some(e) = first_err {
            Err(e)
        } else {
            Ok(state)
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

        {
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
            let recv_doms = [ch.endpoints[1].domain_id, ch.endpoints[0].domain_id];
            ch.endpoints[side].state = EndpointLifecycleState::Closed;
            ch.state = ChannelLifecycleState::Closing;

            for dir_idx in 0..2 {
                for m_idx in 0..MAX_MESSAGES_PER_DIRECTION {
                    let m = ch.dirs[dir_idx].messages[m_idx];
                    if m.state != MessageSlotState::Empty {
                        if let Some(tx) = m.tx_id {
                            ch.push_pending_reclaim(PendingReclaimRecord {
                                tx_id: tx,
                                receiver_domain: recv_doms[dir_idx],
                                dir: dir_idx as u8,
                                comp_slot: m.comp_slot,
                                comp_gen: m.comp_gen,
                            })?;
                        }
                        if m.state != MessageSlotState::Quarantined {
                            ch.dirs[dir_idx].set_completion_terminal(
                                m.comp_slot as usize,
                                m.comp_gen,
                                CompletionOutcome::PeerLost,
                            );
                        }
                        ch.dirs[dir_idx].release_sender_quota(m.sender_thread);
                        ch.dirs[dir_idx].messages[m_idx].clear_and_advance();
                    }
                }
                ch.dirs[dir_idx].fifo_len = 0;
                ch.dirs[dir_idx].fifo_order = [0; MAX_MESSAGES_PER_DIRECTION];
                ch.dirs[dir_idx].active_count = 0;
                for c in &mut ch.dirs[dir_idx].completions {
                    if c.state == CompletionSlotState::InFlight {
                        c.state = CompletionSlotState::Terminal(CompletionOutcome::PeerLost);
                        c.msg_slot = None;
                    }
                }
            }
        }

        slot.waiters.wake_all_directions(None);

        let all_resolved =
            Self::resolve_pending_transfers(slot, ep.channel_gen, domains, coord, revocation)?;

        let mut ch = slot.lock.try_lock()?;
        if ch.generation == ep.channel_gen {
            ch.state = if all_resolved {
                ChannelLifecycleState::Closed
            } else {
                ChannelLifecycleState::Quarantined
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
        if ch.active_recovery_count > 0 || ch.has_pending_acks() || ch.has_pending_reclaims() {
            return Err(IpcError::QuiescencePending);
        }
        if self
            .recovery_ledger
            .try_lock()?
            .iter()
            .flatten()
            .any(|e| e.channel_slot == id.slot_idx && e.channel_gen == id.generation)
        {
            return Err(IpcError::QuiescencePending);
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
        for rec in ch.pending_reclaims.iter().flatten() {
            if info.quarantined_transfers < info.tx_ids.len()
                && !info.tx_ids[..info.quarantined_transfers].contains(&Some(rec.tx_id))
            {
                info.tx_ids[info.quarantined_transfers] = Some(rec.tx_id);
                info.quarantined_transfers += 1;
            }
        }
        for rec in ch.pending_acks.iter().flatten() {
            if info.quarantined_transfers < info.tx_ids.len()
                && !info.tx_ids[..info.quarantined_transfers].contains(&Some(rec.tx_id))
            {
                info.tx_ids[info.quarantined_transfers] = Some(rec.tx_id);
                info.quarantined_transfers += 1;
            }
        }
        if let Ok(ledger) = self.recovery_ledger.try_lock() {
            for entry in ledger.iter().flatten() {
                if entry.channel_slot == id.slot_idx
                    && entry.channel_gen == id.generation
                    && info.quarantined_transfers < info.tx_ids.len()
                    && !info.tx_ids[..info.quarantined_transfers].contains(&Some(entry.tx_id))
                {
                    info.tx_ids[info.quarantined_transfers] = Some(entry.tx_id);
                    info.quarantined_transfers += 1;
                }
            }
        }
        Ok(info)
    }

    /// Recovers quarantined transfer records (including pending reclaims and pending acks)
    /// on a `Quarantined` Channel and transitions it to `Closed` only once all records resolve.
    pub fn recover_quarantined_channel(
        &self,
        coord: &TransferCoordinator,
        domains: &DomainManager,
        revocation: &RevocationAuthority,
        id: ChannelId,
    ) -> Result<ChannelLifecycleState, IpcError> {
        self.require_init()?;
        let _ = self.recover_ledger_entries(domains, coord, revocation)?;
        let slot = self.channel_slot(id.slot_idx)?;
        {
            let mut ch = slot.lock.try_lock()?;
            if ch.generation != id.generation {
                return Err(IpcError::StaleChannel);
            }
            if ch.state != ChannelLifecycleState::Quarantined {
                return Ok(ch.state);
            }
            let recv_doms = [ch.endpoints[1].domain_id, ch.endpoints[0].domain_id];
            for dir_idx in 0..2 {
                for m_idx in 0..MAX_MESSAGES_PER_DIRECTION {
                    let m = ch.dirs[dir_idx].messages[m_idx];
                    if m.state == MessageSlotState::Quarantined {
                        if let Some(tx) = m.tx_id {
                            ch.push_pending_reclaim(PendingReclaimRecord {
                                tx_id: tx,
                                receiver_domain: recv_doms[dir_idx],
                                dir: dir_idx as u8,
                                comp_slot: m.comp_slot,
                                comp_gen: m.comp_gen,
                            })?;
                        }
                        ch.dirs[dir_idx].release_sender_quota(m.sender_thread);
                        ch.dirs[dir_idx].messages[m_idx].clear_and_advance();
                    }
                }
                ch.dirs[dir_idx].fifo_len = 0;
                ch.dirs[dir_idx].fifo_order = [0; MAX_MESSAGES_PER_DIRECTION];
                ch.dirs[dir_idx].active_count = 0;
            }
        }

        let all_resolved = Self::resolve_pending_transfers(
            slot,
            id.generation,
            Some(domains),
            Some(coord),
            Some(revocation),
        )?;

        let mut ch = slot.lock.try_lock()?;
        if ch.generation != id.generation {
            return Err(IpcError::StaleChannel);
        }
        ch.state = if all_resolved {
            ChannelLifecycleState::Closed
        } else {
            ChannelLifecycleState::Quarantined
        };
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
