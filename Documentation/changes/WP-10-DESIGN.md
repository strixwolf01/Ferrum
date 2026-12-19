# WP-10 — Syscall ABI & Userspace Runtime Design

**Work Package:** WP-10  
**Status:** Design-only (`NOT STARTED` for implementation; **WP-09** is `ACCEPTED / CLOSED` at `a4aa2726d4bee7f009b5e4bdb4bee137c22c3d56`).  
**Baseline Commit:** `a4aa2726d4bee7f009b5e4bdb4bee137c22c3d56` (`dev` == `origin/dev`; `main` == `origin/main` at `c3572932ca7a902c2337ad5c64b0800b53bd255e`).  
**Normative Contracts:**
- [AC-01 Identity & Authority](../architecture/docs/CONTRACTS/01-identity-authority.md)
- [AC-02 Process & Execution](../architecture/docs/CONTRACTS/02-process-execution.md)
- [AC-03 Memory](../architecture/docs/CONTRACTS/03-memory.md)
- [AC-04 IPC](../architecture/docs/CONTRACTS/04-ipc.md)
- [AC-06 Boot, Platform & Scheduler](../architecture/docs/CONTRACTS/06-boot-platform-scheduler.md)
- [AC-07 Userspace ABI & Security](../architecture/docs/CONTRACTS/07-userspace-abi-security.md)
- [AC-08 Vertical Slice Verification](../architecture/docs/CONTRACTS/08-vertical-slice-verification.md)
- [AC-09 P0 Closure](../architecture/docs/CONTRACTS/09-p0-closure.md)
- [FREEZE-01 Kernel Core](../architecture/docs/CONTRACTS/FREEZE-01-kernel-core.md)
- [Implementation Plan](../architecture/docs/IMPLEMENTATION-PLAN.md)

---

## 1. Executive Summary & Scope

WP-10 establishes the first Ring 3 execution boundary for Ferrum on single-core x86_64:
1. **x86_64 `SYSCALL` / `SYSRETQ` / `IRETQ` boundary** with MSR setup (`IA32_STAR`, `IA32_LSTAR`, `IA32_FMASK`, `IA32_EFER.SCE`), Ring 3 GDT selectors, per-Thread Kernel stack switching, and an NMI-safe `swapgs` protocol.
2. **Fault-contained User Memory Access** (`copy_from_user` / `copy_to_user`) using VMM mapping-pinning (`copy_pins`), bounded Kernel staging buffers, and `#PF` landing-pad recovery.
3. **Minimal Experimental Syscall Surface (`v1`)** covering ABI discovery, Thread/Process termination, Handle closure, diagnostic output capability commit, and WP-09 IPC operations.
4. **Constrained Static ELF64 Loader** loading static-linked `ET_EXEC` images from `BootContract.modules` (or test-gated embedded images) into staged `Process` / `AddressSpace` instances.
5. **Native Static-Linked Rust Userspace Runtime** (`ferrum-rt`) independent of Kernel internal Rust types.
6. **QEMU/OVMF Live Ring 3 Proof** (`test-wp10-user`) exercising real `CPL=3 -> CPL=0 -> CPL=3` transitions, user-copy fault containment, capability enforcement, and cross-Domain IPC.

**This document is a design specification only.** No Kernel, assembly, loader, or runtime code is implemented here.

---

## 2. Exact Baseline & Dependency Audit

Every dependency in `crates/ferrum-kernel/src/` was audited directly at `a4aa2726d4bee7f009b5e4bdb4bee137c22c3d56`:

