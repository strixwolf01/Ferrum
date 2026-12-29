# WP-14 — Kernel Engineering and x86_64 Platform Foundations

## Status and authority

- **Status:** PROPOSED — DESIGN ONLY; independent design review complete; pending explicit owner acceptance.
- **Implementation status:** NOT STARTED; this document authorizes no code changes or contract freeze.
- **Branch policy:** Any later authorized work is to be performed directly on `dev`. No branch or pull request may be created without explicit owner permission. `main` remains untouched.
- **Package shape:** WP-14 is one integrated Work Package. It is not divided into sub-WPs, tracks, phases, or separately accepted stages. Its outputs share one completion and acceptance gate.

## 1. Objective

Establish a maintainable, testable Kernel foundation and a validated single-core x86_64 platform interrupt/time path before expanding scheduler or virtual-memory capabilities further.

WP-14 brings together five closely related engineering foundations: one shared ABI definition boundary, clearer Kernel initialization and subsystem organization, stronger unsafe-code and parser verification, a maintainable historical documentation archive, and a validated ACPI/APIC/TSC timer platform path.

The package must preserve the existing first vertical slice and all accepted architectural boundaries. It is a hardening and platform-readiness increment, not a redesign of Ferrum's Kernel architecture or a claim of SMP readiness.

## 2. Scope

### 2.1 Shared `ferrum-abi` crate

Introduce a dedicated workspace crate named `ferrum-abi` as the single source of shared Kernel/Userspace ABI definitions.

Its public surface should contain only items that genuinely cross the Kernel/Userspace boundary, such as:
- versioned syscall and diagnostic protocol definitions;
- shared wire-format structures and explicitly defined numeric identifiers;
- layout, size, alignment, and offset guarantees where the ABI requires them;
- bounded decoding/validation primitives that can safely be shared by both sides.

The crate must remain `no_std`, allocation-free, and independent of Kernel implementation details. It must not become a universal type registry or expose internal managers, scheduler objects, memory-management internals, authority implementation, or private Kernel representations. A Capability token's wire representation does not transfer authority; the Kernel remains the authoritative validator.

Extract duplicated shared definitions from `ferrum-kernel` and `ferrum-rt` without silently changing existing syscall numbers, protocol versions, structure layouts, or observable behavior. Add compile-time layout assertions and cross-crate compatibility tests.

This work does not declare the experimental Userspace ABI stable. Versioning and compatibility policy remain explicit and conservative until separately reviewed.

### 2.2 Kernel initialization, IPC, and diagnostics organization

Refactor the current initialization orchestration into clear, bounded modules with explicit ordering, readiness, and failure behavior. Keep the binary entry point thin; subsystem initialization should not be hidden in one oversized entry module.

Organize IPC and diagnostics around their actual responsibilities and ownership boundaries. Avoid circular dependencies and avoid creating a generic framework merely to reduce file size. The result should make initialization order, subsystem dependencies, and rollback/fail-closed behavior easier to inspect and test. Test-only orchestration and fixtures must be separated from `bin/kernel.rs`; the production Kernel entry binary must not become the home for host test harnesses or test-only runtime paths. Keep `user_runtime` in its appropriate runtime/library boundary rather than embedding its implementation or test scaffolding in the Kernel binary. Preserve production boot behavior and make host-only versus freestanding responsibilities explicit.

Use Cargo features only where they represent real build capabilities:
- the normal `kernel-image` build must retain the complete production path required by the accepted vertical slice;
- optional diagnostics, verbose instrumentation, and test-only hooks may be gated where safe;
- the essential bounded panic/fault reporting path must remain available in production;
- the core IPC mechanism required by the production Userspace path must not become accidentally optional;
- invalid or unsupported feature combinations must fail clearly rather than produce a partially initialized Kernel.

The refactor must preserve current production behavior and all existing WP-00–WP-12 verification scenarios unless a separately reviewed correction is explicitly included in WP-14.

### 2.3 Unsafe-code, Miri, and fuzz verification

Strengthen CI and local verification for unsafe Rust and untrusted input handling.

Required outcomes:
- enforce Clippy's `undocumented_unsafe_blocks` lint as a required CI check, with each unsafe block documenting its concrete safety invariant;
- add Miri execution for host-testable code paths where the target and dependencies are supported;
- add bounded fuzz targets for high-value parsers and protocol boundaries, prioritizing shared ABI decoding, ELF and boot/platform metadata parsing, ACPI table/MADT parsing, and other length- or bounds-sensitive input;
- run a deterministic, time-bounded fuzz smoke test in CI and retain a reproducible local command for longer campaigns;
- keep architecture-specific privileged instructions, hardware MMIO, and unsupported freestanding paths outside Miri rather than pretending Miri validates them.

Add property-based coverage for Capability validation/generation/rights invariants and bounded IPC state transitions, and bounded fuzz targets for their untrusted protocol/input boundaries where practical. Negative tests and measurable acceptance criteria must be specified before implementing each security-sensitive change, including malformed input, unsupported CPU features, privilege-boundary violations, and fail-closed behavior. Miri and fuzzing complement, but do not replace, unit tests, fault injection, QEMU/OVMF integration, static review, or hardware-specific reasoning. If a tool requires a separate toolchain, pin and isolate that toolchain without weakening the repository's primary Rust toolchain contract.

