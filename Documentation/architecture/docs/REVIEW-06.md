# Ferrum Kernel — First-Slice Kernel-Core Contract Freeze Review 06

**Status:** Freeze decision recorded and cross-checked against the contract index.  
**Decision:** FREEZE-01.  
**Scope:** First vertical-slice Kernel core only.

## 1. Decision summary

The first-slice Kernel-core contract subset is frozen at the design level. The freeze governs the current Ferrum Kernel development effort; it does not claim delivery of a complete operating system.

Frozen:
- AC-01 — Identity, Handle, Capability, Ownership;
- AC-02 — Process, Execution Domain, Thread;
- AC-03 — Physical/Virtual Memory and conservative single-core TLB rules;
- AC-04 — bounded IPC and transfer commit;
- AC-06 — Boot, Platform, Interrupt, synchronization, and single-core Scheduler boundaries;
- AC-07 — syscall entry/return and fault-contained user-copy subset only.

Not frozen:
- AC-05 — I/O and Driver Framework;
- the non-core Userspace/service/package/update portions of AC-07;
- exact syscall numbers, structure layouts, final error assignments, public ABI compatibility;
- exact CPU feature matrix, timer source, scheduler numeric policy parameters;
- DMA-capable physical devices, SMP, PCID, filesystem, network, graphics, audio, dynamic linking, and POSIX compatibility.

## 2. Consistency check

The contract index, document status headers, root README, and FREEZE-01 decision are aligned:
- AC-01–AC-04 headers identify first-slice freeze.
- AC-06 identifies first-slice freeze with hardware-selection details open.
- AC-07 explicitly says partial freeze.
- AC-05 remains proposed.
- AC-08 remains an acceptance plan, not a passed test report.
- AC-09 and AC-10 remain decision/review records, not implementation APIs.

## 3. Evidence boundary

This freeze is a design/contract decision. It does not claim:
- source code exists for the frozen mechanisms;
- compilation or static analysis succeeded;
- unit, property, race, fault-injection, or QEMU tests passed;
- physical hardware behavior was validated;
- a public or stable ABI exists.

Those are implementation-phase acceptance obligations in AC-08 and FREEZE-01.

## 4. Implementation entry criteria

Implementation planning may begin against FREEZE-01. Before each subsystem is declared complete, its positive, negative, race, teardown, exhaustion, and fault-injection obligations must pass. The first end-to-end gate remains:

`Boot → Kernel → Process → Execution Domain → Thread → Capability → bounded IPC → one Userspace diagnostic service → failure reporting`

No out-of-scope subsystem should be introduced merely to make the first slice appear more desktop-like.

## 5. Final disposition

**Architecture:** ADR-01–ADR-28 accepted and unchanged.  
**Kernel-core first-slice contracts:** Frozen at design level.  
**I/O/Driver and desktop service contracts:** Proposed/deferred.  
**Implementation:** Not started in the implementation repository at the time of this review.  
**Tests:** Not run; no pass claim.

The project has completed architecture definition, first-pass subsystem contracts, P0 semantic closure, kernel-core feasibility review, and scoped first-slice contract freeze. The next phase is implementation planning and then implementation in the designated code repository.
