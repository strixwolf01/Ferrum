# WP-10 — Syscall ABI & Userspace Runtime Design

**Work Package:** WP-10
**Design Status:** **ACCEPTED / CLOSED** (explicitly owner-accepted on `2026-12-19` at design commit `63566247cdabc2524d49b713f51f1a50b7b5f6f9`; parent `bc07cbbc7d66c8971068f96a057d2f9e82c2fa42`).
**Implementation Status:** **NOT STARTED** (requires separate explicit owner authorization; **WP-09** is `ACCEPTED / CLOSED` at `a4aa2726d4bee7f009b5e4bdb4bee137c22c3d56`).
**Baseline Commit:** `a4aa2726d4bee7f009b5e4bdb4bee137c22c3d56` (`main` == `origin/main` at `c3572932ca7a902c2337ad5c64b0800b53bd255e`).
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

WP-10 defines the first Ring 3 execution boundary for Ferrum on single-core x86_64:
1. **x86_64 `SYSCALL` / `SYSRETQ` / `IRETQ` boundary** with MSR configuration (`IA32_STAR`, `IA32_LSTAR`, `IA32_FMASK`, `IA32_EFER.SCE`), runtime 12-entry GDT with DPL=3 selectors, per-Thread Kernel stack switching, and an NMI-safe `swapgs` protocol.
2. **Fault-contained User Memory Access** (`copy_from_user` / `copy_to_user`) using VMM mapping pins (`copy_pins`), bounded Kernel staging (`MAX_USER_COPY_LEN = 512`), `CR2`-validated `#PF` recovery, and explicit committed-result recovery on copy-out failure.
3. **Canonical 10-Syscall Experimental Surface (`v1`)** covering ABI discovery, Thread/Process exit, Handle closure, diagnostic sink write, and WP-09 IPC operations (`IPC_SEND`, `IPC_RECV`, `IPC_POLL_COMPLETION`, `IPC_WAIT`, `IPC_CANCEL`).
4. **Constrained Static ELF64 Loader** loading static `ET_EXEC` images from Limine `BootContract.modules` (`/boot/wp10-user.elf`) into staged `Process` / `AddressSpace` instances with `PT_TLS` explicitly deferred.
5. **Native Static-Linked Rust Userspace Runtime** (`crates/ferrum-rt`) independent of Kernel internal Rust types.
6. **QEMU/OVMF Live Ring 3 Proof** (`test-wp10-user` -> `[INFO] Wp10UserVerified`).

**This document is a design specification only.** No Kernel, assembly, loader, or runtime code is implemented here.

---

## 2. Exact Baseline & Dependency Audit

Audited at `a4aa2726d4bee7f009b5e4bdb4bee137c22c3d56`:

| Subsystem / Artifact | Exact Path & Key Symbols | Classification | Notes for WP-10 |
|---|---|---|---|
| **GDT & TSS** | `crates/ferrum-kernel/src/arch/x86_64/entry.S` (`_kernel_gdt`, 9 entries / 72 B), `gdt_tss.rs` (`KERNEL_CODE_SELECTOR = 0x28`, `KERNEL_DATA_SELECTOR = 0x30`, `KERNEL_TSS_SELECTOR = 0x38`, `Tss64`, `validate_kernel_gdt_and_tss`), `scripts/check-kernel-elf.py` | **2 — Implemented, insufficient for WP-10** | `check-kernel-elf.py` asserts the 9-entry ELF `_kernel_gdt`. WP-10 loads a 12-entry `RUNTIME_GDT` after boot validation. |
| **Entry, IDT & Exceptions** | `crates/ferrum-kernel/src/arch/x86_64/exceptions.S` (`_exception_common`, `_nmi_entry` IST2, `_irq_common`), `idt.rs` (`FINAL_IDT`, `ExceptionFrame`), `bin/kernel.rs` (`ferrum_exception_fatal`, `ferrum_nmi_emergency`) | **2 — Implemented, insufficient for WP-10** | Needs `IA32_GS_BASE` bit-63 `swapgs` handling, `#PF` UserCopy recovery, and Ring 3 fault termination. |
| **CPU & MSRs** | `crates/ferrum-kernel/src/arch/x86_64/cpu.rs` (`probe_and_validate_cpu`, `ensure_nx_enabled`, `IA32_EFER`, `CR0_WP`, `CR4_PCIDE == 0`) | **2 — Implemented, insufficient for WP-10** | Must configure `IA32_EFER.SCE`, `IA32_STAR`, `IA32_LSTAR`, `IA32_FMASK`, and assert `CR4.SMAP == 0`. |
| **CPU-Local & GS** | `crates/ferrum-kernel/src/arch/x86_64/cpu_local.rs` (`BootCpuLocal`, `BOOT_CPU_LOCAL`, `install_boot_gs`) | **2 — Implemented, insufficient for WP-10** | Lacks `current_kernel_rsp`, `user_rsp_scratch`, `current_thread`, and `UserCopyRecovery` fields. |
| **Context Switch & Scheduler** | `crates/ferrum-kernel/src/arch/x86_64/context.rs` (`SavedKernelContext`, `ferrum_context_switch`), `sched/mod.rs` (`KERNEL_SCHEDULER`, `prepare_switch`) | **2 — Implemented, insufficient for WP-10** | `prepare_switch` must update `TSS.rsp0`, `CpuLocal.current_kernel_rsp`, and `CR3`. |
| **Thread & Kernel Stack** | `crates/ferrum-kernel/src/thread/mod.rs` (`ThreadManager`, `KERNEL_THREADS`, `ThreadSlot`, `ThreadAddressSpace`) | **2 — Implemented, insufficient for WP-10** | Needs `initialize_user_thread` (Domain owns committed IPC copy-out recovery stashes). |
| **Process & Domain** | `crates/ferrum-kernel/src/proc/mod.rs` (`ProcessManager`: staged create/commit/exit), `domain/mod.rs` (`DomainManager`) | **1 — Implemented and tested** | Ready for staged Ring 3 Process publication. |
| **Capabilities** | `crates/ferrum-kernel/src/cap/mod.rs` (`ResourceKind`), `cap/capability.rs` (`Endpoint`: `RIGHT_USE \| RIGHT_READ \| RIGHT_WRITE \| RIGHT_CONTROL \| RIGHT_DERIVE`) | **2 — Implemented, needs `DiagnosticSink`** | `ResourceKind` lacks a diagnostic sink; WP-10 adds `ResourceKind::DiagnosticSink = 7`. |
| **PMM & VMM** | `crates/ferrum-kernel/src/pmm/allocator.rs`, `vmm/mod.rs` (`KERNEL_VMM`, `AddressSpacePin`), `vmm/fault.rs` (`classify_page_fault`) | **2 — Implemented, insufficient for WP-10** | Needs `MappingRecord::copy_pins`, `pin_user_copy_range`, and `unpin_user_copy_range`. |
| **Sync Hooks** | `crates/ferrum-kernel/src/sync/mod.rs` (`check_may_user_copy`), `sync/rank.rs` (`LockRank`) | **1 — Implemented and tested** | Lock ranks `VMM (10)` through `SCHEDULER (60)` preserved unchanged. |
| **IPC** | `crates/ferrum-kernel/src/ipc/mod.rs` (`IPC_MANAGER`) | **1 — Implemented and tested** | WP-09 accepted and closed. |
| **Boot Modules & ELF64** | `crates/ferrum-kernel/src/boot/limine.rs` (`MODULE_REQUEST`, `BootContract.modules`, `derive_elf64_loaded_image_size`) | **3/4 — Module staged, loader missing** | `BootContract.modules` provides HHDM `PhysRange`; user ELF64 loader is a WP-10 deliverable. |
| **User-Copy & Runtime** | None in `crates/` | **4 — Missing WP-10 deliverable** | Requires `_user_copy_bytes` and `crates/ferrum-rt`. |
| **Dynamic Linking / POSIX / TLS / SMAP / SMP / COW** | — | **5 — Explicitly deferred** | Excluded by `FREEZE-01` §4 and WP-10 first-slice scope. |

