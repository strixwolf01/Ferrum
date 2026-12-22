# AC-12 — Hardware Resource Grant Lifecycle

**Status:** Proposed companion contract; not frozen and not an implementation specification.  
**Architecture:** ADR-32 through ADR-42; companion to AC-03, AC-05, AC-06, AC-07, and AC-11.  
**Owners:** Kernel authority/security mechanisms for grant authorization and enforcement; the resource-owning Kernel subsystem for resource state and quiescence evidence; Driver Framework and Device Subsystems for driver coordination and device-specific stop/recovery semantics; Userspace Device Management for binding and recovery policy.

## 1. Purpose

AC-11 establishes the authority boundary for hardware discovery and access. This contract isolates the lifecycle of a hardware-resource grant: how authority is requested, validated, activated, used, revoked, quiesced, released, or retained when safety cannot be established.

AC-12 is deliberately narrower than a general resource-lifecycle contract. It does not redefine:
- device discovery, identity, matching, or binding (AC-11);
- generic I/O request identity, Accept, completion, cancellation, or buffer obligations (AC-05);
- physical-frame ownership, Address Space mappings, pinning, translation invalidation, DMA memory lifetime, or reclamation (AC-03);
- interrupt-vector allocation, dispatch, hard-IRQ constraints, or scheduler behavior (AC-06);
- Capability enforcement, syscall entry/return, user-copy, or service restart rules (AC-07).

A grant is an authority relationship, not ownership of the target resource and not proof that the target is currently safe to use.

## 2. Terminology and authority boundary

### 2.1 Hardware Resource Grant

A **Hardware Resource Grant** is a Kernel-authorized, bounded delegation of specified operations over a target hardware resource to a specific execution identity. It is associated with a current device/resource identity and generation as defined by the eventual AC-11 identity contract.

A Hardware Resource Grant is represented as a resource-scoped Capability associated with a distinct lifecycle record owned by the resource-owning Kernel subsystem. The Capability is the authority-bearing object: it identifies the authorized subject, target identity/generation, rights, and scope, and is validated under AC-01/AC-07. The lifecycle record tracks operational state, resource-specific teardown obligations, quiescence evidence, and recovery state; it is not independently authority-bearing, and possession or reference to it grants no access. The association between the Capability and lifecycle record must be unambiguous and protected against stale identity/reuse. This decision establishes the architectural relationship, not an in-memory pointer layout, identifier encoding, or public ABI.

### 2.2 Distinct concepts

The following must remain distinct:

- **Resource identity:** identifies the target instance/resource and protects against stale reuse.
- **Grant / Capability:** the authority-bearing Capability authorizes a bounded set of operations by a specified subject.
- **Lifecycle record:** the resource-owned record tracks grant execution state and teardown/recovery evidence but does not confer authority.
- **Handle:** locates an object; possession alone does not authorize an operation.
- **Binding:** coordinates a driver with a device instance; it is not a grant.
- **Lifecycle ownership:** determines who is responsible for resource lifecycle policy; it is not execution authority.
- **Quiescence evidence:** establishes that relevant activity and references have stopped; it is not the same as revocation.
- **Request completion:** reports the result of an I/O request; it does not by itself prove hardware quiescence.

### 2.3 Kernel and Userspace responsibilities

The Kernel is the authoritative reference monitor. It validates grant requests, creates and enforces grants, prevents unauthorized use, and preserves safety when revocation or teardown is uncertain.

Userspace Device Management owns driver matching, binding policy, and policy-driven replacement/recovery coordination. Device Subsystems own device-family semantics and decide how to stop, drain, reset, or recover their devices. Neither Userspace policy nor a driver may override Kernel authority or reclamation invariants.

No mandatory global Grant Manager or global Resource Registry is introduced. Grant records and lifecycle state may remain within the relevant resource-owning subsystem, provided authority checks and cross-subsystem invariants are preserved.

## 3. Grant description

The eventual grant contract must define, either directly or through referenced resource-specific contracts:

- **Subject:** exact Execution Domain or other authorized execution identity.
- **Target:** device/resource identity and generation.
- **Rights:** permitted operations, not merely object possession.
- **Scope:** address/range, function, queue, interrupt source, or other resource-specific boundary.
- **Constraints:** access width, alignment, direction, mode, ordering, or other applicable limits.
- **Activation condition:** the point at which the grant becomes usable.
- **Lifetime:** applicable binding/resource lifecycle conditions and any expiry or renewal semantics.
- **Revocation condition:** explicit revocation, device removal, subject loss, policy action, or other defined trigger.
- **Delegation:** whether further delegation is allowed; no implicit delegation is permitted.
- **Diagnostic identity:** enough bounded metadata to correlate grant creation, denial, revocation, and recovery without exposing sensitive payloads.

