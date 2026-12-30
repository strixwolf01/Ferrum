// SPDX-License-Identifier: GPL-2.0-or-later

use std::boxed::Box;

use std::vec::Vec;

use crate::cap::{
    CapError, CapScope, RIGHT_DERIVE, RIGHT_READ, RIGHT_TRANSFER, RIGHT_USE, RIGHT_WRITE,
    ResourceAuditEffect, ResourceIdentity, ResourceKind, ResourceRights, RevocationAuthority,
    TransferCoordinator, TransferMode,
};
use crate::domain::{DomainError, DomainKind, DomainManager};
use crate::proc::{ProcessManager, ProcessState};
use crate::sched::Scheduler;
use crate::sync::{LockRank, SyncError, TaskLock, enter_hard_irq};
use crate::thread::{
    KernelStackDescriptor, ThreadAddressSpace, ThreadManager, ThreadPriority, ThreadState,
    host_dummy_trampoline,
};

use super::*;

fn boxed_stack() -> (Vec<u128>, KernelStackDescriptor) {
    // Moving a `Vec` keeps the heap allocation's backing tag intact under Stacked Borrows / Miri.
    let mut b = std::vec![0u128; 1024];
    let bot = b.as_mut_ptr() as usize;
    let top = bot + 16 * 1024;
    (
        b,
        KernelStackDescriptor {
            bottom: bot,
            top,
            backing: None,
        },
    )
}

fn dummy_entry(_arg: usize) -> i32 {
    0
}

type TestIpcEnv = (
    Box<RevocationAuthority>,
    Box<DomainManager>,
    Box<TransferCoordinator>,
    Box<ThreadManager>,
    Box<Scheduler>,
    Box<IpcManager>,
);

fn setup_ipc_env() -> TestIpcEnv {
    let rev = Box::new(RevocationAuthority::new());
    let domains = Box::new(DomainManager::new());
    let coord = Box::new(TransferCoordinator::new());
    let threads = Box::new(ThreadManager::new());
    let sched = Box::new(Scheduler::new());
    sched.init().unwrap();
    let ipc = Box::new(IpcManager::new());
    ipc.init().unwrap();
    (rev, domains, coord, threads, sched, ipc)
}

#[test]
fn wp09_channel_point_to_point_isolation_identity_and_stale_reuse() {
    let (rev, domains, coord, threads, _sched, ipc) = setup_ipc_env();
    let dom_a = domains.create_domain(DomainKind::User, None).unwrap();
    let dom_b = domains.create_domain(DomainKind::User, None).unwrap();
    let dom_c = domains.create_domain(DomainKind::User, None).unwrap();
    let kw_a = domains
        .create_domain(DomainKind::KernelWorker, None)
        .unwrap();
    let ta = threads
        .allocate_thread(&domains, kw_a, None, ThreadPriority::Normal)
        .unwrap();

    // Endpoint rights reject RIGHT_TRANSFER in first slice.
    assert_eq!(
        ResourceRights::new(ResourceKind::Endpoint, RIGHT_USE | RIGHT_TRANSFER),
        Err(CapError::UnsupportedRight)
    );

    let pair1 = ipc
        .create_channel_pair(&domains, &rev, dom_a, dom_b)
        .unwrap();
    let pair2 = ipc
        .create_channel_pair(&domains, &rev, dom_a, dom_c)
        .unwrap();
    assert_ne!(pair1.channel, pair2.channel);
    assert_ne!(
        pair1.ep_a.to_resource_identity(),
        pair2.ep_a.to_resource_identity()
    );

    // Domain mismatch rejected.
    let lease_a = domains.lookup_lease(dom_a, pair1.handle_a).unwrap();
    let bad_dom_auth = EndpointAuth {
        domain: dom_c,
        endpoint: pair1.ep_a,
        handle: pair1.handle_a,
        cap: pair1.cap_a,
        lease: &lease_a,
    };
    assert_eq!(
        ipc.send_async(
            &domains,
            &rev,
            &bad_dom_auth,
            ta,
            IpcMessage::from_slice(1, 0, 1, b"x").unwrap(),
            None
        ),
        Err(IpcError::DomainMismatch)
    );

    // Point-to-point isolation: message on pair1 does not appear on pair2.
    let auth_1a = EndpointAuth {
        domain: dom_a,
        endpoint: pair1.ep_a,
        handle: pair1.handle_a,
        cap: pair1.cap_a,
        lease: &lease_a,
    };
    let comp1 = ipc
        .send_async(
            &domains,
            &rev,
            &auth_1a,
            ta,
            IpcMessage::from_slice(1, 0, 10, b"p1").unwrap(),
            None,
        )
        .unwrap();
    let lease_2c = domains.lookup_lease(dom_c, pair2.handle_c_or_b()).unwrap();
    let auth_2c = EndpointAuth {
        domain: dom_c,
        endpoint: pair2.ep_b,
        handle: pair2.handle_b,
        cap: pair2.cap_b,
        lease: &lease_2c,
    };
    assert_eq!(ipc.receive(&domains, &rev, &coord, &auth_2c).unwrap(), None);

    // Close pair1, consume completion, retire slot, and reuse slot for pair3.
    let _ = ipc
        .close_endpoint(Some(&domains), Some(&coord), Some(&rev), pair1.ep_b)
        .unwrap();
    assert_eq!(
        ipc.consume_completion(comp1).unwrap(),
        CompletionOutcome::PeerLost
    );
    ipc.retire_closed_channel(pair1.channel).unwrap();
    assert_eq!(
        ipc.retire_closed_channel(pair1.channel),
        Err(IpcError::StaleChannel)
    );

    let pair3 = ipc
        .create_channel_pair(&domains, &rev, dom_a, dom_b)
        .unwrap();
    assert_eq!(pair3.channel.slot_idx(), pair1.channel.slot_idx());
    assert_ne!(pair3.channel.generation(), pair1.channel.generation());

    // Old Endpoint from pair1 cannot resolve to replacement pair3.
    assert_eq!(
        ipc.send_async(
            &domains,
            &rev,
            &auth_1a,
            ta,
            IpcMessage::from_slice(1, 0, 11, b"stale").unwrap(),
            None,
        ),
        Err(IpcError::StaleChannel)
    );

    domains.release_lease(&rev, dom_a, lease_a).unwrap();
    domains.release_lease(&rev, dom_c, lease_2c).unwrap();
}

trait PairExt {
    fn handle_c_or_b(&self) -> crate::cap::HandleToken;
}
impl PairExt for ChannelPair {
    fn handle_c_or_b(&self) -> crate::cap::HandleToken {
        self.handle_b
    }
}

#[test]
fn wp09_capability_protection_handle_without_cap_rights_scope_and_revocation_race() {
    let (rev, domains, coord, threads, _sched, ipc) = setup_ipc_env();
    let dom_a = domains.create_domain(DomainKind::User, None).unwrap();
    let dom_b = domains.create_domain(DomainKind::User, None).unwrap();
    let kw = domains
        .create_domain(DomainKind::KernelWorker, None)
        .unwrap();
    let ta = threads
        .allocate_thread(&domains, kw, None, ThreadPriority::Normal)
        .unwrap();

    let pair = ipc
        .create_channel_pair(&domains, &rev, dom_a, dom_b)
        .unwrap();

    // 1. Handle without Capability denied (AUTH-001).
    let bare_h = domains
        .authority(dom_a)
        .unwrap()
        .insert_unprivileged_handle(pair.ep_a.to_resource_identity())
        .unwrap();
    let bare_lease = domains.lookup_lease(dom_a, bare_h).unwrap();
    let bare_auth = EndpointAuth {
        domain: dom_a,
        endpoint: pair.ep_a,
        handle: bare_h,
        cap: pair.cap_a,
        lease: &bare_lease,
    };
    assert_eq!(
        ipc.send_async(
            &domains,
            &rev,
            &bare_auth,
            ta,
            IpcMessage::from_slice(1, 0, 1, b"x").unwrap(),
            None,
        ),
        Err(IpcError::InvalidRights)
    );
    domains.release_lease(&rev, dom_a, bare_lease).unwrap();

    // 2. Derived read-only Endpoint cap cannot send; derived write-only cannot receive.
    let ro_rights = ResourceRights::new(ResourceKind::Endpoint, RIGHT_USE | RIGHT_READ).unwrap();
    let (ro_h, ro_c) = domains
        .authority(dom_a)
        .unwrap()
        .derive_local(&rev, pair.handle_a, pair.cap_a, ro_rights, CapScope::Full)
        .unwrap();
    let ro_lease = domains.lookup_lease(dom_a, ro_h).unwrap();
    let ro_auth = EndpointAuth {
        domain: dom_a,
        endpoint: pair.ep_a,
        handle: ro_h,
        cap: ro_c,
        lease: &ro_lease,
    };
    assert_eq!(
        ipc.send_async(
            &domains,
            &rev,
            &ro_auth,
            ta,
            IpcMessage::from_slice(1, 0, 2, b"no").unwrap(),
            None,
        ),
        Err(IpcError::InvalidRights)
    );
    assert_eq!(ipc.receive(&domains, &rev, &coord, &ro_auth).unwrap(), None);

    // 3. Revocation racing with send/receive commit immediately invalidates derived cap.
    domains
        .authority(dom_a)
        .unwrap()
        .revoke_handle(&rev, pair.handle_a, pair.cap_a)
        .unwrap();
    assert_eq!(
        ipc.receive(&domains, &rev, &coord, &ro_auth),
        Err(IpcError::Capability(CapError::Revoked))
    );
    domains.release_lease(&rev, dom_a, ro_lease).unwrap();
}

#[test]
fn wp09_framing_validation_rejects_malformed_version_length_flags_and_payload() {
    let (rev, domains, _coord, threads, _sched, ipc) = setup_ipc_env();
    let dom_a = domains.create_domain(DomainKind::User, None).unwrap();
    let dom_b = domains.create_domain(DomainKind::User, None).unwrap();
    let kw = domains
        .create_domain(DomainKind::KernelWorker, None)
        .unwrap();
    let ta = threads
        .allocate_thread(&domains, kw, None, ThreadPriority::Normal)
        .unwrap();
    let pair = ipc
        .create_channel_pair(&domains, &rev, dom_a, dom_b)
        .unwrap();
    let lease_a = domains.lookup_lease(dom_a, pair.handle_a).unwrap();
    let auth_a = EndpointAuth {
        domain: dom_a,
        endpoint: pair.ep_a,
        handle: pair.handle_a,
        cap: pair.cap_a,
        lease: &lease_a,
    };

    // Unknown flags & oversized payload at construction.
    assert_eq!(
        IpcMessage::from_slice(1, 0x8000, 1, b"ok"),
        Err(FrameError::UnknownFlags)
    );
    let big = [0u8; MAX_INLINE_PAYLOAD + 1];
    assert_eq!(
        IpcMessage::from_slice(1, 0, 1, &big),
        Err(FrameError::PayloadTooLarge)
    );

    // Bad protocol, bad version, length mismatch, missing deadline with flag, HAS_CAP on send_async.
    let mut bad_proto = IpcMessage::from_slice(1, 0, 1, b"ab").unwrap();
    bad_proto.header.protocol_id = 0xDEAD_BEEF;
    assert_eq!(
        ipc.send_async(&domains, &rev, &auth_a, ta, bad_proto, None),
        Err(IpcError::InvalidMessage)
    );

    let mut bad_ver = IpcMessage::from_slice(1, 0, 1, b"ab").unwrap();
    bad_ver.header.version = 99;
    assert_eq!(
        ipc.send_async(&domains, &rev, &auth_a, ta, bad_ver, None),
        Err(IpcError::InvalidMessage)
    );

    let mut bad_len = IpcMessage::from_slice(1, 0, 1, b"ab").unwrap();
    bad_len.header.declared_len = 5;
    assert_eq!(
        ipc.send_async(&domains, &rev, &auth_a, ta, bad_len, None),
        Err(IpcError::InvalidMessage)
    );

    let dl_flag_msg = IpcMessage::from_slice(1, IPC_FLAG_HAS_DEADLINE, 1, b"ab").unwrap();
    assert_eq!(
        ipc.send_async(&domains, &rev, &auth_a, ta, dl_flag_msg, None),
        Err(IpcError::InvalidMessage)
    );

    let cap_flag_msg = IpcMessage::from_slice(1, IPC_FLAG_HAS_CAP, 1, b"ab").unwrap();
    assert_eq!(
        ipc.send_async(&domains, &rev, &auth_a, ta, cap_flag_msg, None),
        Err(IpcError::InvalidMessage)
    );

    domains.release_lease(&rev, dom_a, lease_a).unwrap();
}

