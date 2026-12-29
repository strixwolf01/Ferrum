# Ferrum Kernel — Kernel-Core First-Slice Contract Freeze 01

**Decision:** Frozen for the first vertical-slice implementation scope.  
**Authority:** Project-owner instruction to complete the architecture/contract work; architecture baseline ADR-01–ADR-43, including the owner-approved WP-13 amendment dated 2026-12-29.  
**Review basis:** AC-00–AC-10 and REVIEW-03–REVIEW-05.  
**Implementation evidence:** Not claimed. No code, builds, hardware tests, or CI runs are part of this freeze decision.

## 1. Decision

This freeze governs the Kernel capability slice of Ferrum Kernel. It does not assert that a complete operating system exists or is being delivered in this milestone. Project identity and current development scope are defined by ADR-29.

The Kernel-core contracts required to implement the first single-core x86_64 vertical slice are now frozen at the design-contract level.

This freeze is deliberately scoped. It does not freeze the entire desktop architecture, every device protocol, or a production-stable public ABI. It freezes the invariants and first-slice mechanisms that would be expensive or unsafe to reinterpret during implementation.

A change to a frozen invariant, trust boundary, authority rule, lifecycle commit point, or reclamation proof requires:
1. a documented change proposal;
2. impact analysis across dependent contracts;
3. tests or a concrete test plan showing the old and new behavior;
4. approval from affected subsystem owners;
5. an ADR update/new ADR when the architectural commitment changes.

Representation-only changes that preserve every frozen invariant may be made within the subsystem implementation and recorded in its implementation design.

## 2. Frozen contract scope

### AC-01 — Identity, Handle, Capability and Ownership

**Frozen for first-slice scope.**

Frozen semantics:
- Handle is a Domain-local reference and never authority.
- Capability is the authority token; identity and ownership are distinct.
- Capability rights and scope are validated at sensitive effect commit.
- Derivation cannot broaden authority.
- Move and Derive remain distinct, with one unambiguous commit point.
- Revocation invalidates the revoked lineage and descendants.
- Operation leases protect resource lifetime, not revoked authority.
- Handle Close blocks new lookups before draining existing references.
- Slot reuse requires drained references and generation advancement; generation wrap retires the slot.
- Self-close cannot wait synchronously for its own operation reference.
- Unknown resource reclamation state means Preserve/Quarantine.

Not frozen: exact Handle bit layout, slot counts, internal Capability representation, and optimized lock-free algorithms.

### AC-02 — Process, Execution Domain and Thread

**Frozen for first-slice scope.**

Frozen semantics:
- Process is a lifecycle/management entity, not implicitly the authority boundary.
- Execution Domain owns Capability Space and primary Handle Table.
- Thread is an independently scheduled CPU execution unit.
- Initial one-Domain-per-Process is a product simplification, not a foundational type invariant.
- Process creation uses staged construction and one Publish/Commit point.
- No Thread becomes runnable before commit.
- Domain Closing stops new admission before revocation/drain/reclamation.
- Thread exit and Process execution exit are distinct from external resource reclamation.
- Kernel workers do not inherit User authority.
- Wait queues are subsystem-owned; timeout is monotonic and terminal wait result is unambiguous.

Not frozen: exact Process/Thread structure layout, scheduler data structures, and future multi-Domain policy.

### AC-03 — Physical and Virtual Memory

**Frozen for first-slice scope.**

Frozen semantics:
- PMM allocation and resource lifecycle ownership are distinct.
- Address Space is built privately and published only after validation.
- Kernel mappings are not user-mutable.
- W^X is mandatory; user mappings are non-global.
- Reclamation requires mapping removal, required invalidation, pin/reference release, and applicable device quiescence.
- Unknown/timeout/inconsistent reclamation state cannot transition to Free.
- PCID is disabled; ordinary CR3 activation behavior is used without no-flush optimization.
- Active Address Space mutations perform required local invalidation before completion.
- Inactive Address Space changes are made safe before its next user execution through ordinary CR3 activation.
- Kernel upper-half mappings are immutable after initial activation for the first slice.

