# AC-10 — Kernel-Core Technical Feasibility Review and Implementation Constraints

**Status:** Feasibility review record. Adopted constraints are incorporated into FREEZE-01; implementation proof remains pending.  
**Reviewed baseline:** AC-00–AC-09 and ADR-01–ADR-28.  
**Scope:** Single-core x86_64 Kernel core and the first vertical slice.  
**Not performed:** No code implementation, build, hardware test, or ABI freeze.

## 1. Executive result

The selected architecture is technically feasible as an incremental single-core x86_64 system, provided the contracts make several implementation constraints explicit. The largest risks are not the high-level entity model; they are synchronization context, translation invalidation, syscall user-memory access, and cross-subsystem commit ordering.

This review identifies six closure areas:
1. uniprocessor synchronization and interrupt/preemption discipline;
2. Handle and Capability linearization points;
3. x86_64 Address Space/TLB behavior with PCID deferred;
4. fault-contained and lifetime-safe user-memory access;
5. IPC transfer and Completion Queue lock/lifetime rules;
6. conservative Boot memory-map normalization and DMA scope.

The recommended first-slice boundary remains viable: no SMP, physical DMA-capable driver, filesystem, network, GUI, or dynamic linker is required.

## 2. Finding FZ-01 — Single-core synchronization model

### Feasibility

A single-core Kernel does not need a general SMP spinlock framework for the first slice. It still needs explicit protection against:
- task preemption while a lock is held;
- interrupt handlers re-entering code protected by a task-context lock;
- nested locks acquired in inconsistent order;
- sleeping or waiting while holding a lock;
- teardown waiting for references while blocking the code that must release them.

### Required first-slice rule

Use a small Kernel synchronization layer with distinct primitives:
- **preemption-disabled lock:** protects state shared by schedulable Kernel contexts; acquisition disables preemption and release restores the prior state.
- **IRQ-safe lock:** for state also accessed by hard interrupt context; acquisition saves and disables local interrupts, then restores the previous interrupt state on release.
- **lock-free/atomic state:** only where the state transition is small and the memory-ordering proof is documented.

A lock must never be held across blocking, scheduling, user copy, device wait, or unbounded work. Hard IRQ handlers must not acquire a task-context-only lock. A lock shared with IRQ context must use the IRQ-safe form, and its critical section must remain bounded.

Define a global lock-rank order for every lock that may nest. A caller must release a lock before waiting for a reference count to drain. Reference-drain waits use a wait queue/condition whose signaling path does not require the lock held by the waiter.

For the first single-core implementation, a preemption-disabled critical section may be implemented by the Kernel's scheduler/interrupt discipline rather than a contended spin loop. Do not introduce a spin loop that can wait for a preempted owner on the same CPU.

**Required tests:** lock-rank assertions; no-sleep-while-locked assertion; interrupt re-entry test; close/drain test proving the releaser can run.

## 3. Finding FZ-02 — Handle and Capability linearization

### Feasibility

AC-09's Handle state machine is implementable with a per-table synchronization mechanism and in-flight references. Capability revocation needs an equally explicit serialization point: otherwise an operation may validate a lineage while revocation concurrently completes and then commit a protected effect.

### Required rule

Every sensitive operation has a **commit validation point**. Immediately before that point, the Kernel validates the Capability lineage under the revocation synchronization mechanism or against a generation protocol that provides equivalent ordering.

Revocation linearizes when the revocation generation/state is changed under the same synchronization protocol. If an operation commits before that point, it is an already-committed effect. If revocation linearizes first, the operation must fail before its effect commits.

A multi-stage operation must release locks between stages and revalidate at each externally visible commit. It must not hold the Capability lock while performing arbitrary resource work.

Handle Close has a separate linearization point: Live → Closing. Lookup that acquires an in-flight reference before that transition may continue under its resource contract; later lookups fail. Slot reuse waits for references to drain and generation advancement.

A close operation invoked by a caller that itself holds an operation reference to the same Handle must not synchronously wait for its own reference. The API must either reject self-close in that context or convert it into deferred close completed after the operation reference is released. The initial syscall/API contract should use deferred close or return a distinct InProgress result.

**Required tests:** revoke-vs-commit ordering; lookup-vs-close ordering; self-close; generation retirement; nested revocation and operation-reference drain.

## 4. Finding FZ-03 — x86_64 Address Space and TLB protocol

