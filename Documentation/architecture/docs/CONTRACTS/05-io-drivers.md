# AC-05 — I/O and Driver Framework

**Status:** Proposed contract.  
**Architecture:** ADR-04, ADR-11, ADR-13, ADR-20, ADR-21, ADR-24, ADR-26, ADR-32, ADR-33, ADR-34, ADR-35; proposed companion contracts AC-11 and AC-12.  
**Owners:** I/O Manager for generic request mechanics; Device Subsystems for device semantics; Driver Framework for binding and lifecycle coordination.

## 1. Responsibility boundaries

### I/O Manager
Owns generic I/O request lifecycle mechanics: request identity, submission state, generic queue/completion coordination, cancellation request tracking, and reporting of terminal results.

It does not own filesystem, network, storage-volume, USB, GPU, audio, or other device-family semantics.

### Device Subsystem
Owns device-family meaning: operation types, validation, ordering requirements, device state, recovery policy, and interpretation of partial completion. It selects and coordinates the appropriate driver contract.

### Driver Framework
Owns the common registration, contract negotiation, binding coordination, resource-grant lifecycle, request handoff, completion reporting, cancellation coordination, failure reporting, and teardown mechanics. It does not own device-family policy or erase differences between device families. Device Management owns Userspace matching and binding policy; the Kernel validates and enforces every privileged resource assignment and access grant.

### Driver
Executes the assigned device-specific work with only explicitly granted resources and authority. User-mode execution is the default. Kernel-mode execution is an exception requiring documented technical justification and explicit review of the additional Kernel trust, failure, and maintenance impact. Both modes use the common Driver Framework contract.

## 2. Request identity and ownership

An I/O Request has an opaque typed Request ID with generation protection where reuse is possible. It is not identified solely by a pointer or a caller-owned buffer address.

Before Accept, the caller retains request-submission responsibility and may receive a synchronous rejection. On Accept, the Device Subsystem or its explicitly designated request owner assumes responsibility for driving the request to a terminal result.

Request ownership is distinct from:
- buffer ownership;
- backing memory ownership;
- Capability authority;
- device lifecycle ownership;
- completion delivery ownership.

A caller's Process exit does not automatically cancel an accepted request or free buffers still referenced by a driver/device. The request owner must resolve accepted work through completion, cancellation, failure, or quarantine.

## 3. Request state model

The common lifecycle is:

`Created → Validated → Accepted → Dispatched → (Completed | Partial | Failed | CancelRequested → Cancelled/Completed/Failed)`

The exact internal states may differ by device class. The externally visible contract must distinguish:
- rejected before Accept;
- accepted and pending;
- cancellation requested but not yet guaranteed;
- completed successfully;
- partially completed;
- failed;
- cancelled with the device-specific guarantee;
- device/driver lost;
- result uncertain and resource quarantined.

Completion and cancellation race. Exactly one terminal result is published for a Request ID. A Cancel request is not itself proof that the underlying operation stopped.

## 4. Buffer contract

Buffer lifetime and Request lifetime are separate. Before Accept, the submission contract defines whether buffers are copied, pinned, mapped, or transferred. After Accept, the request owner must hold the required lifetime reference until it no longer accesses the buffer.

A buffer MUST NOT be reclaimed while a driver, device, DMA engine, or completion path may still reference it. Uncertain DMA or device state requires preservation/quarantine.

The initial vertical slice uses bounded copied payloads. Shared or pinned buffers require a separate resource-specific contract and appropriate DMA/IOMMU protections.

## 5. Completion delivery

The baseline uses a Completion Queue with Request ID and structured result. The request owner publishes completion once. A callback ABI is not required.

If the original caller exits, the completion remains owned by the designated Completion Queue/owner. Closing a queue rejects new submissions but does not erase accepted completion obligations. If the consumer exits, the queue owner may keep the bounded queue alive under its lifecycle owner or transfer undelivered terminal records to a bounded subsystem-owned recovery ledger.

At Accept, the request owner reserves capacity for exactly one terminal record in the designated Completion Queue or in a bounded fallback/recovery ledger. If neither reservation is available, the request is not Accepted. The reservation remains attached to the request even if the consumer exits or the queue begins Closing. The recovery ledger has a fixed capacity and an explicit overflow policy: new requests are rejected before it can overflow. Terminal records are never silently overwritten. Reaping requires explicit acknowledgement or a documented expiry policy and MUST NOT release buffers still referenced by hardware. If delivery cannot be restored, the subsystem reports a durable delivery-failure state while retaining any resource needed for safe teardown.

A completion reports transport/device result, transferred byte count or equivalent progress where meaningful, and a device-specific status payload. Generic status must not pretend all devices share identical semantics.

## 6. Cancellation and partial completion

Cancellation guarantees are defined by Device Class:
- a class may guarantee cancellation before dispatch;
- a class may support best-effort cancellation after dispatch;
- a class may not support cancellation once a hardware command is committed;
- a class may report partial completion before cancellation takes effect.

No universal immediate-cancellation promise exists. The caller must be able to distinguish CancelRequested from Cancelled. If hardware completion wins the race, Completed/Partial is the terminal result and cancellation reports that it was too late.

## 7. Driver contract and negotiation

The common Driver Contract includes:
1. register and identify driver implementation;
2. negotiate contract version and supported features;
3. bind to an assigned device/resource instance;
4. receive only the resources and authority required;
5. accept/submit device-specific requests;
6. publish completion and partial progress;
7. process cancellation where supported;
8. report faults and loss of service;
9. quiesce and release assigned resources during teardown.