| Subsystem / Artifact | Exact Path & Key Symbols | Classification | Notes for WP-10 |
|---|---|---|---|
| **GDT & TSS** | `crates/ferrum-kernel/src/arch/x86_64/entry.S` (`_kernel_gdt`, 9 entries / 72 B), `gdt_tss.rs` (`KERNEL_CODE_SELECTOR = 0x28`, `KERNEL_DATA_SELECTOR = 0x30`, `KERNEL_TSS_SELECTOR = 0x38`, `Tss64`, `validate_kernel_gdt_and_tss`), `scripts/check-kernel-elf.py` | **2 — Implemented, insufficient for WP-10** | `_kernel_gdt` has no DPL=3 selectors, and `check-kernel-elf.py` asserts the 9-entry ELF `_kernel_gdt`. WP-10 must switch to a runtime 12-entry GDT after boot validation. |
| **Entry, IDT & Exceptions** | `crates/ferrum-kernel/src/arch/x86_64/exceptions.S` (`_exception_common`, `_nmi_entry` on IST2, `_irq_common`), `idt.rs` (`FINAL_IDT`, `ExceptionFrame`, `IDT_GATE_TYPE_INTERRUPT = 0x8E`), `bin/kernel.rs` (`ferrum_exception_fatal`, `ferrum_nmi_emergency`) | **2 — Implemented, insufficient for WP-10** | All gates are DPL=0 (`0x8E`). `_nmi_entry` uses IST2 without `swapgs`. `_exception_common` halts on all faults (no `#PF` user-copy recovery or Ring 3 fault termination). |
| **CPU & MSRs** | `crates/ferrum-kernel/src/arch/x86_64/cpu.rs` (`probe_and_validate_cpu`, `ensure_nx_enabled`, `IA32_EFER`, `CR0_WP`, `CR4_PCIDE == 0`) | **2 — Implemented, insufficient for WP-10** | `IA32_EFER.SCE`, `IA32_STAR`, `IA32_LSTAR`, and `IA32_FMASK` are not configured. |
| **CPU-Local & GS** | `crates/ferrum-kernel/src/arch/x86_64/cpu_local.rs` (`BootCpuLocal`, `BOOT_CPU_LOCAL`, `install_boot_gs`) | **2 — Implemented, insufficient for WP-10** | Writes `IA32_GS_BASE = &BOOT_CPU_LOCAL` and `IA32_KERNEL_GS_BASE = 0` with no `swapgs` and no current-Thread / Kernel-RSP / user-copy recovery fields. |
| **Context Switch & Scheduler** | `crates/ferrum-kernel/src/arch/x86_64/context.rs` (`SavedKernelContext`, `ferrum_context_switch`), `sched/mod.rs` (`KERNEL_SCHEDULER`, `Scheduler::prepare_switch`, `current_thread`) | **2 — Implemented, insufficient for WP-10** | `prepare_switch` does not update `TSS.rsp0`, `CpuLocal.current_kernel_rsp`, `CR3`, or `IA32_FS_BASE`. |
| **Thread & Kernel Stack** | `crates/ferrum-kernel/src/thread/mod.rs` (`ThreadManager`, `KERNEL_THREADS`, `ThreadSlot`, `ThreadAddressSpace`, `KernelStackDescriptor`, `initialize_thread`) | **2 — Implemented, insufficient for WP-10** | Supports only `KernelThreadEntry` (`fn(usize) -> i32`); lacks Ring 3 entry frame / `UserEntryContext` and per-Thread TLS base. |
| **Process & Domain** | `crates/ferrum-kernel/src/proc/mod.rs` (`ProcessManager`: `begin_create`, `initialize_process`, `attach_domain`, `attach_thread`, `commit_process`, `exit_process_with_ipc`), `domain/mod.rs` (`DomainManager`) | **1 — Implemented and tested** | Ready for WP-10 staged Process publication; `DomainKind::User` already exists. |
| **PMM & VMM** | `crates/ferrum-kernel/src/pmm/allocator.rs` (`pin`, `unpin`), `vmm/mod.rs` (`KERNEL_VMM`, `AddressSpaceHandle`, `map_user_range`, `activate`, `pin_for_thread`, `unpin_for_thread`), `vmm/fault.rs` (`classify_page_fault`) | **2 — Implemented, insufficient for WP-10** | Has `AddressSpacePin` (`thread_refs`) and PMM extent pinning, but lacks page-range `copy_pins` / user-copy pinning API. |
| **Sync Hooks** | `crates/ferrum-kernel/src/sync/mod.rs` (`check_may_user_copy` calling `check_may_block`) | **1 — Implemented and tested** | Provides lockdep/preemption guard before user-copy. |
| **Handle, Cap & IPC** | `crates/ferrum-kernel/src/cap/` (`DomainAuthority`, `commit_effect`), `ipc/mod.rs` (`IPC_MANAGER`, `send_async`, `send_with_transfer`, `receive`, `register_waiter`, `consume_completion`, `cancel_submission`) | **1 — Implemented and tested** | WP-07 and WP-09 accepted and closed. |
| **Boot Modules & ELF64** | `crates/ferrum-kernel/src/boot/limine.rs` (`MODULE_REQUEST`, `BootContract.modules: BootModuleList`, `derive_elf64_loaded_image_size`) | **3/4 — Partially defined, loader missing** | `BootContract.modules` stages `PhysRange` + `BootModule` ownership, but no user ELF64 loader exists. |
| **User-Copy (`copyin`/`copyout`)** | `sync::check_may_user_copy` stub only | **4 — Missing WP-10 deliverable** | Must be implemented in WP-10. |
| **Userspace Runtime & Loader** | None in `crates/` | **4 — Missing WP-10 deliverable** | Requires `ferrum-rt` (or `crates/ferrum-rt`) + static ELF64 loader. |
| **Toolchain & QEMU/OVMF** | `rust-toolchain.toml` (`1.100.1`), `.cargo/config.toml` (`x86_64-unknown-none`, `no-redzone=yes`), `scripts/verify-qemu-runtime.py` | **1 — Implemented and tested** | Feature-gated boot verification pattern (`test-wp10-user`) ready to extend. |
| **Dynamic Linking / POSIX / SMP / COW** | — | **5 — Explicitly deferred** | Excluded by `FREEZE-01` §4. |

---

## 3. Architecture Decisions & Rationale

