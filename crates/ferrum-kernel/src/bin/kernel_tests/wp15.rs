// SPDX-License-Identifier: GPL-2.0-or-later

//! Shared Ring 3 Ferrum Native Shell launcher and Console IPC service loop (`WP-15`).
//!
//! Used by both `test-wp15-console` (with `test_mode = true` and `SelfTest` granted)
//! and production `kernel-image` when `ferrum.shell=1` is passed on the boot cmdline
//! (with `test_mode = false` and `SelfTest` NOT granted).

use core::sync::atomic::Ordering;

use ferrum_abi::console::{
    BOOTSTRAP_FLAG_NONE, BOOTSTRAP_FLAG_TEST_MODE, CONSOLE_MSG_KIND_BOOTSTRAP, CONSOLE_OP_READ,
    CONSOLE_PROTO_MAGIC, CONSOLE_PROTO_VERSION_1, CTRL_CAP_VIEW, ConsoleBootstrapCaps,
    ConsoleResponseHeader, READ_STATUS_NO_DATA,
};
use ferrum_abi::{as_bytes, from_bytes};
use ferrum_kernel::arch::x86_64::cpu::enable_syscall_msrs;
use ferrum_kernel::arch::x86_64::cpu_local::install_wp10_cpu_local;
use ferrum_kernel::arch::x86_64::gdt_tss::{KERNEL_TSS_SELECTOR, install_runtime_gdt};
use ferrum_kernel::boot::published_contract;
use ferrum_kernel::cap::{
    CapScope, RIGHT_CONTROL, RIGHT_QUERY, RIGHT_READ, RIGHT_USE, RIGHT_WRITE, ResourceIdentity,
    ResourceRights,
};
use ferrum_kernel::console::service::{
    console_resource_identity, dispatch_console_request, self_test_resource_identity,
    sys_diag_resource_identity,
};
use ferrum_kernel::diag::buffer::EVENT_STAGE;
use ferrum_kernel::domain::DomainKind;
use ferrum_kernel::ipc::{EndpointAuth, IpcMessage};
use ferrum_kernel::loader::{LoadUserParams, load_and_spawn_user_process};
use ferrum_kernel::pmm::FrameExtentHandle;
use ferrum_kernel::runtime::{self, KernelInspectProvider, emit_fatal_and_halt, emit_info};
use ferrum_kernel::syscall::{
    ABI_VERSION_1, MAX_ABI_INLINE_PAYLOAD, UserBootInfo, pack_cap_token, pack_handle_token,
};
use ferrum_kernel::thread::{KernelStackDescriptor, ThreadPriority, ThreadState};
use ferrum_kernel::vmm::paging::X86Tlb;
use ferrum_kernel::vmm::{HhdmPageAccessor, KERNEL_VMM};

const SHELL_KSTACK_SIZE: usize = 64 * 1024;
#[repr(align(16))]
struct ShellStack([u8; SHELL_KSTACK_SIZE]);
static mut WP15_SHELL_KSTACK: ShellStack = ShellStack([0u8; SHELL_KSTACK_SIZE]);

/// Hard bound on IPC round-trips serviced per Shell invocation.
const MAX_CONSOLE_IPC_LOOPS: usize = 500_000;