### 2.4 Documentation archive hygiene

Make the historical documentation archive easier to navigate and less noisy while preserving project provenance.

Maintain one concise, canonical "current architecture and implementation status" document that summarizes the presently implemented boundaries, accepted decisions, active proposals, and explicitly blocked/deferred capabilities. Treat detailed ADRs, contracts, implementation reports, and historical reviews as the authoritative evidence behind that summary rather than duplicating their contents. Classify current normative documents, accepted decisions/contracts, superseded drafts, research notes, and historical review artifacts clearly. Improve archive indexes and cross-links; consolidate duplicate navigation where safe; ensure archived material cannot be mistaken for current normative guidance.

Do not delete accepted decision records, implementation evidence, review history, or historical source material merely to reduce size. Do not rewrite Git history. Any genuinely destructive archival removal requires a separate explicit owner decision. The canonical active documents must remain unambiguous and all maintained links must validate.

### 2.5 ACPI, MADT, APIC, and timer platform path

Build the next x86_64 platform foundation around validated ACPI discovery and the local APIC/IOAPIC interrupt model, with a reliable monotonic time source.

The intended platform capability includes:
- bounded, defensive discovery and validation of the ACPI root/table structures available through the validated boot/platform handoff;
- checksum, length, address-range, alignment, and record-boundary validation before consuming ACPI tables;
- MADT parsing for the information required by the supported single-core platform path, including the bootstrap processor's local APIC and IOAPIC descriptions and relevant interrupt-source overrides;
- controlled Local APIC initialization, interrupt acknowledgement/EOI, and timer operation;
- IOAPIC routing for the interrupt sources actually required by the current Kernel, with polarity/trigger information validated and routes kept masked until their handlers and destination state are ready;
- a TSC capability and stability assessment, calibrated frequency where supported, and a monotonic clock implementation that cannot move backwards;
- APIC timer integration suitable for the existing single-core preemptive execution model, with explicit calibration and failure handling.

Platform rules and limits:
- This is **single-core only**. Local APIC support does not imply AP startup, SMP safety, cross-CPU synchronization, or CPU affinity support.
- Do not begin AP bring-up or introduce SMP behavior in WP-14.
- Do not assume that TSC is invariant or usable as a clocksource merely because the instruction exists. If required guarantees cannot be established, retain a safe fallback.
- Keep the existing PIC/PIT path available until the ACPI/APIC and timer path has passed the required regression and QEMU/OVMF checks. Do not remove the fallback prematurely.
- Distinguish the TSC clocksource from the APIC timer interrupt source; neither substitutes for the other's contract.
- Map APIC MMIO with the correct memory type and explicit lifetime/ownership. Any required VMM integration must be narrowly scoped to the platform mapping contract; WP-14 is not a VMM redesign.
- Do not add PCI enumeration, MSI/MSI-X, interrupt remapping, DMA/IOMMU, HPET support, or general device-driver infrastructure as incidental dependencies.
- Do not silently modify frozen contracts. If implementation requires a contract or ADR change, prepare and review that change before changing the implementation.

The platform work must establish and test the interrupt/timer foundation before further scheduler or VMM feature expansion relies on it. Hardware behavior and register semantics must be checked against the applicable Intel SDM and/or AMD APM revision, with exact document revisions and sections recorded for privileged control-register, CPUID, APIC, TSC, and interrupt behavior. It must not redesign the existing scheduler or memory manager.

As a documentation-only readiness output, inventory assumptions that currently rely on single-core execution, prioritizing lock implementations, interrupt/preemption masking, `static mut` and other unsynchronized global state, per-CPU state assumptions, and publication/teardown paths. This inventory does not authorize AP startup, SMP implementation, or claims of SMP safety.

## 3. Integration constraints and dependencies

WP-14 builds on the accepted first-slice baseline, including WP-02, WP-03, WP-08, WP-10, and WP-12. These are dependencies, not invitations to reopen their accepted scope.

WP-13 — CPU Capability Enablement — is **ACCEPTED / CLOSED (2026-12-29)** and remains a completed, separate milestone. WP-14 may consume its documented CPU baseline and implement only the narrow runtime capability checks strictly required to establish APIC/TSC availability and safe platform operation. It must not reopen WP-13, lift the global FP/SIMD compile-time guard, enable global target features, alter XSAVE/FP/SIMD Thread-state policy, or expand the completed CPU-capability scope.

The shared ABI extraction must precede changes that would otherwise leave duplicate Kernel/Userspace ABI definitions. The initialization and subsystem refactor must preserve the existing production boot path. Verification tooling must cover both the refactor and the platform parser/interrupt/timer work. Archive changes must preserve references used by active documentation.

## 4. Integrated acceptance criteria

WP-14 is complete only when all of the following are satisfied together:

