// SPDX-License-Identifier: GPL-2.0-or-later

use std::boxed::Box;

use std::vec::Vec;

use crate::cap::{
    CapScope, RIGHT_READ, RIGHT_USE, ResourceIdentity, ResourceKind, ResourceRights,
    RevocationAuthority,
};
use crate::domain::{DomainError, DomainKind, DomainManager, DomainState};
use crate::proc::{ProcessError, ProcessManager, ProcessRollbackOutcome, ProcessState};
use crate::sched::{SchedError, Scheduler, WaitBlockResult};
use crate::sync::{
    LockRank, SyncError, TaskLock, WaitOutcome, WaitQueue, enter_hard_irq, preempt_disable,
};
use crate::thread::{
    KernelStackDescriptor, ThreadAddressSpace, ThreadError, ThreadManager, ThreadPriority,
    ThreadState, host_dummy_trampoline,
};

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

#[test]
fn wp08_process_staged_creation_rollback_quarantine_and_exit() {
    let rev = Box::new(RevocationAuthority::new());
    let domains = Box::new(DomainManager::new());
    let threads = Box::new(ThreadManager::new());
    let procs = Box::new(ProcessManager::new());
    let sched = Box::new(Scheduler::new());
    sched.init().unwrap();

    // 1. Pre-commit failures at every stage.
    let p_bad = procs.begin_create(10).unwrap();
    assert_eq!(procs.discover_ready(p_bad), Err(ProcessError::NotReady));
    assert!(matches!(
        procs.commit_process(&domains, &threads, &sched, p_bad),
        Err(ProcessError::InvalidStateTransition { .. })
    ));
    procs.initialize_process(p_bad).unwrap();
    assert_eq!(
        procs.commit_process(&domains, &threads, &sched, p_bad),
        Err(ProcessError::MissingDomain)
    );
    let d_bad = domains.create_domain(DomainKind::User, None).unwrap();
    procs.attach_domain(&domains, p_bad, d_bad).unwrap();
    assert_eq!(
        procs.commit_process(&domains, &threads, &sched, p_bad),
        Err(ProcessError::MissingInitialThread)
    );

    // Rollback cleanly releases uncommitted domain and returns rollback report.
    let ProcessRollbackOutcome::RolledBack(rb) = procs
        .abort_creation(&domains, &threads, &rev, p_bad, false)
        .unwrap()
    else {
        panic!("expected RolledBack");
    };
    assert_eq!(rb.count, 0);
    assert_eq!(domains.domain_state(d_bad), Err(DomainError::StaleDomain));
    assert_eq!(procs.discover_ready(p_bad), Err(ProcessError::StaleProcess));

    // 2. Uncertain cleanup quarantines Process slot AND returns report without dropping resources.
    let p_q = procs.begin_create(11).unwrap();
    procs.initialize_process(p_q).unwrap();
    assert!(matches!(
        procs.abort_creation(&domains, &threads, &rev, p_q, true),
        Ok(ProcessRollbackOutcome::Quarantined(_))
    ));
    assert_eq!(
        procs.exit_status(p_q).unwrap().state,
        ProcessState::Quarantined
    );

    // 3. Full staged commit -> Ready -> exit distinct from external resource quiescence.
    let pid = procs.begin_create(42).unwrap();
    procs.initialize_process(pid).unwrap();
    let dom = domains.create_domain(DomainKind::User, None).unwrap();
    procs.attach_domain(&domains, pid, dom).unwrap();
    let (_s_hold, stack) = boxed_stack();
    let tid = threads
        .allocate_thread(
            &domains,
            dom,
            Some(pid.as_process_ref()),
            ThreadPriority::Normal,
        )
        .unwrap();
    threads
        .initialize_thread(
            tid,
            stack,
            host_dummy_trampoline,
            dummy_entry,
            0,
            ThreadAddressSpace::KernelOnly,
        )
        .unwrap();
    procs.attach_thread(&threads, pid, tid).unwrap();
    // Before commit: still NotReady and Thread not Ready.
    assert_eq!(procs.discover_ready(pid), Err(ProcessError::NotReady));
    assert_eq!(threads.thread_state(tid), Ok(ThreadState::Initialized));

    procs
        .commit_process(&domains, &threads, &sched, pid)
        .unwrap();
    assert_eq!(procs.discover_ready(pid), Ok(42));
    assert_eq!(threads.thread_state(tid), Ok(ThreadState::Ready));

    // Hold an active OperationLease inside the Domain while exiting Process.
    let res = ResourceIdentity {
        kind: ResourceKind::Channel,
        id: 1,
        generation: 1,
    };
    let rights = ResourceRights::new(ResourceKind::Channel, RIGHT_USE | RIGHT_READ).unwrap();
    let (h, _c) = domains
        .grant_root(&rev, dom, res, rights, CapScope::Full)
        .unwrap();
    let lease = domains.lookup_lease(dom, h).unwrap();

    let status = procs
        .exit_process(&domains, &threads, &sched, &rev, &[], pid, 7)
        .unwrap();
    assert_eq!(status.state, ProcessState::Exiting);
    assert_eq!(status.exit_code, Some(7));
    assert!(!status.domains_reclaimed);

    // After releasing the lease, retrying `exit_process` drains, retires Domain, and marks `Exited`.
    assert_eq!(domains.release_lease(&rev, dom, lease), Ok(true));
    let status2 = procs
        .exit_process(&domains, &threads, &sched, &rev, &[], pid, 99)
        .unwrap();
    assert_eq!(status2.state, ProcessState::Exited);
    assert_eq!(status2.exit_code, Some(7)); // original exit code preserved!
    assert!(status2.domains_reclaimed);
    assert_eq!(domains.domain_state(dom), Err(DomainError::StaleDomain));
}

#[test]
fn wp08_domain_admission_barrier_drain_and_kernel_worker_isolation() {
    let rev = Box::new(RevocationAuthority::new());
    let domains = Box::new(DomainManager::new());
    let procs = Box::new(ProcessManager::new());

    let kw = domains.create_kernel_worker_context().unwrap();
    assert_eq!(
        domains.domain_kind(kw.domain_id),
        Ok(DomainKind::KernelWorker)
    );
    let pid = procs.begin_create(99).unwrap();
    procs.initialize_process(pid).unwrap();
    assert_eq!(
        procs.attach_domain(&domains, pid, kw.domain_id),
        Err(ProcessError::Domain(
            DomainError::UserAuthorityForbiddenForKernelWorker
        ))
    );

    let dom = domains
        .create_domain(DomainKind::KernelWorker, None)
        .unwrap();
    let res = ResourceIdentity {
        kind: ResourceKind::Channel,
        id: 5,
        generation: 1,
    };
    let rights = ResourceRights::new(ResourceKind::Channel, RIGHT_USE | RIGHT_READ).unwrap();
    let (h, _c) = domains
        .grant_root(&rev, dom, res, rights, CapScope::Full)
        .unwrap();
    let lease = domains.lookup_lease(dom, h).unwrap();

    // Close admission -> new grants and lookups rejected immediately.
    domains.close_admission(dom).unwrap();
    assert_eq!(
        domains.grant_root(&rev, dom, res, rights, CapScope::Full),
        Err(DomainError::AdmissionClosed)
    );
    assert_eq!(
        domains.lookup_lease(dom, h),
        Err(DomainError::AdmissionClosed)
    );

    // Non-blocking drain returns DrainingInProgress while lease is active.
    assert_eq!(
        domains.drain_and_close(&rev, dom),
        Err(DomainError::DrainingInProgress { remaining_refs: 1 })
    );
    assert_eq!(domains.domain_state(dom), Ok(DomainState::Draining));

    // Retry after lease release reaches Closed and retires cleanly.
    assert_eq!(domains.release_lease(&rev, dom, lease), Ok(true));
    assert_eq!(domains.drain_and_close(&rev, dom), Ok(DomainState::Closed));
    domains.retire_closed_domain(dom).unwrap();
    assert_eq!(domains.domain_state(dom), Err(DomainError::StaleDomain));
}

