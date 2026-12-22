# AC-11 — Hardware Access and Device Discovery

**Status:** Proposed technical contract; not frozen and not an implementation specification.  
**Architecture:** ADR-23, ADR-32 through ADR-42; companion to AC-05, AC-06, and proposed AC-12.  
**Owners:** Platform Layer for enumeration mechanisms; Kernel security/authority mechanisms for grants and enforcement; Userspace Device Management for matching and binding policy; Device Subsystems and Driver Framework for device-specific operation and grant consumption.

## 1. Purpose and scope

This contract defines the proposed trust and responsibility boundary between hardware discovery, Userspace driver selection, and privileged hardware access.

It covers:
- validated discovery facts and device/resource descriptions;
- separation of discovery, identity, matching, binding, and authority;
- explicit Kernel-authorized hardware-access grants;
- controlled direct access where a grant makes it safe and appropriate;
- interrupt and DMA authority boundaries;
- removal, revocation, quiescence, and uncertain-state handling.

It does not select exact bus protocols, Rust APIs, syscall numbers, descriptor layouts, MMIO mapping attributes, port-I/O policy, interrupt delivery mechanism, IOMMU implementation, or device-family placement. ADR-36 establishes the Capability-backed grant representation boundary; ADR-37 establishes the direct-access revocation and resource-specific quiescence proof obligations. Grant lifecycle semantics are elaborated by [AC-12 — Hardware Resource Grant Lifecycle](12-hardware-resource-grant-lifecycle.md). Concrete resource mechanisms still require narrower contracts and platform validation.

## 2. Responsibility model

### 2.1 Kernel Platform Layer and bus enumerators

Kernel platform/bus mechanisms perform the privileged or platform-specific work required to discover hardware safely. They validate the facts they publish, including applicable address/range arithmetic, topology relationships, and resource descriptions.

Enumeration produces discovery information only. It MUST NOT implicitly create a driver binding, Capability, resource grant, interrupt authority, DMA authority, or bus-mastering permission.

### 2.2 Userspace Device Management

Device Management owns matching and policy:
- evaluate validated discovery descriptions;
- select a compatible driver service;
- coordinate binding and unbinding with the Driver Framework and Device Subsystem;
- request the resource grants required for a proposed binding;
- coordinate policy-driven recovery and replacement.

Device Management does not gain privileged hardware access by receiving a discovery description. It cannot independently authorize grants or bypass Kernel validation.

### 2.3 Kernel authority enforcement

The Kernel is the authoritative reference monitor for privileged hardware access. It validates the requesting execution context, target resource identity, requested rights and scope, and applicable platform safety conditions before creating or changing a grant.

The Kernel owns enforcement and safety invariants, not necessarily every individual device operation. Once a bounded grant has been established, a driver MAY perform permitted operations directly within that grant where the hardware and platform contract allow it.

### 2.4 Driver and Device Subsystem

The Device Subsystem owns device-family semantics and policy. The Driver executes assigned operations using only its current grants. User-mode execution is the default under ADR-34; kernel-mode execution requires a documented technical justification and explicit review.

## 3. Discovery description and identity

A discovery description is an immutable, versioned snapshot of observed hardware facts for one Device Instance. It is descriptive, not an authority-bearing object.

#### 3.1 Device identity ownership

Device identity is owned and issued by the Kernel subsystem or bus/platform enumerator responsible for discovering that Device Instance. The identity is scoped to that producer; no mandatory global Device Registry, universal Device Object, or global identity allocator is introduced.

A Device Identity reference MUST unambiguously identify its issuing owner scope and its owner-local identity. A Device Instance reference additionally carries a generation that distinguishes one incarnation from a later incarnation at a reused locator or owner-local slot. The exact encoding and widths remain open.

