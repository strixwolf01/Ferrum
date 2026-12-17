# ADR-29 — Ferrum Kernel Identity and Development Scope

**Status:** Accepted by project owner.  
**Date:** 2026-12-17  
**Scope:** Project identity, terminology, and current development claims.  
**Does not change:** Kernel architecture, subsystem contracts, frozen invariants, or first-slice technical scope.

## Context

The project is currently developing the Kernel and its supporting foundations incrementally. Describing the current deliverable as a complete operating system overstates what exists and creates unnecessary product-level commitments before the required components have been implemented and validated.

The owner has also clarified that there is only one project. The project and its Kernel share the name Ferrum; there is no separate parent-project identity or separately named Kernel product.

## Decision

1. The sole project is **Ferrum Kernel**.
2. The Kernel's name is **Ferrum**.
3. In prose, use **Ferrum Kernel** when referring to the project as a whole, and **Ferrum** when referring to the Kernel itself where context is unambiguous.
4. Do not define or imply a separate “Ferrum Project”, “Ferrum System”, product family, or parent project.
5. The current project is a Kernel development effort. Do not describe the current deliverable as a complete operating system.
6. A broader operating-system outcome may remain a long-term possibility, but it is not the current product identity, completion claim, or implementation prerequisite.
7. ADR-01 remains authoritative for the accepted technical architecture and long-term system characteristics, but its product-facing framing is superseded by this ADR wherever it labels the current project as an operating-system product or assumes a desktop product commitment.
8. The architecture, first-slice scope, contracts, and implementation plan remain in force unless separately changed through their established decision process.

## Consequences

- Repository documentation, reviews, contract indexes, and future implementation metadata must use the Ferrum Kernel identity.
- Milestones describe completed Kernel capabilities and validated components, not operating-system completeness.
- User-space components may be developed when required by the architecture or a vertical slice; their existence does not change the project's single identity.
- This decision is naming and scope clarification only. It is not evidence that any component has been implemented, built, or tested.

## Acceptance

This ADR is accepted as the canonical identity and terminology rule for all subsequent Ferrum work.