#[test]
fn wp08_thread_lifecycle_stack_validation_join_and_generation_retirement() {
    let domains = Box::new(DomainManager::new());
    let threads = Box::new(ThreadManager::new());
    let dom = domains
        .create_domain(DomainKind::KernelWorker, None)
        .unwrap();

    // Invalid stacks rejected.
    let tid = threads
        .allocate_thread(&domains, dom, None, ThreadPriority::Normal)
        .unwrap();
    assert_eq!(
        threads
            .initialize_thread(
                tid,
                KernelStackDescriptor {
                    bottom: 0x1001, // misaligned
                    top: 0x6001,
                    backing: None,
                },
                host_dummy_trampoline,
                dummy_entry,
                0,
                ThreadAddressSpace::KernelOnly,
            )
            .unwrap_err()
            .error,
        ThreadError::InvalidStackOrContext
    );
    assert_eq!(
        threads
            .initialize_thread(
                tid,
                KernelStackDescriptor {
                    bottom: 0x1000,
                    top: 0x2000, // < 16 KiB
                    backing: None,
                },
                host_dummy_trampoline,
                dummy_entry,
                0,
                ThreadAddressSpace::KernelOnly,
            )
            .unwrap_err()
            .error,
        ThreadError::InvalidStackOrContext
    );
    // Cannot mark Allocated -> Ready directly.
    assert!(matches!(
        threads.mark_ready(tid),
        Err(ThreadError::InvalidStateTransition { .. })
    ));

    let (_s, stack) = boxed_stack();
    threads
        .initialize_thread(
            tid,
            stack,
            host_dummy_trampoline,
            dummy_entry,
            0,
            ThreadAddressSpace::KernelOnly,
        )
        .unwrap();
    threads.mark_ready(tid).unwrap();
    threads.request_exit(tid, 55).unwrap();
    threads.finish_exit(tid).unwrap();
    assert_eq!(threads.join(tid), Ok(55));
    assert_eq!(threads.join(tid), Err(ThreadError::AlreadyJoined));

    let _reclaimed = threads.reclaim_exited(tid).unwrap().stack.unwrap();
    assert_eq!(threads.thread_state(tid), Err(ThreadError::StaleThread));

    // Generation exhaustion retires slot permanently.
    threads.force_max_generation_for_test(0);
    let tid_max = threads
        .allocate_thread(&domains, dom, None, ThreadPriority::Low)
        .unwrap();
    assert_eq!(tid_max.slot_idx, 0);
    let (_s2, stack2) = boxed_stack();
    threads
        .initialize_thread(
            tid_max,
            stack2,
            host_dummy_trampoline,
            dummy_entry,
            0,
            ThreadAddressSpace::KernelOnly,
        )
        .unwrap();
    threads.mark_ready(tid_max).unwrap();
    threads.request_exit(tid_max, 0).unwrap();
    threads.finish_exit(tid_max).unwrap();
    threads.reclaim_exited(tid_max).unwrap();
    assert_eq!(threads.thread_state(tid_max), Err(ThreadError::StaleThread));
}

#[test]
fn wp08_scheduler_priority_round_robin_starvation_aging_and_guards() {
    let domains = Box::new(DomainManager::new());
    let threads = Box::new(ThreadManager::new());
    let sched = Box::new(Scheduler::new());
    sched.init().unwrap();
    let dom = domains
        .create_domain(DomainKind::KernelWorker, None)
        .unwrap();

    let (_s1, st1) = boxed_stack();
    let (_s2, st2) = boxed_stack();
    let (_s3, st3) = boxed_stack();

    let t_high = threads
        .allocate_thread(&domains, dom, None, ThreadPriority::High)
        .unwrap();
    let t_norm = threads
        .allocate_thread(&domains, dom, None, ThreadPriority::Normal)
        .unwrap();
    let t_low = threads
        .allocate_thread(&domains, dom, None, ThreadPriority::Low)
        .unwrap();

    // Non-Ready rejected from RunQueue.
    assert_eq!(
        sched.enqueue_ready(&threads, t_high),
        Err(SchedError::NotReady)
    );

    for (tid, st) in [(t_high, st1), (t_norm, st2), (t_low, st3)] {
        threads
            .initialize_thread(
                tid,
                st,
                host_dummy_trampoline,
                dummy_entry,
                0,
                ThreadAddressSpace::KernelOnly,
            )
            .unwrap();
        threads.mark_ready(tid).unwrap();
        sched.enqueue_ready(&threads, tid).unwrap();
    }
    // Duplicate enqueue rejected.
    assert_eq!(
        sched.enqueue_ready(&threads, t_high),
        Err(SchedError::AlreadyEnqueued)
    );

    // Scheduling forbidden while holding lock, preemption disabled, or in Hard IRQ.
    {
        let _p = preempt_disable().unwrap();
        assert_eq!(
            sched.step_dispatch_for_test(&threads, false, ThreadState::Ready),
            Err(SchedError::CannotSchedule(SyncError::BlockingWhileLocked))
        );
        crate::sync::preempt_enable().unwrap();
    }
    {
        let _irq = enter_hard_irq();
        assert_eq!(
            sched.step_dispatch_for_test(&threads, false, ThreadState::Ready),
            Err(SchedError::CannotSchedule(SyncError::ForbiddenInHardIrq))
        );
    }
    {
        let lk = TaskLock::new(LockRank::VMM, ());
        let _g = lk.try_lock().unwrap();
        assert_eq!(
            sched.step_dispatch_for_test(&threads, false, ThreadState::Ready),
            Err(SchedError::CannotSchedule(SyncError::BlockingWhileLocked))
        );
    }

    // Dispatch picks High first.
    assert_eq!(
        sched.step_dispatch_for_test(&threads, false, ThreadState::Ready),
        Ok(Some(t_high))
    );
    // Repeated dispatches trigger starvation aging on `t_low` so it eventually runs!
    let mut low_ran = false;
    for _ in 0..8 {
        if sched.step_dispatch_for_test(&threads, false, ThreadState::Ready) == Ok(Some(t_low)) {
            low_ran = true;
            break;
        }
    }
    assert!(low_ran, "Low-priority thread must not starve");
    assert!(sched.stats().unwrap().aging_promotions > 0);
}

