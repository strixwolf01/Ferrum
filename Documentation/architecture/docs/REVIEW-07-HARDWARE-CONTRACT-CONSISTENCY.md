# Architecture Contract Consistency Review 07 — Hardware Access and Discovery

**Status:** Documentation review completed; findings incorporated into proposed AC-11.  
**Reviewed baseline:** Accepted ADR-01–ADR-35; AC-03, AC-05, AC-06, AC-07, AC-11; FREEZE-01.  
**Scope:** Cross-contract consistency only. This review does not accept/freeze AC-11, amend frozen contracts, authorize implementation, or settle open architecture decisions.

## 1. Executive result

No direct contradiction was found between the accepted ADR-32–ADR-35 boundaries and the reviewed memory, platform/interrupt, userspace-security, and I/O contract principles.

The initial AC-11 draft did, however, need explicit precedence and lifecycle links to existing contracts. Those integration gaps are now documented in AC-11 Section 12. AC-03 and AC-06 remain frozen within their existing scope; AC-07 remains frozen only for the syscall entry/return and fault-contained user-copy subset; AC-05 and AC-11 remain proposed.

## 2. Cross-contract findings

### REVIEW-07-01 — Physical memory, MMIO mappings, and DMA lifetime

**Related contracts:** AC-03 Sections 2, 4, 7, and 8; AC-11 Sections 5, 7, 8, and 12.1.

AC-03 already defines physical-frame ownership, Address Space mapping lifetime, pinning, DMA references, invalidation, and quarantine. AC-11 must not create a parallel memory model. A controlled MMIO mapping must use the VMM mapping and invalidation machinery. DMA mappings add device-side references and do not replace CPU-side pins/reference accounting. Reclamation requires both CPU and device-side references and invalidations to be resolved.

**Disposition:** Incorporated into AC-11 Section 12.1. No AC-03 amendment required.

### REVIEW-07-02 — Interrupt vector mechanics versus device-source authority

**Related contracts:** AC-06 Sections 4 and 6; AC-11 Sections 6, 8, and 12.2.

AC-06 assigns vector allocation/dispatch mechanics to the Kernel Architecture/Interrupt layer and distinguishes vector numbers from physical-source authority. AC-11 correctly places device-source assignment and driver delivery behind Kernel authorization, but must not redefine interrupt entry, vector allocation, or hard-IRQ execution constraints. User-mode delivery must be deferred through bounded mechanisms and cannot introduce blocking work into hard interrupt context.

**Disposition:** Incorporated into AC-11 Section 12.2. No AC-06 amendment required.

### REVIEW-07-03 — Capability enforcement, user-copy, and driver restart

**Related contracts:** AC-07 Sections 4, 5, 8, and 9; AC-11 Sections 3–5, 8–9, and 12.3.

AC-07 establishes Kernel enforcement at sensitive effects, separates user authorization policy from issued Capability authority, constrains user-memory access, and prohibits implicit authority inheritance on restart. AC-11 is consistent, provided discovery descriptors, manifests, driver registration, matching, and binding are never treated as grants. The proposed hardware contract does not define a syscall ABI and must not permit asynchronous retention of raw user pointers.

**Disposition:** Incorporated into AC-11 Section 12.3. No AC-07 amendment required.

### REVIEW-07-04 — I/O request completion versus hardware quiescence

**Related contracts:** AC-05 Sections 2–9; AC-03 Section 8; AC-06 Section 6; AC-11 Sections 7–9 and 12.4.

AC-05 distinguishes request cancellation from proof that device activity stopped, and keeps accepted request/buffer obligations alive across caller or driver failure. AC-11 adds device-specific DMA and interrupt quiescence. A software request reaching a terminal state does not, by itself, prove DMA completion, interrupt-source quiescence, or safe memory reclamation.

**Disposition:** Incorporated into AC-11 Section 12.4. AC-05 remains proposed and should continue to link to AC-11 as the hardware-specific companion.

### REVIEW-07-05 — Frozen-contract precedence

**Related contracts:** FREEZE-01; AC-03; AC-06; scoped AC-07; AC-11.

A proposed hardware contract must not implicitly alter a frozen contract. The original AC-11 needed an explicit statement of precedence so later device-specific details cannot weaken memory, interrupt, or syscall safety guarantees by implication.

**Disposition:** Incorporated into AC-11 Section 12.5. Any future change to a frozen invariant requires a separately reviewed, explicitly scoped contract amendment.

## 3. Open matters retained

The following remain unresolved by design and require future contract detail, platform evidence, or explicit architecture decisions:
- canonical device identity and generation semantics;
- discovery descriptor schema and Userspace delivery;
- hardware grant representation, rights taxonomy, delegation, and revocation API;
- MMIO mapping attributes, memory type, ordering, and register access rules;
- x86 port-I/O delegation model;
- interrupt source assignment, user-mode notification, acknowledgement, masking, and storm policy;
- DMA buffer API, IOMMU-domain ownership, IOTLB synchronization, reset, and quiescence proof;
- device reset authority and recovery-state ownership;
- per-device-family execution placement and measured performance thresholds.

This review intentionally does not choose among these alternatives.

## 4. Status and authorization

- ADR-32–ADR-35 remain accepted only within their recorded scopes.
- AC-03 and AC-06 remain frozen for their existing first-slice scope.
- AC-07 remains partially frozen; this review does not extend its freeze.
- AC-05 and AC-11 remain proposed.
- No implementation, ABI stabilization, device-family assignment, or hardware enablement is authorized by this review.

## 5. Verification checklist for future implementation

When implementation is separately authorized, cross-contract tests must demonstrate:
- MMIO grant mapping and revocation obey Address Space permission and invalidation rules;
- DMA buffers remain pinned and unreclaimable until device and IOMMU references are quiesced;
- interrupt delivery does not bypass source authority or hard-IRQ boundedness;
- service/driver restart receives no previous instance's grants;
- request cancellation/completion does not falsely signal hardware quiescence;
- stale device generations cannot access replacement resources;
- timeout or unknown teardown state retains/quarantines affected resources.