The exact field set, encoding, identifier format, and internal representation of the Capability-to-record association remain open. A resource-specific contract may add constraints but MUST NOT weaken Kernel authority or the applicable frozen contracts.

## 4. Conceptual lifecycle

The following vocabulary is a proposed lifecycle model for review, not a frozen state machine or required internal enum:

`Requested → Validating → Prepared → Active → Revoking → Quiescing → Released`

Alternative terminal or exceptional outcomes include `Denied` and `Quarantined`. An implementation may use different internal states if it preserves the externally observable guarantees and makes failure states distinguishable.

### 4.1 Request

An authorized requester submits a grant request for a specific subject, target identity/generation, rights, scope, and required constraints.

A request:
- MUST be checked against the caller's authority to request the grant;
- MUST identify the intended subject and target without relying on a stale discovery description;
- MUST be bounded in size and processing cost;
- MUST NOT itself confer any access;
- MAY be rejected synchronously or reported through a separately specified asynchronous contract.

The requester, request transport, and exact API remain open. A Userspace binding decision is input to authorization, not authorization itself.

### 4.2 Validation and preparation

Before activation, the Kernel validates at least:
- the subject is a valid current execution identity;
- the target resource identity/generation is current and not removing, replaced, or quarantined;
- requested rights and scope are supported and no broader than permitted;
- resource-specific constraints are satisfied;
- required platform isolation and prerequisites are active;
- conflicting grants or ownership conditions are handled according to the resource contract;
- the grant can be recorded and later revoked/reconciled without untracked partial authority.

Preparation may allocate or establish supporting objects, mappings, interrupt routing state, or device-side isolation. These operations must be failure-safe. Partial preparation must either be rolled back with all effects reconciled or retained in an explicit recoverable/quarantined state.

### 4.3 Activation

A grant becomes usable only after all required validation and preparation steps have succeeded and the Kernel has committed its authority state.

The activation boundary must be unambiguous: before activation, operations covered by the requested grant are denied; after activation, only the specified subject, rights, target generation, and scope are permitted.

For controlled direct access, activation may include a constrained mapping or other hardware-facing mechanism. The grant remains bounded delegation. The Kernel must retain sufficient state and control to revoke access and enforce safe teardown. The exact direct-access mechanism and its ordering rules remain resource/platform-specific.

### 4.4 Active use

While active:
- every mediated operation is checked against the current grant and target generation;
- direct access is limited by the mechanism established at activation;
- no operation may escape the grant's rights or scope;
- grant use does not transfer resource ownership;
- no implicit delegation or inheritance occurs;
- stale identity, device removal, subject termination, or a relevant safety failure may trigger revocation according to the applicable contract.

The design must define how already-authorized direct access is constrained when the grant is revoked. A metadata-only state change is insufficient if an active mapping, interrupt route, or device-side DMA permission remains usable.

### 4.5 Revocation initiation

Revocation means that the Kernel begins withdrawing the authority represented by a grant. It is distinct from proving that all effects of prior use have stopped.

At revocation initiation, the system must:
- prevent new grant admission or new uses through mediated paths;
- record the revocation cause and preserve the grant/target identity;
- coordinate with the owning Device Subsystem and Driver Framework as required;
- begin disabling or withdrawing all access paths covered by the grant;
- retain any state needed to finish revocation and prove quiescence.

The exact linearization point, behavior of concurrent operations, and visibility of revocation to the subject remain open. A successful revocation request MUST NOT be reported as completed teardown unless the required access paths have actually been withdrawn.

### 4.6 Quiescence

Quiescence is a separate proof obligation. It establishes that no relevant CPU execution, interrupt delivery, device transaction, DMA operation, or in-flight reference can continue to use the revoked authority or target resource.

The evidence required depends on grant type. It may include:
- mediated operation/reference drain;
- removal and required invalidation of CPU mappings;
- completion of architecture-required TLB invalidation;
- interrupt-source masking/disable and drain of pending/in-flight delivery;
- device-specific stop/cancel/reset acknowledgement;
- DMA shutdown and proof that in-flight device transactions have ceased;
- IOMMU unmapping and required IOTLB invalidation completion;
- release of pins, references, and request/buffer obligations under AC-03 and AC-05.