| ID | Status | Decision | Rationale |
|---|---|---|---|
| **WP10-01** | **Frozen** (`AC-09` §10) | Register convention: `RAX` = syscall#, `RDI, RSI, RDX, R10, R8, R9` = args 1–6, `RAX` = status (`0` ok, nonzero error), `RDX` = optional scalar result, `RCX`/`R11` clobbered. | Preserves `AC-09` §10 and `SYS-001`. |
| **WP10-02** | **Proposed WP-10** | Runtime 12-entry GDT (`RUNTIME_GDT`) loaded during WP-10 CPU init, keeping indices 0–8 identical to `_kernel_gdt` (`0x28` Kernel CS, `0x30` Kernel DS, `0x38` TSS) and adding `0x48` (32-bit user placeholder), `0x53` (`USER_DATA_SELECTOR`, DPL=3), `0x5B` (`USER_CODE_SELECTOR`, DPL=3). `IA32_STAR = (0x0048 << 48) \| (0x0028 << 32)`. | Matches `SYSRETQ` hardware arithmetic (`CS = base+16 \| 3 = 0x5B`, `SS = base+8 \| 3 = 0x53`) without breaking `scripts/check-kernel-elf.py`. |
| **WP10-03** | **Proposed WP-10** | `IA32_GS_BASE` bit-63 inspection in `_nmi_entry` (and all IST/exception entries) via `rdmsr 0xC000_0101`: if `bit 63 == 0` (user/zero GS active), execute `swapgs` before accessing `CpuLocal`. | Handles the `SYSCALL` and `SYSRETQ` `swapgs` windows unconditionally at any `RIP` without fragile RIP-range tables. |
| **WP10-04** | **Proposed WP-10** | Extend `VmmManager` with `pin_user_copy_range` / `unpin_user_copy_range` (`copy_pins` on `MappingRecord` / `AddressSpaceSlot`) + per-CPU `UserCopyRecovery` `#PF` landing pad (`_user_copy_bytes`). | Prevents `unmap`/`destroy` races (`MEM-007`) while keeping locks dropped during user copy and containing `#PF`. |
| **WP10-05** | **Proposed WP-10** | Constrained static `ELF64` (`ET_EXEC`, `EM_X86_64`, `PT_LOAD` only, max 4 segments, `W^X`, no `PT_INTERP`/`PT_DYNAMIC`/relocations) loaded from `BootContract.modules` (or test-only embedded bytes). | Reuses `boot/limine.rs` ELF64 discipline with zero dynamic-linker surface. |
| **WP10-06** | **Proposed WP-10** | Minimal 10-syscall experimental `v1` surface (`ABI_INFO`, `THREAD_EXIT`, `PROC_EXIT`, `HANDLE_CLOSE`, `DIAG_WRITE`, `IPC_SEND`, `IPC_RECV`, `IPC_POLL_COMPLETION`, `IPC_CONSUME_COMPLETION`, `IPC_WAIT`, `IPC_CANCEL` — 11 entries). | Smallest set covering discovery, Ring 3 lifecycle, `AUTH-001` effect commit, and WP-09 async IPC. |
| **WP10-07** | **Proposed WP-10** | Standalone `no_std` userspace crate `crates/ferrum-rt` using `x86_64-unknown-none` static-linked PIE-free `ET_EXEC` user linker script (`0x0000_0000_0040_0000` base), fixed bounded bump/slab heap, and `FS`-base TLS. | Keeps Runtime decoupled from Kernel internal Rust types (`ABI-001`). |

---

## 4. Syscall Entry/Return State Machine

### 4.1 MSR & Selector Configuration
- `IA32_EFER` (`0xC000_0080`): enable `SCE` (`bit 0`) alongside `NXE` (`bit 11`).
- `IA32_STAR` (`0xC000_0081`): `((0x0048u64) << 48) | ((0x0028u64) << 32)`.
  - `SYSCALL`: `CS = 0x28`, `SS = 0x30`, `CPL = 0`.
  - `SYSRETQ`: `CS = (0x48 + 16) | 3 = 0x5B`, `SS = (0x48 + 8) | 3 = 0x53`, `CPL = 3`.
- `IA32_LSTAR` (`0xC000_0082`): virtual address of `_syscall_entry` (`0xffffffff80...`).
- `IA32_FMASK` (`0xC000_0084`): `0x0004_7700` — masks `TF` (`1<<8`), `IF` (`1<<9`), `DF` (`1<<10`), `IOPL` (`3<<12`), `NT` (`1<<14`), `RF` (`1<<16`), `AC` (`1<<18`).

### 4.2 Entry & Return State Diagram
```text
[Ring 3 User] --SYSCALL (RCX=RIP, R11=RFLAGS, IF=0, DF=0, CS=0x28, SS=0x30)-->
  [_syscall_entry]
     |  1. swapgs                       (IA32_GS_BASE := &CPU_LOCAL, IA32_KERNEL_GS_BASE := user_gs)
     |  2. mov gs:[USER_RSP_SCRATCH], rsp
     |  3. mov rsp, gs:[CURRENT_KERNEL_RSP]
     |  4. Build SyscallFrame on Kernel stack (SS=0x53, user RSP, R11, CS=0x5B, RCX, RAX, RDI..R9, RBX, RBP, R12..R15)
     |  5. Validate CPU_LOCAL.magic == CPU_LOCAL_MAGIC & active_thread_id != None
     v  --- SAFE TO ENTER ORDINARY RUST CODE (IF=0, Kernel RSP, Kernel GS, DF=0) ---
  [ferrum_syscall_dispatch(frame: &mut SyscallFrame)]
     |  (May enable IF=1 / yield only after frame is saved and no locks held)
     v  (Returns with IF=0, frame.rax = status, frame.rdx = scalar_out)
  [_syscall_return_check]
     |  Check: (1) frame.rip canonical lower-half (< 0x0000_8000_0000_0000)
     |         (2) frame.rsp canonical lower-half (< 0x0000_8000_0000_0000)
     |         (3) frame.rcx == frame.rip && frame.r11 == safe_rflags(frame.rflags)
     |         (4) !force_iretq_fallback (e.g. modified callee-saved/flags or boundary condition)
     +--- ALL VALID -------------------------+--- ANY UNSAFE / MODIFIED --->
     |                                       |
     v                                       v
  [SYSRETQ Path]                          [IRETQ Fallback Path]
   Restore R15..R12, RBP, RBX,             Ensure SS=0x53, CS=0x5B, safe RFLAGS
   RDX, RDI, RSI, R10, R8, R9, RAX         Restore all GPRs + RAX
   mov rcx, [rsp+RIP]; mov r11, [rsp+RFLAGS]
   mov rsp, [rsp+RSP]                      swapgs
   swapgs                                  iretq  (restores RIP, CS, RFLAGS, RSP, SS)
   sysretq
```

