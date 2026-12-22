# Review 11 — Hybrid Architecture Open-Topics Closure Review

**Status:** Independent documentation consistency review of the proposed default-resolution package; owner approval pending for the explicitly listed security-sensitive decisions.  
**Scope:** Hybrid Subsystem Map Sections 2–4; ADR-05/06/13/16/23/32–38; AC-03/05/06/07/11/12; Hybrid Roadmap and POST-13-A guardrails.  
**Implementation effect:** None. No implementation, ABI freeze, hardware enablement, WP-13, or POST-13-A authorization.

## 1. Executive result

The remaining Hybrid topics have been inventoried and divided into:
- **resolved at proposed-default level:** enough architecture direction exists to prevent subsystem boundary drift;
- **intentionally deferred to a narrower contract:** exact protocol, representation, or hardware behavior depends on a concrete consumer/platform;
- **owner decision required:** the choice changes a security/trust boundary or a long-lived multi-party authority model.

No new ADR is declared accepted by this review. The proposed defaults are recorded in [HYBRID-DEFAULT-DESIGN-RESOLUTIONS.md](HYBRID-DEFAULT-DESIGN-RESOLUTIONS.md), with the corresponding AC-11/AC-12 and subsystem-map cross-references.

## 2. Inventory and disposition

| Topic | Disposition | Result |
|---|---|---|
| I/O Manager shape | Proposed default complete; concrete representation deferred | AC-05 remains the semantic request contract; no universal request struct or universal broker is mandated. |
| Platform and bus enumeration | Proposed default complete | Platform context plus bus-specific Kernel enumerators; no global enumerator/registry. |
| Device identity and generation | Accepted | ADR-38 defines owner scope, generation protection, independent resource identity, immutable snapshots, and revision-gap resync. |
| Hotplug/event delivery | Proposed default complete | Bounded producer notifications are hints; revision gaps and restarts force authoritative snapshot resync. |
| Device Management | Proposed default complete except grant requester | Userspace matching/desired binding policy; Driver Framework binding mechanics; Kernel independently authorizes grants. |
| Binding lifecycle/cardinality | Proposed default; sharing policy needs owner review | Semantic state flow defined; one exclusive active binding per assignable function by default; shared binding requires explicit class contract. |
| Grant representation/lifecycle | Accepted architecture + proposed contract | ADR-36/37 and AC-12 distinguish Capability authority, resource-owned lifecycle record, authority closure, access-path withdrawal, and quiescence. |
| Grant requester/delegation | Owner decision required | Authenticated requester, exact subject and target, independent Kernel authorization are mandatory; principal and delegation Capability remain open. |
| Service Supervisor | Proposed default complete | Userspace health/recovery coordinator only; no resource ownership, grant inheritance, or authority to declare quiescence. |
| Driver placement | Accepted default | User-mode by default under ADR-34; kernel-mode exception requires written technical justification and explicit review. |
| Driver trust/loading/signing | Owner decision required | Provenance, signing, Secure Boot, revocation, and formal kernel-mode admission authority remain open. |
| MMIO | Proposed default complete at architecture level | Controlled Kernel-authorized mapping preferred where safe; exact memory attributes, ordering, page-granularity, and withdrawal are platform/device contracts. |
| x86 port I/O | Proposed default complete | Kernel-mediated per operation; direct Userspace delegation requires separate x86 contract and review. |
| Interrupt delivery | Proposed default complete at architecture level | Kernel owns source and hard-IRQ mechanics; user-mode driver receives bounded deferred/coalescible event notification; exact ack/controller protocol remains open. |
| DMA/IOMMU | Conservative default accepted by existing ADR/contract; platform details deferred | Deny untrusted DMA without verified isolation; exact requester grouping, domain, IOTLB, cache, reset, and drain behavior remain platform-specific. |
| Storage/filesystem | Proposed service decomposition | Userspace Storage Management policy; device/block request below; filesystem owns namespace and filesystem cache policy. |
| Networking | Proposed service decomposition | Userspace-first protocol stack; explicit packet/buffer ownership; socket/API and zero-copy details deferred. |
| Graphics/input/audio | Responsibility direction established | Userspace policy/services; device access below; GPU validation and device-specific APIs remain separate contracts. |
| Diagnostic shell | Deferred by explicit roadmap | POST-13-A only, after WP-13; no design or implementation authorization here. |

