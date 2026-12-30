// SPDX-License-Identifier: GPL-2.0-or-later

//! WP-08 scheduler and WP-09 IPC QEMU integration harnesses.

use ferrum_kernel::diag::buffer::EVENT_STAGE;
#[cfg(feature = "test-wp08-sched")]
use ferrum_kernel::irq::storm::STORM_DETECTOR;
use ferrum_kernel::runtime::{emit_fatal_and_halt, emit_info, terminal_halt};
use ferrum_kernel::time::clock::MONOTONIC_CLOCK;

#[cfg(any(feature = "test-wp08-sched", feature = "test-wp09-ipc"))]
#[unsafe(naked)]
unsafe extern "C" fn ferrum_thread_trampoline() -> ! {
    // Entered via `ret` from `ferrum_context_switch` with `RSP = stack_top - 8`
    // (`RSP % 16 == 8`, exact System V AMD64 entry alignment). Tail-jumping (`jmp`)
    // preserves `RSP % 16 == 8` at entry to `ferrum_thread_trampoline_rust`.
    core::arch::naked_asm!(
        "mov rdi, r12",
        "mov rsi, r13",
        "mov rdx, r14",
        "mov rcx, r15",
        "jmp {entry}",
        entry = sym ferrum_thread_trampoline_rust,
    );
}

#[cfg(any(feature = "test-wp08-sched", feature = "test-wp09-ipc"))]
extern "C" fn ferrum_thread_trampoline_rust(
    entry_addr: usize,
    arg: usize,
    _slot_idx: usize,
    _generation: usize,
) -> ! {
    use ferrum_kernel::arch::x86_64::context::{KernelThreadEntry, ferrum_context_switch};
    use ferrum_kernel::sched::{KERNEL_SCHEDULER, KERNEL_THREADS};
    use ferrum_kernel::thread::ThreadState;

    // SAFETY: Scheduler locks were released prior to `ferrum_context_switch`; enable IF=1 for execution.
    unsafe {
        core::arch::asm!("sti", options(nomem, nostack));
    }
    // SAFETY: `entry_addr` was validated by `ThreadManager::initialize_thread`.
    let entry: KernelThreadEntry = unsafe { core::mem::transmute(entry_addr) };
    let exit_code = entry(arg);

    // SAFETY: Disable IF before exiting and switching to next runnable/idle context.
    unsafe {
        core::arch::asm!("cli", options(nomem, nostack));
    }
    let _ = KERNEL_SCHEDULER.request_current_exit(&KERNEL_THREADS, exit_code);
    if let Ok(Some(plan)) =
        KERNEL_SCHEDULER.prepare_switch_plan(&KERNEL_THREADS, false, ThreadState::Exited)
    {
        // SAFETY: `IF=0`, no locks held, shared FP switch helper runs before `ferrum_context_switch` (`D6`).
        unsafe {
            ferrum_kernel::arch::x86_64::fpu::switch_fpu_state(
                plan.prev_class,
                plan.prev_fpu_ptr,
                plan.next_class,
                plan.next_fpu_ptr,
            );
            ferrum_context_switch(plan.prev_rsp_ptr, plan.next_rsp);
        }
    }
    terminal_halt();
}

