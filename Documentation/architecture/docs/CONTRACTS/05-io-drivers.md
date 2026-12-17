# AC-05 — I/O and Driver Framework

**Status:** Proposed contract.  
**Architecture:** ADR-04, ADR-11, ADR-13, ADR-20, ADR-21, ADR-24, ADR-26.  
**Owners:** I/O Manager for generic request mechanics; Device Subsystems for device semantics; Driver Framework for binding and lifecycle coordination.

## 1. Responsibility boundaries

### I/O Manager
Owns generic I/O request lifecycle mechanics: request identity, submission state, generic queue/completion coordination, cancellation request tracking, and reporting of terminal results.

It does not own filesystem, network, storage-volume, USB, GPU, audio, or other device-family semantics.

### Device Subsystem
Owns device-family meaning: operation types, validation, ordering requirements, device state, recovery policy, and interpretation of partial completion. It selects and coordinates the appropriate driver contract.

### Driver Framework
Owns registration, binding, resource assignment, request handoff, completion reporting, cancellation coordination, failure reporting, and teardown. It does not erase differences between device families.

### Driver
Executes the assigned device-specific work with only explicitly granted resources and authority. User Mode is preferred when practical. Kernel Mode requires a documented hardware, latency, trust, or performance justification.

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

User Mode Driver is the default when isolation is practical. A driver receives only the memory, interrupt/event, DMA mapping, register access, and device-control authority required for its assigned function.

Kernel Mode Driver admission requires a written justification and a threat/lifecycle review. A kernel-mode driver is not trusted merely because it executes in Kernel Mode; it remains constrained by internal contracts and validation.

Interrupt delivery and DMA access are explicit grants. Untrusted DMA must be constrained by IOMMU or equivalent platform isolation before it is enabled.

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
- **DRV-003:** User Mode is preferred; Kernel Mode requires justification.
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
- IOMMU mapping teardown timeout quarantines affected memory.
