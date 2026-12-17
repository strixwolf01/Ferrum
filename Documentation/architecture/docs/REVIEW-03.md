# Ferrum — Architecture Contract Consistency Review 03

**Status:** Completed document-level consistency review; submitted for project-owner review.  
**Baseline:** ADR-01–ADR-28 accepted.  
**Reviewed set:** AC-00–AC-08.  
**Implementation:** Not performed or authorized by this review.

## 1. Executive result

The proposed contract set is internally coherent at the architecture-boundary level. No direct contradiction was identified between the contracts and ADR-01–ADR-28 during this review.

The set consistently preserves:
- resource-specific identity and semantics;
- Handle/Capability/Identity/Ownership separation;
- Process/Execution Domain/Thread/Address Space separation;
- bounded asynchronous IPC;
- distinct IPC and I/O responsibilities;
- explicit lifecycle ownership;
- conservative memory/DMA reclamation;
- single-core and virtual-first development;
- experimental ABI until vertical-slice evidence exists.

**Result:** Suitable for focused technical review and refinement. Not yet suitable for contract freeze or implementation without resolving the P0 questions below.

## 2. Reviewed documents

| Contract | Area | Review result |
|---|---|---|
| AC-00 | Governance and cross-contract invariants | Consistent; establishes status and change-control rules |
| AC-01 | Identity, Handle, Capability, Ownership | Consistent with ADR-05/06/13/17/18 |
| AC-02 | Process, Domain, Thread | Consistent with ADR-07/13/17/22 |
| AC-03 | Physical/virtual memory | Consistent with ADR-08/13/19/24/26/27 |
| AC-04 | IPC and synchronization | Consistent with ADR-06/09/13/20 |
| AC-05 | I/O and drivers | Consistent with ADR-04/11/13/20/21 |
| AC-06 | Boot, Platform, Interrupts, Scheduler | Consistent with ADR-10/12/14/22/23/25/26/27 |
| AC-07 | Userspace, ABI, security, recovery | Consistent with ADR-03/06/15/16/24/25/28 |
| AC-08 | Vertical slice and verification | Validates the selected architecture without expanding first-slice scope |

## 3. Cross-contract checks

### 3.1 Authority and lifetime

AC-01 is the authority source of truth. AC-02, AC-03, AC-04, AC-05, and AC-07 defer to it for Capability validation, transfer, revocation, and ownership distinctions. No other contract makes Handle possession or parent-child relation an authority grant.

### 3.2 Execution and resource lifetime

AC-02 distinguishes execution termination from resource reclamation. AC-03 and AC-05 preserve backing memory when mapping, pin, device, or DMA quiescence is uncertain. This is consistent with the global Preserve/Quarantine rule.

### 3.3 IPC and I/O

AC-04 owns inter-domain communication and bounded message transport. AC-05 owns accepted I/O request lifecycle and device-family result semantics. Shared terms such as completion, cancellation, and request identity do not merge their ownership models.

### 3.4 Kernel and Userspace

AC-06/07 preserve the separation between Kernel mechanism and Userspace policy. Service Supervisor does not become a universal resource owner; Kernel remains the enforcement point for Capability and memory safety.

### 3.5 First-slice scope

AC-08 does not require filesystem, network, GUI, audio, physical drivers, SMP, dynamic linking, or POSIX compatibility for the first vertical slice. This is consistent with the virtual-first, incremental architecture.

## 4. P0 questions before contract freeze

These are technical refinements, not reasons to reopen the accepted architecture:

1. **Capability revocation closure:** Define whether revocation propagates to all derived descendants, selected descendants, or only future use through a revocation lineage. Define the synchronization point and in-flight operation rule.
2. **Operation lease semantics:** Define whether a lease preserves authority through a bounded operation, what revocation can interrupt, and how lease expiry is observed.
3. **Handle lookup memory ordering:** Specify the atomic state transition and memory-ordering requirements for Lookup/Close/slot reuse. Include generation wrap policy.
4. **Process/Domain teardown ordering:** Specify the exact ordering among Process exit, Domain admission close, Thread termination, Handle invalidation, and resource-owner cleanup.
5. **Address Space activation and TLB protocol:** Define active/inactive Address Space behavior, concurrent invalidation rules, and the proof required before physical frame reuse. SMP details may remain deferred, but the single-core contract must be exact.
6. **IPC transfer commit boundary:** Specify when a queued message carrying a Capability becomes committed, including endpoint closure and receiver loss at each transition.
7. **Accepted I/O completion ownership:** Define the durable owner of completion records after the original caller or completion consumer exits, including bounded retention and cleanup.
8. **DMA/device quiescence evidence:** Define which device/driver signals are sufficient to establish DMA stopped and which failures force permanent or administratively recoverable quarantine.
9. **Boot Contract trust boundary:** Define which fields are validated by the adapter and revalidated by Kernel, and which memory ranges are retained or copied before early boot data is reclaimed.
10. **Syscall boundary:** Before ABI implementation, specify the calling convention, pointer validation model, error namespace, and structure-version rules in one normative document.

## 5. P1 questions before Developer Desktop

- exact scheduler priority classes, fairness accounting, and starvation thresholds;
- timer source selection and clocksource failover;
- per-Channel and per-sender queue sizing;
- message framing and service protocol IDL;
- Driver Contract feature negotiation and device-family adapters;
- device removal behavior for each first supported class;
- service graph restart/backoff limits;
- secure authorization UI and secure attention boundary;
- package signing, key rotation, and recovery environment;
- audit retention and export policy.

## 6. P2 deferred product contracts

- filesystem namespace and writable filesystem crash consistency;
- network socket and policy APIs;
- compositor surface protocol and GPU command validation;
- audio clocking/latency contract;
- input focus and injection policy;
- dynamic linking;
- POSIX compatibility;
- SMP and advanced scheduling;
- broad physical hardware support.

## 7. Recommended freeze sequence

1. Freeze AC-01 authority and Handle concurrency rules.
2. Freeze AC-02 Process/Domain/Thread commit and teardown ordering.
3. Freeze AC-03 Address Space, mapping, TLB, and reclamation rules.
4. Freeze AC-04 IPC queue, transfer, wait, and peer-failure semantics.
5. Freeze AC-05 request acceptance, completion, cancellation, and DMA teardown.
6. Freeze AC-06 boot validation, interrupt safety, timer, and single-core scheduler.
7. Freeze the minimum AC-07 syscall/Runtime boundary required by AC-08.
8. Execute AC-08 end-to-end verification and only then consider ABI stabilization.

A contract may be frozen independently when its dependencies are stable. No global freeze is required for unrelated desktop service APIs.

## 8. Final disposition

- ADR-01–ADR-28 remain accepted and unchanged.
- AC-00–AC-08 remain proposed technical contracts.
- README and Architecture Overview now point to the contract set and distinguish accepted architecture from proposed contract detail.
- No implementation, ABI freeze, or new architecture ADR was created.
- The next design task is to resolve the P0 questions as contract amendments, then conduct a second technical review before implementation planning.

**Review conclusion:** Architecture Contract Definition has a complete first-pass document set. It is ready for owner review and targeted technical refinement, not implementation freeze.


## 9. P0 closure addendum

The ten P0 questions listed in this review have received explicit proposed resolutions in [AC-09 — P0 Contract Closure Decisions](CONTRACTS/09-p0-closure.md).

The selected defaults cover Capability revocation lineage, operation leases, Handle lookup/close ordering, Process/Domain teardown ordering, single-core TLB invalidation and future shootdown requirements, IPC transfer commit, durable I/O completion ownership, DMA quiescence evidence, Boot Contract validation, and the initial x86_64 syscall register convention.

**Updated disposition:**
- P0 questions: closed at proposed design level; technical feasibility review remains required.
- P1 questions: remain open for Developer Desktop contracts.
- P2 product contracts: remain intentionally deferred.
- AC-00–AC-09: proposed; none is frozen by this addendum.
- Implementation remains unauthorized by these design documents.