---

## 3. Architecture Decisions & Rationale

| ID | Classification | Decision | Rationale |
|---|---|---|---|
| **WP10-01** | **Frozen** (`AC-09` §10) | Syscall registers: `RAX` = syscall#, `RDI, RSI, RDX, R10, R8, R9` = args 1–6, `RAX` = status (`0` ok, nonzero error), `RDX` = scalar result, `RCX`/`R11` clobbered. | Preserves `AC-09` §10 and `SYS-001`. |
| **WP10-02** | **Proposed WP-10** | Load 12-entry `RUNTIME_GDT` (`0x28` Kernel CS, `0x30` Kernel DS, `0x38` TSS, `0x48` 32-bit placeholder, `0x53` `USER_DATA_SELECTOR`, `0x5B` `USER_CODE_SELECTOR`) with `IA32_STAR = (0x0048 << 48) \| (0x0028 << 32)`. | Matches `SYSRETQ` hardware math (`SS = 0x53`, `CS = 0x5B`) while keeping `_kernel_gdt` intact for `check-kernel-elf.py`. |
| **WP10-03** | **Proposed WP-10** | Preserve `RAX, RCX, RDX`, read `IA32_GS_BASE` (`rdmsr 0xC000_0101`), and `swapgs` iff `bit 63 == 0` (recording `did_swapgs` on stack). User GS/FS modification is disallowed (`IA32_GS_BASE = 0`, `IA32_FS_BASE = 0` in Ring 3). | Handles all `swapgs` windows unconditionally without RIP-range tables. |
| **WP10-04** | **Proposed WP-10** | Add `copy_pins` to `MappingRecord`/`AddressSpaceSlot`, `MAX_USER_COPY_LEN = 512`, `MAX_USER_COPY_PAGES = 2`, per-Thread stack staging, `_user_copy_bytes` with `CR2`-range-checked `#PF` recovery, and `CR4.SMAP = 0`. | Enforces `MEM-007` and `AC-07` 6-step copy without holding locks or enabling brittle SMAP in the first slice. |
| **WP10-05** | **Proposed WP-10** | Canonical **10-syscall** `v1` surface (`0..=9`); `recover_transfer_install` remains Kernel-internal; committed copy-out failures are recoverable via Domain-owned `UserCompletionTable` (`copy_out_pending` + `request_cookie`) and `DomainSlot.pending_recv_deliveries`. | Satisfies `AC-07` committed-result queryability across issuing Thread exit without exposing internal recovery primitives. |
| **WP10-06** | **Proposed WP-10** | Add `ResourceKind::DiagnosticSink = 7` (`RIGHT_USE \| RIGHT_WRITE \| RIGHT_DERIVE`) as an implementation-local `AC-01` §2 subsystem resource (no global registry). | Exercises `AUTH-001` on `SYS_DIAG_WRITE`. |
| **WP10-07** | **Proposed WP-10** | Constrained static `ELF64` (`ET_EXEC`, `EM_X86_64`, `PT_LOAD` only, max `4` segments, max `2 MiB`) delivered via Limine `BootModule` (`/boot/wp10-user.elf`). **TLS (`PT_TLS`) is explicitly deferred** (`FS_BASE = 0`). | Eliminates `PT_TLS`/FS management complexity in the first slice. |
| **WP10-08** | **Proposed WP-10** | `crates/ferrum-rt` (`#![no_std]`, static `ET_EXEC`, `64 KiB` static `.bss` bump allocator, initial `RSP = 0x0000_7FFF_FFFE_FFC0` 16-byte aligned, `RDI = *const UserBootInfo`). | Decouples Runtime from Kernel internal types (`ABI-001`). |

---

## 4. Syscall Entry/Return State Machine

### 4.1 MSR Configuration (`Implementation Detail`)
- `IA32_EFER` (`0xC000_0080`): `NXE (1<<11) | SCE (1<<0)`.
- `IA32_STAR` (`0xC000_0081`): `(0x0048u64 << 48) | (0x0028u64 << 32)`.
- `IA32_LSTAR` (`0xC000_0082`): virtual address of `_syscall_entry`.
- `IA32_FMASK` (`0xC000_0084`): `0x0004_7700` (clears `TF, IF, DF, IOPL, NT, RF, AC` on `SYSCALL` entry).

### 4.2 Canonical `SyscallFrame` (`#[repr(C)]`, 144 bytes = 18 `u64`s, 16-byte aligned)
Every syscall entry constructs **one** non-duplicated `SyscallFrame` on the active Thread's Kernel stack (`IF=0`, `DF=0`):
- **Saved GPRs (`+0 .. +96`, 13 `u64`s):** `r15` (`+0`), `r14` (`+8`), `r13` (`+16`), `r12` (`+24`), `rbp` (`+32`), `rbx` (`+40`), `r10` (`+48`), `r9` (`+56`), `r8` (`+64`), `rdi` (`+72`), `rsi` (`+80`), `rdx` (`+88`), `rax` (`+96`).
- **Hardware-canonical return tail (`+104 .. +136`, 5 `u64`s for `IRETQ`):**
  - `+104`: `user_rip: u64` (initialized from hardware `RCX` at `SYSCALL` entry)
  - `+112`: `user_cs: u64` (fixed Kernel-owned `USER_CODE_SELECTOR = 0x5B`)
  - `+120`: `user_rflags: u64` (initialized from hardware `R11`, sanitized via `sanitize_user_rflags`)
  - `+128`: `user_rsp: u64` (saved from `gs:[USER_RSP_SCRATCH]`)
  - `+136`: `user_ss: u64` (fixed Kernel-owned `USER_DATA_SELECTOR = 0x53`)

