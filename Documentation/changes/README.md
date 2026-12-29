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
- [WP-10 — Syscall ABI & Userspace Runtime](WP-10.md) (owner-accepted and formally closed, 2026-12-21)
- [WP-11 — Diagnostic Userspace Service](WP-11.md) (accepted and formally closed, 2026-12-21)
- [WP-12 — First Vertical-Slice Verification Report](WP-12.md) (accepted and formally closed, 2026-12-21)
- [WP-13 — CPU Capability Enablement](WP-13.md) (owner-accepted and formally closed, 2026-12-29; [technical design and implementation evidence](../architecture/CPU-CAPABILITY-ENABLEMENT.md))
- [WP-14 — Kernel Engineering and x86_64 Platform Foundations](WP-14-DESIGN.md) (proposed; independent design review complete; owner acceptance pending; not implemented)
- [WP-15 — Basic Boot and Kernel Diagnostic CLI Shell](WP-15-DESIGN.md) (proposed; design only)
- [WP-16 — Hybrid Service Infrastructure](WP-16-DESIGN.md) (proposed; design only)
- [WP-17 — Driver and I/O Architecture](WP-17-DESIGN.md) (proposed; design only)
- [WP-18 — Storage and Filesystem Services](WP-18-DESIGN.md) (proposed; design only)
- [WP-19 — Networking Services](WP-19-DESIGN.md) (proposed; design only)
- [WP-20 — User-Facing OS Service Architecture](WP-20-DESIGN.md) (proposed; design only)
