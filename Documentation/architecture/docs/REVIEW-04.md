# Ferrum — P0 Contract Closure Review 04

**Status:** Document-level review completed; technical feasibility review still required.  
**Reviewed:** AC-00–AC-09, with focus on AC-09.  
**Baseline:** ADR-01–ADR-28 accepted.  
**Implementation:** None.

## 1. Result

AC-09 provides a concrete proposed answer for every P0 item identified in REVIEW-03. The selected semantics are consistent with the accepted resource-centric, capability-secure, explicit-lifecycle architecture.

No new architectural contradiction was identified in the reviewed text. The P0 set is therefore considered **closed at the design-definition level**, not frozen for implementation.

## 2. Closure matrix

| P0 area | Proposed resolution | Remaining implementation proof |
|---|---|---|
| Capability revocation | Descendant-lineage revocation; revalidate before effect commit | Efficient lineage representation and race tests |
| Operation leases | Lease pins lifetime, not authority; revalidate at commit boundaries | Lease expiry and cancellation behavior |
| Handle concurrency | Live → Closing → Vacant(next generation); in-flight refs; retire on generation wrap | Lock/interrupt discipline and memory ordering |
| Process/Domain teardown | Stop admission, revoke, terminate Threads, drain operations, detach mappings, reclaim by proof | Deadlock-free teardown and kernel cleanup references |
| TLB/reclamation | Single-core serialized invalidation; future SMP requires shootdown acknowledgements | x86_64 page-table/TLB implementation and global mapping rules |
| IPC transfer | Pre-reserve; single commit; Channel owns post-commit resolution | Atomic queue/Capability commit and receiver-close races |
| I/O completion | Durable Completion Queue reference held for accepted requests | Queue close, owner exit, and bounded orphan-record recovery |
| DMA quiescence | Device-class evidence; driver crash is insufficient; unknown state quarantines | Per-device stop/drain/reset proof and IOMMU integration |
| Boot validation | Adapter structural validation plus Kernel semantic validation | Exact memory-map precedence and early boot data inventory |
| Syscall boundary | x86_64 SYSCALL register convention; staged user-copy validation | Entry assembly, error table, structure layouts, fault-safe copy helpers |

## 3. Consistency findings

### F-01 — Revocation and operation lifetime

AC-09 correctly separates the authority lifetime from the resource lifetime. An operation lease may keep a resource alive but cannot authorize a post-revocation effect. This preserves AC-01's effect-boundary validation rule.

### F-02 — Close and reclamation

The Handle slot protocol and memory reclamation protocol both require invalidation before reuse. This is consistent with the global stale-identity and quarantine invariants.

### F-03 — Teardown and accepted I/O

Process/Domain teardown does not cancel accepted I/O by implication. AC-05 and AC-09 retain the request/completion obligation with the I/O owner and completion sink. This avoids use-after-free caused by caller exit.

### F-04 — Capability transfer

The Channel becomes the transfer owner at commit. A post-commit receiver failure does not restore moved authority to the sender, avoiding duplicate grants. The resource itself is not implicitly destroyed.

### F-05 — Device uncertainty

The DMA contract correctly treats driver death, failed IOMMU invalidation, and unknown hardware state as insufficient evidence for reuse. This matches the Preserve/Quarantine rule.

### F-06 — ABI maturity

The x86_64 register convention is now selected as an experimental contract. Syscall numbers, exact structure layouts, and final numeric error assignments remain open and must not be inferred from this register-level choice.

## 4. P1 work remaining

These items are intentionally outside P0 closure:
- scheduler priority/fairness parameters and starvation thresholds;
- timer source and failover selection;
- per-Channel queue and message limits;
- IPC IDL and service protocol encoding;
- device-family driver contracts and cancellation guarantees;
- service graph backoff and degraded-state policy;
- secure authorization surface and secure-attention design;
- signing, key rotation, package recovery, and Secure Boot release policy;
- audit retention/export policy.

## 5. P2 deferred work

Filesystem format and namespace, network APIs, compositor/GPU protocols, audio latency, input focus/injection, dynamic linking, POSIX compatibility, SMP implementation, and broad physical hardware support remain deferred to later product contracts.

## 6. Required next gate

Before implementation planning, conduct a focused feasibility review of:
1. Handle synchronization and generation protection;
2. x86_64 TLB invalidation and Address Space activation;
3. user-pointer copy/fault containment at syscall entry;
4. DMA quiescence for the first supported device class;
5. IPC transfer atomicity and completion queue closure.

The first three are Kernel-core blockers. DMA and I/O completion become blockers when the corresponding device/I/O slice is introduced.

## 7. Disposition

- AC-00–AC-09: proposed contract baseline.
- P0 design questions: closed at proposed design level.
- P0 technical feasibility: pending focused review.
- P1/P2: deferred as listed.
- ADR-01–ADR-28: unchanged and accepted.
- No implementation or ABI freeze authorized.

**Conclusion:** Architecture Contract Definition has completed its first design pass and P0 semantic closure. The next phase is technical feasibility review, followed by contract freeze decisions—not immediate broad Kernel implementation.