### 4.3 Sanitized `RFLAGS` & Return Selection Contract
`sanitize_user_rflags(r) = (r & 0x0000_0000_0000_08D5) | 0x0000_0000_0000_0202` preserves only `CF (0), PF (2), AF (4), ZF (6), SF (7), OF (11)`, always clears `DF (10)`, always sets `IF (9)` and reserved bit `1`, and clears `TF, IOPL, NT, RF, VM, AC, VIF, VIP, ID`. `SYSRETQ` eligibility uses this exact canonical expression.

1. **Fatal Thread Termination (Neither `SYSRETQ` nor `IRETQ`):**
   - Triggered if `user_rip > 0x0000_7FFF_FFFF_FFFF`, `user_rsp > 0x0000_7FFF_FFFF_FFFF` (non-canonical or kernel-half), `user_cs != 0x5B`, or `user_ss != 0x53`.
   - Kernel marks Thread `Exiting -> Exited` and switches away; **never** executes `SYSRETQ` or `IRETQ` on non-canonical `RIP`/`RSP`.
2. **`SYSRETQ` Fast Path:**
   - Permitted **iff** `user_rip <= 0x0000_7FFF_FFFF_FFFF`, `user_rsp <= 0x0000_7FFF_FFFF_FFFF`, `user_cs == 0x5B`, `user_ss == 0x53`, `user_rflags == sanitize_user_rflags(user_rflags)`, and `!force_iretq_fallback`.
   - Restores `RBX, RBP, R12..R15, RAX, RDX` (zeroing caller-saved `RDI, RSI, R8, R9, R10` to prevent Kernel register leaks), loads `RCX := user_rip`, `R11 := user_rflags`, `RSP := user_rsp`, `swapgs`, `sysretq`.
3. **`IRETQ` Fallback Path:**
   - Used when `user_rip`/`user_rsp` are canonical lower-half and selectors are `0x5B`/`0x53`, but `force_iretq_fallback` is true (e.g. initial Ring 3 Thread bootstrap or full-register return).
   - Restores all GPRs from `SyscallFrame`, leaves the 5-qword `user_rip..user_ss` tail at `[rsp]`, `swapgs`, `iretq`.

**Ordinary Rust Execution Boundary:** Ordinary Rust (`ferrum_syscall_dispatch(frame: &mut SyscallFrame)`) is permitted **only after** `swapgs`, Kernel RSP switch, `CpuLocal.magic == CPU_LOCAL_MAGIC` validation, `active_thread != None` check, and `SyscallFrame` construction complete with `IF=0` and `DF=0`.

---

## 5. GS / NMI Transition Protocol

- **Invariant:** Every Kernel `CpuLocal` address has `bit 63 == 1`. User `IA32_GS_BASE` and `IA32_FS_BASE` are fixed to `0` in WP-10 (no user MSR/GS-base setter syscall exists).
- **`CpuLocal` (`#[repr(C)]`, extends `BootCpuLocal`):** `+0 self_ptr`, `+8 magic`, `+16 current_kernel_rsp`, `+24 user_rsp_scratch`, `+32 current_thread_slot: u32`, `+36 current_thread_gen: u32`, `+40 user_copy_active: u64`, `+48 user_copy_landing_rip: u64`, `+56 user_copy_start: u64`, `+64 user_copy_end: u64`.
- **`rdmsr` Preservation & `did_swapgs` Protocol (NMI, Exceptions, IRQs):**
  1. On `_nmi_entry` (IST2), `_exception_common`, and `_irq_common`, push all GPRs (`ExceptionFrame`, preserving `RAX, RCX, RDX` **before** `rdmsr`).
  2. Execute `mov ecx, 0xC0000101; rdmsr` (`EDX:EAX := IA32_GS_BASE`).
  3. Test `EDX` bit 31 (`test edx, edx; js .L_kernel_gs`).
  4. If `bit 31 == 0` (Ring 3, `_syscall_entry` pre-`swapgs`, or `_syscall_return` post-`swapgs`), execute `swapgs` and store `did_swapgs = 1` in a stack slot; otherwise `did_swapgs = 0`.
  5. **Compatibility & Nested/Fatal Faults:** `install_boot_gs()` sets `IA32_GS_BASE = &CPU_LOCAL` (`bit 63 == 1`) and `IA32_KERNEL_GS_BASE = 0`, so Kernel-only paths always observe `did_swapgs = 0`. `ferrum_nmi_emergency` remains lock-free/serial-free and halts (`did_swapgs` ensures safe `CpuLocal` reads if ever needed). `_irq_common` and recoverable `#PF` restore `swapgs` iff `did_swapgs == 1` before `iretq`. If a Ring 3 fault (e.g. `#UD`, `#GP`, non-UserCopy `#PF`) arrives, `_exception_common` terminates the offending user Thread/Process rather than halting the Kernel; nested Kernel faults remain fatal.
  6. **Testability:** HMP `nmi` injection during Ring 3 verifies IST2 entry + `swapgs` window survival; `did_swapgs` return restoration is directly verified by PIT IRQ preemption of Ring 3 (`_irq_common`).

---

## 6. User-Copy & Pinning State Machine

### 6.1 Constants & VMM Pinning Contract (`Implementation Detail`)
- `MAX_USER_COPY_LEN = 512` bytes, `MAX_USER_COPY_PAGES = 2`, `MAX_USER_COPY_PINS = 16` per `AddressSpaceSlot`.
- **SMAP Policy:** `CR4.SMAP` is **not enabled** (`CR4.SMAP == 0` asserted in `cpu.rs`). Isolation relies on `CR0.WP = 1`, VMM user-range/permission checks, `copy_pins`, and `_user_copy_bytes`.
- **Mapping Pin Protection:** `VmmManager::pin_user_copy_range(handle, vrange, write_required) -> Result<UserCopyPin, VmmError>`:
  - Validates `Published` state, lower-half canonical `vrange`, `len <= 512`, `ptr != 0`, no overflow.
  - Verifies every covered page has `perms.user == true` (and `perms.write == true` if `write_required`).
  - Atomically increments `MappingRecord::copy_pins` (rolling back page 1 if page 2 fails).
  - While `copy_pins > 0`, `unmap_user_range`, `protect_user_range`, `unmap_and_reclaim_backing`, and `AddressSpace::destroy` return `Err(VmmError::AddressSpaceActive)`. PMM frames remain pinned via `MappingRecord::backing_pin`.
  - Releases `KERNEL_VMM` lock **before** `_user_copy_bytes`.

