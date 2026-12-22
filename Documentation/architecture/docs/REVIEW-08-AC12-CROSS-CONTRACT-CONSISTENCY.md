# AC-12 Cross-contract Consistency Review 08

**Status:** Documentation review complete; no implementation authorization.  
**Reviewed baseline:** ADR-01–ADR-37, AC-01, AC-03, AC-05, AC-06, AC-07, AC-11, and proposed AC-12.  
**Scope:** Grant representation, authority closure, direct-access withdrawal, quiescence proof, lifecycle ownership, and cross-contract precedence.

## 1. Executive result

No fundamental architectural contradiction was identified between AC-12 and the reviewed accepted decisions/contracts. The review confirms that AC-12 is a lifecycle companion contract and does not replace the authority, memory, I/O request, interrupt, or Userspace ABI responsibilities of its companion contracts.

ADR-36 and ADR-37 now resolve the three generic architecture questions previously held open for AC-12:

- Grant representation is a resource-scoped Capability associated with a distinct resource-owned lifecycle record. Only the Capability carries authority.
- Revocation separates Kernel authority closure from withdrawal of every direct-access path established by the grant.
- Quiescence uses a common proof obligation with resource-specific evidence; the resource-owning Kernel subsystem makes the final determination, and unknown evidence means Quarantined.

AC-12 remains Proposed and is not frozen. This review does not authorize implementation, hardware enablement, or ABI stabilization.

## 2. Cross-contract findings

### REVIEW-08-01 — AC-01 and AC-07 authority semantics

**Result: Consistent.** Capability remains the sole authority-bearing representation. Resource identity, Handle, lifecycle record, binding, and ownership remain distinct from authority. A restarted or replacement execution identity receives no implicit inheritance. The lifecycle record cannot be used as an alternate authorization path.

### REVIEW-08-02 — AC-03 memory and mapping lifetime

**Result: Consistent, with explicit dependency.** AC-12 does not free frames, mappings, pins, or DMA backing memory. AC-03 remains authoritative for CPU mappings, frame lifetime, pinning, and translation invalidation. IOMMU/IOTLB and device-side references must also be resolved where applicable. Revocation or driver exit alone never permits memory reuse.

### REVIEW-08-03 — AC-05 request and Driver Framework lifecycle

**Result: Consistent.** AC-05 owns request identity, submission, cancellation, terminal results, and buffer obligations. An I/O terminal result or cancellation acknowledgement does not prove device quiescence. The Driver Framework coordinates common lifecycle; Device Subsystems retain device-specific stop/drain/reset semantics.

### REVIEW-08-04 — AC-06 interrupt and execution constraints

**Result: Consistent.** AC-12 does not redefine vector allocation, dispatch, scheduler behavior, or hard-IRQ rules. Interrupt-source authority and delivery remain Kernel-controlled. Interrupt masking/drain and in-flight delivery evidence are included in resource-specific quiescence obligations; blocking or unbounded teardown work must not be moved into hard-IRQ context.

### REVIEW-08-05 — AC-11 discovery and hardware-access boundary

**Result: Consistent.** AC-11 remains responsible for validated discovery facts, device/resource identity and generation, hardware-access boundaries, interrupt authority, and DMA/IOMMU boundaries. Discovery and binding do not confer authority. AC-12 defines grant lifecycle semantics without choosing bus protocols, descriptor encodings, public APIs, or device-family protocols.

### REVIEW-08-06 — ADR-32 through ADR-37 responsibility and authority boundaries

**Result: Consistent.** ADR-32/33 preserve Kernel mechanism versus Userspace policy and enumeration versus binding. ADR-34 preserves User-mode Driver by default. ADR-35 establishes Kernel-authorized controlled direct access. ADR-36 assigns authority to the Capability and lifecycle state to the resource-owned record. ADR-37 distinguishes authority closure from direct-path withdrawal and requires resource-specific quiescence evidence. No global Grant Manager or mandatory global Resource Registry is introduced.

## 3. Clarifications applied during this review

The following documentation references were aligned with ADR-36/ADR-37:

- AC-11 architecture header and scope text now acknowledge the accepted grant representation, revocation, and quiescence boundaries.
- AC-05 now distinguishes the accepted Capability-plus-lifecycle-record representation from still-open device/platform mechanisms.
- Hybrid Subsystem Map now reflects ADR-36/ADR-37 and no longer describes generic grant representation or generic revocation/quiescence obligations as unresolved.
- Architecture Decision Register's open-question list now retains only resource-specific policy exceptions and concrete platform/device mechanisms, not questions already resolved by ADR-36/ADR-37.
- Contract index non-goals now distinguish accepted architecture-level boundaries from still-open detailed interfaces and mechanisms.

## 4. Remaining work — intentionally not generic AC-12 architecture questions

The following remain for narrower contracts, platform design, and hardware validation:

- device/resource identity and generation details under AC-11;
- exact MMIO mapping withdrawal, cacheability, ordering, and port-I/O policy;
- concrete single-core assumptions and later SMP cross-CPU synchronization/TLB shootdown completion;
- interrupt-controller/device-specific masking, pending/in-flight drain, and acknowledgement;
- DMA stop, IOMMU unmapping, IOTLB completion, and device transaction drain;
- device-family-specific stop/reset/recovery sequences and authoritative hardware evidence;
- any justified resource-specific exception to AC-12's default delegation policy;
- concrete internal data structures, APIs, timeouts, and diagnostic encodings.

These are scoped refinements, not additional generic AC-12 questions. They must preserve ADR-36/ADR-37 and the applicable frozen contracts. Where they alter trust boundaries, authority semantics, ownership, or a costly-to-reverse architectural commitment, they require a separate ADR.

## 5. Status

- ADR-36 and ADR-37 are Accepted.
- AC-11 and AC-12 remain Proposed and unfrozen.
- AC-05 remains Proposed.
- AC-03 and AC-06 remain frozen only within their recorded first-slice scope.
- AC-07 remains partially frozen within its recorded scope.
- No implementation, hardware enablement, ABI freeze, or WP-13 start is authorized by this review.