1. `ferrum-abi` is a workspace member used by both Kernel and Userspace wherever shared ABI definitions are required; duplicate definitions are removed, and compatibility/layout tests pass without changing existing behavior.
2. Kernel initialization, IPC, and diagnostics have clear module boundaries and explicit failure/readiness behavior; the production feature set builds and preserves the accepted vertical slice.
3. The required unsafe-block documentation lint passes; the selected host-testable paths pass Miri; fuzz targets exist for the agreed high-value parsers/protocols and the bounded CI fuzz smoke test is reproducible.
4. The documentation archive has a clear index and status classification; active links validate; historical evidence and Git history are preserved.
5. ACPI/MADT parsing rejects malformed or unsafe table data; the supported single-core Local APIC/IOAPIC path initializes and routes only validated interrupts; timer behavior is monotonic and calibrated; PIC/PIT fallback remains functional.
6. Existing host tests, Clippy, formatting, target checks, documentation validation, Kernel ELF validation, and all applicable QEMU/OVMF scenarios pass.
7. The final report records exact commands, CI evidence, supported feature combinations, interrupt/timer behavior, failure and fallback behavior, limitations, and deferred work.
8. No frozen contract was silently changed, no SMP or physical-hardware validation is claimed, and no unrelated subsystem was pulled into scope.

## 5. Explicit exclusions

WP-14 does not authorize:
- SMP, AP startup, per-CPU scheduler expansion, or cross-CPU locking;
- FP/SIMD enablement, XSAVE state management, global target-feature changes, or completion of WP-13;
- VMM or scheduler redesign;
- PCI enumeration, MSI/MSI-X, interrupt remapping, DMA/IOMMU, storage, networking, or general device drivers;
- ABI stabilization or a compatibility promise beyond the explicitly versioned experimental boundary;
- destructive archive cleanup or Git history rewriting;
- implementation of any unrelated Hybrid subsystem.

## 6. Failure, fallback, and deferred-work policy

Malformed or unsupported ACPI data must not be trusted. The APIC path must remain unavailable or quarantined when its required tables, mappings, or controller state cannot be validated. PIC/PIT fallback must remain usable until the APIC path is proven in the supported environment. Timer-source uncertainty must never produce a false claim of calibrated or monotonic time.

If one item proves technically inseparable from a later platform dependency, first try to keep it within this same integrated WP-14 by narrowing its implementation to the minimum safe contract. Do not create child packages or silently move work into a new WP. If completion genuinely requires work beyond WP-14's bounded objective, record the exact blocker and proposed follow-up; any new WP requires explicit owner review and authorization. The preferred outcome remains completion of all five scope areas inside WP-14.

SMEP/SMAP enablement is explicitly deferred from this WP's current implementation scope. Before any later enablement, CPUID-reported CPU support and all architectural prerequisites must be verified; Kernel entry must clear AC with `clac` before relying on Kernel memory-access protections; user-copy operations must use narrowly scoped, balanced `stac`/`clac` windows with safe cleanup on every exit; and negative tests must prove unauthorized user-memory access is denied. Until a separately reviewed design and implementation authorization exists, Ferrum must not claim SMEP/SMAP protection. This deferral does not waive existing user-copy fault-containment requirements.

## 7. Review and execution guardrails

- This document is a proposal, not implementation authorization.
- One integrated WP-14 design and one integrated acceptance review; no WP-14A/B/C/D/E, sub-WPs, or separately accepted tracks.
- After owner acceptance and explicit implementation authorization, implementation is to proceed directly on `dev`, without a branch or PR unless the owner explicitly permits one.
- Preserve `main`; do not merge or fast-forward it without explicit owner authorization.
- Any proposed change to a frozen contract must be reviewed and accepted before implementation.
- No implementation may weaken fail-closed behavior, resource ownership, lifecycle, capability authority, or quarantine guarantees.

## 8. Expected final evidence

The final WP-14 report must include:
- the final commit and parent, with a complete changed-file summary;
- workspace and feature-matrix build results;
- ABI layout/version compatibility evidence;
- unsafe lint, Miri, and fuzz CI results and the exact supported test scope;
- archive/navigation and documentation-link validation;
- ACPI/MADT parser tests, APIC routing/EOI tests, timer calibration and monotonicity tests, fallback tests, and QEMU/OVMF serial evidence;
- explicit limitations, unresolved risks, the single-core assumption inventory, and any proposed follow-up requiring owner authorization.

## 9. Cross-cutting review and agent guardrails

- Before implementation, define negative tests and objective acceptance criteria for each security-sensitive path; do not defer the definition of safe failure until after code exists.
- Review the complete Work Package diff, not only the files expected by the task description. Include generated files, build scripts, feature flags, CI configuration, documentation references, and the complete parent-to-head change set.
- Independently audit at least one complete critical execution path per relevant WP (for example, syscall entry through user-copy/dispatch and return to userspace), even when that path is not the latest edited area.
- Keep changes small and reviewable. Do not assign two agents to concurrent edits or reviews of the same sensitive subsystem, contract, test harness, or CI workflow. Parallel work is permitted only across demonstrably disjoint areas with a clear integration owner.
- Changes to tests, CI workflows, or frozen contracts require explicit owner approval. Existing authorization to modify this WP's documentation does not authorize implementation or changes to those protected areas.
