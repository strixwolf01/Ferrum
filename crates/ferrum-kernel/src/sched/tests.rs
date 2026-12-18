// SPDX-License-Identifier: GPL-2.0-or-later

use std::boxed::Box;

use crate::cap::{
    CapScope, RIGHT_READ, RIGHT_USE, ResourceIdentity, ResourceKind, ResourceRights,
    RevocationAuthority,
};
use crate::domain::{DomainError, DomainKind, DomainManager, DomainState};
use crate::proc::{ProcessError, ProcessManager, ProcessState};
use crate::sched::{SchedError, Scheduler, WaitBlockResult};
use crate::sync::{
    LockRank, SyncError, TaskLock, WaitOutcome, WaitQueue, enter_hard_irq, preempt_disable,
};
use crate::thread::{
    KernelStackDescriptor, ThreadAddressSpace, ThreadError, ThreadManager, ThreadPriority,
    ThreadState, host_dummy_trampoline,
};

#[repr(C, align(16))]
struct TestStack([u8; 16 * 1024]);

fn boxed_stack() -> (Box<TestStack>, KernelStackDescriptor) {
    let mut b = Box::new(TestStack([0u8; 16 * 1024]));
    let bot = b.0.as_mut_ptr() as usize;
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
    let d_bad = domains.create_domain(DomainKind::User, Some(0)).unwrap();
    procs.attach_domain(&domains, p_bad, d_bad).unwrap();
    assert_eq!(
        procs.commit_process(&domains, &threads, &sched, p_bad),
        Err(ProcessError::MissingInitialThread)
    );

    // Rollback cleanly releases uncommitted domain.
    procs
        .abort_creation(&domains, &threads, &rev, p_bad, false)
        .unwrap();
    assert_eq!(domains.domain_state(d_bad), Err(DomainError::StaleDomain));
    assert_eq!(procs.discover_ready(p_bad), Err(ProcessError::StaleProcess));

    // 2. Uncertain cleanup quarantines Process slot.
    let p_q = procs.begin_create(11).unwrap();
    procs.initialize_process(p_q).unwrap();
    assert_eq!(
        procs.abort_creation(&domains, &threads, &rev, p_q, true),
        Err(ProcessError::Quarantined)
    );
    assert_eq!(
        procs.exit_status(p_q).unwrap().state,
        ProcessState::Quarantined
    );

    // 3. Full staged commit -> Ready -> exit distinct from external resource quiescence.
    let pid = procs.begin_create(42).unwrap();
    procs.initialize_process(pid).unwrap();
    let dom = domains.create_domain(DomainKind::User, Some(0)).unwrap();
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
        .exit_process(&domains, &threads, &rev, pid, 7)
        .unwrap();
    assert_eq!(status.state, ProcessState::Exited);
    assert_eq!(status.exit_code, Some(7));
    assert!(!status.domains_reclaimed);

    // After releasing the lease, Domain drains cleanly.
    assert_eq!(domains.release_lease(&rev, dom, lease), Ok(true));
    assert_eq!(domains.drain_and_close(&rev, dom), Ok(DomainState::Closed));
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
        Err(ProcessError::Domain(DomainError::AdmissionClosed))
    );

    let dom = domains.create_domain(DomainKind::User, None).unwrap();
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
        threads.initialize_thread(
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
        ),
        Err(ThreadError::InvalidStackOrContext)
    );
    assert_eq!(
        threads.initialize_thread(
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
        ),
        Err(ThreadError::InvalidStackOrContext)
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

    let _reclaimed = threads.reclaim_exited(tid).unwrap().unwrap();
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

    // FIFO wake wakes t1 first.
    assert_eq!(sched.wake_one_waiter(&threads, &wq), Ok(true));
    assert_eq!(threads.thread_state(t1), Ok(ThreadState::Ready));
    assert_eq!(threads.thread_state(t2), Ok(ThreadState::Blocked));
    assert_eq!(wq.consume_outcome(tok1), Ok(Some(WaitOutcome::Woken)));
    // Stale token rejected after consumption.
    assert_eq!(wq.consume_outcome(tok1), Err(SyncError::StaleWaitToken));

    // Expire deadline wakes t2 with TimedOut; cancel after timeout is rejected.
    assert_eq!(sched.expire_wait_deadlines(&threads, &wq, 1_000), Ok(1));
    assert_eq!(threads.thread_state(t2), Ok(ThreadState::Ready));
    assert_eq!(
        sched.cancel_waiter(&threads, &wq, tok2),
        Err(SchedError::Sync(SyncError::InvalidWaitTransition))
    );
    assert_eq!(wq.consume_outcome(tok2), Ok(Some(WaitOutcome::TimedOut)));
}