The following concepts MUST remain distinct:
- **Device Locator:** a bus- or topology-specific location used to find hardware; it is not, by itself, a Device Identity.
- **Device Identity:** the owner-scoped identity assigned to a discovered Device Instance.
- **Device Generation:** the incarnation discriminator for that identity.
- **Resource Identity:** an independently owned identity for a specific resource, issued and managed by the subsystem responsible for that resource.

A Device Identity MUST NOT be treated as the identity of every resource associated with the Device. MMIO, interrupt, DMA, and other resources retain their own subsystem-owned identities and lifecycle. Associations from a Device Instance to its resources are descriptive relationships, not ownership transfer or authority.

#### 3.2 Generation and stale-reference protection

A new incarnation MUST receive a generation distinct from every prior incarnation represented by the same owner-local identity. Generation values MUST NOT wrap or be reused in a way that can make an old reference valid again; if safe advancement cannot be established, the affected identity slot or identity namespace must be retired rather than reused.

Removal invalidates the removed Device Instance reference for new authorization. Rediscovery at the same locator does not revive the old generation. Any grant request or later authority validation MUST be checked against the current owner, identity, generation, resource identity, and lifecycle state under the applicable Kernel authority contract.

A stale descriptor, Handle, locator, or Userspace record MUST NOT be sufficient to obtain or retain authority over a replacement Device Instance.

#### 3.3 Discovery descriptor and trust classification

A descriptor MUST identify its schema version, producer/owner scope, Device Identity and generation, snapshot revision, lifecycle state, topology relationships, available identification facts, and validated resource descriptions as applicable. It MAY carry vendor/device/class identifiers and other source-reported properties when available.

The descriptor MUST distinguish:
- **Kernel-validated facts:** facts checked by the responsible Kernel discovery mechanism, including applicable topology consistency, bounds, range arithmetic, and resource constraints.
- **Untrusted or advisory source claims:** values reported by firmware, a bus, or the Device itself that have not been independently established as safety guarantees.

Successful parsing or safe reading of a source claim does not make the claim trustworthy. Vendor identifiers, class codes, firmware properties, and reported capabilities MUST NOT be treated as proof of device behavior or authorization.

The generic Userspace discovery view SHOULD omit raw physical addresses and platform-private details unless a separate reviewed contract establishes a concrete need and safe exposure policy. Device Management should receive the validated identification, resource type, size/constraints, and other matching facts it needs; access still requires explicit Kernel authorization.

#### 3.4 Snapshot and change-notification semantics

Published discovery descriptors MUST be immutable snapshots. A material change produces a new snapshot/revision rather than mutating a descriptor already observed by a consumer.

Snapshot revision and Device Generation serve different purposes:
- **Device Generation** distinguishes Device Instance incarnations and prevents stale-reference reuse.
- **Producer Snapshot Revision** orders a producer's discovery-state publications and allows a consumer to detect missed or out-of-order change notifications.

A producer MUST provide a way for an authorized consumer to obtain a current snapshot. If a consumer detects a revision gap, stale ordering, or otherwise uncertain event history, it MUST resynchronize from a current snapshot rather than infer the missing state. The exact transport, event format, revision width, and snapshot-query interface remain open.

The discovery representation MUST remain versioned, but this decision does not freeze a serialization format, ABI, in-memory layout, or compatibility policy beyond the semantic requirements above.

A discovery descriptor is never a Capability, grant, proof of binding, or proof that a hardware operation is safe. Discovery, matching, binding, and authorization remain separate as defined in Section 4.

## 4. Discovery, matching, binding, and authority are separate

The proposed lifecycle separates these events:

1. **Discover:** Kernel platform/bus mechanisms publish a validated description.
2. **Match:** Userspace Device Management selects a candidate driver according to policy.
3. **Prepare binding:** Driver Framework and Device Subsystem validate compatibility and required contract features.
4. **Request grants:** an authorized requester asks the Kernel for the minimum required hardware/resource authority.
5. **Authorize:** Kernel validates identity, rights, scope, platform constraints, and current device state; it may deny or narrow the request.
6. **Activate binding:** the driver begins device operations only after required grants and lifecycle state are established.
7. **Unbind/revoke:** new work is stopped, grants are revoked or constrained, and affected activity is brought to a proven-safe state before resources are reclaimed.