## 3. Consistency findings

### REVIEW-11-01 — No global registry or universal object reintroduced

The proposal preserves ADR-05/18/23/24 and ADR-38. Discovery remains producer-owned; Resource Identity and lifecycle remain with the resource-owning subsystem. The Device Management service consumes snapshots but does not become a Kernel registry or authority source.

### REVIEW-11-02 — Mechanism and policy boundaries remain intact

Platform/bus enumeration, interrupt mechanics, memory mapping, Capability enforcement, and hardware safety remain Kernel mechanisms. Driver matching, binding policy, service recovery policy, filesystem/network/graphics/audio policy remain Userspace responsibilities according to ADR-03/16/32/33.

### REVIEW-11-03 — Binding is not authority

The proposed binding lifecycle has a distinct GrantPending stage. Active binding requires committed Kernel grants. Matching, launch, registration, and Userspace approval never confer authority. The exact grant requester remains open rather than being silently assigned a new delegation right.

### REVIEW-11-04 — Supervisor restart does not violate ownership or lifecycle rules

The Supervisor does not own supervised resources. Restart creates a new execution identity and no Capability inheritance. Hardware resources remain subject to ADR-13/36/37 and AC-12 quiescence; driver exit or health timeout is not quiescence evidence.

### REVIEW-11-05 — Interrupt and DMA safety are preserved

The proposal keeps hard-IRQ work bounded and non-blocking under AC-06. User-mode notifications are deferred and advisory. DMA is a separate authority and remains denied without verified IOMMU/equivalent containment; memory is retained until device and translation invalidation evidence is complete under AC-03/11/12.

### REVIEW-11-06 — No premature ABI or hardware protocol freeze

The proposal defines semantic defaults only. It does not choose syscall numbers, IPC schemas, descriptor serialization, MMIO attributes, interrupt-controller protocols, DMA APIs, or device-family implementations. AC-05/11/12 remain Proposed and AC-07 retains only its previously scoped partial freeze.

## 4. Owner decisions retained

Only the following topics are escalated because they affect trust, authority, or broad compatibility:

1. Who may request a hardware grant for a distinct driver Execution Domain, and what explicit delegation Capability is required?
2. What is the driver trust chain: package provenance/signing, loading, Secure Boot integration, revocation, and formal kernel-mode exception approval?
3. Under what conditions may multiple independent drivers or clients share one assignable device function?
4. What is the accepted IOMMU isolation unit and recovery/reset policy on supported hardware?

Exact bus, interrupt, MMIO, DMA, and IPC mechanics remain contract-level work and should be decided with actual platform/device consumers. They do not require a premature generic architecture choice.

## 5. Guardrails and status

- ADR-01–ADR-38 remain the accepted decision baseline; this review adds no ADR.
- AC-03 and AC-06 retain only their existing frozen scopes.
- AC-05, AC-11, and AC-12 remain Proposed; AC-07 remains partially frozen within its recorded scope.
- WP-13 remains deferred and unauthorized.
- POST-13-A remains future-only after WP-13.
- No code, tests, drivers, hardware enablement, or ABI were changed or authorized.

**Conclusion:** At the architecture-documentation level, the remaining Hybrid topics now have coherent proposed defaults and an explicit short list of owner-sensitive decisions. The design is internally consistent with the accepted ownership, capability, lifecycle, and Kernel/Userspace boundaries. Implementation readiness is not claimed.