No single generic acknowledgement is sufficient for every resource type. Device/platform contracts must define the evidence and timeout behavior for their own mechanisms.

### 4.7 Release

A grant may be marked Released only after:
- new uses are denied;
- all access paths created or enabled by the grant are withdrawn or made permanently unusable;
- required CPU, interrupt, and device/DMA quiescence is established;
- mapping, pin, request, and reference obligations are reconciled under their owning contracts;
- grant bookkeeping and resource accounting are consistent.

Release of a grant does not itself imply that the device, backing memory, or resource object is destroyed. Those lifecycles remain with their respective owners.

## 5. Revocation triggers and coordination

Potential triggers include:
- explicit policy-driven unbind;
- device removal or replacement;
- driver/service termination or crash;
- subject Execution Domain destruction or loss of validity;
- grant expiry, if a future contract adopts expiry;
- detected violation, hardware fault, or platform safety event;
- resource-owner initiated teardown.

This list identifies triggers to account for; it does not select which triggers are mandatory or define their exact policy.

Revocation coordination must preserve the following boundaries:
1. Kernel authority mechanisms decide and enforce whether access remains permitted.
2. Driver Framework coordinates the common driver lifecycle and resource handoff.
3. Device Subsystems define device-specific stop, drain, acknowledgement, and reset semantics.
4. Userspace Device Management and Service Supervisor may select policy-driven recovery, replacement, or reporting actions.
5. None of these policy actions can declare an uncertain hardware resource safe or force its reuse.

A driver crash or Userspace service restart does not prove that the hardware stopped. A replacement driver is a new execution identity and must acquire new grants through the Kernel authorization path.

## 6. Failure, timeout, and quarantine

Failure to revoke or prove quiescence is a safety outcome, not a successful release.

If any required condition is unknown, times out, or becomes inconsistent:
- the affected grant MUST NOT be treated as Released;
- the target resource identity and generation MUST be retained;
- any still-usable access path must remain blocked or be contained by the safest available mechanism;
- affected mappings, frames, pins, DMA buffers, interrupt state, and references MUST be retained/quarantined as required by their owning contracts;
- new grants for conflicting or replacement use MUST be denied until safety is re-established;
- the failure must be observable through bounded diagnostics and a recoverable state record.

Quarantine does not necessarily mean every hardware operation can be stopped immediately. It means the system refuses to claim safe reclamation or reuse while uncertainty remains.

Recovery attempts must be explicit, bounded, and safe to retry. A retry must not reactivate the old grant or silently discard retained state. Recovery may establish quiescence and permit release, or may leave the resource quarantined. The exact retry owner, backoff policy, reset authority, and terminal administrative handling remain open.

## 7. Ordering and concurrency constraints

The conceptual ordering is:

1. close admission for new grants and new uses;
2. initiate revocation and prevent new mediated operations;
3. coordinate device-specific stop/drain behavior;
4. withdraw or disable relevant CPU, interrupt, and device access paths;
5. establish required TLB/IOTLB and device-side completion;
6. drain in-flight references and reconcile request/buffer obligations;
7. release the grant and only then allow dependent resource reclamation.

This is a dependency framework, not a universal hardware sequence. Device classes may require a different order between interrupt masking, command submission stop, DMA shutdown, reset, and IOMMU teardown. The resource-specific contract must justify that ordering and demonstrate that it cannot expose memory or permit stale access.

Concurrent grant requests, revocation, device removal, subject exit, and recovery must have defined serialization or conflict behavior. Exact locks, atomics, queues, and linearization points are implementation details and remain open. No lock may be held across blocking device waits or unbounded recovery work, consistent with AC-06.

## 8. Cross-contract requirements

### 8.1 AC-01 and AC-07 — identity and authority

A grant must bind to a current subject and target identity. Handles and identifiers do not independently authorize operations. Kernel enforcement remains authoritative at sensitive effects. A restarted driver or replacement Execution Domain does not inherit the previous instance's grants. AC-12 does not define a syscall ABI or permit asynchronous retention of raw user pointers.

### 8.2 AC-03 — memory and mapping lifetime

