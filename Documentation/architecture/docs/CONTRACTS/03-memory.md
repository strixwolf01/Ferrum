# AC-03 — Physical and Virtual Memory

**Status:** Frozen for the first vertical-slice scope by FREEZE-01. PCID, SMP, COW, and advanced paging remain deferred.  
**Architecture:** ADR-08, ADR-13, ADR-19, ADR-24, ADR-26, ADR-27.  
**Owners:** Physical Memory Manager (PMM), Virtual Memory Manager (VMM), Address Space owner, architecture-specific TLB/IOMMU mechanisms.

## 1. Responsibility boundaries

- **PMM:** tracks physical frame extents and performs physical allocation/accounting. It does not own virtual address spaces or decide process mapping policy.
- **VMM:** owns Address Space construction, page-table state, mapping metadata, permission transitions, and CPU translation invalidation.
- **Address Space:** resource-specific object representing a virtual translation context. Mapping metadata is owned by the Address Space; a universal Mapping Object is not required.
- **Mapping:** a relationship between a virtual range and a backing resource, with permissions and lifetime. It is not automatically an independently discoverable resource.
- **Shared Memory Region:** explicit resource for cross-domain data sharing, with its own authority and mapping lifecycle.
- **Userspace memory services:** may own higher-level allocation policy; they cannot bypass Kernel mapping and authority validation.

## 2. Physical frame ownership

Physical frame allocation and lifecycle ownership are separate concepts. PMM is the allocator/accounting authority, not automatically the lifecycle owner of every allocated frame extent.

A successful allocation returns a typed frame extent reference with explicit ownership/transfer semantics. The allocation result must identify the extent's range/size and generation or equivalent stale-reference protection. Exact representation and granularity remain architecture/implementation details until the memory contract is frozen.

Frame state is tracked by the owning memory subsystem. Conceptual states include:
`Free → Allocated → Pinned/Referenced → ReclaimPending → Free`
A frame may also enter a terminal or administrative `Quarantined` state when safe reclamation cannot be proven.

No frame may transition to Free while any valid mapping, pin, in-flight operation, DMA reference, or required translation invalidation remains outstanding.

## 3. Address Space construction and publication

Address Spaces use build-then-publish:
1. allocate private Address Space state;
2. establish required kernel mappings and architecture invariants;
3. create user mappings with validated backing references and permissions;
4. validate layout, canonicality, alignment, and separation of user/kernel ranges;
5. publish the Address Space only when it is safe for activation.

The Kernel half is controlled by Kernel policy and cannot be modified by an untrusted user request. User mappings cannot overlap protected Kernel ranges or violate architecture-specific address rules.

Address Space destruction first closes admission to new mappings and activations, then removes mappings and performs the required invalidation/quiescence protocol.

## 4. Mapping and permission contract

Map, Unmap, Protect, and Share are semantically distinct operations.

- **Map:** establish a new virtual-to-backing relationship after validating backing authority and requested permissions.
- **Unmap:** remove a relationship and begin translation invalidation/reclamation; it does not itself prove the backing resource is free.
- **Protect:** change permissions under an explicit transition protocol. Permission changes that reduce access must not return success until the architecture-specific visibility/invalidation requirement is satisfied.
- **Share:** create an explicitly authorized mapping relationship for another Domain. It does not silently transfer backing ownership.

W^X is mandatory for executable mappings: a mapping MUST NOT be writable and executable at the same time. NX is used where supported. Permission upgrades require explicit authority and validation; no mapping becomes executable merely because its backing resource is readable.

A mapping reference does not grant ownership of the backing frames. A backing resource's owner and the authority to map it remain distinct.

## 5. Page faults

Page faults are classified before recovery:
- not-present mapping;
- protection/permission violation;
- invalid or non-canonical address;
- reserved-bit/structural page-table fault;
- architecture-specific fault class;
- explicitly supported lazy-resolution class, if enabled by a later contract.

The initial vertical slice does not require general demand paging, automatic stack growth, or Copy-on-Write. Unsupported not-present faults are not silently treated as recoverable. User faults are contained to the relevant execution context where possible; Kernel invariant violations are Kernel failures.

Fault handling in hard interrupt/exception context must not perform unbounded allocation or blocking service calls. Any deferred resolution path must define a bounded handoff and a safe retry protocol.

## 6. Allocation and memory pressure

Kernel allocation is fallible. Callers must handle exhaustion explicitly; allocation failure is not converted into undefined behavior or silent partial initialization.

No allocation is permitted in hard interrupt paths unless a separately reviewed bounded reserve contract explicitly allows it. A small emergency reserve may exist for teardown, recovery, or critical diagnostics; it is not a general-purpose allocation pool.