### Feasibility

A simple single-core protocol is practical without PCID, INVPCID, or SMP shootdown machinery. The first implementation should deliberately avoid translation optimizations that complicate the proof.

### Required first-slice rule

- PCID is disabled.
- CR3 loads use the ordinary flushing behavior; no no-flush optimization is used.
- User mappings are not marked global.
- The active Address Space identity is tracked by Kernel state.
- Mutations to the active Address Space perform the required local invalidation before completion.
- An inactive Address Space records mapping changes; the next ordinary CR3 activation flushes its non-global stale translations before user execution resumes.
- The Kernel's shared upper-half mappings are immutable after initial activation for the first slice. If a later feature needs to mutate a global Kernel mapping, it requires a separately specified global invalidation protocol.
- Frame reclamation remains blocked until page-table removal, required local invalidation, pins/references, and any device mapping obligations are complete.

This rule is intentionally conservative. PCID, global mapping mutation, lazy TLB, and SMP shootdown are later optimization/architecture contracts, not first-slice prerequisites.

**Required tests:** active unmap; inactive Address Space mutation then reactivation; permission downgrade; stale translation cannot access a reclaimed frame; Kernel-half mutation is rejected after publication.

## 5. Finding FZ-04 — Syscall entry and user-memory access

### Feasibility

The AC-09 register convention is compatible with x86_64 `SYSCALL`. The instruction itself does not switch to a Kernel stack or automatically perform a safe per-thread stack transition. A correct entry path therefore needs a defined stack/GS/interrupt protocol.

### Required entry/return constraints

- Configure `IA32_LSTAR`, `IA32_STAR`, and `IA32_FMASK` consistently with the selected privilege transition.
- The entry stub must switch from user GS state to trusted Kernel per-core state using a reviewed `swapgs` protocol and switch to the current Thread's Kernel stack before calling ordinary Kernel code.
- The NMI entry path must handle an NMI arriving in the narrow transition window before or after `swapgs`, using interrupted privilege state and a reviewed GS-state protocol; it must not blindly assume Kernel GS is active.
- Interrupts remain disabled until trusted Kernel stack and entry state are established. The exact point at which IF may be restored is part of the assembly review.
- `RCX` and `R11` are treated as clobbered.
- Return uses `SYSRETQ` only after validating canonical user RIP/RSP and safe RFLAGS. An `IRETQ` fallback is required for return states not safe for `SYSRETQ`.
- User-controlled selectors, flags, and return addresses are never copied blindly into privileged return state.

### Required user-copy constraints

Canonical-address and range checks alone do not prove that a user page remains mapped or accessible. All syscall input/output memory uses fault-contained copy helpers.

For bounded structures:
1. validate maximum length, arithmetic overflow, alignment, and user range;
2. pin the required user pages through the Address Space contract;
3. copy input into Kernel-owned staging memory;
4. validate the staged structure, not the mutable original;
5. for output, pin destination pages before committing a side effect;
6. copy through a fault-contained helper and release pins.

No raw user pointer is retained by an asynchronous operation. Asynchronous I/O uses copied payloads in the first vertical slice. Later pinned/shared buffers require an explicit resource-specific lifetime contract.

A fault during user copy returns a defined fault result and must not become an unhandled Kernel page fault. If output copy fails after a side effect has committed, the ABI must not imply that the side effect was rolled back; the operation's Request ID/result remains queryable through its completion contract.

**Required tests:** unmapped and noncanonical pointer; concurrent unmap attempt; read-only output page; page-boundary crossing; copy fault containment; invalid return RIP/RSP/RFLAGS; entry with hostile user GS state; no raw pointer surviving asynchronous submission.

## 6. Finding FZ-05 — IPC transfer, lock order and completion lifetime

### Feasibility

The transfer protocol is implementable if queue reservation, Capability movement, and receiver Handle installation have explicit lock ordering and the Channel owns a bounded post-commit transfer record.

### Required lock/transaction rule

The Channel uses a reservation record before transfer commit. The reservation consumes bounded queue capacity but is not receiver-visible.

The implementation defines one global lock order for the participating objects. The initial order is:
1. sender Capability/Handle table state;
2. Channel reservation/queue state;
3. receiver Handle-table installation state.

