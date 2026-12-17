# Ferrum — Architecture Consistency Review 01

**Status:** Submitted for owner review.  
**Baseline:** Accepted ADR-01–ADR-16.  
**Recommendations:** ADR-17–ADR-28 are proposals only.  
**Implementation:** This review authorizes no implementation work.

## 1. Executive summary

The accepted architecture has a coherent identity:

> A modular hybrid general-purpose OS with a resource-centric kernel, capability-based authority, explicit lifecycle ownership, and modular user-space services.

No fatal contradiction is apparent in ADR-01–ADR-16. The main risks are boundaries that could blur during detailed design:

1. Process could become overloaded with security, memory, and execution responsibilities.
2. Object Manager could recreate a universal object model indirectly.
3. “Memory Object” could conflate physical allocation, address spaces, and mappings.
4. IPC and I/O could duplicate request/queue/completion machinery.
5. Driver framework could erase device-family differences.
6. Scheduler and hardware abstractions could become over-complex before a vertical slice.

## 2. Findings

### F-01 — Process versus Execution Domain
**Risk:** Process is a lifecycle/management entity, while capability authority needs an explicit security scope. Treating Process, Thread, Address Space, and authority as one container couples unrelated lifecycles.

**Recommendation:** Accept ADR-17. Separate Process, Execution Domain, Thread, and Address Space. One primary Execution Domain per Process is a reasonable initial simplification, not a permanent invariant.

**Priority:** Critical.

### F-02 — Object Manager boundary
**Risk:** A generic Object Manager may impose common headers, references, namespaces, and methods on unrelated resources.

**Recommendation:** Accept ADR-18. Limit it to proven shared mechanics. Resource identity, state, and operations remain subsystem-local; no universal Base Object.

**Priority:** Critical.

### F-03 — Memory resource taxonomy
**Risk:** “Memory Object” may blur frame allocation, address spaces, mappings, and shared-memory regions.

**Recommendation:** Accept ADR-19. Use resource-specific representations; share contracts only for demonstrated common invariants.

**Priority:** High.

### F-04 — IPC and I/O overlap
**Risk:** Both domains use requests, queues, and completions, which can create duplicate transport systems.

**Recommendation:** Accept ADR-20. IPC owns communication; I/O Manager owns generic I/O request lifecycle; device subsystems own operation semantics.

**Priority:** High.

### F-05 — Driver contract scope
**Risk:** A universal driver framework may force unrelated device families into unsuitable abstractions.

**Recommendation:** Accept ADR-21. Keep the shared contract small and defer family-specific interfaces to device subsystems.

**Priority:** High.

### F-06 — Scheduler implementation scope
**Risk:** Priority, fairness, deadlines, inheritance, affinity, and work stealing are too many simultaneous commitments for an initial kernel.

**Recommendation:** Accept ADR-22. Start with single-core preemptive scheduling and add complexity based on measured needs. Deadline scheduling remains optional.

**Priority:** High.

### F-07 — HAL/platform boundary
**Risk:** Firmware discovery, CPU mechanics, interrupt management, and device policy may accumulate in HAL.

**Recommendation:** Accept ADR-23. Keep architecture, platform, interrupt, HAL, and device-subsystem responsibilities distinct.

**Priority:** Medium.

### F-08 — Accounting and quota policy
**Risk:** A global hierarchical quota framework may become a universal policy mechanism before multiple resource classes need it.

**Recommendation:** Accept ADR-24. Begin with subsystem-local accounting and explicit limits; revisit shared quota infrastructure only when repeated requirements are demonstrated.

**Priority:** High.

### F-09 — Language strategy
**Risk:** Multiple co-equal kernel languages increase toolchain, audit, and FFI complexity.

**Recommendation:** Accept ADR-25. Rust-first, narrow Assembly, C by exception.

**Priority:** Medium.

### F-10 — Validation scope
**Risk:** Broad physical-hardware dependence makes early failures hard to reproduce and diagnose.

**Recommendation:** Accept ADR-26. Use QEMU/OVMF first and enable hardware incrementally. Untrusted DMA must not receive authority without suitable IOMMU protection.

**Priority:** High.

