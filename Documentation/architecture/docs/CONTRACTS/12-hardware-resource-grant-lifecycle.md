# AC-12 — Hardware Resource Grant Lifecycle

**Status:** Proposed companion contract; not frozen and not an implementation specification.  
**Architecture:** ADR-32, ADR-33, ADR-34, ADR-35; companion to AC-03, AC-05, AC-06, AC-07, and AC-11.  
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

The grant's exact representation is open. It may be represented through or backed by the Capability system, but this contract does not decide whether a grant is itself a Capability, a Capability subtype, a resource-specific authorization record, or a composition of these mechanisms. Any representation must preserve AC-01/AC-07 authority semantics.

### 2.2 Distinct concepts

The following must remain distinct:

- **Resource identity:** identifies the target instance/resource and protects against stale reuse.
- **Grant:** authorizes a bounded set of operations by a specified subject.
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

The exact field set, encoding, identifier format, and whether every dimension is stored in one object remain open. A resource-specific contract may add constraints but MUST NOT weaken Kernel authority or the applicable frozen contracts.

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

AC-11 remains the companion contract for discovery facts, device identity/generation, resource descriptions, direct access, interrupt authority, and DMA/IOMMU boundaries. AC-12 elaborates only the grant lifecycle and must not silently decide the open representation or device-specific protocols listed by AC-11.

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

## 11. Open architecture decisions

The following remain intentionally undecided and require explicit architecture review or narrower resource-specific contracts:

1. Whether a Hardware Resource Grant is represented as a Capability, a Capability subtype, a resource-owned authorization record, or a composition.
2. Canonical grant identity, generation, and stale-handle protection.
3. Rights taxonomy and whether rights are hierarchical, composable, or resource-specific.
4. Whether grants are immutable after activation or support constrained rights reduction/extension.
5. Whether grants expire, require renewal, or are revoked only by explicit lifecycle events.
6. Exact subject/target cardinality and whether one grant may cover multiple related resources.
7. Whether any delegation is ever permitted, and if so, its constraints and revocation propagation.
8. Revocation linearization point and concurrent-operation semantics.
9. Exact separation between revocation completion, quiescence completion, and grant release in externally visible results.
10. Which subsystem owns the durable grant record and recovery ledger for each resource class.
11. Timeout, retry, reset, and terminal quarantine policy.
12. Required quiescence evidence for MMIO, port I/O, interrupts, DMA/IOMMU, and device-specific queues.
13. How direct mappings are revoked safely on the first single-core platform and how the contract evolves for SMP.
14. Audit/diagnostic event format, retention, and privacy boundaries.

No choice among these alternatives is implied by this proposal.

## 12. Status and authorization

- AC-12 is **Proposed** and not frozen.
- AC-11 remains **Proposed** and retains its own open discovery and hardware-access decisions.
- AC-03 and AC-06 remain frozen only within their recorded first-slice scope.
- AC-05 remains Proposed.
- AC-07 remains partially frozen only within its recorded scope.
- AC-12 does not amend ADR-32–ADR-35 or any frozen contract.
- AC-12 does not authorize implementation, hardware enablement, ABI stabilization, or a device-family execution-mode decision.
