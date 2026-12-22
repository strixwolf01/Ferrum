# AC-11 Revocation Ordering Alignment Review 09

**Status:** Documentation consistency review complete; no implementation authorization.  
**Reviewed:** AC-11 Section 8 and Section 13 against ADR-35–ADR-37, AC-03, AC-05, AC-06, and AC-12.

## 1. Finding

The prior AC-11 removal sequence placed grant revocation/unmapping after reference draining and grouped revocation with reclamation. That wording was too coarse after ADR-37 established two distinct phases:

1. Kernel authority closure, which prevents subsequent mediated uses from succeeding;
2. withdrawal of every direct-access path established by the grant, followed by resource-specific quiescence proof.

The old ordering could be read as delaying authority closure until after device activity had drained, or as treating logical revocation and direct-path withdrawal as one event. Both interpretations would conflict with ADR-37 and AC-12.

## 2. Correction applied

AC-11 Section 8 now states a dependency framework that:

- closes new binding/grant admission when a device is being removed;
- initiates authority closure for every affected grant before quiescence;
- coordinates request stop and device-specific stop/drain/reset;
- withdraws direct-access paths with required architecture ordering and invalidation;
- obtains applicable interrupt, device, IOMMU, and IOTLB completion evidence;
- reconciles CPU, interrupt, request, and device references under AC-03/AC-05;
- declares QuiescenceEstablished only after every applicable resource-specific proof obligation is satisfied;
- marks the grant Released and permits dependent reclamation only after that proof;
- retains uncertain state as Quarantined.

The section explicitly remains a dependency framework rather than a universal register-level sequence. Device/platform contracts must justify device-specific ordering and identify authoritative evidence.

## 3. Remaining AC-11 open details

The stale open-question list was also narrowed. Grant representation, default delegation behavior, authority-closure semantics, and the common quiescence proof obligation are established by ADR-36/ADR-37 and AC-12. AC-11 retains only the concrete refinements that remain open, including device identity/generation, descriptor schema, bus/hotplug details, resource-specific rights exceptions, API/ABI representation, MMIO/port-I/O, interrupt delivery, DMA/IOMMU, reset, and per-device-family behavior.

## 4. Result

No new architecture decision was introduced. The change restores consistency between AC-11 and AC-12 while preserving AC-03/AC-05/AC-06 ownership and safety invariants.

AC-11 and AC-12 remain Proposed and unfrozen. This review does not authorize implementation, hardware enablement, or ABI stabilization.