### F-11 — SMP timing
**Risk:** SMP introduces cross-CPU synchronization into memory, scheduling, interrupts, lifecycle, and reclamation at once.

**Recommendation:** Accept ADR-27. Establish single-core invariants first while avoiding assumptions that make later SMP impossible.

**Priority:** High.

### F-12 — ABI maturity
**Risk:** A custom ABI may be frozen before real services and applications validate it.

**Recommendation:** Accept ADR-28. Version experimental contracts and stabilize after an end-to-end user-space slice.

**Priority:** High.

## 3. Recommended subsystem boundaries

| Subsystem | Owns | Must not become |
|---|---|---|
| Process Manager | Process lifecycle and management | Universal owner of execution, authority, and memory |
| Execution Domain / Capability | Authority boundary and capability space | Thread-local permission bag |
| Thread Manager | Thread lifecycle and execution state | Resource ownership registry |
| Scheduler | CPU dispatch and scheduling | Global resource/policy manager |
| Physical Memory Manager | Physical frame allocation/accounting | Universal virtual-memory object manager |
| Virtual Memory Manager | Address spaces, page tables, mapping invariants | Owner of all memory policy |
| Capability/Security Core | Authority validation | Global resource discovery registry |
| Handle Manager | Local references | Authority source |
| IPC Core | Inter-domain communication and bounded transfer | Generic device I/O framework |
| I/O Manager | Generic I/O request lifecycle | Filesystem/network/device policy |
| Driver contract | Minimal registration and request lifecycle | Abstraction erasing device-family differences |
| HAL | Narrow hardware-facing interfaces | Catch-all hardware subsystem |
| Platform Layer | Firmware/platform discovery | CPU architecture implementation |
| User services | Higher-level filesystem/network/graphics/audio/input/session policy | Duplicated kernel mechanisms |

These are ownership boundaries, not a requirement for separate crates, binaries, or teams immediately.

## 4. Cross-cutting invariants

1. Authority is explicit; it is not inferred from a handle, parent-child relation, or possession.
2. Identity is not authority.
3. Ownership is not execution; a resource may outlive its lifecycle owner.
4. Dependency is not ownership.
5. Uncertain teardown means retain/quarantine, not reuse.
6. No universal resource object; shared contracts require demonstrated common invariants.
7. No mandatory global registry or quota manager without evidence.
8. Keep policy above mechanism where safe; kernel enforces authority and safety invariants.
9. Bound externally influenced growth and account for resource consumption.
10. Define cancellation, partial completion, retry, and recovery explicitly.
11. Do not freeze ABI prematurely.
12. Complexity requires evidence.

## 5. Open design questions

- Can one Process host multiple Execution Domains? What are creation and teardown rules?
- Can an Execution Domain use multiple Address Spaces over time?
- Do Handles refer to capabilities or resource identities requiring separate authorization lookup?
- Which resource classes support delegation, revocation, mapping, or transfer?
- How are blocked IPC calls cancelled when a peer or endpoint owner fails?
- How does I/O cancellation race with hardware completion?
- Which driver classes may execute in kernel mode, and what trust policy governs loading?
- What minimum vertical slice validates the architecture end-to-end?
- What evidence is required before ABI stabilization?

## 6. Recommended next design sequence

After the owner reviews ADR-17–ADR-28, continue contract design in dependency order:

1. Resource identity, handles, capabilities, and Execution Domain boundaries.
2. Process, Thread, and Address Space lifecycle.
3. Physical/virtual memory and mapping contracts.
4. IPC endpoint, transfer, cancellation, and failure semantics.
5. I/O request and driver contracts.
6. Interrupt, timer, and scheduler contracts.
7. Boot contract and platform initialization.
8. First user-space vertical slice and ABI validation.

Do not begin implementation merely because high-level decisions are recorded.

## 7. Conclusion

The architecture is viable as a direction. The review identifies boundaries to make explicit before implementation, not a fatal flaw in ADR-01–ADR-16.

**Primary recommendations:** review ADR-17 through ADR-28, especially ADR-17 (Process/Execution Domain), ADR-18 (Object Manager), and ADR-24 (resource accounting).

Only explicit project-owner approval changes a proposed decision to Accepted.