### 4.3 Register Preservation & Invalid Return State
- **Preserved across `SYSCALL`:** `RBX, RBP, R12, R13, R14, R15`, `RSP` (restored from `SyscallFrame`), `RFLAGS` (masked with `IF=1`, reserved bit `1<<1` = `1`, `IOPL=0`, `VM=0`, `NT=0`, `RF=0`, `TF=0`).
- **Return values:** `RAX` = status; `RDX` = scalar output (or zeroed if unused).
- **Clobbered:** `RCX`, `R11` (and caller-saved `RSI, RDI, R8, R9, R10` unless preserved by `IRETQ`).
- **Invalid user state:** If `SYSRETQ` preflight detects non-canonical `RIP` or `RSP`, unsafe `RFLAGS`, or non-user `CS`/`SS`, the Kernel uses the `IRETQ` fallback with sanitized selectors/flags; if `RIP` or `RSP` is non-canonical on return, the Kernel terminates the Thread with a fatal user fault instead of executing `SYSRETQ` (which would `#GP` in Ring 0!).

---

## 5. GS / NMI Transition Protocol

- **Invariant:** Every valid Kernel `CpuLocal` address resides in the higher half (`bit 63 == 1`). Every valid user `IA32_GS_BASE` or `0` has `bit 63 == 0` (enforced by `USER_MAX_ADDR < 0x0000_8000_0000_0000`).
- **Per-CPU `CpuLocal` (`#[repr(C)]`, replaces/extends `BootCpuLocal`):**
  - `+0`: `self_ptr: u64`
  - `+8`: `magic: u64`
  - `+16`: `current_kernel_rsp: u64`
  - `+24`: `user_rsp_scratch: u64`
  - `+32`: `current_thread_slot: u32`, `current_thread_gen: u32`
  - `+40`: `user_copy_active: u64` (`0` or `1`)
  - `+48`: `user_copy_landing_rip: u64`
- **NMI (`_nmi_entry`, IST2) & Exception (`_exception_common`, `_irq_common`) Window Handling:**
  1. On entry, save `rax, rcx, rdx` (or full GPR frame).
  2. Read `IA32_GS_BASE` (`mov ecx, 0xC0000101; rdmsr`).
  3. Test `edx` bit 31 (`bt edx, 31` / `test edx, edx; js .L_gs_is_kernel`).
  4. If `bit 31 == 0` (user or zero GS was active — covering Ring 3, `_syscall_entry` pre-`swapgs`, and `_syscall_return` post-`swapgs`), execute `swapgs` and record `did_swapgs = 1` on the IST/exception stack.
  5. Dispatch handler (`ferrum_nmi_emergency` still uses zero locks/serial, preserving `NMI_EMERGENCY` isolation; `_irq_common` / `_exception_common` can now safely read `CpuLocal` and terminate Ring 3 faults without halting the Kernel).
  6. On return (for IRQ or recoverable `#PF`): if `did_swapgs == 1`, execute `swapgs` before `iretq`.

---

## 6. User-Copy & Pinning State Machine

### 6.1 Mandatory 6-Step Flow (`AC-07` §5)
1. **Guard & Range Validation:** Call `sync::check_may_user_copy()?;` (no locks held, not in IRQ/atomic). Validate `len <= MAX_USER_COPY_LEN` (`4096` bytes; `128` for inline IPC payload), `ptr != 0`, `ptr.checked_add(len)`, canonical lower-half `VirtRange` (`!vrange.is_kernel_half()`), and `align` if typed struct.
2. **Pin User Pages (`KERNEL_VMM`):** New `VmmManager::pin_user_copy_range(handle, vrange, write_required) -> Result<UserCopyPin, VmmError>`:
   - Checks `AddressSpaceState::Published` (rejects `Closing`/`Quarantined` with `AddressSpaceClosing` / `Quarantined`).
   - Verifies every page in `vrange` is covered by `MappingRecord`s with `perms.user == true` (and `perms.write == true` if `write_required`).
   - Increments `MappingRecord::copy_pins` (and `AddressSpaceSlot::copy_pins`, capped at `MAX_USER_COPY_PINS`) for each touched mapping, blocking `unmap_user_range` and `AddressSpace::destroy` (`VmmError::AddressSpaceActive`) until unpinned.
   - Drops `KERNEL_VMM` lock before copying!
3. **Staged Copy-In:** Copy user bytes into a Kernel-owned stack/bounded staging buffer (`[u8; MAX_USER_COPY_LEN]`) via `_user_copy_bytes(dst, src, len)`.
4. **Validate Staged Copy:** Validate `size`, `version`, `flags`, alignment, and handle/cap fields **strictly on the Kernel-staged copy**, never re-reading user memory.
5. **Pre-Commit Output Pinning:** For syscalls with out-buffers (e.g. `SYS_IPC_RECV`, `SYS_ABI_INFO`), pin the output range **before** executing the irreversible side effect.
6. **Fault-Contained Copy-Out & Unpin:** Copy staged output to user buffer via `_user_copy_bytes`, then call `VmmManager::unpin_user_copy_range(pin)`.
   - **If `copy_to_user` faults after a committed effect:** Do **not** roll back the committed effect (`AC-07` §5); return `Err(SyscallError::UserCopyFault)` (and for `SYS_IPC_RECV`, any transferred `(HandleToken, CapToken)` was already installed into the receiver Domain and remains inspectable/closable).
   - **If `unpin_user_copy_range` fails:** Transition the `AddressSpace` to `Quarantined` (`MEM-007`: pinned frames are never reclaimed).

