# Ferrum Kernel — Architecture and Design Records

This directory contains the canonical architecture and design records for Ferrum Kernel, colocated with the implementation repository.

## Primary documents

- [Architecture overview](docs/ARCHITECTURE.md)
- [Hybrid subsystem responsibility map](docs/HYBRID-SUBSYSTEM-MAP.md)
- [Hybrid architecture roadmap](docs/HYBRID-ROADMAP.md)
- [Documentation governance](docs/DOCUMENTATION-GOVERNANCE.md)
- [Architecture decision register](docs/DECISIONS.md)
- [Architecture Contract Baseline](docs/CONTRACTS/README.md)
- [Kernel-core first-slice contract freeze](docs/CONTRACTS/FREEZE-01-kernel-core.md)
- [First vertical-slice implementation plan](docs/IMPLEMENTATION-PLAN.md)
- [WP-13 — CPU Capability Enablement (owner-accepted and formally closed, 2026-12-29)](../changes/WP-13.md) · [technical design and implementation evidence](docs/CONTRACTS/CPU-CAPABILITY-ENABLEMENT.md)
- [WP-14 — Kernel Engineering and x86_64 Platform Foundations (owner-accepted and formally closed, 2027-01-01)](../changes/WP-14.md) · [current status](../CURRENT-STATUS.md)
- [WP-15 — Ferrum Native Boot and Diagnostic Command Environment (implemented on `dev`; pending independent review and owner acceptance)](../changes/WP-15.md)
- [Historical design archive](archive/README.md)

## Decision and contract status

- ADR-01–ADR-43 are accepted; see the decision register.
- AC-01–AC-04 are frozen for the first slice.
- AC-06 is frozen for first-slice architecture and safety boundaries, including the owner-approved WP-13 CPU/interrupt/FP-SIMD addenda; unrelated hardware details remain open.
- AC-07 is partially frozen (syscall entry/return and fault-contained user-copy subset), with the owner-approved WP-13 FP/SIMD state, Ring 3 ABI, and fault-containment addenda incorporated.
- AC-05 remains proposed/deferred.
- AC-08 is the acceptance and verification matrix; WP-12 records first-slice evidence and its remaining partial/deferred items.
- The implementation status is tracked separately in work-package records. These documents do not imply that a Kernel or Userspace subsystem is already implemented.

## Design posture

Ferrum is a modular Hybrid Kernel under incremental development, not a claim of a complete operating system. The accepted architecture has a substantial Kernel-mode executive, modular Userspace services, and both user-mode and kernel-mode driver execution under a common minimal driver contract. The first validated target is a narrow, virtual-first end-to-end slice.

The Hybrid subsystem map consolidates existing accepted responsibilities. The Hybrid roadmap sequences documentation and future planning; neither document freezes new APIs or authorizes implementation.

## Authority

Accepted ADRs and frozen contracts in this directory are the normative project references. Proposed planning documents are explicitly non-normative until reviewed and accepted. Historical drafts and research notes in archive/ are retained for provenance only and do not override current decisions.