#[test]
fn wp09_queue_saturation_sender_quota_fairness_and_fifo_sequence() {
    let (rev, domains, coord, threads, _sched, ipc) = setup_ipc_env();
    let dom_a = domains.create_domain(DomainKind::User, None).unwrap();
    let dom_b = domains.create_domain(DomainKind::User, None).unwrap();
    let kw = domains
        .create_domain(DomainKind::KernelWorker, None)
        .unwrap();
    let pair = ipc
        .create_channel_pair(&domains, &rev, dom_a, dom_b)
        .unwrap();
    let lease_a = domains.lookup_lease(dom_a, pair.handle_a).unwrap();
    let lease_b = domains.lookup_lease(dom_b, pair.handle_b).unwrap();
    let auth_a = EndpointAuth {
        domain: dom_a,
        endpoint: pair.ep_a,
        handle: pair.handle_a,
        cap: pair.cap_a,
        lease: &lease_a,
    };
    let auth_b = EndpointAuth {
        domain: dom_b,
        endpoint: pair.ep_b,
        handle: pair.handle_b,
        cap: pair.cap_b,
        lease: &lease_b,
    };

    let mut tids = [crate::thread::ThreadId {
        slot_idx: 0,
        generation: 0,
    }; 5];
    for t in &mut tids {
        *t = threads
            .allocate_thread(&domains, kw, None, ThreadPriority::Normal)
            .unwrap();
    }

    // 4 threads * 4 outstanding = 16 messages.
    let mut seq_expected = 1u64;
    for i in 0..MAX_OUTSTANDING_PER_SENDER {
        let m = IpcMessage::from_slice(1, 0, i as u64, &[0, i]).unwrap();
        ipc.send_async(&domains, &rev, &auth_a, tids[0], m, None)
            .unwrap();
    }
    // 5th from tids[0] while queue has < 16 -> SenderQuotaExceeded.
    assert_eq!(
        ipc.send_async(
            &domains,
            &rev,
            &auth_a,
            tids[0],
            IpcMessage::from_slice(1, 0, 99, b"q").unwrap(),
            None,
        ),
        Err(IpcError::SenderQuotaExceeded)
    );
    for (s, tid) in tids.iter().enumerate().take(4).skip(1) {
        for i in 0..MAX_OUTSTANDING_PER_SENDER {
            let m =
                IpcMessage::from_slice(1, 0, (s * 10 + i as usize) as u64, &[s as u8, i]).unwrap();
            ipc.send_async(&domains, &rev, &auth_a, *tid, m, None)
                .unwrap();
        }
    }

    // 5th thread when queue == 16 -> QueueFull.
    assert_eq!(
        ipc.send_async(
            &domains,
            &rev,
            &auth_a,
            tids[4],
            IpcMessage::from_slice(1, 0, 100, b"f").unwrap(),
            None,
        ),
        Err(IpcError::QueueFull)
    );

    // FIFO order by accepted_seq + quota release on dequeue.
    for _ in 0..MAX_MESSAGES_PER_DIRECTION {
        let d = ipc
            .receive(&domains, &rev, &coord, &auth_b)
            .unwrap()
            .unwrap();
        assert_eq!(d.accepted_seq, seq_expected);
        seq_expected += 1;
    }
    assert_eq!(ipc.receive(&domains, &rev, &coord, &auth_b).unwrap(), None);

    // tids[0] can send again after quota release.
    let c = ipc
        .send_async(
            &domains,
            &rev,
            &auth_a,
            tids[0],
            IpcMessage::from_slice(1, 0, 101, b"ok").unwrap(),
            None,
        )
        .unwrap();
    let _ = ipc
        .receive(&domains, &rev, &coord, &auth_b)
        .unwrap()
        .unwrap();
    assert_eq!(
        ipc.consume_completion(c).unwrap(),
        CompletionOutcome::Completed
    );

    domains.release_lease(&rev, dom_a, lease_a).unwrap();
    domains.release_lease(&rev, dom_b, lease_b).unwrap();
}

#[test]
fn wp09_completion_tokens_cancel_timeout_peer_loss_races_and_no_slot_reuse() {
    let (rev, domains, coord, threads, _sched, ipc) = setup_ipc_env();
    let dom_a = domains.create_domain(DomainKind::User, None).unwrap();
    let dom_b = domains.create_domain(DomainKind::User, None).unwrap();
    let kw = domains
        .create_domain(DomainKind::KernelWorker, None)
        .unwrap();
    let ta = threads
        .allocate_thread(&domains, kw, None, ThreadPriority::Normal)
        .unwrap();
    let pair = ipc
        .create_channel_pair(&domains, &rev, dom_a, dom_b)
        .unwrap();
    let lease_a = domains.lookup_lease(dom_a, pair.handle_a).unwrap();
    let lease_b = domains.lookup_lease(dom_b, pair.handle_b).unwrap();
    let auth_a = EndpointAuth {
        domain: dom_a,
        endpoint: pair.ep_a,
        handle: pair.handle_a,
        cap: pair.cap_a,
        lease: &lease_a,
    };
    let auth_b = EndpointAuth {
        domain: dom_b,
        endpoint: pair.ep_b,
        handle: pair.handle_b,
        cap: pair.cap_b,
        lease: &lease_b,
    };

    // 1. Delivered message stays Completed even after cancel_submission or peer loss.
    let c_done = ipc
        .send_async(
            &domains,
            &rev,
            &auth_a,
            ta,
            IpcMessage::from_slice(1, 0, 1, b"done").unwrap(),
            Some(100),
        )
        .unwrap();
    let _ = ipc
        .receive(&domains, &rev, &coord, &auth_b)
        .unwrap()
        .unwrap();
    assert_eq!(
        ipc.cancel_submission(Some(&domains), Some(&coord), Some(&rev), c_done)
            .unwrap(),
        CompletionOutcome::Completed
    );
    assert_eq!(
        ipc.expire_deadlines(Some(&domains), Some(&coord), Some(&rev), pair.channel, 999)
            .unwrap(),
        0
    );

    // 2. Timeout wins over later cancel_submission.
    let c_to = ipc
        .send_async(
            &domains,
            &rev,
            &auth_a,
            ta,
            IpcMessage::from_slice(1, 0, 2, b"to").unwrap(),
            Some(500),
        )
        .unwrap();
    assert_eq!(
        ipc.expire_deadlines(Some(&domains), Some(&coord), Some(&rev), pair.channel, 500)
            .unwrap(),
        1
    );
    assert_eq!(
        ipc.cancel_submission(Some(&domains), Some(&coord), Some(&rev), c_to)
            .unwrap(),
        CompletionOutcome::TimedOut
    );

    // 3. Cancel wins over later expire_deadlines.
    let c_can = ipc
        .send_async(
            &domains,
            &rev,
            &auth_a,
            ta,
            IpcMessage::from_slice(1, 0, 3, b"can").unwrap(),
            Some(600),
        )
        .unwrap();
    assert_eq!(
        ipc.cancel_submission(Some(&domains), Some(&coord), Some(&rev), c_can)
            .unwrap(),
        CompletionOutcome::Cancelled
    );
    assert_eq!(
        ipc.expire_deadlines(Some(&domains), Some(&coord), Some(&rev), pair.channel, 999)
            .unwrap(),
        0
    );

    // Unconsumed terminal completion blocks Channel retirement.
    let _ = ipc
        .close_endpoint(Some(&domains), Some(&coord), Some(&rev), pair.ep_b)
        .unwrap();
    assert_eq!(
        ipc.retire_closed_channel(pair.channel),
        Err(IpcError::QuiescencePending)
    );
    assert_eq!(
        ipc.consume_completion(c_done).unwrap(),
        CompletionOutcome::Completed
    );
    assert_eq!(
        ipc.consume_completion(c_to).unwrap(),
        CompletionOutcome::TimedOut
    );
    assert_eq!(
        ipc.consume_completion(c_can).unwrap(),
        CompletionOutcome::Cancelled
    );
    // Double consume rejected as StaleCompletion.
    assert_eq!(
        ipc.consume_completion(c_can),
        Err(IpcError::StaleCompletion)
    );
    ipc.retire_closed_channel(pair.channel).unwrap();

    domains.release_lease(&rev, dom_a, lease_a).unwrap();
    domains.release_lease(&rev, dom_b, lease_b).unwrap();
}

#[test]
fn wp09_wait_queue_lost_wakeup_races_and_quiescence_before_reuse() {
    let (rev, domains, coord, threads, sched, ipc) = setup_ipc_env();
    let dom_a = domains.create_domain(DomainKind::User, None).unwrap();
    let dom_b = domains.create_domain(DomainKind::User, None).unwrap();
    let kw = domains
        .create_domain(DomainKind::KernelWorker, None)
        .unwrap();
    let (_s, st) = boxed_stack();
    let tb = threads
        .allocate_thread(&domains, kw, None, ThreadPriority::Normal)
        .unwrap();
    threads
        .initialize_thread(
            tb,
            st,
            host_dummy_trampoline,
            dummy_entry,
            0,
            ThreadAddressSpace::KernelOnly,
        )
        .unwrap();
    threads.mark_ready(tb).unwrap();
    sched.enqueue_ready(&threads, tb).unwrap();
    assert_eq!(
        sched
            .step_dispatch_for_test(&threads, false, ThreadState::Ready)
            .unwrap(),
        Some(tb)
    );

    let pair = ipc
        .create_channel_pair(&domains, &rev, dom_a, dom_b)
        .unwrap();

    // Writable is already satisfied -> ConditionReady.
    assert_eq!(
        ipc.register_waiter(
            &threads,
            &sched,
            pair.ep_a,
            IpcWaitCondition::Writable,
            1,
            None
        )
        .unwrap(),
        IpcWaitResult::ConditionReady
    );

    // Readable is not satisfied -> Blocked.
    let w_res = ipc
        .register_waiter(
            &threads,
            &sched,
            pair.ep_b,
            IpcWaitCondition::Readable,
            2,
            None,
        )
        .unwrap();
    assert!(matches!(w_res, IpcWaitResult::Blocked { .. }));
    assert_eq!(threads.thread_state(tb).unwrap(), ThreadState::Blocked);

    // send_async_waking wakes tb -> Ready.
    let lease_a = domains.lookup_lease(dom_a, pair.handle_a).unwrap();
    let auth_a = EndpointAuth {
        domain: dom_a,
        endpoint: pair.ep_a,
        handle: pair.handle_a,
        cap: pair.cap_a,
        lease: &lease_a,
    };
    let c = ipc
        .send_async_waking(
            &domains,
            &rev,
            &auth_a,
            tb,
            IpcMessage::from_slice(1, 0, 1, b"wake").unwrap(),
            None,
            &threads,
            &sched,
        )
        .unwrap();
    assert_eq!(threads.thread_state(tb).unwrap(), ThreadState::Ready);

    // Close and consume completion -> retire succeeds.
    let _ = ipc
        .close_endpoint(Some(&domains), Some(&coord), Some(&rev), pair.ep_b)
        .unwrap();
    assert_eq!(
        ipc.consume_completion(c).unwrap(),
        CompletionOutcome::PeerLost
    );
    ipc.retire_closed_channel(pair.channel).unwrap();
    domains.release_lease(&rev, dom_a, lease_a).unwrap();
}

