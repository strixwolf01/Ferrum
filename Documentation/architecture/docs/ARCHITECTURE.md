# Ferrum Kernel — Architecture Overview

**Status:** Baseline derived from accepted ADR-01–ADR-43 and the scoped contract freeze records.  
**Product direction:** General-purpose operating system; desktop is a possible long-term target.  
**Kernel:** Modular Hybrid Kernel with resource-centric design and capability-based security.

## 1. Architectural identity

Ferrum Kernel is the only project identity. “Ferrum” names the Kernel itself. The current development effort focuses on the Kernel and the components needed to validate it incrementally. A complete operating system is a possible long-term outcome, not the current product claim. See [ADR-29](ADR-29-ferrum-kernel-identity.md).

Ferrum retains a substantial Kernel-mode executive while supporting Userspace services and both user-mode and kernel-mode drivers. Windows NT is a structural reference for modular executive organization, not a template to copy.

Guiding principles:
- Maximum Capability, Minimum Complexity.
- Separate mechanism from policy.
- Resource-centric contracts; no universal Base Object.
- Explicit authority, ownership, lifecycle, and recovery.
- Reclaim resources only when safety/quiescence is established.
- Virtual-first, reproducible validation.

## 2. Kernel and Userspace boundaries

### Kernel-mode executive

Accepted executive responsibilities include:
- Memory Manager;
- Process and Thread management;
- Scheduler;
- narrowly scoped Object/Handle Manager;
- Security Reference Monitor and capability validation;
- IPC core;
- limited I/O Manager;
- Architecture, Platform, Interrupt, and narrow HAL mechanisms.

The Object Manager must not impose a universal object header, method table, or resource representation. The I/O Manager owns generic request/queue/completion mechanics, not filesystem, network, or device-specific policy.

### Userspace services

Accepted architecture places higher-level policy and broad OS facilities in modular Userspace services. Candidate service families include:
- service supervision and lifecycle coordination;
- device management and device-family policy;
- storage management and filesystems;
- networking and protocol services;
- graphics/compositor, input, and audio;
- session management and application runtime.

These are architectural roles, not a claim that the services exist today. Service communication uses IPC and explicit capabilities. The Service Supervisor coordinates startup and monitoring; it does not automatically own every service resource.

### Drivers

The accepted direction supports both user-mode and kernel-mode drivers through a common minimal contract. Prefer user mode where isolation is practical; allow kernel mode when hardware constraints, latency, trust, or performance justify it. Kernel controls hardware access and authority. Device-family semantics remain in device subsystems.

The [Hybrid subsystem responsibility map](HYBRID-SUBSYSTEM-MAP.md) expands these boundaries without choosing unresolved implementation details.

## 3. Resource, identity, and authority

Each subsystem owns the identity, state, metadata, and resource-specific operations of its resources. No mandatory global Resource Registry or universal Base Object is required.

Keep distinct:
- **Identity:** identifies a resource instance.
- **Handle:** local reference; not authority by itself.
- **Capability:** kernel-validated authority for specified rights and scope.
- **Ownership:** lifecycle responsibility.

Use typed identity and generation protection where identifier reuse could create stale-reference hazards. Capability transfer/delegation is explicit; derivation only narrows authority. Kernel validates sensitive operations. Revocation and teardown semantics are resource-specific.

## 4. Process, execution, and memory

The accepted direction distinguishes Process management/lifecycle from Thread CPU execution. Address Space is a memory resource, and capability authority has a clearly defined security scope. The Process–Execution Domain relationship is defined by accepted ADR-17: Process is the management/lifecycle entity, Execution Domain is the authority boundary, Thread is the CPU execution unit, and Address Space is a separate memory resource.

Memory architecture is layered:
1. Physical Memory Manager — physical frame accounting/allocation.
2. Virtual Memory Manager — address spaces and page tables.
3. Mapping mechanisms — mapping lifetime, permissions, invalidation.
4. Resource-specific memory representations.
5. Userspace services — higher-level allocation policy where appropriate.

Kernel enforces mapping safety, W^X/NX where applicable, and conservative reclamation. Ownership and mapping authority are distinct. Do not assume one universal Memory Object; see accepted ADR-19.

## 5. IPC and I/O

IPC owns inter-domain communication through bounded message transfer, asynchronous endpoints, explicit shared memory where appropriate, notifications, and capability-controlled access. The design makes no universal exactly-once delivery promise. Cancellation, transfer, and partial completion need explicit contracts.

I/O Manager owns generic I/O request lifecycle mechanics. Device subsystems own device-specific operations and semantics. IPC is not the I/O Manager's transport layer; I/O Manager is not a universal message broker. See ADR-11, ADR-20, and AC-05.

## 6. Scheduling

Use preemption, priority classes, and fairness. Deadline scheduling, priority inheritance, and advanced affinity are conditional capabilities, not first-release requirements. Accepted ADR-22 requires staged development, beginning with a single-core preemptive scheduler.

## 7. Lifecycle and failure

Each resource has at most one lifecycle owner; standalone resources may have none. Dependency does not imply ownership. Parent failure does not automatically destroy children, stop their execution, or transfer ownership.

Ownership transfer is explicit. Preserve or quarantine resources when teardown/rollback cannot establish safety. Recovery and retry policy must not bypass authority or resource invariants.

## 8. Hardware, boot, and ABI

Initial target: x86_64 + UEFI, with Limine behind a replaceable boot adapter and an independent Boot Contract. Use QEMU/OVMF for early validation.

Separate Architecture Layer, Platform Layer, Interrupt Core, narrow HAL, and Device Subsystems. ACPI/platform discovery belongs to Platform responsibilities, not a catch-all HAL; see accepted ADR-23.

Use a layered custom ABI separating Kernel, execution, and IPC contracts. POSIX is not foundational. Keep early ABI versioned but experimental until a real end-to-end Userspace slice validates it; see accepted ADR-28.

## 9. Development posture

Do not implement every listed subsystem immediately. Prefer a narrow vertical slice that exercises real authority, IPC, resource lifetime, and failure semantics. Start virtual-first and single-core. Expand only when tested contracts and evidence justify added complexity.

## 10. Contract refinement and remaining open details

The contract set has deliberately different statuses:
- AC-01–AC-04 are frozen for the first slice.
- AC-06 is frozen for first-slice architecture and safety boundaries, including the owner-approved WP-13 CPU/interrupt/FP-SIMD addenda; unrelated hardware details remain open.
- AC-07 is partially frozen for the syscall entry/return and fault-contained user-copy subset, with the owner-approved WP-13 FP/SIMD state, Ring 3 ABI, and fault-containment addenda incorporated.
- AC-05 remains proposed/deferred.
- AC-08 is an acceptance/verification matrix, not a blanket freeze of every subsystem.

The remaining work includes exact representation and validation: driver registration and resource assignment details; cancellation and quiescence semantics; DMA/IOMMU and interrupt delivery; service supervision and restart behavior; storage and filesystem interfaces; networking and protocol APIs; graphics/audio/input service boundaries; and ABI stabilization criteria.

A contract is frozen only through a separate explicit technical review. The [Hybrid roadmap](HYBRID-ROADMAP.md) records sequencing and dependencies, not accepted implementation decisions. These documents do not authorize implementation.