/// Launches `ferrum-shell.elf` at CPL=3 and services its narrow Console IPC channel.
pub fn run_ferrum_shell_session(
    staged_elf: (FrameExtentHandle, usize),
    init_runtime_subsystems: bool,
    test_mode: bool,
    allow_rx_probe: bool,
    syscall_entry: unsafe extern "C" fn(),
    user_enter: unsafe extern "C" fn(*const ferrum_kernel::syscall::SyscallFrame) -> !,
    emit_fpu: fn(&ferrum_kernel::arch::x86_64::fpu::FpuReadySnapshot),
) {
    emit_info(if test_mode {
        b"Wp15ShellStarting mode=test" as &[u8]
    } else {
        b"Wp15ShellStarting mode=prod"
    });

    if init_runtime_subsystems {
        if install_runtime_gdt().is_err() {
            emit_fatal_and_halt(EVENT_STAGE, b"wp15 runtime gdt failed");
        }
        // SAFETY: Single-core BSP reading static stack base address without creating a reference.
        let kstack_bottom = unsafe { core::ptr::addr_of!(WP15_SHELL_KSTACK.0) as usize };
        let kstack_top = kstack_bottom + SHELL_KSTACK_SIZE;
        if install_wp10_cpu_local(KERNEL_TSS_SELECTOR, kstack_top as u64).is_err() {
            emit_fatal_and_halt(EVENT_STAGE, b"wp15 cpu local failed");
        }
        let fpu_snap = ferrum_kernel::arch::x86_64::fpu::init_bsp_fpu()
            .unwrap_or_else(|_| emit_fatal_and_halt(EVENT_STAGE, b"wp15 fpu init failed"));
        emit_fpu(&fpu_snap);
        let lstar = syscall_entry as *const () as usize as u64;
        if enable_syscall_msrs(lstar).is_err() {
            emit_fatal_and_halt(EVENT_STAGE, b"wp15 syscall msrs failed");
        }
        if runtime::IPC.init().is_err() {
            emit_fatal_and_halt(EVENT_STAGE, b"wp15 ipc init failed");
        }
        if runtime::SCHED.init().is_err() {
            emit_fatal_and_halt(EVENT_STAGE, b"wp15 sched init failed");
        }
    }

    let adm = match ferrum_kernel::arch::x86_64::fpu::check_user_admission() {
        Ok(a) => a,
        Err(_) => {
            emit_info(b"UserAdmissionDenied mode=None");
            return;
        }
    };

    let peer_dom = runtime::DOMAINS
        .create_domain(DomainKind::KernelWorker, None)
        .unwrap_or_else(|_| emit_fatal_and_halt(EVENT_STAGE, b"wp15 peer domain failed"));
    runtime::PEER_DOM_SLOT.store(peer_dom.slot_idx() as u64, Ordering::Release);
    runtime::PEER_DOM_GEN.store(peer_dom.generation() as u64, Ordering::Release);

    let (staged_ext, staged_len) = staged_elf;
    let contract = published_contract()
        .unwrap_or_else(|| emit_fatal_and_halt(EVENT_STAGE, b"wp15 no boot contract"));
    let hhdm = contract
        .hhdm_offset
        .unwrap_or_else(|| emit_fatal_and_halt(EVENT_STAGE, b"wp15 no hhdm"));
    let staged_va = hhdm
        .checked_add(staged_ext.start_phys())
        .unwrap_or_else(|| emit_fatal_and_halt(EVENT_STAGE, b"wp15 staged va overflow"));
    // SAFETY: `staged_ext` is exclusively owned PMM RAM mapped in HHDM and sized `>= staged_len`.
    let elf_bytes = unsafe { core::slice::from_raw_parts(staged_va as *const u8, staged_len) };
    let mut accessor = HhdmPageAccessor {
        hhdm_offset: hhdm,
        phys_limit: contract.phys_addr_width.exclusive_limit(),
    };
    let placeholder_binfo = UserBootInfo {
        size: 64,
        version: ABI_VERSION_1,
        abi_version: ABI_VERSION_1,
        flags: 0,
        diag_handle: 0,
        diag_cap: 0,
        ipc_ep_handle: 0,
        ipc_ep_cap: 0,
        heap_base: 0,
        reserved: 0,
    };

    // SAFETY: Single-core BSP reading static stack base address without creating a reference.
    let kstack_bottom = unsafe { core::ptr::addr_of!(WP15_SHELL_KSTACK.0) as usize };
    let kstack_top = kstack_bottom + SHELL_KSTACK_SIZE;
    let fpu_handle = runtime::allocate_user_fpu_state(hhdm, adm);
    let loaded = KERNEL_VMM
        .with_vmm(|vmm| {
            ferrum_kernel::pmm::KERNEL_PMM.with_allocator(|pmm| {
                load_and_spawn_user_process(
                    pmm,
                    vmm,
                    &mut accessor,
                    &X86Tlb,
                    &runtime::DOMAINS,
                    &runtime::REVOCATION,
                    &runtime::PROCS,
                    &runtime::THREADS,
                    &runtime::SCHED,
                    LoadUserParams {
                        service_tag: 0x1500,
                        elf_bytes,
                        hhdm_offset: hhdm,
                        kstack: KernelStackDescriptor {
                            bottom: kstack_bottom,
                            top: kstack_top,
                            backing: None,
                        },
                        trampoline: runtime::ring3_trampoline,
                        user_enter: user_enter as *const () as usize,
                        priority: ThreadPriority::Normal,
                        boot_info: placeholder_binfo,
                        fpu_state: Some(fpu_handle),
                    },
                )
            })
        })
        .ok()
        .and_then(|r| r.ok())
        .and_then(|r| r.ok())
        .unwrap_or_else(|| emit_fatal_and_halt(EVENT_STAGE, b"wp15 shell load failed"));

    // Grant independent least-privilege Capabilities (D-06, D-07, D-08, FNC-V-05).
    // Power authority is intentionally NOT granted by default.
    let grant = |res: ResourceIdentity, bits, scope| {
        let rights = ResourceRights::new(res.kind, bits)
            .unwrap_or_else(|_| emit_fatal_and_halt(EVENT_STAGE, b"wp15 rights failed"));
        runtime::DOMAINS
            .grant_root(&runtime::REVOCATION, loaded.domain, res, rights, scope)
            .unwrap_or_else(|_| emit_fatal_and_halt(EVENT_STAGE, b"wp15 grant failed"))
    };
    let (cq_h, cq_c) = grant(console_resource_identity(), RIGHT_QUERY, CapScope::Full);
    let (cw_h, cw_c) = grant(console_resource_identity(), RIGHT_WRITE, CapScope::Full);
    let (cr_h, cr_c) = grant(console_resource_identity(), RIGHT_READ, CapScope::Full);
    let (cc_h, cc_c) = grant(
        console_resource_identity(),
        RIGHT_CONTROL,
        CapScope::Badge(CTRL_CAP_VIEW),
    );
    let (sd_h, sd_c) = grant(sys_diag_resource_identity(), RIGHT_QUERY, CapScope::Full);
    let st_opt = if test_mode {
        Some(grant(
            self_test_resource_identity(),
            RIGHT_USE,
            CapScope::Full,
        ))
    } else {
        // Production shell never receives SelfTest authority.
        None
    };

    let pair = runtime::IPC
        .create_channel_pair(
            &runtime::DOMAINS,
            &runtime::REVOCATION,
            loaded.domain,
            peer_dom,
        )
        .unwrap_or_else(|_| emit_fatal_and_halt(EVENT_STAGE, b"wp15 channel pair failed"));
    let peer_thread = runtime::THREADS
        .allocate_thread(&runtime::DOMAINS, peer_dom, None, ThreadPriority::Normal)
        .unwrap_or_else(|_| emit_fatal_and_halt(EVENT_STAGE, b"wp15 peer thread failed"));

    runtime::write_user_boot_info(
        &loaded,
        &accessor,
        hhdm,
        UserBootInfo {
            size: 64,
            version: ABI_VERSION_1,
            abi_version: ABI_VERSION_1,
            flags: 0,
            diag_handle: 0,
            diag_cap: 0,
            ipc_ep_handle: pack_handle_token(pair.handle_a),
            ipc_ep_cap: pack_cap_token(pair.cap_a),
            heap_base: 0,
            reserved: 0,
        },
    );
    runtime::USER_EXIT_CODE.store(u64::MAX, Ordering::Release);
    runtime::PROC_SLOT.store(loaded.process.slot_idx() as u64, Ordering::Release);
    runtime::PROC_GEN.store(loaded.process.generation() as u64, Ordering::Release);
    runtime::ACTIVE.store(true, Ordering::Release);

    // First switch runs `ferrum-shell` until it blocks waiting for bootstrap caps.
    let init_plan = runtime::SCHED
        .prepare_switch_plan(&runtime::THREADS, false, ThreadState::Ready)
        .ok()
        .flatten()
        .unwrap_or_else(|| emit_fatal_and_halt(EVENT_STAGE, b"wp15 switch plan failed"));
    // SAFETY: Single-core dispatch with `IF=0` and no locks held.
    unsafe {
        runtime::apply_switch_plan_and_switch(init_plan);
    }
    if runtime::THREADS.thread_state(loaded.thread) != Ok(ThreadState::Blocked) {
        emit_fatal_and_halt(EVENT_STAGE, b"wp15 shell did not block for bootstrap");
    }

    let bcaps = ConsoleBootstrapCaps {
        magic: CONSOLE_PROTO_MAGIC,
        version: CONSOLE_PROTO_VERSION_1,
        msg_kind: CONSOLE_MSG_KIND_BOOTSTRAP,
        flags: if test_mode {
            BOOTSTRAP_FLAG_TEST_MODE
        } else {
            BOOTSTRAP_FLAG_NONE
        },
        reserved: 0,
        console_query_h: pack_handle_token(cq_h),
        console_query_c: pack_cap_token(cq_c),
        console_write_h: pack_handle_token(cw_h),
        console_write_c: pack_cap_token(cw_c),
        console_read_h: pack_handle_token(cr_h),
        console_read_c: pack_cap_token(cr_c),
        console_ctrl_h: pack_handle_token(cc_h),
        console_ctrl_c: pack_cap_token(cc_c),
        sys_diag_h: pack_handle_token(sd_h),
        sys_diag_c: pack_cap_token(sd_c),
        self_test_h: st_opt.map(|(h, _)| pack_handle_token(h)).unwrap_or(0),
        self_test_c: st_opt.map(|(_, c)| pack_cap_token(c)).unwrap_or(0),
        power_h: 0,
        power_c: 0,
    };

    let send_and_switch = |payload: &[u8], tag: u64| {
        let lease = runtime::DOMAINS
            .lookup_lease(peer_dom, pair.handle_b)
            .unwrap_or_else(|_| emit_fatal_and_halt(EVENT_STAGE, b"wp15 peer send lease failed"));
        let auth = EndpointAuth {
            domain: peer_dom,
            endpoint: pair.ep_b,
            handle: pair.handle_b,
            cap: pair.cap_b,
            lease: &lease,
        };
        let msg = IpcMessage::from_slice(1, 0, tag, payload)
            .unwrap_or_else(|_| emit_fatal_and_halt(EVENT_STAGE, b"wp15 ipc msg failed"));
        let comp = runtime::IPC
            .send_async_waking(
                &runtime::DOMAINS,
                &runtime::REVOCATION,
                &auth,
                peer_thread,
                msg,
                None,
                &runtime::THREADS,
                &runtime::SCHED,
            )
            .unwrap_or_else(|_| emit_fatal_and_halt(EVENT_STAGE, b"wp15 send_waking failed"));
        let _ = runtime::DOMAINS.release_lease(&runtime::REVOCATION, peer_dom, lease);

        let plan = runtime::SCHED
            .prepare_switch_plan(&runtime::THREADS, false, ThreadState::Ready)
            .ok()
            .flatten()
            .unwrap_or_else(|| emit_fatal_and_halt(EVENT_STAGE, b"wp15 resume plan failed"));
        // SAFETY: Single-core dispatch with `IF=0` and no locks held.
        unsafe {
            runtime::apply_switch_plan_and_switch(plan);
        }
        // Consume completed send token once peer received the message so completion table stays clear.
        let _ = runtime::IPC.consume_completion(comp);
    };

    // Send bootstrap capabilities.
    send_and_switch(as_bytes(&bcaps), 0);

    let inspector = KernelInspectProvider;
    let mut resp_buf = [0u8; MAX_ABI_INLINE_PAYLOAD];

    for iter in 0..MAX_CONSOLE_IPC_LOOPS {
        if runtime::THREADS.thread_state(loaded.thread) == Ok(ThreadState::Exited) {
            break;
        }
        // Drain bounded Console TX/RX/GOP work outside locks.
        runtime::CONSOLE_CORE.step_all_bounded();

        let lease = runtime::DOMAINS
            .lookup_lease(peer_dom, pair.handle_b)
            .unwrap_or_else(|_| emit_fatal_and_halt(EVENT_STAGE, b"wp15 peer recv lease failed"));
        let auth = EndpointAuth {
            domain: peer_dom,
            endpoint: pair.ep_b,
            handle: pair.handle_b,
            cap: pair.cap_b,
            lease: &lease,
        };
        let req_opt = runtime::IPC
            .receive(
                &runtime::DOMAINS,
                &runtime::REVOCATION,
                &runtime::COORD,
                &auth,
            )
            .ok()
            .flatten();
        let _ = runtime::IPC.wake_recv_completion_waiters(
            pair.ep_b,
            &runtime::THREADS,
            &runtime::SCHED,
        );
        let _ = runtime::DOMAINS.release_lease(&runtime::REVOCATION, peer_dom, lease);

        let Some(req_msg) = req_opt else {
            break;
        };

        // Process request strictly using Kernel-verified `loaded.domain`.
        let resp_len = dispatch_console_request(
            &runtime::CONSOLE_CORE,
            &runtime::DOMAINS,
            &runtime::REVOCATION,
            &inspector,
            loaded.domain,
            test_mode,
            allow_rx_probe,
            req_msg.payload_bytes(),
            &mut resp_buf,
        );
        // Progress Console backends right after enqueue so Serial/GOP drain deterministically.
        runtime::CONSOLE_CORE.step_all_bounded();
        // Flush any remaining queued Serial TX bytes so interactive prompts appear immediately.
        for _ in 0..16 {
            let pending = runtime::CONSOLE_CORE
                .with_serial_tx(|s| s.queued_len())
                .unwrap_or(0);
            if pending == 0 {
                break;
            }
            runtime::CONSOLE_CORE.step_all_bounded();
        }
        // On fast KVM runs, add a bounded short re-poll pause after an empty Read response so
        // tight Ring 3 polling does not exhaust `DEFAULT_MAX_IDLE_POLLS` between host serial chunks.
        // `ConsoleCore::read_nonblocking` and `dispatch_console_request` remain strictly immediate.
        if resp_len >= core::mem::size_of::<ConsoleResponseHeader>()
            && let Ok(hdr) = from_bytes::<ConsoleResponseHeader>(
                &resp_buf[..core::mem::size_of::<ConsoleResponseHeader>()],
            )
            && hdr.op == CONSOLE_OP_READ
            && hdr.detail_code == READ_STATUS_NO_DATA
        {
            for _ in 0..32 {
                let rx_pending = runtime::CONSOLE_CORE
                    .with_serial_rx(|r| r.poll_hardware().unwrap_or(0) + r.buffered_len())
                    .unwrap_or(0);
                if rx_pending > 0 {
                    break;
                }
                for _ in 0..256 {
                    core::hint::spin_loop();
                }
            }
        }
        send_and_switch(&resp_buf[..resp_len], (iter as u64) + 1);
    }

    // Drain any final queued output to Serial & GOP before reporting verification.
    for _ in 0..64 {
        let tx_q = runtime::CONSOLE_CORE
            .with_serial_tx(|s| s.queued_len())
            .unwrap_or(0);
        let gop_q = runtime::CONSOLE_CORE
            .with_gop(|g| g.queued_len())
            .unwrap_or(0);
        if tx_q == 0 && gop_q == 0 {
            break;
        }
        runtime::CONSOLE_CORE.step_all_bounded();
    }

    if runtime::THREADS.thread_state(loaded.thread) != Ok(ThreadState::Exited)
        || runtime::USER_EXIT_CODE.load(Ordering::Acquire) != 0
    {
        emit_fatal_and_halt(EVENT_STAGE, b"wp15 shell did not exit cleanly");
    }
    emit_info(if test_mode {
        b"Wp15ConsoleVerified" as &[u8]
    } else {
        b"Wp15ProdShellVerified"
    });
}