#[test]
fn wp09_capability_transfer_move_derive_fault_injection_and_quarantine_recovery() {
    let (rev, domains, coord, threads, _sched, ipc) = setup_ipc_env();
    let dom_a = domains.create_domain(DomainKind::User, None).unwrap();
    let dom_b = domains.create_domain(DomainKind::User, None).unwrap();
    let kw = domains
        .create_domain(DomainKind::KernelWorker, None)
        .unwrap();
    let ta = threads
        .allocate_thread(&domains, kw, None, ThreadPriority::Normal)
        .unwrap();
    let pair = ipc
        .create_channel_pair(&domains, &rev, dom_a, dom_b)
        .unwrap();
    let lease_a = domains.lookup_lease(dom_a, pair.handle_a).unwrap();
    let lease_b = domains.lookup_lease(dom_b, pair.handle_b).unwrap();
    let auth_a = EndpointAuth {
        domain: dom_a,
        endpoint: pair.ep_a,
        handle: pair.handle_a,
        cap: pair.cap_a,
        lease: &lease_a,
    };
    let auth_b = EndpointAuth {
        domain: dom_b,
        endpoint: pair.ep_b,
        handle: pair.handle_b,
        cap: pair.cap_b,
        lease: &lease_b,
    };

    let obj_res = ResourceIdentity::new(ResourceKind::MemoryObject, 0x1234, 1);
    let obj_rights = ResourceRights::new(
        ResourceKind::MemoryObject,
        RIGHT_READ | RIGHT_WRITE | RIGHT_TRANSFER | RIGHT_DERIVE,
    )
    .unwrap();
    let (src_h, src_c) = domains
        .grant_root(&rev, dom_a, obj_res, obj_rights, CapScope::Full)
        .unwrap();
    let src_l = domains.lookup_lease(dom_a, src_h).unwrap();

    // 1. Derive transfer: sender retains Handle, receiver gets receiver-local Handle+Cap.
    let c_drv = ipc
        .send_with_transfer(
            &domains,
            &rev,
            &coord,
            &auth_a,
            ta,
            dom_b,
            src_h,
            src_c,
            &src_l,
            TransferMode::Derive {
                rights: ResourceRights::new(ResourceKind::MemoryObject, RIGHT_READ).unwrap(),
                scope: CapScope::Full,
            },
            IpcMessage::from_slice(10, IPC_FLAG_HAS_CAP, 1, b"drv").unwrap(),
            None,
        )
        .unwrap();
    let d1 = ipc
        .receive(&domains, &rev, &coord, &auth_b)
        .unwrap()
        .unwrap();
    let xfer1 = d1.transferred_cap.unwrap();
    assert_ne!(xfer1.handle, src_h);
    let dst_l1 = domains.lookup_lease(dom_b, xfer1.handle).unwrap();
    let mut audit = ResourceAuditEffect;
    assert_eq!(
        domains
            .commit_effect(
                &rev,
                dom_b,
                xfer1.handle,
                xfer1.cap,
                &dst_l1,
                obj_res,
                ResourceRights::new(ResourceKind::MemoryObject, RIGHT_READ).unwrap(),
                &CapScope::Full,
                &mut audit,
            )
            .unwrap(),
        0x1234
    );
    domains.release_lease(&rev, dom_b, dst_l1).unwrap();
    assert_eq!(
        ipc.consume_completion(c_drv).unwrap(),
        CompletionOutcome::Completed
    );

    // 2. Post-commit install failure injection -> invisible until recover_transfer_install!
    coord.inject_post_commit_install_failure_once();
    let c_rec = ipc
        .send_with_transfer(
            &domains,
            &rev,
            &coord,
            &auth_a,
            ta,
            dom_b,
            src_h,
            src_c,
            &src_l,
            TransferMode::Derive {
                rights: ResourceRights::new(ResourceKind::MemoryObject, RIGHT_READ).unwrap(),
                scope: CapScope::Full,
            },
            IpcMessage::from_slice(11, IPC_FLAG_HAS_CAP, 2, b"rec").unwrap(),
            None,
        )
        .unwrap();
    // Invisible to receive() while CommittedInstalling!
    assert_eq!(ipc.receive(&domains, &rev, &coord, &auth_b).unwrap(), None);
    ipc.recover_transfer_install(&domains, &coord, &rev, c_rec)
        .unwrap();
    let d2 = ipc
        .receive(&domains, &rev, &coord, &auth_b)
        .unwrap()
        .unwrap();
    assert!(d2.transferred_cap.is_some());
    assert_eq!(
        ipc.consume_completion(c_rec).unwrap(),
        CompletionOutcome::Completed
    );

    // 3. Post-commit rollback failure injection -> Channel Quarantined + recovery!
    coord.inject_handle_commit_after_cap_failure_once();
    coord.inject_rollback_failure_once();
    assert_eq!(
        ipc.send_with_transfer(
            &domains,
            &rev,
            &coord,
            &auth_a,
            ta,
            dom_b,
            src_h,
            src_c,
            &src_l,
            TransferMode::Derive {
                rights: ResourceRights::new(ResourceKind::MemoryObject, RIGHT_READ).unwrap(),
                scope: CapScope::Full,
            },
            IpcMessage::from_slice(12, IPC_FLAG_HAS_CAP, 3, b"quar").unwrap(),
            None,
        ),
        Err(IpcError::Capability(CapError::ResourceQuarantined))
    );
    let q_info = ipc.inspect_quarantine(pair.channel).unwrap();
    assert_eq!(q_info.state, ChannelLifecycleState::Quarantined);
    assert_eq!(q_info.quarantined_transfers, 1);
    assert_eq!(
        ipc.recover_quarantined_channel(&coord, &domains, &rev, pair.channel)
            .unwrap(),
        ChannelLifecycleState::Closed
    );

    domains.release_lease(&rev, dom_a, src_l).unwrap();
    domains.release_lease(&rev, dom_a, lease_a).unwrap();
    domains.release_lease(&rev, dom_b, lease_b).unwrap();
}

#[test]
fn wp09_domain_and_process_teardown_with_active_channels_and_lock_ranks() {
    let (rev, domains, coord, threads, sched, ipc) = setup_ipc_env();
    let procs = Box::new(ProcessManager::new());

    let pid = procs.begin_create(500).unwrap();
    procs.initialize_process(pid).unwrap();
    let dom_a = domains.create_domain(DomainKind::User, None).unwrap();
    let dom_b = domains.create_domain(DomainKind::User, None).unwrap();
    procs.attach_domain(&domains, pid, dom_a).unwrap();

    let (_s, st) = boxed_stack();
    let t = threads
        .allocate_thread(
            &domains,
            dom_a,
            Some(pid.as_process_ref()),
            ThreadPriority::Normal,
        )
        .unwrap();
    threads
        .initialize_thread(
            t,
            st,
            host_dummy_trampoline,
            dummy_entry,
            0,
            ThreadAddressSpace::KernelOnly,
        )
        .unwrap();
    procs.attach_thread(&threads, pid, t).unwrap();
    procs
        .commit_process(&domains, &threads, &sched, pid)
        .unwrap();

    let pair = ipc
        .create_channel_pair(&domains, &rev, dom_a, dom_b)
        .unwrap();
    let lease_a = domains.lookup_lease(dom_a, pair.handle_a).unwrap();
    let auth_a = EndpointAuth {
        domain: dom_a,
        endpoint: pair.ep_a,
        handle: pair.handle_a,
        cap: pair.cap_a,
        lease: &lease_a,
    };
    let c_pending = ipc
        .send_async(
            &domains,
            &rev,
            &auth_a,
            t,
            IpcMessage::from_slice(1, 0, 77, b"bye").unwrap(),
            None,
        )
        .unwrap();
    domains.release_lease(&rev, dom_a, lease_a).unwrap();

    // First exit_process_with_ipc closes dom_a's Endpoint, resolves c_pending as PeerLost,
    // and keeps Process Exiting because c_pending is still unconsumed (pending_quiescence == 1).
    let st1 = procs
        .exit_process_with_ipc(&domains, &threads, &sched, &rev, &[], &ipc, &coord, pid, 7)
        .unwrap();
    assert_eq!(st1.state, ProcessState::Exiting);
    assert!(!st1.domains_reclaimed);
    assert_eq!(
        ipc.consume_completion(c_pending).unwrap(),
        CompletionOutcome::PeerLost
    );

    // Retry exit_process_with_ipc now retires Channel & Domain and completes Exited!
    let st2 = procs
        .exit_process_with_ipc(&domains, &threads, &sched, &rev, &[], &ipc, &coord, pid, 99)
        .unwrap();
    assert_eq!(st2.state, ProcessState::Exited);
    assert_eq!(st2.exit_code, Some(7));
    assert!(st2.domains_reclaimed);
    assert_eq!(domains.domain_state(dom_a), Err(DomainError::StaleDomain));

    // Debug lockdep: holding IPC_CHANNEL (52) and acquiring CAP_DOMAIN (40) fails with RankViolation!
    let ch_lock = TaskLock::new(LockRank::IPC_CHANNEL, ());
    let dom_lock = TaskLock::new(LockRank::CAP_DOMAIN, ());
    let _g = ch_lock.try_lock().unwrap();
    assert!(matches!(dom_lock.try_lock(), Err(SyncError::RankViolation)));
    drop(_g);

    // Hard IRQ context cannot acquire IPC_CHANNEL lock.
    let _irq = enter_hard_irq();
    assert!(matches!(
        ch_lock.try_lock(),
        Err(SyncError::ForbiddenInHardIrq)
    ));
}

#[test]
fn wp09_fifo_head_blocks_bypass_of_committed_installing_and_recovers_in_order() {
    let (rev, domains, coord, threads, sched, ipc) = setup_ipc_env();
    let dom_a = domains.create_domain(DomainKind::User, None).unwrap();
    let dom_b = domains.create_domain(DomainKind::User, None).unwrap();
    let kw = domains
        .create_domain(DomainKind::KernelWorker, None)
        .unwrap();
    let (_s, st) = boxed_stack();
    let tb = threads
        .allocate_thread(&domains, kw, None, ThreadPriority::Normal)
        .unwrap();
    threads
        .initialize_thread(
            tb,
            st,
            host_dummy_trampoline,
            dummy_entry,
            0,
            ThreadAddressSpace::KernelOnly,
        )
        .unwrap();
    threads.mark_ready(tb).unwrap();
    sched.enqueue_ready(&threads, tb).unwrap();
    assert_eq!(
        sched
            .step_dispatch_for_test(&threads, false, ThreadState::Ready)
            .unwrap(),
        Some(tb)
    );

    let pair = ipc
        .create_channel_pair(&domains, &rev, dom_a, dom_b)
        .unwrap();
    let lease_a = domains.lookup_lease(dom_a, pair.handle_a).unwrap();
    let lease_b = domains.lookup_lease(dom_b, pair.handle_b).unwrap();
    let auth_a = EndpointAuth {
        domain: dom_a,
        endpoint: pair.ep_a,
        handle: pair.handle_a,
        cap: pair.cap_a,
        lease: &lease_a,
    };
    let auth_b = EndpointAuth {
        domain: dom_b,
        endpoint: pair.ep_b,
        handle: pair.handle_b,
        cap: pair.cap_b,
        lease: &lease_b,
    };

    let obj_res = ResourceIdentity::new(ResourceKind::MemoryObject, 0x5555, 1);
    let obj_rights =
        ResourceRights::new(ResourceKind::MemoryObject, RIGHT_READ | RIGHT_TRANSFER).unwrap();
    let (src_h, src_c) = domains
        .grant_root(&rev, dom_a, obj_res, obj_rights, CapScope::Full)
        .unwrap();
    let src_l = domains.lookup_lease(dom_a, src_h).unwrap();

    // 1. CommittedInstalling head (seq 1) followed by Visible message (seq 2).
    coord.inject_post_commit_install_failure_once();
    let c1 = ipc
        .send_with_transfer(
            &domains,
            &rev,
            &coord,
            &auth_a,
            tb,
            dom_b,
            src_h,
            src_c,
            &src_l,
            TransferMode::Move,
            IpcMessage::from_slice(1, IPC_FLAG_HAS_CAP, 11, b"first").unwrap(),
            None,
        )
        .unwrap();
    let c2 = ipc
        .send_async(
            &domains,
            &rev,
            &auth_a,
            tb,
            IpcMessage::from_slice(1, 0, 22, b"second").unwrap(),
            None,
        )
        .unwrap();

    // Later Visible message MUST NOT bypass CommittedInstalling head!
    assert_eq!(ipc.receive(&domains, &rev, &coord, &auth_b).unwrap(), None);
    // Readable readiness agrees with FIFO head semantics -> Blocked (not ConditionReady).
    let w_res = ipc
        .register_waiter(
            &threads,
            &sched,
            pair.ep_b,
            IpcWaitCondition::Readable,
            1,
            None,
        )
        .unwrap();
    assert!(matches!(w_res, IpcWaitResult::Blocked { .. }));

    // 2. Recover installation -> seq 1 becomes Visible at head and delivers BEFORE seq 2.
    ipc.recover_transfer_install(&domains, &coord, &rev, c1)
        .unwrap();
    let d1 = ipc
        .receive(&domains, &rev, &coord, &auth_b)
        .unwrap()
        .unwrap();
    assert_eq!(d1.payload_bytes(), b"first");
    assert_eq!(d1.accepted_seq, 1);
    assert!(d1.transferred_cap.is_some());

    let d2 = ipc
        .receive(&domains, &rev, &coord, &auth_b)
        .unwrap()
        .unwrap();
    assert_eq!(d2.payload_bytes(), b"second");
    assert_eq!(d2.accepted_seq, 2);
    assert!(d2.transferred_cap.is_none());

    // 3. Pre-commit reservation failure (e.g., bare unprivileged handle) aborts cleanly
    //    without blocking subsequent FIFO progress.
    let bare_h = domains
        .authority(dom_a)
        .unwrap()
        .insert_unprivileged_handle(obj_res)
        .unwrap();
    let bare_l = domains.lookup_lease(dom_a, bare_h).unwrap();
    assert_eq!(
        ipc.send_with_transfer(
            &domains,
            &rev,
            &coord,
            &auth_a,
            tb,
            dom_b,
            bare_h,
            src_c,
            &bare_l,
            TransferMode::Move,
            IpcMessage::from_slice(1, IPC_FLAG_HAS_CAP, 33, b"abort").unwrap(),
            None,
        ),
        Err(IpcError::InvalidRights)
    );
    let c3 = ipc
        .send_async(
            &domains,
            &rev,
            &auth_a,
            tb,
            IpcMessage::from_slice(1, 0, 44, b"after-abort").unwrap(),
            None,
        )
        .unwrap();
    let d3 = ipc
        .receive(&domains, &rev, &coord, &auth_b)
        .unwrap()
        .unwrap();
    assert_eq!(d3.payload_bytes(), b"after-abort");

    assert_eq!(
        ipc.consume_completion(c1).unwrap(),
        CompletionOutcome::Completed
    );
    assert_eq!(
        ipc.consume_completion(c2).unwrap(),
        CompletionOutcome::Completed
    );
    assert_eq!(
        ipc.consume_completion(c3).unwrap(),
        CompletionOutcome::Completed
    );
    domains.release_lease(&rev, dom_a, bare_l).unwrap();
    let _ = domains.release_lease(&rev, dom_a, src_l);
    domains.release_lease(&rev, dom_a, lease_a).unwrap();
    domains.release_lease(&rev, dom_b, lease_b).unwrap();
}