A binding is a coordination/lifecycle relationship, not an authority token. A successful match or binding MUST NOT be interpreted as implicit permission to access every resource associated with the device.

## 5. Hardware-access grants

A hardware-access grant is an explicit Kernel-authorized delegation of narrowly scoped authority to a specific execution context for a specific device instance or resource.

The eventual grant contract SHOULD make the following dimensions explicit:
- subject: the Execution Domain or other precisely defined execution identity receiving authority;
- target: device instance and resource identity, including generation protection;
- rights: the operations permitted (not merely possession of a resource handle);
- scope: address/range, function, queue, interrupt source, or other resource-specific boundary;
- constraints: access width/alignment, direction, mode, or other hardware-specific limits where required;
- lifetime: activation, expiry or revocation conditions, and relationship to binding/device lifecycle;
- derivation/delegation: whether any further delegation is allowed (default should be no implicit delegation);
- audit/diagnostic identity sufficient to report denial and revocation without exposing sensitive payloads.

A grant MUST be least-privilege and bounded. It MUST NOT be inferred from discovery, driver registration, matching, binding, a raw identifier, or a Handle alone. A Handle locates an object; the grant/Capability authorizes specified operations.

### 5.1 Controlled direct access

ADR-35 permits controlled direct access after Kernel authorization. For example, the Kernel may map a validated MMIO range into a driver’s address space under a bounded grant. Repeated permitted register accesses may then occur directly without a syscall for each access.

Such a mapping is not unrestricted device ownership. The Kernel must constrain the mapped range and applicable permissions, prevent access outside the grant, and retain a sound revocation and teardown model. Exact mapping attributes, cacheability, ordering, access widths, and architecture-specific behavior remain open.

This contract does not decide whether port I/O is mediated per operation or delegated through a constrained mechanism. That choice requires an x86_64-specific contract and safety review.

## 6. Interrupt authority

Interrupt vector allocation, physical interrupt-source ownership/routing, and delivery to a driver are distinct concerns.

A driver MUST NOT gain control of an interrupt source merely by knowing a vector number or receiving a discovery description. The Kernel retains authority over source configuration, routing, masking/disable, and delivery eligibility.

The eventual contract must define:
- how a device interrupt source is assigned to a driver/device instance;
- how interrupt delivery is represented and authorized;
- how event coalescing, acknowledgement, masking, and storm containment work;
- how driver crash, unbind, device removal, and grant revocation prevent stale delivery;
- what quiescence proof is required before source resources are reused.

The exact user-mode delivery mechanism and acknowledgement protocol remain open. Hard interrupt handling remains bounded and non-blocking under AC-06.

## 7. DMA and bus-mastering authority

DMA is a separate and higher-risk authority than ordinary CPU register access.

A driver MUST NOT enable bus mastering or cause a device to access arbitrary physical memory merely because it is bound or has an MMIO grant. DMA requires an explicit Kernel-authorized grant covering the device/function, permitted memory ranges, direction, lifetime, and teardown behavior.

Untrusted DMA MUST be contained by an IOMMU or equivalent platform isolation before it is enabled. If the required isolation is unavailable or cannot be verified, the Kernel MUST deny untrusted DMA/bus-mastering authority.

The eventual DMA contract must define:
- device/function identity and isolation domain;
- buffer pinning and mapping lifetime;
- direction and range restrictions;
- mapping invalidation and IOTLB completion;
- device quiescence and in-flight transaction handling;
- timeout, reset, and uncertain-state quarantine behavior.

No memory or mapping may be reclaimed while a device may still access it. Unknown DMA state means retain/quarantine, consistent with AC-03 and AC-05.

