# WP-13 — CPU Capability Enablement Design

**Work package:** `WP-13 — CPU Capability Enablement, FP/SIMD State Management, and Runtime Dispatch`
**Status:** `IMPLEMENTED — AWAITING INDEPENDENT REVIEW AND OWNER ACCEPTANCE`
**Date:** `2026-12-22`
**Implementation baseline:** `b38b22419e94f2c1b1c73f7030430314dc9f8f12` (branch `dev`; `main` unchanged at `d32d2feeafd7b194daceb6570b844ddf8a556ead`)
**Prior design source:** `8f10b1825a2908bed2424fd9890e0c2bbdd923f3` (compiler-policy baseline `6edeba9bdf46fd972d8895cd0fb82270ad1fcf9f`, CI run `50789045269`; WP-11 deferred follow-ups added at `41f0d0720f3ec2db045cd32f813f87a23f9924d6`)
**Package shape:** One integrated work package with one independent review and one owner acceptance gate (no sub-WPs or split tracks).
**Policy reference:** [IMPLEMENTATION-PLAN.md — Section 2 (CPU capability utilization policy)](docs/IMPLEMENTATION-PLAN.md#cpu-capability-utilization-policy)

> **WP-13 implementation & contract-status notice:** The WP-13 implementation is recorded in [Section 18](#18-implementation-evidence-verification-and-od-1od-3-decision-brief) and awaits independent review and owner acceptance. The global Kernel baseline remains soft-float, the crate-root compile-time guard in `crates/ferrum-kernel/src/bin/kernel.rs` remains intact (extended with `avx512f`), no C code or standalone `.S` FP module was added, and no `target-cpu=native` override exists. Proposed `ADR-43`, proposed `AC-06`/`AC-07` addenda, and `OD-1`–`OD-3` (including provisional `MAX_SUPPORTED_XSAVE_SIZE = 4096`) remain **unaccepted / owner-reserved**. Neither WP-14–WP-20 nor the deferred WP-11 follow-ups in [Section 14](#14-deferred-cross-cutting-follow-ups-tracked-alongside-wp-13) were implemented.

---

## 1. Architectural objectives, invariants, and non-goals

### 1.1 Objectives

Ferrum's long-term policy is to utilize supported x86_64 CPU capabilities safely while guaranteeing that **no feature-dependent instruction executes before all ten independent prerequisites hold**:

1. **Compiler permission:** the compiler/assembler is explicitly permitted to emit the instruction for an isolated code region (never silently via global flags or `target-cpu=native`).
2. **Hardware support:** the running CPU advertises the feature via `CPUID` (never inferred from the build host or `cfg(target_feature = ...)`).
3. **Control-register readiness:** required architectural control registers (`CR0`, `CR4`) are configured and read back.
4. **Extended-state readiness:** `XCR0` (when `XSAVE` is enabled), `MXCSR`, and `MXCSR_MASK` are validated and initialized.
5. **Per-CPU publication:** readiness metadata and state descriptors are published on the owning CPU using concrete atomic primitives (`AtomicU8` / `AtomicPtr` with explicit `Ordering::Release` / `Ordering::Acquire`).
6. **Per-Thread ownership and isolation:** every Thread permitted to execute FP/SIMD instructions owns an aligned, deterministically initialized state buffer with complete allocation rollback and zero-on-free reclamation.
7. **Context-switch correctness:** outgoing/incoming FP/SIMD state is eagerly saved and restored across every preemptive and cooperative switch.
8. **Exception and interrupt safety:** `#UD`, `#NM`, `#MF`, `#XM`, HardIRQ, `NMI` (`IST2`), `#DF` (`IST1`), `#MC` (`IST3`), and panic/fatal paths behave deterministically without assuming unowned state.
9. **Runtime dispatch eligibility:** dispatch slots select an optimized tier only after prerequisites 1–8 are verified.
10. **Verified baseline fallback:** if any prerequisite is absent, unsupported, oversized, or fails initialization, execution remains on a functionally equivalent lower tier (ultimately `Baseline`).

### 1.2 Alignment with existing invariant IDs

WP-13 introduces **no** conflicting invariant IDs. Requirements map to existing identifiers from accepted contracts:

- **`AC-06` (`06-boot-platform-scheduler.md`):** `BOOT-001`, `BOOT-002`, `IRQ-001`, `SCHED-001`, `SCHED-002`, `SCHED-003`.
- **`AC-07` (`07-userspace-abi-security.md`):** `ABI-001`, `ABI-002`, `ABI-003`, `SEC-001`, `SEC-002`, `REC-001`, `REC-002`, `RES-001`.
- **`AC-02` (`02-process-execution.md`):** `PROC-003`, `PROC-004`, `PROC-005` (non-DMA), `DOM-002`.
- **`AC-03` (`03-memory.md`):** `MEM-005`, `MEM-007` (non-DMA).
- **`AC-09` (`09-p0-closure.md`):** `SYS-001`, `SYS-002`, `SYS-003`.
- **WP-06 / WP-08 / WP-10 design invariants:** `WP06-01`–`WP06-12`, `WP08-04`, `WP08-06`, `WP08-08`, `WP10-01`–`WP10-04`.

### 1.3 Non-goals and strict exclusions

- Implementing CPUID discovery, `CR0`/`CR4`/`XCR0` initialization, `XSAVE`/`FXSAVE` buffers, runtime dispatch, or `scripts/check-kernel-no-mmx.py` within the original design-only pass (subsequently authorized separately under `OD-4` and implemented; see [Section 18](#18-implementation-evidence-verification-and-od-1od-3-decision-brief)).
- Enabling global `x87`, `MMX`, `SSE*`, `AVX*`, or `AVX-512` target features or `target-cpu=native` in `.cargo/config.toml`.
- Removing, weakening, or bypassing the crate-root guard in `crates/ferrum-kernel/src/bin/kernel.rs`.
- Treating `AVX-512` as a current implementation requirement (analyzed for future compatibility only).
- Claiming `mmx` is disabled solely because `rustc --print cfg` omits it.
- Replacing Ferrum's Rust-first Kernel with a mixed-language C/Assembly architecture.
- Modifying accepted WP-00–WP-12 behavior, WP-14 scope (`Documentation/changes/WP-14-DESIGN.md`), frozen contracts, or accepted ADRs (`ADR-01`–`ADR-42`).
- Implementing the two unrelated WP-11 review follow-ups tracked in [Section 14](#14-deferred-cross-cutting-follow-ups-tracked-alongside-wp-13).

### 1.4 Relationship to WP-14

`Documentation/changes/WP-14-DESIGN.md` (§3) explicitly states that WP-13 remains separate and deferred. WP-14 may perform only the narrow runtime checks strictly required for APIC/TSC platform readiness; it **must not** lift the global FP/SIMD compile-time guard, enable global target features, implement `XSAVE`/FP/SIMD Thread state, or claim completion of WP-13. During future implementation, any shared `CPUID` helper design should avoid duplicating leaf-`0x01` reads between APIC/TSC probing and WP-13's `CpuSnapshot` extension.

---

## 2. Verified current-state repository audit

Audited directly against branch `dev` at commit `1cd14356a3cce372a94b1043c46531e4022e9a69`.

### 2.1 Kernel binary, boot path, and exception/NMI/panic paths

| File | Current verified behavior | Relevance / gap for WP-13 |
|---|---|---|
| `crates/ferrum-kernel/src/bin/kernel.rs` (L24–37) | Crate-root `#[cfg(any(target_feature = ...))] compile_error!(...)` blocks `x87`, `sse`, `sse2`, `sse3`, `ssse3`, `sse4.1`, `sse4.2`, `avx`, `avx2`. Lines 20–23 note `mmx` is LLVM codegen-only (`rust-lang/rust#162235`). | Restricts the **entire crate's** global target features, not just early boot. **Gap:** `avx512f` is omitted from this list. |
| `crates/ferrum-kernel/src/bin/kernel.rs` (L702–3007) | Boot sequence: `EARLY_COM1.init()` → `publish_from_limine_requests(None)` → `cpu::ensure_nx_enabled()` → `gdt_tss::validate_kernel_gdt_and_tss()` → `install_boot_gs()` → `idt::install_final_idt()` → PIC/PIT/monotonic clock (`sti`, 3 ticks, `cli`) → `KERNEL_PMM.init_from_contract()` → stage BootModule → `KERNEL_VMM.init_kernel_space()` → WP-11 `install_runtime_gdt()` → `install_wp10_cpu_local()` → `enable_syscall_msrs()` → `IPC.init()` → `SCHED.init()` → load and launch `/boot/diag-service.elf` in the normal Userspace path. | **Zero** FP/SIMD initialization anywhere in the current boot path (`CR0.MP/EM/TS/NE`, `CR4.OSFXSR/OSXMMEXCPT/OSXSAVE`, `XCR0`, `XGETBV`/`XSETBV`, `FXSAVE`/`XSAVE`, `MXCSR`, `FCW`). The future `SaveMode::None` outcome therefore needs an explicit gate before the Userspace loader/Thread is committed; merely denying FP buffer allocation is insufficient. |
| `crates/ferrum-kernel/src/bin/kernel.rs` (L254–290, L454–507, L691–699, L3009–3022) | `ferrum_exception_dispatch`: `#PF` user-copy recovery or `TerminateUser` (`CS & 3 == 3`) or `FatalKernel`. `ferrum_exception_fatal` calls `sync::enter_fatal()`, formats hex/dec into `[u8; 64]`, calls `emit_fatal_and_halt`. `ferrum_nmi_emergency` calls lock-free `NMI_EMERGENCY.record_nmi()` → `terminal_halt()`. `panic` formats into `[u8; 23]` → `emit_fatal_and_halt`. | Zero FP/SIMD usage in any fatal/NMI/panic path. **Gap:** `TerminateUser` calls `THREADS.request_exit` + `finish_exit` + `handoff_to_scheduler(Exited)` **without** calling `procs.exit_process_with_ipc(...)` to tear down Process/Domain/AddressSpace. |
| `crates/ferrum-kernel/src/bin/kernel.rs` (L200–231, L610–639, L657–688) | `user_runtime::apply_switch_plan_and_switch(plan)` updates `CR3` → `TSS.rsp0` → `CpuLocal` → `ferrum_context_switch` for `user_runtime::THREADS`. Separately, `ferrum_irq_maybe_preempt` and `ferrum_thread_trampoline_rust` (`test-wp08-sched`/`test-wp09-ipc`) switch `KERNEL_THREADS` (Kernel-only, no `CR3`) by calling `KERNEL_SCHEDULER.prepare_switch(...)` + `ferrum_context_switch` directly. | **Gap:** Separate switch paths exist and `ferrum_context_switch(prev, next_rsp)` / `SwitchPlan` carry no FP/SIMD pointers. Eager FP/SIMD switching must extend `SwitchPlan` + `ferrum_context_switch` (or a shared switch helper used by both Kernel-only and User-Thread transitions). |

### 2.2 Architecture layer (`crates/ferrum-kernel/src/arch/x86_64/`) and syscall entry

| File | Current verified behavior | Relevance / gap for WP-13 |
|---|---|---|
| `cpu.rs` (L10–423) | `CpuSnapshot` holds `max_basic_leaf`, `max_ext_leaf`, `leaf1_edx`, `leaf1_ecx`, `ext1_edx`, `cr0`, `cr4`, `efer`, `rflags`. `validate_cpu_snapshot` checks `LM`, `PAE`, `MSR`, `CX8`, `CR0.PE\|PG`, `EFER.LME\|LMA`, `CR4.LA57==0`, `CR4.PCIDE==0`, `CR4.SMAP==0`, `RFLAGS.IF==0`, `NX`. `ensure_nx_enabled()` **actively writes and verifies `IA32_EFER.NXE` and `CR0.WP`**. `enable_syscall_msrs()` enforces `CR4.SMAP==0` and `lstar` bit 63. Queries **only** CPUID leaves `0`, `0x8000_0000`, `1`, `0x8000_0001`. | Does not inspect `leaf1_ecx` or FPU/MMX/FXSR/SSE/AVX/XSAVE bits; does not query leaves `0x07` or `0x0D` or execute `XGETBV`/`XSETBV`. **Doc correction:** prior §2.4 implied `CR0.WP` was only validated, whereas `ensure_nx_enabled()` writes it. **Test gap:** `cpu.rs` unit tests omit `PAE`, `MSR`, `CX8`, `PCIDE`, `SMAP`, and `PagingNotActive`. |
| `context.rs` (L17–111) | `SavedKernelContext { pub rsp: u64 }`. `init_kernel_thread_stack` builds an 8-word frame (`rflags=0x002`, `r15=gen`, `r14=idx`, `r13=arg`, `r12=entry`, `rbp=0`, `rbx=0`, `ret=trampoline`), ending with `RSP % 16 == 8` after `ret`. `ferrum_context_switch` saves/restores **only** `rbx`, `rbp`, `r12`–`r15`, `RFLAGS`. | No FP/SIMD/MXCSR save or restore. |
| `cpu_local.rs` (L15–237) | `BootCpuLocal` (24 B, `align(16)`) installed early via `install_boot_gs`; later replaced by `CpuLocal` (80 B, `align(16)`) via `install_wp10_cpu_local`. Both carry `BOOT_CPU_LOCAL_MAGIC = 0x4645_5252_554d_4753`. | No FP/SIMD readiness flag, save mode, `xsave_size`, `enabled_xcr0`, or `in_kernel_fpu` field. Design must account for the `BootCpuLocal` → `CpuLocal` replacement window. |
| `gdt_tss.rs` (L1–210) | `RUNTIME_GDT` (12 entries: `0x28` kcode, `0x30` kdata, `0x38` TSS, `0x48` star base, `0x53` udata, `0x5B` ucode). Single-core `set_runtime_tss_rsp0`. | Compatible; no changes required for FP/SIMD. |
| `idt.rs` (L1–234) | All 256 gates are 64-bit Interrupt Gates (`0x8E`, DPL=0). `IST1=#DF (8)`, `IST2=NMI (2)`, `IST3=#MC (18)`. **All other vectors (`6 #UD`, `7 #NM`, `14 #PF`, `16 #MF`, `19 #XM`) use `IST0`.** | `#UD`, `#NM`, `#MF`, `#XM` share the kernel stack (via `TSS.rsp0` on Ring 3 → 0 transition). |
| `entry.S` (L1–211) | First instruction `lidt [rip + _early_idtr]`, then `cli`/`cld`, 256 KiB entry stack (`and rsp, -16`), `push 0x2; popfq`, TSS/GDT/TR reload, `call ferrum_kernel_entry`. Does **not** touch `CR0`, `CR4`, `EFER`, `FS`, `GS`, or FP/SIMD. | Early boot is completely free of FP/SIMD instructions. |
| `exceptions.S` (L1–260) | Saves GPRs only; conditional `swapgs` via `rdmsr 0xC000_0101` bit-63 check; `and rsp, -16` before Rust call. | Zero FP/SIMD save/restore. |
| `syscall/syscall.S` (L1–169) & `entry.rs` (L1–107) | `_syscall_entry`: `swapgs`, switches to `gs:[16]`, pushes 144 B `SyscallFrame`, verifies magic/slot, `and rsp, -16`. `SYSRETQ` zeroes `rdi, rsi, r8, r9, r10`; `IRETQ` pops all GPRs. `_user_copy_bytes` is a pure byte-by-byte integer loop. `_user_thread_enter` enters Ring 3 via `iretq`. `sanitize_user_rflags(r) = (r & 0x08D5) \| 0x0202`. | Does **not** touch XMM/YMM/x87 registers on entry or return (safe only while Kernel stays soft-float and eager per-Thread switching isolates Threads). |

### 2.3 Thread, Process, Domain, Scheduler, Diagnostics, and Userspace

- **`thread/mod.rs` (L132–150, L84–102, L352–432):** `ThreadSlot` stores `stack: Option<KernelStackDescriptor>` and `ctx: SavedKernelContext`, with **no** FP/SIMD save-area field. Move-only preservation structs `ThreadInitError { error, stack, address_space }` and `ReclaimedThreadResources { stack, address_space }` enforce WP-08 rollback invariants — any future FP/SIMD buffer handle **must** be added to both. `initialize_user_thread` does **not** check `frame.user_rsp % 16`.
- **`proc/mod.rs` / `domain/mod.rs` / `sched/mod.rs`:** Staged creation (`begin_create` → `initialize_process` → `attach_domain` → `attach_thread` → `commit_process`) with `ProcessRollbackOutcome::{RolledBack, Quarantined}`. `SwitchPlan` has `{ prev_rsp_ptr, next_rsp, next_thread, next_kernel_rsp, next_cr3 }` — no FP/SIMD fields. Lock order: `VMM(10) -> PMM(20) -> PROCESS(25) -> DOMAIN_MGR(28) -> WAIT_QUEUE(30) -> TRANSFER_COORD(35) -> CAP_DOMAIN(40) -> REVOCATION(50) -> IPC_CHANNEL(52) -> IPC_RECOVERY(53) -> THREAD(55) -> SCHEDULER(60)`. All locks released before `ferrum_context_switch`.
- **`diag/` (`buffer.rs`, `serial.rs`, `service_proto.rs`):** Confirmed **zero** FP/SIMD dependency (pure integer/byte arrays, bounded CAS retries `16`, port I/O with budget `10_000`; `NmiEmergencySlot` is lock-free, GS-free, serial-free).
- **`ferrum-rt/` (`lib.rs`, `diag_proto.rs`, `diag_service.rs`, `ring3_integration_test.rs`):** Zero FP/SIMD source usage; integer/pointer-only syscall wrappers; `user.ld` bases at `0x00400000` and discards `.tdata*`/`.tbss*`.
- **Other CPUID call site:** `crates/ferrum-kernel/src/boot/contract.rs:102-117` (`probe_phys_addr_width`: leaves `0x8000_0000`, `0x8000_0008`).

### 2.4 Critical discrepancies and latent bugs discovered during audit

| # | Severity | Finding (verified in source) | Impact on WP-13 |
|---|---|---|---|
| **D1** | **High** | **`crates/ferrum-kernel/src/loader/process_loader.rs:536` (field at `554`) System V AMD64 stack-alignment bug:** `user_rsp = DEFAULT_USER_STACK_BASE + DEFAULT_USER_STACK_PAGES * PAGE_SIZE - 16` yields `RSP = 0x0080_3FF0` (`RSP % 16 == 0`). `_user_thread_enter` enters `extern "C" fn _start(boot_info_ptr) -> !` via `iretq` (no return address pushed), whereas System V AMD64 ABI requires **`RSP % 16 == 8`** at function entry. | Works today only because no 16 B-aligned stack spill (`movaps`) is emitted in `_start`. Enabling SSE/AVX in Ring 3 **will fault with `#GP(0)`** unless fixed (subtract 8 or add an assembly `_start` trampoline) **before** Ring 3 FP/SIMD enablement. |
| **D2** | **Medium** | **`avx512f` omitted from guards:** neither `crates/ferrum-kernel/src/bin/kernel.rs:24-34` nor `scripts/check-rust-target.py:37-47` forbids `target_feature = "avx512f"`. | Must be added alongside any future guard maintenance. |
| **D3** | **Medium** | **Release kernel ELF not built or checked in CI:** `.github/workflows/ci.yml` runs `check-kernel-elf.py` only on `debug/kernel`. | Future MMX/FP artifact audit must cover **both** Debug and Release ELFs (plus userspace ELFs). |
| **D4** | **Medium** | **Userspace build replaces `.cargo/config.toml`:** `scripts/build-uefi-image.sh:42-55` sets `RUSTFLAGS="$USER_RUSTFLAGS"`, wiping `[target.x86_64-unknown-none].rustflags` (drops `-C code-model=kernel` and `-C no-redzone=yes`, expected for CPL=3), with **neither** `check-rust-target.py` **nor** ELF audit run on `diag-service`/`ring3-integration-test`. | Supply-chain / flag-drift risk; future static checks must explicitly validate `ferrum-rt` binaries and their intended flags. |
| **D5** | **Medium** | **Fault termination skips Process/Domain teardown (`kernel.rs:274-278`):** `TerminateUser` exits the Thread without calling `procs.exit_process_with_ipc(...)`. | Relevant when routing Ring 3 `#MF`/`#XM`/`#UD`/`#NM` faults cleanly. |
| **D6** | **Medium** | **Separate `prepare_switch` callers (`kernel.rs:610-639`, `657-688`) switch `KERNEL_THREADS` without going through a shared FP-aware switch helper, and `SwitchPlan` carries no captured FP-state handles/pointers or execution-class snapshots.** | Add captured `prev_execution_class` / `next_execution_class` (`User` vs `KernelOnly/Idle`) and `prev_fpu_ptr` / `next_fpu_ptr` to `SwitchPlan`; invoke one Rust `switch_fpu_state(prev_class, prev_ptr, next_class, next_ptr)` helper exactly once from both User-Thread and Kernel-only switch callers, after the `CR3` update but before changing the `CpuLocal` current-Thread slot; keep the assembly switch ABI GPR-only. |
| **D7** | **Low** | **Stale comment/baseline notes:** `scripts/build-kernel.sh` retains WP-00 message; `Documentation/architecture/README.md:19`, `ARCHITECTURE.md:3`, and `IMPLEMENTATION-PLAN.md:6,195` still cite `ADR-01–ADR-31` while `DECISIONS.md:4` has accepted `ADR-01–ADR-42`. | Next available ADR number is **`ADR-43`**, not `ADR-32`. |
| **D8** | **High** | **No `SaveMode::None` Userspace startup gate exists:** the normal WP-11 boot path stages and calls `load_and_spawn_user_process()` for `/boot/diag-service.elf`; current source has no FP-state admission check. | If the selected CPU outcome is `SaveMode::None`, boot must remain Kernel-only and must not commit or schedule the diagnostic service or any other Ring 3 Process/Thread. Keep serial/Kernel diagnostics available and account for any staged ELF resource. |
| **D9** | **High** | **The historical AMD `FIP`/`FDP`/`FOP` workaround can disclose Kernel addresses:** the proposed `fnclex; emms; fildl [dummy_zero]` sequence writes the Kernel instruction/operand addresses into x87 error-pointer state; a User Thread can inspect that state with `FNSTENV` when the affected restore path leaves those pointers unchanged. | Replace the `FILD`-based workaround with a no-address `FNINIT` restore-preparation step, and route every x87-state restore—including `KernelFpuGuard` return and clean-init restore—through one audited helper. Never expose a Kernel pointer through the x87 environment. |

---

## 3. Verified compiler and toolchain evidence

All probes below were executed directly against the pinned toolchain on `2026-12-22`.

### 3.1 Pinned toolchain and Cargo configuration

- `rustc --version --verbose`:
  - `release: 1.100.1` (`20ddd01716a87c0fcf06ae4752d85a4abc15bcdf`, commit-date `2026-11-25`)
  - `host: x86_64-unknown-linux-gnu`
  - `LLVM version: 23.1.5`
- `rust-toolchain.toml`: `channel = "1.100.1"`, target `x86_64-unknown-none`.
- Host inspection tools present: `llvm-objdump` (**LLVM 23.1.8**), GNU `objdump` (**2.47.20260726**). Note minor LLVM version skew (`23.1.8` disassembler vs `23.1.5` codegen) — acceptable for x86_64 decoding, but CI should pin the disassembler version explicitly.
- `.cargo/config.toml`:
  ```toml
  [target.x86_64-unknown-none]
  rustflags = [
      "-C", "code-model=kernel",
      "-C", "relocation-model=static",
      "-C", "no-redzone=yes",
  ]
  ```
- `Cargo.toml`: edition `2024`, `rust-version = "1.100"`, `panic = "abort"` (dev & release), release `lto = "thin"`, `codegen-units = 1`.
- `scripts/check-rust-target.py`: enforces `rustc 1.100.1`, exact `rustflags`, rejects `[build].rustflags` and conflicting env overrides (`RUSTFLAGS`, `CARGO_ENCODED_RUSTFLAGS`, `CARGO_TARGET_X86_64_UNKNOWN_NONE_RUSTFLAGS`, `CARGO_BUILD_RUSTFLAGS`) and `-C target-cpu=` / `-C target-feature=`.
- **Stable-compiler limitation:** `rustc --print target-spec-json -Z unstable-options --target x86_64-unknown-none` fails on stable `1.100.1` (`-Z` is nightly-only). The canonical built-in target source is verified at Rust tag `1.100.1`, `compiler/rustc_target/src/spec/targets/x86_64_unknown_none.rs` (blob `0afe7a0b68b0d8e85a7f38965da716040404eaf5`): `RustcAbi::Softfloat`; LLVM target `x86_64-unknown-none-elf`; features `-mmx,-sse,-sse2,-sse3,-ssse3,-sse4.1,-sse4.2,-avx,-avx2,+soft-float`; `CodeModel::Kernel`; `PanicStrategy::Abort`; `disable_redzone = true`; `max_atomic_width = Some(64)`. This source-level verification replaces the need to copy unstable target JSON.

### 3.2 `rustc --print cfg` and `rustc --print target-features`

- **`rustc --print cfg --target x86_64-unknown-none` (no extra flags):**
  - Emits **only** `target_feature="fxsr"` (`panic="abort"`, `target_abi=""`, `target_arch="x86_64"`, `target_endian="little"`, `target_env=""`, `target_os="none"`, `target_pointer_width="64"`, `target_vendor="unknown"`, `target_has_atomic` 8/16/32/64/ptr).
  - None of `x87`, `mmx`, `sse`, `sse2`, `sse3`, `ssse3`, `sse4.1`, `sse4.2`, `avx`, `avx2`, or `avx512f` appear in `cfg`.
- **`rustc --print target-features --target x86_64-unknown-none` split:**
  - **Supported by `rustc`** (valid in `cfg` and `#[target_feature]` syntax): `adx`, `aes`, `avx`, `avx2`, `avx512f`, `avx512bw/cd/dq/vl/...`, `bmi1`, `bmi2`, `ermsb`, `f16c`, `fma`, `fxsr`, `lzcnt`, `pclmulqdq`, `popcnt`, `rdrand`, `rdseed`, `sha`, `sse`, `sse2`, `sse3`, `sse4.1`, `sse4.2`, `ssse3`, `x87`, `xsave`, `xsavec`, `xsaveopt`, `xsaves`, etc.
  - **Code-generation features supported by LLVM ONLY** (explicitly documented by `rustc`: *"Code-generation features cannot be used in cfg or #[target_feature], and may be renamed or removed in a future version of LLVM or rustc"*): **`mmx`**, **`soft-float`**, `sse-unaligned-mem`, `fsgsbase`, `avx10.1-512`, `avx10.2-512`, `avx512bmm`.

### 3.3 `#[target_feature(enable = "...")]` probe matrix (`rustc 1.100.1`, `--target x86_64-unknown-none`)

| Feature | Result | Exact diagnostic / issue |
|---|---|---|
| `x87` | **Rejected (E0658)** | `the target feature 'x87' is currently unstable` (`rust-lang/rust#150261`) |
| `ermsb` | **Rejected (E0658)** | `the target feature 'ermsb' is currently unstable` (`rust-lang/rust#150249`) |
| `mmx` | **Rejected (invalid)** | `the feature named 'mmx' is not valid for this target` (LLVM-only) |
| `sse`, `sse2`, `sse3`, `ssse3`, `sse4.1`, `sse4.2` | **Rejected (deny-by-default)** | `enabling the 'sse' target feature on the current target is unsupported due to LLVM backend issues` — `#[deny(x86_softfloat_sse)]` (`rust-lang/rust#117938`) |
| `avx`, `avx2`, `avx512f`, `fma`, `f16c`, `aes`, `pclmulqdq`, `sha` | **Rejected (deny-by-default)** | Same `#[deny(x86_softfloat_sse)]` hard error (`rust-lang/rust#117938`) — transitive `sse` dependency |
| `fxsr`, `xsave`, `xsaveopt`, `xsavec`, `xsaves` | **Accepted** | No warning/error |
| `bmi1`, `bmi2`, `popcnt`, `lzcnt`, `rdrand`, `rdseed`, `adx` | **Accepted** | No warning/error (pure GPR/scalar instructions) |

### 3.4 `-C target-feature` and LLVM IR empirical findings

1. **`-C target-feature=+avx2`:** emits `warning: target feature 'sse' must be disabled to ensure that the ABI of the current target can be implemented correctly` (`rust-lang/rust#162235`, phased out toward hard error) and enables `avx`, `avx2`, `sse`–`sse4.2`, `fxsr` in `cfg`.
2. **`-C target-feature=+soft-float` / `-soft-float`:** emits `warning: target feature 'soft-float' cannot be enabled/disabled with -Ctarget-feature: use a soft-float target instead` (`rust-lang/rust#162235`). Combining `-soft-float,+sse2` additionally warns that `soft-float` must be enabled and `sse` must be disabled for target ABI correctness.
3. **`-C target-feature=+mmx` / `-mmx`:** emits `warning: unknown and unstable feature specified for -Ctarget-feature: mmx` (`rust-lang/rust#162235`) and **never** emits `target_feature="mmx"` in `--print cfg`.
4. **Why `#[allow(x86_softfloat_sse)]` MUST NOT be used:** A throwaway probe compiling `#[allow(x86_softfloat_sse)] #[target_feature(enable = "sse2")] pub unsafe extern "C" fn p_sse2(a: f64, b: f64) -> f64` emitted LLVM IR containing **contradictory attributes** `"target-features"="...,-mmx,...,+soft-float,+sse,+sse2"`. Suppressing this lint is unsound and violates Ferrum's compiler-safety contract.
5. **Default LLVM IR baseline (`p_base`):** emitted `"target-cpu"="x86-64"` and `noredzone` with `"-mmx,-aes,-avx,...,-sse,-sse2,...,-ssse3,...,+soft-float"` — confirming LLVM *currently* sets `-mmx` in the IR attribute string even though `rustc` hides `mmx` from `cfg`. This does **not** prove linked binaries lack MMX/FP instructions (see finding 6).
6. **Inline assembly bypass proof:** `core::arch::asm!("emms", options(nostack))` compiled cleanly to `0f 77` (`emms`) on `x86_64-unknown-none` with default flags, and `fxsave64`/`fxrstor64`/`xsave64`/`xrstor64`/`xsaveopt64`/`xsavec64`/`xgetbv`/`xsetbv` all assembled cleanly inside `core::arch::asm!`. This confirms the state-save/restore and XCR0 instruction subset. The probe did **not yet** include `FNINIT`, `LDMXCSR`, or `STMXCSR`; compile-probe those three as the first implementation preflight before merging CPU-init wrappers. `VZEROUPPER` and explicit XMM/YMM register clobbers are deferred to the optional SIMD dispatch pilot. Therefore **compiler flags alone cannot guarantee absence of FP/SIMD/MMX instructions in the final ELF** — artifact-level verification (Section 10) is mandatory.

---

## 4. CPU feature-family prerequisite matrix

Features are grouped into three policy tiers: **Design Target**, **Future-Compatible Only**, and **Intentionally Unsupported / Excluded**.

| Family | Policy status | CPUID prerequisites | Control registers / `XCR0` | Architectural state & save/restore | Primary exceptions | Compiler support (`rustc 1.100.1` `x86_64-unknown-none`) | Fallback when unavailable |
|---|---|---|---|---|---|---|---|
| **x87** | Design target (Ring 3 compatibility; **not** used in Kernel core) | Leaf `0x01` `EDX[0]` (FPU) | `CR0.MP=1`, `CR0.EM=0`, `CR0.NE=1`; `CR0.TS=0` only when `save_mode != None` (otherwise `TS=1` denies Ring 3 FP/SIMD); `XCR0[0]=1` (mandatory when XSAVE enabled) | `ST0`–`ST7`, `FCW` (`0x037F`), `FSW`, `FTW`, `FIP`/`FDP`/`FOP`; saved in `FXSAVE`/`XSAVE` legacy region (512 B, 16 B-aligned for `FXSAVE`, 64 B-aligned for `XSAVE*`) | `#NM` (`TS`/`EM`), `#MF` (`NE=1` unmasked) | `#[target_feature(enable="x87")]` unstable (`E0658`, `#150261`); `-C target-feature=+x87` deprecated (`#162235`) | Software float / integer baseline; never emit x87 in Kernel core |
| **MMX** | Legacy Ring 3 compatibility only; **banned in Kernel** | Leaf `0x01` `EDX[23]` (MMX) | Shares x87 register file & tag word (`MM0`–`MM7` alias `ST0`–`ST7`); `CR0.EM=0`; `CR0.TS=0` only when `save_mode != None` (otherwise `TS=1` denies Ring 3 MMX); requires `EMMS` before subsequent x87 use | Same legacy x87 area in `FXSAVE`/`XSAVE` (no separate `XCR0` bit) | `#NM` (`TS`/`EM`), `#UD` if unsupported | LLVM codegen-only (not in `cfg`, invalid in `#[target_feature]`, `rust-lang` removed `stdarch` MMX intrinsics; LLVM deprecating `x86_mmx`) | Integer/SSE2 baseline; Kernel ELF audited to forbid `%mm0`–`%mm7`/`emms`/`femms` |
| **SSE / SSE2** | **Design target** (Ring 3 + isolated Kernel dispatch) | Leaf `0x01` `EDX[24]` (FXSR), `EDX[25]` (SSE), `EDX[26]` (SSE2) | `CR0.MP=1`, `CR0.EM=0`, `CR0.NE=1`; `CR0.TS=0` only when `save_mode != None` (otherwise `TS=1` blocks execution (`#NM` when other prerequisites are met; `#UD` when a feature/control prerequisite is absent)); `CR4.OSFXSR=1`, `CR4.OSXMMEXCPT=1`; `MXCSR` = `0x1F80 & MXCSR_MASK`; `XCR0[1]=1` when XSAVE enabled | `XMM0`–`XMM15` (16 × 128-bit) + `MXCSR` (bytes 24–27) & `MXCSR_MASK` (bytes 28–31); `FXSAVE` (512 B, 16 B-aligned) or `XSAVE*` (64 B-aligned) | `#UD` (`OSFXSR=0` or `EM=1`, or unmasked SIMD FP when `OSXMMEXCPT=0`), `#NM` (`TS=1`), `#XM` (unmasked w/ `OSXMMEXCPT=1`), `#GP` on unaligned 16 B access | `#[target_feature]` blocked by `#[deny(x86_softfloat_sse)]` (`#117938`) | Generic soft-float / integer `Baseline` |
| **SSE3 / SSSE3 / SSE4.1 / SSE4.2** | **Design target** (dispatch tier `Sse42`) | SSE2 prereqs + Leaf `0x01` `ECX[0]` (SSE3), `ECX[9]` (SSSE3), `ECX[19]` (SSE4.1), `ECX[20]` (SSE4.2) | Same as SSE/SSE2 — **no additional `XCR0` bits or state area** | Same `FXSAVE`/`XSAVE` legacy region | Same as SSE/SSE2; `#UD` if CPUID bit absent | Same `#117938` block | Fall back to `Sse2` (if ready) or `Baseline` |
| **AVX / AVX2** | **Design target** (arch flags `has_avx`/`has_avx2`; linear dispatch tier `Avx2`) | **Architectural:** `FXSR`, `SSE`, `SSE2` (legacy XMM/FXSAVE region) + Leaf `0x01` `ECX[26]` (`XSAVE`), `ECX[27]` (`OSXSAVE` after CR4 set), `ECX[28]` (`AVX`); AVX2 additionally requires Leaf `0x07.0` `EBX[5]` (`AVX2`). **`SSE4.2` is NOT an architectural prerequisite for AVX or AVX2.** *(Ferrum policy restriction: linear `DispatchTier::Avx2` selection may additionally require `SSE4.2` only as a tier-policy choice; see §6.2.)* | `CR4.OSXSAVE=1`; `CR0.TS=0` only when `save_mode != None` (otherwise `TS=1` blocks execution (`#NM` when other prerequisites are met; `#UD` when a feature/control prerequisite is absent)); `XCR0[2:0] = 0b111` (x87 + SSE + AVX/YMM) verified via `XGETBV(0)` | `YMM0`–`YMM15` upper 128-bit halves (`XCR0[2]`, component 2) + 64 B XSAVE header (`XSTATE_BV`, `XCOMP_BV`); **64 B-aligned** buffer sized dynamically from `CPUID.(0x0D,0):EBX` (typically 832 B) | `#UD` (`OSXSAVE=0` or `XCR0[2]=0`), `#NM` (`TS=1`), `#XM` on unmasked SIMD FP, `#GP` if buffer unaligned to 64 B | Same `#117938` block | Fall back to `Sse42` (if `SSE4.2` present) → `Sse2` → `Baseline` |
| **AVX-512** | **Future-compatible only** (not required for implementation) | AVX/AVX2 architectural prereqs + Leaf `0x07.0` `EBX[16]` (AVX-512F) + required subfeatures (`BW`/`DQ`/`VL`/`CD` etc.) | `CR4.OSXSAVE=1`; `XCR0[7:5] = 0b111` **all-or-none** (opmask `k0`–`k7`, `ZMM_Hi256`, `Hi16_ZMM`) + `XCR0[2:0] = 0b111` | Components 5/6/7; dynamic `CPUID.(0x0D,0):EBX` (typically 2688 B+); 64 B-aligned | Same as AVX + `#UD` if any of `XCR0[7:5]` absent; `#GP(0)` on `XSETBV` with partial `[7:5]` | Same `#117938` block | Fall back to `Avx2` → `Sse42` (if `SSE4.2` present) → `Sse2` → `Baseline` |
| **3DNow!, MPX, AMX, XOP, FMA4** | **Intentionally unsupported** | N/A | Do not set corresponding `XCR0` bits (`MPX` `[4:3]`, `AMX` `[18:17]`) | Excluded from Kernel `XCR0` mask and buffer cap | `#UD` if executed | Not used | Never enabled; fail closed |

---

## 5. Rust-first language policy and compiler isolation architecture

### 5.1 Isolation strategy comparison

| Strategy | `rustc 1.100.1` compatibility | Instruction leakage risk | LTO / inlining risk | Early-boot / ISR safety | Maintainability / testability | Verdict |
|---|---|---|---|---|---|---|
| **A. `#[target_feature(enable="...")]` inside `ferrum-kernel`** | **Blocked:** `sse*`, `avx*`, `avx512f`, `fma`, `aes` fail with `#[deny(x86_softfloat_sse)]` (`#117938`); `x87` unstable (`#150261`); `mmx` invalid | Low if ABI-isolated, but **cannot compile** without unsound `#[allow]` | Rust Reference forbids inlining `#[target_feature]` into weaker callers and forbids `#[inline(always)]`, irrelevant while `#117938` blocks it | Safe in theory | High in theory; unusable on `1.100.1` | **Rejected on `rustc 1.100.1`** |
| **B. Global `-C target-feature` flags on `ferrum-kernel`** | Unsound ABI warning (`#162235`) | **Severe:** LLVM auto-vectorizes/spills into XMM/YMM anywhere (early boot, NMI, `#DF`, panic, syscall entry) | Entire binary tainted | **Unsafe** before CR4/XCR0 init and without ISR FP save | Trivial to build; impossible to prove safe | **Rejected** |
| **C. Soft-float Rust Kernel + audited Rust `asm!` wrappers** | **Compatible today:** `core::arch::asm!` empirically assembles `FXSAVE64`/`FXRSTOR64`/`XSAVE64`/`XRSTOR64`/`XSAVEOPT64`/`XSAVEC64`/`XGETBV`/`XSETBV` on `x86_64-unknown-none`; `FNINIT`/`LDMXCSR`/`STMXCSR` are a small compile-only preflight at implementation start, not a reason for a separate assembly unit | **Low when tightly scoped:** Rust wrappers remain soft-float and use integer/pointer-only signatures; only explicit `asm!` blocks contain state-management instructions | **No separate `.S` / C unit needed:** `#[inline(never)]` wrappers retain auditable symbols; default side-effecting asm semantics plus exact ELF audit constrain placement and leakage | **High:** unreachable before dispatch publication; excluded from IST/early-boot/panic | Keeps ownership, validation, and wrappers in Rust; requires register/clobber review, ABI tests, and ELF disassembly audit | **SELECTED** |
| **D. Separately compiled Rust crates (custom JSON target `"rustc-abi": "x86-softfloat"` or non-softfloat staticlib)** | High build complexity; non-softfloat staticlib risks SysV ABI mismatch unless strictly integer-only C ABI; custom JSON requires nightly-parity target maintenance | Low if integer-only C ABI and no float/vector params | **Must** forbid cross-crate LTO/bitcode inlining (`-C embed-bitcode=no` / disable ThinLTO across boundary) | High if dispatch-gated | Better for large future SIMD kernels (e.g., crypto) once justified | **Future evolution of C** (not needed initially) |
| **E. C compilation units** | Requires pinning a C compiler (`clang`/`gcc`) in CI & build scripts | Same as C/D plus C undefined-behavior risk | Must disable LTO/cross-lang inlining | Same as C/D | Adds second language toolchain with no safety advantage over C or D | **Rejected** (violates Rust-first policy) |

### 5.2 Rust-first low-level instruction implementation (per mandatory policy)

**Rust remains the primary language** for all CPUID parsing, capability validation, tier selection, dispatch tables, `CpuLocal` metadata, Thread lifecycle/ownership, allocation rollback, exception classification, and host unit tests.

No new non-Rust source unit is justified by the current evidence. All capability parsing, validation, dispatch, state ownership, rollback, exception handling, and host tests remain Rust. The required architectural instructions are emitted through narrowly scoped `core::arch::asm!` blocks inside Rust `unsafe` wrappers. Keep the existing `ferrum_context_switch` boundary GPR/stack-transition-only; invoke the shared Rust `switch_fpu_state` helper before entering it. Revisit that boundary only if a concrete ordering proof shows the helper cannot satisfy a transition invariant; this does not authorize a new standalone FPU assembly module or a C toolchain.

1. **Exact requirement:** (a) Rust-owned wrappers for `FXSAVE64`/`FXRSTOR64`, `XSAVE64`/`XRSTOR64`/`XSAVEOPT64`/`XSAVEC64`, `XGETBV`/`XSETBV`, `FNINIT`/`LDMXCSR`/`STMXCSR` using `core::arch::asm!`; (b) one shared Rust `switch_fpu_state` helper called from every User-Thread and Kernel-only switch caller before the existing GPR-only `ferrum_context_switch`; and (c) optional future Rust dispatch routines whose only optimized instructions are in explicit inline-assembly blocks. These are Rust source implementations, not a language exception or separate assembly compilation units.
2. **Why ordinary safe Rust intrinsics / `#[target_feature]` cannot satisfy it, and why Rust `asm!` can:** (a) `rustc 1.100.1` has no safe/stable intrinsics for `FXSAVE`/`XSAVE`/`XSETBV`/`LDMXCSR` on `x86_64-unknown-none` and blocks `#[target_feature(enable = "sse*"/"avx*")]` via `#[deny(x86_softfloat_sse)]` (`rust-lang/rust#117938`) and `x87` via `E0658` (`#150261`); (b) suppressing that lint emits contradictory `+soft-float,+sse,+sse2` LLVM IR (Section 3.4); (c) the Section 3.4 probe empirically confirms the state-save/restore and XCR0 instruction subset in `core::arch::asm!`; `FNINIT`/`LDMXCSR`/`STMXCSR` remain a compile-only implementation preflight. There is therefore no evidence supporting a new `.S` or C implementation unit.
3. **Wrapper boundary:** Rust `unsafe fn` wrappers are sufficient for validation, ownership, error handling, and the instructions themselves via `asm!`; `KernelFpuGuard`, `FpuSaveArea`, and `switch_fpu_state` remain ordinary Rust abstractions. Keep the existing naked `ferrum_context_switch` boundary responsible for the GPR/stack transition only; perform the eager FP save/restore in the shared Rust helper immediately before entering it.
4. **Smallest reasonable implementation:** Put the wrappers in a Rust module under `arch/x86_64/`, mark state-changing entry points `unsafe` with explicit preconditions, use integer/pointer-only parameters, and keep each instruction sequence in a small `asm!` block. Do not add `fpu_ops.S`, a C file, or another compiler toolchain. If a later concrete constraint proves a particular sequence cannot be expressed safely in Rust `asm!`, document the exact rustc/LLVM limitation and seek owner authorization before introducing a standalone assembly unit.
5. **ABI & calling-convention boundary:** Rust wrappers use internal Rust APIs with integer/pointer-only parameters and no FP/vector values; any symbol crossing the existing assembly boundary uses the established integer-only System V AMD64 ABI. No `f32`/`f64`/vector/SIMD parameters or return values cross that boundary.
   - System V AMD64 **integer/pointer-only** C ABI (`extern "C"`): args in `rdi, rsi, rdx, rcx, r8, r9`, return in `rax`/`rdx` only. **No `f32`/`f64`/vector/SIMD parameters or return values across the boundary.**
   - Stack 16-byte aligned at `call` site (`RSP % 16 == 8` on callee entry); **no red-zone usage**; no dynamic stack allocation.
    - Callee-saved GPRs (`rbx, rbp, r12–r15`) preserved. **`VZEROUPPER` placement rule:** only Rust `asm!` AVX/VEX-tier Kernel routines (where `has_avx == true && CR4.OSXSAVE == 1 && XCR0[2] == 1`) may execute `VZEROUPPER` at routine exit *before* returning to soft-float Kernel code or restoring caller state. SSE-only routines must **never** emit `VZEROUPPER` (`#UD` on non-AVX CPUs such as `qemu64`/`Nehalem`). `VZEROUPPER` must **never** execute *after* `XRSTOR64` restores a User Thread's AVX state (see §8.2–§8.3).
    - For Rust state-save/restore wrappers: the `FpuSaveArea` pointer and XCR0 mask are bound to explicit GPR operands (e.g. pointer in a general register and mask in `rdx:rax`); no external FPU assembly stub or fixed C ABI is introduced.
6. **Preventing compiler optimization & LTO leakage:** Mark each low-level wrapper `#[inline(never)]` as a non-inlining hint, not as proof; the final ELF is authoritative. Avoid `pure`/`nomem`/`readonly` options on state-changing asm, declare every GPR input/output/clobber exactly, and use default side-effecting/memory-access semantics unless a reviewed proof permits narrower options. Keep the core crate soft-float; do not enable `target_feature` or global SIMD flags. If LTO inlines/clones a wrapper or emits an instruction outside its expected symbol, the artifact audit must fail until the code boundary or allowlist is corrected. Inline-assembly wrappers remain opaque asm operations in LLVM IR, so Debug and Release ThinLTO ELFs both require auditing.
7. **Auditing, testing, and maintenance:** Each Rust wrapper is allowlisted by exact `(binary, section, symbol_name, allowed_class)` tuple in the artifact-audit script (Section 10), verified on Debug and Release ELFs, and tested through host state-model tests plus QEMU multi-CPU-model execution (`qemu64`, `Nehalem`, `Haswell`). Re-evaluate only if a future Rust/LLVM release changes the `x86_softfloat_sse` or `x87` limitations.

---

## 6. Runtime CPUID discovery, dispatch publication, and fallback contract

### 6.1 CPUID discovery model (`IF=0`, never inferred from `cfg`)

Extend `CpuSnapshot` additively (preserving all existing WP-02/WP-10 checks) to query:

| Leaf / Subleaf | Guard before query | Registers / bits captured | Malformed / unsupported handling |
|---|---|---|---|
| `0x00` | Always | `EAX` = `max_basic_leaf` | Require `>= 1` (existing check) |
| `0x01` | `max_basic_leaf >= 1` | `EDX`: `FPU[0]`, `MMX[23]`, `FXSR[24]`, `SSE[25]`, `SSE2[26]`; `ECX`: `SSE3[0]`, `SSSE3[9]`, `SSE4_1[19]`, `SSE4_2[20]`, `XSAVE[26]`, `OSXSAVE[27]`, `AVX[28]` | Missing bits mark feature absent; inconsistent combo (e.g., `SSE2 && !SSE`, `SSE && !FXSR`, `AVX && !XSAVE`) forces tier downgrade to highest internally consistent subset |
| `0x07`, `ECX=0` | `max_basic_leaf >= 7` | `EBX`: `AVX2[5]`, `FDP_EXCPTN_ONLY[6]` (informational only), `ZERO_FCS_FDS[13]` (informational only), `AVX512F[16]` (informational only; not enabled) | If `max_basic_leaf < 7`, treat leaf as all-zero (`AVX2=false`, `AVX512F=false`). **Do NOT use `EBX[6]` or `EBX[13]` to gate AMD `FXSAVE`/`XRSTOR` leak mitigation** (see §6.1.1). |
| `0x0D`, `ECX=0` | `max_basic_leaf >= 0x0D && leaf1_ecx.XSAVE` | `EAX` (`xcr0_supported_lo`), `EDX` (`xcr0_supported_hi`), `EBX` (`xsave_size_current`), `ECX` (`xsave_size_max_all`) | **Never query `XGETBV(0)` until `CR4.OSXSAVE=1` is written and confirmed via readback (and `CPUID.01H:ECX.OSXSAVE==1`).** If `xsave_size_max_all < 576` or `xsave_size_current < 576` or `xsave_size_current > xsave_size_max_all` or overflows/inconsistent, treat `XSAVE` as unusable and skip `XSETBV` (fall back to `FXSAVE`). |
| `0x0D`, `ECX=1` | `max_basic_leaf >= 0x0D && leaf1_ecx.XSAVE` | `EAX`: `XSAVEOPT[0]`, `XSAVEC[1]`, `XGETBV1[2]`, `XSAVES[3]` (informational) | All-zero if unsupported; `XSAVEOPT` selected only when bit 0 is 1 |
| `0x0D`, `ECX=n` (`n=2..`) | Only for bits actually proposed in `target_xcr0` | `EAX` (size), `EBX` (offset), `ECX[0]` (user=0 vs supervisor=1), `ECX[1]` (compacted align flag) | Verify `ECX[0] == 0` and **`offset + size <= xsave_size_max_all` (`ECX`)** (checked add) *before* `XSETBV`, because `EBX` (`xsave_size_current`) reflects only the *pre-`XSETBV`* `XCR0` (typically `576` B). Re-verify `offset + size <= xsave_size_current` (`EBX`) *after* `XSETBV`. |
| `0x8000_0008` | `max_ext_leaf >= 0x8000_0008` | `EBX[2]`: AMD `XSaveErPtr` / `XSAVEERPTR` (positive capability: `1` = always saves/restores x87 FP error pointers) | Extended leaf is already required by `cpu.rs` (`>= 0x8000_0008`). If `is_amd == true` and (`max_ext_leaf < 0x8000_0008` or `EBX[2] == 0`), conservatively enable `needs_amd_fpu_ptr_clear` (see §6.1.1 & §7.3). |
| Vendor string (`0x00` `EBX,EDX,ECX`) | Always | `is_amd` boolean (`AuthenticAMD`) | Combined with `CPUID.8000_0008H:EBX[2]` (`XSAVEERPTR`) only — see §6.1.1. |

#### 6.1.1 Disambiguation of x87 error-pointer and selector CPUID fields

These three CPUID bits have **distinct meanings and polarities** and must never be conflated:

| CPUID leaf / subleaf / bit | Name | Polarity & architectural meaning | Vendor / scope | Prerequisite | How Ferrum uses it | Unavailable / inconsistent behavior |
|---|---|---|---|---|---|---|
| `CPUID.(EAX=07H, ECX=0):EBX[6]` | **`FDP_EXCPTN_ONLY`** | **Behavior / de-feature indicator.** `1` = processor updates x87 Data Pointer (`FDP`) *only* on x87 exceptions (not on normal non-exception x87 ops); `0` = legacy update behavior. | General x86 (Intel SDM Vol. 2A leaf `07H`) | `max_basic_leaf >= 7` | **Informational only.** Must **NOT** be used to select or skip the AMD `FXSAVE`/`XRSTOR` leak mitigation. | Treat as `0` (unknown/legacy); no mitigation decision depends on it. |
| `CPUID.(EAX=07H, ECX=0):EBX[13]` | **`ZERO_FCS_FDS`** | **De-feature indicator.** `1` = processor deprecates/zeroes x87 FPU CS (`FCS`) and FPU DS (`FDS`) values in environment saves; `0` = legacy `FCS`/`FDS` values preserved. | General x86 (Intel SDM Vol. 2A leaf `07H`) | `max_basic_leaf >= 7` | **Informational only.** Unrelated to `FIP`/`FDP`/`FOP` leak (`CVE-2006-1056` / `XSA-52`). | Treat as `0` (unknown/legacy); no mitigation decision depends on it. |
| `CPUID.(EAX=80000008H):EBX[2]` | **`XSaveErPtr` (`XSAVEERPTR`)** | **Positive capability indicator.** `1` = processor *always* saves and restores x87 FP error pointers (`FIP`, `FDP`, `FOP`) regardless of whether an unmasked exception (`FSW.ES`) is pending; `0` = error pointers may be skipped when `FSW.ES == 0`. | **AMD-defined** extended leaf (`AuthenticAMD`, mirrored by Linux `X86_FEATURE_XSAVEERPTR` / `X86_BUG_FXSAVE_LEAK`) | `max_ext_leaf >= 0x8000_0008` | Sets `needs_amd_fpu_ptr_clear = is_amd && (max_ext_leaf < 0x8000_0008 \|\| (ext8_ebx & (1 << 2)) == 0)`. Note: Linux additionally gates `X86_BUG_FXSAVE_LEAK` on CPU family `>= 6`. | **Conservative fail-safe:** if vendor is `AuthenticAMD` and `max_ext_leaf < 0x8000_0008` or bit 2 is `0` / ambiguous, execute `FNINIT` in the common restore-preparation helper immediately before every restore whose mask includes x87 state. Never use an address-bearing `FILD` workaround. |

 *(Non-AMD CPUs do not assume `CPUID.80000008H:EBX[2]` semantics; `needs_amd_fpu_ptr_clear` remains `false` for non-AMD vendors unless a separate vendor-specific erratum is evidenced. The AMD CPUID field is corroborated by Family 17h OSRR table `CPUID_Fn80000008_EBX`; physical hardware validation remains in §17.)*

**Separation of raw hardware vs. OS readiness:** `CpuCapabilities` keeps `hw_features` (immutable raw CPUID bits, including `has_sse42`, `has_avx`, `has_avx2` tracked independently) strictly separate from `os_enabled_xcr0` (verified via `XGETBV(0)`), `xsave_area_size`, `save_mode` (`None | Fxsave | Xsave | Xsaveopt`), `needs_amd_fpu_ptr_clear`, and `enabled_tier` (`Baseline | Sse2 | Sse42 | Avx2`, future `Avx512`).

### 6.2 Immutable dispatch-table publication and eligibility rule

```text
enum DispatchTier { Baseline = 0, Sse2 = 1, Sse42 = 2, Avx2 = 3 /* future: Avx512 = 4 */ }
```

- **Architectural capability vs. Ferrum dispatch policy:**
  - **Architectural AVX/AVX2 readiness (`has_avx_ready`, `has_avx2_ready`)** requires `FXSR && SSE && SSE2 && XSAVE && OSXSAVE && CR4.OSXSAVE==1 && XCR0[2:0]==0b111 && AVX` (plus `CPUID.07.0:EBX.AVX2[5]` for AVX2). It does **NOT** require `SSE4.2`. Ring 3 AVX/AVX2 execution and `XSAVE` state management follow these architectural prerequisites alone.
   - **Ferrum linear dispatch-tier policy:** If a future Rust dispatch routine with an explicit `asm!` body in `DispatchTier::Avx2` intentionally assumes `SSE4.2` alongside `AVX2` (to avoid maintaining a separate `Avx2WithoutSse42` Kernel tier), that requirement is a **Ferrum policy restriction**, NOT an x86 architectural prerequisite. Any CPU with `has_avx2_ready && !SSE4.2` still retains `has_avx2_ready == true` for Ring 3 / `XSAVE`, while Kernel dispatch selects `Sse2` (or a dedicated AVX2 routine if one is later added without `SSE4.2`).
- **Strict eligibility rule:** A dispatch table slot selects tier `T` **if and only if**:
  `compiler_isolated(T) && hw_consistent(T) && arch_regs_ready(T) && xcr0_verified(T) && state_buffer_policy_ready(T) && tier_policy_met(T)`.
- **Concrete atomic publication mechanism (`core::sync::atomic`):**
  - Verified on pinned `rustc 1.100.1` / `x86_64-unknown-none`: `target_has_atomic="8"` and `target_has_atomic="ptr"` are natively supported (`rustc --print cfg`, §3.2). No global lock is required.
  - **Shared dispatch pointer:**
    ```rust
    static BASELINE_DISPATCH_TABLE: FpuDispatchTable = FpuDispatchTable::baseline();
    static ACTIVE_DISPATCH_TABLE: core::sync::atomic::AtomicPtr<FpuDispatchTable> =
        core::sync::atomic::AtomicPtr::new(
            &BASELINE_DISPATCH_TABLE as *const FpuDispatchTable as *mut FpuDispatchTable,
        );
    ```
  - **Initialization owner:** BSP (after the selected initialization outcome and every control/state invariant applicable to it are verified. For `SaveMode::None`, this includes verified `CR0.TS=1`; it does not require unavailable `CR4`/`XCR0`/`MXCSR` facilities. In future SMP, compute the minimum common usable tier across all online CPUs before releasing APs or updating via an init barrier).
  - **Write-once publication:** Populate a separate `static` `FpuDispatchTable` instance (write-once before publication, immutable forever after). Keep `ACTIVE_DISPATCH_TABLE` pointing to `&BASELINE_DISPATCH_TABLE` throughout initialization; publish a non-baseline table **only at the final publication point in §7.1 Step 7**, after `FpuCpuState.ready` has been released.
  - **Reader contract:** Every caller performs `let table = unsafe { &*ACTIVE_DISPATCH_TABLE.load(Ordering::Acquire) };` and calls through the returned immutable reference. Before publication (or if init fails), `load(Ordering::Acquire)` returns `&BASELINE_DISPATCH_TABLE` (never null).
  - **Immutability after publication:** Once stored with `Ordering::Release`, the pointed-to `FpuDispatchTable` is **never mutated** again. Under Rust's memory model (C++20 Release/Acquire), the `Release` store **happens-before** every subsequent `Acquire` load observing that pointer on any CPU (single-core `IF=0` today; valid for future SMP readers without locks).
- **Failure fallback:** Any pre-`XSETBV` validation failure, inconsistency, or oversized `XSAVE` requirement skips `XSETBV` and keeps `ACTIVE_DISPATCH_TABLE` at `&BASELINE_DISPATCH_TABLE` until final initialization completes. Step 7 may then publish only a fully verified lower tier; otherwise the baseline pointer remains unchanged. Record a bounded metadata-only diagnostic (`SEC-002`) and never abort baseline boot for an optional feature. (Unexpected `#GP`/`#UD` faults *during* `XSETBV` are **not** recoverable today; see §7.1 Step 5.)
- **Future SMP compatibility:** On future AP bring-up, each AP independently runs discovery + control-register init and computes its `ap_tier`. The shared `ACTIVE_DISPATCH_TABLE` publishes the **intersection** (minimum common tier across all online CPUs), or stays `&BASELINE_DISPATCH_TABLE` until all CPUs advertise homogeneous readiness — preventing cross-CPU `#UD` on Thread migration. (No SMP or AP startup is implemented here.)

---

## 7. Control registers, `XCR0`, `MXCSR`/`FCW`, and FP/SIMD state lifecycle

### 7.1 `CR0` / `CR4` / `XCR0` initialization sequence (single-core, `IF=0`)

1. **Preconditions:** `IF == 0`, **`CpuLocal` installed** (i.e., after `install_wp10_cpu_local`, because `BootCpuLocal` remains FP-free and has no `FpuCpuState` readiness slot), `CpuSnapshot` populated (Section 6.1), and static 64 B-aligned clean-init template buffer allocated/zeroed.
2. **`CR0` (always when FP/SIMD enablement runs):**
   - Set `CR0.MP` (bit 1) = `1` (`WAIT`/`FWAIT` obey `TS`).
   - Clear `CR0.EM` (bit 2) = `0` (disable x87 emulation; required for SSE/x87).
   - Set `CR0.TS` (bit 3) = `1` initially as a fail-closed gate while capability and save-mode selection are incomplete. Clear it only after `CR4.OSFXSR` and `CR4.OSXMMEXCPT` are successfully verified in Step 3; if no usable save mode is selected, Step 7 must set/retain `TS=1` and verify the readback. `TS=1` is not lazy switching here: `#NM` is never used to acquire or restore state; Ring 3 attempts are terminated when `SaveMode::None`.
   - Set `CR0.NE` (bit 5) = `1` (internal `#MF` delivery, never legacy external FERR#).
   - Preserve `CR0.PE`, `CR0.PG`, `CR0.WP`, and unrelated bits; read back and verify exact masked match.
3. **`CR4` (only if `FXSR && SSE && SSE2`):**
   - Set `CR4.OSFXSR` (bit 9) = `1`.
   - Set `CR4.OSXMMEXCPT` (bit 10) = `1` (route unmasked SIMD FP exceptions to `#XM`, not `#UD`).
   - Read back and verify; only after both bits are confirmed, clear `CR0.TS` and verify the readback before executing any FP/SIMD state instruction in Steps 4–5. If either CR4 bit cannot be verified, keep `CR0.TS=1`, leave `save_mode = None` and `enabled_tier = Baseline`, and **skip Steps 4–5**. This is a valid baseline-only outcome, not an initialization failure: Step 7 still finalizes the baseline metadata and publishes `ready = 1` once the `CpuLocal` state record and its required metadata are valid. With `TS=1`, Ring 3 FP/SIMD use is denied and terminated (`#NM` when the instruction's other prerequisites are met; `#UD` when a separate feature/control prerequisite is absent); no FP/SIMD instruction or non-baseline dispatch is thereby authorized.
4. **`MXCSR` & `MXCSR_MASK` discovery (ONLY if Step 3 succeeded and `CR4.OSFXSR == 1` read back):**
   - Execute `FXSAVE64` into a temporary 16 B-aligned stack/static scratch buffer (zeroed first).
   - Read `MXCSR_MASK` from offset `0x1C` (bytes 28–31). Per Intel SDM Vol. 1 Ch. 11, if `MXCSR_MASK == 0` (legacy CPUs), default `mxcsr_mask = 0xFFBF`.
   - Compute `default_mxcsr = 0x1F80 & mxcsr_mask` (all SIMD FP exceptions masked, round-to-nearest-even, `FZ=0`, `DAZ=0`, sticky flags `0`). **Never** execute `LDMXCSR` with bits outside `mxcsr_mask` (causes `#GP`).
   - Execute `LDMXCSR default_mxcsr`.
   - **Only if `FPU[0] == 1`:** execute `FNINIT` (`FCW = 0x037F`: all x87 exceptions masked, 64-bit precision, round-to-nearest).
   - Populate the static 64 B-aligned clean-init template buffer (Section 7.3). **Do not publish `FpuCpuState.ready` or a non-baseline dispatch table in this step**; publication is deferred until the final save mode and all hardware state have been selected and verified in Step 7.
5. **`CR4.OSXSAVE` & `XCR0` (only if Step 4 succeeded AND `XSAVE && AVX`):**
   - **Architectural exception behavior & recovery limitation:** Per Intel SDM Vol. 2B & AMD64 APM Vol. 3, `XSETBV` raises **`#UD`** if `CPUID.01H:ECX.XSAVE[26] == 0`, `CR4.OSXSAVE[18] == 0`, or a `LOCK` prefix is used, and raises **`#GP(0)`** if `CPL != 0`, `ECX != 0`, `XCR0[0]` (x87) is cleared, any reserved/unsupported bit is set, `XCR0[2]` (AVX) is set with `XCR0[1]` (SSE) == 0, or another component dependency fails. `XGETBV` raises `#UD` if `XSAVE == 0` / `CR4.OSXSAVE == 0` and `#GP(0)` for unsupported `ECX` values (`ECX == 1` requires `CPUID.(0x0D,1):EAX.XG1[2] == 1`). **Ferrum's current exception handler (`kernel.rs:254-290`) only recovers `#PF` during user-copy — it has NO `#GP`/`#UD` exception-table fixup mechanism during CPU initialization.** Therefore:
     - **Do NOT claim automatic fallback after an `XSETBV` fault.** Reject every invalid/unsupported/oversized configuration **before** executing `XSETBV`.
     - If an unexpected `#GP(0)` or `#UD` nonetheless occurs on `XSETBV` (e.g., buggy hypervisor contradicting `CPUID`), it executes **`FatalKernel` (fail closed)**. Supporting recoverable `XSETBV` faults would require a separate, reviewed Kernel exception-table fixup mechanism (not proposed here).
   - Set `CR4.OSXSAVE` (bit 18) = `1`; read back `CR4` **and** re-query `CPUID.01H:ECX.OSXSAVE` (bit 27). Clear `CR4.OSXSAVE` (verify readback `0`) and fall back to `FXSAVE` **without calling `XSETBV` or `XGETBV`** if either is 0.
   - Compute `target_xcr0 = (XCR0_X87 | XCR0_SSE | XCR0_AVX) & xcr0_supported` where `XCR0_X87 = 1 << 0`, `XCR0_SSE = 1 << 1`, `XCR0_AVX = 1 << 2`.
   - **Pre-`XSETBV` validation (if ANY check fails, skip `XSETBV`/`XGETBV`, clear `CR4.OSXSAVE` with readback `0`, and fall back to `FXSAVE`):**
     - `CPL == 0`, `IF == 0`, `ECX == 0`.
     - `max_basic_leaf >= 0x0D` and `xsave_size_max_all >= 576` (checked bounds from `CPUID.(0x0D,0)`).
     - `target_xcr0 & XCR0_X87 != 0` (clearing bit 0 is illegal).
     - `target_xcr0 & XCR0_SSE != 0` (without bit 1, `XSAVE` skips saving `XMM` registers!).
     - If `target_xcr0 & XCR0_AVX != 0`, then `target_xcr0 & XCR0_SSE != 0`, **and** subleaf `CPUID.(0x0D,2)` confirms `ECX[0] == 0` (user state), checked `offset + size <= xsave_size_max_all`, **and** checked `offset + size <= MAX_SUPPORTED_XSAVE_SIZE` (pre-checks size cap *before* calling `XSETBV`!).
     - AVX-512 bits `[7:5]` are **excluded** in the current target (if ever enabled later, enforce **all-or-none** plus `XCR0[2:1]=0b11`).
     - No reserved or unsupported bits set (`target_xcr0 & !xcr0_supported == 0`).
   - Execute `XSETBV(ECX=0, EDX:EAX=target_xcr0)`. *(If this faults, it is `FatalKernel` per above — not a software fallback.)*
   - Execute `XGETBV(ECX=0)` (safe now because `CR4.OSXSAVE == 1` read back and `ECX == 0`) and verify exact match `== target_xcr0`. On any non-faulting `XGETBV(0)` readback mismatch, **enter `FatalKernel` (fail closed)**. `XCR0` has already been modified and this design defines no proven rollback sequence; do not issue a second `XSETBV`, clear `CR4.OSXSAVE` as an assumed rollback, or continue with `FXSAVE`.
   - **Re-query `CPUID.(0x0D, 0):EBX`** (now reflects *currently enabled* `XCR0`!) and verify `576 <= xsave_size <= MAX_SUPPORTED_XSAVE_SIZE` and each enabled component's `offset + size <= xsave_size`. Any unexpected post-`XSETBV` size/component discrepancy is **`FatalKernel` (fail closed)**; do not attempt an unverified `XCR0` rollback or fallback to `FXSAVE`.
6. **Select `save_mode`:**
   - If Step 5 (`XSAVE` + `AVX`) verified and `CPUID.(0x0D,1):EAX[0]` (`XSAVEOPT`) = 1 → `SaveMode::Xsaveopt`.
   - Else if Step 5 verified → `SaveMode::Xsave`.
   - Else if Step 4 (`CR4.OSFXSR=1`) verified (including `XSAVE && !AVX` CPUs) → `SaveMode::Fxsave`.
   - Else → `SaveMode::None` (`Baseline` only).
7. **Finalize immutable metadata and publish readiness (the only publication point):**
   - Complete the final `save_mode`, `enabled_tier`, `needs_amd_fpu_ptr_clear`, `xsave_area_size`, `enabled_xcr0`, `mxcsr_mask`, `has_avx_ready`, and `has_avx2_ready` values after all Step 3–6 checks and any fallback/reset path have completed. If `save_mode != None`, ensure the clean-init template buffer matches the selected save format and is fully initialized; for `SaveMode::None`, no FP/SIMD state template or state instruction is used.
   - Before publication, enforce the final `CR0.TS` invariant: `save_mode == SaveMode::None` requires `TS=1` with readback verification; `save_mode != SaveMode::None` requires `TS=0` with readback verification. A failed final readback is an initialization failure and must fail closed with `ready == 0`.
   - If initialization reaches a valid final state, including the valid `SaveMode::None` / `Baseline` outcome, write all `FpuCpuState` metadata while `ready == 0`, then execute exactly one **`state.ready.store(1, Ordering::Release)`**. This marks the metadata immutable and fully initialized; it does not imply AVX/AVX2 readiness. If initialization itself cannot establish a valid baseline state, leave `ready == 0` and fail closed.
   - Keep `ACTIVE_DISPATCH_TABLE` at `&BASELINE_DISPATCH_TABLE` unless a non-baseline table has been fully constructed and every routine's compiler/hardware/state prerequisites are verified. Only after `state.ready.store(1, Ordering::Release)`, publish that immutable table once with **`ACTIVE_DISPATCH_TABLE.store(table_ptr, Ordering::Release)`**. If no non-baseline tier qualifies, leave the pointer at the baseline table. Never publish a dispatch table that can observe incomplete `FpuCpuState` metadata.

### 7.2 `XSAVE` vs `XSAVEOPT` vs `XSAVEC` vs `XSAVES` & buffer-cap policy

| Instruction | Format | Optimizations | Complexity & decision |
|---|---|---|---|
| `FXSAVE64` | Fixed 512 B, 16 B-aligned | None | Mandatory fallback when `XSAVE` absent; cannot save `YMM`/`ZMM` |
| `XSAVE64` | Uncompacted, 64 B-aligned, fixed layout per `XCR0` | None | Baseline XSAVE when `XSAVEOPT` absent (e.g., older CPUs/virtualizers) |
| **`XSAVEOPT64`** | Uncompacted, 64 B-aligned, same layout as `XSAVE64` | **Init (`XINUSE`) + Modified (`XMODIFIED`)** | **RECOMMENDED when advertised** (`Haswell` sets `xsaveopt=true`). Skips writing unchanged state components on eager switch with zero format/compaction complexity |
| `XSAVEC64` | Compacted, 64 B-aligned (`XCOMP_BV[63]=1`) | Init only (**no modified optimization**) | Deferred: `Haswell` under QEMU 11.1.3 sets **`xsavec=false`**; adds variable-offset decoding complexity for future Userspace/signal/ptrace inspection |
| `XSAVES64` | Compacted + supervisor (`IA32_XSS`) | Init + Modified | Deferred: `Haswell` sets **`xsaves=false`**; no supervisor extended states (e.g., PT/CET/PKRU) are used today |

- **Buffer sizing rule:** Never hardcode 512 B or 832 B for `XSAVE*`. Always size from runtime `CPUID.(0x0D, 0):EBX` (after `XSETBV`), rounded up to a 64-byte multiple (and page-multiple if backed by PMM frame extents).
- **Recommended `MAX_SUPPORTED_XSAVE_SIZE` cap:** **`4096` bytes** (exactly 1 × 4 KiB `PAGE_SIZE`, bounding allocation to **1 frame per FP-owning Thread** while accommodating `x87+SSE+AVX` (~832 B) *and* future AVX-512 (~2688 B) without changing the allocation unit!).
  - *Alternative considered:* `1024 B` (fits `AVX` ~832 B, rejects future `AVX-512`); `2048 B` (awkward sub-page cap, still rejects `AVX-512`); unbounded (rejected — violates `RES-001` bounded allocation).
  - *Cap choice is provisional and deferred for owner decision at implementation planning (OD-3, Section 16).*

### 7.3 Per-Thread FP/SIMD ownership, clean init, and AMD leak mitigation

- **Who gets an FP/SIMD state buffer:**
  - **User Threads** (`DomainKind::User`): allocate an aligned FP/SIMD buffer during staged Thread creation **only when** `save_mode != SaveMode::None`.
  - **`SaveMode::None` admission rule:** A single Kernel-owned admission gate must run at the start of `load_and_spawn_user_process()`, before `begin_create` or any Process/Domain/AddressSpace/Thread allocation. It requires `FpuCpuState.ready.load(Acquire) == 1` and `save_mode != SaveMode::None`; otherwise it returns an explicit `FpuStateUnavailable` load error with no partially created resources. Every future Ring 3 entry path must route through this same gate. As a structural backstop, `ThreadManager::initialize_user_thread` must require a valid owning `FpuStateHandle`, so no User Thread can be committed/runnable without one. Production boot skips the diagnostic-service launch entirely when the gate denies admission. The Kernel may complete boot and run Kernel-only Threads, with serial/Kernel diagnostics remaining available. Any ELF staged before capability initialization remains a boot-owned resource and must follow an explicit retained/reclaimed lifetime; it must not be handed to the Process loader. A future restricted integer-only Userspace profile would require a separately specified ABI subset, verified compiler flags, and artifact-level proof that every admitted ELF avoids all FP/SIMD and state-management instructions; this WP does not define or authorize that profile. `#NM`/`#UD` termination remains defense in depth, not the admission policy.
  - **Kernel-only Threads** (`DomainKind::KernelWorker` / idle): **no** FP/SIMD buffer allocated by default (`fpu_state: None`). Attempting FP/SIMD outside an explicit `KernelFpuGuard` is a Kernel bug.
- **Alignment & backing:** `Fxsave` requires **16 B** alignment (512 B); `Xsave`/`Xsaveopt` require **64 B** alignment (`xsave_size <= 4096 B`). Backing each buffer in a dedicated 4 KiB zeroed frame extent (`PMM`) guarantees 4096 B alignment (satisfying both 16 B and 64 B), clean page-granularity ownership/zero-on-free, and exact `RES-001` accounting (`1` frame per User Thread; global ceiling **`MAX_THREADS = 32`** in `thread/mod.rs:19` caps worst-case total at **`32 × 4 KiB = 128 KiB`**, well below `MAX_PROCESSES=16 × MAX_THREADS_PER_PROCESS=8`).
- **Deterministic clean initial state (prevents cross-Thread leaks):**
  - Zero the entire buffer.
  - Write `FCW = 0x037F` at offset `0x00` (bytes 0–1).
  - Write `FTW` abridged = `0x00` at offset `0x04` (in `FXSAVE` abridged format, 1 bit/register where **`0` = empty**, `1` = valid — distinct from legacy `FSAVE`'s `0xFFFF`).
  - Write `MXCSR = default_mxcsr` (`0x1F80 & mxcsr_mask`) at offset `0x18` (bytes 24–27) and `MXCSR_MASK = mxcsr_mask` at offset `0x1C` (bytes 28–31).
  - For `XSAVE*`, header `XSTATE_BV` (offset `512`) = `0` (all components in architectural init state) and `XCOMP_BV` (offset `520`) = `0` (standard/uncompacted format).
- **AMD64 `FIP`/`FDP`/`FOP` leak mitigation (CVE-2006-1056 / XSA-52):**
  - On affected AMD processors — `AuthenticAMD` CPUs lacking **`CPUID.80000008H:EBX[2]` (`XSaveErPtr` / `XSAVEERPTR`)** (NOT `CPUID.07H.0:EBX[6]` `FDP_EXCPTN_ONLY` and NOT `CPUID.07H.0:EBX[13]` `ZERO_FCS_FDS`; see §6.1.1) — `FXRSTOR`/`XRSTOR` may leave prior `FIP`/`FDP`/`FOP` values unchanged when no pending unmasked x87 exception exists (`FSW.ES == 0`). When `needs_amd_fpu_ptr_clear == true` (i.e., `is_amd && (max_ext_leaf < 0x8000_0008 || (ext8_ebx & (1 << 2)) == 0)`), the common restore helper must execute **`FNINIT` (the no-wait form; do not use `FINIT`) immediately before every restore operation whose restore mask includes x87 state**: all `FXRSTOR64` operations and the current `XRSTOR64` operations (whose mask always includes `XCR0_X87`). `FNINIT` does not check for pending unmasked x87 exceptions before initialization; it resets the x87 control word, status word, tag word, and `FIP`/`FDP`/`FOP` environment to their architectural initial values; it leaves the x87 data registers unchanged, so the following restore must reload the requested x87 state (or its architectural init state). It does not modify XMM registers or `MXCSR`. Do not use `FILD` with a Kernel memory operand: a User Thread can inspect x87 environment pointers with `FNSTENV`, turning the old workaround into a Kernel-address disclosure. `FNINIT` is not a substitute for restoring state and must never be used on a partial restore whose mask excludes x87. Centralize this preparation so context switches, `KernelFpuGuard` return, and clean-init-template restore cannot bypass it.
- **Staged creation & WP-08 rollback (`WP08-04`, `PROC-003`):**
  - Pre-allocate `fpu_state: Option<FpuStateHandle>` (move-only, owning the backing `FrameExtentHandle` + metadata) in the caller alongside `kstack` and `as_pin` (matching today's `initialize_user_thread` signature at `process_loader.rs:557-564`), and add `fpu_state` to `ThreadSlot`, **`ThreadInitError`**, and **`ReclaimedThreadResources`**.
  - On failure during `initialize_user_thread` (or caller pre-allocation), fail closed returning `Err(ThreadInitError { error, stack, address_space, fpu_state })` so the caller reclaims every already-allocated resource with exact PMM conservation.
  - On Thread destruction (`reclaim_exited` / `abort_uncommitted`), **only after** the Thread is descheduled and no CPU holds its live state: zero the entire buffer (preventing residual register leakage into recycled frames) and return the `FrameExtentHandle` to PMM (or quarantine on uncertain teardown per `LIFE-003` / WP-08 rules).

### 7.4 Per-CPU readiness model (`BootCpuLocal` → `CpuLocal` handoff)

Because `kernel.rs` installs `BootCpuLocal` (24 B) early and later replaces `IA32_GS_BASE` with `CpuLocal` (80 B) in `install_wp10_cpu_local`, and because `CpuLocal` currently derives `Debug, Clone, Copy, PartialEq, Eq` (`cpu_local.rs:14`) which is incompatible with `AtomicU8`:

- `BootCpuLocal` stays FP-free (pre-init; always `Baseline`).
- **Concrete atomic readiness representation:** Store per-CPU FP readiness in a dedicated **`#[repr(C, align(16))]` `FpuCpuState`** (one static instance on single-core today; per-CPU slot array in future SMP), referenced from `CpuLocal` (or indexed by `cpu_id`), leaving `CpuLocal`'s existing `Copy`/`Clone`/`PartialEq`/`Eq` derives untouched:
  - `ready: core::sync::atomic::AtomicU8` (`0` = metadata not yet validly published / initialization failed, `1` = published immutable). This flag is publication validity only; it does not authorize FP/SIMD instructions. Initialized to `AtomicU8::new(0)`.
  - Write-once metadata (written strictly by owning CPU while `ready == 0` and `IF == 0`; **never mutated after `ready` becomes `1`**):
    - `save_mode: u8` (`0=None, 1=Fxsave, 2=Xsave, 3=Xsaveopt`)
    - `enabled_tier: u8` (`0=Baseline, 1=Sse2, 2=Sse42, 3=Avx2`)
    - `needs_amd_fpu_ptr_clear: u8` (`0` or `1`, derived solely from `is_amd` + `CPUID.80000008H:EBX[2]`, §6.1.1)
    - `_pad: u8`
    - `xsave_area_size: u32` (`0` when `None`, `512` when `Fxsave`, else runtime `CPUID.(0x0D,0):EBX`)
    - `enabled_xcr0: u64` (`0` when `None`/`Fxsave`, else verified `XGETBV(0)`)
    - `mxcsr_mask: u32`
    - `has_avx_ready: u8` (`0` or `1` — independent of `SSE4.2` policy!)
    - `has_avx2_ready: u8` (`0` or `1` — independent of `SSE4.2` policy!)
    - `_pad2: u8`
  - **Strictly CPU-local (non-shared) guard flag** (kept separate from `Release`/`Acquire` publication; accessed only with `IF`/preempt disabled on the owning CPU): `in_kernel_fpu: core::cell::Cell<u8>` (or `u8` in `CpuLocal` at a fixed `gs:[offset]`, `0` = inactive, `1` = active `KernelFpuGuard`).
- **Exact publication & reader contract:**
  - *Writer (owning CPU only):* populate all metadata fields and any applicable static 64 B-aligned clean-init template while `ready == 0`; complete every control-register and extended-state check applicable to the selected outcome; then execute exactly one **`state.ready.store(1, Ordering::Release)`**. A valid `SaveMode::None` / `Baseline` result caused by an absent optional CPU feature or rejected optional XSAVE configuration is still a successfully initialized metadata record and publishes `ready = 1`. Leave `ready = 0` only when initialization cannot establish a valid, internally consistent baseline metadata record (including an unrecoverable initialization fault). Readers must treat `ready` solely as metadata-publication validity and separately check `save_mode`, `enabled_tier`, `has_avx_ready`, and `has_avx2_ready` before using any FP/SIMD facility.
  - *Reader (same CPU or future SMP observer):* execute **`if state.ready.load(Ordering::Acquire) == 1 { ... }`** before reading any metadata field. If `0`, treat as `Baseline`/`None` and do **not** read uninitialized metadata. Under Rust's memory model, `Release` on `ready` strictly **happens-before** every subsequent `Acquire` load observing `1`.

---

## 8. Context switching and execution boundaries

### 8.1 Eager vs. lazy switching evaluation

| Criterion | Eager switching (save/restore on every switch) | Lazy switching (`CR0.TS=1` + `#NM` trap) |
|---|---|---|
| Complexity & auditability | Low — single deterministic path in context switch | High — tricky `#NM` reentrancy, ownership races, SMP shootdowns |
| Modern x86_64 performance | Fast with `XSAVEOPT` (skips unmodified components) | Historically cheaper, now often *slower* due to `#NM` trap overhead |
| Security / side channels | Strong — outgoing Thread's registers never remain live across switch | Vulnerable to speculative-execution leaks (**LazyFP, CVE-2018-3665**) |
| Future SMP readiness | Clean — state is always flushed to Thread memory when descheduled | Requires cross-CPU IPI flush before migrating a Thread |

**Decision: Eager switching** (consistent with Linux 4.6+ / post-CVE-2018-3665 guidance and `SCHED-001`/`SCHED-002`).

### 8.2 Exact context-switch ordering and invariants

- **Prerequisites:** `IF == 0`, all Kernel locks released (`active_locks == 0`, `WP08-06`), and the `preempt_count` invariant preserved. The shared helper must not allocate, block, sleep, call callbacks, acquire locks, or schedule.
- **Switch integration (finding D6):** Extend `SwitchPlan` (`sched/mod.rs`) with captured `prev_execution_class` / `next_execution_class` (`User` vs `KernelOnly/Idle`), `prev_fpu_ptr: *mut u8` (nullable), and `next_fpu_ptr: *const u8` (nullable); all buffers point into the immutable Kernel higher-half map. Invoke one shared Rust `switch_fpu_state(prev_class, prev_ptr, next_class, next_ptr)` helper exactly once from both `user_runtime::apply_switch_plan_and_switch` and the Kernel-only `KERNEL_THREADS` switch callers `ferrum_irq_maybe_preempt` / `ferrum_thread_trampoline_rust`, after the existing `CR3` update but before changing the `CpuLocal` current-Thread slot. The helper runs with `IF=0`, no held Kernel locks, no allocation/blocking/scheduling, and `in_kernel_fpu == 0`. Then update `TSS.rsp0` / `CpuLocal` and enter the existing GPR-only `ferrum_context_switch`. Do not add FPU arguments or instructions to the assembly ABI unless a concrete ordering proof requires it.
- **Switch order (outgoing `prev` → incoming `next`):**
  1. **Capture `prev_execution_class`, `next_execution_class`, `prev_fpu_ptr`, and `next_fpu_ptr` BEFORE modifying `CpuLocal` or `CR3`.**
  2. Switch `CR3` if `next_cr3` differs. The old Kernel stack and both captured FPU buffers remain mapped through the shared Kernel higher-half mapping.
  3. Load `ready_snapshot = fpu_cpu_state.ready.load(Ordering::Acquire)` exactly once. Only if `ready_snapshot == 1` may the helper read immutable `save_mode`, `enabled_xcr0`, or AMD mitigation metadata. If `ready_snapshot == 1` **and** `save_mode != SaveMode::None`:
      - **Assert `in_kernel_fpu == 0`** (switching while holding a `KernelFpuGuard` is a fatal Kernel bug — `no-block-while-locked` / non-preemptible rule).
      - **Save outgoing:** if `prev_execution_class == User`, `prev_fpu_ptr` must be non-null and is saved with `FXSAVE64` / `XSAVE64` / `XSAVEOPT64` using `rdx:rax = enabled_xcr0`. If `prev_execution_class` is `KernelOnly/Idle`, `prev_fpu_ptr` must be null and no outgoing save occurs. Any mismatch is `FatalKernel`. *(No `VZEROUPPER`: `prev` full architectural YMM state is saved to memory.)*
      - **Restore incoming:** if `next_execution_class == User`, `next_fpu_ptr` must be non-null and belong to a valid owning `FpuStateHandle`; call the single audited restore helper, which performs the AMD `FNINIT` preparation when `needs_amd_fpu_ptr_clear == 1` and the restore mask includes x87, then executes `FXRSTOR64` / `XRSTOR64` with `rdx:rax = enabled_xcr0`. If `next_execution_class` is `KernelOnly/Idle`, `next_fpu_ptr` must be null and restore the static 64 B-aligned immutable **clean-init template buffer** through that same helper (fully initialized before final readiness publication in §7.1 Step 7). The AMD `FNINIT` preparation also applies to clean-init restore. A User Thread with a null state pointer, or any role/pointer mismatch, is `FatalKernel`. The helper is mandatory for every restore site; no direct restore instruction may bypass it. ***FORBIDDEN: never execute `VZEROUPPER` after `XRSTOR64`/`FXRSTOR64`*** — doing so would silently zero the restored User Thread's `YMM[255:128]` (and `ZMM[511:128]` on AVX-512) state. *(The clean-init template has `XSTATE_BV = 0`, so `YMM` upper bits are already zeroed in hardware — no `VZEROUPPER` is needed.)*
  4. If `ready_snapshot == 1` but `save_mode == SaveMode::None`, `prev_execution_class` and `next_execution_class` must both be `KernelOnly/Idle` and both FPU pointers must be null; otherwise fail with `FatalKernel`. Perform **no** FP/SIMD save, restore, or clean-init operation. If `ready_snapshot == 0`, the scheduler must not yet admit or run any User Thread; only Kernel-only boot work is permitted, using the generic soft-float baseline without reading unpublished metadata or touching FP/SIMD state.
  5. Update `TSS.rsp0` and the `CpuLocal` current-Thread slot/generation for `next` (after the FPU helper, while still on the old Kernel stack).
  6. Execute the integer callee-saved register switch (`rbx`, `rbp`, `r12`–`r15`, `RFLAGS`) and `ret`.
- **Failure behavior:**
  - Any execution-class/pointer mismatch, missing User `FpuStateHandle`, invalid save mode, or invalid `XCR0` snapshot is `FatalKernel`; never substitute the clean-init template for a User Thread.
  - Any `#NM`, `#GP`, or `#UD` during save/restore is `FatalKernel`; do not clear `CR0.TS`, retry with another save mode, or continue to the GPR switch.
  - If outgoing save succeeds but incoming restore fails, do not mark `next` runnable or resume either Thread; stop in the Kernel fatal path. No partial-switch recovery is defined.
- **Future SMP migration:** Because `prev`'s full FP/SIMD state is written to `prev.fpu_state` before `prev` is marked eligible to run on another CPU, no remote IPI is required solely to flush its old CPU-local FPU registers. Future SMP still requires a verified common capability tier and CPU-local readiness on every target CPU.

### 8.3 Ring 3, Syscall, Interrupt, and Scoped Kernel FP-Use Policy

| Execution context | FP/SIMD permitted? | Ownership & reentrancy rule |
|---|---|---|
| **Ring 3 (Userspace)** | Only when `ready.load(Acquire) == 1`, `save_mode != SaveMode::None`, and the Thread owns a valid `fpu_state`; **no Ring 3 admission at all when `save_mode == None`** | May execute only individual FP/SIMD features advertised by hardware and enabled by verified OS state (`has_avx_ready` / `has_avx2_ready` for AVX tiers). Initial state is clean (`FCW=0x037F`, `MXCSR=0x1F80 & mask`) when those facilities are enabled. `SaveMode::None` keeps the Kernel operational but disables normal Userspace launch; a future integer-only Userspace ABI is outside this design. **Prerequisite:** fix `process_loader.rs:536` (`RSP % 16 == 8`!). |
| **`SYSCALL` / `SYSRETQ` / `IRETQ`** | Kernel stub: **No** (soft-float) | Ring 3 registers remain untouched across soft-float syscall execution. **No register scrub or `VZEROUPPER` on return to the same Thread** (executing `VZEROUPPER` on syscall return would corrupt the caller's live `YMM[255:128]`!). Cross-Thread isolation is guaranteed by eager switching; when `save_mode != SaveMode::None`, switching to a Kernel-only Thread restores the clean-init template. With `SaveMode::None`, `CR0.TS=1` prevents Ring 3 FP/SIMD use. |
| **Scoped Kernel FP (`KernelFpuGuard`)** | Yes, **only** inside `kernel_fpu_begin()` → `kernel_fpu_end()` | **Strict contract:** (1) Requires `ready.load(Acquire) == 1` **and** `save_mode != SaveMode::None`; (2) refuses HardIRQ, NMI, `#DF`, `#MC`, Fatal contexts (`WP06` checks); (3) **non-reentrant** — rejects nested `kernel_fpu_begin()` with error/panic (`in_kernel_fpu == 1`); (4) disables preemption (`preempt_count += 1`) — **cannot block, sleep, allocate waitably, user-copy, or schedule** while held; (5) `begin` and `Drop` independently capture the caller's IF state and use `CLI` around the bounded architectural save/restore operations, then restore the original IF state; preemption-disable alone is not treated as `IF=0`; (6) **Kernel routines inside `KernelFpuGuard` must not use x87** (the dedicated restore-preparation helper owns the narrowly allowlisted AMD `FNINIT` exception); (7) on `begin`, saves current Thread's live state if it owns `fpu_state`; (8) **strict `VZEROUPPER` order:** an AVX/VEX-tier Kernel routine (`has_avx_ready == 1 && CR4.OSXSAVE == 1 && XCR0[2] == 1`) may execute `VZEROUPPER` at its own exit *before* `Drop` restores caller state (SSE-only routines omit it); (9) on `Drop`, restores caller's saved Thread state via the common restore helper (or clean-init template if Kernel-only), including AMD `FNINIT` preparation when required — ***never* execute `VZEROUPPER` *after* restoring caller state** — clears `in_kernel_fpu = 0`, decrements `preempt_count` (panics abort under `panic="abort"). |
| **HardIRQ (`0x20`–`0x2F`)** | **No** | Soft-float only; must not acquire `KernelFpuGuard` or assume FP/SIMD state. |
| **NMI (`IST2`), `#DF` (`IST1`), `#MC` (`IST3`), Panic/Fatal** | **No** | Lock-free, GS-independent (for NMI), zero FP/SIMD dependency. |

---

## 9. Early-boot and exception safety contract

### 9.1 Exception behavior matrix (`#UD`, `#NM`, `#MF`, `#XM`)

All four vectors currently use `IST0` and `_exception_common` (`idt.rs`, `exceptions.S`).

| Vector | Exception | Trigger conditions (Intel SDM Vol. 3A Ch. 6.15) | Ring 3 origin (`CS & 3 == 3`) | Kernel origin (`CS & 3 == 0`) |
|---|---|---|---|---|
| **6** | **`#UD`** (Invalid Opcode, Fault) | Unsupported instruction (e.g., AVX on `qemu64`), `CR4.OSFXSR=0`, `CR4.OSXSAVE=0` / `XCR0[2]=0`, or unmasked SIMD FP with `CR4.OSXMMEXCPT=0` | `TerminateUser` (bounded log: vector, error, RIP, Thread/Process ID; **no** payload/register secrets); full Process/Domain cleanup (fix D5) | `FatalKernel` — indicates dispatch/readiness bug; fail closed immediately |
| **7** | **`#NM`** (Device Not Available, Fault) | x87/MMX/SSE/AVX state instructions and `FXSAVE`/`FXRSTOR`/`XSAVE`/`XRSTOR` family instructions when `CR0.TS=1` (subject to each instruction's other prerequisites); x87 with `CR0.EM=1`; or `WAIT`/`FWAIT` with `CR0.MP=1 && CR0.TS=1` | `TerminateUser` when `save_mode == SaveMode::None` and `TS=1` (defense-in-depth; normal Ring 3 admission is already denied); otherwise `TerminateUser` indicates a state-enable invariant failure | `FatalKernel` — never silently clear `CR0.TS` or lazily acquire/restore state in Kernel/interrupt/NMI context |
| **16** | **`#MF`** (x87 FPU FP Error, Fault) | Unmasked x87 exception with `CR0.NE=1` | `TerminateUser` (fault reporting per WP-10/AC-07); Kernel continues normally | `FatalKernel` — Kernel must never trigger unmasked x87 FP |
| **19** | **`#XM` / `#XF`** (SIMD FP Exception, Fault) | Unmasked SSE/AVX SIMD FP exception with `CR4.OSXMMEXCPT=1` | `TerminateUser` (record bounded fault metadata; read sanitized `MXCSR` status bits via `STMXCSR` **only if `ready.load(Acquire) == 1`, `save_mode != SaveMode::None`, and `CR4.OSFXSR == 1`** so a corrupted state cannot trigger `#UD` inside the handler; do not leak other Threads' state) | `FatalKernel` — `KernelFpuGuard` uses masked `MXCSR` defaults |

### 9.2 Baseline-safe execution paths (must never depend on FP/SIMD)

The following paths **must remain pure generic soft-float** regardless of hardware capabilities or dispatch tier:
1. `_start`, `entry.S`, early IDT/GDT/TSS setup.
2. `EARLY_COM1`, `DIAG_BUFFER`, `NmiEmergencySlot`, panic handler, `ferrum_exception_fatal`.
3. `publish_from_limine_requests`, `probe_and_validate_cpu`, `ensure_nx_enabled`.
4. `KERNEL_PMM`, `KERNEL_VMM`, `CAP`, `IPC`, `PROCESS`, `DOMAIN`, `THREAD`, `SCHED` core logic.
5. `exceptions.S` (`_exception_common`, `_nmi_entry`, `_irq_common`) and `syscall.S` (`_syscall_entry`, `_user_copy_bytes`).
6. All `IST1` (`#DF`), `IST2` (`NMI`), and `IST3` (`#MC`) handlers.

**Why soft-float Rust alone is insufficient:** As proven in Section 3.4, inline assembly (`core::arch::asm!("emms")`) and externally linked objects bypass Rust/LLVM target-feature checks. Therefore static ELF verification (Section 10) is required in addition to compiler flags.

---

## 10. MMX and FP/SIMD machine-code artifact audit design

> **Implementation status (`OD-4`):** `scripts/check-kernel-no-mmx.py` is implemented and active in CI across Debug and Release `kernel`, `diag-service`, and `ring3-integration-test` ELFs (see [Section 18](#18-implementation-evidence-verification-and-od-1od-3-decision-brief)).

### 10.1 Scope and disassembler strategy

- **Artifacts audited (every build profile):**
  1. `target/x86_64-unknown-none/debug/kernel`
  2. `target/x86_64-unknown-none/release/kernel` (fixes finding D3!)
  3. Userspace ELFs: `diag-service`, `ring3-integration-test` (fixes finding D4!)
- **Sections scanned:** Every `PT_LOAD` segment with `PF_X` set (executable code — not merely `.text`, catching custom sections such as `.text.*` or `.init`).
- **Disassembler selection & pinning:**
  - **Primary (CI):** `llvm-objdump -d --triple=x86_64 --x86-asm-syntax=att --disassemble-zeroes` with version pinned and printed in audit output (matches LLVM's encoding tables; currently host `23.1.8`, codegen `23.1.5` — pin matching version in CI).
  - **Differential cross-check (optional/local):** GNU `objdump -d -M intel` (`libopcodes`), catching decoder disagreements.
  - **Future Rust-native option:** `iced-x86` (pure Rust, exact register/instruction-group metadata, zero regex fragility on text formatting).

### 10.2 Detection rules, allowlist, and CI behavior

- **Forbidden outside explicit allowlist (check both AT&T `%reg` and Intel `reg` forms when cross-checking):**
  - **MMX:** any operand referencing `%mm0`–`%mm7` / `mm0`–`mm7`, plus `emms`, `femms`, `movntq`, `maskmovq`.
  - **x87 (baseline Kernel sections):** `fld*`, `fst*`, `fadd*`, `fsub*`, `fmul*`, `fdiv*`, `fninit`, `finit`, `fclex`, `fnclex`, `fild*`, `fist*`, `fxch`, `fwait`, `wait`, `fnstcw`, `fnstsw`, `fnstenv`, `fnsave`, `frstor`, `fcmov*`, `fcom*`, `fucom*`, `fprem*`, `fchs`, `fabs`, `frndint`, `fscale`, `fsqrt`, `fsin`, `fcos`, `fptan`, `fpatan`, `f2xm1`, `fyl2x`, `fyl2xp1`, `ffree`, `fnop`, `fdecstp`, `fincstp` (note: `FNINIT` is permitted *only* inside the explicitly named CPU-initialization and AMD restore-preparation symbols once implemented; `FNCLEX`, `EMMS`, and `FILD` are not part of the AMD workaround and remain forbidden unless separately justified).
  - **SSE/AVX/AVX-512 (baseline Kernel sections):** any instruction referencing `%xmm*`/`xmm*`, `%ymm*`/`ymm*`, `%zmm*`/`zmm*`, `%k0`–`%k7`/`k0`–`k7`, or `fxsave*`/`fxrstor*`/`xsave*`/`xrstor*`/`xgetbv`/`xsetbv`/`ldmxcsr`/`stmxcsr`/`vldmxcsr`/`vstmxcsr`/`vzeroupper`/`vzeroall`.
- **Explicit allowlist policy:**
  - Currently **empty** for the soft-float Kernel and WP-10/WP-11 baseline binaries.
  - After future FP/SIMD implementation, allowlist entries are **exact `(binary, section, symbol_name, allowed_class)` tuples** reviewed in code review — never wildcard sections or unreviewed files.
- **CI failure behavior:** Any forbidden instruction outside the allowlist, undecodable byte sequence (`(bad)` / `.byte` in executable code), missing ELF segment, or missing/unpinned disassembler **fails CI non-zero**.
- **False-positive / false-negative analysis:**
  - *False positives:* embedded literal data tables in `.text` decoded as opcodes (mitigated by enforcing strict W^X/`.rodata` separation in `linker.ld` and checking `SYM` boundaries).
  - *False negatives:* embedded data in a `PF_X` segment desynchronizing linear sweep past subsequent real instructions, unreachable dead bytes skipped if misaligned, or instructions inside un-audited external static archives not linked into the inspected ELF.
  - *What it **proves**:* the inspected static ELF executable segments contain no decoded MMX/x87/SSE/AVX/AVX-512 instructions outside reviewed symbol boundaries.
  - *What it **cannot** prove:* dynamically generated code (JIT — absent in Ferrum), runtime hardware behavior, `CR0`/`CR4`/`XCR0` correctness, or absence of side channels.

---

## 11. Verification and test matrix (Host, Static, and QEMU/OVMF)

### 11.1 Verified QEMU 11.1.3 CPU model probes (`qemu-11.1.3-1.fc45`, `-machine q35 -accel tcg`)

Empirical results from QMP `query-cpu-model-expansion` (`type: "static"` and `"full"`) on `2026-12-22`:

| Feature | `qemu64` | `Nehalem` | `Haswell` |
|---|---|---|---|
| `fpu` / `mmx` / `fxsr` | `true` / `true` / `true` | `true` / `true` / `true` | `true` / `true` / `true` |
| `sse` / `sse2` / `pni` (SSE3) | `true` / `true` / **`true`** | `true` / `true` / `true` | `true` / `true` / `true` |
| `ssse3` / `sse4.1` / `sse4.2` / `popcnt` | `false` / `false` / `false` / `false` | `true` / `true` / `true` / `true` | `true` / `true` / `true` / `true` |
| `avx` / `avx2` / `fma` / `f16c` | `false` / `false` / `false` / `false` | `false` / `false` / `false` / `false` | **`true` / `true` / `true` / `true`** |
| `xsave` / `xsaveopt` | `false` / `false` | `false` / `false` | **`true` / `true`** |
| `xsavec` / `xsaves` / `xgetbv1` | `false` / `false` / `false` | `false` / `false` / `false` | **`false` / `false` / `false`** |
| `bmi1` / `bmi2` / `aes` / `pclmulqdq` | `false` / `false` / `false` / `false` | `false` / `false` / `false` / `false` | `true` / `true` / `true` / `true` |
| `avx512f` | `false` | `false` | `false` |
| `smep` / `fsgsbase` / `rdrand` / `nx` / `syscall` | `false`/`false`/`false`/`true`/`true` | `false`/`false`/`false`/`true`/`true` | `true`/`true`/`true`/`true`/`true` |

**Actual QEMU 11.1.3 TCG boot warnings:**
- `qemu64`: **no** unsupported-feature warnings.
- `Nehalem`: **no** unsupported-feature warnings.
- `Haswell`: warns TCG does **not** support `pcid` (`01h.ECX[17]`), `tsc-deadline` (`01h.ECX[24]`), `hle` (`07h.0.EBX[4]`), `invpcid` (`07h.0.EBX[10]`), and `rtm` (`07h.0.EBX[11]`). **No** warnings for `sse4.2`, `avx`, `avx2`, `xsave`, `xsaveopt`, `fma`, `f16c`, `bmi1`, `bmi2`, `aes`, or `pclmulqdq`.

*(Note: TCG gained AVX/AVX2/F16C/FMA3 emulation in QEMU 7.2. TCG validates functional instruction semantics and state save/restore — it does **not** model microarchitectural timing or speculative side channels such as LazyFP CVE-2018-3665.)*

### 11.2 Test matrix

| ID | Layer | Invariant(s) | Setup | Stimulus | Expected result | Failure condition | Evidence required |
|---|---|---|---|---|---|---|---|
| **T-H01** | Host | `BOOT-001`, `WP02-23` | Synthetic `CpuSnapshot` | Missing `FXSR`, `SSE2`, or `AVX && !XSAVE`; also `AVX && AVX2 && !SSE4.2` | `validate_fp_capabilities` returns consistent downgraded tier; **`has_avx_ready`/`has_avx2_ready` stay `true` without `SSE4.2`** (policy tier separated from arch flags) | Panic, illegal tier, or falsely treating `SSE4.2` as AVX arch prereq | Passing `cargo test` |
| **T-H01b** | Host | `BOOT-001`, `SEC-001` | Synthetic `CpuSnapshot` (`AuthenticAMD` vs non-AMD) | Combinations of `07H.0:EBX[6]` (`FDP_EXCPTN_ONLY`), `07H.0:EBX[13]` (`ZERO_FCS_FDS`), `8000_0008H:EBX[2]` (`XSAVEERPTR`) | `needs_amd_fpu_ptr_clear` depends **only** on `is_amd` + `8000_0008H:EBX[2]` (missing/0 → `true` on AMD); `EBX[6]`/`EBX[13]` never suppress it | Conflating `EBX[6]`/`EBX[13]` with `XSAVEERPTR` | Passing `cargo test` |
| **T-H02** | Host | `BOOT-001` | `max_basic_leaf < 0x07` or `< 0x0D` | Run capability parser | Leaves treated as zero; never reads unguarded leaf | Out-of-range/assumed bit set | Passing `cargo test` |
| **T-H03** | Host | `RES-001` | Synthetic `CPUID.0D.0` / `0D.2` | `xsave_size = 511`, `4097`, or `> xsave_size_max_all` | Rejected **before** `XSETBV`; skips `XSETBV`/`XGETBV` and falls back to `FXSAVE`/`Sse2` or `Baseline` | Executes `XSETBV` with oversized/invalid config | Passing `cargo test` |
| **T-H04** | Host | `ABI-003` | Synthetic `XCR0` validator | `XCR0=0`, `XCR0=0b001` (missing SSE), `AVX && !SSE`, partial `AVX-512` (`[7:5] != 0b111`), reserved bit | Rejected **before** `XSETBV` | Would trigger `#GP(0)` (`FatalKernel`) | Passing `cargo test` |
| **T-H05** | Host | `WP08-04`, `PROC-003` | Staged `initialize_user_thread` | Inject PMM failure on FP buffer allocation | `Err(ThreadInitError)` preserves `stack`, `address_space`; PMM conservation exact | Leaked frame or runnable Thread | Passing fault-injection test |
| **T-H06** | Host | `SEC-001`, `MEM-005` | `FpuSaveArea` init & reclaim | Init clean buffer; dirty bytes; destroy | Initial `FCW=0x037F`, `MXCSR=0x1F80 & mask`, `XSTATE_BV=0`; zeroed on free | Non-zero residual or misalignment | Passing `cargo test` |
| **T-H07** | Host | `SCHED-002` | `AtomicPtr` + `AtomicU8` dispatch model | Read via `Ordering::Acquire` before vs after `Ordering::Release` store; include published `SaveMode::None` baseline | Pre-init returns `&BASELINE_DISPATCH_TABLE` / `ready==0`; post-init publishes valid metadata; `SaveMode::None` performs no FP/SIMD state operation or non-baseline call | Non-atomic readiness read, FP/SIMD use with `SaveMode::None`, or early non-baseline call | Passing `cargo test` |
| **T-H08** | Host | `WP06`, `IRQ-001` | `validate_kernel_fpu_entry()` + production `KernelFpuGuardCore` RAII `begin`/`Drop` | Unready state, `SaveMode::None`, HardIRQ/NMI/Fatal context, reentrancy, `IF=0`/`IF=1` entry, caller clears `IF` in body, early return, misaligned pointer, `preempt_count` overflow | Invalid contexts/pointers fail without mutating `preempt_count`/`IF`; valid guards save/clean/restore only with `IF=0`, restore caller's current `IF`, enforce `!Send`/`!Sync`, and drop cleanly | Any invalid context accepted, `IF` leaked/enabled erroneously, `preempt_count` drift, or backend op run at `IF=1` | Passing `cargo test` (`th08`, `th08b`) plus QEMU runtime `Wp13KernelFpuGuardOk` |
| **T-H09** | Host | `WP02-23` | `cpu.rs` gap closure | `PAE`, `MSR`, `CX8`, `PCIDE`, `SMAP`, `PagingNotActive` snapshots | Each rejected with exact `CpuError` | Any unchecked path passes | Passing `cargo test` |
| **T-H10** | Host | `PROC-003`, `ABI-003`, `SEC-001` | Synthetic finalized `FpuCpuState` + production `load_and_spawn_user_process_checked` | `ready=0`, `save_mode=None` (with and without `FpuStateHandle`), and mode mismatch (`Fxsave` handle vs `Xsaveopt` CPU) | Loader rejects before `begin_create` with `LoadError::MissingFpuState`; zero Process/Domain/AddressSpace/Thread allocation; exact PMM conservation (`fpu_state: None`) or scrubbed + quarantined handle (`Some`) | Any resource allocation, Process commit, or runnable Ring 3 Thread without a matching supported save mode | Passing `cargo test` + exact PMM conservation |
| **T-H11** | Host / static | `SEC-001`, `SCHED-002` | AMD restore-helper model and audited restore call-site inventory | `needs_amd_fpu_ptr_clear=true`; exercise User restore, KernelFpuGuard return, and clean-init restore; include an XRSTOR mask with x87 and a synthetic mask without x87 | Every x87-inclusive restore executes `FNINIT` immediately before restore; no `FILD`/Kernel memory operand is used; with `FSW.ES=0`, `FNSTENV` observes initialized/cleared `FIP`/`FDP`/`FOP`; a mask without x87 leaves x87 state untouched | Any direct restore bypass, Kernel pointer exposure, stale error-pointer value, or `FNINIT` on a mask excluding x87 | Passing model test plus static call-site audit |
| **T-H12** | Host | `PROC-003`, `SCHED-002`, `SEC-001` | Synthetic `SwitchPlan` with User vs Kernel-only Thread roles and nullable FPU handles | Exercise `save_mode=FXSAVE/XSAVE` with User pointer present/absent; exercise `save_mode=None` and `ready=0` | Null pointer is accepted only for Kernel-only/idle Threads; User Thread without `FpuStateHandle` is rejected as `FatalKernel`; `SaveMode::None` and pre-ready paths perform zero FP instructions and admit no User Thread | User Thread receives clean-init state instead of owned state, or any FPU instruction runs in None/pre-ready path | Passing `cargo test` + switch-state model |
| **T-S01** | Static | `ABI-002` | CI + local | `scripts/check-rust-target.py` (+ `--self-test`), incl. `avx512f` | Rejects drifted flags & forbidden features | Any bypass accepted | CI log |
| **T-S02** | Static | `SEC-001`, `IRQ-001` | Debug + Release kernel + `ferrum-rt` ELFs | `scripts/check-kernel-no-mmx.py` (proposed) | Zero `%mm0`–`%mm7`/`emms`/unlisted SIMD outside allowlist | Any unlisted instruction or `(bad)` | CI log + tool version |
| **T-S03** | Static | `ABI-001` | Release build | `check-kernel-elf.py` on **both** Debug and Release ELFs (fixes D3) | W^X, entry, IDT, alignment valid | Release unchecked or fails | CI log |
| **T-Q01** | QEMU/OVMF | `BOOT-001`, `SCHED-001` | `-cpu qemu64` | Boot production `kernel-image` | `FXSAVE`/`Sse2` tier (no `XSAVE`/`AVX`/`SSE4.2`); WP-11/12 pass | `#UD`, panic, or wrong tier | Serial marker + log |
| **T-Q02** | QEMU/OVMF | `BOOT-001` | `-cpu Nehalem` | Boot production `kernel-image` | `FXSAVE`/`Sse42` tier (no `XSAVE`/`AVX`) | `#UD` or false `AVX` | Serial marker + log |
| **T-Q03** | QEMU/OVMF | `BOOT-001` | `-cpu Haswell` | Boot production `kernel-image` | `XSAVEOPT`/`Avx2` tier, `XCR0[2:0]==0b111`, verified size `<=4096` | `#GP`, `#UD`, or `XSAVEC` assumed | Serial marker + log |
| **T-Q04** | QEMU/OVMF | `RES-001` | `-cpu Haswell,-xsave,-xsaveopt,-avx,-avx2,-fma,-f16c` | Boot kernel | Graceful fallback to `FXSAVE` (`Sse42` if `SSE4.2` present, else `Sse2`/`Baseline`), zero abort | Boot abort or `#UD` | Serial marker + log |
| **T-Q04b** | QEMU/OVMF | `BOOT-001`, `SCHED-001` | `-cpu EPYC,-xsaveopt` (QEMU TCG); `-cpu Haswell,-xsaveopt` (KVM) | Boot production `kernel-image` & `test-wp13-fpu` | `SaveMode::Xsave` (`asm_xsave64`) / `Avx2`, `XCR0[2:0]==0b111`, verified size `<=4096`; isolation, `KernelFpuGuard`, `KernelOnly` switch, and scrub pass | `#UD`, wrong mode (`Xsaveopt`), or state corruption | Serial marker + log (note: QEMU 11.1.4 TCG hangs at `mov cr4` on Intel models with `-xsaveopt`; `Haswell,-xsaveopt` passes under KVM) |
| **T-Q05** | QEMU/OVMF | `PROC-003`, `SCHED-001` | `-cpu Haswell` (and `qemu64`) | Two User Threads write distinct XMM/YMM patterns (incl. non-zero `YMM[255:128]`) across preemptions & syscalls | Zero cross-Thread register corruption and upper-YMM bits preserved (proves no stray `VZEROUPPER` after `XRSTOR64` or on syscall return) | Pattern mismatch or zeroed upper YMM | Ring 3 test exit 0 |
| **T-Q06** | QEMU/OVMF | `ABI-003`, `SEC-001` | `-cpu qemu64` / `Haswell` | Ring 3 triggers `#XM` (unmasked div-by-zero) & `#UD` (disabled op) | `TerminateUser` with bounded metadata; Kernel & other Threads survive | Kernel panic or hung Domain | Serial marker + log |
| **T-Q07** | QEMU/OVMF | `SYS-001`, `ABI-003` | `-cpu qemu64` | Ring 3 executes `movaps` on entry stack after D1 fix | No `#GP(0)` (`RSP % 16 == 8` at `_start`) | `#GP(0)` on entry | Ring 3 test exit 0 |
| **T-Q08** | QEMU/OVMF | `PROC-003`, `ABI-003`, `SEC-001` | `-cpu qemu64,-fxsr` (or another model with `FXSR` absent) | Boot normal production image and attempt diagnostic-service startup | Capability init publishes `SaveMode::None`; Kernel-only boot and serial diagnostics continue; no User Process/Thread enters Ring 3 | Boot aborts solely because Userspace is unavailable, or any Ring 3 launch is attempted | Serial marker + log proving service admission was skipped |
| **T-Q09** | QEMU/OVMF | `SEC-001`, `SCHED-002` | `-cpu EPYC` (AuthenticAMD, `XSaveErPtr=0`) | Force User→Kernel-only→User switches; User code records `FNSTENV` after resume with no pending x87 exception; also run `KernelFpuGuard` and `KernelOnly` switch checks | AMD restore helper runs `FNINIT`; `FNSTENV` reports `FCW=0x037F`, `FSW=0`, cleared `FIP`/`FDP`/`FCS`/`FOP`/`FDS` with no Kernel address exposed; `Wp13KernelFpuGuardOk` and `Wp13KernelThreadSwitchOk` pass | Stale or Kernel-valued error pointers after a Thread restore, or guard/IF mismatch | Serial marker + Ring 3 test exit `101`/`102` (QEMU TCG; physical AMD silicon still requires bare-metal validation) |

**Explicitly unverified / physical-hardware-only:** microarchitectural side channels (LazyFP CVE-2018-3665, MDS/TAA), AMD `FIP`/`FDP`/`FOP` physical errata (CVE-2006-1056), `#MC` injection, real Intel/AMD `XSAVEOPT` latency, and `AVX-512` execution.

---

## 12. Proposed contract deltas (`AC-06`, `AC-07`) and proposed `ADR-43`

> **PROPOSED — NOT ACCEPTED.** No frozen contract (`AC-06`, `AC-07`, `FREEZE-01`) or accepted ADR (`ADR-01`–`ADR-42`) has been modified. Per `FREEZE-01` §6, reopening a frozen contract requires owner acceptance when an architectural fact, security obligation, or required feature warrants it.

### 12.1 Proposed `AC-06` deltas (`06-boot-platform-scheduler.md`)

- **Classification:** *Proposed for later owner review; approval deferred to implementation planning* (`AC-06` currently leaves the CPU feature matrix explicitly open). No contract change or owner decision is requested during this design-only stage.
- **Proposed additions:**
  1. **§5 (CPU feature policy):** State that compiler permission, hardware `CPUID` support, `CR0`/`CR4`/`XCR0`/`MXCSR` initialization, per-CPU publication, and per-Thread state ownership are five distinct gates; optional features fall back to the generic soft-float `Baseline`; `target-cpu=native` is forbidden; before dispatch publication, every path remains on `Baseline`.
  2. **§6 (Interrupt safety):** Explicitly classify `#NM` (7) in Kernel context as fatal (no lazy switching); HardIRQ, NMI (`IST2`), `#DF` (`IST1`), `#MC` (`IST3`), and panic/fatal handlers never assume FP/SIMD availability; scoped Kernel FP use requires non-reentrant, preemption-disabled `KernelFpuGuard` forbidding blocking and nesting.
  3. **§8 (Scheduler contract):** Record eager FP/SIMD save/restore as an obligation of every switch involving a Thread with an FP/SIMD state buffer (and clean-init restore when switching to a Kernel-only Thread), preserving `IF=0` / lock-free switch invariants (`SCHED-001`, `SCHED-002`).
- **Remains implementation-level / future-compatible:** Exact Rust wrapper API/symbol names and their `asm!` instruction sequences, future SMP intersection mechanics, and `XSAVEC`/`XSAVES`/`AVX-512` opt-in.

### 12.2 Proposed `AC-07` deltas (`07-userspace-abi-security.md`)

- **Classification:** *Proposed for later owner review; approval deferred to implementation planning* (`AC-07` §5 `ABI layering` is partially frozen: only its subsections `Syscall entry and return constraints` and `Fault-contained user-memory access` are frozen per `FREEZE-01` §2; other sections are proposed). No contract change or owner decision is requested during this design-only stage.
- **Proposed additions:**
  1. **§5 (`Syscall entry and return constraints` — proposed addendum):** Ring 3 Threads on FP/SIMD-capable CPUs own x87/SSE/AVX (within OS-enabled `XCR0`) across `SYSCALL`/`SYSRETQ`/`IRETQ`; soft-float Kernel stubs do not clobber them; any future Kernel-side FP operation must save/restore the calling Thread's state via `KernelFpuGuard`. Initial Ring 3 entry stack obeys System V AMD64 alignment (`RSP % 16 == 8` at `_start` entry).
  2. **§6 (Runtime / Thread bootstrap — proposed):** New Userspace Threads start with deterministic clean FP/SIMD state (`FCW=0x037F`, `MXCSR=0x1F80 & MXCSR_MASK`, zeroed vector registers; AMD `FIP`/`FDP`/`FOP` mitigation applied).
  3. **§8/§9 (Fault reporting — proposed):** Ring 3 `#MF`, `#XM`, `#UD`, and `#NM` faults route to bounded `TerminateUser` fault containment with metadata-only diagnostics (`SEC-002`), triggering full Process/Domain teardown.
- **Remains future-compatible:** Userspace signal/exception delivery for recoverable `#XM`/`#MF` (if ever added), `PT_TLS` / `FS_BASE`, and ABI stabilization (`ABI-002`).

### 12.3 Proposed `ADR-43` content (next free number after accepted `ADR-01`–`ADR-42`)

> **Proposed title:** `ADR-43 — Soft-float Kernel Baseline, Rust Inline-Assembly Dispatch, Eager FP/SIMD Switching, and Bounded XSAVE Sizing`
> **Status:** `PROPOSED — NOT ACCEPTED` (NOT added to `DECISIONS.md`)

1. **Context:** On pinned `rustc 1.100.1` / `LLVM 23.1.5` targeting `x86_64-unknown-none`, `#[target_feature(enable = "sse*"/"avx*")]` is blocked by `#[deny(x86_softfloat_sse)]` (`rust-lang/rust#117938`), `x87` is unstable (`#150261`), `mmx` is LLVM codegen-only (`#162235`), and global SIMD flags would taint early-boot, interrupt, NMI, and panic paths.
2. **Decision (proposed):**
   - Keep the core `ferrum-kernel` crate compiled on the generic soft-float `x86_64-unknown-none` baseline (`no-redzone`, static relocation, kernel code model, no `target-cpu=native`).
   - Keep optimized SIMD Kernel routines in Rust-owned wrappers with explicit `core::arch::asm!` blocks and integer/pointer-only APIs, behind a one-time `AtomicPtr::store(..., Ordering::Release)` / `load(Ordering::Acquire)` immutable runtime dispatch table defaulting to `&BASELINE_DISPATCH_TABLE`. Keep `ferrum_context_switch` GPR-only; call the shared Rust `switch_fpu_state` helper before entering it. Do not add a standalone `.S` or C unit without new evidence and owner authorization.
   - Adopt **eager** per-Thread FP/SIMD context switching using `XSAVEOPT64` → `XSAVE64` → `FXSAVE64` → `None`, with clean-init state restoration for Kernel-only transitions, strict `VZEROUPPER` placement (never after `XRSTOR64` / syscall return), and AMD `XSaveErPtr` (`CPUID.80000008H:EBX[2]`)-gated `FIP`/`FDP`/`FOP` leak mitigation.
   - Enforce dynamic `CPUID.(0x0D, 0):EBX` sizing with a bounded page-aligned cap (`4096` B recommended) and non-reentrant, preemption-disabled `KernelFpuGuard` for any Kernel-side FP/SIMD routine.
   - Enforce artifact-level ELF disassembly auditing for MMX/FP/SIMD across Debug, Release, and Userspace ELFs.
3. **Consequences:** Preserves early-boot/NMI/`#DF`/panic safety and LazyFP resistance; incurs one-page (4 KiB) per FP-owning User Thread and a small eager save/restore cost (minimized by `XSAVEOPT`); avoids C toolchain dependencies; keeps `AVX-512` future-compatible without committing to it now. Revisit `#[target_feature]` only after a future Rust/LLVM release resolves `#117938`.

---

## 13. Failure, rollback, recovery, security analysis, and implementation sequencing

### 13.1 Failure, rollback, and recovery matrix

| Failure scenario | Deterministic behavior | Recovery / fallback |
|---|---|---|
| `FXSR` or required `SSE`/`SSE2` capability absent in `CPUID.01H`, or `CR4.OSFXSR`/`OSXMMEXCPT` cannot be verified | Leave unsupported control bits disabled, keep `CR0.TS=1`, select `save_mode=None` and `enabled_tier=Baseline`; skip FP/SIMD state instructions | Complete Step 7 with valid baseline metadata and publish `ready=1` (metadata validity only); keep `&BASELINE_DISPATCH_TABLE`; Kernel boot and Kernel-only Threads may continue, but normal Ring 3 Process/Thread admission is denied. Any unexpected Ring 3 FP/SIMD attempt is terminated (`#NM` when other prerequisites are met; `#UD` when a feature/control prerequisite is absent) |
| `XSAVE`/`OSXSAVE` absent, inconsistent, or pre-`XSETBV` checks fail | Clear/skip `CR4.OSXSAVE` (verify readback `0`); **do not call `XSETBV`/`XGETBV`** | Use verified `FXSAVE` if Step 4 established it; otherwise use `SaveMode::None` / `Baseline`; finalize metadata and publish `ready=1` only after that valid outcome is complete |
| `CPUID.(0x0D,2)` / `0D.0` indicates oversized `XSAVE` **before** `XSETBV` | Skip `XSETBV`/`XGETBV`; clear `CR4.OSXSAVE` (verify readback `0`) | Use verified `FXSAVE` if available, otherwise `SaveMode::None` / `Baseline`; complete metadata publication only after selecting the valid fallback |
| Unexpected `#GP(0)` or `#UD` **during** `XSETBV` | **No `#GP`/`#UD` recovery handler exists in current Kernel** | **`FatalKernel` (fail closed)** — not an automatic software fallback |
| Non-faulting `XGETBV(0)` readback mismatch or unexpected post-`XSETBV` `EBX` size/component bounds | `XCR0` has already changed; no validated rollback exists in this design | `FatalKernel` (fail closed); do not issue a second `XSETBV`, assume clearing `CR4.OSXSAVE` rolls back state, or continue with `FXSAVE` |
| PMM exhaustion allocating Thread `fpu_state` | Return `Err(ThreadInitError)` preserving `stack` + `address_space` | Caller rolls back Process/Domain cleanly; exact PMM conservation (`WP08-04`) |
| Thread teardown / uncertain reclaim | Zero buffer before freeing; if teardown incomplete, **quarantine** extent | Frame never re-enters free pool while uncertain (`LIFE-003`) |
| Nested or blocking `KernelFpuGuard` | Panic / fatal Kernel invariant violation (never corrupts state silently) | Controlled halt + bounded diagnostic capture (`REC-001`) |
| Ring 3 `#MF`, `#XM`, `#UD`, `#NM` | Contain via `TerminateUser` + full Process/Domain cleanup | Kernel and sibling Processes keep running |
| Kernel `#MF`, `#XM`, `#UD`, `#NM` | `FatalKernel` | Controlled halt + bounded diagnostic capture |

### 13.2 Security analysis and residual risks

- **Cross-Thread state leaks:** Mitigated by eager switching, deterministic clean-init (`FCW=0x037F`, `MXCSR=0x1F80 & mask`, `XSTATE_BV=0`), clean-init template restore when entering Kernel-only Threads, and zero-on-free before frame reuse.
- **LazyFP (CVE-2018-3665):** Eliminated by design: no lazy save/restore or `#NM`-based state acquisition exists. `CR0.TS=1` is used only as a fail-closed deny gate when `SaveMode::None`; the `#NM` handler terminates the User Thread and never clears `TS` to resume FP/SIMD execution.
- **AMD `FIP`/`FDP`/`FOP` leak (CVE-2006-1056 / XSA-52):** Mitigated by `CPUID.80000008H:EBX[2]` (`XSAVEERPTR`)-gated `FNINIT` restore preparation on every x87-inclusive `FXRSTOR64`/`XRSTOR64` path on affected `AuthenticAMD` CPUs (never gated on `07H.0:EBX[6]` or `EBX[13]`). The helper must clear pointer state without recording a Kernel instruction or operand address; the old `FILD`-with-Kernel-memory workaround is explicitly forbidden because it can disclose a Kernel address through `FNSTENV`.
- **Supply-chain / `target-feature` drift:** Residual risk if future crates or build scripts override `RUSTFLAGS` (like current `build-uefi-image.sh:42-55` for `ferrum-rt`). Mitigated by extending `check-rust-target.py` (incl. `avx512f`) and auditing **built ELF artifacts**.
- **Syscall return register contents:** Safe only while Kernel stays soft-float and eager switch isolates Threads. If a `KernelFpuGuard` routine runs inside a syscall, `Drop` **must** restore the calling Thread's saved state (or clean-init template).
- **QEMU TCG vs. physical hardware:** Functional emulation only; microarchitectural side channels (MDS/TAA/Zenbleed-class), exact `#MC` timing, and physical silicon errata require future bare-metal testing.

### 13.3 Implementation sequencing (only after separate owner authorization)

1. **Pre-enablement hardening (prerequisites):** Fix `process_loader.rs:536` `RSP % 16 == 8` alignment (**D1**); add `avx512f` to `kernel.rs` & `check-rust-target.py` (**D2**); add Release ELF check to CI (**D3**); validate `ferrum-rt` build flags (**D4**); ensure `TerminateUser` runs full Process/Domain teardown (**D5**); add captured FP-state handles to `SwitchPlan` and invoke the shared Rust `switch_fpu_state` helper from both User-Thread and Kernel-only switch callers before the GPR-only context-switch boundary (**D6**); fill `cpu.rs` unit-test gaps (`PAE`, `MSR`, `CX8`, `PCIDE`, `SMAP`, `PagingNotActive`); add the central `SaveMode::None` admission gate and skip production diagnostic-service launch when FP state support is unavailable (**D8**); replace the historical AMD `FILD` workaround with the common `FNINIT`-before-restore helper and audit every restore site (**D9**).
2. **Artifact audit tooling:** Implement and enable `scripts/check-kernel-no-mmx.py` on Debug, Release, and `ferrum-rt` ELFs while keeping the crate-root guard intact.
3. **Read-only CPUID extension:** Extend `CpuSnapshot` / `CpuCapabilities` for leaves `0x01`, `0x07.0` (incl. informational `EBX[6]`/`EBX[13]`), `0x0D.0/.1/n`, `0x8000_0008:EBX[2]` (`XSAVEERPTR`), and vendor string — no control-register writes yet.
4. **`CR0`/`CR4`/`XCR0`/`MXCSR` init & atomic `FpuCpuState` publication:** First compile-probe Rust `asm!` wrappers for `FNINIT`, `LDMXCSR`, and `STMXCSR` under the pinned target; then initialize hardware state (after `install_wp10_cpu_local`), initialize the 64 B-aligned clean-init template buffer, validate everything *before* `XSETBV`, read back/verify, then publish via `FpuCpuState.ready.store(1, Ordering::Release)` and `ACTIVE_DISPATCH_TABLE.store(..., Ordering::Release)`.
5. **Eager Thread FP/SIMD state management:** Add pre-allocated `FpuStateHandle` to `ThreadSlot`, `ThreadInitError`, `ReclaimedThreadResources`, clean-init, zero-on-free, `XSAVEERPTR`-gated AMD `FNINIT` preparation before every x87-inclusive restore (including KernelFpuGuard and clean-init paths), and eager switching through the shared Rust `switch_fpu_state` helper using captured `SwitchPlan` execution classes and FPU pointers before the existing GPR-only `ferrum_context_switch` (with no `VZEROUPPER` after `XRSTOR64`); run the full QEMU matrix (`qemu64` including the AMD no-`XSaveErPtr` restore test, `Nehalem`, `Haswell`, restricted no-`XSAVE`, and `qemu64,-fxsr` for `SaveMode::None`).
6. **Optional Rust inline-assembly dispatch pilot:** This is not a prerequisite for the initial CPU capability and eager-state implementation. If included later, first compile-probe explicit XMM/YMM register operands and clobbers under the pinned soft-float target; keep the routine in Rust `asm!` with a documented integer/pointer-only API. If the required clobbers cannot be expressed safely, defer the SIMD pilot and seek owner authorization before considering a standalone assembly unit.
7. **Future crate-root guard re-evaluation:** Revisit only if a future Rust/LLVM release resolves `rust-lang/rust#117938` and passes full leakage audits.

---

## 14. Deferred cross-cutting follow-ups tracked alongside WP-13

The following items were identified during the independent WP-11 implementation review. They are transferred here for **tracking and future scheduling only**. They are not CPU-capability design topics, are not prerequisites for accepting the WP-13 CPU design, and do not authorize implementation of WP-13 or either follow-up. Their placement in this register must not be interpreted as expanding the technical scope of the CPU capability design.

### 14.1 Preserve resource ownership across the legacy VMM destroy API

- **Priority:** High — resolve before the legacy API is used by broader production callers.
- **Finding:** The legacy `VmmManager::destroy()` wrapper delegates to `destroy_preserving()` but maps `Err((error, handle))` to `Err(error)`, discarding the returned `AddressSpaceHandle` on failure. The WP-11 production loader uses `destroy_preserving()`, so this was not a WP-11 acceptance blocker.
- **Required follow-up:** Audit every `destroy()` call site and redesign or restrict the legacy API so a failed destroy cannot silently discard ownership of a still-live AddressSpace. Keep `destroy_preserving()` as the canonical ownership-preserving operation unless a stronger contract is established.
- **Acceptance evidence:** Tests must exercise each failure class and prove that the caller retains a recoverable ownership token for every resource that remains live; successful destruction must preserve existing behavior. Document the final API contract and call-site audit.

### 14.2 Fault-inject the PMM reclaim-failure preservation path

- **Priority:** Medium — schedule with the next suitable VMM/PMM fault-injection test expansion.
- **Finding:** WP-11's loader rollback retains `FrameExtentHandle` for `Quarantined` and `Failed` reclaim outcomes, but the dedicated test coverage directly exercises the quarantine path, not a deterministic `PreservedReclaim::Failed` outcome.
- **Required follow-up:** Add deterministic fault injection that reaches the reclaim-failure branch and proves the resulting `ReclaimFailed` record retains its `FrameExtentHandle` and remains trackable/recoverable.
- **Acceptance evidence:** Assert exact PMM accounting/counter conservation, retained handle identity and ownership, and that no live or unreclaimed frame extent is silently dropped. Verify recovery or continued quarantine behavior according to the final reclaim contract.

These are independent VMM/PMM resource-ownership hardening tasks. They should be assigned to a dedicated future implementation package or explicitly scheduled work item when their implementation is authorized; they must not be pulled into WP-13's CPU design deliverables by implication.

---

## 15. Resolved analysis of prior open questions

| Prior open question | Alternatives evaluated | Provisional recommendation / rationale | Confidence / decision timing |
|---|---|---|---|
| **1. Maximum `XSAVE` area cap** | 1024 B (AVX only); 2048 B (sub-page); **4096 B (1 page)**; unbounded | **Provisional proposal: `4096` B (`PAGE_SIZE`)** — bounded allocation, one-page alignment, and future AVX-512 headroom. | High; owner decision deferred to implementation planning (OD-3) |
| **2. `XSAVE` vs `XSAVEOPT` vs `XSAVEC`** | `XSAVE` only; **`XSAVEOPT` preferred + `XSAVE` fallback**; `XSAVEC` | **`XSAVEOPT` preferred, `XSAVE` fallback, `FXSAVE` fallback; defer `XSAVEC`/`XSAVES`.** `XSAVEOPT` adds init+modified optimization with zero compaction layout complexity; QEMU 11.1.3 `Haswell` advertises `xsaveopt=true`, `xsavec=false`, `xsaves=false`. | High; engineering decision (low risk) |
| **3. User `MXCSR` / x87 exception policy** | Unmasked traps; **all masked (`0x1F80 & mask`, `0x037F`) + `TerminateUser` on explicit unmask** | **Provisional proposal: masked defaults + `TerminateUser` on unmasked `#XM`/`#MF`** — consistent with the proposed fault-containment model. | High; owner decision deferred to implementation planning (OD-2) |
| **4. Rust/LLVM target-feature limitations** | `#[allow(x86_softfloat_sse)]`; global flags; separate `.S`/C units | **Rust `asm!` wrappers** — empirically verified for the required state-save/restore and XCR0 instructions; no separate non-Rust unit is justified by current evidence. Track upstream `#117938`, `#150261`, `#162235` on toolchain upgrades. | High confidence; inline assembly is part of Rust source, not a non-Rust language exception |
| **5. Future SMP initialization consistency** | Per-CPU independent tiers; **homogeneous minimum-tier intersection** | **Homogeneous intersection** — each AP runs full discovery/init; dispatch tier equals the minimum verified tier across online CPUs (keeps migration `#UD`-free with zero IPI complexity). Single-core only today. | High; future-compatible (no SMP yet) |

---

## 16. Implementation-stage owner decision register

**Owner disposition:** OD-1 through OD-3 remain explicitly deferred to the implementation review. They are open—not accepted or rejected—and remain owner-reserved. OD-4 was authorized by the owner's explicit WP-13 implementation mission; implementation permission is therefore granted, while implementation acceptance remains a separate owner decision.


| # | Decision to revisit | Current proposal (not selected) | What must be evaluated at implementation time |
|---|---|---|---|
| **OD-1** | Whether to accept the proposed `ADR-43` architecture | Generic soft-float Kernel, Rust `asm!` wrappers, existing context-switch low-level boundary, eager per-Thread switching | Re-check the pinned Rust/LLVM limitations, inline-assembly correctness/clobbers, artifact-audit evidence, and complete context-switch design. |
| **OD-2** | Whether to authorize the proposed `AC-06` / `AC-07` addenda | Bounded changes for CPU feature policy, Thread FP/SIMD ownership, and fault containment | Review exact contract wording, Ring 3 feature exposure, exception handling, and compatibility with frozen `FREEZE-01` sections. |
| **OD-3** | Select `MAX_SUPPORTED_XSAVE_SIZE` | `4096` bytes is the current provisional recommendation; `1024` B and `2048` B remain alternatives | Recalculate supported xstate components, per-Thread memory cost, allocator granularity, and actual implementation requirements. |
| **OD-4** | Authorize a separate WP-13 implementation mission | **Granted** by the owner's explicit WP-13 implementation mission; implementation is now complete and awaiting independent review/owner acceptance | No further authorization decision is pending. This grant does not imply WP-13 acceptance. |

---

## 17. Authoritative references and provenance

### Verified directly in this environment (`2026-12-22`)
- **Pinned toolchain:** `rustc 1.100.1 (20ddd0171 2026-11-25)`, `LLVM 23.1.5`, `target x86_64-unknown-none` (`--version --verbose`, `--print cfg`, `--print target-features`, `#[target_feature]` metadata probes, `--emit=llvm-ir`, inline `asm!` object probe).
- **Disassemblers:** `llvm-objdump` (`LLVM 23.1.8`), GNU `objdump` (`2.47.20260726`).
- **QEMU:** `qemu-system-x86_64` `11.1.3` (`qemu-11.1.3-1.fc45`) via QMP `query-cpu-model-expansion` (`static` & `full`) and `-accel tcg -S` boot warnings.
- **Rust issue references echoed directly by `rustc 1.100.1`:** `rust-lang/rust#117938` (`x86_softfloat_sse`), `rust-lang/rust#150261` (`x87`), `rust-lang/rust#150249` (`ermsb`), `rust-lang/rust#162235` (`-C target-feature` phase-out warnings).

### External authoritative specifications
- **Intel® 64 and IA-32 Architectures Software Developer's Manual (SDM), Version 093 (September 2026; official index updated 2026-12-17):** Vol. 1 Ch. 8 (x87), Ch. 9 (MMX), Ch. 10–12 (SSE through SSE4.2), Ch. 13 (`XSAVE` feature set: 13.1–13.6, `XSAVE`/`XRSTOR`/`XSAVEOPT`/`XSAVEC`/`XSAVES`, 64 B alignment, `XCR0` rules, `XCOMP_BV[63]`), Ch. 14 (AVX/FMA/AVX2 detection: `CPUID.01H:ECX.XSAVE[26]`, `OSXSAVE[27]`, `AVX[28]`, `XCR0[2:1]=0b11`; `SSE4.2` is not an architectural prerequisite); Vol. 2A (`CPUID`, `FNINIT`, `FXSAVE`/`FXRSTOR`); Vol. 2C (`VZEROUPPER` upper-YMM/ZMM zeroing and `#UD` conditions); Vol. 2D (`XSAVE` family, `XGETBV`/`XSETBV` `#UD`/`#GP(0)` conditions); Vol. 3A §§2.5–2.6 (`CR0`/`CR4`/extended control registers) and the exception/interrupt reference table (`#UD`=6, `#NM`=7, `#MF`=16, `#XM`=19). Use the official Intel SDM index: `https://www.intel.com/content/www/us/en/developer/articles/technical/intel-sdm.html`.
- **AMD64 Architecture Programmer's Manual, Vol. 2: System Programming** (Pub. No. `24593`) & **Vol. 3: General-Purpose and System Instructions** (Pub. No. `24594`): `FXSAVE`/`FXRSTOR`, `FFXSR` (`EFER[14]`), `XSETBV` `#UD`/`#GP(0)` rules, and `CPUID.80000008H:EBX[2]` (`XSaveErPtr` / `XSAVEERPTR`). **Volume 5** (Pub. No. `26569`, Rev. `3.16`, November 2021) specifies `FNINIT` (page 256) and the legacy `FXSAVE`/`FXRSTOR` error-pointer behavior (pages 24–27). AMD Family 17h Open-Source Register Reference (Pub. No. `56255`, Rev. `3.03`, July 2018) independently documents `XSaveErPtr` in table `CPUID_Fn80000008_EBX`.
- **The Rust Reference & `core::sync::atomic` docs:** `target_feature` (`doc.rust-lang.org/reference/attributes/codegen.html`), `AtomicU8`/`AtomicPtr` Release-Acquire happens-before semantics (`doc.rust-lang.org/core/sync/atomic/`), **RFC 2045**, **RFC 2396** (`target_feature_11`, Rust 1.86+), Rust PR `#136146` (`"rustc-abi": "x86-softfloat"`).
- **LLVM `x86_mmx` deprecation / Rust `stdarch` MMX removal**; **QEMU `target/i386/cpu.c`** (TCG AVX/AVX2/F16C/FMA3 since QEMU 7.2).

### Comparative OS notes (non-normative)
- **Linux (`arch/x86/kernel/fpu/`, `arch/x86/kernel/cpu/amd.c`):** eager switching default since Linux 4.6; reinforced by **LazyFP (CVE-2018-3665)**; `kernel_fpu_begin()`/`end()` non-reentrant, preempt-disabled; dynamic `CPUID.0DH` `fpstate` sizing; `X86_BUG_FXSAVE_LEAK` detection on AMD family `>= 6` lacking `X86_FEATURE_XSAVEERPTR`. Historical Linux kernels used `fnclex; emms; fildl` before restore; WP-13 intentionally rejects that address-bearing workaround in favor of `FNINIT` restore preparation, whose pointer-clearing semantics are specified by the ISA manuals.
- **FreeBSD:** explicit `fpu_kern_enter()`/`fpu_kern_leave()` guards.
- **seL4:** CVE-2018-3665 motivated explicit capability-bound FPU object design discussions (Pre-RFC `seL4_TCB_BindFPU`) to eliminate implicit lazy-trap leaks.

### Non-blocking research and implementation-validation notes
1. **Intel SDM:** Version 093 and the in-scope instruction/control-register references above are now cross-checked against the current official Intel SDM set; no primary-source blocker remains for the current x87/SSE/AVX/XSAVE design.
2. **AVX-512:** Detailed subfeatures beyond `AVX2` (`CPUID.07H.0:EBX[5]`) and `AVX512F` (`EBX[16]`) remain outside WP-13. Revisit the full leaf 7 ECX/EDX and XCR0[5:7] matrix only if AVX-512 is separately proposed; this does not block the current design.
3. **AMD physical validation:** The AMD primary-source cross-check is complete for the current design: APM Volume 5 (`26569`, Rev. `3.16`) documents `FNINIT` and the `FXSAVE`/`FXRSTOR` error-pointer behavior; Family 17h OSRR (`56255`, Rev. `3.03`) documents the `XSaveErPtr` CPUID field. Validate the restore helper and `FNSTENV` observations on affected physical AMD hardware during implementation testing, before claiming hardware acceptance.
4. **Rust target:** The built-in `x86_64-unknown-none` target is verified from the pinned Rust source tag `1.100.1` and blob `0afe7a0b68b0d8e85a7f38965da716040404eaf5`; no verbatim unstable JSON dump is required.
5. **Comparative references:** LLVM MMX deprecation and FreeBSD/seL4 FPU notes are non-normative background only; exact upstream commit/source-cap research is not an implementation dependency.
6. **Rust inline-assembly preflight:** The implementation completed the previously outstanding `FNINIT`/`LDMXCSR`/`STMXCSR` compile probes on the pinned `rustc 1.100.1` / `x86_64-unknown-none` target and implemented them as Rust `core::arch::asm!` wrappers (see §18.1). The preflight is complete; no non-Rust implementation exception was needed. `VZEROUPPER` and explicit XMM/YMM clobber tests remain outside the selected implementation scope because the optional SIMD dispatch pilot was not pursued.

---

## 18. Implementation evidence, verification, and `OD-1`–`OD-3` decision brief

> **Status:** `IMPLEMENTED — AWAITING INDEPENDENT REVIEW AND OWNER ACCEPTANCE`. Implementation authorization (`OD-4`) was granted by the owner's WP-13 implementation mission; `OD-1` (`ADR-43`), `OD-2` (`AC-06`/`AC-07` addenda), and `OD-3` (`MAX_SUPPORTED_XSAVE_SIZE`) remain **owner-reserved and unaccepted**.

### 18.1 Rust-first implementation summary (zero non-Rust exception)

- **No C code and no standalone `fpu_ops.S`:** All 10 architectural instructions (`fninit`, `ldmxcsr`, `stmxcsr`, `fxsave64`, `fxrstor64`, `xsave64`, `xsaveopt64`, `xrstor64`, `xgetbv`, `xsetbv`) were compile-probed on pinned `rustc 1.100.1` (`LLVM 23.1.5`) for `x86_64-unknown-none` and implemented as narrowly scoped `#[inline(never)]` `unsafe fn` `core::arch::asm!` wrappers inside `crates/ferrum-kernel/src/arch/x86_64/fpu.rs`.
- **Forbidden instructions absent from Kernel:** Zero `FILD`, `EMMS`, `FINIT`, or `VZEROUPPER` instructions exist anywhere in linked Kernel ELFs.
- **Global baseline preserved:** Crate-root guard in `crates/ferrum-kernel/src/bin/kernel.rs` remains intact and now also forbids `avx512f`. No `target-cpu=native` or global SIMD flag was added.

### 18.2 Pre-enablement hardening (`D1`–`D9`) and core components

- **D1 (`process_loader.rs`, `thread/mod.rs`, `ring3_integration_test.rs`):** Fixed initial Ring 3 `user_rsp` to `DEFAULT_USER_STACK_BASE + DEFAULT_USER_STACK_PAGES * PAGE_SIZE - 8` (`RSP % 16 == 8`). `initialize_user_thread` enforces `(frame.user_rsp & 0xF) == 8`. Naked `_start` shim captures raw `IRETQ` `RSP` and verifies alignment; mode 0 executes an aligned `movaps` round-trip.
- **D2 (`kernel.rs`, `scripts/check-rust-target.py`):** Added `avx512f` to the crate-root guard and `FORBIDDEN_FEATURES`, plus 2 self-tests (19 total).
- **D3 (`.github/workflows/ci.yml`):** Both Debug and Release Kernel ELFs are built and validated with `check-kernel-elf.py` and `check-kernel-no-mmx.py`.
- **D4 (`scripts/build-uefi-image.sh`, `.github/workflows/ci.yml`):** Explicit `USER_RUSTFLAGS` (`-C relocation-model=static -C no-redzone=yes`, no Kernel-only `code-model=kernel`), conflicting `RUSTFLAGS` env-var checks run before Kernel and Userspace builds, and artifact audits run on `kernel`, `diag-service`, and `ring3-integration-test`.
- **D5 (`syscall/dispatch.rs`, `kernel.rs`):** Extracted `terminate_user_process` shared by `SYS_PROC_EXIT` and `TerminateUser`; `ferrum_exception_dispatch` transitions the faulting Thread (`request_exit` + `finish_exit`) at `IF=0` before calling `terminate_user_process` so `ProcessState::Exited` and `domains_reclaimed == true` complete deterministically.
- **D6 (`sched/mod.rs`, `kernel.rs`):** Extended `SwitchPlan` with `prev_class`, `prev_fpu_ptr`, `next_class`, `next_fpu_ptr`. Both User-Thread (`apply_switch_plan_and_switch`) and Kernel-only (`ferrum_irq_maybe_preempt`, `ferrum_thread_trampoline_rust`, `test-wp08-sched`, `test-wp09-ipc`) switch paths invoke the single shared `fpu::switch_fpu_state` helper before GPR-only `ferrum_context_switch`. Blocking transitions now clear IF **before** `prepare_block_on_wait` / `register_waiter` can publish `Blocked`, retain IF=0 across FP/GPR switching, and restore the Kernel Thread's IF=1 execution contract only after an immediate wake or when the saved context resumes.
- **D7 (`ARCHITECTURE.md`, `IMPLEMENTATION-PLAN.md`, `Documentation/changes/README.md`):** Reconciled stale `ADR-01–ADR-31` and WP-13 design-only status references while keeping `ADR-43`, proposed `AC-06`/`AC-07` addenda, and `OD-1`–`OD-3` unaccepted (`scripts/build-kernel.sh` stale WP-00 note remains tracked as a low-severity non-blocking item).
- **`T-H09` (`cpu.rs`):** Added unit tests covering `PAE`, `MSR`, `CX8`, `PCIDE`, `SMAP`, and `PagingNotActive`.
- **D8 (`fpu.rs`, `process_loader.rs`, `thread/mod.rs`, `kernel.rs`):** Central `check_user_admission()` gate enforced before allocating any Process/Domain/AddressSpace/Thread/FPU resource and independently enforced inside `load_and_spawn_user_process` and `initialize_user_thread` (on `target_os = "none"`).
- **D9 (`fpu.rs`):** Address-free AMD `FNINIT` restore preparation (`requires_amd_fninit_before_restore`) strictly gated on `AuthenticAMD` and missing `CPUID.80000008H:EBX[2]` (`XSaveErPtr`), invoked inside the single `restore_fpu_state_common` helper covering User Thread restore, clean-init restore, and `KernelFpuGuard` exit.
- **Key `fpu.rs`, `cpu.rs`, `irq/mod.rs`, `process_loader.rs`, and CI remediations:**
  - `validate_post_xsetbv_size` checks `comp.ecx & 1 == 0`, `comp.size > 0`, `comp.offset >= 576`, `post_d0.ebx <= post_d0.ecx`, and 64 B alignment; `CR4.OSXSAVE` clear failure propagates via `?`; `read_mxcsr_if_ready` checks `(cr0 & (CR0_TS | CR0_EM)) == 0`; `FpuStateHandle` enforces `SaveMode::min_state_size()` and `MAX_SUPPORTED_XSAVE_SIZE` with checked arithmetic; `hw_sse_consistent` requires `has_fpu` so `FNINIT`/`XCR0_X87` are never scheduled without `CPUID.01H:EDX.FPU`.
  - `init_bsp_fpu` clears firmware-inherited `CR4.OSXSAVE` when finalizing `SaveMode::Fxsave` and clears `CR4.OSXSAVE | CR4.OSFXSR | CR4.OSXMMEXCPT` plus verifies `CR0.TS == 1` / `CR0.EM == 0` readback when finalizing `SaveMode::None`.
  - `cpu.rs` and `irq/mod.rs` remove inaccurate `nomem` from `pushfq; pop` inline assembly; `irq::save_and_disable_interrupts` uses atomic `pushfq; pop {}; cli`.
  - `validate_switch_args`, `switch_fpu_state`, `save_fpu_state_common`, `restore_fpu_state_common`, `apply_switch_plan_and_switch`, and `handoff_to_scheduler` actively enforce `IF == 0` at their call boundaries.
  - `FpuCpuState::publish_once` uses 3-state atomic publication (`0 = Uninit`, `1 = Publishing`, `2 = Ready`); `publish_dispatch_table_to` enforces write-once publication via `AtomicBool`.
  - `KernelFpuGuard` shares `KernelFpuGuardCore` across host tests and `target_os = "none"`, validates entry context/readiness/pointer **before** `preempt_disable()`, releases `preempt_enable()` **before** restoring `IF` on `ReentrantGuard` error, zeroes the 64-byte `XSAVE` header in `HardwareKernelFpuBackend::save_caller` before `XSAVE64`/`XSAVEOPT64`, uses `Ordering::Release` on drop, and enforces `!Send + !Sync` across all targets.
  - `process_loader.rs` adds host-testable `load_and_spawn_user_process_checked`, scrubs and reclaims/quarantines `FpuStateHandle` on every failure path (`MAX_UNRESOLVED_EXTENTS = 7`), unpins `rec.address_space` in `fail_ext`, drains/retires unattached `domain` on `attach_domain` failure, and aborts/unpins/reclaims unattached `thread_id` on `initialize_user_thread` and `attach_thread` failures.
  - `scripts/build-uefi-image.sh` rejects pre-existing `RUSTFLAGS` and retries Limine download atomically (`curl --retry 5 --retry-delay 2 --retry-connrefused` + temp file `mv`). `.github/workflows/ci.yml` rejects `RUSTFLAGS` and builds/audits **both Debug and Release** ELFs for `kernel`, `diag-service`, and `ring3-integration-test`. `scripts/check-kernel-no-mmx.py` adds `X87_ENV_MNEMONICS` (`fnstenv`, allowed only in `ring3_integration_test::ring3_start`), `fsincos`/`ffreep`/`fneni`/`fndisi`/`fnsetpm`, AMX detection, extra prefixes, and empty `PF_X` fail-closed detection.

### 18.3 Verification evidence

- **Host checks (`rustc 1.100.1`, `LLVM 23.1.8`, `Host-tested`):**
  - `cargo fmt --all -- --check`: **PASS**
  - `cargo clippy --workspace --all-targets --locked -- -D warnings`: **PASS** (0 warnings)
  - `cargo test --workspace --locked`: **PASS (155/155)**: `ferrum-kernel` 152 unit + 1 integration; `ferrum-rt` 2 unit (`T-H01`, `T-H01b`, `T-H01c`, `T-H02`–`T-H12`, incl. production `KernelFpuGuardCore` RAII suite `th08b`, production `load_and_spawn_user_process_checked` `SaveMode::None`/unready/mismatch test `th10`, and `process_loader` rollback unpin/abort regression test)
  - `python3 scripts/check-rust-target.py` & `--self-test`: **PASS** (19 self-tests)
  - `python3 scripts/check-kernel-elf.py` (Debug & Release `kernel`): **PASS**
  - `python3 scripts/check-kernel-no-mmx.py --self-test`: **PASS** (14 self-tests, incl. `PF_X` pre-symbol instruction rejection, prefixed SIMD/`fiadd`, extended x87/`vzeroupper`/`vzeroall`/`ldmxcsr`/`xsaveopt64`/`ymm`/`zmm`/`k`/AMX, `fnstenv` kernel-reject vs `user_fpu_test`-allow, empty `PF_X` rejection)
  - `python3 scripts/check-kernel-no-mmx.py --expected-llvm-major 23`: **PASS** on all 6 ELFs — `debug/kernel` (10 allowlisted `asm_*` symbols), `release/kernel` (10), `debug/diag-service` (0), `release/diag-service` (0), `debug/ring3-integration-test` (1 `ring3_start`), `release/ring3-integration-test` (1 `ring3_start`).
- **QEMU/OVMF 11.1.4 TCG matrix (`QEMU TCG-tested`, `LLVM 23.1.8`, `scripts/verify-qemu-runtime.py` exit 0):**
  - All WP-02–WP-12 scenarios + NMI IST2 + serial-unavailable: **PASS** (incl. `test-wp08-sched`, `test-wp09-ipc`, `test-wp10-user` with raw `RSP % 16 == 8` and `movaps`).
  - `T-Q01 qemu64`: **PASS** (`FpuReady mode=Fxsave tier=Sse2 xcr0=0 sz=512`, `Wp11ServiceVerified`).
  - `T-Q02 Nehalem`: **PASS** (`FpuReady mode=Fxsave tier=Sse42 xcr0=0 sz=512`, `Wp11ServiceVerified`).
  - `T-Q03 Haswell`: **PASS** (`FpuReady mode=Xsaveopt tier=Avx2 xcr0=7`, `avx=1 avx2=1`, `Wp11ServiceVerified`).
  - `T-Q04 Haswell,-xsave`: **PASS** (`FpuReady mode=Fxsave tier=Sse42 xcr0=0 sz=512`, `avx=0 avx2=0`, `Wp11ServiceVerified`).
  - `T-Q04b EPYC,-xsaveopt`: **PASS** (`FpuReady mode=Xsave tier=Avx2 xcr0=7`, `amd=1 avx=1 avx2=1`, `Wp11ServiceVerified`).
  - `T-Q05/06 Haswell`, `T-Q05/06 EPYC,-xsaveopt (Xsave)`, `T-Q05/06 qemu64`, and `T-Q09 EPYC (AuthenticAMD, XSaveErPtr=0)`: **PASS** for all markers — `Wp13KernelFpuGuardOk` (`IF=0`, `IF=1`, nested rejection, HardIRQ rejection, `XSAVE` header clearing + save/restore), `Wp13TwoThreadIsolationOk` (XMM/YMM incl. upper `YMM[255:128]` + Ring 3 `FNSTENV` check), `Wp13KernelThreadSwitchOk` (`KernelOnly` clean-init restore under live FPU state), `Wp13FaultTeardownOk` (`#UD` surrogate under TCG; NOT `#XM` coverage), `Wp13ScrubReclaimOk`, and `Wp13FpuVerified`.
- **KVM hardware-virtualized verification (`KVM-tested`, `Intel(R) Core(TM) Ultra 7 155H`, `GenuineIntel`, `qemu-system-x86_64 11.1.4 -accel kvm`):**
  - `test-wp13-fpu` (`-cpu host`): **PASS** — `FpuReady mode=Xsaveopt tier=Avx2 xcr0=7 sz=832 amd=0 avx=1 avx2=1`, `Wp13KernelFpuGuardOk`, `Wp13TwoThreadIsolationOk`, `Wp13KernelThreadSwitchOk`, **`UserFaultContained vec=19 err=0 mxcsr=4` (live hardware `#XM` delivery)**, `Wp13FaultTeardownOk`, `Wp13ScrubReclaimOk`, `Wp13FpuVerified`.
  - `test-wp13-fpu` (`-cpu Haswell,-xsaveopt`): **PASS** — `FpuReady mode=Xsave tier=Avx2 xcr0=7 sz=832 amd=0 avx=1 avx2=1`, `Wp13KernelFpuGuardOk`, `Wp13TwoThreadIsolationOk`, `Wp13KernelThreadSwitchOk`, **`UserFaultContained vec=19 err=0 mxcsr=4` (live hardware `#XM` delivery)**, `Wp13FaultTeardownOk`, `Wp13ScrubReclaimOk`, `Wp13FpuVerified`.
- **Not verified:** Physical bare-metal boot, physical AMD silicon `FNSTENV` / `XSaveErPtr=0` errata validation, microarchitectural side channels (MDS/TAA/Zenbleed-class), `#MC` injection, and `AVX-512` execution.

### 18.4 Known emulation and hardware-validation limitations

- **`T-Q08` (`qemu64,-fxsr`) under OVMF UEFI:** Not runnable through OVMF; verified via `-d int` that OVMF itself enables `CR4.OSFXSR=1` and faults with `#UD` (`IP=0x0ebf32ec`) before Limine loads Ferrum. `SaveMode::None` (`CR0.TS=1`, `UserAdmissionDenied`, zero resource allocation) is verified by host unit tests `T-H01`, `T-H10`, and `T-H12`.
- **QEMU 11.1.4 TCG Intel `-xsaveopt` hang:** Under QEMU 11.1.4 TCG, `Haswell,-xsaveopt`, `Haswell,-xsaveopt,+xsavec`, and `SandyBridge,-xsaveopt` freeze at `movq %rcx, %cr4` (`CR4=0x620 -> 0x40620`) with zero exceptions (reproducible 1s apart). `EPYC,-xsaveopt` (and `EPYC,-xsaveopt,-xsavec,-xsaves`) passes immediately under TCG, and `Haswell,-xsaveopt` passes immediately under KVM — confirming this is a QEMU 11.1.4 TCG behavior, not a Ferrum defect.
- **`#XM` coverage distinction (vector 19):** QEMU 11.1.4 TCG does **not** deliver `#XM` for the exercised unmasked SIMD floating-point condition (it updates sticky `MXCSR.ZE=1` -> `0x1D84` and the test falls through to `ud2` `vec=6` to exercise `TerminateUser` + D5 teardown). Live `#XM` delivery (`UserFaultContained vec=19 err=0 mxcsr=4`) **is** KVM-tested on `Intel(R) Core(TM) Ultra 7 155H` (`-cpu host` and `-cpu Haswell,-xsaveopt`); bare-metal execution remains unverified.
- **Physical AMD silicon errata (`FNSTENV` leak check):** QEMU TCG verifies the `amd=1` `FNINIT` restore path and Ring 3 `FNSTENV` cleared fields on `qemu64`, `EPYC,-xsaveopt`, and `EPYC`; physical AMD silicon validation remains a bare-metal item.
- **Intentional `SYS_PROC_EXIT` vs `TerminateUser` teardown timing:** `test-wp13-fpu` verifies `D5` full teardown (`ProcessState::Exited`, `domains_reclaimed == true`) on `TerminateUser`. `SYS_PROC_EXIT` invokes `terminate_user_process` while `caller.thread` is still `Running` (leaving `ProcessState::Exiting` during the syscall body) so WP-11 `diag-service`'s final `DIAG_OP_SHUTDOWN` response queued on `pair.ep_a` is not destroyed by `close_endpoint` before the Kernel receives it on `pair.ep_b`.
- **Unrelated pre-existing findings observed during repository-wide audit (out of WP-13 scope):** `crates/ferrum-kernel/src/sync/rank.rs:10` unused `core::cell::UnsafeCell` import in release (non-debug-assertions) builds; `scripts/build-kernel.sh` stale WP-00 note; `Documentation/architecture/docs/CONTRACTS/README.md:27` literal `\n` sequence; legacy `VmmManager::destroy()` wrapper discarding error handle (tracked in §14.1).

### 18.5 Consolidated `OD-1`–`OD-3` owner decision briefs (unaccepted)

Each decision below remains explicitly reserved for the project owner; none has been approved or applied to frozen contracts.

| # | Decision required | Options | Trade-offs / security / performance / memory / compatibility | Recommended option & evidence | Conditional items |
|---|---|---|---|---|---|
| **OD-1** | Acceptance of proposed `ADR-43` (soft-float Kernel baseline, Rust `asm!` wrappers, eager switching, bounded `XSAVE` sizing) | (a) Accept `ADR-43`; (b) Keep provisional/revise; (c) Request standalone `.S`/C boundary | (a) Preserves early-boot/NMI/`#DF`/panic safety, eliminates LazyFP class by design, avoids C toolchain/LTO hazards, uses 1 x 4 KiB frame per FP-owning User Thread and eager `XSAVEOPT` fast path; (c) adds non-Rust maintenance/ABI/LTO risk with no demonstrated need on `rustc 1.100.1` | **Recommend (a) Accept `ADR-43`**: all 10 `asm!` wrappers compile cleanly, pass Debug/Release ThinLTO and `check-kernel-no-mmx.py` (6/6 ELFs, 0 leaks), pass full TCG matrix + KVM `#XM` | Moving `ADR-43` from proposed into `DECISIONS.md` and closing OD-1 |
| **OD-2** | Authorization of proposed `AC-06` and `AC-07` addenda (5-gate CPU policy, `#NM` fatal in Kernel, eager switch obligation, `RSP % 16 == 8` Ring 3 entry, masked FP defaults + `TerminateUser`) | (a) Authorize addenda as drafted in §12.1–§12.2; (b) Defer/amend wording; (c) Reject addenda | (a) Aligns frozen contracts with implemented security/ABI guarantees (`D1`, `D5`, `D6`, `D8`, `D9`) and closes ambiguity on `SaveMode::None`; (b)/(c) leaves contract text lagging behind tested behavior | **Recommend (a) Authorize after owner review**: `D1`–`D9`, host tests (`155/155`), TCG matrix, and KVM `#XM` (`vec=19`) validate every clause; zero frozen files have been modified | Applying addenda to `06-boot-platform-scheduler.md`, `07-userspace-abi-security.md`, and `FREEZE-01` |
| **OD-3** | Final `MAX_SUPPORTED_XSAVE_SIZE` cap | (a) `1024` B (AVX only); (b) `2048` B (sub-page); (c) `4096` B (`PAGE_SIZE`, 1 PMM frame); (d) Unbounded | (a)/(b) introduce sub-page slab/packing complexity with zero memory saved under 4 KiB PMM frame granularity; (c) gives worst-case `128 KiB` for `MAX_THREADS=32` (4 KiB x 32), 64 B alignment, and AVX-512 headroom; (d) violates bounded-resource invariants (`RES-001`) | **Recommend (c) `4096` B**: `Haswell`, `EPYC`, and `Intel Core Ultra 7 155H` report `832` B (`XCR0=7`); PMM allocates 4 KiB frames regardless, so `4096` B is exact and simple | Locking or changing the single constant in `fpu.rs` and contract limits |