### 6.2 Fault-Contained Copy, `CR2` Validation & Staging
- Staging uses a syscall-local Kernel stack buffer (`[u8; 512]`, `<= 512` B stack footprint). Input structs are validated **strictly on the staged copy** (`AC-07` §5).
- `_user_copy_bytes(dst, src, len, fault_range_start, fault_range_end) -> (u64 /* status */, usize /* bytes_copied */)`:
  - Sets `CpuLocal.{user_copy_start, user_copy_end, user_copy_landing_rip, user_copy_active = 1}` and copies via `.L_ucopy_start .. .L_ucopy_end`.
  - `#PF` recovery triggers **iff**: `CS == KERNEL_CODE_SELECTOR`, `user_copy_active == 1`, `frame.rip in [.L_ucopy_start .. .L_ucopy_end]`, `CR2 in [user_copy_start .. user_copy_end)`, and `error_code` has `U=0` and `RSVD=0`.
  - **Fault outside pinned range:** Any `#PF` with `CR2` outside `[user_copy_start .. user_copy_end)` is treated as an unexpected Kernel memory fault and panics fatally (never converted to `UserCopyFault`).
- **Pin-release failure:** `AddressSpace -> Quarantined` (`MEM-007`); pinned frames remain non-reclaimable.

---

## 7. Canonical Experimental Syscall ABI Table (`v1`)

Exactly **10 syscalls** (`0..=9`), `RAX` = number, `RDI..R9` = args, `RAX` = status, `RDX` = scalar out. Multi-field ABI structs are `#[repr(C)]` starting with `size: u32, version: u32` (`ABI-003`). `recover_transfer_install` is **Kernel-internal** (not a user syscall).

| # | Name | Args (`RDI, RSI, RDX, R10, R8, R9`) | Return (`RAX` / `RDX`) | Authority / Domain | Blocking / Commit / User-Copy / Recovery |
|---|---|---|---|---|---|
| `0` | `SYS_ABI_INFO` | `out_ptr, out_len, 0, 0, 0, 0` | `0` (`RDX = 1`) | Any User/Worker | Non-blocking; pins & writes `UserAbiInfo { size, version, features }` (`16` B) |
| `1` | `SYS_THREAD_EXIT` | `exit_code, 0, 0, 0, 0, 0` | Never returns | Calling Thread | Marks Thread `Exited`, reschedules (Domain retains `UserCompletionTable` and `pending_recv_deliveries`) |
| `2` | `SYS_PROC_EXIT` | `exit_code, 0, 0, 0, 0, 0` | Never returns (or err) | Process Thread | Calls `ProcessManager::exit_process_with_ipc`, exits Thread |
| `3` | `SYS_HANDLE_CLOSE` | `handle_raw, 0, 0, 0, 0, 0` | `0` / err | Calling Domain | Non-blocking; `DomainAuthority::close_handle` (immediate revocation) |
| `4` | `SYS_DIAG_WRITE` | `handle, cap, buf_ptr, buf_len, 0, 0` | `0` (`RDX = written`) | `DiagnosticSink` (`RIGHT_USE \| RIGHT_WRITE`) | Non-blocking; stages `<= 128` B, calls `commit_effect`, writes serial |
| `5` | `SYS_IPC_SEND` | `ep_handle, ep_cap, req_ptr, req_len, out_comp_ptr, flags` | `0` / err | `Endpoint` `RIGHT_USE \| RIGHT_WRITE` (+ optional move/derive cap) | Non-blocking; pins `out_comp_ptr` (`UserCompletionToken`, `24` B), stages `UserIpcSendReq` (`192` B), rejects colliding `request_cookie`, pre-reserves `UserCompletionTable` slot with `CompletionOpLease` (`active_ops = 1`), commits send, binds `(token_lo, token_hi)`. Copy-out failure leaves `copy_out_pending = true` on the Domain-owned entry; any Thread in the same Domain retrieves via `flags = IPC_SEND_FLAG_RETRIEVE_PENDING` + `request_cookie` |
| `6` | `SYS_IPC_RECV` | `ep_handle, ep_cap, out_ptr, out_len, flags, 0` | `0` (`RDX = bytes`) / `WouldBlock` | `Endpoint` `RIGHT_USE \| RIGHT_READ` | Non-blocking; pins `out_ptr` (`UserIpcRecvRes`, `192` B). First checks `DomainSlot.pending_recv_deliveries` for lowest-`seq` `Ready` entry matching `ep_id` (`Ready -> Delivering`, `RecvDeliveryLease`), copying out idempotently without re-installing caps. Otherwise (`flags & RETRY_PENDING == 0`) pre-reserves `Reserved` slot (`RecvDeliveryLease`), commits `receive` (and internal `recover_transfer_install`). Copy-out failure retains `Ready` entry; teardown prevents late publish and closes any installed `HandleToken` once |
| `7` | `SYS_IPC_POLL_COMPLETION` | `comp_ptr, out_outcome_ptr, flags, 0, 0, 0` | `0` (`RDX = ready_0_1`) | Sender Domain (`UserCompletionToken` owner) | Non-blocking; accepts **only** `flags == 0` (poll) or `flags == 1` (`IPC_POLL_FLAG_CONSUME`; `flags & !1 != 0` rejected with `InvalidArgument`). Resolves `UserCompletionToken` (`§7.2`), pre-pins `out_outcome_ptr` (`UserCompletionOutcome`, `16` B), calls `poll_completion`. If `Some(outcome)`, copies out **before** `consume_completion` (`flags == 1`). Failed copy-out leaves token & completion slot intact for retry; concurrent `flags == 1` losers receive `StaleCompletion` |
| `8` | `SYS_IPC_WAIT` | `ep_handle, ep_cap, cond, deadline_ns, 0, 0` | `0` (`RDX = WaitOutcome`) | `Endpoint` `RIGHT_USE` | **May block** via `register_waiter` + `Scheduler` (no locks held, no user ptrs) |
| `9` | `SYS_IPC_CANCEL` | `comp_ptr, 0, 0, 0, 0, 0` | `0` / err | Sender Domain (`UserCompletionToken` owner) | Non-blocking; resolves `UserCompletionToken` (`§7.2`), calls `cancel_submission`. Leaves `UserCompletionTable` entry `Active` if cancelled so `Cancelled` outcome remains pollable/consumable; returns `AlreadyTerminal` if already terminal (unconsumed) or `StaleCompletion` if consumed/retired |

