# Ferrum Kernel — Identity and Scope Consistency Review 07

**Status:** Completed document-level review.  
**Decision:** ADR-29 — Ferrum Kernel Identity and Development Scope.  
**Scope:** Canonical project naming and current development claims.  
**Implementation/build/tests:** Not performed.

## 1. Decision under review

The sole project is **Ferrum Kernel**. The Kernel itself is named **Ferrum**. The current effort is incremental Kernel development, not a claim that a complete operating system exists or is being delivered.

No separate parent project, “Ferrum System”, or product family is defined.

## 2. Updated canonical documents

The following documents were aligned with ADR-29:

- README.md — project identity, current scope, ADR index, and contract status.
- docs/DECISIONS.md — ADR-29 added as accepted; ADR-01 product-facing framing clarified as superseded where it conflicts.
- docs/ARCHITECTURE.md — title, identity, current scope, and architecture baseline.
- Documentation/architecture/docs/CONTRACTS/README.md — contract set identity and ADR baseline.
- Documentation/architecture/docs/CONTRACTS/FREEZE-01-kernel-core.md — freeze scope explicitly applies to Ferrum Kernel and does not imply full-OS delivery.
- Documentation/architecture/docs/IMPLEMENTATION-PLAN.md — plan title, normative ADR set, and Kernel capability milestone framing.
- Documentation/architecture/docs/REVIEW-05.md and Documentation/architecture/docs/REVIEW-06.md — review conclusions aligned with the new identity.

## 3. Technical impact

ADR-29 is a naming and scope decision only. It does not reopen or alter:

- ADR-02 through ADR-28 technical architecture decisions;
- AC-01 through AC-04 first-slice frozen semantics;
- AC-06 first-slice architecture and safety boundaries;
- AC-07 syscall entry/return and user-copy frozen subset;
- FREEZE-01 implementation boundary;
- WP-00 through WP-12 ordering or first vertical-slice acceptance criteria.

ADR-01 remains the source of long-term technical architecture direction, but its earlier product-facing wording is superseded by ADR-29.

## 4. Verification boundary

The canonical README and decision register link ADR-29. The implementation plan and contract index retain their existing scope and statuses. This is a document-level consistency update only; it is not evidence of code, builds, tests, or hardware validation.

## 5. Disposition

**Identity:** Ferrum Kernel.  
**Kernel name:** Ferrum.  
**Current development scope:** Kernel and the components required to validate it incrementally.  
**Complete operating-system claim:** Not made.  
**Architecture and frozen contracts:** Unchanged.  
**Next technical gate:** Select/create a dedicated implementation repository before WP-00. Do not reuse the retired Steel implementation by default.
