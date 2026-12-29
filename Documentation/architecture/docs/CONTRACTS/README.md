# Ferrum Kernel — Architecture Contract Baseline

**Status:** Proposed technical contract baseline; not an implementation specification and not an ABI freeze.  
**Architecture baseline:** ADR-01–ADR-43 accepted, subject to each decision's stated scope.  
**Source decisions:** `../DECISIONS.md`, [ADR-43](../ADR-43-soft-float-kernel-fpu-simd.md), `../REVIEW-02.md`, `../REVIEW-06.md`, and `../../archive/Answers/NEXT-QUESTIONS-ANSWERS.md`.

## Freeze decision

- [Kernel-Core First-Slice Contract Freeze 01](FREEZE-01-kernel-core.md)

## Implementation planning

- [First Vertical-Slice Implementation Plan](../IMPLEMENTATION-PLAN.md)

## Related reviews

- [Architecture Contract Consistency Review 03](../REVIEW-03.md)
- [P0 Contract Closure Review 04](../REVIEW-04.md)
- [Kernel-Core Technical Feasibility Review 05](../REVIEW-05.md)
- [First-Slice Kernel-Core Contract Freeze Review 06](../REVIEW-06.md)
- [Hardware Access and Discovery Contract Consistency Review 07](../REVIEW-07-HARDWARE-CONTRACT-CONSISTENCY.md)
- [AC-12 Cross-contract Consistency Review 08](../REVIEW-08-AC12-CROSS-CONTRACT-CONSISTENCY.md)
- [AC-11 Revocation Ordering Alignment Review 09](../REVIEW-09-AC11-REVOCATION-ORDERING.md)
- [Device Identity, Generation, and Discovery Consistency Review 10](../REVIEW-10-DEVICE-IDENTITY-DISCOVERY.md)
- [Hybrid Default Design Resolutions](../HYBRID-DEFAULT-DESIGN-RESOLUTIONS.md)
- [Hybrid Open-Topics Review 11](../REVIEW-11-HYBRID-OPEN-TOPICS.md)\n- [Hybrid Architecture Decision Closure Review 12](../REVIEW-12-HYBRID-DECISION-CLOSURE.md)\n- [ADR-39 — Hardware Grant Request Delegation](../ADR-39-hardware-grant-request-delegation.md)\n- [ADR-40 — Driver Trust and Kernel-mode Admission](../ADR-40-driver-trust-and-kernel-admission.md)\n- [ADR-41 — Shared Device Binding](../ADR-41-shared-device-binding.md)\n- [ADR-42 — IOMMU Isolation Boundary](../ADR-42-iommu-isolation-boundary.md)

## Purpose

This document set defines the subsystem-owned contracts for Ferrum Kernel under the identity and scope rules in ADR-29. It converts accepted architecture into subsystem-owned contracts that can be reviewed, implemented, and tested. It defines responsibility boundaries, authority checks, lifecycle states, failure behavior, and verification obligations.

It intentionally does not prescribe crate layout, exact Rust APIs, syscall numbers, structure layouts, wire encodings, or arbitrary resource limits unless already established by an accepted decision. The initial x86_64 syscall register convention is proposed in AC-09.

A contract is not implementation-ready merely because its happy path is described. Its denial, cancellation, teardown, stale-identity, exhaustion, and uncertain-reclamation behavior must also be testable.

## Contract set

The table is deliberately kept narrow for reliable rendering on GitHub and other Markdown viewers. Ownership details are listed separately below.

| ID | Contract document | Maturity |
|---|---|---|
| AC-00 | This index and contract rules | Index / status register |
| AC-01 | [Identity, Handle, Capability and Ownership](01-identity-authority.md) | Frozen for first slice |
| AC-02 | [Process, Execution Domain and Thread](02-process-execution.md) | Frozen for first slice |
| AC-03 | [Physical and Virtual Memory](03-memory.md) | Frozen for first slice |
| AC-04 | [IPC and Synchronization](04-ipc.md) | Frozen for first slice |
| AC-05 | [I/O and Driver Framework](05-io-drivers.md) | Proposed; deferred beyond first slice |
| AC-06 | [Boot, Platform, Interrupts and Scheduler](06-boot-platform-scheduler.md) | Frozen for first-slice scope; hardware details remain open |
| AC-07 | [Userspace Services, ABI, Security and Recovery](07-userspace-abi-security.md) | Partially frozen; see scoped freeze |
| AC-08 | [Vertical Slice and Verification Matrix](08-vertical-slice-verification.md) | Acceptance and verification plan |
| AC-09 | [P0 Contract Closure Decisions](09-p0-closure.md) | Decision record |
| AC-10 | [Kernel-Core Technical Feasibility Review](10-kernel-core-feasibility.md) | Review record |
| AC-11 | [Hardware Access and Device Discovery](11-hardware-access-discovery.md) | Proposed; design boundary, with identity/generation semantics accepted by ADR-38 |
| AC-12 | [Hardware Resource Grant Lifecycle](12-hardware-resource-grant-lifecycle.md) | Proposed; lifecycle companion to AC-11 |

### Contract ownership

