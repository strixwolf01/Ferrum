# Ferrum Kernel — Current Architecture and Implementation Status

**Snapshot date:** 2027-01-01  
**Target branch:** `dev`  
**Role:** Single canonical orientation summary. Normative authority remains with accepted ADRs in [DECISIONS.md](architecture/docs/DECISIONS.md) and frozen contracts in [CONTRACTS/](architecture/docs/CONTRACTS/README.md).

## 1. Work-Package Status

| Package | Status | Authoritative Record |
|---|---|---|
| WP-00 – WP-12 | ACCEPTED / CLOSED (WP-10–WP-12 owner-accepted 2026-12-21) | [changes/README.md](changes/README.md), [WP-12](changes/WP-12.md) |
| WP-13 — CPU Capability Enablement | ACCEPTED / CLOSED (owner-accepted 2026-12-29) | [WP-13](changes/WP-13.md), [CPU-CAPABILITY-ENABLEMENT.md](architecture/docs/CONTRACTS/CPU-CAPABILITY-ENABLEMENT.md) |
| WP-14 — Kernel Engineering and x86_64 Platform Foundations | ACCEPTED / CLOSED (owner-accepted 2027-01-01) | [WP-14](changes/WP-14.md), [WP-14-DESIGN](changes/WP-14-DESIGN.md) |
| WP-15 — Ferrum Native Boot and Diagnostic Command Environment | IMPLEMENTED — PENDING INDEPENDENT REVIEW AND OWNER ACCEPTANCE | [WP-15](changes/WP-15.md), [WP-15-DESIGN](changes/WP-15-DESIGN.md) |
| WP-16 – WP-20 | Proposed, design-only; not authorized for implementation | [HYBRID-ROADMAP.md](architecture/docs/HYBRID-ROADMAP.md) |

## 2. Implemented Workspace & Architecture

- **Workspace crates:** `ferrum-abi` (shared `no_std` Kernel/Userspace wire definitions, layout checks, validators), `ferrum-kernel` (freestanding `x86_64-unknown-none` soft-float Kernel + host-testable library), `ferrum-rt` (Userspace runtime, `diag-service`, `ring3-integration-test`, `ferrum-shell`).
- **Frozen / Accepted baseline:** ADR-01–ADR-43 accepted; AC-01–AC-04 frozen for first slice; AC-06 frozen for first-slice architecture/safety boundaries including WP-13 addenda; AC-07 partially frozen for syscall entry/return, fault-contained user-copy, and WP-13 FP/SIMD addenda; AC-05 remains proposed/deferred; AC-08 is the verification matrix.
- **Runtime boot path (single-core x86_64 UEFI via Limine base rev 3):** serial diagnostics → Boot Contract → NX/GDT/TSS/GS/256-entry IDT → PIC/PIT baseline & progress → PMM → pre-VMM ACPI/MADT discovery (`TLB-004`) → VMM with Strong Uncacheable (`PAT=0, PCD=1, PWT=1`) LAPIC and all discovered I/O APIC MMIO pages → NMI UID-to-APIC-ID resolution → all-controller I/O APIC masking before single-core xAPIC/APIC-timer cutover (with PIC/PIT fallback and `Invariant TSC` gating) → WP-11 diagnostic Userspace service.

## 3. Explicitly Deferred / Out of Scope

- **SMEP/SMAP activation:** Audit and future implementation design recorded in [WP-14](changes/WP-14.md); `CR4.SMEP`/`CR4.SMAP` remain disabled and `cpu.rs` keeps `CR4.SMAP == 0` guard intact.
- **SMP / multi-core bring-up:** Single-core assumptions inventoried in [WP-14](changes/WP-14.md); no AP startup, multi-core scheduling, or cross-CPU locks implemented.
- **CI/lint policy updates:** Recommended `clippy::undocumented_unsafe_blocks`, Miri, and fuzzing jobs documented in [WP-14](changes/WP-14.md); `.github/workflows/ci.yml`, `rust-toolchain.toml`, and `[workspace.lints.*]` unchanged pending owner approval.
- **Frozen-doc maintenance:** Minor formatting typos in frozen `Documentation/architecture/docs/CONTRACTS/README.md` (lines 26, 76) were not modified without owner approval.
- **Licensing owner decisions:** ADR-30 classification of `ferrum-abi`/`ferrum-rt`, recorded `MIT` election for dual-licensed `limine`/`bitflags` under GPLv2, attribution notice for Limine `BOOTX64.EFI` (`BSD-2-Clause`), and SPDX policy for `scripts/`/`boot/` remain open for owner review.

## 4. Document Authority Hierarchy

1. Accepted ADRs: [Documentation/architecture/docs/DECISIONS.md](architecture/docs/DECISIONS.md)
2. Frozen contracts: [Documentation/architecture/docs/CONTRACTS/README.md](architecture/docs/CONTRACTS/README.md)
3. Work-package records: [Documentation/changes/README.md](changes/README.md)
4. Historical/exploratory material (non-normative): [Documentation/architecture/archive/README.md](architecture/archive/README.md)
