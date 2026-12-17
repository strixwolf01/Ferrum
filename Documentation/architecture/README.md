# Ferrum Kernel — Architecture and Design Records

This directory contains the canonical architecture and design records for Ferrum Kernel, colocated with the implementation repository.

## Documents

- [Architecture overview](docs/ARCHITECTURE.md)
- [Architecture decision register](docs/DECISIONS.md)
- [ADR-29 — Ferrum Kernel identity and development scope](docs/ADR-29-ferrum-kernel-identity.md)
- [ADR-30 — Ferrum core and independent Userspace licensing boundary](docs/ADR-30-ferrum-licensing-boundary.md)
- [ADR-31 — Ferrum Kernel GPL-2.0-or-later license](docs/ADR-31-ferrum-kernel-license-gpl-2.0-or-later.md)
- [Reviews 01–07](docs/REVIEW-01.md)
- [Architecture Contract Baseline](docs/CONTRACTS/README.md)
- [Kernel-core first-slice contract freeze](docs/CONTRACTS/FREEZE-01-kernel-core.md)
- [First vertical-slice implementation plan](docs/IMPLEMENTATION-PLAN.md)
- [Historical design archive](archive/README.md)

## Decision and contract status

- ADR-01–ADR-31 are accepted; see the decision register.
- AC-01–AC-04 are frozen for the first slice.
- AC-06 is frozen for first-slice architecture and safety boundaries; hardware details remain open.
- AC-07 is partially frozen (syscall entry/return and user-copy subset).
- AC-05 remains proposed/deferred.
- AC-08 is an acceptance and verification plan; no tests are claimed as passed.
- The implementation status is tracked separately in the work-package records. These documents do not imply that a Kernel or Userspace subsystem is already implemented.

## Design posture

Ferrum Kernel is the sole project and the Kernel is named Ferrum. The current deliverable is a Kernel under incremental development, not a claim of a complete operating system. Its accepted architecture is modular and hybrid, with resource-centric design, explicit capability authority, subsystem-owned resource semantics, independent lifecycle rules, and modular Userspace services. The first validation target is a narrow virtual-first end-to-end slice.

## Authority

Accepted ADRs and frozen contracts in this directory are the normative project references. Historical drafts and research notes in archive/ are retained for provenance only and do not override current decisions.