### 6.2 Fault-Contained Assembly Helper (`_user_copy_bytes`)
- `_user_copy_bytes(dst: *mut u8, src: *const u8, len: usize) -> u64` (`0` = ok, nonzero = fault):
  - Sets `gs:[USER_COPY_LANDING_RIP] = .L_ucopy_fault`, `gs:[USER_COPY_ACTIVE] = 1`, executes bounded `rep movsb` (or byte/qword loop) between `.L_ucopy_start` and `.L_ucopy_end`, then clears `USER_COPY_ACTIVE = 0`.
  - If `#PF` fires with `CS == KERNEL_CODE_SELECTOR`, `USER_COPY_ACTIVE == 1`, and `frame.rip in [.L_ucopy_start .. .L_ucopy_end]`: `#PF` handler sets `USER_COPY_ACTIVE = 0`, `frame.rip = USER_COPY_LANDING_RIP`, `frame.rax = 1`, and returns via `iretq`.

### 6.3 Failure Semantics Matrix
| Condition | Kernel Behavior | Partial Copy / Side-Effect Rule |
|---|---|---|
| Non-canonical / null / overflow / kernel-half ptr | Rejected at Step 1 (`InvalidPointer`) | Zero bytes touched, no pins acquired |
| Unmapped page | Rejected at Step 2 (`UnmappedUserPage`) | Atomic rollback of partial `copy_pins` |
| Read-only page on write | Rejected at Step 2 (`PermissionDenied`) | Atomic rollback of partial `copy_pins` |
| `AddressSpace` closing/quarantined | Rejected at Step 2 (`AddressSpaceClosing`) | No pins acquired |
| `copy_pins` capacity exhausted | Rejected at Step 2 (`ResourceExhausted`) | Rollback partial `copy_pins` |
| Hardware `#PF` during `_user_copy_bytes` | Contained to `UserCopyFault` | Input: abort before effect; Output: **no rollback** of committed effect |
| `unpin_user_copy_range` failure | `AddressSpace -> Quarantined` | Frames remain pinned and non-reclaimable |

---

## 7. Minimal Experimental Syscall ABI Table (`v1`)

All numbers are experimental (`ABI-002`). Multi-field structs start with `size: u32, version: u32` (`ABI-003`).

| # | Name | Args (`RDI, RSI, RDX, R10, R8, R9`) | Return (`RAX` / `RDX`) | Authority / Domain | Blocking / Commit / User-Copy |
|---|---|---|---|---|---|
| `0` | `SYS_ABI_INFO` | `out_ptr, out_len, 0, 0, 0, 0` | `0` ok (`RDX = ABI_VERSION_1`) | Any User/KernelWorker | Non-blocking; pins & writes `AbiInfo { size, version, features }` |
| `1` | `SYS_THREAD_EXIT` | `exit_code, 0, 0, 0, 0, 0` | Does not return | Current Thread | Non-returning; marks Thread `Exiting -> Exited`, yields to Scheduler |
| `2` | `SYS_PROC_EXIT` | `exit_code, 0, 0, 0, 0, 0` | Does not return (or err if denied) | Owning Process Thread | Initiates `ProcessManager::exit_process_with_ipc`, exits Thread |
| `3` | `SYS_HANDLE_CLOSE` | `handle_raw, 0, 0, 0, 0, 0` | `0` ok / err | Calling Domain | Non-blocking; `DomainAuthority::close_handle` (immediate revocation) |
| `4` | `SYS_DIAG_WRITE` | `handle_raw, cap_raw, buf_ptr, buf_len, 0, 0` | `0` ok (`RDX = written`) | Explicit `Handle + Cap` (`ResourceKind::Console`, `RIGHT_WRITE`) | Non-blocking; stages up to `128` B, validates `commit_effect`, writes serial |
| `5` | `SYS_IPC_SEND` | `ep_handle, ep_cap, req_ptr, req_len, out_comp_ptr, 0` | `0` ok / err | `Endpoint` `RIGHT_WRITE` (+ optional move/derive cap) | Non-blocking; pins output `CompletionToken`, stages `IpcSendRequest`, commits IPC send (no raw ptr retained) |
| `6` | `SYS_IPC_RECV` | `ep_handle, ep_cap, out_ptr, out_len, 0, 0` | `0` ok (`RDX = bytes`) / `WouldBlock` | `Endpoint` `RIGHT_READ` | Non-blocking; pins output `IpcRecvResult`, commits `IpcManager::receive`, copies out (no rollback on copy-out fault) |
| `7` | `SYS_IPC_POLL_COMPLETION` | `comp_ptr, out_outcome_ptr, consume_flag, 0, 0, 0` | `0` ok (`RDX = ready_0_or_1`) | Sender Domain | Non-blocking; stages `CompletionToken`, polls or consumes `CompletionOutcome` |
| `8` | `SYS_IPC_WAIT` | `ep_handle, ep_cap, cond_and_flags, deadline_ns, 0, 0` | `0` ok (`RDX = wait_outcome`) | `Endpoint` `RIGHT_USE` | **May block** via `IpcManager::register_waiter` + `Scheduler` (no locks held, no user ptrs) |
| `9` | `SYS_IPC_CANCEL` | `comp_ptr, 0, 0, 0, 0, 0` | `0` ok / err | Sender Domain | Non-blocking; stages `CompletionToken`, calls `IpcManager::cancel_submission` |
| `10` | `SYS_IPC_RECOVER_INSTALL` | `comp_ptr, 0, 0, 0, 0, 0` | `0` ok / err | Sender/Receiver | Non-blocking; retries `IpcManager::recover_transfer_install` |