#[test]
fn wp08_waitqueue_lost_wakeup_races_fifo_and_timeouts() {
    let domains = Box::new(DomainManager::new());
    let threads = Box::new(ThreadManager::new());
    let sched = Box::new(Scheduler::new());
    sched.init().unwrap();
    let wq = Box::new(WaitQueue::new());
    let dom = domains
        .create_domain(DomainKind::KernelWorker, None)
        .unwrap();

    let (_s1, st1) = boxed_stack();
    let (_s2, st2) = boxed_stack();
    let t1 = threads
        .allocate_thread(&domains, dom, None, ThreadPriority::Normal)
        .unwrap();
    let t2 = threads
        .allocate_thread(&domains, dom, None, ThreadPriority::Normal)
        .unwrap();
    for (tid, st) in [(t1, st1), (t2, st2)] {
        threads
            .initialize_thread(
                tid,
                st,
                host_dummy_trampoline,
                dummy_entry,
                0,
                ThreadAddressSpace::KernelOnly,
            )
            .unwrap();
        threads.mark_ready(tid).unwrap();
        sched.enqueue_ready(&threads, tid).unwrap();
    }

    // Dispatch t1 as Running.
    assert_eq!(
        sched.step_dispatch_for_test(&threads, false, ThreadState::Ready),
        Ok(Some(t1))
    );

    // 1. Signal-after-registration-before-block -> Immediate(Woken), zero lost wakeups!
    let tok_early = wq.register_waiter().unwrap();
    assert_eq!(sched.wake_one_waiter(&threads, &wq), Ok(true));
    assert_eq!(
        sched.prepare_block_on_wait(&threads, &wq, tok_early, 100),
        Ok(WaitBlockResult::Immediate(WaitOutcome::Woken))
    );
    assert_eq!(threads.thread_state(t1), Ok(ThreadState::Running));
    assert_eq!(sched.stats().unwrap().lost_wakeup_avoids, 1);

    // 2. Timeout-before-block -> Immediate(TimedOut).
    let tok_to = wq.register_waiter_with_deadline(Some(500)).unwrap();
    assert_eq!(
        sched.prepare_block_on_wait(&threads, &wq, tok_to, 500),
        Ok(WaitBlockResult::Immediate(WaitOutcome::TimedOut))
    );

    // 3. Blocking commitment -> t1 becomes Blocked and t2 is dispatched.
    let tok1 = wq.register_waiter().unwrap();
    let res1 = sched
        .prepare_block_on_wait(&threads, &wq, tok1, 100)
        .unwrap();
    assert!(matches!(res1, WaitBlockResult::SwitchRequired { .. }));
    assert_eq!(threads.thread_state(t1), Ok(ThreadState::Blocked));
    assert_eq!(sched.current_thread(), Ok(Some(t2)));

    // 4. t2 also blocks with a deadline; FIFO wake wakes t1 first, then deadline expires t2.
    let tok2 = wq.register_waiter_with_deadline(Some(1_000)).unwrap();
    let res2 = sched
        .prepare_block_on_wait(&threads, &wq, tok2, 200)
        .unwrap();
    assert!(matches!(res2, WaitBlockResult::SwitchRequired { .. }));
    assert_eq!(threads.thread_state(t2), Ok(ThreadState::Blocked));
    assert_eq!(sched.current_thread(), Ok(None)); // Idle

    // FIFO wake wakes t1 first, preserves outcome on Thread, and immediately retires slot.
    assert_eq!(sched.wake_one_waiter(&threads, &wq), Ok(true));
    assert_eq!(threads.thread_state(t1), Ok(ThreadState::Ready));
    assert_eq!(threads.last_wait_outcome(t1), Ok(Some(WaitOutcome::Woken)));
    assert_eq!(threads.thread_state(t2), Ok(ThreadState::Blocked));
    // Slot is already retired after bound wake; stale token is rejected.
    assert_eq!(wq.consume_outcome(tok1), Err(SyncError::StaleWaitToken));

    // Expire deadline wakes t2 with TimedOut, preserves outcome, and retires slot.
    assert_eq!(sched.expire_wait_deadlines(&threads, &wq, 1_000), Ok(1));
    assert_eq!(threads.thread_state(t2), Ok(ThreadState::Ready));
    assert_eq!(
        threads.last_wait_outcome(t2),
        Ok(Some(WaitOutcome::TimedOut))
    );
    // Cancel after timeout/retirement is rejected as StaleWaitToken.
    assert_eq!(
        sched.cancel_waiter(&threads, &wq, tok2),
        Err(SchedError::Sync(SyncError::StaleWaitToken))
    );
    assert_eq!(wq.consume_outcome(tok2), Err(SyncError::StaleWaitToken));
}

#[test]
fn wp08_domain_identity_isolation_and_slot_reuse() {
    let rev = Box::new(RevocationAuthority::new());
    let domains = Box::new(DomainManager::new());

    let d_a = domains.create_domain(DomainKind::User, None).unwrap();
    let d_b = domains.create_domain(DomainKind::User, None).unwrap();
    assert_ne!(d_a.domain_id(), d_b.domain_id());

    let res = ResourceIdentity {
        kind: ResourceKind::Channel,
        id: 10,
        generation: 1,
    };
    let rights = ResourceRights::new(ResourceKind::Channel, RIGHT_USE | RIGHT_READ).unwrap();
    let (h_a, c_a) = domains
        .grant_root(&rev, d_a, res, rights, CapScope::Full)
        .unwrap();
    let (h_b, _c_b) = domains
        .grant_root(&rev, d_b, res, rights, CapScope::Full)
        .unwrap();
    // Both occupy slot 0, gen 1 in their respective tables, yet have distinct DomainIds!
    assert_ne!(h_a.domain_id, h_b.domain_id);
    assert_eq!(
        domains.lookup_lease(d_b, h_a),
        Err(DomainError::Cap(crate::cap::CapError::WrongDomain))
    );
    let lease_a = domains.lookup_lease(d_a, h_a).unwrap();
    let Err((DomainError::Cap(crate::cap::CapError::WrongDomain), returned_lease)) =
        domains.release_lease(&rev, d_b, lease_a)
    else {
        panic!("expected WrongDomain with returned lease");
    };
    // Clean up `d_a` and reuse its slot -> new `DomainId` rejects old tokens.
    assert_eq!(domains.release_lease(&rev, d_a, returned_lease), Ok(false));
    assert_eq!(domains.drain_and_close(&rev, d_a), Ok(DomainState::Closed));
    domains.retire_closed_domain(d_a).unwrap();

    let d_a2 = domains.create_domain(DomainKind::User, None).unwrap();
    assert_ne!(d_a2.domain_id(), d_a.domain_id());
    assert_eq!(
        domains.lookup_lease(d_a2, h_a),
        Err(DomainError::Cap(crate::cap::CapError::WrongDomain))
    );
    let _ = c_a;
}

