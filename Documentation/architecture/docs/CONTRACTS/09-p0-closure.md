# AC-09 — P0 Contract Closure Decisions

**Status:** Proposed normative refinements; requires technical review before freeze.  
**Parent contracts:** AC-01 through AC-07.  
**Purpose:** Resolve the P0 questions listed in REVIEW-03 without changing ADR-01–ADR-28.

This document chooses concrete default semantics for the first single-core x86_64 implementation. It does not claim that SMP, dynamic linking, or a production device stack is implemented. Where future SMP behavior is mentioned, it is a compatibility direction, not a first-slice requirement.

## 1. Capability revocation closure

### Decision

Capability derivation forms a revocation lineage. Revoking a Capability invalidates that Capability and all descendants derived from it. Revoking an ancestor therefore closes the entire descendant subtree.

A derived Capability may be independently revoked without revoking its ancestors or siblings.

The implementation must be able to determine whether a Capability's lineage is still valid at the sensitive effect boundary. A lineage identifier plus revocation generation/epoch is the preferred initial representation; the exact storage layout is implementation-specific.

### Semantics

- Revocation prevents new operations and new commits that require the revoked authority.
- Revocation does not undo effects already committed before the revocation linearization point.
- In-flight operations must revalidate before each externally visible or irreversible commit point.
- A resource owner may continue internal teardown using a Kernel-only cleanup reference; this is not user authority and cannot be exposed to a User Domain.
- Revocation completion is reported only after future validations are guaranteed to fail. It need not wait for unrelated resource destruction.

**Invariant CAP-REV-001:** Revoking a Capability invalidates every descendant in its derivation lineage.  
**Invariant CAP-REV-002:** No effect may commit after its required authority has been revoked.

## 2. Operation lease semantics

### Decision

An operation lease protects resource lifetime and records the authority context under which an operation began. It is not a permanent authorization snapshot and does not override revocation.

A lease has:
- a resource reference that prevents premature reclamation;
- the originating Capability lineage/generation;
- an explicit operation scope;
- a bounded lifetime or explicit completion/cancellation path.

Before every externally visible or irreversible effect, the operation checks that its authority remains valid. If revoked, it stops at the next safe boundary and reports Revoked/Cancelled/Partial according to the operation contract.

Leases must not be indefinitely renewable by an untrusted caller. Resource lifetime protection and permission to commit an effect remain separate.

**Invariant LEASE-001:** A lease prevents reclamation but does not bypass Capability revocation.  
**Invariant LEASE-002:** Every multi-stage operation defines its authority revalidation points.

## 3. Handle Lookup, Close and slot reuse ordering

### Decision

The Handle Table uses a per-table synchronization mechanism protecting slot state, generation, and in-flight lookup references. The first implementation may use a single-core Kernel lock/preemption discipline; the semantic contract must remain compatible with an atomic lock-based implementation for future SMP.

A slot has conceptual states:
`Vacant → Live → Closing → Vacant(next generation)`

Lookup:
1. acquires the table synchronization mechanism;
2. validates slot index, Live state, generation, and Domain ownership;
3. acquires an in-flight operation reference;
4. releases synchronization;
5. performs the resource operation under that reference.

Close:
1. acquires synchronization;
2. transitions Live to Closing, preventing new lookup;
3. releases synchronization;
4. waits/drains existing operation references outside the critical section;
5. completes resource-specific close;
6. increments generation and returns the slot to Vacant only when stale references cannot resolve.

Generation wrap MUST retire the slot permanently rather than permit an old Handle to become valid again. Hard interrupt context does not perform Handle lookup or wait for Handle close.

The synchronization primitive provides the required acquire/release ordering. No caller may rely on plain unsynchronized reads of slot state.

**Invariant HANDLE-ORDER-001:** Close linearizes before any later lookup can succeed.  
**Invariant HANDLE-ORDER-002:** Slot reuse occurs only after in-flight references drain and generation advances.  
**Invariant HANDLE-ORDER-003:** Generation wrap retires the slot; it never silently wraps to a reusable value.

## 4. Process, Domain and Thread teardown ordering

### Decision

Process execution shutdown and resource reclamation are separate phases.

The default order is:

1. Mark Process as Exiting and reject new Process-level Thread creation.
2. Mark each associated Execution Domain Closing and stop new externally initiated operations/grants.
3. Revoke Domain-issued user Capabilities according to lineage rules.
4. Request termination of user Threads and wait for them to reach terminal execution state.
5. Invalidate remaining user Handles and drain in-flight operations according to their owning resource contracts.
6. Detach Address Spaces from Threads and begin mapping teardown.
7. Report Process execution exit independently from outstanding I/O, DMA, or resource-owner cleanup.
8. Complete Domain/Process cleanup only as each subsystem proves quiescence; retain/quarantine uncertain resources.