---

## 8. Minimal Executable-Image Loading Contract

- **Selected Format:** Constrained **static ELF64** (`ET_EXEC = 2`, `EM_X86_64 = 62`, `ELFCLASS64 = 2`, `ELFDATA2LSB = 1`). Simpler flat binaries lack explicit `RX`/`RW` segment boundaries needed to enforce `W^X` (`MEM-005`).
- **Source:** `BootContract.modules` (Limine `ModuleRequest`, mapped via HHDM) or a feature-gated embedded test ELF (`#[cfg(feature = "test-wp10-user")]`).
- **Validation Rules (before any mapping or Process commit):**
  - `e_phoff`, `e_phentsize == 56`, `e_phnum <= MAX_USER_ELF_PHDRS (16)`.
  - Accept only `PT_LOAD` (`p_type == 1`) and `PT_NULL` (`0`); **reject** `PT_INTERP`, `PT_DYNAMIC`, `PT_SHLIB`, and any relocation sections.
  - Max `PT_LOAD` segments: `4`; max total mapped user image: bounded (e.g. `2 MiB`).
  - For each `PT_LOAD`:
    - `p_filesz <= p_memsz`, `p_offset.checked_add(p_filesz) <= elf_bytes.len()`.
    - `p_vaddr` and `p_vaddr.checked_add(p_memsz)` strictly in user half (`0x0000_0000_0040_0000 .. 0x0000_7FFF_FFFF_F000`).
    - Reject `PF_W | PF_X` (`W^X` violation, `MEM-005`).
    - Reject overlapping page-aligned segment virtual ranges.
  - `e_entry` must lie inside an executable (`PF_X`, non-writable) `PT_LOAD` segment.
- **Mapping & Rollback:**
  - Create private `AddressSpace` (`PrivateBuilding`), allocate PMM frames, zero-fill `BSS` (`p_memsz - p_filesz`), copy `p_filesz` via HHDM, map with `map_user_range` (`user = true`, `W^X`), allocate user stack (`16 KiB` RW+NX with 1 unmapped guard page below), then `VmmManager::publish`.
  - Any failure calls `VmmManager::destroy` (or quarantines on unpin failure) and `ProcessManager::abort_creation`; no Thread is ever initialized or scheduled on failure.

---

## 9. Native Rust Userspace Runtime Architecture (`crates/ferrum-rt`)

- **Linking:** `#![no_std]` static-linked `ET_EXEC` binary compiled for `x86_64-unknown-none` with a dedicated user linker script (`BASE = 0x0000_0000_0040_0000`, `RO`/`RX`/`RW` page-aligned `PT_LOAD` segments, no `.interp` or `.dynamic`).
- **Bootstrap (`_start`):**
  1. Receives initial user `RSP` (16-byte aligned, SysV ABI) and `RDI = *const UserBootInfo` (placed on initial user stack by Kernel: `abi_version`, `diag_handle`, `diag_cap`, `ipc_ep_handle`, `ipc_ep_cap`, `tls_addr`, `tls_memsz`).
  2. Initializes `FS` TLS block if `tls_memsz > 0` (via `UserBootInfo` pre-allocated TLS pointer or static TLS slot).
  3. Initializes bounded static `#[global_allocator]` (fixed static arena in `.bss` or mapped RW region; returns null on OOM without panicking unless caller unwraps).
  4. Calls `main(&UserBootInfo) -> i32`, then unconditionally invokes `SYS_THREAD_EXIT(code)` (or `SYS_PROC_EXIT(code)` for main Thread) with an infinite `ud2` trap if a syscall ever unexpectedly returns.
- **Wrappers:** Thin inline-asm `syscall0`–`syscall6` wrappers over `RAX, RDI, RSI, RDX, R10, R8, R9` (`RCX`/`R11` clobbered), opaque `UserHandle(u64)` / `UserCap(u64)` newtypes, typed `IpcChannel` wrappers, and `#[panic_handler]` emitting a bounded diagnostic message (if diag cap is present) and calling `SYS_PROC_EXIT(1)`.
- **Exclusions:** Zero POSIX/libc layer, zero dynamic linking, zero Kernel crate dependencies.

---

## 10. Initial User Thread Bootstrap Contract

- `ThreadManager::initialize_user_thread` sets up a Kernel stack whose top frame is a synthetic `SyscallFrame` / `UserReturnFrame` (`RIP = elf.e_entry`, `CS = USER_CODE_SELECTOR`, `RFLAGS = 0x202` (`IF=1`), `RSP = user_stack_top - 8` or `16`-aligned per `_start`, `SS = USER_DATA_SELECTOR`, `RDI = user_boot_info_ptr`, all other GPRs `0`) and a Kernel trampoline `user_thread_entry_trampoline` that disables interrupts, sets `TSS.rsp0` / `CpuLocal.current_kernel_rsp`, switches `CR3`, executes `swapgs`, and enters Ring 3 via `IRETQ`.
- Initial `Process` publication uses `ProcessManager::begin_create -> initialize_process -> attach_domain -> attach_thread -> commit_process` (`PROC-003`: Thread cannot run before commit).

---

## 11. Ownership & Lifecycle Rules