| Contract | Accountable subsystem / function |
|---|---|
| AC-00 | Architecture governance |
| AC-01 | Resource-owning subsystems; Execution Domain authority enforcement |
| AC-02 | Process Manager and Thread Manager |
| AC-03 | Physical Memory Manager and Virtual Memory Manager |
| AC-04 | IPC Core |
| AC-05 | I/O Manager, Driver Framework, and Device Subsystems |
| AC-06 | Boot Interface, Architecture Layer, Platform Layer, Interrupt Core, HAL, and Scheduler |
| AC-07 | Relevant Userspace service owners; Kernel enforces security invariants |
| AC-08 | Architecture review and all affected contract owners |
| AC-09 | Cross-subsystem contract owners |
| AC-10 | Kernel architecture and subsystem contract owners |
| AC-11 | Platform Layer, Kernel authority/security mechanisms, Device Management, Device Subsystems, and Driver Framework |
| AC-12 | Kernel authority/security mechanisms, resource-owning Kernel subsystems, Driver Framework, Device Subsystems, and Userspace Device Management |

## Status vocabulary

- **Accepted architecture:** A direction explicitly approved in the applicable ADR. ADR-29 clarifies project identity and scope; ADR-30 and ADR-31 define licensing boundaries; ADR-32 records the accepted I/O, Driver Framework, Device Management, and Service Supervisor responsibility boundaries; ADR-33 separates Kernel hardware enumeration from Userspace binding policy; ADR-34 establishes User-mode Driver by default; ADR-35 establishes Kernel-authorized, controlled hardware-access delegation. AC-11 is the proposed technical contract for discovery and hardware-access boundaries; AC-12 is its proposed companion for grant lifecycle semantics. ADR-36 accepts the Capability-backed Grant representation boundary; ADR-37 accepts the direct-access revocation and resource-specific quiescence boundaries; ADR-38 accepts the owner-scoped Device Identity, generation protection, and discovery snapshot semantics. ADR-38 accepts Device Identity/generation semantics. Review 11 and the Hybrid Default Design Resolutions record proposed (not yet owner-accepted) defaults for the remaining Hybrid control-plane topics; AC-11 and AC-12 themselves remain proposed and neither is frozen.
- **Proposed contract:** A concrete interpretation of accepted architecture, ready for technical review but not yet frozen.
- **Deferred:** Intentionally outside the current implementation slice; not an implicit rejection.
- **Experiment required:** The design depends on measurements or hardware behavior that must be validated.
- **Frozen contract:** Scoped normative semantics approved for a named milestone. FREEZE-01 freezes only its stated first-slice Kernel-core subset; it does not freeze all of AC-05, AC-07, AC-11, or AC-12.

## Normative language

- **MUST / MUST NOT:** Required for conformance.
- **SHOULD / SHOULD NOT:** Default rule; deviation requires documented rationale.
- **MAY:** Optional behavior.
- **Unknown is not safe:** If a safety condition cannot be established, the resource MUST NOT be reused or exposed as reclaimed.

## Cross-contract invariants

1. **Authority is explicit.** A Handle, identifier, parent-child relation, or possession of a resource reference does not independently grant authority.
2. **Identity is not authority.** Resource identity locates an instance; Capability authorizes specified operations.
3. **Ownership is not execution.** A lifecycle owner may fail while an independently executing resource remains valid.
4. **Dependency is not ownership.** A dependency edge never implies automatic destruction or authority transfer.
5. **At most one lifecycle owner.** A resource has zero or one lifecycle owner at a time. Ownership transfer is explicit.
6. **Unknown reclamation state means retain/quarantine.** No frame, mapping, DMA buffer, device resource, or identity-bearing slot may be reused until its relevant quiescence conditions are established.
7. **No universal resource object.** Shared mechanics may be reused; resource identity, state, operations, and semantics remain owned by the relevant subsystem.
8. **Bound externally influenced work.** Queues, message sizes, resource counts, waits, and retries require explicit bounds or admission control.
9. **Failure is a first-class result.** Partial completion, cancellation, peer loss, stale identity, and resource exhaustion must have distinguishable outcomes.
10. **Policy remains above mechanism where safe.** Kernel validates authority and enforces safety; Userspace services own higher-level policy.
11. **No implicit privilege inheritance.** Kernel workers and restarted services receive only explicitly assigned authority.
12. **No premature ABI promise.** Internal contracts may evolve until the vertical slice validates them and a separate stabilization review approves compatibility commitments.

## Contract ownership and change control

Every contract has one accountable subsystem owner. Cross-subsystem changes require review from each affected owner and an architecture consistency review. A contract change that alters trust boundaries, authority semantics, cross-subsystem ownership, or a costly-to-reverse architectural commitment requires an ADR update or new ADR. Local representation changes belong in the subsystem contract.

Every invariant receives a stable identifier and must map to:
- at least one positive test;
- at least one negative/denial test where authority or validation is involved;
- at least one failure-path or fault-injection test for P0 lifecycle/safety invariants;
- an integration test when correctness depends on more than one subsystem.

## Explicit non-goals

This baseline does not authorize implementation, define a public syscall ABI, choose exact numeric limits, mandate a global object/registry/quota/lifecycle manager, promise SMP support in the first slice, or define final filesystem, network, graphics, audio, or application APIs. AC-11 and AC-12 remain proposed and do not freeze detailed hardware-discovery, access, or lifecycle interfaces. The grant-representation boundary, request-delegation boundary, driver trust/admission model, shared-binding default, DMA isolation boundary, and generic revocation/quiescence obligations are accepted in ADR-36–ADR-42; their resource/platform-specific mechanisms remain open.