A small Kernel-only teardown context may perform mandatory cleanup after user authority is revoked. It must be resource-scoped, bounded, and unavailable to user code.

Accepted I/O is not cancelled merely because its originating Process exits. The I/O owner and completion sink follow AC-05.

**Invariant EXIT-ORDER-001:** No new user operation is admitted after Domain Closing linearizes.  
**Invariant EXIT-ORDER-002:** User Threads are no longer executing in an Address Space before that Address Space is reclaimed.  
**Invariant EXIT-ORDER-003:** Process execution exit never certifies external device/DMA quiescence.

## 5. Address Space activation, TLB invalidation and reclamation

### Decision

The first implementation is single-core. Address Space activation and mapping mutation are serialized by the VMM's Address Space synchronization discipline.

On context switch, the Architecture Layer activates the selected Address Space using the architecture-defined translation-root operation. The active Address Space identity is tracked by Kernel state, not inferred from user input.

For the active Address Space, Unmap/Protect must perform the required local invalidation before reporting completion. For an inactive Address Space, the VMM records the mutation and ensures the next activation cannot use stale translations. Global/shared mappings use a separately reviewed invalidation scope.

A physical frame cannot be released until:
- its mapping metadata is removed;
- the relevant local TLB invalidation has completed;
- no pin or operation reference remains;
- any device/IOMMU mapping is invalidated and quiescent.

Future SMP requires a shootdown acknowledgement protocol from every CPU that may retain the translation. A frame remains pending/quarantined until all required acknowledgements arrive. This future requirement does not authorize premature SMP complexity in the first slice.

**Invariant TLB-001:** Unmap completion includes the invalidation required by the active single-core translation context.  
**Invariant TLB-002:** No backing frame is reused before all relevant CPU and device translations are invalidated or proven unreachable.

## 6. IPC Capability-transfer commit boundary

### Decision

The Channel reserves bounded queue capacity before beginning Capability transfer. Transfer has a single commit point protected by the Channel's serialization mechanism.

Before commit:
- sender retains authority;
- no receiver-visible message exists;
- failure releases reservations and leaves sender state unchanged.

At commit:
- the message becomes accepted by the Channel;
- Move authority is removed from the sender and held by the Channel's internal transfer record;
- Derive authority remains with the sender and a narrowed grant is attached to the transfer record;
- the Channel owns delivery or safe disposal of that transfer record.

After commit:
- receiver dequeue atomically installs a new receiver-local Handle before exposing the message's transferred Capability;
- receiver loss or Channel close disposes/revokes the undelivered transferred grant according to the resource contract;
- Move authority is not silently restored to the sender after commit;
- the underlying resource is not destroyed merely because the grant is discarded.

This rule prevents duplicate authority and makes commit status observable even when the peer disappears.

**Invariant XFER-001:** Before commit, sender authority remains unchanged.  
**Invariant XFER-002:** After commit, the Channel owns transfer resolution; sender authority is not implicitly restored.  
**Invariant XFER-003:** Receiver cannot observe a message before its local Handle and authority record are valid.

## 7. I/O completion record ownership

### Decision

Every accepted I/O Request names a valid Completion Queue or equivalent completion sink at submission time. The sink is a resource with an explicit lifecycle owner and bounded capacity.

On Accept, the request owner retains a reference to the completion sink sufficient to publish the terminal result even if the original submitting Thread or Process exits.

Closing the sink:
- stops new submissions;
- does not invalidate completion obligations for already accepted requests;
- enters Closing and remains alive until accepted requests publish terminal results or reach a resource-specific failure/quarantine result;
- permits reclamation only after pending request references and unconsumed completion records are resolved.

Completion records are bounded by queue capacity and per-owner admission limits. The queue owner must consume or explicitly acknowledge terminal records. Expiration/reaping policy must be explicit and auditable; silent overwrite of an unconsumed terminal result is prohibited.

If a sink becomes irrecoverably unavailable, the request owner retains a bounded terminal record in its own recovery accounting and reports delivery failure to the supervisor. It must not forget the request or free buffers still referenced by hardware.

**Invariant IO-COMP-001:** Every accepted request has a durable completion owner.  
**Invariant IO-COMP-002:** Caller exit does not destroy accepted completion obligations.  
**Invariant IO-COMP-003:** A terminal completion is not silently overwritten.

## 8. DMA and device quiescence evidence

### Decision

There is no universal device-independent signal that proves DMA has stopped. Each Device Subsystem defines the evidence required for its device class.

The generic teardown sequence is:
1. stop new request admission;
2. issue device-class stop/drain operation;
3. observe the device/driver-defined completion or idle condition;
4. disable or revoke DMA mappings and perform IOMMU invalidation where available;
5. disable bus mastering or isolate the device when required by platform/device semantics;
6. verify no in-flight operation can reference the memory;
7. only then release pinned memory.