CPU mappings, pins, backing frames, DMA references, and translation invalidation remain governed by AC-03. Revoking a grant does not free memory. No backing frame may be reused until every applicable mapping, pin, device reference, TLB invalidation, IOMMU mapping, and IOTLB invalidation is resolved. Unknown state means retain/quarantine.

### 8.3 AC-05 — request and driver lifecycle

Accepted I/O requests and their buffers remain subject to AC-05 ownership and terminal-result obligations. CancelRequested, Cancelled, Completed, or Failed does not independently prove device quiescence. Driver Framework coordinates grant teardown, while Device Subsystems define device-specific semantics.

### 8.4 AC-06 — interrupts and execution context

Interrupt-source authority and delivery remain Kernel-controlled. Vector allocation and hard-IRQ behavior remain governed by AC-06. Grant teardown must not introduce blocking or unbounded work into hard interrupt context; pending and in-flight interrupt activity must be accounted for before relevant resources are reused.

### 8.5 AC-11 — discovery and hardware access

AC-11 remains the companion contract for discovery facts, device identity/generation, resource descriptions, direct access, interrupt authority, and DMA/IOMMU boundaries. AC-12 elaborates the grant lifecycle and applies ADR-36/ADR-37 without closing AC-11's remaining discovery formats or device-specific protocols.

## 9. Proposed invariants

- **GRANT-001:** A grant is explicit Kernel-authorized delegation, bound to a current subject and target identity/generation.
- **GRANT-002:** Request, validation, preparation, activation, active use, revocation, quiescence, and release are distinguishable lifecycle concepts.
- **GRANT-003:** A grant request, discovery description, binding, Handle, or Userspace policy decision does not itself confer hardware authority.
- **GRANT-004:** Grant rights and scope are bounded; no implicit delegation or authority inheritance occurs.
- **GRANT-005:** Activation occurs only after all required validation and preparation have succeeded.
- **GRANT-006:** Revocation initiation prevents new authority use but is not itself proof of quiescence or release.
- **GRANT-007:** Grant release requires withdrawal of applicable access paths and proof of resource-specific quiescence.
- **GRANT-008:** I/O terminal results, driver exit, and Userspace restart do not independently prove hardware quiescence.
- **GRANT-009:** Unknown revocation, quiescence, or reclamation state retains/quarantines the grant identity and affected resources; it is never optimistically released or reused.
- **GRANT-010:** Recovery is explicit and bounded and cannot silently reactivate a revoked grant or discard uncertain state.
- **GRANT-011:** Grant release does not imply destruction of the target device or reclamation of its backing resources.
- **GRANT-012:** No global Grant Manager or Resource Registry is mandated by this contract.

These invariants are proposed for architecture review and are not frozen.

## 10. Required verification themes

Any future implementation proposal must include tests for at least:
- request denial leaves the subject without partial authority;
- stale subject or target generation is rejected;
- rights and scope violations are denied for mediated and direct-access paths;
- partial preparation failure leaves no untracked mapping, interrupt route, or DMA permission;
- activation cannot occur before all prerequisites are satisfied;
- revocation races with new mediated operations and produces a well-defined result;
- revocation of direct access withdraws the mapping/permission path and completes required invalidation;
- interrupt delivery is contained across revocation, unbind, subject exit, and device removal;
- DMA/IOMMU teardown timeout retains affected frames and buffers;
- accepted request and buffer obligations survive driver failure until resolved or quarantined;
- driver crash and restart do not imply hardware quiescence or inherit old grants;
- duplicate/retried recovery operations are safe and do not lose retained state;
- grant release is distinct from device destruction and memory reclamation;
- quarantine blocks conflicting grants and resource reuse until explicit recovery succeeds.

These are future verification requirements, not evidence that the mechanisms currently exist.

## 11. Proposed default resolutions

The following defaults are selected as the least-complex choices consistent with ADR-05/06/13/17/18/24, ADR-32–ADR-37, and AC-01/03/05/06/07/11. They are proposed contract resolutions, not frozen interfaces. Resource-specific contracts may refine them but MUST preserve the cross-contract invariants.

### 11.1 Grant identity

- The target is identified by the owning subsystem's typed resource identity and generation; AC-11 remains responsible for the device/resource identity contract.
- A grant has a distinct opaque identity for lifecycle correlation. It is subsystem-local, not a global Resource ID.
- Reusable internal slots require generation/staleness protection. A grant identity MUST NOT silently resolve to a different live grant after reuse.
- Grant identity is never authority; authorization is validated independently under AC-01/AC-07.

