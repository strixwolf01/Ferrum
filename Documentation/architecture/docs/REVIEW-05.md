# Ferrum Kernel — Kernel-Core Technical Feasibility Review 05

**Status:** Completed document-level feasibility review; implementation-level proof remains pending.  
**Reviewed:** AC-00–AC-10 and ADR-01–ADR-28.  
**Scope:** First single-core x86_64 Kernel slice.  
**Builds/tests/hardware:** Not run. No implementation was performed.

## 1. Executive conclusion

The accepted Ferrum Kernel architecture is feasible as an incremental, virtual-first, single-core x86_64 Kernel development effort. It does not require an architectural redesign. However, the initial AC-01–AC-09 contracts left several low-level rules implicit. AC-10 records the feasibility findings and the corresponding amendments have now been applied to AC-01, AC-03, AC-04, AC-05, AC-06, and AC-07.

The result is a more implementable contract baseline, not a proof that code already satisfies it.

## 2. Feasibility findings and closure

| Finding | Risk identified | Contract disposition |
|---|---|---|
| FZ-01 Synchronization | Single-core locks can deadlock through preemption or IRQ re-entry | AC-06 now distinguishes preemption-disabled and IRQ-safe locks, forbids blocking while locked, and requires lock ranks |
| FZ-02 Handle/Capability ordering | Revocation could race an effect commit; self-close could wait on itself | AC-01 now separates lifetime leases from authority and defines deferred/rejected self-close |
| FZ-03 TLB | Inactive Address Space and global translation behavior was underspecified | AC-03 now disables PCID, uses ordinary CR3 flush behavior, keeps user mappings non-global, and keeps Kernel upper-half mappings immutable |
| FZ-04 Syscall/user memory | SYSCALL does not switch stacks; pointer checks alone are not fault-safe | AC-07 now specifies entry/return, NMI-safe GS transition, pinned fault-contained copy, and post-commit copyout semantics |
| FZ-05 IPC/completion | Transfer could deadlock or fail after commit; caller exit could lose completion | AC-04 now reserves queue and receiver Handle capacity with lock ordering; AC-05 reserves terminal-record capacity at Accept |
| FZ-06 Boot/DMA | Ambiguous overlapping map ranges could become Free; early DMA scope was too broad | AC-06 gives reserved/unknown ranges precedence; first slice grants no untrusted DMA authority |

## 3. Technical observations

### 3.1 Single-core is simpler, not lock-free

A single-core Kernel can avoid SMP locking complexity, but it still needs protection from preemption and interrupt re-entry. A task-context critical section must not be held while the task blocks, and an IRQ handler must not acquire a lock held by the interrupted context. The new lock classes and lock-rank rule address this at the contract level.

### 3.2 Revocation has a real linearization point

A lifetime lease cannot preserve permission after revocation. AC-01 now states that authority is revalidated at every externally visible or irreversible commit. The Kernel must serialize the final check with revocation state so the result is unambiguous.

### 3.3 First-slice TLB protocol is deliberately conservative

Disabling PCID and avoiding global user mappings makes the single-core proof tractable. Ordinary CR3 activation flushes stale non-global translations; active Address Space mutations still require local invalidation before completion. Mutable global Kernel mappings are excluded from the first slice.

### 3.4 Syscall entry is an assembly-level safety boundary

The register convention alone is insufficient. The entry stub must establish trusted GS and Kernel stack state, and the NMI path must handle the swapgs transition window. User memory must be pinned and copied through fault-contained helpers; canonical-address checks alone are not enough.

### 3.5 Commit capacity must exist before Accept/commit

IPC reserves queue and receiver Handle capacity before moving authority. I/O reserves one terminal completion record at Request Accept. These reservations prevent an accepted operation from later having no bounded place to report its terminal result.

### 3.6 Conservative boot classification is mandatory

Unknown or conflicting memory-map ranges remain reserved. The first slice does not enable untrusted physical DMA. This keeps memory reclamation independent of unverified device behavior.

## 4. Updated contract status

- AC-01–AC-04: frozen for the first-slice scope.
- AC-06: frozen for first-slice architecture/safety boundaries; hardware details remain open.
- AC-07: partially frozen for syscall entry/return and user-copy constraints.
- AC-05 and non-core AC-07 sections: proposed/deferred.
- Kernel-core implementation proof: pending.
- First-slice DMA: explicitly excluded.
- SMP, PCID, dynamic linking, filesystem, network, graphics, and audio: deferred.
- ADR-01–ADR-29: accepted; ADR-29 clarifies project identity and current development scope without changing technical feasibility findings.

## 5. Required implementation gates

Before declaring Kernel-core contracts frozen, implementation review must demonstrate:
1. lock-rank and no-blocking-while-locked assertions;
2. Handle Close/Lookup and Capability revoke/commit race tests;
3. active/inactive Address Space TLB invalidation tests with PCID disabled;
4. syscall entry/return assembly review, including NMI transition handling;
5. user-copy fault containment and pin lifetime tests;
6. IPC transfer failure injection at every reservation/commit boundary;
7. Completion Queue/recovery-ledger saturation behavior;
8. boot memory-map overlap and overflow property tests.

These are test obligations, not tests claimed as already passed.

## 6. Disposition

**Technical feasibility:** Accepted for the scoped first single-core x86_64 design, subject to the constraints above.  
**Contract freeze:** Not yet approved.  
**Implementation:** Not started or authorized by this review.  
**Next gate:** Implement against [FREEZE-01 — Kernel-Core First-Slice Contract Freeze](CONTRACTS/FREEZE-01-kernel-core.md), then satisfy the AC-08 verification matrix. Device/I/O contracts remain a later gate.

The architecture work is ready to transition from broad design to implementation planning only after the owner accepts the amended contracts. This review does not itself authorize code changes.