#[test]
fn wp09_ack_failure_retains_tx_and_retries_idempotently() {
    let (rev, domains, coord, threads, _sched, ipc) = setup_ipc_env();
    let dom_a = domains.create_domain(DomainKind::User, None).unwrap();
    let dom_b = domains.create_domain(DomainKind::User, None).unwrap();
    let kw = domains
        .create_domain(DomainKind::KernelWorker, None)
        .unwrap();
    let ta = threads
        .allocate_thread(&domains, kw, None, ThreadPriority::Normal)
        .unwrap();
    let pair = ipc
        .create_channel_pair(&domains, &rev, dom_a, dom_b)
        .unwrap();
    let lease_a = domains.lookup_lease(dom_a, pair.handle_a).unwrap();
    let lease_b = domains.lookup_lease(dom_b, pair.handle_b).unwrap();
    let auth_a = EndpointAuth {
        domain: dom_a,
        endpoint: pair.ep_a,
        handle: pair.handle_a,
        cap: pair.cap_a,
        lease: &lease_a,
    };
    let auth_b = EndpointAuth {
        domain: dom_b,
        endpoint: pair.ep_b,
        handle: pair.handle_b,
        cap: pair.cap_b,
        lease: &lease_b,
    };

    let obj_res = ResourceIdentity::new(ResourceKind::MemoryObject, 0x7777, 1);
    let obj_rights =
        ResourceRights::new(ResourceKind::MemoryObject, RIGHT_READ | RIGHT_TRANSFER).unwrap();
    let (src_h, src_c) = domains
        .grant_root(&rev, dom_a, obj_res, obj_rights, CapScope::Full)
        .unwrap();
    let src_l = domains.lookup_lease(dom_a, src_h).unwrap();

    let c_tx = ipc
        .send_with_transfer(
            &domains,
            &rev,
            &coord,
            &auth_a,
            ta,
            dom_b,
            src_h,
            src_c,
            &src_l,
            TransferMode::Move,
            IpcMessage::from_slice(2, IPC_FLAG_HAS_CAP, 7, b"ack-fail").unwrap(),
            None,
        )
        .unwrap();

    // Inject acknowledge_transfer failure during receive!
    coord.inject_ack_failure_once();
    let deliv = ipc
        .receive(&domains, &rev, &coord, &auth_b)
        .unwrap()
        .unwrap();
    let xfer = deliv.transferred_cap.unwrap();
    // Receiver's installed authority is valid and usable!
    let dst_l = domains.lookup_lease(dom_b, xfer.handle).unwrap();
    let mut audit = ResourceAuditEffect;
    assert_eq!(
        domains
            .commit_effect(
                &rev,
                dom_b,
                xfer.handle,
                xfer.cap,
                &dst_l,
                obj_res,
                ResourceRights::new(ResourceKind::MemoryObject, RIGHT_READ).unwrap(),
                &CapScope::Full,
                &mut audit,
            )
            .unwrap(),
        0x7777
    );
    domains.release_lease(&rev, dom_b, dst_l).unwrap();

    // Pending ack is retained: completion token cannot be consumed/reused, and quarantine inspection sees it!
    assert_eq!(
        ipc.consume_completion(c_tx),
        Err(IpcError::QuiescencePending)
    );
    let q_info = ipc.inspect_quarantine(pair.channel).unwrap();
    assert_eq!(q_info.quarantined_transfers, 1);
    let retained_tx = q_info.tx_ids[0].unwrap();

    // Retry acknowledgment succeeds and retires TransferCoordinator record; second retry is idempotent.
    assert_eq!(ipc.retry_pending_acks(&coord, pair.channel).unwrap(), 0);
    assert_eq!(ipc.retry_pending_acks(&coord, pair.channel).unwrap(), 0);
    // Stale/already-acknowledged tx cannot acknowledge a newer generation slot.
    let mut forged_tx = retained_tx;
    forged_tx.generation += 1;
    assert_eq!(
        crate::cap::acknowledge_transfer(&coord, forged_tx),
        Err(CapError::InvalidHandle)
    );

    // Now completion token can be consumed and Channel closed/retired.
    assert_eq!(
        ipc.consume_completion(c_tx).unwrap(),
        CompletionOutcome::Completed
    );
    let _ = domains.release_lease(&rev, dom_a, src_l);
    domains.release_lease(&rev, dom_a, lease_a).unwrap();
    domains.release_lease(&rev, dom_b, lease_b).unwrap();
}

#[test]
fn wp09_active_receiver_lease_prevents_unsafe_reclaim_on_cancel_expire_and_close() {
    let (rev, domains, coord, threads, _sched, ipc) = setup_ipc_env();
    let dom_a = domains.create_domain(DomainKind::User, None).unwrap();
    let dom_b = domains.create_domain(DomainKind::User, None).unwrap();
    let kw = domains
        .create_domain(DomainKind::KernelWorker, None)
        .unwrap();
    let ta = threads
        .allocate_thread(&domains, kw, None, ThreadPriority::Normal)
        .unwrap();
    let pair = ipc
        .create_channel_pair(&domains, &rev, dom_a, dom_b)
        .unwrap();
    let lease_a = domains.lookup_lease(dom_a, pair.handle_a).unwrap();
    let auth_a = EndpointAuth {
        domain: dom_a,
        endpoint: pair.ep_a,
        handle: pair.handle_a,
        cap: pair.cap_a,
        lease: &lease_a,
    };

    let obj_res = ResourceIdentity::new(ResourceKind::MemoryObject, 0x8888, 1);
    let obj_rights = ResourceRights::new(
        ResourceKind::MemoryObject,
        RIGHT_READ | RIGHT_TRANSFER | RIGHT_DERIVE,
    )
    .unwrap();
    let (src_h, src_c) = domains
        .grant_root(&rev, dom_a, obj_res, obj_rights, CapScope::Full)
        .unwrap();
    let src_l = domains.lookup_lease(dom_a, src_h).unwrap();

    // 1. Cancel with active receiver lease: retains tx_id, blocks completion reuse, forces Quarantine on close.
    let c_can = ipc
        .send_with_transfer(
            &domains,
            &rev,
            &coord,
            &auth_a,
            ta,
            dom_b,
            src_h,
            src_c,
            &src_l,
            TransferMode::Derive {
                rights: ResourceRights::new(ResourceKind::MemoryObject, RIGHT_READ).unwrap(),
                scope: CapScope::Full,
            },
            IpcMessage::from_slice(3, IPC_FLAG_HAS_CAP, 1, b"can").unwrap(),
            None,
        )
        .unwrap();
    let q_can = ipc.inspect_quarantine(pair.channel);
    assert_eq!(q_can.unwrap().quarantined_transfers, 0);
    // Find installed receiver handle via TransferCoordinator slot (slot 0, gen 1).
    let tx_can = crate::cap::TransferTxId {
        slot_idx: 0,
        generation: 1,
    };
    let inst_h_can = coord.installed_handle_for_test(tx_can).unwrap();
    let active_lease_can = domains.lookup_lease(dom_b, inst_h_can).unwrap();

    assert_eq!(
        ipc.cancel_submission(Some(&domains), Some(&coord), Some(&rev), c_can)
            .unwrap(),
        CompletionOutcome::Cancelled
    );
    // Unresolved reclaim retained -> completion token cannot be consumed/reused!
    assert_eq!(
        ipc.consume_completion(c_can),
        Err(IpcError::QuiescencePending)
    );

    // 2. Deadline expiry with active receiver lease also retains unresolved tx_id.
    let c_exp = ipc
        .send_with_transfer(
            &domains,
            &rev,
            &coord,
            &auth_a,
            ta,
            dom_b,
            src_h,
            src_c,
            &src_l,
            TransferMode::Derive {
                rights: ResourceRights::new(ResourceKind::MemoryObject, RIGHT_READ).unwrap(),
                scope: CapScope::Full,
            },
            IpcMessage::from_slice(3, IPC_FLAG_HAS_CAP | IPC_FLAG_HAS_DEADLINE, 2, b"exp").unwrap(),
            Some(500),
        )
        .unwrap();
    let tx_exp = crate::cap::TransferTxId {
        slot_idx: 1,
        generation: 1,
    };
    let inst_h_exp = coord.installed_handle_for_test(tx_exp).unwrap();
    let active_lease_exp = domains.lookup_lease(dom_b, inst_h_exp).unwrap();

    assert_eq!(
        ipc.expire_deadlines(Some(&domains), Some(&coord), Some(&rev), pair.channel, 500)
            .unwrap(),
        1
    );
    assert_eq!(
        ipc.consume_completion(c_exp),
        Err(IpcError::QuiescencePending)
    );

    // 3. Closing endpoint while leases are active MUST transition to Quarantined (never Closed) and block retirement!
    assert_eq!(
        ipc.close_endpoint(Some(&domains), Some(&coord), Some(&rev), pair.ep_b)
            .unwrap(),
        ChannelLifecycleState::Quarantined
    );
    assert_eq!(
        ipc.retire_closed_channel(pair.channel),
        Err(IpcError::ChannelQuarantined)
    );
    // Repeated recovery while leases remain active stays Quarantined safely.
    assert_eq!(
        ipc.recover_quarantined_channel(&coord, &domains, &rev, pair.channel)
            .unwrap(),
        ChannelLifecycleState::Quarantined
    );

    // Release both receiver leases -> recovery completes, transitions to Closed, and allows completion consume + retire!
    domains
        .release_lease(&rev, dom_b, active_lease_can)
        .unwrap();
    domains
        .release_lease(&rev, dom_b, active_lease_exp)
        .unwrap();
    assert_eq!(
        ipc.recover_quarantined_channel(&coord, &domains, &rev, pair.channel)
            .unwrap(),
        ChannelLifecycleState::Closed
    );
    assert_eq!(
        ipc.consume_completion(c_can).unwrap(),
        CompletionOutcome::Cancelled
    );
    assert_eq!(
        ipc.consume_completion(c_exp).unwrap(),
        CompletionOutcome::TimedOut
    );
    ipc.retire_closed_channel(pair.channel).unwrap();

    domains.release_lease(&rev, dom_a, src_l).unwrap();
    domains.release_lease(&rev, dom_a, lease_a).unwrap();
}