Memory pressure policy belongs primarily to Userspace services. Kernel enforces hard safety limits and may expose pressure signals, but must remain safe if the policy service is unavailable. Kernel must not depend on a successful userspace reclaim request to preserve memory safety.

Accounting begins subsystem-local with checked arithmetic and explicit limits. A global hierarchical quota manager is not required.

## 7. Pinning, DMA and IOMMU

Pinning creates an explicit lifetime obligation. A pinned extent cannot be reclaimed until all relevant pin references are released.

DMA-capable resources require explicit device authority and a defined mapping lifetime. Untrusted DMA must not access arbitrary physical memory. Where the platform supports IOMMU isolation, DMA mappings are constrained to the authorized region and invalidated during teardown.

A device/driver failure that leaves DMA activity uncertain causes the affected resource to remain quarantined. Process exit or driver restart alone does not prove DMA quiescence.

IOMMU support is not an earliest-boot prerequisite, but no untrusted DMA authority may be granted before appropriate isolation is active.

## 8. Reclamation protocol

Reclamation is multi-stage and resource-specific:

1. **Close admission:** prevent new mappings, pins, transfers, or operations.
2. **Detach:** remove the resource from new ownership/lookup paths.
3. **Unmap:** remove CPU and device mappings as applicable.
4. **Invalidate:** perform required TLB and IOMMU invalidation.
5. **Quiesce:** establish that CPUs, devices, DMA engines, and in-flight operations can no longer reference the resource.
6. **Reconcile:** verify mapping, pin, reference, and accounting state.
7. **Release:** return backing storage to the allocator only after every required condition is proven.

The sequence may be asynchronous. A timeout does not imply quiescence. Unknown or inconsistent state transitions to Preserve/Quarantined, not Free. Retry is permitted only through an idempotent recovery operation that does not reopen unsafe access.

## 9. First-slice x86_64 translation protocol

The initial implementation uses a deliberately conservative single-core translation model:
- PCID is disabled; ordinary CR3 loads are used without the no-flush optimization.
- User mappings are never marked global.
- The active Address Space identity is tracked by Kernel state.
- Unmap/Protect of the active Address Space performs the required local invalidation before reporting completion.
- Mutations to an inactive Address Space are recorded; its next ordinary CR3 activation flushes stale non-global translations before user execution resumes.
- Shared Kernel upper-half mappings are immutable after initial activation for the first slice. Any later mutation of global Kernel mappings requires a separately reviewed invalidation protocol.
- A backing frame remains pending until page-table removal, required invalidation, pin/reference release, and device mapping quiescence are all established.

PCID, INVPCID, lazy TLB, mutable global mappings, and SMP shootdown are deferred. They are not prerequisites for the first vertical slice.

**Invariant TLB-003:** The first slice does not rely on PCID or no-flush CR3 behavior.  
**Invariant TLB-004:** Kernel global mappings remain immutable after initial activation unless a global invalidation contract is approved.

### First-slice translation tests

- PCID remains disabled in the first-slice configuration;
- inactive Address Space mutation followed by activation cannot expose stale translations;
- active permission downgrade invalidates before completion;
- Kernel upper-half mutation after publication is rejected.

## 10. Invariants

- **MEM-001:** Physical allocation does not imply lifecycle ownership by the allocator.
- **MEM-002:** Address Space is built privately and published only when valid.
- **MEM-003:** User operations cannot modify protected Kernel mappings.
- **MEM-004:** Mapping metadata is owned by the Address Space contract.
- **MEM-005:** W^X is enforced; writable+executable mappings are rejected.
- **MEM-006:** Unmap does not imply backing-resource reclamation.
- **MEM-007:** No frame is reused while mappings, pins, references, DMA, or invalidations remain.
- **MEM-008:** Unknown reclamation state means quarantine/retain.
- **MEM-009:** Hard interrupt paths do not depend on unbounded allocation or blocking.
- **MEM-010:** Untrusted DMA is constrained by an appropriate isolation mechanism before authority is granted.

## 11. Required tests

- allocation exhaustion at each construction stage;
- Address Space publication only after complete validation;
- denial of Kernel-half and cross-domain unauthorized mappings;
- W^X positive/negative permission matrix;
- unmap racing with translation use and Address Space close;
- pin release and double-release detection;
- DMA teardown with successful quiescence and forced unknown/quarantine;
- timeout during TLB/IOMMU invalidation does not free backing frames;
- accounting overflow and partial rollback;
- page-fault classification and no-allocation hard-path assertions.