### 11.2 Rights model

Rights are resource-specific. Common semantic categories from AC-01 (such as use, read, write, control, transfer, and derive) may be reused where meaningful, but AC-12 does not impose a universal bitmask or assume that similarly named rights have identical effects across resource classes. Each resource contract defines exact operations and effects.

### 11.3 Mutability after activation

An Active grant is immutable in subject, target generation, rights, and scope. No in-place rights extension or target substitution is permitted. A narrower authority is created through an explicitly authorized derivation where the resource contract supports it, or by revoking the old grant and issuing a new one. Any replacement must avoid an interval of unintended overlapping authority and must preserve AC-01 derivation/revocation semantics.

### 11.4 Expiry and lifetime

There is no default wall-clock expiry or lease-renewal protocol. Grants remain valid until an explicit lifecycle trigger requires revocation, such as unbind, removal, subject loss, policy revocation, or a safety event. A resource-specific contract MAY require bounded expiry when the threat model or hardware semantics justify it; expiry must use a defined monotonic time source and fail closed if expiry cannot be enforced. Expiry MUST NOT be used as a substitute for quiescence or release.

### 11.5 Subject and target cardinality

One grant is bound to exactly one subject execution identity and one typed target resource instance/generation. Its scope may describe multiple bounded subranges or operations within that single target when the resource contract requires it. A grant MUST NOT span unrelated devices or target generations. This limits blast radius and makes revocation/recovery ownership unambiguous.

### 11.6 Delegation

Delegation is denied by default. No implicit delegation or inheritance occurs. A resource contract MAY explicitly permit derivation only when the source authority has the corresponding AC-01 right and the derived authority is no broader in target, rights, scope, or lifetime. Move/transfer remains distinct from derivation and must follow AC-01's atomic transfer semantics. A driver restart or replacement never inherits a prior grant.

### 11.7 Revocation serialization

For mediated operations, revocation linearizes when the Kernel atomically changes the grant's authoritative state/epoch so that subsequent authority validation fails. Validation must occur close to each sensitive effect as required by AC-01. An effect whose commit linearized before revocation may stand; an effect attempting to commit after revocation linearizes MUST fail.

This rule does not claim that direct mappings, interrupt routes, or device-side DMA permissions have already been withdrawn. Those paths require separate withdrawal and quiescence proof before release.

### 11.8 Observable lifecycle results

The contract distinguishes at least these semantic outcomes without assigning ABI numbers or structure layouts:

- **Denied:** request did not create usable authority.
- **Active:** grant is committed and usable within its defined scope.
- **RevocationInitiated:** new mediated uses are denied and teardown has begun; quiescence is not implied.
- **QuiescenceEstablished:** all resource-specific proof obligations have completed; this is not by itself a device-destruction result.
- **Released:** grant bookkeeping and all grant-created access paths are reconciled; dependent resource reclamation may proceed only under its owning contract.
- **Quarantined:** safety or reclamation could not be established; the grant/resource identity and required state remain retained.

An API may report progress asynchronously, but it MUST NOT collapse RevocationInitiated, QuiescenceEstablished, and Released into one ambiguous success result.

### 11.9 Lifecycle record ownership

The resource-owning Kernel subsystem owns the authoritative grant lifecycle record, resource-specific state, quiescence evidence, and recovery ledger. The Capability Core owns the authority-bearing Capability, authority validation, and Capability lineage/revocation mechanics. The Capability is unambiguously associated with its lifecycle record, but the record is not an alternate authority source. The Driver Framework coordinates common driver lifecycle; Device Subsystems define stop/drain/reset semantics; Userspace Device Management owns policy. No global Grant Manager or mandatory global registry is introduced.

This separation avoids duplicating resource truth in a generic manager while keeping authority enforcement centralized and resource semantics local.

### 11.10 Timeout, retry, and terminal quarantine

Each resource-specific wait and recovery attempt must be bounded. A timeout is an incomplete result, never permission to force release. Retries are explicit, idempotent where possible, and preserve the original grant/resource identity and all uncertain references. The resource-owning subsystem decides whether another safe recovery attempt is possible; Userspace policy may request or schedule recovery but cannot declare the resource safe.

If quiescence remains unprovable, quarantine may persist indefinitely. No generic retry count, reset sequence, or automatic forced-release policy is imposed across device classes.