- **Thread Kernel Stack:** Owned by `ThreadSlot` (`FrameExtentHandle` / static); freed/unmapped only after `ThreadState::Exited` and `Scheduler` context switch off that stack.
- **`AddressSpacePin` (`ThreadAddressSpace::User(pin)`):** Held for the Thread's lifetime and released only on `Thread` retirement after switching `CR3` off that `AddressSpace`.
- **`UserCopyPin` (`copy_pins`):** Acquired under `KERNEL_VMM` before user-copy and released immediately after; blocks `unmap_user_range` and `AddressSpace::destroy`.
- **Capability Leases:** Acquired and released per-syscall around `commit_effect` / `send_with_transfer` (never held across blocking `SYS_IPC_WAIT` or user-copy).

---

## 12. Lock Order & Interrupt/Preemption Requirements

Preserves the existing WP-09 lock hierarchy without adding any new lock ranks inside user-copy:
`VMM (10) -> PMM (20) -> PROCESS (25) -> DOMAIN_MGR (28) -> WAIT_QUEUE (30) -> TRANSFER_COORD (35) -> CAP_DOMAIN (40) -> REVOCATION (50) -> IPC_CHANNEL (52) -> IPC_RECOVERY (53) -> THREAD (55) -> SCHEDULER (60)`
- **No locks held** across `_user_copy_bytes`, `SYS_IPC_WAIT` blocking, or `Scheduler` switching.
- `IF=0` on `_syscall_entry` until `CpuLocal` and Kernel stack are active; `IF=0` on `swapgs` + `SYSRETQ`/`IRETQ` return sequence.

---

## 13. Failure & Rollback Matrix

| Scenario | Behavior & Recovery |
|---|---|
| **Thread exit during syscall** | Normal syscall completes or `SYS_THREAD_EXIT` transitions `Exiting -> Exited`, releases pins before exit. |
| **Domain close during operation** | `close_admission` blocks new grants; in-flight `OperationLease` preserves lifetime only (`AUTH-001` rejects effect after revocation). |
| **Cap revocation before effect commit** | `DomainAuthority::commit_effect` rejects revoked cap (`CapError::Revoked`); syscall returns error without side effect. |
| **AddressSpace close during pin/copy** | `Closing` rejects new `pin_user_copy_range`; existing `copy_pins` blocks `destroy` (`AddressSpaceActive`) until copy finishes and unpins. |
| **User-copy fault during input copy** | `#PF` caught by `UserCopyRecovery`; pins released; syscall returns `UserCopyFault`; zero Kernel side effects. |
| **Output-copy fault after committed effect** | `#PF` caught; pins released; **no rollback** of committed effect (`AC-07` §5); returns `UserCopyFault`. |
| **IPC peer loss / completion consumer exit** | WP-09 `PeerLost` / `pending_reclaims` / `recovery_ledger` handle cleanup identically to kernel callers. |
| **Pin-release failure** | `AddressSpace` transitions to `Quarantined`; pinned physical frames remain non-reclaimable (`MEM-007`). |
| **Context switch lifetime** | `TSS.rsp0`, `CpuLocal.current_kernel_rsp`, `CR3`, and `IA32_FS_BASE` updated atomically with `IF=0` in `prepare_switch`. |

---

## 14. Security Analysis & Trust Boundaries

- **Untrusted:** User registers (`RAX..R15`, `RIP`, `RSP`, `RFLAGS`), user memory contents, user `IA32_GS_BASE` / `FS_BASE`, and ELF64 input bytes prior to validation.
- **Trusted:** Kernel `CpuLocal`, `RUNTIME_GDT`, `FINAL_IDT`, `Tss64`, Kernel-staged copies, and `DomainAuthority` / `VmmManager` / `IpcManager` state.
- **Mitigations:** `SMAP`/`WP` + `VMM` user-range checks prevent Kernel-pointer spoofing; staged copy prevents TOCTOU double-fetch; `IRETQ` fallback + canonical checks prevent non-canonical `SYSRETQ` `#GP` in Ring 0; `IA32_GS_BASE` bit-63 check defeats NMI `swapgs` window races.

---

## 15. Invariant-to-Test Traceability

| Invariant | Positive Test | Negative / Denial Test | Fault-Injection / Race Test |
|---|---|---|---|
| `SYS-001` | `syscall` register round-trip (`RAX, RDI..R9 -> RAX, RDX`) | Unknown syscall# -> `ENOSYS`; `IRETQ` fallback on unsafe `RFLAGS`/`RCX` | NMI injected in `SYSCALL`/`SYSRETQ` `swapgs` window |
| `SYS-002` | `SYS_IPC_SEND` copies payload into `IpcMessage` | Unmapped/null async out-ptr rejected before send | User unmaps/frees buffer after `SYS_IPC_SEND` returns |
| `SYS-003` / `ABI-003` | `SYS_ABI_INFO` valid `size`/`version` | Undersized, misaligned, unknown flag, bad `version` rejected | Concurrent `AddressSpace` close during `ABI_INFO` pin |
| `MEM-005` | Static ELF64 `RX` + `RW` segments load & run | `RWX` segment, `PT_INTERP`, overlap, kernel-half `e_entry` rejected | Mid-load frame exhaustion triggers full rollback |
| `MEM-007` | `unpin_user_copy_range` allows subsequent `destroy` | `destroy` / `unmap` blocked while `copy_pins > 0` | `unpin` failure quarantines `AddressSpace` |
| `AC-07` User-Copy | Valid `copy_from_user` / `copy_to_user` | Non-canonical, kernel-half, RO write target rejected | `#PF` on `copy_to_user` after `IPC_RECV` commit does not crash Kernel or lose cap |
| `AUTH-001` | `SYS_DIAG_WRITE` / `SYS_IPC_*` with valid `Handle+Cap` | Bare handle, wrong domain, missing right, revoked cap rejected | Revocation between entry and `commit_effect` |
| `PROC-003` | Staged `Process` ELF64 runs only after `commit_process` | Failed ELF load leaves zero runnable Threads | Teardown while user Thread exiting from syscall |

