# ADR-30 — Ferrum Core and Independent Userspace Licensing Boundary

**Status:** Accepted by project owner.  
**Date:** 2026-12-17  
**Scope:** Licensing policy boundary for Ferrum-authored components.  
**Does not decide:** Licensing for every future first-party component; third-party dependency licenses; legal classification of any particular linked or combined work. Ferrum Kernel's exact license is selected separately by ADR-31.

## Context

Ferrum's accepted architecture deliberately separates the Kernel from modular Userspace services and independent applications. Filesystem, networking, graphics/compositor, audio, input, and other services may execute in Userspace, but execution mode alone does not determine whether a component is an official part of Ferrum or an independently developed application.

A single repository-wide assumption that every present or future Userspace program must use the Kernel's license would unnecessarily constrain independent application development. Conversely, treating every Userspace service as independent merely because it runs outside the Kernel would ignore the project's distinction between first-party core components and third-party applications.

## Decision

1. **Ferrum Kernel and first-party Ferrum core components** are intended to share a strong-copyleft licensing policy.
2. The policy is intended to cover the Kernel and components that are developed, maintained, and distributed as integral first-party parts of Ferrum. A component's execution in Kernel Mode or User Mode does not, by itself, determine this classification.
3. **Independent Userspace applications and independently maintained third-party components** are not required by Ferrum's project policy to use the Kernel's license. They may use a compatible or otherwise independently selected license, including permissive licenses such as MIT, subject to the applicable interface, dependency, linking, and distribution terms.
4. Userspace placement alone does not automatically make a component independent, and use of Ferrum APIs alone does not automatically make an application a derivative work. Classification and legal obligations must be assessed from the actual source relationship and distribution model, not from labels alone.
5. Ferrum Kernel's exact license is selected as **GPL-2.0-or-later** by ADR-31. The license for other future first-party components must be decided when those components are classified and prepared for distribution.
6. Third-party dependencies retain their own licenses. Their licenses must be reviewed for compatibility before inclusion or distribution.
7. This ADR establishes a project policy boundary; it is not legal advice and does not replace case-specific license analysis.

## Consequences

- The project does not aim to reproduce Linux's licensing choices merely because Linux is an architectural or documentation reference.
- Official first-party Userspace services may fall within the Ferrum core licensing policy even though they execute outside the Kernel.
- Independent applications retain licensing freedom; Ferrum will not impose a blanket GPL requirement on all Userspace software.
- Ferrum Kernel's repository-level license and SPDX metadata are governed by ADR-31. Contribution terms and licensing for other future first-party components remain separate decisions.
- Architecture contracts and Kernel/Userspace boundaries remain unchanged.

## Acceptance

This ADR is accepted as the policy boundary for subsequent Ferrum licensing decisions. ADR-31 resolves the exact license for Ferrum Kernel; future first-party components remain subject to separate classification and licensing review.