## 8. Removal, unbind, revocation, and quiescence

Device removal, driver failure, unbind, and grant revocation are related but distinct events. None alone proves that hardware has stopped accessing memory or generating interrupts.

The lifecycle must preserve the two-part revocation boundary in ADR-37 and AC-12:

1. mark the device instance as removing/unavailable and close admission for new bindings and grants;
2. initiate authority closure for each affected grant so new mediated uses fail; retain the grant and target identities;
3. stop new requests and work submission, and coordinate with Device Management, the Driver Framework, Device Subsystem, and affected clients;
4. perform the resource-specific stop/drain/reset actions in the order required by the device/platform contract;
5. withdraw every direct-access path established by affected grants, including applicable mappings and hardware-facing permissions, with required architecture ordering and invalidation;
6. disable/mask applicable interrupt sources and stop DMA/bus mastering; obtain the relevant interrupt, device, IOMMU, and IOTLB completion evidence;
7. drain in-flight CPU, interrupt, request, and device references and reconcile AC-03/AC-05 obligations;
8. declare QuiescenceEstablished only when every applicable resource-specific proof obligation is satisfied; then mark the grant Released and permit dependent reclamation under its owning contract;
9. quarantine any grant or resource whose access-path withdrawal, quiescence, or reclamation state remains uncertain.

This is a dependency framework, not a universal hardware sequence. Device/platform contracts may need to order command-stop, interrupt masking, DMA shutdown, reset, mapping withdrawal, and IOMMU teardown differently. They MUST justify that ordering and identify authoritative completion evidence. Authority closure MUST NOT be postponed until after quiescence, and a metadata-only Revoked state MUST NOT be treated as proof that direct access has been withdrawn.

A driver crash MUST NOT be treated as proof that hardware activity stopped. A timeout MUST NOT silently convert an uncertain grant or resource into a released or reclaimed one.

## 9. Failure and denial behavior

The Kernel may deny or narrow a grant because of stale device identity, unsupported rights, invalid ranges, missing isolation, conflicting ownership, unavailable resources, or unsafe device state.

Denial MUST leave the caller without the requested authority. Partial grant creation must either be rolled back safely or retained in an explicit recoverable/quarantined state; it must never leave untracked active mappings or device authority.

If revocation or teardown cannot prove quiescence, the Kernel and owning subsystem MUST preserve the affected identity and resources in a state that prevents reuse. Device Management may select a recovery policy, but it cannot override Kernel safety invariants.

## 10. Proposed invariants

- **HW-001:** Discovery descriptions contain validated facts but grant no hardware authority.
- **HW-002:** Device discovery, driver matching, binding, and authority grant are distinct lifecycle events.
- **HW-003:** The Kernel is the authoritative reference monitor for privileged hardware access.
- **HW-004:** Every hardware-access grant is explicit, bounded, least-privilege, and bound to a current device/resource identity.
- **HW-005:** Controlled direct access is permitted only within a Kernel-authorized grant; per-operation Kernel mediation is not universally required.
- **HW-006:** Interrupt-source authority and delivery are explicit; a vector number alone is not authority.
- **HW-007:** DMA/bus-mastering authority is explicit and isolated; untrusted DMA is denied without verified IOMMU or equivalent containment.
- **HW-008:** Revocation and teardown do not permit resource reuse until relevant CPU, interrupt, and device/DMA quiescence is established.
- **HW-009:** Stale device generations cannot obtain or retain authority over a replacement instance.
- **HW-010:** Unknown hardware or reclamation state causes denial and/or quarantine, never optimistic reuse.
- **HW-011:** Device Identity is owner-scoped; Device Generation distinguishes incarnations and MUST NOT be reused or wrapped into validity.
- **HW-012:** Device Locator, Device Identity, Device Generation, Resource Identity, Handle, Capability, and Ownership remain distinct concepts.
- **HW-013:** Discovery descriptors are immutable, versioned snapshots that distinguish Kernel-validated facts from untrusted source claims and grant no authority.
- **HW-014:** Producer Snapshot Revision detects discovery-publication gaps and is distinct from Device Generation; uncertain event history requires snapshot resynchronization.
- **HW-015:** Resource identities remain owned by their respective resource-owning subsystems; Device-to-resource associations do not transfer ownership or authority.

