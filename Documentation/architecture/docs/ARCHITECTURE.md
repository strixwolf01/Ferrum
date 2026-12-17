# Ferrum Kernel — Architecture Overview

**Status:** Baseline derived from accepted ADR-01–ADR-29.  
**Product:** General-purpose operating system; desktop is the first serious target.  
**Kernel:** Modular Hybrid Kernel with resource-centric design and capability-based security.

## 1. Architectural identity

Ferrum Kernel is the only project identity. “Ferrum” names the Kernel itself. The current development effort focuses on the Kernel and the components needed to validate it incrementally. A complete operating system is a possible long-term outcome, not the current product claim. See [ADR-29](ADR-29-ferrum-kernel-identity.md).

Ferrum retains a substantial kernel-mode executive while supporting user-mode services and both user-mode and kernel-mode drivers. Windows NT is a structural reference for modular executive organization, not a template to copy.

Guiding principles:
- Maximum Capability, Minimum Complexity.
- Separate mechanism from policy.
- Resource-centric contracts; no universal Base Object.
- Explicit authority, ownership, lifecycle, and recovery.
- Reclaim resources only when safety/quiescence is established.
- Virtual-first, reproducible validation.

## 2. Kernel and user-space boundaries

### Kernel-mode executive
- Memory Manager
- Process and Thread Manager
- Scheduler
- narrowly scoped Object/Handle Manager
- Security Reference Monitor and capability validation
- IPC core
- limited I/O Manager
- interrupt and architecture/platform mechanisms

The Object Manager must not impose a universal object header, method table, or resource representation. The I/O Manager owns generic request/queue/completion mechanics, not filesystem, network, or device-specific policy.

### User-mode services
Candidate services include filesystem, networking, graphics/compositor, audio, input, device management, session management, service supervision, and application runtime. These are modular roles, not a requirement to implement every service in the first milestone.

The Service Supervisor coordinates startup and monitoring; it does not automatically own every service resource. Services communicate through IPC and explicit capabilities. POSIX compatibility, if later needed, is a separate layer.

### Drivers
Support both user-mode and kernel-mode drivers through a common minimal contract. Prefer user mode where isolation is practical; allow kernel mode when hardware constraints, latency, trust, or performance justify it. Kernel controls hardware access and authority. Device-family semantics remain in device subsystems.

## 3. Resource, identity, and authority

Each subsystem owns the identity, state, metadata, and resource-specific operations of its resources. No mandatory global Resource Registry or universal Base Object is required.

Keep distinct:
- **Identity:** identifies a resource instance.
- **Handle:** local reference; not authority by itself.
- **Capability:** kernel-validated authority for specified rights and scope.
- **Ownership:** lifecycle responsibility.

Use typed identity and generation protection where identifier reuse could create stale-reference hazards. Capability transfer/delegation is explicit; derivation only narrows authority. Kernel validates sensitive operations. Revocation and teardown semantics are resource-specific.

## 4. Process, execution, and memory

The accepted direction distinguishes Process management/lifecycle from Thread CPU execution. Address Space is a memory resource, and capability authority must have a clearly defined security scope. The Process–Execution Domain relationship is defined by accepted ADR-17: Process is the management/lifecycle entity, Execution Domain is the authority boundary, Thread is the CPU execution unit, and Address Space is a separate memory resource.

Memory architecture is layered:
1. Physical Memory Manager — physical frame accounting/allocation.
2. Virtual Memory Manager — address spaces and page tables.
3. Mapping mechanisms — mapping lifetime, permissions, invalidation.
4. Resource-specific memory representations.
5. User-space services — higher-level allocation policy where appropriate.

Kernel enforces mapping safety, W^X/NX where applicable, and conservative reclamation. Ownership and mapping authority are distinct. Do not assume one universal Memory Object; see accepted ADR-19.

## 5. IPC and I/O

IPC uses bounded message transfer, asynchronous endpoints, explicit shared memory where appropriate, notifications, and capability-controlled access. The design makes no universal exactly-once delivery promise. Cancellation, transfer, and partial completion need explicit contracts.

I/O Manager owns generic I/O request lifecycle mechanics. Device subsystems own device-specific operations and semantics. IPC is not the I/O Manager's transport layer; I/O Manager is not a universal message broker. See accepted ADR-20.

## 6. Scheduling

Use preemption, priority classes, and fairness. Deadline scheduling, priority inheritance, and advanced affinity are conditional capabilities, not first-release requirements. Accepted ADR-22 requires staged development, beginning with a single-core preemptive scheduler.

## 7. Lifecycle and failure

Each resource has at most one lifecycle owner; standalone resources may have none. Dependency does not imply ownership. Parent failure does not automatically destroy children, stop their execution, or transfer ownership.

Ownership transfer is explicit. Preserve or quarantine resources when teardown/rollback cannot establish safety. Recovery and retry policy must not bypass authority or resource invariants.

## 8. Hardware, boot, and ABI

Initial target: x86_64 + UEFI, with Limine behind a replaceable boot adapter and an independent boot contract. Use QEMU/OVMF for early validation.

Separate Architecture Layer, Platform Layer, Interrupt Core, narrow HAL, and Device Subsystems. ACPI/platform discovery belongs to Platform responsibilities, not a catch-all HAL; see accepted ADR-23.

Use a layered custom ABI separating kernel, execution, and IPC contracts. POSIX is not foundational. Keep early ABI versioned but experimental until a real end-to-end user-space slice validates it; see accepted ADR-28.

## 9. Development posture

Do not implement every listed subsystem immediately. Prefer a narrow vertical slice that exercises real authority, IPC, resource lifetime, and failure semantics. Start virtual-first and single-core. Expand only when tested contracts and evidence justify added complexity.

## 10. Contract refinement and remaining open details

The subsystem-level responsibilities and lifecycle semantics are refined in [Architecture Contract Baseline](CONTRACTS/README.md), AC-01 through AC-08. Those documents are proposed technical contracts, not frozen implementation APIs.

The remaining work is primarily exact representation and validation: Handle encoding and slot layout; concrete syscall numbers/register assignments and structure layouts; IPC wire encodings and per-protocol size limits; resource-specific revocation and cancellation details; scheduler data structures and measurable policy parameters; CPU feature matrix; driver signing/loading policy; device-family protocols; filesystem/network/graphics/audio APIs; and ABI stabilization criteria.

A contract is frozen only through a separate explicit technical review. These documents do not authorize implementation.