### 7.1 Exact Public ABI Structure Layouts (`#[repr(C)]`, Zero Kernel Types)
All multi-field structs validate `size == sizeof(T)` and `version == 1` (`ABI-003`), reject non-zero reserved fields, and represent handles/capabilities/tokens as opaque `u64` scalars:

1. **`UserAbiInfo`** (`16` bytes, align `8`):
   - `+0` `size: u32` (in/out, `16`), `+4` `version: u32` (in/out, `1`), `+8` `features: u64` (out, `0`).
2. **`UserBootInfo`** (`64` bytes, align `16`, `#[repr(C, align(16))]` placed at `0x0000_7FFF_FFFE_FFC0`):
   - `+0` `size: u32` (out, `64`), `+4` `version: u32` (out, `1`), `+8` `abi_version: u32` (out, `1`), `+12` `flags: u32` (out, `0` reserved), `+16` `diag_handle: u64` (out), `+24` `diag_cap: u64` (out), `+32` `ipc_ep_handle: u64` (out), `+40` `ipc_ep_cap: u64` (out), `+48` `heap_base: u64` (out, `0` reserved), `+56` `reserved: u64` (out, `0`).
3. **`UserCompletionToken`** (`24` bytes, align `8`):
   - `+0` `size: u32` (in/out, `24`), `+4` `version: u32` (in/out, `1`), `+8` `token_lo: u64` (in/out, opaque Kernel-issued handle scalar, non-zero), `+16` `token_hi: u64` (in/out, opaque Kernel-issued epoch tag, non-zero). Never serializes internal WP-09 `CompletionToken` layout.
4. **`UserCompletionOutcome`** (`16` bytes, align `8`):
   - `+0` `size: u32` (in/out, `16`), `+4` `version: u32` (in/out, `1`), `+8` `outcome_code: u32` (out: `0=InFlight, 1=Completed, 2=Cancelled, 3=TimedOut, 4=PeerLost, 5=Failed`), `+12` `reserved: u32` (out, `0`).
5. **`UserIpcSendReq`** (`192` bytes, align `8`):
   - `+0` `size: u32` (in, `192`), `+4` `version: u32` (in, `1`), `+8` `flags: u32` (in: bit 0 `HAS_CAP`, bit 1 `HAS_DEADLINE`, unknown bits rejected), `+12` `payload_len: u32` (in, `<= 128`), `+16` `msg_tag: u64` (in), `+24` `request_cookie: u64` (in), `+32` `deadline_ns: u64` (in), `+40` `cap_handle: u64` (in), `+48` `cap_token: u64` (in), `+56` `transfer_mode: u32` (in: `0=None, 1=Move, 2=Derive`), `+60` `reserved: u32` (in, must be `0`), `+64` `payload: [u8; 128]` (in).
6. **`UserIpcRecvRes`** (`192` bytes, align `8`):
   - `+0` `size: u32` (in/out, `192`), `+4` `version: u32` (in/out, `1`), `+8` `flags: u32` (out), `+12` `payload_len: u32` (out, `0..=128`), `+16` `msg_tag: u64` (out), `+24` `accepted_seq: u64` (out), `+32` `transferred_handle: u64` (out), `+40` `transferred_cap: u64` (out), `+48` `reserved0: u64` (out, `0`), `+56` `reserved1: u64` (out, `0`), `+64` `payload: [u8; 128]` (out).

### 7.2 Public Completion Token Identity, Leases, Consume Failure & Domain Recovery
- **Deterministic Non-Zero Issuance & Bounded Lookup (`UserCompletionTable`):**
  - Bounded, allocation-free table (`MAX_USER_COMPLETION_ENTRIES = 128`) with two global monotonic non-zero `u64` counters initialized at `1` (`next_handle_id: u64` -> `token_lo`, `next_issue_epoch: u64` -> `token_hi`), advancing via `checked_add(1)` (overflow fails pre-reservation with `ArithmeticOverflow`; counters never wrap).
  - Lookup scans `0..128` for the unique `state == Active` entry matching `(token_lo, token_hi)`. Neither value exposes slot/Channel indices or WP-09 `CompletionToken` layouts. Monotonic counters are **not** cryptographically unguessable; cross-Domain isolation is enforced strictly by `(issuing_domain, issuing_domain_gen)`.
- **Entry States, Reservation Lease & Teardown Protection:**
  - Each slot tracks `state: { Empty, Reserved, Active, Retiring }`, `active_ops: u16` (checked, `<= MAX_THREADS`), `consume_claimed: bool`, `consume_retry_pending: bool`, `issuing_domain: DomainId`, `issuing_domain_gen: u32`, `request_cookie: u64`, `copy_out_pending: bool`, and `internal_token: Option<ipc::channel::CompletionToken>`.
  - **Send Reservation Lease (`SYS_IPC_SEND`):** Under `UserCompletionTable` lock, rejects if `domain_closing[dom]` is set (`DomainClosing`) or if an active `(caller_domain, request_cookie != 0)` exists (`InvalidArgument`). Finds an `Empty` slot (`active_ops == 0`), atomically sets `state = Reserved`, `active_ops = 1` (issuing an RAII `CompletionOpLease` = reservation lease), and drops the lock before `send_async`/`send_with_transfer`.
    - **Pre-commit failure:** Reacquires table lock, sets `state = Retiring`, drops `CompletionOpLease` (`active_ops == 0` -> `Empty`).
    - **Teardown racing commit/bind:** `drain_and_close` sets `domain_closing[dom] = true`, marks all `Reserved`/`Active` entries `Retiring`, and returns `DrainingInProgress` while any entry has `active_ops > 0`. If `send` committed while `drain_and_close` marked `Reserved -> Retiring`, `bind_completion` stores `internal_token = Some(tok)` in the `Retiring` entry, skips `copy_to_user`, and drops `CompletionOpLease`; `drain_and_close` then cancels/reclaims `internal_token` without exposing a result through a closing Domain or losing `internal_token`.
    - **Normal bind & copy-out:** If `state == Reserved`, transitions `Reserved -> Active`, binds `(token_lo, token_hi, internal_token)`, drops lock, copies out (`CompletionOpLease` still held!). Success clears `copy_out_pending = false, request_cookie = 0`; copy-out failure sets `copy_out_pending = true` before dropping `CompletionOpLease`.
  - **Operation Lease (`poll` / `consume` / `cancel`):** `resolve_user_completion` validates `size == 24`, `version == 1`, `token_lo != 0`, `token_hi != 0`, `state == Active`, exact `(token_lo, token_hi)`, and `(issuing_domain, issuing_domain_gen)` (rejecting foreign Domains), increments `active_ops` (`checked_add(1)` -> `CompletionOpLease`), and drops the table lock before invoking `IpcManager`. Every exit path decrements `active_ops -= 1` and clears `Retiring -> Empty` only when `active_ops == 0 && !consume_retry_pending`.
  - **Concurrent Consume, Cancel & Consume-Failure Recovery (`SYS_IPC_POLL_COMPLETION` / `SYS_IPC_CANCEL`):**
    - On `flags == 1` after `poll_completion` returns `Some(outcome)` and `copy_to_user` succeeds, the caller reacquires the table lock: if `state != Active || consume_claimed`, it drops `CompletionOpLease` and returns `Err(StaleCompletion)`; otherwise the single winner sets `consume_claimed = true`, `state = Retiring`, drops the lock, and calls `IpcManager::consume_completion(internal_token)`.
    - **If `consume_completion` fails:**
      - `AlreadyTerminal` / `StaleCompletion` / `NotFound`: internal slot is already gone; `consume_retry_pending` remains `false`, `CompletionOpLease` drops (`active_ops == 0` -> `Empty`), returns `Err(StaleCompletion)`.
      - `QuiescencePending` / `SyncViolation` / other internal error: internal completion may still exist! Sets `consume_retry_pending = true` while keeping `state = Retiring` and `internal_token = Some(tok)` (never freeing the slot!), drops `CompletionOpLease`, and returns `Err(err)`. Background/teardown cleanup retries `consume_completion` on `Retiring && consume_retry_pending` entries when `active_ops == 0`, clearing to `Empty` only once `consume_completion` succeeds or confirms absence; `drain_and_close` returns `DrainingInProgress` until resolved.
    - `SYS_IPC_CANCEL` holds `CompletionOpLease` while calling `cancel_submission`: if `cancel` wins while `InFlight`, `state` stays `Active` so `Cancelled` remains pollable/consumable; if `consume` already moved `state` to `Retiring`, `cancel` returns `AlreadyTerminal` / `StaleCompletion`.
