# Ferrum Kernel — First Vertical-Slice Implementation Plan

**Status:** Planning baseline derived from FREEZE-01.  
**Target:** First single-core x86_64 virtual-first vertical slice.  
**Canonical repository:** [`strixwolf01/Ferrum`](https://github.com/strixwolf01/Ferrum), which contains both the Kernel implementation and its normative project documentation.  
**Normative source:** ADR-01–ADR-31, frozen contract subset in FREEZE-01, AC-08 verification matrix.

## 1. Objective

Deliver one end-to-end execution path:

`Boot → Kernel → Process → Execution Domain → Thread → Capability → bounded IPC → one Userspace diagnostic service → failure reporting`

The implementation must demonstrate actual Kernel-enforced authority, bounded asynchronous communication, lifecycle safety, and explicit failure reporting. A bootable Kernel shell without real Capability and IPC enforcement does not satisfy the milestone.

## 2. Scope control

### Included
- x86_64, UEFI, QEMU/OVMF;
- replaceable bootloader adapter with initial Limine adapter;
- normalized Boot Contract and conservative memory map;
- single-core interrupt/preemption model;
- PMM and basic VMM/Address Space;
- W^X and immutable Kernel upper-half mapping;
- Handle Table and Capability validation/revocation;
- Process, Execution Domain, Thread, staged publication;
- single-core preemptive Scheduler;
- bounded point-to-point asynchronous IPC;
- minimal experimental syscall boundary and native Userspace Runtime;
- one diagnostic service;
- denial, peer-loss, cancellation, exhaustion, and quarantine evidence.

### Explicitly excluded
Filesystem, writable storage, network, GUI/compositor, audio, physical device drivers, DMA, untrusted bus mastering, SMP, PCID, COW, general demand paging, dynamic linking, POSIX compatibility, production Secure Boot, package manager, and desktop GA.

No excluded subsystem may be pulled into the first slice merely to make the demo appear more complete.

## 3. Work packages

| WP | Work package | Main outputs | Depends on |
|---|---|---|---|
| WP-00 | Repository and build foundation | pinned toolchain, Rust workspace, CI, reproducible Kernel-crate checks, documentation hierarchy, coding/test policy | — |
| WP-01 | Boot Contract and adapter | UEFI/Limine adapter, normalized boot structures, range validation, early ownership inventory ([design record](../../changes/WP-01.md)) | WP-00 |
| WP-02 | x86_64 entry and exception base | GDT/IDT, exception entry, trusted stack/GS transition, NMI-safe entry design, panic path ([approved design](../../changes/WP-02-DESIGN.md)) | WP-00, WP-01 |
| WP-03 | Interrupt, timer and early diagnostics | bounded IRQ dispatch, deferred-work handoff, monotonic clock interface, polling diagnostics | WP-02 |
| WP-04 | Physical Memory Manager | conservative map reconciliation, reserved/free accounting, fallible frame extent allocation | WP-01, WP-03 |
| WP-05 | Virtual Memory and Address Space | page tables, build/publish, CR3 activation, INVLPG, W^X, immutable Kernel half, safe unmap | WP-04, WP-06 |
| WP-06 | Single-core synchronization | preemption-disabled and IRQ-safe locks, lock ranks, no-block-while-locked assertions, wait primitives | WP-02, WP-03 |
| WP-07 | Handle and Capability Core | Domain-local Handle Table, generations, in-flight references, rights/scope, lineage revocation, transfer primitives | WP-05, WP-06 |
| WP-08 | Process, Domain, Thread and Scheduler | staged Process commit, Thread states, Domain close, single-core preemptive scheduling | WP-05, WP-06, WP-07 |
| WP-09 | Bounded IPC | point-to-point Channel, bounded queues, sender fairness, backpressure, transfer reservation/commit, peer-loss | WP-06, WP-07, WP-08 |
| WP-10 | Syscall ABI and Userspace Runtime | x86_64 entry/return, pinned fault-contained copy, minimal syscalls, static-linked runtime bootstrap | WP-02, WP-05, WP-07, WP-08 |
| WP-11 | Diagnostic Userspace service | service startup, Domain/Thread creation, real Capability-protected request, IPC protocol, structured result | WP-09, WP-10 |
| WP-12 | Vertical-slice verification | invariant traceability, fault injection, QEMU/OVMF end-to-end evidence, milestone report | WP-01–WP-11 |

The dependency list is a logical ordering, not a requirement for one monolithic branch. Independent packages may be developed in parallel only after their shared contracts and test doubles are stable.

## 4. Milestones and exit gates

### M0 — Reproducible foundation
- toolchain and dependencies pinned;
- deterministic build command and artifact layout;
- CI runs formatting, static checks, unit tests, and image validation;
- no target-specific implementation assumptions hidden in host tests.

CI execution and failure remediation for implementation work are delegated to Antigravity. Actual workflow results and evidence must still be retained for milestone acceptance; delegation does not waive validation.

### M1 — Validated boot and protected Kernel
- Boot Contract validated;
- malformed and conflicting memory-map data rejected or conservatively reserved;
- x86_64 exception/interrupt base operational;
- Kernel upper half established and immutable after publication;
- bounded early diagnostics available.

### M2 — Safe memory and synchronization
- PMM allocation and accounting;
- Address Space build/publish and activation;
- active/inactive TLB invalidation tests with PCID disabled;
- W^X enforcement;
- lock-rank and no-block-while-locked assertions;
- no frame reuse under unresolved references/quiescence.

### M3 — Authority core
- Domain-local Handle Table;
- stale generation rejection;
- Handle Close/Lookup race test;
- Capability rights/scope enforcement;
- derivation narrowing;
- revocation lineage and revoke-vs-effect-commit test;
- self-close does not deadlock.

### M4 — Execution model
- staged Process publication;
- no Thread runs before commit;
- single-core preemptive Scheduler;
- Domain close admission barrier;
- Thread/Process exit separated from resource reclamation;
- monotonic wait and terminal wait result.

### M5 — IPC
- bounded point-to-point Channels;
- queue-full backpressure with no commit;
- sender fairness test;
- receiver Handle reservation and Capability transfer commit;
- peer-loss and endpoint-close fault injection;
- one terminal result per accepted operation.

### M6 — Userspace service
- minimal syscall entry/return path reviewed;
- NMI-safe GS transition behavior reviewed;
- pinned, fault-contained user-copy helpers;
- static-linked native Runtime;
- one diagnostic service communicates over real Kernel IPC;
- protected operation succeeds with valid Capability and is denied without it.

### M7 — First vertical slice accepted
- AC-08 required demonstrations pass;
- positive, negative, race, fault-injection, and integration tests recorded;
- QEMU/OVMF boot and end-to-end logs retained;
- known limitations and deferred work listed;
- no P0 invariant has an untested failure path.

## 5. Mandatory test strategy

Each WP must provide tests at the narrowest useful level and contribute evidence to the invariant matrix.

- **Unit:** state transitions, validation, arithmetic, error mapping.
- **Property:** memory-map reconciliation, generation/staleness, rights narrowing, accounting.
- **Model/race:** Handle Close/Lookup, Capability revoke/commit, wait signal/timeout/cancel, IPC transfer/peer close.
- **Fault injection:** allocation failure, malformed boot data, queue exhaustion, failed copyin/copyout, endpoint loss, teardown timeout.
- **Integration:** actual Kernel Domains, Threads, Capabilities, Channels, and diagnostic service.
- **QEMU/OVMF:** boot, exception/interrupt, timer, Address Space, syscall, and full vertical slice.

No test category can be replaced solely by a successful boot demo.

## 6. Required implementation artifacts

Each WP produces:
1. implementation design note with contract references;
2. code and focused tests;
3. invariant-to-test mapping;
4. failure/rollback notes;
5. evidence from CI or reproducible local commands;
6. explicit deferred items and known limitations.

Every P0 invariant uses its stable identifier from AC-01–AC-08. Test names should include or map to the invariant identifier.

## 7. Branch and review policy

- Keep architecture documentation and implementation code in the same canonical repository, under their respective directories.
- Perform ordinary implementation and normative documentation work directly on `dev`. Do not create work-package branches, pull requests, worktrees, or alternate development paths.
- The sole exception is work that, if implemented incorrectly, could credibly cause physical hardware damage. If that exception becomes relevant, explain the concrete hardware-risk rationale before creating an isolated development path.
- Keep `main` untouched as the stable repository baseline.
- Each WP remains a reviewable unit with a narrow, documented change set; review boundaries do not require separate Git branches.
- Cross-contract changes require architecture review recorded under `Documentation/architecture/` before implementation.
- No change may redefine frozen semantics without reopening the relevant contract through the FREEZE-01 change process.
- Validate the current `dev` state before editing and preserve unrelated concurrent work.

## 8. Repository and licensing decisions

- The implementation repository `strixwolf01/Ferrum` has been created under the owner's personal GitHub account; `main` is the stable baseline and `dev` is the active integration branch.
- Rust toolchain, workspace, initial Kernel crate scaffold, documentation hierarchy, and CI workflow are committed as WP-00 bootstrap.
- CI execution, runtime result review, and failure remediation are delegated to Antigravity during implementation. Evidence remains mandatory for acceptance.
- ADR-30 establishes the strong-copyleft boundary for first-party Ferrum core while preserving independent Userspace application licensing freedom.
- ADR-31 selects GPL-2.0-or-later for Ferrum Kernel. The implementation repository contains the corresponding license text and SPDX/Cargo metadata declarations.
- Licensing for other future first-party components remains subject to ADR-30 classification; this Kernel license decision does not blanket-license independent Userspace applications.

These repository and policy decisions do not require reopening ADR-01–ADR-29 or the frozen technical contracts.

## 9. Current project status

- Architecture decisions ADR-01–ADR-31: accepted.
- First-slice Kernel-core contract subset: frozen by FREEZE-01.
- Technical feasibility: reviewed at design level.
- Implementation plan: complete.
- Canonical repository: implementation and normative architecture documentation consolidated in `strixwolf01/Ferrum`.
- WP-00 bootstrap and documentation consolidation are committed to `dev`; final-head GitHub Actions CI Run #141 passed on `932591eec46173e87ab2a12372c710f63214e922` (pinned toolchain setup, formatting, Clippy, host tests, target check, documentation links, and Cargo metadata).
- Final WP-00 documentation/navigation and branch-state review is recorded in `Documentation/changes/WP-00.md`; `main` remains unchanged at `c3572932ca7a902c2337ad5c64b0800b53bd255e`.
- WP-00 was explicitly accepted by the owner on 2026-12-17. Its closure is limited to repository/build/documentation/tooling foundation; it is not evidence of bootability or implemented Kernel behavior.
- WP-01 was explicitly accepted by the owner on 2026-12-17 and is closed. Its acceptance is limited to the Boot Contract, Limine adapter, memory-map normalization, ownership inventory, and host-verifiable tests documented in [WP-01](../../changes/WP-01.md). Live Limine response execution, linker/image integration, and QEMU/OVMF boot are not claimed.
- Kernel bootability and end-to-end subsystem behavior remain unverified and are not claimed by this plan.
- WP-02 architecture design was explicitly approved by the owner on 2026-12-17 and is recorded in [WP-02 Design](../../changes/WP-02-DESIGN.md). The implementation-level design is recorded in [WP-02 Implementation Design](../../changes/WP-02-IMPLEMENTATION-DESIGN.md) and was explicitly approved by the owner on 2026-12-17. WP-02 implementation is underway on `dev`. The freestanding ELF, first-instruction initial IDT, Kernel Entry Stack transition, provisional GDT/TSS setup, and isolated early exception halt path are recorded in [WP-02 implementation log](../../changes/WP-02.md); CI Runs #186, #189, #193, #198, #205, and #213 passed their respective build/static checks; Run #213 also verified the pinned Rust CPU-feature contract. QEMU/OVMF boot and runtime exception-path evidence remain outstanding.

The pinned Rust 1.100.1 target's generic x86-64 Softfloat/no-MMX/SSE/AVX contract is enforced by compile-time guards and a CI target-spec check. WP-02 Phases A–F are implemented on `dev` (`_start` -> `ferrum_kernel_entry` -> `BootContractValidated` -> CPU/GDT/TSS/GS/final-IDT/diagnostics/NMI/`InitStateMachine` -> `ExceptionReady`, with worst-case stack bounds of 40.10 KiB Debug / 23.15 KiB Release on the 256 KiB Entry Stack, and a reproducible `limine v8.7.0-binary` UEFI ESP image pipeline). Live QEMU/OVMF runtime execution (`First Bootable Ferrum Kernel`) remains outstanding because `qemu-system-x86_64` and `OVMF` are not installed on the current host. WP-00 and WP-01 are accepted and closed; WP-02 remains in progress until QEMU/OVMF evidence is captured. This plan tracks Kernel capability milestones; it does not define or claim completion of a full operating system.
