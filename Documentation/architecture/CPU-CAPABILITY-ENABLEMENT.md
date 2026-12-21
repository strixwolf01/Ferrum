# WP-13 — CPU Capability Enablement Design

**Work package:** `WP-13 — CPU Capability Enablement Design`  
**Status:** `PROPOSED — DESIGN ONLY (NOT ACCEPTED, NOT IMPLEMENTED)`  
**Date:** `2026-12-21`  
**Compiler-policy baseline:** `6edeba9bdf46fd972d8895cd0fb82270ad1fcf9f` (parent `31c1b72dc8e0735ec58498c66eb657dfd37b7fd6`, CI run `50789045269` passing)  
**WP-13 design source:** `8f10b1825a2908bed2424fd9890e0c2bbdd923f3` (branch `dev`)  
**Policy reference:** [IMPLEMENTATION-PLAN.md — Section 2 (CPU capability utilization policy)](docs/IMPLEMENTATION-PLAN.md#cpu-capability-utilization-policy)

> **WP-13 scope notice:** This is a design-only work package. It does not enable any global FP/SIMD target feature, remove or weaken the current crate-root compile-time guard, introduce `target-cpu=native`, modify accepted WP-10 implementation code, start or alter WP-11/WP-12, authorize implementation work, or freeze any new contract or ADR. WP-13 remains proposed until independent architecture review and explicit owner acceptance.

---

## 1. Architectural goals and non-goals

### Goals

- Establish a safe, verifiable design that lets Ferrum **maximize the use of supported x86_64 CPU capabilities** while guaranteeing that no feature-dependent instruction executes before:
  1. the compiler is explicitly permitted to emit it for an isolated code region,
  2. the running CPU advertises it via CPUID,
  3. required control registers and extended-state configuration (`CR0`, `CR4`, `XCR0`, `MXCSR`) are initialized,
  4. per-CPU readiness is published, and
  5. per-Thread / per-execution-context state ownership and save/restore semantics are active.
- Keep the distributable generic Kernel baseline safe for early boot and the documented minimum x86_64 baseline without relying on host-specific settings (`target-cpu=native`).
- Provide a deterministic migration path off the current **temporary crate-wide global restriction** in `crates/ferrum-kernel/src/bin/kernel.rs`.
- Define a reproducible evidence strategy for `mmx`, which is LLVM codegen-only on the pinned toolchain.

### Non-goals

- Implementing CPU feature discovery, `XSAVE`/`FXSAVE` state buffers, or runtime dispatch in this review.
- Enabling global `x87`, `SSE*`, `AVX*`, or `AVX-512` target features in `.cargo/config.toml`.
- Claiming that `mmx` is disabled merely because `rustc --print cfg` omits it.
- Treating `AVX-512` as a current implementation requirement (it is analyzed for future compatibility only).
- Reopening accepted WP-10 design/implementation; changing the WP-11/WP-12 delivery path; or implementing CPU capability enablement as part of this design package.

---

## 2. Current-state audit and exact compiler evidence

### 2.1 Toolchain and build configuration

- **Toolchain:** `rustc 1.100.1 (20ddd0171 2026-11-25)`, `LLVM 23.1.5`, `cargo 1.100.1 (3acc79c0c 2026-11-05)`
- **Target:** `x86_64-unknown-none`
- **Cargo config (`.cargo/config.toml`):**
  ```toml
  [target.x86_64-unknown-none]
  rustflags = [
      "-C", "code-model=kernel",
      "-C", "relocation-model=static",
      "-C", "no-redzone=yes",
  ]
  ```
- **Effective-flag enforcement (`scripts/check-rust-target.py`):**
  - Reads `[target.x86_64-unknown-none].rustflags` directly from `.cargo/config.toml`.
  - Fails closed on unexpected `[build].rustflags`, `RUSTFLAGS`, `CARGO_ENCODED_RUSTFLAGS`, `CARGO_TARGET_X86_64_UNKNOWN_NONE_RUSTFLAGS`, `CARGO_BUILD_RUSTFLAGS` (empty, malformed, conflicting, drifted, or containing `-C target-cpu=` / `-C target-feature=`).
  - Empirically verified on `cargo 1.100.1`: `RUSTFLAGS=""` wipes out `[target.x86_64-unknown-none].rustflags`; `RUSTFLAGS="..."` replaces them; `CARGO_TARGET_X86_64_UNKNOWN_NONE_RUSTFLAGS="..."` appends to them.
- **Current crate-root guard (`crates/ferrum-kernel/src/bin/kernel.rs`):**
  - `#[cfg(any(target_feature = "x87", target_feature = "sse", target_feature = "sse2", target_feature = "sse3", target_feature = "ssse3", target_feature = "sse4.1", target_feature = "sse4.2", target_feature = "avx", target_feature = "avx2"))]` triggers `compile_error!`.
  - Because this sits at the **Kernel binary crate root**, it currently restricts the **entire crate's global target features**, not merely early-boot code.

### 2.2 Target feature queries (`rustc --print target-features --target x86_64-unknown-none`)

- **Features supported by rustc for `x86_64-unknown-none`:**
  - `x87`, `sse`, `sse2`, `sse3`, `ssse3`, `sse4.1`, `sse4.2`, `avx`, `avx2`, `avx512f`, `fxsr`, `xsave`, `xsavec`, `xsaveopt`, `xsaves`.
- **Code-generation features supported by LLVM (cannot be used in `cfg` or `#[target_feature]`):**
  - `mmx`, `soft-float`, `sse-unaligned-mem`.
- **`rustc --print cfg --target x86_64-unknown-none` with repository flags:**
  - Emits only `target_feature="fxsr"`; none of `x87`, `sse*`, `avx*`, or `avx512f` are enabled.

### 2.3 Function-level `#[target_feature(enable = "...")]` probe on `rustc 1.100.1`

Direct metadata-emit probe of `#[target_feature(enable = "<feat>")]` against `--target x86_64-unknown-none`:

| Feature | Result | Compiler diagnostic |
|---|---|---|
| `x87` | Rejected | `error[E0658]: the target feature 'x87' is currently unstable` |
| `mmx` | Rejected | `error: the feature named 'mmx' is not valid for this target` |
| `sse` | Rejected | `error: enabling the 'sse' target feature on the current target is unsupported due to LLVM backend issues` |
| `sse2` | Rejected | `error: enabling the 'sse' target feature on the current target is unsupported due to LLVM backend issues` |
| `sse3` | Rejected | `error: enabling the 'sse' target feature on the current target is unsupported due to LLVM backend issues` |
| `ssse3` | Rejected | `error: enabling the 'sse' target feature on the current target is unsupported due to LLVM backend issues` |
| `sse4.1` | Rejected | `error: enabling the 'sse' target feature on the current target is unsupported due to LLVM backend issues` |
| `sse4.2` | Rejected | `error: enabling the 'sse' target feature on the current target is unsupported due to LLVM backend issues` |
| `avx` | Rejected | `error: enabling the 'sse' target feature on the current target is unsupported due to LLVM backend issues` |
| `avx2` | Rejected | `error: enabling the 'sse' target feature on the current target is unsupported due to LLVM backend issues` |
| `avx512f` | Rejected | `error: enabling the 'sse' target feature on the current target is unsupported due to LLVM backend issues` |
| `xsave` | Accepted | — |
| `xsaveopt` | Accepted | — |

**Additional `rustc 1.100.1` observations:**

- `-C target-feature=-mmx` emits `warning: unknown and unstable feature specified for -Ctarget-feature: mmx` (phased out per `rust-lang/rust#162235`).
- `-C target-feature=+x87` emits `warning: unstable feature specified for -Ctarget-feature: x87` (`rust-lang/rust#162235`) and does **not** emit `target_feature="x87"` in `rustc --print cfg`.
- `-C target-feature=+sse` emits `warning: target feature 'sse' must be disabled to ensure that the ABI of the current target can be implemented correctly` and **does** emit `target_feature="sse"` in `rustc --print cfg`.

### 2.4 Existing Kernel CPU and context-switch baseline

- `crates/ferrum-kernel/src/arch/x86_64/cpu.rs` (`CpuSnapshot`, `CpuCapabilities`, `validate_cpu_snapshot`) validates only mandatory baseline features (`LM`, `PAE`, `MSR`, `CX8`, `NX`, `WP`, `LA57=0`, `PCIDE=0`, `SMAP=0`, `IF=0`) and does **not** inspect FP/SIMD CPUID bits, `CR0.MP/EM/TS/NE`, `CR4.OSFXSR/OSXMMEXCPT/OSXSAVE`, or `XCR0`.
- `crates/ferrum-kernel/src/arch/x86_64/context.rs` (`SavedKernelContext`, `ferrum_context_switch`) saves only integer callee-saved registers (`rbx`, `rbp`, `r12`–`r15`) and `RFLAGS`; it saves **no** x87, MMX, XMM, YMM, ZMM, or `MXCSR` state.
- `crates/ferrum-kernel/src/arch/x86_64/cpu_local.rs` (`CpuLocal`) stores GS-relative per-CPU syscall/user-copy metadata; it has no FP/SIMD readiness flag or per-CPU extended-state descriptor yet.

---

## 3. Feature-family prerequisite matrix

Compiler permission, runtime CPUID support, architectural state configuration, and save/restore support are independent requirements.

| Family | CPUID prerequisites | Control registers / XCR0 | State save/restore | Primary exceptions | Failure / unsupported fallback |
|---|---|---|---|---|---|
| **x87** | Leaf `0x01` `EDX[0]` (FPU) | `CR0.MP=1`, `CR0.EM=0`, `CR0.NE=1`; `CR0.TS=0` before use; `XCR0[0]=1` (always 1 when XSAVE enabled) | `FXSAVE`/`FXRSTOR` (512 B, 16 B-aligned) or `XSAVE*`/`XRSTOR` | `#NM` (if `TS`/`EM`), `#MF` (if `NE=1` and unmasked error) | Software integer/soft-float fallback; do not emit x87 instructions in core Kernel |
| **MMX** | Leaf `0x01` `EDX[23]` (MMX) | Shares x87/FP tag & register file (`MM0`–`MM7` alias `ST0`–`ST7`); `CR0.EM=0`, `CR0.TS=0` | Same `FXSAVE`/`XSAVE` x87 area; requires `EMMS` before x87 reuse | `#NM` (if `TS`/`EM`), `#UD` if unsupported | Never rely on MMX in Kernel code; prefer SSE2/integer baseline |
| **SSE / SSE2** | Leaf `0x01` `EDX[25]` (SSE), `EDX[26]` (SSE2), `EDX[24]` (FXSR) | `CR0.EM=0`, `CR0.MP=1`, `CR0.TS=0`; `CR4.OSFXSR=1`, `CR4.OSXMMEXCPT=1`; `MXCSR` initialized (default `0x1F80`); `XCR0[1]=1` when XSAVE enabled | `FXSAVE`/`FXRSTOR` (512 B, 16 B-aligned) or `XSAVE*`/`XRSTOR` | `#UD` if `OSFXSR=0` or `EM=1`, `#NM` if `TS=1`, `#XM` (masked/unmasked SIMD FP), `#GP(0)` on unaligned 16 B access when required | Generic baseline integer/soft-float implementation |
| **SSE3 / SSSE3 / SSE4.1 / SSE4.2** | SSE2 prerequisites plus Leaf `0x01` `ECX[0]` (SSE3), `ECX[9]` (SSSE3), `ECX[19]` (SSE4.1), `ECX[20]` (SSE4.2) | Same as SSE/SSE2 (no extra XCR0 bits) | Same as SSE/SSE2 | Same as SSE/SSE2; `#UD` if CPUID bit absent | Fall back to SSE2 (if ready) or generic baseline |
| **AVX / AVX2** | SSE/SSE2 prerequisites plus Leaf `0x01` `ECX[26]` (XSAVE), `ECX[27]` (OSXSAVE after CR4 set), `ECX[28]` (AVX); Leaf `0x07.0` `EBX[5]` (AVX2) | `CR4.OSXSAVE=1`, `XCR0[2:1]=0b11` (SSE + YMM state enabled) verified via `XGETBV(0)` | `XSAVE`/`XSAVEOPT`/`XSAVEC`/`XRSTOR` (64 B-aligned buffer; size queried dynamically from Leaf `0x0D.0` `EBX`) | `#UD` if `OSXSAVE=0` or `XCR0[2]=0`; `#NM` if `TS=1`; `#XM` on unmasked SIMD FP | Fall back to SSE4.2 / SSE2 / generic baseline |
| **AVX-512 (future only)** | AVX2 prerequisites plus Leaf `0x07.0` `EBX[16]` (AVX-512F) and required sub-features | `CR4.OSXSAVE=1`, `XCR0[7:5]=0b111` (opmask `k0–k7`, ZMM0–15 hi256, ZMM16–31) plus `XCR0[2:1]=0b11` | `XSAVE*`/`XRSTOR` with dynamically sized 64 B-aligned buffer (`Leaf 0x0D.0` `EBX`; >2.5 KiB) | Same as AVX plus `#UD` if any of `XCR0[7:5]` absent | Not a current requirement; fall back to AVX2 / SSE / baseline |

---

## 4. Compiler isolation strategy and trade-offs

| Approach | `rustc 1.100.1` compatibility | Instruction leakage risk | LTO / inlining risk | Early-boot / exception safety | Maintainability & testability | Verdict |
|---|---|---|---|---|---|---|
| **A. Function-level `#[target_feature(enable = "...")]` inside Kernel crate** | **Blocked:** `sse*`, `avx*`, `avx512f` are hard errors on `x86_64-unknown-none` due to LLVM backend issues; `x87` is unstable; `mmx` is invalid | Low if ABI-isolated, but cannot compile | Caller/callee inlining rules do not help if backend rejects attribute | Safe in theory | Good in theory, unusable today | **Rejected on `rustc 1.100.1`** |
| **B. Global target-feature flags on the Kernel crate** | Possible only with target-spec/ABI warnings (`+sse`) | **Severe:** LLVM can auto-vectorize or spill into XMM/YMM anywhere, including early boot, IST/NMI, and syscall entry | N/A — entire binary tainted | **Unsafe** before CR4/XCR0 init and without full ISR/context-switch save | Easy to build, impossible to prove safe | **Rejected** |
| **C. Separately compiled feature-specific modules / assembly units** | **Compatible today:** hand-written `global_asm!` / `.S` or isolated build units compiled with explicit per-unit flags and C-ABI entry points | **Very low:** generic Kernel crate stays soft-float; feature code lives in explicit symbol boundaries | Zero leakage across assembly boundaries; for separate Rust objects, must forbid cross-unit LTO/inlining into non-ready callers | **High:** cannot execute unless invoked through the post-init dispatch table | Moderate; requires clear ABI contracts, dynamic buffer sizing, and ELF section/symbol audits | **Recommended** |
| **D. Dedicated optimized crates (separate `target` / `-C target-feature`)** | Compatible only if custom target spec or separate staticlib invocation avoids `soft-float` ABI mismatch | Low if strictly integer-only C ABI (no float/vector values passed in registers across boundary) | Must disable cross-crate LTO/bitcode inlining (`embed-bitcode=no` / `-Clinker-plugin-lto=no`) | High if called only via dispatch table | Higher build-system complexity; worthwhile once multiple large optimized subsystems exist | **Viable future evolution of C** |

### Recommended architecture

Use **Approach C** (a **generic soft-float Kernel baseline** plus **explicitly isolated, separately compiled / assembly-implemented feature routines** behind a **post-init runtime dispatch boundary**):

1. Keep the core `ferrum-kernel` crate compiled on the generic soft-float `x86_64-unknown-none` baseline so early boot, panic, NMI, `#DF`, `#PF`, and syscall entry stubs can **never** contain compiler-emitted FP/SIMD instructions.
2. Place optimized routines (e.g., bulk memory copy/zero, checksums, future crypto/accel kernels) in dedicated integer-ABI compilation units (initially explicit assembly modules; later optionally separate staticlib crates if justified and ABI-safe).
3. Enforce strict boundary rules:
   - Integer/pointer-only C ABI arguments across the dispatch boundary (no `f32`/`f64`/SIMD values in signatures).
   - No cross-boundary LTO or inlining into baseline code.
   - Guarded execution context: callers either operate in a Kernel FP-state-saved context or only execute inside an explicit `kernel_fpu_begin()` / `kernel_fpu_end()` scoped guard that tracks ownership and prevents preemption/reentrancy into nested FP users.
4. Re-evaluate Approach A only after upgrading to a Rust/LLVM release that resolves the `x86_64-unknown-none` `#[target_feature]` backend restriction.

---

## 5. Runtime CPUID and dispatch model

1. **Extend `CpuSnapshot` / `CpuCapabilities` (additive, non-breaking):**
   - Query `CPUID` leaves `0x01`, `0x07` (subleaf `0`), and `0x0D` (subleaf `0`) during CPU validation (never infer support from `cfg(target_feature = ...)`).
   - Record raw hardware support separately from OS-enabled readiness:
     - `hw_features`: bits advertised by CPUID (`x87`, `mmx`, `fxsr`, `sse`–`sse4.2`, `xsave`, `xsaveopt`, `avx`, `avx2`, `avx512f`).
     - `os_enabled_xcr0`: value read via `XGETBV(0)` **only after** `CR4.OSXSAVE=1` is confirmed.
     - `xsave_area_size`: runtime byte size from `CPUID.(0x0D, 0):EBX` (bounded against a maximum Kernel-supported allocation cap; unsupported oversized extensions remain disabled in `XCR0`).
     - `enabled_tier`: monotonic enum (`Baseline`, `Sse2`, `Sse42`, `Avx2`, future `Avx512`).
2. **One-time immutable dispatch publication:**
   - Initialize an immutable dispatch table of function pointers (`fn(*mut u8, *const u8, usize)` etc.) **after** CR0/CR4/XCR0 initialization completes on the CPU.
   - Before publication (early boot, panic, fatal path), all entries point to the generic baseline implementations.
   - Publish with `Release` ordering (matching `CpuLocal` publication conventions); readers observe `Acquire` or read after the init barrier.
3. **Rule:** A dispatch slot may select tier `T` **only if** `hw_supported(T) && os_enabled(T) && state_buffer_ready(T)`. Any failure in init or buffer sizing falls back cleanly to the highest verified lower tier (ultimately `Baseline`).

---

## 6. FP/SIMD state lifecycle

1. **Discovery:** Read CPUID leaves `0x01`, `0x07.0`, `0x0D.0` with `IF=0`.
2. **Control-register initialization (per CPU):**
   - Set `CR0.MP = 1`, `CR0.EM = 0`, `CR0.NE = 1`, `CR0.TS = 0`.
   - If `FXSR` + `SSE`: set `CR4.OSFXSR = 1`, `CR4.OSXMMEXCPT = 1`, and initialize `MXCSR` to `0x1F80` (all SIMD exceptions masked by default).
   - If `XSAVE` + `AVX`: set `CR4.OSXSAVE = 1`, compute `target_xcr0 = XCR0_X87 | XCR0_SSE | (if avx { XCR0_AVX } else { 0 })` (masked to supported bits from `CPUID.(0x0D,0):EAX`), verify buffer size `<= MAX_SUPPORTED_XSAVE_SIZE`, write via `XSETBV(0)`, and re-read via `XGETBV(0)` to confirm exact match.
3. **Per-CPU readiness publication:** Record `fpu_ready`, `save_mode` (`None` / `Fxsave` / `Xsave` / `Xsaveopt`), `xsave_size`, and `enabled_xcr0` in `CpuLocal`.
4. **Thread state ownership:**
   - Each Thread that may execute Userspace or Kernel-FP code owns an aligned, zeroed-on-init FP/SIMD save area (16 B-aligned for `FXSAVE`, 64 B-aligned for `XSAVE*`).
   - Initial state is deterministic and clean (`FCW=0x037F`, `MXCSR=0x1F80`, zeroed registers) to prevent cross-Thread information leaks.
5. **Save/restore policy:** See Section 7.
6. **Exception handling:**
   - `#NM` (vector 7): fatal Kernel bug if triggered while `kernel_fpu` is inactive; never silently clear `CR0.TS` in arbitrary interrupt/NMI context.
   - `#MF` (vector 16) / `#XM` (vector 19): route Ring 3 faults to Thread termination/fault reporting; treat unmasked Kernel `#MF`/`#XM` as fatal.
   - `#UD` (vector 6): fail closed as before (indicates dispatch/readiness bug if hit in Kernel code).
7. **Thread creation and destruction:**
   - Allocate/reserve the aligned FP/SIMD buffer atomically during staged Thread creation (WP-08 rollback rules apply if allocation fails).
   - Release/zero the buffer only after the Thread is fully descheduled and no CPU holds its live state.
8. **Failure and unsupported-feature fallback:**
   - If `XSAVE` buffer exceeds cap or `XSETBV` fails, disable the higher tier and fall back to `FXSAVE`/SSE2 or `Baseline` without aborting boot.

---

## 7. Thread context-switch implications

### Eager vs. lazy state switching

| Criterion | Eager switching (save/restore on every switch) | Lazy switching (`CR0.TS=1` + `#NM` trap) |
|---|---|---|
| Complexity & auditability | Low — deterministic path inside `ferrum_context_switch` | High — tricky ownership, SMP shootdown, and `#NM` reentrancy bugs |
| Modern x86_64 performance | Fast with `XSAVEOPT` (skips unmodified state components) | Historically avoided copies, now often *slower* due to `#NM` trap cost and speculative-execution hazards |
| Security (state isolation) | Strong — outgoing Thread's registers never linger across switch | Requires extra care to prevent cross-Thread register leaks and FPU side channels |
| SMP future readiness | Clean — state is always in Thread's memory when descheduled | Requires cross-CPU IPI flush before migrating a Thread |

**Recommendation:** Use **eager switching** (matching modern Linux/seL4 guidance).

- Extend `SavedKernelContext` (or the Thread control block referenced by `ferrum_context_switch`) with an optional aligned FP/SIMD state pointer/slot.
- Only save/restore when `fpu_ready` is published and the outgoing/incoming Thread owns an FP/SIMD state buffer.
- Never touch FP/SIMD state in `init_kernel_thread_stack` beyond initializing the memory buffer to clean architectural defaults.
- Preserve existing `IF=0` / no-lock invariants of `ferrum_context_switch`.

---

## 8. Early-boot and exception-path safety requirements

- **Before `fpu_ready`:** No FP/SIMD instruction may execute in `_start`, `entry.S`, GDT/IDT/TSS setup, early serial/COM1, PMM, VMM, or `CpuSnapshot` validation.
- **Interrupts and exceptions (`exceptions.S`, IST1–IST3):**
  - Hard-IRQ, `#NMI` (IST2), `#DF` (IST1), and fatal panic handlers must **never** assume FP/SIMD state is saved or usable.
  - Because the generic Kernel crate remains soft-float, normal Rust interrupt handlers cannot accidentally emit XMM/YMM instructions.
- **Ring 3 `SYSCALL` / `SYSRETQ` / `IRETQ`:**
  - Once Userspace is permitted to use FP/SIMD, Ring 3 owns its live registers; Kernel syscall code (soft-float) leaves them untouched unless it calls an explicit `kernel_fpu_begin()`-guarded routine (which must save/restore the Thread's Ring 3 state and disallow nesting/blocking).
- **Preemption & `no-block-while-locked`:** A Kernel routine holding `kernel_fpu_begin()` must run with preemption disabled (or save/restore cleanly on switch) and must never block while holding an un-owned FP region.

---

## 9. MMX verification strategy

Because `rustc 1.100.1` exposes `mmx` only as an **LLVM code-generation feature** (not in `rustc --print cfg` and not controllable via stable `-C target-feature=-mmx`):

- Absence of `target_feature="mmx"` in `rustc --print cfg` is **not** evidence that MMX is absent from emitted machine code.
- **Proposed reproducible verification mechanism:** Add a CI-runnable static ELF disassembly audit script (e.g., `scripts/check-kernel-no-mmx.py`) invoked on both debug and release `x86_64-unknown-none` Kernel ELFs:
  1. Inspect all executable `PT_LOAD` / `.text*` sections using a pinned disassembler (`objdump -d` / `llvm-objdump -d`).
  2. Scan decoded mnemonics for the MMX/x87-register instruction families (`emms`, `femms`, `movd`/`movq` targeting `%mm0`–`%mm7`, `padd*`/`psub*`/`pmul*`/`pand*`/`por*`/`pxor*`/`psll*`/`psrl*`/`psra*`/`pack*`/`punpck*`/`pcmp*` with `%mm` operands, and `maskmovq`/`movntq`/`pavg*`/`pmax*`/`pmin*`/`psadbw`/`pshufw`/`pmovmskb`/`pextrw`/`pinsrw` with `%mm` operands).
  3. Fail CI if any decoded instruction references `%mm0`–`%mm7` or `emms`/`femms` outside an explicitly reviewed allowlist (empty for the current soft-float Kernel).
  4. Document clearly that this verifies **the built artifact** (not a compiler flag guarantee) and must be re-run on every Kernel build profile and optimization level.
- **Limitation:** Disassembly audits verify statically reachable instructions in the checked ELF, not dynamically loaded code or future JITs (neither of which exist in Ferrum).

---

## 10. Test and QEMU verification plan

1. **Host unit tests (no FP/SIMD execution required):**
   - Pure `CpuSnapshot` / `validate_fp_capabilities` tests covering missing `FXSR`, missing `XSAVE`, missing `OSXSAVE`, mismatched `XCR0`, oversized `xsave_area_size`, and tier-fallback matrices (`Baseline` / `Sse2` / `Sse42` / `Avx2`).
   - Dispatch-table publication tests verifying pre-init calls select `Baseline` and post-init calls select only verified tiers.
   - Eager save-area lifecycle tests (clean default init, alignment checks, staged creation rollback, zero-on-free).
2. **Static ELF checks:**
   - Existing `scripts/check-rust-target.py` (plus `--self-test`).
   - Proposed MMX/FP disassembly audit across debug, release, and `test-wp10-user` ELFs.
3. **QEMU/OVMF matrix (under TCG):**
   - `-cpu qemu64`: verify baseline/SSE2 path without AVX/XSAVE assumptions.
   - `-cpu Nehalem`: verify SSE4.2 fallback without AVX.
   - `-cpu Haswell`: verify `XSAVE`/`OSXSAVE`/`XCR0[2:1]=0b11` and AVX/AVX2 dispatch.
   - Negative test: boot with a restricted CPU model lacking `XSAVE` and assert graceful fallback to `FXSAVE`/SSE2 (or `Baseline`).
   - Context-switch stress test: two Ring 3 (or Kernel-FP-guarded) Threads writing distinct XMM/YMM patterns across preemptions, asserting zero cross-Thread state corruption.
   - Exception tests: confirm `#NM` / `#XM` / `#UD` handling matches design.

---

## 11. Migration sequence from the current crate-wide restriction

1. **Architecture approval (current gate):** Review and accept this design (plus any required ADR/contract updates in Section 13).
2. **Static audit tooling:** Implement and enable the MMX/FP ELF disassembly audit in CI while keeping the crate-root guard intact.
3. **Capability discovery (read-only):** Extend `CpuSnapshot` / `CpuCapabilities` to read and log CPUID leaves `0x01`, `0x07.0`, `0x0D.0` without enabling `CR4.OSFXSR` / `CR4.OSXSAVE` yet.
4. **CR0/CR4/XCR0 init & `CpuLocal` readiness:** Initialize FP/SIMD control registers and publish `fpu_ready` + `xsave_size` + `enabled_xcr0` after early boot.
5. **Eager Thread FP/SIMD state management:** Add aligned save-area ownership and `FXSAVE`/`XSAVEOPT` eager save/restore in `ferrum_context_switch` (verified under QEMU multi-CPU-model tests).
6. **Isolated dispatch pilot:** Add one non-critical optimized routine in an isolated assembly/compilation unit behind the post-init dispatch table, preserving the soft-float baseline on the core Kernel crate.
7. **Re-evaluate crate-root guard:** Only if/when Rust/LLVM supports safe `#[target_feature]` on `x86_64-unknown-none` and per-function isolation is proven leakage-free, revisit relaxing the crate-root guard in a separate reviewed change.

---

## 12. Explicit unresolved questions and risks

- **Maximum supported `XSAVE` area cap:** What fixed upper bound should Ferrum enforce for `CPUID.(0x0D,0):EBX` (e.g., 1024 B for AVX vs. 4096 B for future AVX-512) to preserve bounded Kernel allocation?
- **`XSAVEOPT` vs. `XSAVE` vs. `XSAVEC`:** Whether `XSAVEOPT` is always preferred when advertised, and whether `XSAVEC` compaction is worth the extra layout complexity for Userspace-exposed state.
- **Userspace `MXCSR` / x87 exception policy:** Whether Ring 3 Threads start with all FP/SIMD exceptions masked (`0x1F80` / `0x037F`) and how `#XM`/`#MF` should be reported via WP-10 fault handling.
- **Rust/LLVM timeline:** Upstream resolution of `#[target_feature(enable = "sse*")]` on `x86_64-unknown-none` and deprecation of `-C target-feature=-mmx` / `+x87` (`rust-lang/rust#162235`).
- **SMP synchronization:** Per-CPU `CR0`/`CR4`/`XCR0` initialization consistency when AP bring-up is added (single-core only today).
- **Risk — `target-feature` leakage via dependencies:** Any future third-party crate or build script must not bypass `scripts/check-rust-target.py` or silently link prebuilt SIMD objects.
- **Risk — QEMU TCG fidelity:** TCG emulation validates functional state switching and fault routing, not physical-hardware microarchitectural side channels or exact `#MC`/`#XM` corner timing.

---

## 13. Required ADR or contract changes

No frozen contract or accepted ADR is modified by this review. Before implementation begins, the following reviews are required:

- **`AC-06` (Execution / Thread / Exception boundaries):** Clarify Thread FP/SIMD save-area ownership, eager context-switch obligation, and `#NM`/`#MF`/`#XM` handling rules (currently hardware details remain open in `AC-06`).
- **`AC-07` (Syscall entry/return / Userspace ABI):** Document whether Ring 3 may use x87/SSE/AVX freely across `SYSCALL`/`SYSRETQ`, and define initial `MXCSR` / `FCW` values for new Userspace Threads.
- **New ADR (proposed):** Consider adding an ADR recording Ferrum's choice of (a) generic soft-float Kernel baseline + isolated runtime-dispatched units, (b) eager FP/SIMD context switching, and (c) dynamic `XSAVE` sizing with bounded cap and baseline fallback.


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