- **Receive Delivery Reservation & Deterministic FIFO Recovery (`DomainSlot.pending_recv_deliveries`):**
  - Bounded `MAX_THREADS_PER_PROCESS = 8` slots per Domain; each tracks `state: { Empty, Reserved, Ready, Delivering, Retired }`, `ep_id: EndpointId`, `seq: u64` (per-Domain monotonic `checked_add(1)`), `active_lease: bool` (`RecvDeliveryLease`), and `delivery: Option<DeliveredMessage>`.
  - **Deterministic Selection & In-Flight `Delivering` Teardown Policy (`SYS_IPC_RECV`):**
    - No new `Ready -> Delivering` claims or `Reserved` pre-reservations are admitted once `DomainState != Active` (`DomainClosing`).
    - For an active Domain, `SYS_IPC_RECV` checks `pending_recv_deliveries` first for the lowest-`seq` `state == Ready && slot.ep_id == caller_ep` entry, atomically claiming `Ready -> Delivering` with `active_lease = true` (`RecvDeliveryLease`, serializing concurrent same-Domain retries).
    - **If Domain teardown begins while `Delivering` (`active_lease == true`)** — whether after `Ready -> Delivering` before `copy_to_user` starts, during `copy_to_user`, or after `copy_to_user` succeeds before lease release — the already-started delivery finishes under `RecvDeliveryLease`, which keeps the Domain, slot, `DeliveredMessage`, `HandleToken`, `AddressSpacePin`, and output `UserCopyPin` alive until copy-out completes (`drain_and_close` returns `DrainingInProgress` while `active_lease == true`; no locks held during `copy_to_user`):
      - **Copy-out succeeds:** Reacquires Domain lock, clears `delivery = None`, sets `state = Empty`, `active_lease = false`, and returns `Ok(bytes)` (consumed **exactly once**; any transferred `HandleToken` is then closed normally by `drain_and_close`).
      - **Copy-out fails:** Reacquires Domain lock: if `DomainState == Active`, reverts `Delivering -> Ready, active_lease = false` (same `seq` for retry); if `DomainState != Active`, closes any `delivery.transferred_cap.handle` **exactly once** via `DomainAuthority::close_handle`, sets `delivery = None`, `state = Retired`, `active_lease = false`, and returns `Err(UserCopyFault)`. Teardown resumes only after all `active_lease` flags are `false`.
  - **Protected Receive & Teardown:** If no `Ready` entry exists (and `flags & RETRY_PENDING == 0`), pre-reserves `Reserved` with `active_lease = true` (only while `DomainState == Active`), drops lock, calls `IpcManager::receive`:
    - `WouldBlock`/error -> `Empty`, drop lease.
    - `Ok(Some(msg))` -> reacquire Domain lock: if `DomainState == Active && slot.state == Reserved`, publish `Ready`/`Delivering` and copy out; if teardown began (`DomainState != Active` or `slot.state == Retired`), do **not** publish for user retry—close any `msg.transferred_cap.handle` **exactly once** via `DomainAuthority::close_handle` (or retain for `drain_and_close`) and mark `Retired`, preventing late publication into a drained Domain. `drain_and_close` returns `DrainingInProgress` while any `active_lease == true`, then closes any remaining `Ready` `transferred_cap.handle` via `DomainAuthority::close_handle`.

---

## 8. Minimal Executable-Image Loading & TLS Contract

- **Delivery Mechanism:** Concrete Limine `BootModule` (`/boot/wp10-user.elf` in `scripts/build-uefi-image.sh` + `boot/limine.conf`), mapped via `BootContract.modules` HHDM `PhysRange` (`OwnerClass::KernelPermanent`).
- **Exact Numeric Bounds:**
  - `MAX_USER_ELF_SIZE = 2 * 1024 * 1024` (2 MiB)
  - `MAX_USER_ELF_PHDRS = 16`
  - `MAX_USER_LOAD_SEGMENTS = 4`
  - `USER_IMAGE_MIN_VADDR = 0x0000_0000_0040_0000`
  - `USER_IMAGE_MAX_VADDR = 0x0000_7FFF_FFFF_0000`
  - `USER_STACK_SIZE = 16 * 1024` (16 KiB) + `4096` B guard page below; `USER_STACK_TOP = 0x0000_7FFF_FFFF_0000`.
