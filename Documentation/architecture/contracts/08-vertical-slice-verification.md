# AC-08 — Vertical Slice and Verification Matrix

**Status:** Proposed acceptance contract.  
**Architecture:** ADR-01–ADR-28; NQ-10 through NQ-12.  
**Owners:** Each subsystem contract owner; Architecture Review maintains cross-contract traceability.

## 1. First vertical slice

The first end-to-end slice demonstrates real authority, execution, IPC, and failure handling without requiring a filesystem, network stack, GUI, or physical device.

Required path:

`Boot → Kernel → Process → Execution Domain → Thread → Capability → bounded IPC → one Userspace diagnostic service → failure reporting`

The service may use a virtual resource. A physical storage or display device is not a prerequisite.

## 2. Required demonstrations

### A. Boot and execution
- Kernel consumes the normalized Boot Contract.
- One Process is created through staged construction and published only after validation.
- Its initial Thread becomes runnable only after commit.
- The service starts with a distinct instance identity.

### B. Authority
The service accepts an authorized request and rejects:
- Handle without Capability;
- Capability with insufficient rights;
- wrong Execution Domain;
- stale Handle/identity;
- revoked Capability.

Denial must occur before the protected side effect.

### C. IPC
Two Domains communicate over a bounded point-to-point Channel. The demonstration includes:
- accepted message and terminal completion;
- queue-full/backpressure;
- malformed or unsupported message;
- timeout/cancellation;
- peer loss.

No exactly-once semantic promise is inferred from transport completion.

### D. Lifecycle
At least two resource outcomes are demonstrated:
- **Preserve:** a resource with independent lifecycle remains valid after its creator/parent exits.
- **Quarantine:** a resource with uncertain teardown or external reference is not reused.

### E. Observability
Each request carries a correlation identity from submission through completion/failure. Trace records contain bounded metadata sufficient to reconstruct state transitions without recording sensitive payloads.

## 3. Explicit exclusions from first slice

- Filesystem and package manager;
- network stack;
- graphical compositor and window manager;
- audio engine;
- physical-device driver framework;
- dynamic linker;
- POSIX compatibility;
- SMP;
- general demand paging and Copy-on-Write;
- production Secure Boot and update infrastructure.

These are not rejected architectural goals. They are deferred because they do not validate the minimum core contract more effectively than the selected slice.

## 4. Milestone gates

### Gate 0 — Bootable Kernel
Required:
- validated Boot Contract;
- basic CPU/exception setup;
- physical memory accounting;
- protected Kernel address space;
- interrupt and monotonic timer baseline;
- bounded diagnostics;
- reproducible QEMU/OVMF boot.

### Gate 1 — First Vertical Slice
Required:
- Process/Domain/Thread staged lifecycle;
- Handle and Capability validation;
- bounded asynchronous IPC;
- one Userspace diagnostic service;
- denial, peer-loss, timeout, and resource exhaustion paths;
- Preserve and Quarantine demonstrations;
- invariant-to-test traceability.

### Gate 2 — Developer Desktop
Required in later contracts:
- service supervisor and recovery;
- basic storage and read-only filesystem;
- basic input/display and compositor;
- package/runtime workflow;
- developer diagnostics and reproducible update path.

### Gate 3 — Desktop GA
Requires separate acceptance criteria for:
- Secure Boot and artifact trust;
- update/recovery and data migration;
- accessibility and session security;
- storage/network/graphics/audio reliability;
- threat-model review and external security assessment;
- ABI stabilization and compatibility policy.

Passing an earlier gate does not imply later-gate readiness.

## 5. Verification strategy

Each P0 invariant requires:
1. positive test;
2. negative/denial test when authority or validation is involved;
3. fault-injection test for teardown, cancellation, exhaustion, or recovery;
4. integration test when multiple subsystem owners participate.

Test classes:
- **Unit:** local state transitions, validation, arithmetic, and error mapping.
- **Property:** generation, rights narrowing, state machine, and accounting properties.
- **Model-based:** close/lookup, revoke/use, cancel/complete, and teardown races.
- **Integration:** actual Kernel/Domain/Thread/Capability/IPC/service interactions.
- **Fault injection:** allocation failure, peer crash, driver/device loss, timeout, invalidation failure, and interrupted update.
- **QEMU/OVMF:** boot contract, architecture, interrupt, timer, and end-to-end execution behavior.

Deterministic test hooks may be added for race reproduction. They must be absent from or inaccessible through production authority paths unless explicitly reviewed.

## 6. Initial invariant-to-test matrix

| Invariant | Positive evidence | Negative/fault evidence |
|---|---|---|
| AUTH-001 | authorized Capability permits operation | Handle-only request denied |
| AUTH-004 | narrower derivation works | rights broadening rejected |
| AUTH-005 | Move transfers one authority | failure at commit boundary creates no duplicate |
| AUTH-006 | closed Handle cannot be looked up | close/lookup race and stale generation |
| LIFE-001 | explicit owner can close resource | competing owner assignment rejected |
| LIFE-003 | proven quiescence permits reclaim | unknown state remains quarantined |
| PROC-003 | committed Thread runs | pre-commit Thread never scheduled |
| PROC-005 | execution exit is reported | outstanding DMA prevents false reclamation |
| DOM-002 | Domain close drains accepted work | new admission rejected during close |
| MEM-005 | RX and RW mappings accepted as allowed | RWX mapping rejected |
| MEM-007 | unreferenced extent reclaimed | active pin/DMA/TLB reference blocks reuse |
| IPC-001 | bounded queue accepts within capacity | queue-full returns explicit backpressure |
| IPC-004 | accepted operation completes | peer crash/cancel race has one terminal result |
| IPC-006 | transfer commits to receiver-local Handle | pre-commit failure preserves sender authority |
| IO-003 | accepted request publishes result | cancel/complete race has one terminal result |
| DRV-005 | quiesced DMA resource reclaimed | unknown DMA state quarantines memory |
| BOOT-001 | alternate adapter yields same normalized contract | malformed source data rejected |
| IRQ-001 | bounded handler records/defer work | allocation/blocking assertions fail test |
| SCHED-001 | single-core preemption and fairness | starvation regression and invalid state transitions |
| ABI-003 | valid versioned input accepted | malformed pointer/size/alignment rejected |
| REC-002 | restarted service gets new instance | old Capability/endpoint is not inherited |

The matrix is a starting traceability set. Contract owners must expand it to cover every P0 invariant before implementation freeze.

## 7. Exit criteria for contract readiness

A contract is ready for implementation planning only when:
- owner and reviewer are named by role;
- state model and commit points are explicit;
- authority checks and ownership transfers are explicit;
- normal, denial, partial, cancellation, and failure paths are defined;
- resource reclamation/quiescence conditions are explicit;
- error/result distinctions are sufficient for safe callers;
- invariant IDs map to tests;
- dependencies on other contracts are listed;
- unresolved numeric limits and ABI choices are clearly identified;
- no contradiction with ADR-01–ADR-28 remains.

A contract is frozen only through a separate explicit review. This document set itself does not authorize implementation.