#[test]
fn wp09_process_teardown_stays_exiting_while_ipc_reclaim_blocked_and_retries_cleanly() {
    let (rev, domains, coord, threads, sched, ipc) = setup_ipc_env();
    let procs = Box::new(ProcessManager::new());

    let pid = procs.begin_create(600).unwrap();
    procs.initialize_process(pid).unwrap();
    let dom_a = domains.create_domain(DomainKind::User, None).unwrap();
    let dom_b = domains.create_domain(DomainKind::User, None).unwrap();
    procs.attach_domain(&domains, pid, dom_a).unwrap();

    let (_s, st) = boxed_stack();
    let t = threads
        .allocate_thread(
            &domains,
            dom_a,
            Some(pid.as_process_ref()),
            ThreadPriority::Normal,
        )
        .unwrap();
    threads
        .initialize_thread(
            t,
            st,
            host_dummy_trampoline,
            dummy_entry,
            0,
            ThreadAddressSpace::KernelOnly,
        )
        .unwrap();
    procs.attach_thread(&threads, pid, t).unwrap();
    procs
        .commit_process(&domains, &threads, &sched, pid)
        .unwrap();

    let pair = ipc
        .create_channel_pair(&domains, &rev, dom_a, dom_b)
        .unwrap();
    let lease_a = domains.lookup_lease(dom_a, pair.handle_a).unwrap();
    let auth_a = EndpointAuth {
        domain: dom_a,
        endpoint: pair.ep_a,
        handle: pair.handle_a,
        cap: pair.cap_a,
        lease: &lease_a,
    };
    let obj_res = ResourceIdentity::new(ResourceKind::MemoryObject, 0x9999, 1);
    let obj_rights =
        ResourceRights::new(ResourceKind::MemoryObject, RIGHT_READ | RIGHT_TRANSFER).unwrap();
    let (src_h, src_c) = domains
        .grant_root(&rev, dom_a, obj_res, obj_rights, CapScope::Full)
        .unwrap();
    let src_l = domains.lookup_lease(dom_a, src_h).unwrap();

    let c_tx = ipc
        .send_with_transfer(
            &domains,
            &rev,
            &coord,
            &auth_a,
            t,
            dom_b,
            src_h,
            src_c,
            &src_l,
            TransferMode::Move,
            IpcMessage::from_slice(4, IPC_FLAG_HAS_CAP, 88, b"proc-quar").unwrap(),
            None,
        )
        .unwrap();
    let _ = domains.release_lease(&rev, dom_a, src_l);
    domains.release_lease(&rev, dom_a, lease_a).unwrap();

    let inst_h = coord
        .installed_handle_for_test(crate::cap::TransferTxId {
            slot_idx: 0,
            generation: 1,
        })
        .unwrap();
    let active_lease = domains.lookup_lease(dom_b, inst_h).unwrap();

    // Exit while receiver holds active_lease -> Process stays Exiting with has_quarantined_resources = true!
    let st1 = procs
        .exit_process_with_ipc(&domains, &threads, &sched, &rev, &[], &ipc, &coord, pid, 13)
        .unwrap();
    assert_eq!(st1.state, ProcessState::Exiting);
    assert!(st1.has_quarantined_resources);
    assert!(!st1.domains_reclaimed);
    assert_eq!(
        ipc.consume_completion(c_tx),
        Err(IpcError::QuiescencePending)
    );

    // Release active_lease, retry exit (Channel transitions Quarantined -> Closed, still pending_quiescence until c_tx consumed).
    domains.release_lease(&rev, dom_b, active_lease).unwrap();
    let st2 = procs
        .exit_process_with_ipc(&domains, &threads, &sched, &rev, &[], &ipc, &coord, pid, 20)
        .unwrap();
    assert_eq!(st2.state, ProcessState::Exiting);
    assert!(!st2.has_quarantined_resources);
    assert!(!st2.domains_reclaimed);

    // Consume c_tx -> final retry completes Exited with original exit_code 13!
    assert_eq!(
        ipc.consume_completion(c_tx).unwrap(),
        CompletionOutcome::PeerLost
    );
    let st3 = procs
        .exit_process_with_ipc(&domains, &threads, &sched, &rev, &[], &ipc, &coord, pid, 99)
        .unwrap();
    assert_eq!(st3.state, ProcessState::Exited);
    assert_eq!(st3.exit_code, Some(13));
    assert!(st3.domains_reclaimed);
}

#[test]
fn wp09_recover_transfer_install_rejects_closed_reused_and_mismatched_identities() {
    let (rev, domains, coord, threads, _sched, ipc) = setup_ipc_env();
    let dom_a = domains.create_domain(DomainKind::User, None).unwrap();
    let dom_b = domains.create_domain(DomainKind::User, None).unwrap();
    let kw = domains
        .create_domain(DomainKind::KernelWorker, None)
        .unwrap();
    let ta = threads
        .allocate_thread(&domains, kw, None, ThreadPriority::Normal)
        .unwrap();

    let obj_res = ResourceIdentity::new(ResourceKind::MemoryObject, 0xA111, 1);
    let obj_rights = ResourceRights::new(
        ResourceKind::MemoryObject,
        RIGHT_READ | RIGHT_TRANSFER | RIGHT_DERIVE,
    )
    .unwrap();
    let (src_h, src_c) = domains
        .grant_root(&rev, dom_a, obj_res, obj_rights, CapScope::Full)
        .unwrap();
    let src_l = domains.lookup_lease(dom_a, src_h).unwrap();

    // 1. Channel closed during the out-of-lock transfer completion window.
    let pair1 = ipc
        .create_channel_pair(&domains, &rev, dom_a, dom_b)
        .unwrap();
    let lease1a = domains.lookup_lease(dom_a, pair1.handle_a).unwrap();
    let auth1a = EndpointAuth {
        domain: dom_a,
        endpoint: pair1.ep_a,
        handle: pair1.handle_a,
        cap: pair1.cap_a,
        lease: &lease1a,
    };
    coord.inject_post_commit_install_failure_once();
    let c1 = ipc
        .send_with_transfer(
            &domains,
            &rev,
            &coord,
            &auth1a,
            ta,
            dom_b,
            src_h,
            src_c,
            &src_l,
            TransferMode::Move,
            IpcMessage::from_slice(1, IPC_FLAG_HAS_CAP, 1, b"close-win").unwrap(),
            None,
        )
        .unwrap();
    let _ = domains.release_lease(&rev, dom_a, src_l);

    let res1 = ipc.recover_transfer_install_with_hook_for_test(&domains, &coord, &rev, c1, || {
        // Interleave: close ep_b while out-of-lock!
        let _ = ipc
            .close_endpoint(Some(&domains), Some(&coord), Some(&rev), pair1.ep_b)
            .unwrap();
    });
    assert_eq!(res1, Err(IpcError::EndpointClosed));
    // Moved authority is NEVER restored to sender!
    assert!(matches!(
        domains.lookup_lease(dom_a, src_h),
        Err(DomainError::Cap(CapError::StaleHandle))
    ));
    assert_eq!(
        ipc.consume_completion(c1).unwrap(),
        CompletionOutcome::PeerLost
    );
    ipc.retire_closed_channel(pair1.channel).unwrap();
    domains.release_lease(&rev, dom_a, lease1a).unwrap();

    // 2. Channel retired and slot reused during the out-of-lock window.
    let (src_h2, src_c2) = domains
        .grant_root(&rev, dom_a, obj_res, obj_rights, CapScope::Full)
        .unwrap();
    let src_l2 = domains.lookup_lease(dom_a, src_h2).unwrap();
    let pair2 = ipc
        .create_channel_pair(&domains, &rev, dom_a, dom_b)
        .unwrap();
    let lease2a = domains.lookup_lease(dom_a, pair2.handle_a).unwrap();
    let auth2a = EndpointAuth {
        domain: dom_a,
        endpoint: pair2.ep_a,
        handle: pair2.handle_a,
        cap: pair2.cap_a,
        lease: &lease2a,
    };
    coord.inject_post_commit_install_failure_once();
    let c2 = ipc
        .send_with_transfer(
            &domains,
            &rev,
            &coord,
            &auth2a,
            ta,
            dom_b,
            src_h2,
            src_c2,
            &src_l2,
            TransferMode::Move,
            IpcMessage::from_slice(1, IPC_FLAG_HAS_CAP, 2, b"reuse-win").unwrap(),
            None,
        )
        .unwrap();
    let _ = domains.release_lease(&rev, dom_a, src_l2);

    let res2 = ipc.recover_transfer_install_with_hook_for_test(&domains, &coord, &rev, c2, || {
        let _ = ipc
            .close_endpoint(Some(&domains), Some(&coord), Some(&rev), pair2.ep_b)
            .unwrap();
        assert_eq!(
            ipc.consume_completion(c2).unwrap(),
            CompletionOutcome::PeerLost
        );
        // Channel retirement MUST be blocked while recovery still owns the Channel identity!
        assert_eq!(
            ipc.retire_closed_channel(pair2.channel),
            Err(IpcError::QuiescencePending)
        );
    });
    assert_eq!(res2, Err(IpcError::EndpointClosed));
    assert_eq!(ipc.ledger_count_for_test(), 0);
    // Now retirement & reuse succeed cleanly.
    ipc.retire_closed_channel(pair2.channel).unwrap();
    let rep = ipc
        .create_channel_pair(&domains, &rev, dom_a, dom_b)
        .unwrap();
    assert_eq!(rep.channel.slot_idx(), pair2.channel.slot_idx());
    assert_ne!(rep.channel.generation(), pair2.channel.generation());

    // Replacement Channel did NOT receive any capability!
    let lease_rep_b = domains.lookup_lease(dom_b, rep.handle_b).unwrap();
    let auth_rep_b = EndpointAuth {
        domain: dom_b,
        endpoint: rep.ep_b,
        handle: rep.handle_b,
        cap: rep.cap_b,
        lease: &lease_rep_b,
    };
    assert_eq!(
        ipc.receive(&domains, &rev, &coord, &auth_rep_b).unwrap(),
        None
    );
    // Moved authority is still NOT restored to sender!
    assert!(matches!(
        domains.lookup_lease(dom_a, src_h2),
        Err(DomainError::Cap(CapError::StaleHandle))
    ));
    domains.release_lease(&rev, dom_a, lease2a).unwrap();
    domains.release_lease(&rev, dom_b, lease_rep_b).unwrap();
}

#[test]
fn wp09_recover_transfer_install_rejects_msg_slot_reuse_and_tx_mismatch_and_quarantines_blocked_reclaim()
 {
    let (rev, domains, coord, threads, _sched, ipc) = setup_ipc_env();
    let dom_a = domains.create_domain(DomainKind::User, None).unwrap();
    let dom_b = domains.create_domain(DomainKind::User, None).unwrap();
    let kw = domains
        .create_domain(DomainKind::KernelWorker, None)
        .unwrap();
    let ta = threads
        .allocate_thread(&domains, kw, None, ThreadPriority::Normal)
        .unwrap();

    let pair = ipc
        .create_channel_pair(&domains, &rev, dom_a, dom_b)
        .unwrap();
    let lease_a = domains.lookup_lease(dom_a, pair.handle_a).unwrap();
    let auth_a = EndpointAuth {
        domain: dom_a,
        endpoint: pair.ep_a,
        handle: pair.handle_a,
        cap: pair.cap_a,
        lease: &lease_a,
    };
    let obj_res = ResourceIdentity::new(ResourceKind::MemoryObject, 0xB222, 1);
    let obj_rights = ResourceRights::new(
        ResourceKind::MemoryObject,
        RIGHT_READ | RIGHT_TRANSFER | RIGHT_DERIVE,
    )
    .unwrap();
    let (src_h, src_c) = domains
        .grant_root(&rev, dom_a, obj_res, obj_rights, CapScope::Full)
        .unwrap();
    let src_l = domains.lookup_lease(dom_a, src_h).unwrap();

    // 3. MessageSlot generation reuse during out-of-lock window.
    coord.inject_post_commit_install_failure_once();
    let c3 = ipc
        .send_with_transfer(
            &domains,
            &rev,
            &coord,
            &auth_a,
            ta,
            dom_b,
            src_h,
            src_c,
            &src_l,
            TransferMode::Derive {
                rights: ResourceRights::new(ResourceKind::MemoryObject, RIGHT_READ).unwrap(),
                scope: CapScope::Full,
            },
            IpcMessage::from_slice(1, IPC_FLAG_HAS_CAP, 3, b"msg-reuse").unwrap(),
            None,
        )
        .unwrap();
    let mut c3_replacement = None;
    let res3 = ipc.recover_transfer_install_with_hook_for_test(&domains, &coord, &rev, c3, || {
        // Cancel c3 (clears & advances MessageSlot generation) and enqueue a new CommittedInstalling msg at slot 0.
        assert_eq!(
            ipc.cancel_submission(Some(&domains), Some(&coord), Some(&rev), c3)
                .unwrap(),
            CompletionOutcome::Cancelled
        );
        coord.inject_post_commit_install_failure_once();
        c3_replacement = Some(
            ipc.send_with_transfer(
                &domains,
                &rev,
                &coord,
                &auth_a,
                ta,
                dom_b,
                src_h,
                src_c,
                &src_l,
                TransferMode::Derive {
                    rights: ResourceRights::new(ResourceKind::MemoryObject, RIGHT_READ).unwrap(),
                    scope: CapScope::Full,
                },
                IpcMessage::from_slice(1, IPC_FLAG_HAS_CAP, 4, b"new-msg").unwrap(),
                None,
            )
            .unwrap(),
        );
    });
    assert_eq!(res3, Err(IpcError::StaleCompletion));
    // Replacement message remains safely CommittedInstalling and can still recover cleanly!
    let c3_rep = c3_replacement.unwrap();
    ipc.recover_transfer_install(&domains, &coord, &rev, c3_rep)
        .unwrap();
    let lease_b = domains.lookup_lease(dom_b, pair.handle_b).unwrap();
    let auth_b = EndpointAuth {
        domain: dom_b,
        endpoint: pair.ep_b,
        handle: pair.handle_b,
        cap: pair.cap_b,
        lease: &lease_b,
    };
    let deliv = ipc
        .receive(&domains, &rev, &coord, &auth_b)
        .unwrap()
        .unwrap();
    assert_eq!(deliv.payload_bytes(), b"new-msg");
    assert_eq!(
        ipc.consume_completion(c3_rep).unwrap(),
        CompletionOutcome::Completed
    );
    domains.release_lease(&rev, dom_b, lease_b).unwrap();

    // 4. Different TransferTxId occupying the slot is rejected.
    coord.inject_post_commit_install_failure_once();
    let c4 = ipc
        .send_with_transfer(
            &domains,
            &rev,
            &coord,
            &auth_a,
            ta,
            dom_b,
            src_h,
            src_c,
            &src_l,
            TransferMode::Derive {
                rights: ResourceRights::new(ResourceKind::MemoryObject, RIGHT_READ).unwrap(),
                scope: CapScope::Full,
            },
            IpcMessage::from_slice(1, IPC_FLAG_HAS_CAP, 5, b"tx-swap").unwrap(),
            None,
        )
        .unwrap();
    let res4 = ipc.recover_transfer_install_with_hook_for_test(&domains, &coord, &rev, c4, || {
        ipc.replace_msg_tx_id_for_test(
            c4,
            crate::cap::TransferTxId {
                slot_idx: 31,
                generation: 99,
            },
        );
    });
    assert_eq!(res4, Err(IpcError::StaleCompletion));

    // 5. Blocked reclaim during close-in-window preserves PendingReclaimRecord & Quarantined for retry.
    let pair5 = ipc
        .create_channel_pair(&domains, &rev, dom_a, dom_b)
        .unwrap();
    let lease5a = domains.lookup_lease(dom_a, pair5.handle_a).unwrap();
    let auth5a = EndpointAuth {
        domain: dom_a,
        endpoint: pair5.ep_a,
        handle: pair5.handle_a,
        cap: pair5.cap_a,
        lease: &lease5a,
    };
    coord.inject_post_commit_install_failure_once();
    let c5 = ipc
        .send_with_transfer(
            &domains,
            &rev,
            &coord,
            &auth5a,
            ta,
            dom_b,
            src_h,
            src_c,
            &src_l,
            TransferMode::Derive {
                rights: ResourceRights::new(ResourceKind::MemoryObject, RIGHT_READ).unwrap(),
                scope: CapScope::Full,
            },
            IpcMessage::from_slice(1, IPC_FLAG_HAS_CAP, 6, b"blk-reclaim").unwrap(),
            None,
        )
        .unwrap();
    let mut held_lease = None;
    let res5 = ipc.recover_transfer_install_with_hook_for_test(&domains, &coord, &rev, c5, || {
        // Find the newly installed handle via coordinator slot and pin a receiver lease, then close ep_b.
        for s in 0..crate::cap::MAX_TRANSFER_RESERVATIONS as u16 {
            for g in 1..10 {
                let candidate = crate::cap::TransferTxId {
                    slot_idx: s,
                    generation: g,
                };
                if coord.tx_state_for_test(candidate)
                    == Ok(crate::cap::TransferTxState::InstalledPendingAcknowledgment)
                    && let Some(h) = coord.installed_handle_for_test(candidate)
                    && let Ok(l) = domains.lookup_lease(dom_b, h)
                {
                    held_lease = Some(l);
                }
            }
        }
        let _ = ipc
            .close_endpoint(Some(&domains), Some(&coord), Some(&rev), pair5.ep_b)
            .unwrap();
    });
    assert_eq!(res5, Err(IpcError::ChannelQuarantined));
    assert_eq!(
        ipc.inspect_quarantine(pair5.channel).unwrap().state,
        ChannelLifecycleState::Quarantined
    );
    domains
        .release_lease(&rev, dom_b, held_lease.unwrap())
        .unwrap();
    assert_eq!(
        ipc.recover_quarantined_channel(&coord, &domains, &rev, pair5.channel)
            .unwrap(),
        ChannelLifecycleState::Closed
    );
    domains.release_lease(&rev, dom_a, lease5a).unwrap();

    domains.release_lease(&rev, dom_a, src_l).unwrap();
    domains.release_lease(&rev, dom_a, lease_a).unwrap();
}