A driver crash is not evidence that the hardware stopped. An IOMMU invalidation request without successful completion is not evidence of quiescence. If the device cannot be trusted to stop or isolation cannot be proven, memory remains quarantined.

Recovery may later reclaim a quarantined resource only after a documented device reset/isolation procedure establishes a fresh safe state. Reset is controlled by the Device Subsystem and must not be attempted blindly.

**Invariant DMA-001:** Driver process death alone never proves DMA quiescence.  
**Invariant DMA-002:** Failed/unknown IOMMU or device drain leaves backing memory quarantined.  
**Invariant DMA-003:** Device reset is a separately authorized recovery operation, not an implicit teardown step.

## 9. Boot Contract validation and early-data lifetime

### Decision

Validation is split across the boot adapter and Kernel trust boundary.

The boot adapter validates source-format safety:
- structure/version availability;
- lengths, alignment, pointer ranges, and bounded strings;
- safe traversal of bootloader-provided tables;
- absence of malformed references before normalization.

The Kernel validates semantic safety:
- memory map ranges are non-overlapping or reconciled under an explicit precedence rule;
- every range is within supported physical-address limits;
- Kernel image, stack, boot data, modules, and reserved regions are not accidentally classified as free;
- virtual addresses and mappings satisfy architecture constraints;
- required modules and configuration data are present and bounded.

Mutable strings and metadata required after early boot are copied into Kernel-owned memory. Large immutable tables may be retained only under an explicit lifetime contract. Framebuffer/MMIO ranges remain reserved while mapped. Bootloader memory is reclaimed per region after all consumers release it.

The Kernel does not trust a normalized pointer merely because the adapter produced it; all address/range invariants are checked again before use.

**Invariant BOOT-VAL-001:** Adapter validation protects parsing; Kernel validation protects semantic trust.  
**Invariant BOOT-VAL-002:** No boot memory range becomes Free until all consumers release it.

## 10. Initial x86_64 syscall boundary

### Decision

The first syscall ABI is a versioned, experimental x86_64 contract using the `SYSCALL` instruction.

Register convention:
- syscall number: `RAX`;
- arguments 1–6: `RDI, RSI, RDX, R10, R8, R9`;
- return status: `RAX` (`0` means success; nonzero values are stable-within-ABI error codes);
- primary scalar result: `RDX` when the syscall definition declares one;
- `RCX` and `R11` are clobbered according to x86_64 `SYSCALL` behavior.

This is a Ferrum-specific ABI choice, not a Linux compatibility promise. The syscall table is versioned and queried through a minimal feature/version mechanism. Unknown syscall numbers and unsupported required flags return explicit errors.

User pointers are untrusted:
- validate canonicality, range, alignment, and permitted access;
- copy input structures into Kernel-owned staging before relying on their contents;
- copy output through validated helpers;
- do not retain raw user pointers across asynchronous operations;
- revalidate or pin through a resource-specific mechanism when asynchronous buffer access is explicitly supported.

Extensible structures begin with `size` and `version` fields. The Kernel rejects undersized, unsupported-version, overflowing, or misaligned structures. Unknown required flags are rejected. Partial completion is represented explicitly rather than overloaded onto a success/error code.

Exact syscall numbers, structure layouts, and final numeric error assignments belong in a dedicated ABI table and remain experimental until AC-08 passes.

**Invariant SYS-001:** Syscall entry uses one documented register convention.  
**Invariant SYS-002:** No raw user pointer is trusted or retained asynchronously without an explicit lifetime contract.  
**Invariant SYS-003:** Unknown required ABI features fail explicitly.

## 11. Updated freeze order

With these decisions, the P0 review items have proposed resolutions. The freeze order is:

1. AC-01 + Sections 1–3 here: authority, leases, Handle concurrency.
2. AC-02 + Section 4: Process/Domain/Thread teardown.
3. AC-03 + Section 5 + Section 8: Address Space/TLB/DMA reclamation.
4. AC-04 + Section 6: IPC transfer commit.
5. AC-05 + Section 7: I/O completion ownership.
6. AC-06 + Section 9: Boot validation and early-data lifetime.
7. AC-07 + Section 10: syscall boundary and Userspace Runtime integration.
8. AC-08: end-to-end verification.

## 12. Status

These choices close the P0 questions at the design level. They remain proposed until reviewed for implementation-level feasibility, especially:
- exact lock/interrupt discipline and memory ordering;
- x86_64 page-table/TLB implementation details;
- device-class DMA stop guarantees;
- syscall entry assembly and user-copy fault handling.

No ADR is changed. No implementation is authorized by this document.