## 11. Required verification themes

When implementation is separately authorized, tests should cover at minimum:
- discovery descriptor malformed-range and invalid-topology rejection;
- owner-scope separation prevents ambiguous Device Identity references across producers;
- removal and rediscovery at the same locator cannot make an old generation valid again;
- generation exhaustion or unsafe advancement retires the affected identity rather than wrapping into reuse;
- published descriptors are immutable, and material changes produce new revisions;
- a consumer detects a missing/out-of-order producer revision and resynchronizes from a current snapshot;
- untrusted source claims cannot be promoted into Kernel-validated safety facts;
- discovery/matching/binding without a grant cannot access hardware;
- stale device generation cannot obtain a grant after removal/replacement;
- grant scope and rights prevent access outside the assigned resource;
- direct MMIO mapping cannot exceed its authorized range (where implemented);
- grant revocation prevents new operations and safely handles in-flight activity;
- interrupt delivery is denied without source authority and stops safely on unbind/removal;
- untrusted DMA is denied without verified isolation;
- IOMMU teardown or device-quiescence timeout retains/quarantines affected memory;
- driver crash does not imply DMA quiescence;
- partial grant setup failure leaves no untracked authority or reusable live mapping.

These are verification requirements for a future implementation, not evidence that the mechanisms currently exist.

## 12. Cross-contract compatibility and precedence

AC-11 is a proposed hardware-specific contract and MUST be read together with the existing contracts. It does not replace or silently amend their frozen scope.

### 12.1 AC-03 — Physical and Virtual Memory

AC-03 remains authoritative for physical-frame ownership, Address Space mappings, pinning, CPU translation invalidation, DMA-related memory lifetime, and reclamation. AC-11 does not introduce a second memory ownership model or a separate allocator. A direct MMIO mapping, where supported, must be created and removed through the VMM mapping/permission machinery and its architecture-required invalidation rules. A DMA buffer remains subject to AC-03 pin/reference and reclamation invariants; an IOMMU mapping is an additional device-side reference, not a substitute for CPU-side lifetime tracking. No backing frame may be reused until CPU mappings and pins, device/DMA mappings, in-flight device references, and required TLB/IOTLB invalidations are all resolved. Unknown state retains/quarantines the resource under AC-03.

### 12.2 AC-06 — Boot, Platform, Interrupts and Scheduler

AC-06 remains authoritative for Architecture/Platform/HAL boundaries, interrupt-vector allocation and dispatch mechanics, hard-interrupt constraints, and scheduler behavior. AC-11 addresses the device-specific authority relationship: a vector number is not authority over a physical interrupt source. Source assignment/routing and delivery eligibility require Kernel-controlled coordination with Platform, Interrupt Core, and the owning Device Subsystem. User-mode notification and device-specific acknowledgement must not move blocking or unbounded work into hard interrupt context. AC-11 does not redefine vector allocation, interrupt entry, or hard-IRQ execution rules.

### 12.3 AC-07 — Userspace Services, ABI, Security and Recovery

AC-07 remains authoritative for syscall entry/return, fault-contained user-copy, ABI layering, Capability enforcement at sensitive effects, and service/driver recovery principles. AC-11 does not add syscall numbers, freeze a public ABI, or permit asynchronous retention of raw user pointers. A userspace authorization decision, manifest, discovery descriptor, driver registration, or binding state is not a Kernel grant. Driver restart creates a new execution instance and does not inherit the previous instance's grants; recovery must reacquire authority through the Kernel's validated path.

### 12.4 AC-05 — I/O and Driver Framework