### 11.11 Audit and diagnostics

Diagnostics use bounded metadata only: opaque grant/subject/target identities and generations, operation class, lifecycle transition, reason class, result, timestamp, and correlation identity. Raw register values, DMA payloads, user buffers, secrets, and arbitrary device data are excluded by default. Access to diagnostic records and retention are controlled by the relevant audit/service contract; AC-12 does not define a global logging service or wire format.

### 11.12 Direct-access revocation boundary

Revocation of direct access is a Kernel-enforced, two-part operation:

- **Authority closure:** the Kernel atomically closes admission for new mediated uses and marks the Capability/Grant as revoked for authority validation. This is the logical revocation point; it does not claim that previously established direct-access mechanisms are already withdrawn.
- **Access-path withdrawal:** the owning Kernel subsystem must disable or remove every direct-access path established for the grant (including mappings or hardware-facing permissions), perform the architecture-required ordering and translation invalidation, and obtain completion evidence before the grant can advance to QuiescenceEstablished or Released.

No universal MMIO/port-I/O revocation primitive is mandated. The resource/platform contract owns the concrete withdrawal mechanism and its completion evidence. For the initial single-core platform, the mechanism may rely on the explicitly documented single-core execution and interrupt assumptions; it MUST NOT be presented as SMP-safe by implication. Any SMP implementation must add the required cross-CPU admission synchronization, TLB shootdown/completion, and protection against concurrent use before claiming equivalent guarantees. If withdrawal or completion cannot be established, the grant and affected resource state remain Quarantined. A metadata-only Revoked flag is never sufficient for direct access.

### 11.13 Resource-specific quiescence proof

AC-12 defines a common quiescence proof obligation, not one universal device-stop procedure. Every resource-specific contract that can create or sustain access under a grant MUST identify:

- the activities and references that must cease;
- the subsystem responsible for initiating stop/drain and collecting evidence;
- the authoritative completion evidence and its source;
- required ordering and invalidation steps;
- bounded wait/timeout behavior;
- retained state and quarantine behavior when evidence is absent, contradictory, or times out.

The resource-owning Kernel subsystem is accountable for the final quiescence determination and retained lifecycle record. Device Subsystems provide device-specific stop/drain/reset semantics; the memory and interrupt owners provide their respective mapping, TLB/IOTLB, DMA, and interrupt completion evidence under AC-03/AC-06 and the applicable platform contracts. A driver or Userspace policy service may provide acknowledgements or request recovery, but cannot independently declare Kernel-owned resources safe for reuse.

Quiescence is established only when all evidence obligations relevant to that grant and target generation are satisfied. Irrelevant mechanisms need not be present; applicable mechanisms cannot be waived by a generic acknowledgement. If any applicable condition remains unknown, the result is Quarantined, not Released.

## 12. Resource- and platform-specific refinement

The architecture-level decisions for grant representation, direct-access revocation boundaries, and resource-specific quiescence proof are established by ADR-36, ADR-37, and Sections 2.1 and 11.12–11.13.

The following details intentionally remain for narrower resource/platform contracts and implementation design; they are not additional unresolved generic AC-12 architecture questions:

- exact MMIO mapping withdrawal and architecture ordering for each supported platform;
- exact x86 port-I/O containment mechanism, if port I/O is admitted;
- the concrete cross-CPU synchronization and TLB shootdown protocol when SMP is introduced;
- interrupt-source masking, pending/in-flight drain, and acknowledgement details for each interrupt controller/device;
- DMA stop, IOMMU unmapping, IOTLB completion, and device transaction-drain procedures for each DMA-capable device class;
- device-family-specific stop/reset/recovery sequences and hardware acknowledgement semantics;
- concrete evidence records, internal data structures, APIs, and timeout values.

These refinements MUST preserve the architecture-level rules: authority closure is distinct from direct-path withdrawal; direct access is not considered revoked for teardown purposes until its access path is withdrawn; QuiescenceEstablished requires all applicable resource-specific evidence; unknown state remains Quarantined. They require cross-contract review and hardware/platform validation where applicable.
 
## 13. Status and authorization


- AC-12 is **Proposed** and not frozen.
- AC-11 remains **Proposed** and retains its own open discovery and hardware-access decisions.
- AC-03 and AC-06 remain frozen only within their recorded first-slice scope.
- AC-05 remains Proposed.
- AC-07 remains partially frozen only within its recorded scope.
- AC-12 applies ADR-36 and ADR-37; it does not amend ADR-32–ADR-35 or any frozen contract.
- AC-12 does not authorize implementation, hardware enablement, ABI stabilization, or a device-family execution-mode decision.