#[test]
fn wp09_recover_transfer_install_contention_pinning_and_ledger_capacity() {
    let (rev, domains, coord, threads, _sched, ipc) = setup_ipc_env();
    let dom_a = domains.create_domain(DomainKind::User, None).unwrap();
    let dom_b = domains.create_domain(DomainKind::User, None).unwrap();
    let kw = domains
        .create_domain(DomainKind::KernelWorker, None)
        .unwrap();
    let ta = threads
        .allocate_thread(&domains, kw, None, ThreadPriority::Normal)
        .unwrap();

    let pair = ipc
        .create_channel_pair(&domains, &rev, dom_a, dom_b)
        .unwrap();
    let lease_a = domains.lookup_lease(dom_a, pair.handle_a).unwrap();
    let auth_a = EndpointAuth {
        domain: dom_a,
        endpoint: pair.ep_a,
        handle: pair.handle_a,
        cap: pair.cap_a,
        lease: &lease_a,
    };
    let obj_res = ResourceIdentity::new(ResourceKind::MemoryObject, 0xC333, 1);
    let obj_rights =
        ResourceRights::new(ResourceKind::MemoryObject, RIGHT_READ | RIGHT_TRANSFER).unwrap();

    // 1. Ledger capacity exhaustion fails BEFORE complete_committed_transfer (no irreversible install!).
    let (src_h1, src_c1) = domains
        .grant_root(&rev, dom_a, obj_res, obj_rights, CapScope::Full)
        .unwrap();
    let src_l1 = domains.lookup_lease(dom_a, src_h1).unwrap();
    coord.inject_post_commit_install_failure_once();
    let c1 = ipc
        .send_with_transfer(
            &domains,
            &rev,
            &coord,
            &auth_a,
            ta,
            dom_b,
            src_h1,
            src_c1,
            &src_l1,
            TransferMode::Move,
            IpcMessage::from_slice(1, IPC_FLAG_HAS_CAP, 1, b"cap-full").unwrap(),
            None,
        )
        .unwrap();
    let _ = domains.release_lease(&rev, dom_a, src_l1);
    let tx1 = crate::cap::TransferTxId {
        slot_idx: 0,
        generation: 1,
    };
    ipc.fill_recovery_ledger_for_test(tx1, dom_b.domain_id());
    assert_eq!(
        ipc.recover_transfer_install(&domains, &coord, &rev, c1),
        Err(IpcError::CapacityExceeded)
    );
    assert_eq!(
        coord.tx_state_for_test(tx1),
        Ok(crate::cap::TransferTxState::Committed)
    );
    ipc.clear_recovery_ledger_for_test();

    // 2. Reacquire lock contention with NO active receiver lease: reclaims immediately & leaves ledger empty!
    ipc.inject_reacquire_contention_once_for_test();
    assert_eq!(
        ipc.recover_transfer_install(&domains, &coord, &rev, c1),
        Err(IpcError::Sync(SyncError::BusyOrRecursive))
    );
    assert_eq!(ipc.ledger_count_for_test(), 0);
    assert!(!coord.is_tx_unresolved(tx1));
    assert!(matches!(
        domains.lookup_lease(dom_a, src_h1),
        Err(DomainError::Cap(CapError::StaleHandle))
    ));

    // 3. Reacquire lock contention WITH active receiver lease: retains durable ledger entry,
    //    blocks Channel retirement, and recovers idempotently once lease is released!
    let (src_h2, src_c2) = domains
        .grant_root(&rev, dom_a, obj_res, obj_rights, CapScope::Full)
        .unwrap();
    let src_l2 = domains.lookup_lease(dom_a, src_h2).unwrap();
    coord.inject_post_commit_install_failure_once();
    let c2 = ipc
        .send_with_transfer(
            &domains,
            &rev,
            &coord,
            &auth_a,
            ta,
            dom_b,
            src_h2,
            src_c2,
            &src_l2,
            TransferMode::Move,
            IpcMessage::from_slice(1, IPC_FLAG_HAS_CAP, 2, b"contend-lease").unwrap(),
            None,
        )
        .unwrap();
    let _ = domains.release_lease(&rev, dom_a, src_l2);

    let mut held_lease = None;
    ipc.inject_reacquire_contention_once_for_test();
    let res_contend =
        ipc.recover_transfer_install_with_hook_for_test(&domains, &coord, &rev, c2, || {
            for s in 0..crate::cap::MAX_TRANSFER_RESERVATIONS as u16 {
                for g in 1..6 {
                    let cand = crate::cap::TransferTxId {
                        slot_idx: s,
                        generation: g,
                    };
                    if coord.tx_state_for_test(cand)
                        == Ok(crate::cap::TransferTxState::InstalledPendingAcknowledgment)
                        && let Some(h) = coord.installed_handle_for_test(cand)
                        && let Ok(l) = domains.lookup_lease(dom_b, h)
                    {
                        held_lease = Some(l);
                    }
                }
            }
        });
    assert_eq!(res_contend, Err(IpcError::Sync(SyncError::BusyOrRecursive)));
    assert_eq!(ipc.ledger_count_for_test(), 1);
    assert_eq!(
        ipc.inspect_quarantine(pair.channel)
            .unwrap()
            .quarantined_transfers,
        1
    );

    // Close endpoint while ledger still holds entry -> Quarantined, cannot retire!
    assert_eq!(
        ipc.close_endpoint(Some(&domains), Some(&coord), Some(&rev), pair.ep_b)
            .unwrap(),
        ChannelLifecycleState::Quarantined
    );
    assert_eq!(
        ipc.retire_closed_channel(pair.channel),
        Err(IpcError::ChannelQuarantined)
    );

    // Release active receiver lease -> recover_ledger_entries resolves it, clears ledger, and is idempotent!
    domains
        .release_lease(&rev, dom_b, held_lease.unwrap())
        .unwrap();
    assert_eq!(
        ipc.recover_ledger_entries(&domains, &coord, &rev).unwrap(),
        0
    );
    assert_eq!(
        ipc.recover_ledger_entries(&domains, &coord, &rev).unwrap(),
        0
    );
    assert_eq!(ipc.ledger_count_for_test(), 0);

    assert_eq!(
        ipc.recover_quarantined_channel(&coord, &domains, &rev, pair.channel)
            .unwrap(),
        ChannelLifecycleState::Closed
    );
    assert_eq!(
        ipc.consume_completion(c1).unwrap(),
        CompletionOutcome::PeerLost
    );
    assert_eq!(
        ipc.consume_completion(c2).unwrap(),
        CompletionOutcome::PeerLost
    );
    ipc.retire_closed_channel(pair.channel).unwrap();
    domains.release_lease(&rev, dom_a, lease_a).unwrap();
}

struct RecoveryTestFixture {
    rev: Box<RevocationAuthority>,
    domains: Box<DomainManager>,
    coord: Box<TransferCoordinator>,
    _threads: Box<ThreadManager>,
    _sched: Box<Scheduler>,
    ipc: Box<IpcManager>,
    dom_a: ManagedDomainId,
    dom_b: ManagedDomainId,
    ta: ThreadId,
    pair: ChannelPair,
    lease_a: crate::cap::OperationLease,
    lease_b: crate::cap::OperationLease,
    obj_res: ResourceIdentity,
    obj_rights: ResourceRights,
}

impl RecoveryTestFixture {
    fn new() -> Self {
        let (rev, domains, coord, threads, sched, ipc) = setup_ipc_env();
        let dom_a = domains.create_domain(DomainKind::User, None).unwrap();
        let dom_b = domains.create_domain(DomainKind::User, None).unwrap();
        let kw = domains
            .create_domain(DomainKind::KernelWorker, None)
            .unwrap();
        let ta = threads
            .allocate_thread(&domains, kw, None, ThreadPriority::Normal)
            .unwrap();
        let pair = ipc
            .create_channel_pair(&domains, &rev, dom_a, dom_b)
            .unwrap();
        let lease_a = domains.lookup_lease(dom_a, pair.handle_a).unwrap();
        let lease_b = domains.lookup_lease(dom_b, pair.handle_b).unwrap();
        let obj_res = ResourceIdentity::new(ResourceKind::MemoryObject, 0xD00D, 1);
        let obj_rights =
            ResourceRights::new(ResourceKind::MemoryObject, RIGHT_READ | RIGHT_TRANSFER).unwrap();
        Self {
            rev,
            domains,
            coord,
            _threads: threads,
            _sched: sched,
            ipc,
            dom_a,
            dom_b,
            ta,
            pair,
            lease_a,
            lease_b,
            obj_res,
            obj_rights,
        }
    }