- **Ordered Pre-Allocation Validation Rules (executed strictly before any PMM/VMM/Process allocation):**
  1. Verify `64 <= elf.len() <= MAX_USER_ELF_SIZE`.
  2. Verify ELF64 identity (`0x7F,"ELF"`, `ELFCLASS64 = 2`, `ELFDATA2LSB = 1`, `EI_VERSION = 1`), `e_type == ET_EXEC (2)`, `e_machine == EM_X86_64 (62)`, `e_version == 1`, `e_ehsize == 64`, `e_phentsize == 56`, `e_phnum <= MAX_USER_ELF_PHDRS`.
  3. Checked arithmetic: `ph_end = e_phoff.checked_add((e_phnum as u64).checked_mul(56)?)? <= elf.len() as u64` and `e_phoff >= 64`.
  4. Scan all `e_phnum` headers: accept only `PT_NULL (0)` and `PT_LOAD (1)` (reject `PT_INTERP`, `PT_DYNAMIC`, `PT_TLS`, `PT_SHLIB`, and all other types). For each `PT_LOAD`:
     - Increment `load_count` (`<= MAX_USER_LOAD_SEGMENTS`).
     - Reject unknown `p_flags` (`p_flags & !0x7 != 0`), zero-permission segments (`p_flags & 0x7 == 0`), and `W^X` violations (`(p_flags & 0x6) == 0x6`).
     - Reject `p_memsz == 0` and `p_filesz > p_memsz`.
     - Checked arithmetic: `p_offset.checked_add(p_filesz)? <= elf.len() as u64` and `vaddr_end = p_vaddr.checked_add(p_memsz)?`.
     - Verify `p_vaddr >= USER_IMAGE_MIN_VADDR` and `vaddr_end <= USER_IMAGE_MAX_VADDR`.
     - Verify `p_align == 0x1000` and `(p_vaddr & 0xFFF) == (p_offset & 0xFFF)`.
     - Compute checked page-rounded range `[page_floor(p_vaddr), page_ceil(vaddr_end))` (`<= USER_IMAGE_MAX_VADDR`) and reject if it overlaps any previously accepted `PT_LOAD` page-rounded range.
  5. Require `load_count >= 1` and verify `e_entry` lies inside `[seg.p_vaddr .. seg.p_vaddr + seg.p_memsz)` of an accepted executable (`PF_X`, `!PF_W`) `PT_LOAD` segment.
- **TLS Policy:** **Explicitly DEFERRED in WP-10.** `PT_TLS` is rejected; `IA32_FS_BASE = 0` for all WP-10 user Threads; `crates/ferrum-rt` uses zero TLS relocations.
- **Rollback:** Any failure before `ProcessManager::commit_process` calls `VmmManager::destroy` (or quarantines on unpin failure) and `ProcessManager::abort_creation`; zero Threads are scheduled.

---

## 9. Native Rust Userspace Runtime (`crates/ferrum-rt`) & Initial Stack

- **Target & Linking:** `#![no_std]` static `ET_EXEC` for `x86_64-unknown-none` with user linker script (`0x0000_0000_0040_0000`, `RO`/`RX`/`RW` page-aligned `PT_LOAD` segments only, no `.tbss`/`.tdata`/`.interp`/`.dynamic`).
- **Exact Initial Stack & Registers:**
  - `UserBootInfo` (`#[repr(C)]`, 64 bytes, 16-byte aligned) is written at `0x0000_7FFF_FFFE_FFC0` (`USER_STACK_TOP - 64`).
  - Initial `RSP = 0x0000_7FFF_FFFE_FFC0` (`RSP % 16 == 0`), `RDI = 0x0000_7FFF_FFFE_FFC0`, all other GPRs = `0`.
  - `_start` (`#[unsafe(naked)]`) calls `rust_entry(info: &UserBootInfo) -> !` (pushing return address for SysV 16-byte alignment), then calls `SYS_PROC_EXIT(code)`.
  - **Arguments/Environment:** None (`argc = 0`); configuration is exclusively via `UserBootInfo` (`64` B, `#[repr(C, align(16))]` per §7.1).
- **Allocator:** Static `64 KiB` `.bss` bump allocator (`USER_HEAP_SIZE = 65536`) synchronized via `AtomicUsize` CAS (safe even if multi-Thread user code is added later); OOM returns `null_mut()`, panic handler writes via `SYS_DIAG_WRITE` (if cap present) and calls `SYS_PROC_EXIT(1)`.

---

## 10. Bootstrap Authority & Diagnostic Sink

- **Diagnostic Resource:** Add `ResourceKind::DiagnosticSink = 7` (`RIGHT_USE | RIGHT_WRITE | RIGHT_DERIVE`) in `cap/mod.rs` + `cap/capability.rs`, owned by the Kernel diagnostic sink (`ResourceIdentity::new(ResourceKind::DiagnosticSink, 1, 1)`). Requires a small implementation-local addition to `ResourceKind` consistent with `AC-01` §2 (no global registry, no AC-01 contract break).
- **Bootstrap Sequence (Atomic Publication):**
  1. Create `dom_u` (`DomainKind::User`) and `dom_k` (`DomainKind::KernelWorker`).
  2. Create Channel pair (`create_channel_pair(&domains, &rev, dom_u, dom_k)`), installing `ep_u` (`RIGHT_USE | RIGHT_READ | RIGHT_WRITE | RIGHT_CONTROL | RIGHT_DERIVE`) in `dom_u` and `ep_k` in `dom_k`.
  3. Grant root `ResourceKind::DiagnosticSink` (`RIGHT_USE | RIGHT_WRITE`) in `dom_u` -> `(diag_handle, diag_cap)`.
  4. Load static ELF64 into private `AddressSpace`, map stack + `UserBootInfo`, `VmmManager::publish`, `ThreadManager::initialize_user_thread`.
  5. `ProcessManager::begin_create -> ... -> commit_process`. Any failure aborts creation, closes domains/endpoints, and destroys `AddressSpace`.

---

## 11. Locking, Ownership & Failure Matrix

Preserves exact `LockRank` order (`sync/rank.rs`): `VMM (10) -> PMM (20) -> PROCESS (25) -> DOMAIN_MGR (28) -> WAIT_QUEUE (30) -> TRANSFER_COORD (35) -> CAP_DOMAIN (40) -> REVOCATION (50) -> IPC_CHANNEL (52) -> IPC_RECOVERY (53) -> THREAD (55) -> SCHEDULER (60)`.
- **No locks held** across `_user_copy_bytes`, `SYS_IPC_WAIT` blocking, or `Scheduler::prepare_switch`.
- **`prepare_switch` (`IF=0`):** Updates `TSS.rsp0`, `CpuLocal.current_kernel_rsp`, `CpuLocal.current_thread_*`, and `CR3` (`AddressSpacePin` keeps `AddressSpace` alive until `Thread` retirement).
- **Committed Copy-Out Recovery (Domain-Owned & Lease-Protected):** `UserCompletionTable` (`copy_out_pending` + `request_cookie` + `CompletionOpLease`) and `DomainSlot.pending_recv_deliveries` (lowest-`seq` FIFO + `RecvDeliveryLease`) are **Domain-owned** rather than Thread-owned. Both survive issuing/receiving Thread exit so another Thread in the **same** Domain can deterministically retrieve the committed `UserCompletionToken` or `DeliveredMessage` without re-sending or re-installing capabilities. On Domain teardown (`drain_and_close`), new reservations and `Ready -> Delivering` claims are blocked, active `CompletionOpLease` / `RecvDeliveryLease` holders finish their in-flight copy-out (`DrainingInProgress` while any lease is active; failed copy-out during teardown closes any `HandleToken` immediately rather than reverting to `Ready`), `consume_retry_pending` entries resolve before reclamation, and unclaimed `Ready` `pending_recv_deliveries` close each installed `HandleToken` **exactly once** via `DomainAuthority::close_handle`.