No path may acquire these in reverse order. Resource-specific preparation that may block occurs outside these locks while a reservation/reference protects the relevant objects. The commit section is bounded and non-blocking. If a required lock cannot be acquired in the permitted context, the operation retries or fails before commit; it must not wait while holding another lock.

After commit, the Channel's transfer record owns the moved grant until it is installed in a receiver-local Handle or safely revoked/disposed. Channel close and peer loss resolve every record exactly once.

### Completion Queue lifetime refinement

A Completion Queue close rejects new submissions but does not erase accepted completion obligations. If the consumer exits, the queue owner may:
- keep the bounded queue alive under its lifecycle owner until the consumer is replaced; or
- transfer undelivered terminal records to a bounded subsystem-owned recovery ledger.

The recovery ledger has a fixed capacity and an explicit overflow policy: stop admitting new requests before the ledger can overflow. It never silently overwrites terminal results. Reaping requires explicit acknowledgement or a documented expiry policy and must not release buffers still referenced by hardware.

**Required tests:** lock-order assertions; peer close during each transfer phase; receiver Handle-table exhaustion; completion consumer exit; recovery ledger saturation; no accepted request loses its terminal record.

## 7. Finding FZ-06 — Boot memory-map normalization and DMA boundary

### Boot memory-map rule

The normalized Boot Contract must use a conservative range algorithm:
- validate address+length arithmetic without overflow;
- reject ranges outside supported physical-address width;
- split ranges at every boundary before reconciliation;
- reserved, unusable, device, and unknown classifications take precedence over usable RAM;
- only ranges proven usable after reconciliation may enter the PMM Free set;
- overlapping usable ranges may be merged only after exact classification and ownership checks;
- kernel image, boot structures, modules, stacks, framebuffer/MMIO, firmware tables retained by consumers, and explicitly reserved ranges remain reserved.

If a conflict cannot be reconciled unambiguously, the affected range remains reserved and a diagnostic is emitted. It is never guessed to be free.

### DMA first-slice boundary

The first vertical slice does not enable physical DMA or grant a userspace driver bus-master access. No DMA-capable untrusted device is brought online before IOMMU isolation and a device-class quiescence contract are validated. QEMU virtual devices used for early boot must use a transport path whose DMA behavior is either disabled or explicitly contained.

The generic AC-09 teardown protocol remains a later prerequisite for the first DMA-capable device class.

**Required tests:** overlapping usable/reserved ranges; arithmetic overflow; unknown range type; retained boot data; untrusted DMA grant rejected without isolation; failed IOMMU invalidation quarantines backing memory.

## 8. Feasibility disposition

| Area | Feasibility | Gate |
|---|---|---|
| Single-core synchronization | Feasible with strict preemption/IRQ and lock-rank rules | Kernel-core blocker until specified |
| Handle/revocation ordering | Feasible with explicit linearization points | Kernel-core blocker until specified |
| TLB protocol | Feasible with PCID disabled and immutable Kernel upper half | Kernel-core blocker until tested |
| Syscall/user-copy | Feasible with reviewed entry assembly and pinned/fault-contained copies | Kernel-core blocker until specified |
| IPC transfer/completion | Feasible with bounded reservation, lock order, and recovery ledger | Vertical-slice blocker |
| Boot memory/DMA | Feasible with conservative map normalization and no untrusted DMA in first slice | Boot blocker; DMA deferred |

## 9. Required contract amendments

Before contract freeze, apply these refinements to:
- AC-01: align operation lease language with revocation-at-commit semantics; define self-close.
- AC-03: specify PCID-disabled first-slice TLB rules and conservative Boot/Frame reclamation relationship.
- AC-04: specify transfer lock order and bounded reservation transaction.
- AC-05: specify bounded completion recovery when the consumer exits.
- AC-06: specify interrupt/preemption lock classes and conservative memory-map normalization.
- AC-07: specify syscall entry/return and pinned fault-contained user-copy rules.

## 10. Final status

The architecture is feasible for a virtual-first, single-core x86_64 implementation. This is a design feasibility conclusion, not proof that code already satisfies it.

The six findings above were incorporated into AC-01, AC-03, AC-04, AC-05, AC-06, and AC-07. The first-slice Kernel-core subset was subsequently frozen by [FREEZE-01](FREEZE-01-kernel-core.md). AC-05 and non-core portions of AC-07 remain proposed/deferred. No implementation, build, hardware validation, or public ABI stabilization is claimed by this review.