    fn auth_a(&self) -> EndpointAuth<'_> {
        EndpointAuth {
            domain: self.dom_a,
            endpoint: self.pair.ep_a,
            handle: self.pair.handle_a,
            cap: self.pair.cap_a,
            lease: &self.lease_a,
        }
    }

    fn auth_b(&self) -> EndpointAuth<'_> {
        EndpointAuth {
            domain: self.dom_b,
            endpoint: self.pair.ep_b,
            handle: self.pair.handle_b,
            cap: self.pair.cap_b,
            lease: &self.lease_b,
        }
    }

    fn send_committed_installing(&self, tag: &[u8]) -> channel::CompletionToken {
        let (src_h, src_c) = self
            .domains
            .grant_root(
                &self.rev,
                self.dom_a,
                self.obj_res,
                self.obj_rights,
                CapScope::Full,
            )
            .unwrap();
        let src_l = self.domains.lookup_lease(self.dom_a, src_h).unwrap();
        self.coord.inject_post_commit_install_failure_once();
        let auth_a = self.auth_a();
        let comp = self
            .ipc
            .send_with_transfer(
                &self.domains,
                &self.rev,
                &self.coord,
                &auth_a,
                self.ta,
                self.dom_b,
                src_h,
                src_c,
                &src_l,
                TransferMode::Move,
                IpcMessage::from_slice(1, IPC_FLAG_HAS_CAP, 1, tag).unwrap(),
                None,
            )
            .unwrap();
        let _ = self.domains.release_lease(&self.rev, self.dom_a, src_l);
        comp
    }

    fn hold_first_installed_lease(&self) -> Option<crate::cap::OperationLease> {
        for s in 0..crate::cap::MAX_TRANSFER_RESERVATIONS as u16 {
            for g in 1..8 {
                let cand = crate::cap::TransferTxId {
                    slot_idx: s,
                    generation: g,
                };
                if self.coord.tx_state_for_test(cand)
                    == Ok(crate::cap::TransferTxState::InstalledPendingAcknowledgment)
                    && let Some(h) = self.coord.installed_handle_for_test(cand)
                    && let Ok(l) = self.domains.lookup_lease(self.dom_b, h)
                {
                    return Some(l);
                }
            }
        }
        None
    }

    fn release_ep_leases(self) {
        let _ = self
            .domains
            .release_lease(&self.rev, self.dom_a, self.lease_a);
        let _ = self
            .domains
            .release_lease(&self.rev, self.dom_b, self.lease_b);
    }
}

#[test]
fn wp09_worker_does_not_reclaim_while_active_publisher_owns_entry() {
    let f = RecoveryTestFixture::new();
    let comp = f.send_committed_installing(b"active-owner");

    // While active publisher is between complete_committed_transfer and publish,
    // recover_ledger_entries must skip the owned entry and leave it intact.
    let mut worker_remaining = 0usize;
    f.ipc
        .recover_transfer_install_with_hook_for_test(&f.domains, &f.coord, &f.rev, comp, || {
            worker_remaining = f
                .ipc
                .recover_ledger_entries(&f.domains, &f.coord, &f.rev)
                .unwrap();
        })
        .unwrap();
    assert_eq!(worker_remaining, 1);
    assert_eq!(f.ipc.ledger_count_for_test(), 0);
    assert_eq!(f.ipc.channel_recovery_pin_count_for_test(f.pair.channel), 0);

    // Subsequent worker cannot reclaim already-published message; receiver receives valid cap.
    assert_eq!(
        f.ipc
            .recover_ledger_entries(&f.domains, &f.coord, &f.rev)
            .unwrap(),
        0
    );
    let auth_b = f.auth_b();
    let recvd = f
        .ipc
        .receive(&f.domains, &f.rev, &f.coord, &auth_b)
        .unwrap()
        .unwrap();
    let tc = recvd.transferred_cap.unwrap();
    let rl = f.domains.lookup_lease(f.dom_b, tc.handle).unwrap();
    let read_req = ResourceRights::new(ResourceKind::MemoryObject, RIGHT_READ).unwrap();
    let mut effect = ResourceAuditEffect;
    f.domains
        .commit_effect(
            &f.rev,
            f.dom_b,
            tc.handle,
            tc.cap,
            &rl,
            f.obj_res,
            read_req,
            &CapScope::Full,
            &mut effect,
        )
        .unwrap();
    f.domains.release_lease(&f.rev, f.dom_b, rl).unwrap();
    f.release_ep_leases();
}

#[test]
fn wp09_ledger_contention_after_install_protects_and_recovers() {
    let f = RecoveryTestFixture::new();
    let comp = f.send_committed_installing(b"after-install-1");

    // Case 1: ActiveReserved -> ActiveInstalled update contended, but active_owners still
    // blocks background worker and normal publish succeeds cleanly.
    f.ipc.inject_ledger_contention_after_install_once_for_test();
    let mut seen_during_hook = 0usize;
    f.ipc
        .recover_transfer_install_with_hook_for_test(&f.domains, &f.coord, &f.rev, comp, || {
            seen_during_hook = f
                .ipc
                .recover_ledger_entries(&f.domains, &f.coord, &f.rev)
                .unwrap();
        })
        .unwrap();
    assert_eq!(seen_during_hook, 1);
    assert_eq!(f.ipc.ledger_count_for_test(), 0);
    assert_eq!(f.ipc.channel_recovery_pin_count_for_test(f.pair.channel), 0);

    let auth_b = f.auth_b();
    let recvd = f
        .ipc
        .receive(&f.domains, &f.rev, &f.coord, &auth_b)
        .unwrap()
        .unwrap();
    assert!(recvd.transferred_cap.is_some());

    // Case 2: Ledger contended after install AND channel reacquire contended AND receiver lease held
    // -> entry remains ActiveReserved with active_owners == false; worker inspects coordinator
    // state (InstalledPendingAcknowledgment), reclaims once lease is released, and clears pin.
    let comp2 = f.send_committed_installing(b"after-install-2");
    f.ipc.inject_ledger_contention_after_install_once_for_test();
    f.ipc.inject_reacquire_contention_once_for_test();
    let mut held_lease = None;
    let res = f.ipc.recover_transfer_install_with_hook_for_test(
        &f.domains,
        &f.coord,
        &f.rev,
        comp2,
        || {
            held_lease = f.hold_first_installed_lease();
        },
    );
    assert_eq!(res, Err(IpcError::Sync(SyncError::BusyOrRecursive)));
    assert_eq!(f.ipc.ledger_count_for_test(), 1);
    assert_eq!(f.ipc.channel_recovery_pin_count_for_test(f.pair.channel), 1);

    // While lease held, worker still sees 1 entry.
    assert_eq!(
        f.ipc
            .recover_ledger_entries(&f.domains, &f.coord, &f.rev)
            .unwrap(),
        1
    );
    f.domains
        .release_lease(&f.rev, f.dom_b, held_lease.unwrap())
        .unwrap();
    assert_eq!(
        f.ipc
            .recover_ledger_entries(&f.domains, &f.coord, &f.rev)
            .unwrap(),
        0
    );
    assert_eq!(f.ipc.channel_recovery_pin_count_for_test(f.pair.channel), 0);
    f.release_ep_leases();
}

#[test]
fn wp09_ledger_contention_on_publish_keeps_message_invisible_and_recoverable() {
    let f = RecoveryTestFixture::new();
    let comp = f.send_committed_installing(b"publish-contend");

    f.ipc.inject_ledger_contention_on_publish_once_for_test();
    let res = f
        .ipc
        .recover_transfer_install(&f.domains, &f.coord, &f.rev, comp);
    assert_eq!(res, Err(IpcError::Sync(SyncError::BusyOrRecursive)));

    // Message MUST remain CommittedInstalling (invisible), NOT Visible, and pin/ledger retained.
    let auth_b = f.auth_b();
    assert_eq!(
        f.ipc
            .receive(&f.domains, &f.rev, &f.coord, &auth_b)
            .unwrap(),
        None
    );
    assert_eq!(f.ipc.ledger_count_for_test(), 1);
    assert_eq!(f.ipc.channel_recovery_pin_count_for_test(f.pair.channel), 1);

    // Background worker safely reclaims installed receiver cap and clears pin + ledger.
    assert_eq!(
        f.ipc
            .recover_ledger_entries(&f.domains, &f.coord, &f.rev)
            .unwrap(),
        0
    );
    assert_eq!(f.ipc.channel_recovery_pin_count_for_test(f.pair.channel), 0);
    f.release_ep_leases();
}

#[test]
fn wp09_concurrent_workers_do_not_double_reclaim_claimed_entry() {
    let f = RecoveryTestFixture::new();
    let comp = f.send_committed_installing(b"two-workers");

    f.ipc.inject_ledger_contention_on_publish_once_for_test();
    assert_eq!(
        f.ipc
            .recover_transfer_install(&f.domains, &f.coord, &f.rev, comp),
        Err(IpcError::Sync(SyncError::BusyOrRecursive))
    );
    assert_eq!(f.ipc.ledger_count_for_test(), 1);

    let mut second_worker_remaining = 0usize;
    let first_worker_remaining = f
        .ipc
        .recover_ledger_entries_with_hook_for_test(&f.domains, &f.coord, &f.rev, || {
            second_worker_remaining = f
                .ipc
                .recover_ledger_entries(&f.domains, &f.coord, &f.rev)
                .unwrap();
        })
        .unwrap();
    assert_eq!(second_worker_remaining, 1);
    assert_eq!(first_worker_remaining, 0);
    assert_eq!(f.ipc.ledger_count_for_test(), 0);
    assert_eq!(f.ipc.channel_recovery_pin_count_for_test(f.pair.channel), 0);
    f.release_ep_leases();
}

#[test]
fn wp09_pre_install_failure_with_pin_release_contention_preserves_tx_and_recovers() {
    let f = RecoveryTestFixture::new();
    let comp = f.send_committed_installing(b"pre-install");

    // Inject handle-commit failure (with clean rollback) so complete_committed_transfer
    // fails while tx_state remains TransferTxState::Committed.
    f.coord.inject_handle_commit_after_cap_failure_once();

    // Channel contention during pre-install pin release retains ActiveReserved + pin.
    f.ipc
        .inject_channel_contention_on_pin_release_once_for_test();
    assert!(
        f.ipc
            .recover_transfer_install(&f.domains, &f.coord, &f.rev, comp)
            .is_err()
    );
    assert_eq!(f.ipc.ledger_count_for_test(), 1);
    assert_eq!(f.ipc.channel_recovery_pin_count_for_test(f.pair.channel), 1);

    // Ledger contention during worker pin release ALSO retains pin + ledger (no orphaned pin).
    f.ipc
        .inject_ledger_contention_on_pin_release_once_for_test();
    assert_eq!(
        f.ipc
            .recover_ledger_entries(&f.domains, &f.coord, &f.rev)
            .unwrap(),
        1
    );
    assert_eq!(f.ipc.channel_recovery_pin_count_for_test(f.pair.channel), 1);

    // Uncontended worker sees tx_state == Committed, releases pin WITHOUT reclaiming tx!
    assert_eq!(
        f.ipc
            .recover_ledger_entries(&f.domains, &f.coord, &f.rev)
            .unwrap(),
        0
    );
    assert_eq!(f.ipc.channel_recovery_pin_count_for_test(f.pair.channel), 0);

    // Original transfer STILL installs & delivers cleanly!
    f.ipc
        .recover_transfer_install(&f.domains, &f.coord, &f.rev, comp)
        .unwrap();
    let auth_b = f.auth_b();
    let recvd = f
        .ipc
        .receive(&f.domains, &f.rev, &f.coord, &auth_b)
        .unwrap()
        .unwrap();
    assert!(recvd.transferred_cap.is_some());
    f.release_ep_leases();
}

#[test]
fn wp09_channel_retirement_blocked_until_pin_and_ledger_clear_then_reusable() {
    let f = RecoveryTestFixture::new();
    let comp = f.send_committed_installing(b"retire-pin");

    f.ipc.inject_ledger_contention_on_publish_once_for_test();
    assert_eq!(
        f.ipc
            .recover_transfer_install(&f.domains, &f.coord, &f.rev, comp),
        Err(IpcError::Sync(SyncError::BusyOrRecursive))
    );
    assert_eq!(f.ipc.ledger_count_for_test(), 1);
    assert_eq!(f.ipc.channel_recovery_pin_count_for_test(f.pair.channel), 1);

    // Closing both endpoints while pin/ledger remain must not allow retirement.
    let _ = f
        .ipc
        .close_endpoint(Some(&f.domains), Some(&f.coord), Some(&f.rev), f.pair.ep_a)
        .unwrap();
    let close_b = f
        .ipc
        .close_endpoint(Some(&f.domains), Some(&f.coord), Some(&f.rev), f.pair.ep_b)
        .unwrap();
    assert_ne!(close_b, ChannelLifecycleState::Empty);
    assert!(f.ipc.retire_closed_channel(f.pair.channel).is_err());

    assert_eq!(
        f.ipc
            .recover_ledger_entries(&f.domains, &f.coord, &f.rev)
            .unwrap(),
        0
    );
    let _ = f
        .ipc
        .recover_quarantined_channel(&f.coord, &f.domains, &f.rev, f.pair.channel);
    let _ = f.ipc.consume_completion(comp);
    f.ipc.retire_closed_channel(f.pair.channel).unwrap();

    // Slot can be reused at a strictly newer generation.
    let reused = f
        .ipc
        .create_channel_pair(&f.domains, &f.rev, f.dom_a, f.dom_b)
        .unwrap();
    assert_eq!(reused.channel.slot_idx, f.pair.channel.slot_idx);
    assert!(reused.channel.generation > f.pair.channel.generation);
    f.release_ep_leases();
}

