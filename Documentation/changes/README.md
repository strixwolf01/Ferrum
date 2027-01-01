# Change Management

Changes should be small, traceable, and tied to a work package.

For implementation changes:
- reference the relevant WP and invariant identifiers;
- explain contract impact;
- provide tests and commands actually run;
- record failure and rollback behavior;
- list deferred items.

A change that alters a frozen contract must be proposed and reviewed in Documentation/architecture/ before the implementation is changed.

## Work-package records

- [WP-00 — Repository and build foundation](WP-00.md)
- [WP-01 — Boot Contract and Limine Adapter](WP-01.md)
- [WP-02 — x86_64 Entry and Exception Base: Implementation Log](WP-02.md)
- [WP-02 — x86_64 Entry and Exception Base: Accepted Design](WP-02-DESIGN.md)
- [WP-02 — x86_64 Entry and Exception Base: Implementation Design](WP-02-IMPLEMENTATION-DESIGN.md)
- [WP-03 — Interrupt Controller and Timer Baseline: Design](WP-03-DESIGN.md)
- [WP-03 — Interrupt Controller and Timer Baseline](WP-03.md)
- [WP-04 — Physical Memory Manager: Design](WP-04-DESIGN.md)
- [WP-04 — Physical Memory Manager](WP-04.md)
- [WP-05 — Virtual Memory Manager: Design](WP-05-DESIGN.md)
- [WP-05 — Virtual Memory Manager](WP-05.md)
- [WP-06 — Synchronization Primitives and Lock Ordering: Design](WP-06-DESIGN.md)
- [WP-06 — Synchronization Primitives and Lock Ordering](WP-06.md)
- [WP-07 — Capability and Execution Domain Core: Design](WP-07-DESIGN.md)
- [WP-07 — Capability and Execution Domain Core](WP-07.md)
- [WP-08 — Process, Thread, and Scheduler Core: Design](WP-08-DESIGN.md)
- [WP-08 — Process, Thread, and Scheduler Core](WP-08.md)
- [WP-09 — Bounded IPC Core: Design](WP-09-DESIGN.md)
- [WP-09 — Bounded IPC Core](WP-09.md)
- [WP-10 — Syscall ABI & Userspace Runtime: Design](WP-10-DESIGN.md)
- [WP-10 — Syscall ABI & Userspace Runtime](WP-10.md) (owner-accepted and formally closed, 2026-12-21)
- [WP-11 — Diagnostic Userspace Service](WP-11.md) (accepted and formally closed, 2026-12-21)
- [WP-12 — First Vertical-Slice Verification Report](WP-12.md) (accepted and formally closed, 2026-12-21)
- [WP-13 — CPU Capability Enablement](WP-13.md) (owner-accepted and formally closed, 2026-12-29; [technical design and implementation evidence](../architecture/docs/CONTRACTS/CPU-CAPABILITY-ENABLEMENT.md))
- [WP-14 — Kernel Engineering and x86_64 Platform Foundations](WP-14.md) (owner-accepted and formally closed, 2027-01-01; [design](WP-14-DESIGN.md))
- [WP-15 — Ferrum Native Boot and Diagnostic Command Environment](WP-15.md) (implemented on `dev`; pending independent review and owner acceptance; [design](WP-15-DESIGN.md))
- [WP-16 — Hybrid Service Infrastructure](WP-16-DESIGN.md) (proposed; design only)
- [WP-17 — Driver and I/O Architecture](WP-17-DESIGN.md) (proposed; design only)
- [WP-18 — Storage and Filesystem Services](WP-18-DESIGN.md) (proposed; design only)
- [WP-19 — Networking Services](WP-19-DESIGN.md) (proposed; design only)
- [WP-20 — User-Facing OS Service Architecture](WP-20-DESIGN.md) (proposed; design only)
