# ADR-43 — Soft-float Kernel Baseline, Rust Inline-Assembly Dispatch, Eager FP/SIMD Switching, and Bounded XSAVE Sizing

**Status:** Accepted by owner on 2026-12-29.  
**Scope:** Kernel compiler baseline, isolated FP/SIMD execution, per-Thread state switching, Kernel FP guard, and bounded XSAVE storage.  
**Related:** ADR-25, AC-06, AC-07, FREEZE-01, WP-13.

## Context

The pinned Rust toolchain targeting `x86_64-unknown-none` does not provide a safe general route to compile the Kernel globally with SIMD enabled while preserving early-boot and exception-path guarantees. Global feature flags would permit compiler-generated FP/SIMD instructions outside explicitly controlled regions. Rust-owned inline assembly has been compile-probed for the required architectural operations; no concrete need for a C or standalone assembly implementation was established.

## Decision

1. Keep the core `ferrum-kernel` crate on the generic soft-float `x86_64-unknown-none` baseline with `no-redzone`, static relocation, the kernel code model, and no `target-cpu=native` or global SIMD enablement.
2. Keep optimized Kernel FP/SIMD operations in narrowly scoped Rust-owned `core::arch::asm!` wrappers with integer/pointer-only interfaces. Publish an immutable runtime dispatch table using Release/Acquire ordering; it defaults to the baseline until all required readiness gates are satisfied.
3. Keep `ferrum_context_switch` GPR-only. Perform eager per-Thread FP/SIMD save/restore through the shared Rust switch helper before the GPR context switch. Kernel-only transitions restore deterministic clean state.
4. Select the strongest verified state mechanism in this order: `XSAVEOPT64` → `XSAVE64` → `FXSAVE64` → `None`. Do not implement lazy FP state acquisition. `CR0.TS=1` is a fail-closed denial gate for `SaveMode::None`, not a lazy-switch mechanism.
5. Apply the AMD x87 error-pointer mitigation based on `CPUID.80000008H:EBX[2]` (`XSAVEERPTR`) and use the audited common restore-preparation path.
6. Bound the maximum supported XSAVE state area to **4096 bytes**, matching the current PMM frame granularity and preserving bounded resource use.
7. Permit Kernel-side FP/SIMD operations only through a non-reentrant, non-blocking `KernelFpuGuard` that enforces the required IF and preemption invariants and preserves the caller's prior interrupt state.
8. Audit Debug, Release, and Userspace executable artifacts for unintended FP/SIMD instruction leakage. The global soft-float baseline and compile-time feature guards remain mandatory.

## Consequences

- Early boot, interrupt, NMI, double-fault, machine-check, and panic paths remain on the generic baseline.
- Eager switching avoids lazy-state acquisition and its associated speculative-state exposure.
- Per-Thread FP/SIMD storage is statically bounded to at most one 4 KiB PMM frame per eligible Thread under the current configuration.
- Rust remains the implementation language; no C compiler or standalone `.S` unit is introduced without new evidence and explicit architecture review.
- AVX-512 execution, SMP, and public ABI stabilization are not authorized by this decision; each requires its own readiness and review.

## Validation basis

WP-13 implementation evidence includes 155/155 Host tests, Debug and Release artifact audits across six ELFs, the QEMU/OVMF TCG matrix, KVM runtime verification including live `#XM` delivery, and successful GitHub Actions run [52516564337](https://github.com/strixwolf01/Ferrum/actions/runs/52516564337). Physical Intel/AMD bare-metal validation remains outstanding and is not claimed.

## Owner decision

OD-1 accepted on 2026-12-29. The acceptance applies to this decision's stated scope only.