#[test]
fn wp09_stale_owner_guard_cannot_clear_reused_slot_and_reuse_blocked_while_owned() {
    let f = RecoveryTestFixture::new();
    let comp = f.send_committed_installing(b"aba-guard");

    // Simulate incomplete release on slot 0 (owner_tokens[0] = 999 while ledger[0] = None).
    f.ipc.set_owner_token_raw_for_test(0, 999);

    // An old OwnerGuard with stale token 555 must NOT clear token 999.
    f.ipc.drop_stale_owner_guard_for_test(0, 555);
    assert_eq!(f.ipc.owner_token_for_test(0), 999);

    // Recovery must NOT reuse slot 0 while owner_tokens[0] != 0; it allocates slot 1 instead.
    let mut slot0_during = 0u64;
    let mut slot1_during = 0u64;
    f.ipc
        .recover_transfer_install_with_hook_for_test(&f.domains, &f.coord, &f.rev, comp, || {
            slot0_during = f.ipc.owner_token_for_test(0);
            slot1_during = f.ipc.owner_token_for_test(1);
        })
        .unwrap();
    assert_eq!(slot0_during, 999);
    assert_ne!(slot1_during, 0);
    assert_eq!(f.ipc.owner_token_for_test(1), 0);

    // Matching token 999 clears slot 0 cleanly.
    f.ipc.drop_stale_owner_guard_for_test(0, 999);
    assert_eq!(f.ipc.owner_token_for_test(0), 0);
    f.release_ep_leases();
}

#[test]
fn wp09_duplicate_recovery_for_same_tx_cannot_create_second_owner_or_pin() {
    let f = RecoveryTestFixture::new();
    let comp = f.send_committed_installing(b"unique-tx");

    let mut nested_res = Ok(());
    let mut nested_ledger_count = 0usize;
    let mut nested_pin_count = 0usize;
    f.ipc
        .recover_transfer_install_with_hook_for_test(&f.domains, &f.coord, &f.rev, comp, || {
            nested_res = f
                .ipc
                .recover_transfer_install(&f.domains, &f.coord, &f.rev, comp);
            nested_ledger_count = f.ipc.ledger_count_for_test();
            nested_pin_count = f.ipc.channel_recovery_pin_count_for_test(f.pair.channel);
        })
        .unwrap();

    assert_eq!(nested_res, Err(IpcError::Sync(SyncError::BusyOrRecursive)));
    assert_eq!(nested_ledger_count, 1);
    assert_eq!(nested_pin_count, 1);
    assert_eq!(f.ipc.ledger_count_for_test(), 0);
    assert_eq!(f.ipc.channel_recovery_pin_count_for_test(f.pair.channel), 0);
    f.release_ep_leases();
}

#[test]
fn wp09_active_reserved_inspection_race_blocks_concurrent_install() {
    let f = RecoveryTestFixture::new();
    let comp = f.send_committed_installing(b"reserved-race");

    // Pre-install failure + channel contention leaves ActiveReserved with tx_state == Committed.
    f.coord.inject_handle_commit_after_cap_failure_once();
    f.ipc
        .inject_channel_contention_on_pin_release_once_for_test();
    assert!(
        f.ipc
            .recover_transfer_install(&f.domains, &f.coord, &f.rev, comp)
            .is_err()
    );
    assert_eq!(f.ipc.ledger_count_for_test(), 1);
    assert_eq!(f.ipc.channel_recovery_pin_count_for_test(f.pair.channel), 1);

    // While worker claims & inspects ActiveReserved, a concurrent recover_transfer_install
    // for the same tx must be rejected cleanly (cannot race installation).
    let mut concurrent_res = Ok(());
    let remaining = f
        .ipc
        .recover_ledger_entries_with_hook_for_test(&f.domains, &f.coord, &f.rev, || {
            concurrent_res = f
                .ipc
                .recover_transfer_install(&f.domains, &f.coord, &f.rev, comp);
        })
        .unwrap();
    assert_eq!(
        concurrent_res,
        Err(IpcError::Sync(SyncError::BusyOrRecursive))
    );
    assert_eq!(remaining, 0);
    assert_eq!(f.ipc.channel_recovery_pin_count_for_test(f.pair.channel), 0);

    // Since tx was Committed (not installed), recovery still succeeds afterward.
    f.ipc
        .recover_transfer_install(&f.domains, &f.coord, &f.rev, comp)
        .unwrap();
    f.release_ep_leases();
}

#[test]
fn wp09_pin_release_rejects_zero_pin_and_channel_gen_mismatch_without_clearing() {
    let f = RecoveryTestFixture::new();
    let comp = f.send_committed_installing(b"pin-invariants");

    f.ipc.inject_ledger_contention_on_publish_once_for_test();
    assert_eq!(
        f.ipc
            .recover_transfer_install(&f.domains, &f.coord, &f.rev, comp),
        Err(IpcError::Sync(SyncError::BusyOrRecursive))
    );
    assert_eq!(f.ipc.ledger_count_for_test(), 1);
    assert_eq!(f.ipc.channel_recovery_pin_count_for_test(f.pair.channel), 1);

    // 1. Zero pin count must surface PinAccountingViolation and NOT clear the ledger.
    f.ipc.set_channel_pin_count_for_test(f.pair.channel, 0);
    assert_eq!(
        f.ipc.force_pin_release_for_test(f.pair.channel, 0),
        Err(IpcError::PinAccountingViolation)
    );
    assert_eq!(f.ipc.ledger_count_for_test(), 1);
    assert_eq!(f.ipc.owner_token_for_test(0), 0);

    // 2. Restore pin count to 1, corrupt ledger channel_gen -> StaleChannel;
    //    must NOT modify Channel pin count and must NOT clear ledger record.
    f.ipc.set_channel_pin_count_for_test(f.pair.channel, 1);
    f.ipc
        .corrupt_ledger_channel_gen_for_test(0, f.pair.channel.generation + 99);
    assert_eq!(
        f.ipc.force_pin_release_for_test(f.pair.channel, 0),
        Err(IpcError::StaleChannel)
    );
    assert_eq!(f.ipc.ledger_count_for_test(), 1);
    assert_eq!(f.ipc.channel_recovery_pin_count_for_test(f.pair.channel), 1);
    assert_eq!(f.ipc.owner_token_for_test(0), 0);

    // Restore exact channel_gen -> force_pin_release_for_test succeeds cleanly.
    f.ipc
        .corrupt_ledger_channel_gen_for_test(0, f.pair.channel.generation);
    f.ipc.force_pin_release_for_test(f.pair.channel, 0).unwrap();
    assert_eq!(f.ipc.ledger_count_for_test(), 0);
    assert_eq!(f.ipc.channel_recovery_pin_count_for_test(f.pair.channel), 0);
    f.release_ep_leases();
}

#[test]
fn wp09_cleanup_pending_requires_record_vs_ledger_only() {
    let f = RecoveryTestFixture::new();
    let comp = f.send_committed_installing(b"cleanup-contract");

    // Publish contention leaves CleanupPending with requires_pending_reclaim == false.
    f.ipc.inject_ledger_contention_on_publish_once_for_test();
    assert_eq!(
        f.ipc
            .recover_transfer_install(&f.domains, &f.coord, &f.rev, comp),
        Err(IpcError::Sync(SyncError::BusyOrRecursive))
    );
    assert_eq!(f.ipc.requires_pending_reclaim_for_test(0), Some(false));
    assert_eq!(
        f.ipc.channel_pending_reclaim_count_for_test(f.pair.channel),
        0
    );

    // If requires_pending_reclaim is true while no PendingReclaimRecord exists,
    // pin release MUST fail with PinAccountingViolation and NOT clear the ledger.
    f.ipc.set_requires_pending_reclaim_for_test(0, true);
    assert_eq!(
        f.ipc.force_pin_release_for_test(f.pair.channel, 0),
        Err(IpcError::PinAccountingViolation)
    );
    assert_eq!(f.ipc.ledger_count_for_test(), 1);
    assert_eq!(f.ipc.channel_recovery_pin_count_for_test(f.pair.channel), 1);

    // Register the exact PendingReclaimRecord, then recover_ledger_entries succeeds:
    // removes exactly 1 pending_reclaim, decrements 1 pin, and clears ledger.
    f.ipc
        .register_pending_reclaim_for_test(f.pair.channel, 0)
        .unwrap();
    assert_eq!(f.ipc.requires_pending_reclaim_for_test(0), Some(true));
    assert_eq!(
        f.ipc.channel_pending_reclaim_count_for_test(f.pair.channel),
        1
    );
    assert_eq!(
        f.ipc
            .recover_ledger_entries(&f.domains, &f.coord, &f.rev)
            .unwrap(),
        0
    );
    assert_eq!(
        f.ipc.channel_pending_reclaim_count_for_test(f.pair.channel),
        0
    );
    assert_eq!(f.ipc.channel_recovery_pin_count_for_test(f.pair.channel), 0);
    f.release_ep_leases();
}

#[test]
fn wp09_cleanup_registration_idempotent_capacity_and_lock_contention() {
    let f = RecoveryTestFixture::new();
    let comp = f.send_committed_installing(b"cleanup-reg");

    f.ipc.inject_ledger_contention_on_publish_once_for_test();
    assert_eq!(
        f.ipc
            .recover_transfer_install(&f.domains, &f.coord, &f.rev, comp),
        Err(IpcError::Sync(SyncError::BusyOrRecursive))
    );
    assert_eq!(f.ipc.ledger_count_for_test(), 1);
    assert_eq!(f.ipc.channel_recovery_pin_count_for_test(f.pair.channel), 1);

    // 1. Channel lock contention preserves ledger ownership and pin.
    f.ipc
        .inject_channel_contention_on_cleanup_reg_once_for_test();
    assert_eq!(
        f.ipc.register_pending_reclaim_for_test(f.pair.channel, 0),
        Err(IpcError::Sync(SyncError::BusyOrRecursive))
    );
    assert_eq!(f.ipc.requires_pending_reclaim_for_test(0), Some(false));
    assert_eq!(
        f.ipc.channel_pending_reclaim_count_for_test(f.pair.channel),
        0
    );
    assert_eq!(f.ipc.channel_recovery_pin_count_for_test(f.pair.channel), 1);

    // 2. Ledger lock contention rolls back pushed pending_reclaim and preserves ledger + pin.
    f.ipc
        .inject_ledger_contention_on_cleanup_reg_once_for_test();
    assert_eq!(
        f.ipc.register_pending_reclaim_for_test(f.pair.channel, 0),
        Err(IpcError::Sync(SyncError::BusyOrRecursive))
    );
    assert_eq!(f.ipc.requires_pending_reclaim_for_test(0), Some(false));
    assert_eq!(
        f.ipc.channel_pending_reclaim_count_for_test(f.pair.channel),
        0
    );
    assert_eq!(f.ipc.channel_recovery_pin_count_for_test(f.pair.channel), 1);

    // 3. Pending-reclaim capacity exhaustion preserves ledger + pin.
    f.ipc
        .fill_pending_reclaims_for_test(f.pair.channel, f.dom_b.domain_id());
    assert_eq!(
        f.ipc.register_pending_reclaim_for_test(f.pair.channel, 0),
        Err(IpcError::CapacityExceeded)
    );
    assert_eq!(f.ipc.requires_pending_reclaim_for_test(0), Some(false));
    assert_eq!(f.ipc.ledger_count_for_test(), 1);
    assert_eq!(f.ipc.channel_recovery_pin_count_for_test(f.pair.channel), 1);
    f.ipc.clear_pending_reclaims_for_test(f.pair.channel);

    // 4. Duplicate registration is idempotent (exactly 1 pending_reclaim record).
    f.ipc
        .register_pending_reclaim_for_test(f.pair.channel, 0)
        .unwrap();
    f.ipc
        .register_pending_reclaim_for_test(f.pair.channel, 0)
        .unwrap();
    assert_eq!(f.ipc.requires_pending_reclaim_for_test(0), Some(true));
    assert_eq!(
        f.ipc.channel_pending_reclaim_count_for_test(f.pair.channel),
        1
    );

    // 5. Worker retry completes cleanup, removes the record, and releases the pin.
    assert_eq!(
        f.ipc
            .recover_ledger_entries(&f.domains, &f.coord, &f.rev)
            .unwrap(),
        0
    );
    assert_eq!(
        f.ipc.channel_pending_reclaim_count_for_test(f.pair.channel),
        0
    );
    assert_eq!(f.ipc.channel_recovery_pin_count_for_test(f.pair.channel), 0);
    f.release_ep_leases();
}