#[allow(unused_imports)]
pub fn run() {
    #[cfg(feature = "test-wp08-sched")]
    {
        use core::sync::atomic::{AtomicUsize, Ordering as AtOrd};
        use ferrum_kernel::arch::x86_64::context::ferrum_context_switch;
        use ferrum_kernel::cap::{
            CapError, CapScope, RIGHT_READ, RIGHT_USE, ResourceIdentity, ResourceKind,
            ResourceRights, RevocationAuthority,
        };
        use ferrum_kernel::domain::{DomainError, DomainKind, DomainManager};
        use ferrum_kernel::proc::{ProcessManager, ProcessState};
        use ferrum_kernel::sched::{KERNEL_SCHEDULER, KERNEL_THREADS, WaitBlockResult};
        use ferrum_kernel::sync::{WaitOutcome, WaitQueue};
        use ferrum_kernel::thread::{
            KernelStackDescriptor, ThreadAddressSpace, ThreadError, ThreadPriority, ThreadState,
        };

        #[repr(C, align(16))]
        struct AlignedStack([u8; 16 * 1024]);

        static mut STACK_A: AlignedStack = AlignedStack([0; 16 * 1024]);
        static mut STACK_B: AlignedStack = AlignedStack([0; 16 * 1024]);
        static mut STACK_P: AlignedStack = AlignedStack([0; 16 * 1024]);
        static WP08_WAITQ: WaitQueue = WaitQueue::new();
        static WORKER_A_STAGE: AtomicUsize = AtomicUsize::new(0);
        static WORKER_B_STAGE: AtomicUsize = AtomicUsize::new(0);
        static WP08_DOMAINS: DomainManager = DomainManager::new();
        static WP08_PROCS: ProcessManager = ProcessManager::new();
        static WP08_REV: RevocationAuthority = RevocationAuthority::new();

        fn worker_a(_arg: usize) -> i32 {
            // 1. Run until a real timer-IRQ preemption occurs (`STAGE` advances).
            let start_ticks = MONOTONIC_CLOCK.ticks();
            while MONOTONIC_CLOCK.ticks() <= start_ticks + 1 {
                STORM_DETECTOR.record_drain_progress(0);
                // SAFETY: `IF=1` in kernel thread; wait for timer IRQ.
                unsafe {
                    core::arch::asm!("hlt", options(nomem, nostack));
                }
            }
            // 2. Register on `WP08_WAITQ` before publishing `STAGE = 1` so `worker_b`
            //    can never miss the registration (signal-before-block or wake-from-Blocked).
            let tok = WP08_WAITQ.register_waiter().expect("register waiter");
            WORKER_A_STAGE.store(1, AtOrd::Release);
            // Keep the waiter-to-Blocked transition atomic with respect to timer IRQs.
            // The scheduler may publish Blocked before returning a SwitchRequired plan;
            // IF must therefore already be clear before entering prepare_block_on_wait.
            // SAFETY: Single-core QEMU test harness executing with validated Kernel invariants.
            unsafe {
                core::arch::asm!("cli", options(nomem, nostack));
            }
            let block_result = KERNEL_SCHEDULER
                .prepare_block_on_wait(
                    &KERNEL_THREADS,
                    &WP08_WAITQ,
                    tok,
                    MONOTONIC_CLOCK.now().as_nanos(),
                )
                .expect("prepare block");
            match block_result {
                WaitBlockResult::Immediate(WaitOutcome::Woken) => {
                    // No context switch was required; restore the Kernel Thread's IF=1 contract.
                    // SAFETY: Single-core QEMU test harness executing with validated Kernel invariants.
                    unsafe {
                        core::arch::asm!("sti", options(nomem, nostack));
                    }
                }
                WaitBlockResult::Immediate(other) => {
                    emit_fatal_and_halt(
                        EVENT_STAGE,
                        match other {
                            WaitOutcome::Cancelled => b"wp08 unexpected cancel",
                            WaitOutcome::TimedOut => b"wp08 unexpected timeout",
                            WaitOutcome::Woken => b"unreachable",
                        },
                    );
                }
                WaitBlockResult::SwitchRequired { plan } => {
                    // SAFETY: IF was cleared before the scheduler published Blocked; no locks are held.
                    // Keep it clear through the eager FP/GPR switch, then restore IF=1 when this
                    // Thread is later resumed with its saved IF=0 context.
                    unsafe {
                        ferrum_kernel::arch::x86_64::fpu::switch_fpu_state(
                            plan.prev_class,
                            plan.prev_fpu_ptr,
                            plan.next_class,
                            plan.next_fpu_ptr,
                        );
                        ferrum_context_switch(plan.prev_rsp_ptr, plan.next_rsp);
                        core::arch::asm!("sti", options(nomem, nostack));
                    }
                    let outcome = KERNEL_SCHEDULER
                        .current_thread()
                        .ok()
                        .flatten()
                        .and_then(|id| KERNEL_THREADS.last_wait_outcome(id).ok().flatten());
                    if outcome != Some(WaitOutcome::Woken) {
                        emit_fatal_and_halt(EVENT_STAGE, b"wp08 wait outcome not woken");
                    }
                }
            }
            WORKER_A_STAGE.store(2, AtOrd::Release);
            11
        }

        fn worker_b(_arg: usize) -> i32 {
            WORKER_B_STAGE.store(1, AtOrd::Release);
            // Wait briefly for worker_a to block, then wake it via `wake_one_waiter`.
            let mut spins = 0usize;
            while WORKER_A_STAGE.load(AtOrd::Acquire) < 1 && spins < 32 {
                STORM_DETECTOR.record_drain_progress(0);
                // SAFETY: `IF=1` in kernel thread.
                unsafe {
                    core::arch::asm!("hlt", options(nomem, nostack));
                }
                spins += 1;
            }
            let _ = KERNEL_SCHEDULER.wake_one_waiter(&KERNEL_THREADS, &WP08_WAITQ);
            WORKER_B_STAGE.store(2, AtOrd::Release);
            22
        }

        fn user_dummy(_arg: usize) -> i32 {
            0
        }

        KERNEL_SCHEDULER.init().expect("init scheduler");

        // 1. KernelWorker isolation + Domain identity separation checks.
        let kw = WP08_DOMAINS
            .create_kernel_worker_context()
            .expect("kernel worker ctx");
        let dom_a = WP08_DOMAINS
            .create_domain(DomainKind::User, None)
            .expect("create dom_a");
        let dom_b = WP08_DOMAINS
            .create_domain(DomainKind::User, None)
            .expect("create dom_b");
        let res = ResourceIdentity {
            kind: ResourceKind::Channel,
            id: 77,
            generation: 1,
        };
        let rights =
            ResourceRights::new(ResourceKind::Channel, RIGHT_USE | RIGHT_READ).expect("rights");
        let (h_a, _c_a) = WP08_DOMAINS
            .grant_root(&WP08_REV, dom_a, res, rights, CapScope::Full)
            .expect("grant dom_a");
        if WP08_DOMAINS.lookup_lease(dom_b, h_a) != Err(DomainError::Cap(CapError::WrongDomain)) {
            emit_fatal_and_halt(EVENT_STAGE, b"wp08 cross-domain handle accepted");
        }
        if KERNEL_THREADS.allocate_thread(&WP08_DOMAINS, dom_a, None, ThreadPriority::Normal)
            != Err(ThreadError::IncompatibleDomainKind)
        {
            emit_fatal_and_halt(EVENT_STAGE, b"wp08 kernel worker allowed user domain");
        }

        // 2. Allocate both real Kernel worker Threads under `kw.domain_id` (`KernelWorker`).
        let ta = KERNEL_THREADS
            .allocate_thread(&WP08_DOMAINS, kw.domain_id, None, ThreadPriority::Normal)
            .expect("alloc thread a");
        let tb = KERNEL_THREADS
            .allocate_thread(&WP08_DOMAINS, kw.domain_id, None, ThreadPriority::Normal)
            .expect("alloc thread b");

        let (bot_a, top_a, bot_b, top_b, bot_p, top_p) = {
            let pa = core::ptr::addr_of!(STACK_A) as usize;
            let pb = core::ptr::addr_of!(STACK_B) as usize;
            let pp = core::ptr::addr_of!(STACK_P) as usize;
            (pa, pa + 16 * 1024, pb, pb + 16 * 1024, pp, pp + 16 * 1024)
        };
        KERNEL_THREADS
            .initialize_thread(
                ta,
                KernelStackDescriptor {
                    bottom: bot_a,
                    top: top_a,
                    backing: None,
                },
                ferrum_thread_trampoline,
                worker_a,
                0,
                ThreadAddressSpace::KernelOnly,
            )
            .expect("init a");
        KERNEL_THREADS
            .initialize_thread(
                tb,
                KernelStackDescriptor {
                    bottom: bot_b,
                    top: top_b,
                    backing: None,
                },
                ferrum_thread_trampoline,
                worker_b,
                0,
                ThreadAddressSpace::KernelOnly,
            )
            .expect("init b");

        KERNEL_THREADS.mark_ready(ta).expect("mark a ready");
        KERNEL_THREADS.mark_ready(tb).expect("mark b ready");
        KERNEL_SCHEDULER
            .enqueue_ready(&KERNEL_THREADS, ta)
            .expect("enqueue a");
        KERNEL_SCHEDULER
            .enqueue_ready(&KERNEL_THREADS, tb)
            .expect("enqueue b");

        // Trigger initial dispatch from idle bootstrap context (`IF=0` across unified switch helper).
        if let Ok(Some(plan)) =
            KERNEL_SCHEDULER.prepare_switch_plan(&KERNEL_THREADS, false, ThreadState::Ready)
        {
            // SAFETY: Switching from idle/bootstrap stack into `ta` via shared FP helper (`D6`).
            unsafe {
                ferrum_kernel::arch::x86_64::fpu::switch_fpu_state(
                    plan.prev_class,
                    plan.prev_fpu_ptr,
                    plan.next_class,
                    plan.next_fpu_ptr,
                );
                ferrum_context_switch(plan.prev_rsp_ptr, plan.next_rsp);
            }
        }

        // Idle loop: wait with `IF=1` for timer IRQs and worker completion.
        let mut idle_iters = 0usize;
        loop {
            STORM_DETECTOR.record_drain_progress(0);
            let sa = KERNEL_THREADS.thread_state(ta);
            let sb = KERNEL_THREADS.thread_state(tb);
            if sa == Ok(ThreadState::Exited) && sb == Ok(ThreadState::Exited) {
                break;
            }
            if idle_iters > 200 {
                emit_fatal_and_halt(EVENT_STAGE, b"wp08 threads did not complete");
            }
            idle_iters += 1;
            // SAFETY: `IF=1` in idle loop; timer IRQ will wake/preempt.
            unsafe {
                core::arch::asm!("sti", "hlt", "cli", options(nomem, nostack));
            }
        }
        // SAFETY: Workers completed; disable IF before final verification & halt.
        unsafe {
            core::arch::asm!("cli", options(nomem, nostack));
        }

        if KERNEL_THREADS.join(ta) != Ok(11) || KERNEL_THREADS.join(tb) != Ok(22) {
            emit_fatal_and_halt(EVENT_STAGE, b"wp08 unexpected join code");
        }
        if WORKER_A_STAGE.load(AtOrd::Acquire) != 2 || WORKER_B_STAGE.load(AtOrd::Acquire) != 2 {
            emit_fatal_and_halt(EVENT_STAGE, b"wp08 worker stages incomplete");
        }
        let stats = KERNEL_SCHEDULER.stats().expect("sched stats");
        if stats.context_switches < 3 || stats.timer_preemptions == 0 {
            emit_fatal_and_halt(EVENT_STAGE, b"wp08 insufficient real switches");
        }
        // 3. Staged Process lifecycle + termination after Thread stop.
        let pid = WP08_PROCS.begin_create(1).expect("begin proc");
        WP08_PROCS.initialize_process(pid).expect("init proc");
        WP08_PROCS
            .attach_domain(&WP08_DOMAINS, pid, dom_b)
            .expect("attach dom_b");
        let tp = KERNEL_THREADS
            .allocate_thread(
                &WP08_DOMAINS,
                dom_b,
                Some(pid.as_process_ref()),
                ThreadPriority::Normal,
            )
            .expect("alloc proc thread");
        KERNEL_THREADS
            .initialize_thread(
                tp,
                KernelStackDescriptor {
                    bottom: bot_p,
                    top: top_p,
                    backing: None,
                },
                ferrum_thread_trampoline,
                user_dummy,
                0,
                ThreadAddressSpace::KernelOnly,
            )
            .expect("init proc thread");
        WP08_PROCS
            .attach_thread(&KERNEL_THREADS, pid, tp)
            .expect("attach proc thread");
        WP08_PROCS
            .commit_process(&WP08_DOMAINS, &KERNEL_THREADS, &KERNEL_SCHEDULER, pid)
            .expect("commit proc");

        let exit_status = WP08_PROCS
            .exit_process(
                &WP08_DOMAINS,
                &KERNEL_THREADS,
                &KERNEL_SCHEDULER,
                &WP08_REV,
                &[&WP08_WAITQ],
                pid,
                0,
            )
            .expect("exit proc");
        if exit_status.state != ProcessState::Exited || !exit_status.domains_reclaimed {
            emit_fatal_and_halt(EVENT_STAGE, b"wp08 process not exited/reclaimed");
        }
        emit_info(b"Wp08SchedVerified");
    }

    #[cfg(feature = "test-wp09-ipc")]
    {
        use core::sync::atomic::{AtomicUsize, Ordering};
        use ferrum_kernel::arch::x86_64::context::ferrum_context_switch;
        use ferrum_kernel::cap::{
            CapScope, RIGHT_READ, ResourceAuditEffect, ResourceIdentity, ResourceKind,
            ResourceRights, RevocationAuthority, TransferCoordinator, TransferMode,
        };
        use ferrum_kernel::domain::{DomainKind, DomainManager};
        use ferrum_kernel::ipc::{
            CompletionOutcome, EndpointAuth, IPC_FLAG_HAS_CAP, IPC_MANAGER, IpcError, IpcMessage,
            IpcWaitCondition, IpcWaitResult, MAX_MESSAGES_PER_DIRECTION,
            MAX_OUTSTANDING_PER_SENDER,
        };
        use ferrum_kernel::proc::ProcessManager;
        use ferrum_kernel::sched::{KERNEL_SCHEDULER, KERNEL_THREADS};
        use ferrum_kernel::thread::{
            KernelStackDescriptor, ThreadAddressSpace, ThreadPriority, ThreadState,
        };

        #[repr(C, align(16))]
        struct Wp09Stack([u8; 16 * 1024]);

        static WP09_REV: RevocationAuthority = RevocationAuthority::new();
        static WP09_DOMAINS: DomainManager = DomainManager::new();
        static WP09_PROCS: ProcessManager = ProcessManager::new();
        static WP09_COORD: TransferCoordinator = TransferCoordinator::new();
        static mut WP09_STACK_A: Wp09Stack = Wp09Stack([0; 16 * 1024]);
        static mut WP09_STACK_B: Wp09Stack = Wp09Stack([0; 16 * 1024]);
        static WP09_STEP: AtomicUsize = AtomicUsize::new(0);

        KERNEL_SCHEDULER.init().expect("sched init");
        IPC_MANAGER.init_runtime().expect("ipc init_runtime");

        let pid_a = WP09_PROCS.begin_create(901).expect("pid_a");
        WP09_PROCS.initialize_process(pid_a).expect("init pid_a");
        let pid_b = WP09_PROCS.begin_create(902).expect("pid_b");
        WP09_PROCS.initialize_process(pid_b).expect("init pid_b");

        let dom_a = WP09_DOMAINS
            .create_domain(DomainKind::User, None)
            .expect("create dom_a");
        let dom_b = WP09_DOMAINS
            .create_domain(DomainKind::User, None)
            .expect("create dom_b");
        WP09_PROCS
            .attach_domain(&WP09_DOMAINS, pid_a, dom_a)
            .expect("attach dom_a");
        WP09_PROCS
            .attach_domain(&WP09_DOMAINS, pid_b, dom_b)
            .expect("attach dom_b");
        let pair = IPC_MANAGER
            .create_channel_pair(&WP09_DOMAINS, &WP09_REV, dom_a, dom_b)
            .expect("create channel pair");

        fn thread_a_fn(_arg: usize) -> i32 {
            WP09_STEP.fetch_add(1, Ordering::AcqRel);
            0
        }
        fn thread_b_fn(_arg: usize) -> i32 {
            WP09_STEP.fetch_add(10, Ordering::AcqRel);
            0
        }

        let init_stack = |stack_ptr: *mut u8| {
            let bot = stack_ptr as usize;
            KernelStackDescriptor {
                bottom: bot,
                top: bot + 16 * 1024,
                backing: None,
            }
        };

        let ta = KERNEL_THREADS
            .allocate_thread(
                &WP09_DOMAINS,
                dom_a,
                Some(pid_a.as_process_ref()),
                ThreadPriority::Normal,
            )
            .expect("alloc ta");
        let tb = KERNEL_THREADS
            .allocate_thread(
                &WP09_DOMAINS,
                dom_b,
                Some(pid_b.as_process_ref()),
                ThreadPriority::Normal,
            )
            .expect("alloc tb");
        // SAFETY: Single-core QEMU test harness executing with validated Kernel invariants.
        let s_a = init_stack(unsafe { core::ptr::addr_of_mut!(WP09_STACK_A.0).cast::<u8>() });
        // SAFETY: Single-core QEMU test harness executing with validated Kernel invariants.
        let s_b = init_stack(unsafe { core::ptr::addr_of_mut!(WP09_STACK_B.0).cast::<u8>() });
        KERNEL_THREADS
            .initialize_thread(
                ta,
                s_a,
                ferrum_thread_trampoline,
                thread_a_fn,
                0,
                ThreadAddressSpace::KernelOnly,
            )
            .expect("init ta");
        KERNEL_THREADS
            .initialize_thread(
                tb,
                s_b,
                ferrum_thread_trampoline,
                thread_b_fn,
                0,
                ThreadAddressSpace::KernelOnly,
            )
            .expect("init tb");
        KERNEL_THREADS.mark_ready(ta).expect("ready ta");
        KERNEL_THREADS.mark_ready(tb).expect("ready tb");
        KERNEL_SCHEDULER
            .enqueue_ready(&KERNEL_THREADS, ta)
            .expect("enq ta");
        KERNEL_SCHEDULER
            .enqueue_ready(&KERNEL_THREADS, tb)
            .expect("enq tb");

        // Run both Kernel-executed Domain threads via unified switch helper (`D6`).
        if let Ok(Some(plan)) =
            KERNEL_SCHEDULER.prepare_switch_plan(&KERNEL_THREADS, false, ThreadState::Ready)
        {
            // SAFETY: switching from bootstrap/idle stack into `ta` (which chains to `tb` and returns).
            unsafe {
                ferrum_kernel::arch::x86_64::fpu::switch_fpu_state(
                    plan.prev_class,
                    plan.prev_fpu_ptr,
                    plan.next_class,
                    plan.next_fpu_ptr,
                );
                ferrum_context_switch(plan.prev_rsp_ptr, plan.next_rsp);
            }
        }
        if WP09_STEP.load(Ordering::Acquire) != 11 {
            emit_fatal_and_halt(EVENT_STAGE, b"wp09 threads did not execute");
        }

        // 1. Cross-Domain send_async + receive + Completion delivery.
        let lease_a = WP09_DOMAINS
            .lookup_lease(dom_a, pair.handle_a)
            .expect("lease_a");
        let lease_b = WP09_DOMAINS
            .lookup_lease(dom_b, pair.handle_b)
            .expect("lease_b");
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

        let msg1 = IpcMessage::from_slice(1, 0, 1001, b"hello-wp09").expect("msg1");
        let comp1 = IPC_MANAGER
            .send_async(&WP09_DOMAINS, &WP09_REV, &auth_a, ta, msg1, None)
            .expect("send1");
        if IPC_MANAGER.poll_completion(comp1).expect("poll1").is_some() {
            emit_fatal_and_halt(EVENT_STAGE, b"wp09 comp1 premature");
        }
        let rec1 = IPC_MANAGER
            .receive(&WP09_DOMAINS, &WP09_REV, &WP09_COORD, &auth_b)
            .expect("recv1")
            .expect("some msg1");
        if rec1.payload_bytes() != b"hello-wp09" || rec1.header.correlation_id != 1001 {
            emit_fatal_and_halt(EVENT_STAGE, b"wp09 payload mismatch");
        }
        if IPC_MANAGER.consume_completion(comp1).expect("consume1") != CompletionOutcome::Completed
        {
            emit_fatal_and_halt(EVENT_STAGE, b"wp09 comp1 not Completed");
        }

        // 2. Bounded queue backpressure & per-Thread fairness.
        let tc = KERNEL_THREADS
            .allocate_thread(
                &WP09_DOMAINS,
                dom_a,
                Some(pid_a.as_process_ref()),
                ThreadPriority::Normal,
            )
            .expect("alloc tc");
        let td = KERNEL_THREADS
            .allocate_thread(
                &WP09_DOMAINS,
                dom_a,
                Some(pid_a.as_process_ref()),
                ThreadPriority::Normal,
            )
            .expect("alloc td");
        let te = KERNEL_THREADS
            .allocate_thread(
                &WP09_DOMAINS,
                dom_a,
                Some(pid_a.as_process_ref()),
                ThreadPriority::Normal,
            )
            .expect("alloc te");
        for i in 0..MAX_OUTSTANDING_PER_SENDER {
            let m = IpcMessage::from_slice(2, 0, i as u64, b"q").expect("qmsg");
            IPC_MANAGER
                .send_async(&WP09_DOMAINS, &WP09_REV, &auth_a, ta, m, None)
                .expect("send quota ta");
        }
        if IPC_MANAGER.send_async(
            &WP09_DOMAINS,
            &WP09_REV,
            &auth_a,
            ta,
            IpcMessage::from_slice(2, 0, 99, b"x").unwrap(),
            None,
        ) != Err(IpcError::SenderQuotaExceeded)
        {
            emit_fatal_and_halt(EVENT_STAGE, b"wp09 quota not enforced");
        }
        let other_senders = [tb, tc, td];
        for (s_idx, s_tid) in other_senders.iter().enumerate() {
            for i in 0..MAX_OUTSTANDING_PER_SENDER {
                let m = IpcMessage::from_slice(2, 0, ((s_idx + 1) * 10 + i as usize) as u64, b"q")
                    .expect("qmsg");
                IPC_MANAGER
                    .send_async(&WP09_DOMAINS, &WP09_REV, &auth_a, *s_tid, m, None)
                    .expect("send quota");
            }
        }
        let s5 = te;
        if IPC_MANAGER.send_async(
            &WP09_DOMAINS,
            &WP09_REV,
            &auth_a,
            s5,
            IpcMessage::from_slice(2, 0, 100, b"x").unwrap(),
            None,
        ) != Err(IpcError::QueueFull)
        {
            emit_fatal_and_halt(EVENT_STAGE, b"wp09 queue full not enforced");
        }
        for _ in 0..MAX_MESSAGES_PER_DIRECTION {
            let _ = IPC_MANAGER
                .receive(&WP09_DOMAINS, &WP09_REV, &WP09_COORD, &auth_b)
                .expect("drain");
        }

        // 3. WaitQueue blocking & wakeup on Readable (real context switch while blocked).
        static WP09_WAIT_EP: core::sync::atomic::AtomicUsize =
            core::sync::atomic::AtomicUsize::new(0);
        static mut WP09_EP_B_COPY: Option<ferrum_kernel::ipc::EndpointId> = None;
        // SAFETY: single-core setup before spawning t_wait.
        unsafe {
            WP09_EP_B_COPY = Some(pair.ep_b);
        }
        fn thread_wait_fn(_arg: usize) -> i32 {
            // SAFETY: initialized before t_wait starts.
            let ep_b = unsafe { WP09_EP_B_COPY.expect("ep_b") };
            // `register_waiter` can publish this Thread as Blocked before returning its plan.
            // Disable timer IRQs before entering it, not after receiving the plan, so the
            // Blocked publication and the following FP/GPR switch are one atomic scheduling
            // transition from the perspective of interrupt-driven preemption.
            // SAFETY: Single-core QEMU test harness executing with validated Kernel invariants.
            unsafe {
                core::arch::asm!("cli", options(nomem, nostack));
            }
            let wres = IPC_MANAGER
                .register_waiter(
                    &KERNEL_THREADS,
                    &KERNEL_SCHEDULER,
                    ep_b,
                    IpcWaitCondition::Readable,
                    0xCAFE,
                    None,
                )
                .expect("register_waiter");
            let IpcWaitResult::Blocked { plan, .. } = wres else {
                // No switch was prepared; restore the normal Kernel Thread IF=1 contract.
                // SAFETY: Single-core QEMU test harness executing with validated Kernel invariants.
                unsafe {
                    core::arch::asm!("sti", options(nomem, nostack));
                }
                return -1;
            };
            WP09_WAIT_EP.store(1, Ordering::Release);
            // SAFETY: IF stayed clear from before waiter registration through Blocked publication
            // and the eager FP/GPR switch. The saved IF=0 context is resumed on wake.
            unsafe {
                ferrum_kernel::arch::x86_64::fpu::switch_fpu_state(
                    plan.prev_class,
                    plan.prev_fpu_ptr,
                    plan.next_class,
                    plan.next_fpu_ptr,
                );
                ferrum_context_switch(plan.prev_rsp_ptr, plan.next_rsp);
                core::arch::asm!("sti", options(nomem, nostack));
            }
            WP09_WAIT_EP.store(2, Ordering::Release);
            0
        }

        let t_wait = KERNEL_THREADS
            .allocate_thread(
                &WP09_DOMAINS,
                dom_b,
                Some(pid_b.as_process_ref()),
                ThreadPriority::Normal,
            )
            .expect("alloc wait thread");
        // SAFETY: Single-core QEMU test harness executing with validated Kernel invariants.
        let s_wait = init_stack(unsafe { core::ptr::addr_of_mut!(WP09_STACK_B.0).cast::<u8>() });
        KERNEL_THREADS
            .initialize_thread(
                t_wait,
                s_wait,
                ferrum_thread_trampoline,
                thread_wait_fn,
                0,
                ThreadAddressSpace::KernelOnly,
            )
            .expect("init wait thread");
        KERNEL_THREADS
            .mark_ready(t_wait)
            .expect("ready wait thread");
        KERNEL_SCHEDULER
            .enqueue_ready(&KERNEL_THREADS, t_wait)
            .expect("enq wait thread");
        if let Ok(Some(plan)) =
            KERNEL_SCHEDULER.prepare_switch_plan(&KERNEL_THREADS, false, ThreadState::Ready)
        {
            // SAFETY: switch to t_wait, which blocks on Readable and switches back (`D6`).
            unsafe {
                ferrum_kernel::arch::x86_64::fpu::switch_fpu_state(
                    plan.prev_class,
                    plan.prev_fpu_ptr,
                    plan.next_class,
                    plan.next_fpu_ptr,
                );
                ferrum_context_switch(plan.prev_rsp_ptr, plan.next_rsp);
            }
        }
        if WP09_WAIT_EP.load(Ordering::Acquire) != 1
            || KERNEL_THREADS.thread_state(t_wait) != Ok(ThreadState::Blocked)
        {
            emit_fatal_and_halt(EVENT_STAGE, b"wp09 waiter did not block");
        }
        let comp_w = IPC_MANAGER
            .send_async_waking(
                &WP09_DOMAINS,
                &WP09_REV,
                &auth_a,
                ta,
                IpcMessage::from_slice(3, 0, 2002, b"wake").unwrap(),
                None,
                &KERNEL_THREADS,
                &KERNEL_SCHEDULER,
            )
            .expect("send wake");
        if let Ok(Some(plan)) =
            KERNEL_SCHEDULER.prepare_switch_plan(&KERNEL_THREADS, false, ThreadState::Ready)
        {
            // SAFETY: switch to woken t_wait, which completes and returns (`D6`).
            unsafe {
                ferrum_kernel::arch::x86_64::fpu::switch_fpu_state(
                    plan.prev_class,
                    plan.prev_fpu_ptr,
                    plan.next_class,
                    plan.next_fpu_ptr,
                );
                ferrum_context_switch(plan.prev_rsp_ptr, plan.next_rsp);
            }
        }
        if WP09_WAIT_EP.load(Ordering::Acquire) != 2 {
            emit_fatal_and_halt(EVENT_STAGE, b"wp09 waiter did not wake");
        }
        let _ = IPC_MANAGER
            .receive(&WP09_DOMAINS, &WP09_REV, &WP09_COORD, &auth_b)
            .expect("recv wake")
            .expect("some wake");
        let _ = IPC_MANAGER.consume_completion(comp_w);

        // 4. Capability Move transfer + receiver-local Handle validation.
        let obj_res = ResourceIdentity::new(ResourceKind::MemoryObject, 0x9000, 1);
        let obj_rights = ResourceRights::new(
            ResourceKind::MemoryObject,
            RIGHT_READ | ferrum_kernel::cap::RIGHT_TRANSFER,
        )
        .unwrap();
        let (src_h, src_c) = WP09_DOMAINS
            .grant_root(&WP09_REV, dom_a, obj_res, obj_rights, CapScope::Full)
            .expect("grant obj");
        let src_l = WP09_DOMAINS.lookup_lease(dom_a, src_h).expect("src_lease");
        let comp_tx = IPC_MANAGER
            .send_with_transfer(
                &WP09_DOMAINS,
                &WP09_REV,
                &WP09_COORD,
                &auth_a,
                ta,
                dom_b,
                src_h,
                src_c,
                &src_l,
                TransferMode::Move,
                IpcMessage::from_slice(4, IPC_FLAG_HAS_CAP, 3003, b"cap").unwrap(),
                None,
            )
            .expect("send_with_transfer");
        let _ = WP09_DOMAINS.release_lease(&WP09_REV, dom_a, src_l);
        let deliv_tx = IPC_MANAGER
            .receive(&WP09_DOMAINS, &WP09_REV, &WP09_COORD, &auth_b)
            .expect("recv tx")
            .expect("some tx");
        let xfer = deliv_tx.transferred_cap.expect("transferred_cap");
        let dst_l = WP09_DOMAINS
            .lookup_lease(dom_b, xfer.handle)
            .expect("dst_lease");
        let mut audit = ResourceAuditEffect;
        let audited_id = WP09_DOMAINS
            .commit_effect(
                &WP09_REV,
                dom_b,
                xfer.handle,
                xfer.cap,
                &dst_l,
                obj_res,
                ResourceRights::new(ResourceKind::MemoryObject, RIGHT_READ).unwrap(),
                &CapScope::Full,
                &mut audit,
            )
            .expect("commit_effect on transferred cap");
        if audited_id != 0x9000 {
            emit_fatal_and_halt(EVENT_STAGE, b"wp09 transferred resource mismatch");
        }
        let _ = WP09_DOMAINS.release_lease(&WP09_REV, dom_b, dst_l);
        let _ = IPC_MANAGER.consume_completion(comp_tx);

        // 5. Peer loss + pending resolution + close_domain_endpoints.
        let comp_pl = IPC_MANAGER
            .send_async(
                &WP09_DOMAINS,
                &WP09_REV,
                &auth_a,
                ta,
                IpcMessage::from_slice(5, 0, 4004, b"pending").unwrap(),
                None,
            )
            .expect("send before close");
        let _ = WP09_DOMAINS.release_lease(&WP09_REV, dom_a, lease_a);
        let _ = WP09_DOMAINS.release_lease(&WP09_REV, dom_b, lease_b);
        let _ = IPC_MANAGER
            .close_endpoint(
                Some(&WP09_DOMAINS),
                Some(&WP09_COORD),
                Some(&WP09_REV),
                pair.ep_b,
            )
            .expect("close ep_b");
        if IPC_MANAGER.consume_completion(comp_pl).expect("consume pl")
            != CompletionOutcome::PeerLost
        {
            emit_fatal_and_halt(EVENT_STAGE, b"wp09 pending op not PeerLost");
        }
        let lease_a2 = WP09_DOMAINS
            .lookup_lease(dom_a, pair.handle_a)
            .expect("lease_a2");
        let auth_a2 = EndpointAuth {
            domain: dom_a,
            endpoint: pair.ep_a,
            handle: pair.handle_a,
            cap: pair.cap_a,
            lease: &lease_a2,
        };
        if IPC_MANAGER.send_async(
            &WP09_DOMAINS,
            &WP09_REV,
            &auth_a2,
            ta,
            IpcMessage::from_slice(5, 0, 4005, b"after").unwrap(),
            None,
        ) != Err(IpcError::EndpointClosed)
        {
            emit_fatal_and_halt(EVENT_STAGE, b"wp09 send after close not rejected");
        }
        let _ = WP09_DOMAINS.release_lease(&WP09_REV, dom_a, lease_a2);
        let _ = IPC_MANAGER.close_domain_endpoints(
            Some(&WP09_DOMAINS),
            Some(&WP09_COORD),
            Some(&WP09_REV),
            dom_a,
        );
        emit_info(b"Wp09IpcVerified");
    }
}