AC-05 remains authoritative for generic request identity, Accept/terminal-result semantics, buffer lifetime, cancellation races, and the common Driver Framework lifecycle. AC-11 adds hardware-specific requirements for the resource grants used by those requests. A cancellation request or terminal software request result does not by itself prove that a device stopped DMA or that an interrupt source is quiescent. Device/driver removal must satisfy both AC-05 request obligations and AC-03/AC-06/AC-11 hardware and memory quiescence conditions before resources are reclaimed.

### 12.5 Conflict resolution

If a future device-specific proposal appears to conflict with a frozen AC-03, AC-06, or scoped AC-07 invariant, the frozen invariant takes precedence until an explicit contract-change review approves a scoped amendment. AC-11 cannot weaken those invariants by implication. AC-05 and AC-11 remain proposed and must be kept mutually consistent as they mature.

## 13. Decisions and contracts intentionally left open

ADR-36 and ADR-37, elaborated by AC-12, establish the architecture-level grant representation, delegation default, revocation boundary, and common quiescence proof obligation. The following details remain open:

- exact owner-scope and local-identity encoding, generation width/encoding, and resource-specific identity formats;
- discovery descriptor field schema, serialization, compatibility policy, and Userspace delivery channel (the semantic trust, snapshot, and revision requirements are established above);
- exact bus enumeration ownership split between Platform Layer and bus-specific Kernel mechanisms;
- hotplug notification transport, event payload format, and detailed event ordering (snapshot revision and resynchronization semantics are established above);
- resource-specific Capability rights taxonomy and any justified delegation/expiry exception to AC-12 defaults;
- concrete grant/revocation API and internal binding/record representation, without changing the accepted Capability-plus-lifecycle-record boundary;
- exact MMIO mapping API, page granularity, cacheability, memory type, ordering, and register access rules;
- whether/how x86 port I/O can be delegated safely;
- interrupt-source assignment, user-mode notification, acknowledgement, masking, and storm policy;
- DMA buffer API, IOMMU domain ownership, IOTLB synchronization, reset, and resource-specific quiescence evidence;
- device reset authority and recovery-state ownership;
- per-device-family exceptions and measured performance thresholds.

These details require narrower device/platform contracts and, where they change an accepted trust or authority boundary, explicit architecture review before implementation. This document does not authorize implementation, freeze AC-05, or change the current first-slice scope.


## 14. Proposed default resolutions for discovery and hardware-control integration

The following defaults close recurring architecture-level gaps without selecting bus-specific protocols, public APIs, or hardware register semantics. They are proposed directions for review, not accepted ADRs or frozen contract text. A narrower platform/device contract may refine them only while preserving Sections 1–13 and the accepted ADRs.

### 14.1 Enumeration ownership and publication

- The Platform Layer owns firmware-derived platform topology and platform-wide discovery facts. A bus-specific Kernel enumerator owns discovery of instances on that bus and the owner scope for the Device Identities it issues.
- Platform discovery and bus enumeration are cooperating producers, not a single universal enumerator. The Platform Layer supplies validated platform context; a bus enumerator interprets its own bus topology and publishes its own Device Instances.
- Firmware tables and device-reported values are inputs, not authority. Each producer validates structural bounds, arithmetic, topology relationships, and resource constraints before publishing facts as Kernel-validated.
- Enumeration is idempotent with respect to a currently observed instance. A locator is only a discovery key within its bus/topology context; it is never promoted into a cross-subsystem identity.
- Device-to-resource associations are published as references to independently owned resources. The enumerator does not acquire lifecycle ownership of PMM, VMM, Interrupt Core, or DMA resources merely by discovering or describing them.
- No global enumeration lock, registry, or universal Device Object is required. Cross-producer topology references must identify their owner scope and generation.

### 14.2 Hotplug and discovery change delivery

The default model is a producer-owned snapshot plus a bounded change-notification stream:

1. Each discovery producer exposes an authorized way to obtain its current immutable snapshot and a bounded way to subscribe to change notifications.
2. A notification identifies the producer instance and the revision at which the change became visible. It is a change hint, not an authority token and not a complete replacement for the snapshot.
3. Notifications may be coalesced. The consumer must query the current snapshot when it needs authoritative state.
4. The producer's revision is monotonic within one producer incarnation. If the producer restarts and its revision sequence is reinitialized, the new producer incarnation must be distinguishable from the previous one.
5. The subscription/snapshot handshake must provide a revision watermark so that a consumer cannot silently miss a change between taking its initial snapshot and subscribing.
6. Queues are bounded. Overflow, revision gaps, producer restart, or uncertain ordering marks the consumer view stale and requires full resynchronization; events are never silently treated as a durable event log.
7. Device Management owns its cached policy view, not the Kernel's authoritative discovery state. A stale Userspace cache cannot authorize a binding or grant.

Exact IPC endpoint shape, wire encoding, queue limits, and event names remain implementation-contract details.

### 14.3 Binding coordination default

The default binding flow is:

`Unbound → CandidateSelected → Preparing → GrantPending → Active → Quiescing → Unbound`

Exceptional outcomes are `Rejected`, `Failed`, and `Quarantined`. This is a semantic lifecycle, not a required enum or ABI.

- Device Management owns driver matching, selection, desired binding policy, and policy-driven replacement.
- Driver Framework owns common registration/contract negotiation and the mechanics of preparing, activating, quiescing, and detaching a binding.
- Device Subsystems own device-specific compatibility, operation, reset, and recovery semantics.
- The Kernel independently validates every grant and resource assignment. A successful match, prepared binding, or Userspace approval is never authority.
- A binding becomes Active only after the required Kernel grants are committed and the Driver Framework has completed the required preparation.
- The default is one exclusive active driver binding per independently assignable device function. Shared or multi-driver access is permitted only where a device-class contract explicitly defines safe partitioning, arbitration, and independent grant scopes. This is not a claim that every physical device has only one function.
- Unbind and replacement follow AC-11/AC-12 revocation and quiescence. A new driver instance receives fresh authority; it never inherits the prior instance's grants.

The exact actor permitted to submit a grant request on behalf of a selected driver remains an explicit security decision: every request must authenticate the requester, name the exact subject Execution Domain and target generation, and be independently authorized by the Kernel. Device Management policy alone is not sufficient. See the owner-review items in the companion design-resolution document.

### 14.4 User-mode interrupt delivery default

- The Kernel owns interrupt-source configuration, routing, masking, dispatch, and storm containment.
- Hard interrupt context performs only bounded Kernel work. It does not invoke Userspace code, block, wait for a driver, or run device-family policy.
- User-mode drivers receive bounded notifications through a Kernel-managed event/IPC mechanism after the interrupt has been safely acknowledged, masked, or otherwise placed into the device-specific state required by the interrupt contract.
- Notifications may be coalesced and are hints that work may be pending. The driver must drain the device-specific completion/event state using its granted resources; one notification is not a promise of one device event.
- A driver acknowledgement is not proof of interrupt-source quiescence. The Kernel retains final authority over masking, in-flight delivery, source reuse, and teardown.
- Device-specific acknowledgement, level/edge semantics, moderation, and storm policy remain with the applicable interrupt-controller and device contracts.

This selects a safe delivery direction, not a concrete interrupt ABI or controller protocol.

### 14.5 MMIO and x86 port-I/O defaults

- MMIO is the preferred direct-access mechanism when the device/platform contract supports it. The Kernel validates the resource range and mapping constraints and grants only the required resource scope. The generic discovery view does not expose raw physical addresses by default.
- Mapping permissions, memory type/cacheability, ordering, access widths, and page-granularity exposure must be specified by the platform/device contract. A grant cannot promise finer isolation than the actual mapping mechanism provides; if page-granularity mapping exposes adjacent resources, the Kernel must reject the mapping or use a safer mediated path.
- x86 port I/O is Kernel-mediated per operation by default. Direct Userspace port-I/O delegation is not part of the baseline and requires a separate x86-specific contract and explicit security review.
- Neither MMIO nor port-I/O grants transfer resource ownership. Revocation follows ADR-37 and AC-12.