---

## 12. Invariant-to-Test Traceability & QEMU/OVMF Plan (`test-wp10-user`)

Every invariant maps to positive, negative/denial, and fault-injection tests:
- **`SYS-001`:** `SYSCALL` arg/return round-trip; `sanitize_user_rflags` bit-level test proving `DF=1` on input is cleared to `DF=0` and `IF=1`/bit-1 preserved; unknown syscall# denied; `IRETQ` fallback verified; non-canonical `RIP`/`RSP` terminates Thread; HMP `nmi` + PIT IRQ exercise `did_swapgs`.
- **`SYS-002` / `ABI-003`:** `SYS_ABI_INFO` valid vs malformed `size`/`version`/alignment/flags; `UserCompletionTable` monotonic `(token_lo, token_hi)` issuance, bounded lookup, and `u64::MAX` overflow rejection; `SYS_IPC_SEND` reservation lease vs Domain teardown (before commit, after commit before bind, and during copy-out/pending publication), copy-out fault + same-Domain cross-Thread retry after issuing Thread exit via `IPC_SEND_FLAG_RETRIEVE_PENDING`, `request_cookie` collision rejection, and foreign-Domain recovery denial; `SYS_IPC_RECV` reservation lease vs Domain teardown (before/after commit, cap install racing teardown, late receive blocked from draining Domain), multiple pending deliveries retrieved in deterministic lowest-`seq` FIFO order, concurrent same-delivery recovery serialization + repeated copy-out failure, Domain teardown racing `Delivering` (`RecvDeliveryLease`) across all 4 windows (after `Ready -> Delivering` before copy-out, during copy-out, after successful copy-out before lease release, and during failed copy-out preventing `Delivering -> Ready`), and exactly-once `HandleToken` closure on teardown; `SYS_IPC_POLL_COMPLETION` (`flags=0/1`, unknown `flags` rejected, malformed/foreign/stale token rejected, concurrent `poll`/`consume`/`cancel`, `consume_completion` unexpected failure after `Retiring` keeping `consume_retry_pending` pinned until resolved, slot reclamation only after all reservation and operation leases drop).
- **`MEM-005` / `MEM-007`:** Valid static ELF64 loads; oversized ELF, `e_phnum > 16`, `PT_LOAD > 4`, `p_memsz == 0`, integer overflow, `RWX`, `PT_INTERP`/`PT_TLS`, page-rounded overlap, and bad `e_entry` rejected before allocation; `copy_pins` blocks `unmap`/`protect`/`destroy`; `CR2` outside pinned range is fatal; `unpin` failure quarantines `AddressSpace`.
- **`AUTH-001` / `PROC-003`:** `SYS_DIAG_WRITE` / `SYS_IPC_*` require valid `Handle+Cap`; failed ELF load leaves zero runnable Threads.
- **QEMU/OVMF (`test-wp10-user`):** Boots `/boot/wp10-user.elf` in real Ring 3 (`CS=0x5B, SS=0x53`), executes `SYS_ABI_INFO`, `SYS_DIAG_WRITE`, unmapped user-copy fault containment, cross-Domain `SYS_IPC_SEND`/`RECV`/`WAIT`/`POLL_COMPLETION`, and `SYS_PROC_EXIT(0)`, emitting `[INFO] Wp10UserVerified`.

---

## 13. Implementation Ordering & Acceptance Checklist

1. `CpuLocal` + `RUNTIME_GDT` + `SYSCALL` MSRs + `rdmsr` `bit 63` `swapgs` in `exceptions.S`.
2. `VmmManager` `copy_pins` + `_user_copy_bytes` + `CR2`-checked `#PF` recovery.
3. `_syscall_entry` / `SYSRETQ` / `IRETQ` + 10 `v1` syscalls + committed-result stashes + `DiagnosticSink`.
4. `Scheduler::prepare_switch` (`TSS.rsp0`, `current_kernel_rsp`, `CR3`) + `initialize_user_thread`.
5. Constrained static ELF64 loader (`PT_TLS` deferred) + `crates/ferrum-rt`.
6. Host tests + `test-wp10-user` QEMU/OVMF + CI.

- [ ] `RUNTIME_GDT` + `IA32_STAR`/`LSTAR`/`FMASK`/`EFER.SCE` + `CR4.SMAP == 0` verified without breaking `check-kernel-elf.py`.
- [ ] `rdmsr 0xC000_0101` bit-63 `swapgs` active in `_nmi_entry`, `_exception_common`, and `_irq_common`.
- [ ] Single `SyscallFrame` (`144` B), `sanitize_user_rflags` (`0x8D5 | 0x202`, `DF=0`), `SYSRETQ` validation, `IRETQ` fallback, and non-canonical termination implemented.
- [ ] `copy_pins`, `MAX_USER_COPY_LEN = 512`, `_user_copy_bytes`, and `CR2`-checked `#PF` recovery tested.
- [ ] All 10 `v1` syscalls, exact `#[repr(C)]` ABI structs, Domain-scoped `UserCompletionTable` (`CompletionOpLease` for both reservation and operation lifetimes, `Retiring`, `consume_retry_pending`, `flags=0/1`, `SYS_IPC_CANCEL`), and Domain-owned FIFO `pending_recv_deliveries` (`RecvDeliveryLease` across `Delivering`/teardown windows, exactly-once handle closure) implemented and tested.
- [ ] Static ELF64 pre-allocation validation (bounds, overflow, page-rounded overlap, `W^X`, `PT_TLS` deferred) + `crates/ferrum-rt` operational in Ring 3 (`[INFO] Wp10UserVerified`).
- [ ] Full `cargo test --workspace --locked`, Clippy, ELF checks, `check-docs.py`, `verify-qemu-runtime.py`, and CI pass.