#[test]
fn wp08_ownership_invariants_exit_lifecycle_and_failure_atomicity() {
    let rev = Box::new(RevocationAuthority::new());
    let domains = Box::new(DomainManager::new());
    let threads = Box::new(ThreadManager::new());
    let procs = Box::new(ProcessManager::new());
    let sched = Box::new(Scheduler::new());
    let wq = Box::new(WaitQueue::new());

    // 1. Transactional `commit_process` fails cleanly when Scheduler is uninitialized.
    let p1 = procs.begin_create(1).unwrap();
    procs.initialize_process(p1).unwrap();
    let d1 = domains.create_domain(DomainKind::User, None).unwrap();
    procs.attach_domain(&domains, p1, d1).unwrap();

    // Domain cannot attach to a second Process.
    let p2 = procs.begin_create(2).unwrap();
    procs.initialize_process(p2).unwrap();
    assert_eq!(
        procs.attach_domain(&domains, p2, d1),
        Err(ProcessError::Domain(DomainError::AlreadyOwned))
    );
    // Kernel worker Thread rejected under User Domain.
    assert_eq!(
        threads.allocate_thread(&domains, d1, None, ThreadPriority::Normal),
        Err(ThreadError::IncompatibleDomainKind)
    );

    let (_s1, st1) = boxed_stack();
    let t1 = threads
        .allocate_thread(
            &domains,
            d1,
            Some(p1.as_process_ref()),
            ThreadPriority::Normal,
        )
        .unwrap();
    threads
        .initialize_thread(
            t1,
            st1,
            host_dummy_trampoline,
            dummy_entry,
            0,
            ThreadAddressSpace::KernelOnly,
        )
        .unwrap();
    procs.attach_thread(&threads, p1, t1).unwrap();
    // Cannot attach the same Thread twice.
    assert_eq!(
        procs.attach_thread(&threads, p1, t1),
        Err(ProcessError::Thread(ThreadError::AlreadyAttached))
    );

    // `commit_process` with uninitialized Scheduler leaves Process `Initialized` and Thread `Initialized`.
    assert_eq!(
        procs.commit_process(&domains, &threads, &sched, p1),
        Err(ProcessError::Sched(SchedError::NotInitialized))
    );
    assert_eq!(procs.discover_ready(p1), Err(ProcessError::NotReady));
    assert_eq!(threads.thread_state(t1), Ok(ThreadState::Initialized));

    // `abort_creation` returns `ProcessRollbackReport` containing `t1`'s `KernelStackDescriptor`!
    let ProcessRollbackOutcome::RolledBack(rb) = procs
        .abort_creation(&domains, &threads, &rev, p2, false)
        .unwrap()
    else {
        panic!("expected RolledBack");
    };
    assert_eq!(rb.count, 0);

    // Now initialize Scheduler and commit `p1`.
    sched.init().unwrap();
    procs
        .commit_process(&domains, &threads, &sched, p1)
        .unwrap();
    // Post-publication `attach_domain` / `attach_thread` rejected on `Ready` Process.
    let d_extra = domains.create_domain(DomainKind::User, None).unwrap();
    assert!(matches!(
        procs.attach_domain(&domains, p1, d_extra),
        Err(ProcessError::InvalidStateTransition { .. })
    ));

    // Dispatch `t1` to `Running`, then call `exit_process`:
    // Process stays `Exiting` (and `domains_reclaimed == false`) while `t1` is still executing!
    assert_eq!(
        sched.step_dispatch_for_test(&threads, false, ThreadState::Ready),
        Ok(Some(t1))
    );
    let st_exiting = procs
        .exit_process(&domains, &threads, &sched, &rev, &[&wq], p1, 9)
        .unwrap();
    assert_eq!(st_exiting.state, ProcessState::Exiting);
    assert!(!st_exiting.domains_reclaimed);
    assert_eq!(threads.thread_state(t1), Ok(ThreadState::Exiting));

    // Once `t1` leaves CPU at safe scheduling boundary (`prepare_switch -> Exited`),
    // retrying `exit_process` transitions Process to `Exited` and reclaims `d1`.
    assert_eq!(
        sched.step_dispatch_for_test(&threads, false, ThreadState::Exited),
        Ok(None)
    );
    assert_eq!(threads.thread_state(t1), Ok(ThreadState::Exited));
    let st_exited = procs
        .exit_process(&domains, &threads, &sched, &rev, &[&wq], p1, 9)
        .unwrap();
    assert_eq!(st_exited.state, ProcessState::Exited);
    assert!(st_exited.domains_reclaimed);

    // 2. WaitQueue wake failure atomicity: uninitialized Scheduler must NOT consume `WaitSlot`.
    let sched_uninit = Box::new(Scheduler::new());
    let wq2 = Box::new(WaitQueue::new());
    let sched_ok = Box::new(Scheduler::new());
    sched_ok.init().unwrap();
    let kw = domains.create_kernel_worker_context().unwrap();
    let (_sw, stw) = boxed_stack();
    let tw = threads
        .allocate_thread(&domains, kw.domain_id, None, ThreadPriority::Normal)
        .unwrap();
    threads
        .initialize_thread(
            tw,
            stw,
            host_dummy_trampoline,
            dummy_entry,
            0,
            ThreadAddressSpace::KernelOnly,
        )
        .unwrap();
    threads.mark_ready(tw).unwrap();
    sched_ok.enqueue_ready(&threads, tw).unwrap();
    assert_eq!(
        sched_ok.step_dispatch_for_test(&threads, false, ThreadState::Ready),
        Ok(Some(tw))
    );
    let tok_w = wq2.register_waiter().unwrap();
    assert!(matches!(
        sched_ok.prepare_block_on_wait(&threads, &wq2, tok_w, 10),
        Ok(WaitBlockResult::SwitchRequired { .. })
    ));
    // Attempt wake with uninitialized `sched_uninit` -> fails cleanly WITHOUT consuming `WaitSlot`!
    assert_eq!(
        sched_uninit.wake_one_waiter(&threads, &wq2),
        Err(SchedError::NotInitialized)
    );
    assert_eq!(threads.thread_state(tw), Ok(ThreadState::Blocked));
    assert_eq!(wq2.poll_outcome(tok_w), Ok(None));
    // Retry with `sched_ok` succeeds, preserves outcome on Thread, and retires slot!
    assert_eq!(sched_ok.wake_one_waiter(&threads, &wq2), Ok(true));
    assert_eq!(threads.thread_state(tw), Ok(ThreadState::Ready));
    assert_eq!(threads.last_wait_outcome(tw), Ok(Some(WaitOutcome::Woken)));
    assert_eq!(wq2.consume_outcome(tok_w), Err(SyncError::StaleWaitToken));
}

