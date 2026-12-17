# Ferrum Kernel — Architecture and Design Records

> Architecture baseline and proposed technical contracts for Ferrum Kernel; this repository is documentation-only.

This repository records the architecture and design decisions for Ferrum Kernel. The retired Ferrum/Steel codebase is separate and is not the implementation target.

## Documents

- [Architecture overview](docs/ARCHITECTURE.md)
- [Architecture decision register](docs/DECISIONS.md)
- [ADR-29 — Ferrum Kernel identity and development scope](docs/ADR-29-ferrum-kernel-identity.md)
- [ADR-30 — Ferrum core and independent Userspace licensing boundary](docs/ADR-30-ferrum-licensing-boundary.md)
- [ADR-31 — Ferrum Kernel GPL-2.0-or-later license](docs/ADR-31-ferrum-kernel-license-gpl-2.0-or-later.md)
- [Consistency review 01](docs/REVIEW-01.md)
- [ADR-17–ADR-28 approval and review 02](docs/REVIEW-02.md)
- [Contract consistency review 03](docs/REVIEW-03.md)
- [P0 contract closure review 04](docs/REVIEW-04.md)
- [Kernel-core technical feasibility review 05](docs/REVIEW-05.md)
- [First-slice Kernel-core contract freeze review 06](docs/REVIEW-06.md)
- [Ferrum Kernel identity and scope consistency review 07](docs/REVIEW-07.md)
- [Architecture Contract Baseline](docs/CONTRACTS/README.md)
- [Kernel-core first-slice contract freeze](docs/CONTRACTS/FREEZE-01-kernel-core.md)
- [First vertical-slice implementation plan](docs/IMPLEMENTATION-PLAN.md)

## Decision status

- **ADR-01–ADR-31:** Accepted by the project owner; see `docs/DECISIONS.md`.
- **ADR-30:** The strong-copyleft boundary between first-party Ferrum core and independent Userspace software is accepted.
- **ADR-31:** Ferrum Kernel is licensed `GPL-2.0-or-later`; independent Userspace applications are not automatically covered.
- **AC-01–AC-04:** Frozen for the first slice.
- **AC-06:** Frozen for first-slice architecture and safety boundaries; hardware details remain open.
- **AC-07:** Partially frozen (syscall entry/return and user-copy subset).
- **AC-05:** Proposed/deferred.
- **AC-08:** Acceptance and verification plan; no tests are claimed as passed.
- **Implementation:** No Kernel or Userspace implementation is implied by these design records.

## Design posture

Ferrum Kernel is the sole project and the Kernel is named Ferrum. The current deliverable is a Kernel under incremental development, not a claim of a complete operating system. Its accepted architecture is modular and hybrid, with resource-centric design, explicit capability authority, subsystem-owned resource semantics, independent lifecycle rules, and modular Userspace services. The first validation target is a narrow virtual-first end-to-end slice.