---

## 16. QEMU/OVMF Verification Plan (`test-wp10-user`)

Add a feature-gated boot scenario `test-wp10-user` in `scripts/verify-qemu-runtime.py`:
1. Boot Kernel via Limine/OVMF to `ExceptionReady`, initialize `RUNTIME_GDT` and `SYSCALL` MSRs.
2. Load a static-linked `ferrum-rt` ELF64 test binary (embedded under `test-wp10-user` or Limine module) into a staged `User` `Process` + `Domain` + `AddressSpace`.
3. Schedule the Ring 3 Thread (`CPL=3`, `CS=0x5B`, `SS=0x53`), verifying real `IRETQ` entry into Ring 3.
4. From Ring 3, execute real `SYSCALL`s exercising:
   - `SYS_ABI_INFO` (positive + malformed size/version negative),
   - `SYS_DIAG_WRITE` (with valid `Cap` accepted, bare/revoked `Handle` denied),
   - fault-contained user-copy (`0xdead_beef` unmapped pointer returns `UserCopyFault` cleanly without Kernel panic),
   - cross-Domain `SYS_IPC_SEND` / `SYS_IPC_RECV` / `SYS_IPC_WAIT` / `SYS_IPC_CONSUME_COMPLETION` with a KernelWorker/second Domain,
   - `SYS_PROC_EXIT(0)` cleanly exiting Thread/Process and releasing `AddressSpacePin` without premature reclamation.
5. Emit `[INFO] Wp10UserVerified` on serial, verify `cli; hlt; jmp` terminal state, and test HMP `nmi` injection while Ring 3 / syscall paths are active.

---

## 17. Dependencies & Implementation Ordering

1. **Step 1:** Extend `CpuLocal` (`cpu_local.rs`), `RUNTIME_GDT` (`gdt_tss.rs`), `IA32_STAR`/`LSTAR`/`FMASK`/`EFER.SCE` (`cpu.rs`), and bit-63 GS check in `exceptions.S`.
2. **Step 2:** Implement `VmmManager` `copy_pins` (`pin_user_copy_range`/`unpin_user_copy_range`), `_user_copy_bytes` assembly, and `#PF` `UserCopyRecovery` in `bin/kernel.rs` / `vmm/fault.rs`.
3. **Step 3:** Implement `_syscall_entry` / `SYSRETQ` / `IRETQ` assembly and `ferrum_syscall_dispatch` + 11 `v1` syscalls.
4. **Step 4:** Update `Scheduler::prepare_switch` (`TSS.rsp0`, `CpuLocal.current_kernel_rsp`, `CR3`, `FS_BASE`) and `ThreadManager::initialize_user_thread`.
5. **Step 5:** Implement constrained static ELF64 loader (`proc`/`boot`) and `crates/ferrum-rt` native Rust runtime.
6. **Step 6:** Add host unit/fault-injection tests + QEMU/OVMF `test-wp10-user` verification + CI.

---

## 18. Explicit Exclusions

Dynamic linking, `PT_INTERP`, `LD_PRELOAD`, POSIX/libc compatibility, demand paging, Copy-on-Write, SMP/multi-core syscalls, `SYSENTER`/`SYSEXIT`, `FSGSBASE` instruction dependency, signals, filesystem/network syscalls, and userspace service protocols (`WP-11`).

---

## 19. Known Limitations & Unresolved Decisions

- **Single-core only:** `CpuLocal` assumes single-core execution until SMP (`post-WP-12`).
- **`BootContract.modules` vs embedded test image:** Limine `ModuleRequest` is already parsed in `BootContract.modules`, but `scripts/build-uefi-image.sh` does not yet package a separate user ELF module in `limine.conf`; WP-10 implementation will choose between adding a module to `build-uefi-image.sh` or embedding the `test-wp10-user` ELF bytes (or supporting both).
- **Experimental ABI stability:** Syscall numbers and error codes remain `v1` experimental (`ABI-002`).

---

## 20. Implementation Acceptance Checklist

- [ ] `RUNTIME_GDT` + `IA32_STAR`/`LSTAR`/`FMASK`/`EFER.SCE` initialized without breaking `check-kernel-elf.py`.
- [ ] Bit-63 `IA32_GS_BASE` check active in `_nmi_entry` and exception stubs.
- [ ] `_syscall_entry` validates `CpuLocal`, switches to per-Thread Kernel stack, and enforces `SYSRETQ` validation + `IRETQ` fallback.
- [ ] `pin_user_copy_range`, `_user_copy_bytes`, and `#PF` recovery pass positive, negative, and fault-injection tests without unhandled Kernel `#PF`.
- [ ] All 11 experimental `v1` syscalls enforce `ABI-003` + `AUTH-001` and never retain raw user pointers asynchronously (`SYS-002`).
- [ ] Static ELF64 loader enforces `W^X` (`MEM-005`), rejects `PT_INTERP`/`PT_DYNAMIC`, and rolls back cleanly without publishing partial Processes (`PROC-003`).
- [ ] `crates/ferrum-rt` static-linked Rust binary executes in real Ring 3 under QEMU/OVMF (`test-wp10-user` -> `[INFO] Wp10UserVerified`).
- [ ] Full `cargo test --workspace --locked`, Clippy, ELF checks, `check-docs.py`, `verify-qemu-runtime.py`, and GitHub Actions CI pass.
