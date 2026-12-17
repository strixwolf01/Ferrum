# Ferrum — Architecture Review 02: ADR-17–ADR-28

**Status:** Accepted by project owner.  
**Baseline:** ADR-01–ADR-28 accepted.  
**Scope:** Architecture decisions only; no implementation authorization.

## 1. Decision

The project owner explicitly approved all twelve recommendations in Review 02. ADR-17 through ADR-28 are therefore accepted and form part of the architecture baseline.

## 2. Accepted decisions

- **ADR-17 — Process, Execution Domain, Thread, and Address Space:** Keep management/lifecycle, authority boundary, CPU execution, and virtual-memory resource as distinct concepts. Initially use one primary Execution Domain per Process without making that a permanent architectural invariant. Capability Space belongs to Execution Domain.
- **ADR-18 — Narrow Object/Handle Manager:** Limit the manager to justified shared mechanics. No universal Base Object; subsystem-owned identity, state, operations, and lifecycle remain authoritative. Handle is not authority.
- **ADR-19 — Resource-specific memory representations:** Keep frame extents, address spaces, mappings, and shared-memory regions semantically distinct. Ownership and mapping authority remain separate.
- **ADR-20 — IPC/I/O boundary:** IPC owns inter-domain communication; I/O Manager owns generic I/O request lifecycle; device subsystems own device-specific semantics.
- **ADR-21 — Minimal driver contract:** Share only registration, resource assignment, submission, completion, cancellation, failure reporting, and teardown. Device-family protocols remain subsystem-specific.
- **ADR-22 — Incremental scheduler:** Begin with single-core preemptive scheduling; add priority classes, fairness, inheritance, deadline scheduling, SMP, and advanced affinity in evidence-driven stages.
- **ADR-23 — Architecture/Platform/HAL boundary:** Separate CPU/ISA mechanics, platform and firmware discovery, interrupt mechanics, narrow HAL interfaces, and device-family behavior. ACPI belongs to Platform responsibilities.
- **ADR-24 — Subsystem-local accounting:** Begin with local accounting and explicit limits. Avoid a mandatory global quota manager absent demonstrated cross-subsystem need; enforce safety-critical bounds and checked invariants.
- **ADR-25 — Rust-first kernel:** Rust is primary; Assembly is restricted to machine boundaries; C requires concrete technical justification; no co-equal second systems language by default.
- **ADR-26 — Virtual-first hardware scope:** Validate with QEMU/OVMF and bring up hardware incrementally. Untrusted DMA requires suitable IOMMU protection; IOMMU is not an earliest-boot prerequisite.
- **ADR-27 — Single-core before SMP:** Establish core invariants on one CPU while preserving an SMP-compatible direction; defer cross-CPU complexity until foundational contracts stabilize.
- **ADR-28 — Experimental ABI:** Version early contracts, permit controlled incompatible changes, and stabilize only after an end-to-end user-space vertical slice.

## 3. Cross-cutting consequences

1. Process is not automatically the security boundary.
2. Handles never grant authority by possession alone.
3. No universal resource object or mandatory global registry/quota manager is introduced.
4. Subsystem ownership and resource-specific lifecycle remain explicit.
5. Complexity in scheduling, hardware support, and ABI stability is introduced incrementally.
6. These decisions define architecture; they do not authorize implementation by themselves.

## 4. Remaining design questions

The current decision register lists sixteen open design questions. They are detailed contract questions, not sixteen additional top-level architecture decisions. Their scope and dependencies should be consolidated before assigning final ADR numbers.

## 5. Approval

**ADR-17–ADR-28: Accepted.**  
**Implementation status:** Not started or authorized by this review.  