Not frozen: PCID/INVPCID, SMP shootdown implementation, lazy TLB, general demand paging, COW, and exact PMM/VMM data structures.

### AC-04 — IPC and Synchronization

**Frozen for first-slice scope.**

Frozen semantics:
- Point-to-point bounded Channels; no universal multi-peer broker.
- Async-first submission and explicit terminal outcomes.
- Queue-full/backpressure means no transfer commit.
- Capability transfer reserves queue capacity and receiver-local Handle capacity before commit.
- Transfer commit has one unambiguous owner; sender authority is not duplicated or silently restored after commit.
- Receiver cannot observe the message before its local Handle/authority is installed.
- Waits use monotonic deadlines and one terminal result.
- No exactly-once semantic operation promise is implied by message delivery.
- First-slice payload transfer is bounded and copy-based.

Not frozen: exact wire encoding, numeric queue limits, service protocol IDL, and zero-copy/shared-memory optimizations.

### AC-06 — Boot, Platform, Interrupts and Scheduler

**Frozen for first-slice scope, with hardware-selection details deferred.**

Frozen semantics:
- Kernel consumes a normalized Boot Contract, not Limine-specific structures.
- Adapter performs safe structural parsing; Kernel revalidates semantic memory/ownership invariants.
- Reserved, device, unusable, and unknown memory classifications take precedence over usable RAM.
- Ambiguous memory ranges remain reserved.
- Boot memory is reclaimed region-by-region only after all consumers release it.
- Hard interrupt work is bounded and non-blocking.
- Task-context locks and IRQ-safe locks are distinct; no blocking while holding a lock.
- Lock ranks are documented; no same-core spin waiting for a preempted owner.
- First Scheduler is single-core and preemptive.
- Scheduler does not own Thread lifecycle, resource authority, or wait conditions.
- CPU capability readiness uses separate compiler, hardware, control/extended-state, per-CPU publication, and per-Thread ownership gates; generic soft-float Baseline remains mandatory and `target-cpu=native`/global SIMD enablement is prohibited.
- Kernel `#NM` is fatal (no lazy switching); HardIRQ, NMI, `#DF`, `#MC`, and panic/fatal paths do not assume FP/SIMD availability.
- Kernel FP/SIMD use requires the non-reentrant, non-blocking `KernelFpuGuard` with required IF/preemption invariants.
- Every relevant context switch eagerly saves/restores per-Thread FP/SIMD state before the GPR-only switch boundary with IF=0; Kernel-only transitions restore deterministic clean state.
- `SaveMode::None` retains `CR0.TS=1` and denies normal Ring 3 admission.

Not frozen: exact CPU feature matrix, timer/clocksource selection and failover, priority values, fairness parameters, and SMP behavior.

### AC-07 — Userspace, ABI, Security and Recovery

**Partially frozen.**

Frozen subset:
- Initial x86_64 syscall register convention in AC-09.
- Syscall entry must establish trusted GS and Kernel stack state before ordinary Kernel code.
- NMI entry must handle the swapgs transition window.
- SYSRETQ is permitted only for validated user return state; IRETQ fallback exists.
- User pointers are untrusted; bounded copy uses pinned pages and fault-contained helpers.
- No raw user pointer survives asynchronous submission.
- Output-copy failure after a committed side effect does not imply rollback.
- FP/SIMD-capable Ring 3 Threads own independent state preserved across syscall and privilege transitions; generic soft-float Kernel entry/return paths do not clobber that state.
- Ring 3 function entry obeys System V AMD64 stack alignment (`RSP % 16 == 8` at `_start`).
- New User Threads receive deterministic clean x87/MXCSR/vector state, including the applicable AMD x87 error-pointer mitigation.
- Ring 3 `#MF`, `#XM`, `#UD`, and `#NM` faults use bounded metadata-only `TerminateUser` containment and full Process/Domain teardown; corresponding Kernel faults are fatal.

