# Ferrum Kernel — First Vertical-Slice Implementation Plan

**Status:** Planning baseline derived from FREEZE-01.  
**Target:** First single-core x86_64 virtual-first vertical slice.  
**Canonical repository:** [`strixwolf01/Ferrum`](https://github.com/strixwolf01/Ferrum), which contains both the Kernel implementation and its normative project documentation.  
**Normative source:** ADR-01–ADR-43, including the owner-approved WP-13 addenda in FREEZE-01, and the AC-08 verification matrix.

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

### CPU capability utilization policy

Ferrum's architectural objective is to **use as many of the host CPU's supported capabilities as can be enabled safely**, rather than permanently disabling broad classes of processor features for simplicity. This is a capability-maximization policy constrained by correctness, portability, and explicit architectural readiness.

Compiler permission, processor support, and Kernel readiness are separate conditions:

1. **Compiler/code-generation permission:** Rust/LLVM target features determine which instructions the compiler may emit. A target-feature flag or `cfg(target_feature = ...)` is not runtime CPU detection.
2. **Processor support:** the running CPU must advertise the relevant feature through the appropriate CPUID leaves and feature bits. A generic build must not assume that the build host and deployment CPU are identical.
3. **Architectural readiness:** before any instruction using a feature can execute, Ferrum must establish the required control-register state, extended-state configuration (including XSAVE/XCR0 where applicable), exception handling, and state ownership/preservation rules.

The implementation must ensure that compiler-generated instructions cannot execute before all three conditions are satisfied. In particular:

- Early boot and other pre-initialization paths must remain safe for the documented minimum CPU baseline.
- CPU-specific optimized code must be isolated behind a reviewed dispatch boundary (for example, function-level target features or separately compiled implementations) and selected only after runtime feature discovery and Kernel state initialization.
- Any feature whose architectural state is per-thread or per-execution-context must have explicit save/restore, ownership, and exception semantics before it is used in preemptible code.
- Unsupported features must have a correct baseline fallback. A missing feature must not make boot or core Kernel functionality fail unless it is an explicit minimum-platform requirement.
- Host-specific settings such as `target-cpu=native` must not silently define Ferrum's distributable Kernel baseline. The supported baseline and any optional feature sets must be explicit and reproducible.
- MMX must not be described as enabled or disabled solely from Rust's target-feature list: on the currently pinned Rust 1.100.1 toolchain it is exposed by LLVM as a code-generation feature, not as a rustc-supported target feature. Its emitted-instruction behavior requires separate verification.

The existing conservative no-`x87`/SSE/AVX compile-time guard sits at the **Kernel binary crate root** (`crates/ferrum-kernel/src/bin/kernel.rs`), so it currently imposes a **temporary crate-wide global target-feature restriction** (not merely an early-boot restriction). It is not the desired long-term CPU-feature policy and must not be removed by simply enabling global target features: the transition requires a design that isolates feature-dependent code behind reviewed dispatch boundaries, prevents it from reaching pre-initialization paths, and proves runtime CPU feature discovery and architectural-state readiness. WP-13 is **ACCEPTED / CLOSED (2026-12-29)**; implementation and verification evidence are recorded in [CPU-CAPABILITY-ENABLEMENT.md](CONTRACTS/CPU-CAPABILITY-ENABLEMENT.md), with formal acceptance in [WP-13 closure](../../changes/WP-13.md). ADR-43 and the scoped AC-06/AC-07 addenda are accepted and incorporated; OD-3 fixes the XSAVE cap at 4096 bytes. The global soft-float Kernel baseline and crate-root guard (including `avx512f`) remain intact.

## 3. Work packages

| WP | Work package | Main outputs | Depends on |
|---|---|---|---|
| WP-00 | Repository and build foundation | pinned toolchain, Rust workspace, CI, reproducible Kernel-crate checks, documentation hierarchy, coding/test policy | — |
| WP-01 | Boot Contract and adapter | UEFI/Limine adapter, normalized boot structures, range validation, early ownership inventory ([design record](../../changes/WP-01.md)) | WP-00 |
| WP-02 | x86_64 entry and exception base | GDT/IDT, exception entry, trusted stack/GS transition, NMI-safe entry design, panic path ([approved design](../../changes/WP-02-DESIGN.md)) | WP-00, WP-01 |
| WP-03 | Interrupt, timer and early diagnostics | bounded IRQ dispatch, deferred-work handoff, monotonic clock interface, polling diagnostics | WP-02 |
| WP-04 | Physical Memory Manager | conservative map reconciliation, reserved/free accounting, fallible frame extent allocation | WP-01, WP-03 |
| WP-05 | Virtual Memory and Address Space | page tables, build/publish, CR3 activation, INVLPG, W^X, immutable Kernel half, safe unmap | WP-04 (WP-06 deferred; single-core `IF=0` exclusive VMM slot) |
| WP-06 | Single-core synchronization | preemption-disabled and IRQ-safe locks, lock ranks, no-block-while-locked assertions, wait primitives | WP-02, WP-03 |
| WP-07 | Handle and Capability Core | Domain-local Handle Table, generations, in-flight references, rights/scope, lineage revocation, transfer primitives | WP-05, WP-06 |
| WP-08 | Process, Domain, Thread and Scheduler | staged Process commit, Thread states, Domain close, single-core preemptive scheduling | WP-05, WP-06, WP-07 |
| WP-09 | Bounded IPC | point-to-point Channel, bounded queues, sender fairness, backpressure, transfer reservation/commit, peer-loss | WP-06, WP-07, WP-08 |
| WP-10 | Syscall ABI and Userspace Runtime | x86_64 entry/return, pinned fault-contained copy, minimal syscalls, static-linked runtime bootstrap | WP-02, WP-05, WP-07, WP-08 |
| WP-11 | Diagnostic Userspace service | service startup, Domain/Thread creation, real Capability-protected request, IPC protocol, structured result | WP-09, WP-10 |
| WP-12 | Vertical-slice verification | invariant traceability, fault injection, QEMU/OVMF end-to-end evidence, milestone report | WP-01–WP-11 |
| WP-13 | CPU capability enablement | reviewed CPU-feature policy, CPUID discovery model, compiler isolation, CR0/CR4/XCR0 readiness, FP/SIMD state lifecycle, runtime dispatch, MMX/FP/SIMD artifact auditing, required contract/ADR proposals (**accepted / closed 2026-12-29**) | WP-02, WP-06, WP-08, WP-10 |
| WP-14 | Kernel engineering and x86_64 platform foundations | shared `ferrum-abi`; initialization/IPC/diagnostics modularization and safe feature gating; unsafe/Miri/fuzz CI; archive hygiene; ACPI/MADT, single-core LAPIC/IOAPIC, TSC/APIC timer path | WP-02, WP-03, WP-08, WP-10, WP-12 |
| WP-15 | Basic Boot and Kernel Diagnostic CLI Shell | restricted diagnostic CLI, bounded read-only inspection, registered Kernel self-tests, structured QEMU/OVMF output | WP-13, WP-14, WP-10, WP-11, WP-12 |
| WP-16 | Hybrid Service Infrastructure | service identity/startup/readiness, registration/discovery, health, dependencies, supervision, ownership-safe recovery | WP-13, WP-14, WP-10, WP-11, WP-12 |
| WP-17 | Driver and I/O Architecture | reviewed Driver Framework/Device Management contracts, generic request lifecycle, grants, trust/admission, interrupts, MMIO, DMA isolation; minimal driver path | WP-13, WP-14, WP-16 |
| WP-18 | Storage and Filesystem Services | Userspace-first storage management, block-I/O boundary, filesystem namespace/metadata/cache/persistence/recovery; minimal vertical path | WP-13, WP-14, WP-16, WP-17 |
| WP-19 | Networking Services | Userspace-first NIC integration, packet ownership, protocol layering, bounded queues, application API; minimal network path | WP-13, WP-14, WP-16, WP-17 |
| WP-20 | User-Facing OS Service Architecture | integrated responsibility/dependency contracts for graphics/compositor, input, audio, session management, and application runtime | WP-13, WP-14, WP-16, WP-17 |

The dependency list is a logical ordering, not a requirement for one monolithic branch. Independent packages may be developed in parallel only after their shared contracts and test doubles are stable. **WP-13** was authorized through the owner's implementation mission (`OD-4`) and explicitly accepted / formally closed on 2026-12-29. `ADR-43`, the scoped `AC-06`/`AC-07` addenda, and `OD-1`–`OD-3` are accepted and recorded; WP-13 remains separate from the closed WP-11 → WP-12 first-slice milestone. WP-15–WP-20 are future Hybrid proposals recorded in [HYBRID-ROADMAP.md](HYBRID-ROADMAP.md) and their individual design records. They are not part of the accepted WP-00–WP-12 first-slice milestone, do not authorize implementation, and require independent design review and explicit owner acceptance. Their dependency rows are planning constraints, not authorization to begin work. Each is one integrated WP with one acceptance gate; none is divided into child WPs or separately accepted tracks.

The WP-13 technical record retains a historical register for two WP-11 VMM/PMM observations. Both were completed as separate post-WP-13 maintenance work before entering WP-14; see [CPU-CAPABILITY-ENABLEMENT.md, Section 14](CONTRACTS/CPU-CAPABILITY-ENABLEMENT.md#14-post-wp-13-vmmpmm-follow-ups--completed).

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
- Review the complete parent-to-head diff for every WP, not only the files named in its task summary. Independently audit a complete critical execution path when the WP touches a security boundary.
- Keep changes small. Do not run concurrent agents against the same sensitive code, contract, test, or CI surface; use one integration owner and disjoint assignments only.
- Changes to tests, CI workflows, and frozen contracts require explicit owner approval. No agent may infer approval from a general implementation task.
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

- Architecture decisions ADR-01–ADR-43: accepted.
- First-slice Kernel-core contract subset: frozen by FREEZE-01.
- Technical feasibility: reviewed at design level.
- Implementation plan: complete.
- Canonical repository: implementation and normative architecture documentation consolidated in `strixwolf01/Ferrum`.
- WP-00 bootstrap and documentation consolidation are committed to `dev`; final-head GitHub Actions CI Run #141 passed on `932591eec46173e87ab2a12372c710f63214e922` (pinned toolchain setup, formatting, Clippy, host tests, target check, documentation links, and Cargo metadata).
- Final WP-00 documentation/navigation and branch-state review is recorded in `Documentation/changes/WP-00.md`; `main` remains unchanged at `c3572932ca7a902c2337ad5c64b0800b53bd255e`.
- WP-00 was explicitly accepted by the owner on 2026-12-17. Its closure is limited to repository/build/documentation/tooling foundation; it is not evidence of bootability or implemented Kernel behavior.
- WP-01 was explicitly accepted by the owner on 2026-12-17 and is closed. Its acceptance is limited to the Boot Contract, Limine adapter, memory-map normalization, ownership inventory, and host-verifiable tests documented in [WP-01](../../changes/WP-01.md). Live Limine response execution, linker/image integration, and QEMU/OVMF boot are not claimed.
- WP-02 architecture design (`2026-12-17`) and implementation design (`2026-12-17`) are recorded in [WP-02 Design](../../changes/WP-02-DESIGN.md) and [WP-02 Implementation Design](../../changes/WP-02-IMPLEMENTATION-DESIGN.md), with implementation, static verification, and QEMU/OVMF runtime evidence recorded in [WP-02 implementation log](../../changes/WP-02.md).

The pinned Rust 1.100.1 target currently uses a conservative generic x86-64 Softfloat/no-`x87`/SSE/AVX build baseline enforced by a crate-root compile-time guard (currently restricting the entire Kernel binary crate's global target features, not merely early boot) and a CI target-spec check (`mmx` is an LLVM codegen-only feature on `1.100.1` and is not directly verifiable via `rustc --print cfg`). This is a temporary safety constraint, not Ferrum's long-term CPU-feature policy; see **CPU capability utilization policy** in Section 2. WP-00, WP-01, WP-02, WP-03 (`c418187686ea1d48237a4d58a19c1525ca2f1ac9`), WP-04 (`437e694f04e61a50ff23614d07c0cc1bbe5f262f`, CI [Run #50327096790](https://github.com/strixwolf01/Ferrum/actions/runs/50327096790)), **WP-05** (`9ebcc55f9f07888e89c6bed73dba87d4d4643155`, CI [Run #50339473712](https://github.com/strixwolf01/Ferrum/actions/runs/50339473712), accepted `2026-12-18`), **WP-06** (`7aecb2cbdefdaadf6ff60716defdecca76eb4dde`, CI [Run #50349407781](https://github.com/strixwolf01/Ferrum/actions/runs/50349407781); see [WP-06 Design](../../changes/WP-06-DESIGN.md) and [WP-06 log](../../changes/WP-06.md)), **WP-07** (`e4986588640067c6134dc1d2be489b66dc2332ef`, CI [Run #50366287701](https://github.com/strixwolf01/Ferrum/actions/runs/50366287701), accepted `2026-12-18`; see [WP-07 Design](../../changes/WP-07-DESIGN.md) and [WP-07 log](../../changes/WP-07.md)), **WP-08** (`de10d0a1efcb83685add9bba5b62d0bb11ed6635`, CI [Run #50381040613](https://github.com/strixwolf01/Ferrum/actions/runs/50381040613), accepted `2026-12-18`; see [WP-08 Design](../../changes/WP-08-DESIGN.md) and [WP-08 log](../../changes/WP-08.md)), and **WP-09** (`2c0ed11667d3096235f23facc1d4b6cf2ab10378`, CI [Run #50455349152](https://github.com/strixwolf01/Ferrum/actions/runs/50455349152), accepted `2026-12-19`; see [WP-09 Design](../../changes/WP-09-DESIGN.md) and [WP-09 log](../../changes/WP-09.md)) are **ACCEPTED / CLOSED**. **WP-10** design (`63566247cdabc2524d49b713f51f1a50b7b5f6f9`, accepted `2026-12-19`; see [WP-10 Design](../../changes/WP-10-DESIGN.md)) is **ACCEPTED / CLOSED**. **WP-10** implementation (see [WP-10 log](../../changes/WP-10.md)) is **IMPLEMENTED, OWNER-ACCEPTED, AND FORMALLY CLOSED (2026-12-21)**. **WP-11** (`eaa91fb2ab0559e1c1968f2a4af6b24655cbb258`, CI [Run #50833318098](https://github.com/strixwolf01/Ferrum/actions/runs/50833318098); see [WP-11 log](../../changes/WP-11.md)) is **ACCEPTED / CLOSED (2026-12-21)**. **WP-12** (`363c6c90575172f02bd3ebe1be6a2a91022af766`, traceability correction `8448d005570b000dfac3ce38eceeeead466eab32`, formal closure `fc5f8c15fc13127a1ae9d293521084d1f324fce4`, CI [Run #50846151997](https://github.com/strixwolf01/Ferrum/actions/runs/50846151997) / [Run #50847246623](https://github.com/strixwolf01/Ferrum/actions/runs/50847246623) / closure [Run #50854685634](https://github.com/strixwolf01/Ferrum/actions/runs/50854685634); see [WP-12 report](../../changes/WP-12.md)) is **ACCEPTED / CLOSED (2026-12-21)**. **WP-13 — CPU Capability Enablement** (see [CPU Capability Enablement](CONTRACTS/CPU-CAPABILITY-ENABLEMENT.md) and [formal closure record](../../changes/WP-13.md)) is **ACCEPTED / CLOSED (2026-12-29)**. The owner accepted `ADR-43`, the scoped `AC-06`/`AC-07` addenda, and `MAX_SUPPORTED_XSAVE_SIZE = 4096`; implementation and verification evidence, including known limitations, remain documented in the technical design record. **WP-14 — Kernel Engineering and x86_64 Platform Foundations** (see [WP-14 Design](../../changes/WP-14-DESIGN.md)) is **PROPOSED — DESIGN ONLY; INDEPENDENT DESIGN REVIEW COMPLETE; EXPLICIT OWNER ACCEPTANCE PENDING; NOT IMPLEMENTED**. WP-14 is one integrated package and does not authorize implementation. This plan tracks Kernel capability milestones; it does not imply physical hardware verification, runtime `#MC` injection, or completion of userspace, Ring 3, syscall, DMA/IOMMU, SMP, or a full operating system.