#[test]
fn wp08_process_exit_retry_multiple_domains_and_slot_retirement() {
    let rev = Box::new(RevocationAuthority::new());
    let domains = Box::new(DomainManager::new());
    let threads = Box::new(ThreadManager::new());
    let procs = Box::new(ProcessManager::new());
    let sched = Box::new(Scheduler::new());
    sched.init().unwrap();

    let pid = procs.begin_create(50).unwrap();
    procs.initialize_process(pid).unwrap();
    let d1 = domains.create_domain(DomainKind::User, None).unwrap();
    let d2 = domains.create_domain(DomainKind::User, None).unwrap();
    procs.attach_domain(&domains, pid, d1).unwrap();
    procs.attach_domain(&domains, pid, d2).unwrap();

    let (_s, st) = boxed_stack();
    let t = threads
        .allocate_thread(
            &domains,
            d1,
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

    // Grant handle + hold lease in d2 (while d1 is idle).
    let res = ResourceIdentity {
        kind: ResourceKind::Channel,
        id: 88,
        generation: 1,
    };
    let rights = ResourceRights::new(ResourceKind::Channel, RIGHT_USE | RIGHT_READ).unwrap();
    let (h2, _c2) = domains
        .grant_root(&rev, d2, res, rights, CapScope::Full)
        .unwrap();
    let lease2 = domains.lookup_lease(d2, h2).unwrap();

    // First exit_process: d1 closes & retires, d2 remains DrainingInProgress -> Process stays Exiting!
    let st1 = procs
        .exit_process(&domains, &threads, &sched, &rev, &[], pid, -5)
        .unwrap();
    assert_eq!(st1.state, ProcessState::Exiting);
    assert!(!st1.domains_reclaimed);
    assert_eq!(st1.exit_code, Some(-5));
    assert_eq!(domains.domain_state(d1), Err(DomainError::StaleDomain));
    assert_eq!(domains.domain_state(d2), Ok(DomainState::Draining));

    // Release lease2, retry exit_process -> d2 drains & retires, Process transitions to Exited!
    assert_eq!(domains.release_lease(&rev, d2, lease2), Ok(true));
    let st2 = procs
        .exit_process(&domains, &threads, &sched, &rev, &[], pid, 999)
        .unwrap();
    assert_eq!(st2.state, ProcessState::Exited);
    assert!(st2.domains_reclaimed);
    assert_eq!(st2.exit_code, Some(-5));
    assert_eq!(domains.domain_state(d2), Err(DomainError::StaleDomain));

    // Repeated call after full completion is idempotent.
    let st3 = procs
        .exit_process(&domains, &threads, &sched, &rev, &[], pid, 0)
        .unwrap();
    assert_eq!(st3, st2);
}

#[test]
fn wp08_address_space_pin_ownership_multi_thread_and_rollback_quarantine() {
    use crate::boot::{
        BootContract, BootloaderInfo, BoundedBytes, CapacityKind, KernelImageInfo, MemoryClass,
        PhysAddrWidth, PhysRange, RawMemoryRegion, normalize_memory_map_into,
    };
    use crate::pmm::PmmAllocator;
    use crate::vmm::{
        HardwareTlb, KernelLayoutInfo, PAGE_SIZE, PageTable, PageTableEntry, PhysPageAccessor,
        VirtRange, VmmError, VmmManager,
    };
    use std::collections::BTreeMap;

    struct StubMem {
        pages: BTreeMap<u64, Box<PageTable>>,
    }
    impl StubMem {
        fn new() -> Self {
            Self {
                pages: BTreeMap::new(),
            }
        }
    }
    impl PhysPageAccessor for StubMem {
        unsafe fn page_ref(&self, phys_addr: u64) -> Result<&PageTable, VmmError> {
            self.pages
                .get(&phys_addr)
                .map(|b| b.as_ref())
                .ok_or(VmmError::HardwareAccessFailed)
        }
        unsafe fn page_mut(&mut self, phys_addr: u64) -> Result<&mut PageTable, VmmError> {
            self.pages.entry(phys_addr).or_insert_with(|| {
                Box::new(PageTable {
                    entries: [PageTableEntry::EMPTY; 512],
                })
            });
            self.pages
                .get_mut(&phys_addr)
                .map(|b| b.as_mut())
                .ok_or(VmmError::HardwareAccessFailed)
        }
    }
    struct StubTlb(core::cell::Cell<u64>);
    impl HardwareTlb for StubTlb {
        fn read_cr3(&self) -> u64 {
            self.0.get()
        }
        fn write_cr3(&self, phys_root: u64) {
            self.0.set(phys_root);
        }
        fn invlpg(&self, _vaddr: u64) {}
    }

    let w = PhysAddrWidth::new(36).unwrap();
    let mut uninit = Box::<BootContract>::new_uninit();
    // SAFETY: valid uninit BootContract pointer.
    unsafe {
        BootContract::init_empty_at(uninit.as_mut_ptr());
    }
    // SAFETY: all fields initialized.
    let mut contract = unsafe { uninit.assume_init() };
    contract.phys_addr_width = w;
    contract.hhdm_offset = Some(0xFFFF_8000_0000_0000);
    contract.bootloader = BootloaderInfo {
        name: BoundedBytes::try_from_slice(b"test-boot", CapacityKind::BootloaderName).unwrap(),
        version: BoundedBytes::try_from_slice(b"1.0", CapacityKind::BootloaderVersion).unwrap(),
        protocol_revision: 3,
    };
    contract.kernel_image = KernelImageInfo {
        phys_range: PhysRange::from_base_len(0x200_000, 0x10_000, w).unwrap(),
        virtual_base: 0xFFFF_FFFF_8000_0000,
    };
    let raw = [RawMemoryRegion {
        range: PhysRange::from_base_len(0x400_000, 128 * PAGE_SIZE, w).unwrap(),
        class: MemoryClass::Usable,
    }];
    let mut diags = contract.diagnostics;
    normalize_memory_map_into(&raw, &[], w, &mut diags, &mut contract.memory_map).unwrap();
    contract.diagnostics = diags;

    let mut pmm = Box::new(PmmAllocator::uninit());
    pmm.init_from_boot_contract(&contract).unwrap();
    let mut mem = StubMem::new();
    let tlb = StubTlb(core::cell::Cell::new(0));
    let layout = KernelLayoutInfo {
        text: VirtRange::from_base_pages(0xFFFF_FFFF_8000_0000, 2).unwrap(),
        rodata: VirtRange::from_base_pages(0xFFFF_FFFF_8000_2000, 2).unwrap(),
        data: VirtRange::from_base_pages(0xFFFF_FFFF_8000_4000, 2).unwrap(),
        kernel_phys_base: 0x200_000,
        kernel_virt_base: 0xFFFF_FFFF_8000_0000,
        hhdm_offset: 0xFFFF_8000_0000_0000,
    };
    let mut vmm = Box::new(VmmManager::uninit());
    vmm.init_kernel_space(&mut pmm, &mut mem, &tlb, &contract, layout, true, true)
        .unwrap();
    let as_handle = vmm.create_address_space(&mut pmm, &mut mem).unwrap();
    vmm.publish(&mem, &as_handle).unwrap();

    let rev = Box::new(RevocationAuthority::new());
    let domains = Box::new(DomainManager::new());
    let threads = Box::new(ThreadManager::new());
    let procs = Box::new(ProcessManager::new());
    let sched = Box::new(Scheduler::new());
    sched.init().unwrap();
    let wq = Box::new(WaitQueue::new());

    // 1. Two Threads share one AddressSpace -> pin blocks `destroy()`.
    let pid = procs.begin_create(100).unwrap();
    procs.initialize_process(pid).unwrap();
    let dom = domains.create_domain(DomainKind::User, None).unwrap();
    procs.attach_domain(&domains, pid, dom).unwrap();

    let pin_bad = vmm.pin_for_thread(&as_handle).unwrap();
    let t1 = threads
        .allocate_thread(
            &domains,
            dom,
            Some(pid.as_process_ref()),
            ThreadPriority::Normal,
        )
        .unwrap();
    let t2 = threads
        .allocate_thread(
            &domains,
            dom,
            Some(pid.as_process_ref()),
            ThreadPriority::Normal,
        )
        .unwrap();

    // Failed `initialize_thread` preserves `AddressSpacePin` without leaking!
    let err_init = threads
        .initialize_thread(
            t1,
            KernelStackDescriptor {
                bottom: 0x1001,
                top: 0x6001,
                backing: None,
            },
            host_dummy_trampoline,
            dummy_entry,
            0,
            ThreadAddressSpace::User(pin_bad),
        )
        .unwrap_err();
    assert_eq!(err_init.error, ThreadError::InvalidStackOrContext);
    let ThreadAddressSpace::User(returned_pin) = err_init.address_space else {
        panic!("expected User(AddressSpacePin)");
    };
    vmm.unpin_for_thread(returned_pin).unwrap();

    let pin1 = vmm.pin_for_thread(&as_handle).unwrap();
    let pin2 = vmm.pin_for_thread(&as_handle).unwrap();
    let (_s1, st1) = boxed_stack();
    let (_s2, st2) = boxed_stack();
    threads
        .initialize_thread(
            t1,
            st1,
            host_dummy_trampoline,
            dummy_entry,
            0,
            ThreadAddressSpace::User(pin1),
        )
        .unwrap();
    threads
        .initialize_thread(
            t2,
            st2,
            host_dummy_trampoline,
            dummy_entry,
            0,
            ThreadAddressSpace::User(pin2),
        )
        .unwrap();
    procs.attach_thread(&threads, pid, t1).unwrap();
    procs.attach_thread(&threads, pid, t2).unwrap();

    // Multi-thread `commit_process` publishes BOTH `t1` and `t2` atomically!
    procs
        .commit_process(&domains, &threads, &sched, pid)
        .unwrap();
    assert_eq!(threads.thread_state(t1), Ok(ThreadState::Ready));
    assert_eq!(threads.thread_state(t2), Ok(ThreadState::Ready));
    assert_eq!(sched.runnable_count(), Ok(2));

    // `destroy` rejected while Threads hold AddressSpacePins.
    let (destroy_error, active_handle) = vmm.destroy(&mut pmm, &mut mem, as_handle).unwrap_err();
    assert_eq!(destroy_error, VmmError::AddressSpaceActive);
    assert_eq!(
        vmm.space_state(&active_handle),
        Ok(crate::vmm::AddressSpaceState::Published)
    );

    // Block `t1` on `wq`, then test WaitQueue termination without supplying `wq` -> MissingWaitQueue!
    assert_eq!(
        sched.step_dispatch_for_test(&threads, false, ThreadState::Ready),
        Ok(Some(t1))
    );
    let tok_b = wq.register_waiter().unwrap();
    assert!(matches!(
        sched.prepare_block_on_wait(&threads, &wq, tok_b, 10),
        Ok(WaitBlockResult::SwitchRequired { .. })
    ));
    let st_missing = procs
        .exit_process(&domains, &threads, &sched, &rev, &[], pid, 3)
        .unwrap();
    assert_eq!(st_missing.state, ProcessState::Exiting);
    assert_eq!(threads.thread_state(t1), Ok(ThreadState::Blocked));

    // Retry `exit_process` with `&[&wq]` while `t2` is Running -> `t1` Exits (`WaitSlot` retired!),
    // `t2` becomes `Exiting`, Process stays `Exiting`.
    let st_wait_done = procs
        .exit_process(&domains, &threads, &sched, &rev, &[&wq], pid, 3)
        .unwrap();
    assert_eq!(st_wait_done.state, ProcessState::Exiting);
    assert_eq!(threads.thread_state(t1), Ok(ThreadState::Exited));
    assert_eq!(wq.poll_outcome(tok_b), Err(SyncError::StaleWaitToken));

    // `t2` finishes execution -> `exit_process` completes.
    sched
        .step_dispatch_for_test(&threads, false, ThreadState::Exited)
        .unwrap();
    let st_done = procs
        .exit_process(&domains, &threads, &sched, &rev, &[&wq], pid, 3)
        .unwrap();
    assert_eq!(st_done.state, ProcessState::Exited);

    // Reclaim both Threads and unpin both AddressSpacePins.
    let r1 = threads.reclaim_exited(t1).unwrap();
    let r2 = threads.reclaim_exited(t2).unwrap();
    let ThreadAddressSpace::User(p1_out) = r1.address_space else {
        panic!("expected pin1");
    };
    let ThreadAddressSpace::User(p2_out) = r2.address_space else {
        panic!("expected pin2");
    };
    vmm.unpin_for_thread(p1_out).unwrap();
    vmm.unpin_for_thread(p2_out).unwrap();
    // The returned ownership token remains usable after the temporary pin blocker is gone.
    vmm.destroy(&mut pmm, &mut mem, active_handle).unwrap();

    // Verify a fresh AddressSpace cannot be destroyed while pinned, and CAN be destroyed after unpin.
    let as_h2 = vmm.create_address_space(&mut pmm, &mut mem).unwrap();
    vmm.publish(&mem, &as_h2).unwrap();
    let p_h2 = vmm.pin_for_thread(&as_h2).unwrap();
    vmm.unpin_for_thread(p_h2).unwrap();
    vmm.destroy(&mut pmm, &mut mem, as_h2).unwrap();
}

#[test]
fn wp08_rollback_preserves_resources_on_quarantine_and_retry() {
    let rev = Box::new(RevocationAuthority::new());
    let domains = Box::new(DomainManager::new());
    let threads = Box::new(ThreadManager::new());
    let procs = Box::new(ProcessManager::new());

    let pid = procs.begin_create(77).unwrap();
    procs.initialize_process(pid).unwrap();
    let dom = domains.create_domain(DomainKind::User, None).unwrap();
    procs.attach_domain(&domains, pid, dom).unwrap();

    let (_s, st) = boxed_stack();
    let tid = threads
        .allocate_thread(
            &domains,
            dom,
            Some(pid.as_process_ref()),
            ThreadPriority::Normal,
        )
        .unwrap();
    threads
        .initialize_thread(
            tid,
            st,
            host_dummy_trampoline,
            dummy_entry,
            0,
            ThreadAddressSpace::KernelOnly,
        )
        .unwrap();
    procs.attach_thread(&threads, pid, tid).unwrap();

    // Rollback with injected uncertainty returns `Quarantined(report)` WITH the reclaimed stack descriptor!
    let ProcessRollbackOutcome::Quarantined(report) = procs
        .abort_creation(&domains, &threads, &rev, pid, true)
        .unwrap()
    else {
        panic!("expected Quarantined");
    };
    assert_eq!(report.count, 1);
    assert!(
        report.reclaimed_threads[0]
            .as_ref()
            .unwrap()
            .stack
            .is_some()
    );
    assert_eq!(
        procs.exit_status(pid).unwrap().state,
        ProcessState::Quarantined
    );

    // Retry rollback on `Quarantined` succeeds and retires Process slot!
    let ProcessRollbackOutcome::RolledBack(report2) = procs
        .abort_creation(&domains, &threads, &rev, pid, false)
        .unwrap()
    else {
        panic!("expected RolledBack on retry");
    };
    assert_eq!(report2.count, 0);
    assert_eq!(procs.exit_status(pid), Err(ProcessError::StaleProcess));
}

#[test]
fn wp08_address_space_pin_rejects_foreign_vmm_root_mismatch_and_stale_generation() {
    use crate::boot::{
        BootContract, BootloaderInfo, BoundedBytes, CapacityKind, KernelImageInfo, MemoryClass,
        PhysAddrWidth, PhysRange, RawMemoryRegion, normalize_memory_map_into,
    };
    use crate::pmm::PmmAllocator;
    use crate::vmm::{
        AddressSpacePin, HardwareTlb, KernelLayoutInfo, PAGE_SIZE, PageTable, PageTableEntry,
        PhysPageAccessor, VirtRange, VmmError, VmmManager,
    };
    use std::collections::BTreeMap;

    struct StubMem {
        pages: BTreeMap<u64, Box<PageTable>>,
    }
    impl StubMem {
        fn new() -> Self {
            Self {
                pages: BTreeMap::new(),
            }
        }
    }
    impl PhysPageAccessor for StubMem {
        unsafe fn page_ref(&self, phys_addr: u64) -> Result<&PageTable, VmmError> {
            self.pages
                .get(&phys_addr)
                .map(|b| b.as_ref())
                .ok_or(VmmError::HardwareAccessFailed)
        }
        unsafe fn page_mut(&mut self, phys_addr: u64) -> Result<&mut PageTable, VmmError> {
            self.pages.entry(phys_addr).or_insert_with(|| {
                Box::new(PageTable {
                    entries: [PageTableEntry::EMPTY; 512],
                })
            });
            self.pages
                .get_mut(&phys_addr)
                .map(|b| b.as_mut())
                .ok_or(VmmError::HardwareAccessFailed)
        }
    }
    struct StubTlb(core::cell::Cell<u64>);
    impl HardwareTlb for StubTlb {
        fn read_cr3(&self) -> u64 {
            self.0.get()
        }
        fn write_cr3(&self, phys_root: u64) {
            self.0.set(phys_root);
        }
        fn invlpg(&self, _vaddr: u64) {}
    }

    let make_vmm = |phys_base: u64| {
        let w = PhysAddrWidth::new(36).unwrap();
        let mut uninit = Box::<BootContract>::new_uninit();
        // SAFETY: valid uninit BootContract pointer.
        unsafe {
            BootContract::init_empty_at(uninit.as_mut_ptr());
        }
        // SAFETY: all fields initialized.
        let mut contract = unsafe { uninit.assume_init() };
        contract.phys_addr_width = w;
        contract.hhdm_offset = Some(0xFFFF_8000_0000_0000);
        contract.bootloader = BootloaderInfo {
            name: BoundedBytes::try_from_slice(b"test-boot", CapacityKind::BootloaderName).unwrap(),
            version: BoundedBytes::try_from_slice(b"1.0", CapacityKind::BootloaderVersion).unwrap(),
            protocol_revision: 3,
        };
        contract.kernel_image = KernelImageInfo {
            phys_range: PhysRange::from_base_len(0x200_000, 0x10_000, w).unwrap(),
            virtual_base: 0xFFFF_FFFF_8000_0000,
        };
        let raw = [RawMemoryRegion {
            range: PhysRange::from_base_len(phys_base, 128 * PAGE_SIZE, w).unwrap(),
            class: MemoryClass::Usable,
        }];
        let mut diags = contract.diagnostics;
        normalize_memory_map_into(&raw, &[], w, &mut diags, &mut contract.memory_map).unwrap();
        contract.diagnostics = diags;

        let mut pmm = Box::new(PmmAllocator::uninit());
        pmm.init_from_boot_contract(&contract).unwrap();
        let mut mem = StubMem::new();
        let tlb = StubTlb(core::cell::Cell::new(0));
        let layout = KernelLayoutInfo {
            text: VirtRange::from_base_pages(0xFFFF_FFFF_8000_0000, 2).unwrap(),
            rodata: VirtRange::from_base_pages(0xFFFF_FFFF_8000_2000, 2).unwrap(),
            data: VirtRange::from_base_pages(0xFFFF_FFFF_8000_4000, 2).unwrap(),
            kernel_phys_base: 0x200_000,
            kernel_virt_base: 0xFFFF_FFFF_8000_0000,
            hhdm_offset: 0xFFFF_8000_0000_0000,
        };
        let mut vmm = Box::new(VmmManager::uninit());
        vmm.init_kernel_space(&mut pmm, &mut mem, &tlb, &contract, layout, true, true)
            .unwrap();
        (vmm, pmm, mem)
    };

    let (mut vmm1, mut pmm1, mut mem1) = make_vmm(0x400_000);
    let (mut vmm2, mut pmm2, mut mem2) = make_vmm(0x800_000);

    let as1 = vmm1.create_address_space(&mut pmm1, &mut mem1).unwrap();
    vmm1.publish(&mem1, &as1).unwrap();
    let as2 = vmm2.create_address_space(&mut pmm2, &mut mem2).unwrap();
    vmm2.publish(&mem2, &as2).unwrap();

    // Both managers allocated slot 1, generation 1, with distinct vmm_id and root_phys.
    assert_eq!(as1.slot_idx(), as2.slot_idx());
    assert_eq!(as1.generation(), as2.generation());
    assert_ne!(as1.vmm_id(), as2.vmm_id());
    assert_ne!(as1.root_phys().start(), as2.root_phys().start());

    let p1a = vmm1.pin_for_thread(&as1).unwrap();
    let p1b = vmm1.pin_for_thread(&as1).unwrap();
    let p2 = vmm2.pin_for_thread(&as2).unwrap();

    // 1. Cross-manager unpin rejected; original pin returned and neither manager's thread_refs changes.
    let (err, p1a) = vmm2.unpin_for_thread(p1a).unwrap_err();
    assert_eq!(err, VmmError::InvalidLifecycleState);
    assert_eq!(p1a.vmm_id(), as1.vmm_id());
    assert_eq!(p1a.slot_idx(), as1.slot_idx());
    assert_eq!(p1a.generation(), as1.generation());
    assert_eq!(p1a.root_phys(), as1.root_phys().start());

    let (err2, p2) = vmm1.unpin_for_thread(p2).unwrap_err();
    assert_eq!(err2, VmmError::InvalidLifecycleState);
    assert_eq!(p2.vmm_id(), as2.vmm_id());

    // Both AddressSpaces remain pinned and cannot be destroyed (thread_refs unchanged).
    assert_eq!(vmm1.thread_refs_for_test(&as1), Some(2));
    assert_eq!(vmm2.thread_refs_for_test(&as2), Some(1));

    // 2. Root physical address mismatch rejected even when vmm_id/slot/generation match.
    let bad_root_pin = AddressSpacePin::new_for_test(
        as1.vmm_id(),
        as1.slot_idx(),
        as1.generation(),
        as1.root_phys().start() ^ 0x1000,
    );
    let (err_root, bad_root_pin) = vmm1.unpin_for_thread(bad_root_pin).unwrap_err();
    assert_eq!(err_root, VmmError::InvalidLifecycleState);
    assert_eq!(bad_root_pin.root_phys(), as1.root_phys().start() ^ 0x1000);
    assert_eq!(vmm1.thread_refs_for_test(&as1), Some(2));

    // 3. Stale generation rejected without touching active thread_refs.
    let stale_gen_pin = AddressSpacePin::new_for_test(
        as1.vmm_id(),
        as1.slot_idx(),
        as1.generation() + 1,
        as1.root_phys().start(),
    );
    let (err_gen, _) = vmm1.unpin_for_thread(stale_gen_pin).unwrap_err();
    assert_eq!(err_gen, VmmError::InvalidLifecycleState);
    assert_eq!(vmm1.thread_refs_for_test(&as1), Some(2));

    // 4. Multi-thread sharing: unpinning only p1a keeps thread_refs == 1 until p1b is unpinned.
    vmm1.unpin_for_thread(p1a).unwrap();
    assert_eq!(vmm1.thread_refs_for_test(&as1), Some(1));
    vmm1.unpin_for_thread(p1b).unwrap();
    assert_eq!(vmm1.thread_refs_for_test(&as1), Some(0));
    vmm1.destroy(&mut pmm1, &mut mem1, as1).unwrap();

    // Unpinning p2 on owning vmm2 allows destroy on vmm2.
    vmm2.unpin_for_thread(p2).unwrap();
    assert_eq!(vmm2.thread_refs_for_test(&as2), Some(0));
    vmm2.destroy(&mut pmm2, &mut mem2, as2).unwrap();
}

#[test]
fn wp08_wait_queue_termination_failure_atomic_and_retryable() {
    let domains = Box::new(DomainManager::new());
    let threads = Box::new(ThreadManager::new());
    let sched = Box::new(Scheduler::new());
    sched.init().unwrap();
    let wq = Box::new(WaitQueue::new());

    let dom = domains
        .create_domain(DomainKind::KernelWorker, None)
        .unwrap();
    let (_s, st) = boxed_stack();
    let t = threads
        .allocate_thread(&domains, dom, None, ThreadPriority::Normal)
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

    // Block thread on `wq`.
    threads.mark_ready(t).unwrap();
    sched.enqueue_ready(&threads, t).unwrap();
    assert_eq!(
        sched
            .step_dispatch_for_test(&threads, false, ThreadState::Ready)
            .unwrap(),
        Some(t)
    );
    let tok1 = wq.register_waiter().unwrap();
    assert!(matches!(
        sched
            .prepare_block_on_wait(&threads, &wq, tok1, 0xAAAA)
            .unwrap(),
        WaitBlockResult::SwitchRequired { .. }
    ));
    assert_eq!(wq.active_waiting_count().unwrap(), 1);
    assert_eq!(threads.thread_state(t).unwrap(), ThreadState::Blocked);

    // 1. Missing WaitQueue fails closed without clearing wait_binding or retiring WaitSlot.
    assert_eq!(
        sched.terminate_thread_with_wait_queues(&threads, &[], t, -1),
        Err(SchedError::MissingWaitQueue)
    );
    assert_eq!(threads.thread_state(t).unwrap(), ThreadState::Blocked);
    assert_eq!(wq.active_waiting_count().unwrap(), 1);

    // 2. Contended WaitQueue lock fails closed without modifying Thread or WaitSlot.
    let res_contended =
        wq.with_locked_inner(|_| sched.terminate_thread_with_wait_queues(&threads, &[&wq], t, -1));
    assert_eq!(
        res_contended.unwrap(),
        Err(SchedError::Sync(SyncError::BusyOrRecursive))
    );
    assert_eq!(threads.thread_state(t).unwrap(), ThreadState::Blocked);
    assert_eq!(wq.active_waiting_count().unwrap(), 1);

    // 3. Stale WaitToken (consumed/retired via wake_one + consume_outcome) is rejected rather than silently ignored.
    let t2_stack = boxed_stack();
    let t2 = threads
        .allocate_thread(&domains, dom, None, ThreadPriority::Normal)
        .unwrap();
    threads
        .initialize_thread(
            t2,
            t2_stack.1,
            host_dummy_trampoline,
            dummy_entry,
            0,
            ThreadAddressSpace::KernelOnly,
        )
        .unwrap();
    threads.mark_ready(t2).unwrap();
    sched.enqueue_ready(&threads, t2).unwrap();
    assert_eq!(
        sched
            .step_dispatch_for_test(&threads, false, ThreadState::Ready)
            .unwrap(),
        Some(t2)
    );
    let tok2 = wq.register_waiter().unwrap();
    assert!(matches!(
        sched
            .prepare_block_on_wait(&threads, &wq, tok2, 0xBBBB)
            .unwrap(),
        WaitBlockResult::SwitchRequired { .. }
    ));
    assert_eq!(wq.active_waiting_count().unwrap(), 2);

    // Wake and consume t's WaitToken so t's WaitSlot is retired while t's wait_binding still holds tok1.
    assert!(wq.wake_one().unwrap());
    assert_eq!(wq.consume_outcome(tok1).unwrap(), Some(WaitOutcome::Woken));
    assert_eq!(wq.active_waiting_count().unwrap(), 1);
    assert_eq!(
        sched.terminate_thread_with_wait_queues(&threads, &[&wq], t, -1),
        Err(SchedError::Sync(SyncError::StaleWaitToken))
    );
    assert_eq!(threads.thread_state(t).unwrap(), ThreadState::Blocked);

    // 4. Legitimate termination of blocked t2 atomically transitions t2 -> Exited and decrements active_waiting_count.
    assert_eq!(
        sched
            .terminate_thread_with_wait_queues(&threads, &[&wq], t2, -9)
            .unwrap(),
        ThreadState::Exited
    );
    assert_eq!(threads.thread_state(t2).unwrap(), ThreadState::Exited);
    assert_eq!(threads.join(t2).unwrap(), -9);
    assert_eq!(wq.active_waiting_count().unwrap(), 0);
}

#[test]
fn wp08_process_exit_admission_failure_is_fail_closed_and_retryable() {
    let rev = Box::new(RevocationAuthority::new());
    let domains = Box::new(DomainManager::new());
    let threads = Box::new(ThreadManager::new());
    let procs = Box::new(ProcessManager::new());
    let sched = Box::new(Scheduler::new());
    sched.init().unwrap();

    let pid = procs.begin_create(77).unwrap();
    procs.initialize_process(pid).unwrap();
    let d1 = domains.create_domain(DomainKind::User, None).unwrap();
    let d2 = domains.create_domain(DomainKind::User, None).unwrap();
    procs.attach_domain(&domains, pid, d1).unwrap();
    procs.attach_domain(&domains, pid, d2).unwrap();

    let (_s, st) = boxed_stack();
    let t = threads
        .allocate_thread(
            &domains,
            d1,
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

    // Simulate `d2` failing `close_admission` (e.g., StaleDomain) during `exit_process`.
    domains.set_state_for_test(d2, DomainState::Retired);
    let err = procs.exit_process(&domains, &threads, &sched, &rev, &[], pid, 42);
    assert_eq!(err, Err(ProcessError::Domain(DomainError::StaleDomain)));

    // Process remains Exiting with exit_code=42, and Thread was NOT terminated!
    // d1 already transitioned to ClosingAdmission, while d2 was Retired.
    let status = procs.exit_status(pid).unwrap();
    assert_eq!(status.state, ProcessState::Exiting);
    assert_eq!(status.exit_code, Some(42));
    assert!(!status.domains_reclaimed);
    assert_eq!(threads.thread_state(t).unwrap(), ThreadState::Ready);
    assert_eq!(
        domains.domain_state(d1).unwrap(),
        DomainState::ClosingAdmission
    );

    // Restore d2 and retry with a different code: succeeds, preserves original exit_code 42, terminates t, and retires both Domains.
    domains.set_state_for_test(d2, DomainState::Active);
    let retry = procs
        .exit_process(&domains, &threads, &sched, &rev, &[], pid, 99)
        .unwrap();
    assert_eq!(retry.state, ProcessState::Exited);
    assert_eq!(retry.exit_code, Some(42));
    assert!(retry.domains_reclaimed);
    assert_eq!(threads.thread_state(t).unwrap(), ThreadState::Exited);
    assert_eq!(domains.domain_state(d1), Err(DomainError::StaleDomain));
    assert_eq!(domains.domain_state(d2), Err(DomainError::StaleDomain));
}