Version and feature negotiation occurs before requests are accepted. Unknown required features fail binding; optional features may be omitted. Device-family protocols remain separately versioned by their subsystem.

## 8. Driver isolation and authority

User-mode Driver is the default. Kernel-mode Driver admission requires a written technical justification and an explicit review of its additional Kernel trust, failure, and maintenance impact. A kernel-mode driver is not exempt from the common Driver Framework contract or Kernel-enforced authority checks.

Registration, discovery, matching, or binding does not itself grant hardware authority. The Kernel is the authoritative reference monitor for privileged hardware access. A driver receives only explicit, bounded grants for the resources and operations required by its assigned function. Where technically appropriate, a grant MAY permit controlled direct access (for example, mapping an authorized MMIO range) so repeated permitted operations do not require a Kernel transition each time. This is constrained delegation, not unrestricted device ownership. The Kernel need not mediate every individual operation after establishing such a grant.

Interrupt configuration/delivery and DMA/bus-mastering/IOMMU access require explicit Kernel-authorized grants and lifecycle rules. Untrusted DMA MUST NOT be enabled unless IOMMU or equivalent platform isolation provides the required containment. Grant representation follows ADR-36: a resource-scoped Capability is associated with a distinct resource-owned lifecycle record. ADR-37 establishes that authority closure and direct-access withdrawal are separate, and requires resource-specific quiescence evidence. Exact MMIO/port-I/O interfaces, mapping attributes, interrupt delivery model, DMA mapping protocol, and device-specific quiescence mechanisms remain at the design boundary in [AC-11 — Hardware Access and Device Discovery](11-hardware-access-discovery.md) and the proposed [AC-12 — Hardware Resource Grant Lifecycle](12-hardware-resource-grant-lifecycle.md).

### 8.1 Cross-contract constraints

Hardware-backed Driver operations also obey AC-03 memory ownership, pinning, Address Space mapping, invalidation, and reclamation rules; AC-06 interrupt-vector and hard-IRQ constraints; and AC-07 Capability enforcement, user-copy, and restart-without-authority-inheritance rules. AC-11 is the proposed hardware-specific companion for discovery, direct access, interrupt-source authority, and DMA/IOMMU boundaries; AC-12 is the proposed companion for grant lifecycle semantics. A terminal I/O request result or completed cancellation does not independently prove device/DMA quiescence. No backing memory or device resource may be reclaimed until all applicable AC-03/AC-06/AC-11/AC-12 conditions are satisfied.

## 9. Removal, crash, restart and reset

Device removal:
1. stop new admission;
2. notify the Device Subsystem and clients;
3. reject or redirect new submissions;
4. drain/cancel accepted requests according to class semantics;
5. stop interrupt/DMA activity and establish quiescence;
6. detach and reclaim only proven-safe resources;
7. quarantine uncertain state.

Driver restart and device reset are distinct operations:
- **Driver restart** replaces a software execution instance.
- **Device reset** changes hardware state and may disrupt all clients.
- **Resource reclamation** proves that old memory/interrupt/DMA references are gone.

Restart MUST NOT imply reset. Reset MUST NOT be attempted blindly. Device Subsystem owns the policy and must establish exclusive authority and a safe recovery state before reset.

A crashed driver does not prove that the device stopped DMA. If hardware quiescence cannot be established, retain/quarantine affected buffers and mappings.

## 10. Invariants

- **IO-001:** Request ownership transfers only at Accept.
- **IO-002:** Buffer ownership/lifetime is distinct from Request ownership.
- **IO-003:** Accepted requests resolve to one terminal result.
- **IO-004:** CancelRequested is not equivalent to Cancelled.
- **IO-005:** Partial completion is representable.
- **IO-006:** Completion is delivered through an owned queue/record, not an assumed callback.
- **DRV-001:** Driver contract is minimal and version/feature negotiated.
- **DRV-002:** Device-family semantics remain in Device Subsystems.
- **DRV-003:** User-mode Driver is the default; Kernel-mode placement requires documented technical justification and explicit trust/failure review.
- **DRV-006:** Discovery, registration, matching, and binding do not independently grant hardware authority.
- **DRV-007:** Hardware access is explicitly granted and bounded by the Kernel; controlled direct access may be delegated without a Kernel transition per operation.
- **DRV-008:** Interrupt and DMA/bus-mastering authority require explicit grants and safe teardown/quiescence.
- **DRV-004:** Driver restart, device reset, and resource reclamation are independent.
- **DRV-005:** Unknown DMA/device state prevents memory reuse.

## 11. Required tests

- rejection before Accept leaves caller ownership intact;
- caller exit after Accept does not prematurely reclaim request buffers;
- completion/cancellation race publishes one terminal result;
- partial completion followed by cancellation;
- completion consumer exits before completion;
- driver crash while DMA may remain active;
- device removal with pending and in-flight requests;
- restart without reset and reset with explicit authorization;
- unsupported required feature fails bind;
- IOMMU mapping teardown timeout quarantines affected memory;
- discovery or binding without a hardware grant is denied;
- direct MMIO access is confined to the granted range and rights (when such mapping support is implemented);
- grant revocation with in-flight MMIO/interrupt/DMA activity does not reclaim resources before safe quiescence.
