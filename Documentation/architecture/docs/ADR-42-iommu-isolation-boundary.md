# ADR-42 — Hardware-proven DMA Isolation Boundary

**Status:** Accepted by owner.  
**Scope:** Isolation unit for untrusted DMA and device reset/recovery constraints.  
**Related:** ADR-26, ADR-35–ADR-41; AC-03, AC-06, proposed AC-11 and AC-12.

## Decision

The DMA isolation boundary is the smallest requester/resource unit that the actual platform and device topology can demonstrably isolate. Software-visible function boundaries are not assumed to be DMA isolation boundaries.

Where the platform exposes an IOMMU isolation group (or equivalent requester grouping), that group is the default minimum isolation unit unless a platform-specific contract and verification evidence establish a narrower safe boundary. All requesters that cannot be isolated independently must be treated as one security and recovery unit.

Untrusted DMA/bus mastering is denied unless the Kernel can establish and verify IOMMU or equivalent containment for the complete relevant isolation unit. Absence of an IOMMU does not authorize unrestricted DMA. A non-IOMMU alternative is acceptable only when a reviewed platform contract demonstrates equivalent containment and lifecycle guarantees.

### Grant and memory obligations

DMA authority is distinct from MMIO authority and must bind to the current device identity/generation, isolation context, permitted memory ranges/buffers, direction, and lifetime. Buffers remain pinned and accounted for while any requester in the isolation unit may access them. Reclamation requires device-side stop/drain evidence, removal of device mappings, and completion of required IOMMU/IOTLB invalidation and reference reconciliation under AC-03/11/12.

A grant to one member must not accidentally expose buffers or authority to another requester in the same isolation group. If safe independent assignment cannot be demonstrated, the group must be assigned and managed as one unit or DMA must remain denied.

### Reset and recovery

Reset scope is not presumed to equal function scope. Before reset or reassignment, the responsible Platform/Device Subsystem contract must identify the reset domain, all affected requesters/functions, collateral effects, and the evidence required to establish that transactions and DMA have stopped. Resetting one function must not be assumed to isolate or quiesce other members of its IOMMU group.

If the platform cannot prove requester isolation, reset completion, or DMA quiescence, affected resources and memory remain quarantined and are not reassigned. Device Management and Service Supervisor may coordinate policy but cannot clear quarantine.

## Rationale

The hardware's actual requester and isolation topology, not a software naming convention, defines the safe DMA boundary. This conservative rule prevents a function-level software abstraction from overstating hardware isolation and keeps reclamation tied to evidence.

## Rejected alternatives

- Per-function isolation as a universal rule: rejected because requester aliases and shared groups can make it false.
- Whole-device or whole-bus isolation as a universal rule: rejected because it may be unnecessarily restrictive where hardware proves narrower isolation.
- Allowing uncontained DMA when no IOMMU exists: rejected because it violates the existing untrusted-DMA safety boundary.