### 14.6 DMA and bus mastering default

- Untrusted DMA/bus mastering is denied unless the Kernel can establish and verify IOMMU or equivalent platform containment for the relevant device/function and memory.
- A DMA grant is distinct from an MMIO grant and must bind the device identity/generation, isolation context, permitted buffers/ranges, direction, and lifetime.
- DMA buffers remain pinned and accounted for while device access is possible. Teardown requires device-side stop/drain evidence plus IOMMU unmap and IOTLB completion where applicable.
- If isolation, requester identity, device stop, or invalidation completion is uncertain, DMA remains denied and affected memory/resources remain quarantined.
- Devices that cannot be isolated independently because the platform groups requesters must be treated as one isolation unit until a narrower platform contract proves safe separation.

Exact IOMMU ownership, requester grouping, DMA API, cache-coherency protocol, reset behavior, and hardware evidence remain platform/device-specific and are not solved by this generic default.


## 15. Accepted architecture decisions — grant requests, binding, and DMA isolation

The following decisions refine the open architecture boundaries without selecting platform-specific interfaces:

### 15.1 Grant-request delegation — ADR-39

Userspace Device Management may request a Hardware Resource Grant for a selected driver Execution Domain only through an explicit, Kernel-issued, bounded Grant Request Delegation Capability. Requester, subject, target Device identity/generation, resource identity, rights, and scope remain distinct and are independently validated by the Kernel. The delegation Capability authorizes requesting only; it is not the resulting hardware grant. Resource-owning Kernel subsystems retain preparation, lifecycle, access-path withdrawal, and quiescence responsibility. Exact representation, issuance policy, scope encoding, and transport remain open.

### 15.2 Driver trust and Kernel-mode admission — ADR-40

Package provenance/integrity, boot trust, execution authorization, and Kernel-mode admission are separate decisions. A valid signature or package-manager result alone does not establish safety or execution authority. Secure Boot or equivalent verified boot is a platform trust input when available, not a universal boot prerequisite; unavailable verification must not be described as verified. User-mode remains the default. Kernel-mode requires a documented technical case and explicit approval under the system's designated Kernel security/architecture admission policy, enforced by the Kernel. Trust revocation does not establish hardware quiescence; AC-12 and ADR-36/37 remain authoritative for teardown.

### 15.3 Shared device binding — ADR-41

Each independently assignable device function has at most one active Driver Framework binding by default. Multiple clients normally share the selected driver service/API. Multiple independent drivers may share a function only under an explicit device-class/platform contract proving partitioning, arbitration, grant-scope separation, resource ownership, failure containment, and teardown/quiescence. The Kernel validates each grant independently and does not infer isolation from software-visible queues or interfaces.

### 15.4 DMA isolation and reset scope — ADR-42

The DMA isolation boundary is the smallest requester/resource unit that the actual platform can demonstrably isolate. An IOMMU isolation group or equivalent requester group is the default minimum boundary unless a platform contract and evidence prove a narrower one. Untrusted DMA remains denied absent verified IOMMU or equivalent containment. DMA grants bind current device identity/generation, isolation context, buffers/ranges, direction, and lifetime. Reset scope is not presumed to equal function scope. Unknown isolation, reset, or quiescence state requires denial and quarantine, never reassignment.

These decisions establish architecture boundaries only. Exact requester-ID mapping, group discovery, IOMMU domain APIs, reset topology, transaction-drain evidence, package formats, key policy, and grant transport remain platform/security contract details. AC-11 remains Proposed and is not an implementation specification.