Not frozen:
- syscall numbers, final error number assignments, exact structure layouts;
- service protocols, package/update policy, POSIX compatibility;
- dynamic linking and public ABI stability.

### 2.1 Owner-approved WP-13 amendment (2026-12-29)

The project owner explicitly approved OD-1, OD-2, and OD-3 for WP-13: ADR-43 is accepted; the scoped AC-06 and AC-07 addenda listed above are authorized and incorporated; and the maximum supported XSAVE state area is fixed at 4096 bytes. This is a bounded amendment to the relevant CPU/FP/SIMD and Ring 3 safety clauses only. All other FREEZE-01 semantics remain unchanged; this amendment does not authorize unrelated contract redesign, SMP, AVX-512 execution, or public ABI stabilization.

## 3. Explicitly not frozen

### AC-05 — I/O and Driver Framework

Remains proposed. The first vertical slice does not require physical I/O or a DMA-capable driver. The generic request/completion contract is retained for later review. Per-device cancellation, reset, and DMA quiescence require device-class evidence.

### AC-08 — Vertical Slice and Verification

Remains the acceptance plan. Its first-slice scope and invariant test obligations are binding for the milestone, but no test is claimed as executed or passed.

### AC-09 and AC-10

Remain decision/feasibility records. Their adopted constraints are incorporated into the frozen contract sections above. They are not independent implementation APIs.

## 4. First vertical-slice implementation boundary

The first implementation may proceed only within this path:

`Boot → Kernel → Process → Execution Domain → Thread → Capability → bounded IPC → one Userspace diagnostic service → failure reporting`

Required demonstrations:
- valid and denied Capability use;
- Handle-only denial;
- revocation-before-effect rejection;
- staged Process/Thread publication;
- bounded IPC success and backpressure;
- transfer commit and peer-loss behavior;
- Thread/Process exit without false resource reclamation;
- Preserve/Quarantine behavior;
- bounded diagnostics with correlation identity.

Explicitly excluded: filesystem, network, GUI/compositor, audio, physical DMA, general device drivers, dynamic linking, POSIX compatibility, and SMP.

## 5. Required implementation sequence

1. Kernel entry, Boot Contract validation, conservative memory map, early diagnostics.
2. Physical memory accounting and protected Address Space construction.
3. Single-core synchronization primitives and interrupt/preemption discipline.
4. Handle Table and Capability lineage/revocation core.
5. Process/Domain/Thread staged lifecycle and scheduler.
6. Bounded point-to-point IPC and transfer commit.
7. Native Userspace Runtime bootstrap and diagnostic service.
8. Positive, negative, race, fault-injection, and QEMU/OVMF integration tests required by AC-08.

A stage cannot be declared complete solely because its happy path works. Its relevant denial, teardown, exhaustion, and stale-identity tests must also pass.

## 6. Freeze exit and reopening rules

A frozen contract may be reopened only for:
- a demonstrated contradiction or unsafe implementation result;
- a hardware/architecture fact that invalidates an assumption;
- a required feature that cannot be implemented without changing the contract;
- a security or correctness defect.

Performance preference alone is insufficient to reopen a frozen invariant. Optimization must preserve the frozen semantics and provide measurements.

## 7. Final disposition

- **Kernel-core first-slice contract subset:** Frozen at design level.
- **AC-05 and remaining non-core portions of AC-07:** Proposed/deferred.
- **ABI compatibility promise:** Not frozen.
- **Implementation and tests:** Not performed by this decision.
- **Architecture ADR-01–ADR-43:** Accepted; ADR-43 adds the owner-approved WP-13 CPU/FP/SIMD policy without changing unrelated architecture scope.

This is the implementation contract boundary for the first vertical slice. It authorizes planning and implementation against the frozen subset; it does not claim that implementation is complete or validated.