## 14. Control-plane coordination defaults

These defaults clarify the relationship between grants, binding, and service recovery. They do not select a grant-request ABI or the final security principal allowed to request grants on behalf of another Execution Domain.

### 14.1 Requester, subject, and target are distinct

Every grant request must distinguish:
- the authenticated requester that submits the request;
- the exact subject Execution Domain that will receive the Capability;
- the target resource identity and generation;
- the authority under which the requester is permitted to ask for that grant.

The Kernel must independently authorize the requester and the proposed subject/target relationship. A Device Management binding decision, driver registration, service launch, or discovery record is not by itself sufficient authority. The requester cannot choose an arbitrary subject or broaden the rights of the grant. The final requester/delegation principal is an owner-review item because it defines a security boundary.

### 14.2 Driver restart and replacement

A driver restart creates a new execution identity. The replacement driver receives no inherited Hardware Resource Grant, Handle, or direct-access mapping from the previous instance. The old instance's grants follow the normal authority-closure, direct-path withdrawal, and quiescence process. A supervisor or Device Management service may coordinate a replacement, but cannot declare old hardware activity stopped.

### 14.3 Service supervision does not own hardware recovery

The Service Supervisor monitors service health, reports failures, and coordinates policy-driven restart attempts. It does not own device resources, grants, or the final quiescence decision. A restart may proceed as a software lifecycle action only when the relevant launch policy permits it; it does not authorize reuse of hardware resources still associated with a failed instance.

For a service that holds hardware grants, restart eligibility is conditional on the resource-owning Kernel subsystem establishing the required safe state. If that cannot be established, the service may be restarted only in a way that does not reuse or inherit the quarantined resources; otherwise recovery remains blocked.

### 14.4 No implicit recovery authority

Neither Service Supervisor nor Device Management may force grant release, bypass a Kernel denial, transfer ownership after a crash, or clear quarantine based solely on a timeout or Userspace acknowledgement. Recovery is an explicit request; the resource-owning Kernel subsystem decides whether the evidence is sufficient.


## 15. Accepted grant-request, trust, binding, and DMA boundaries

### 15.1 Requester delegation — ADR-39

Device Management is the policy requester for a selected driver subject only when it presents a bounded, Kernel-issued Grant Request Delegation Capability. The delegation authorizes a request, not hardware access. The Kernel independently authenticates the requester and validates the exact subject Execution Domain, target Device identity/generation, resource identity, rights, scope, and resource-owner constraints. Neither a binding decision nor a driver/supervisor acknowledgement substitutes for this authorization.

### 15.2 Driver trust and admission — ADR-40

Package provenance/integrity, boot trust, execution authorization, and Kernel-mode admission are separate. Signature validity alone is not safety or admission. Secure Boot/equivalent verification is consumed when available without becoming a universal boot prerequisite; unverified/unavailable states must remain distinguishable. Kernel-mode is exceptional under ADR-34 and requires documented technical justification plus explicit system security/architecture admission approval enforced by the Kernel. Trust revocation does not replace grant revocation or quiescence.

### 15.3 Shared binding — ADR-41

One active binding per independently assignable device function is the default. Multiple independent drivers require a device-class/platform contract proving partitioning, arbitration, separate grant scopes, buffer/queue/interrupt/DMA ownership, failure containment, and teardown. Multiple clients may instead share the selected driver's service interface. Software-visible queues or handles alone do not prove isolation.

### 15.4 DMA isolation and reset — ADR-42

DMA grants use the smallest platform-proven requester isolation unit. An IOMMU group or equivalent requester group is the default minimum unless narrower isolation is explicitly demonstrated. DMA remains denied without verified containment. The isolation unit, grant, and buffer lifetime must remain associated through device stop/drain, mapping removal, and IOMMU/IOTLB completion. Reset scope must be established by the relevant platform/device contract and must account for all affected requesters. Unknown state retains/quarantines resources and memory.

These decisions do not define a grant IPC/API, package format, trust-store implementation, IOMMU API, requester-ID encoding, reset sequence, or hardware-specific quiescence mechanism. AC-12 remains Proposed and is not an implementation specification.
