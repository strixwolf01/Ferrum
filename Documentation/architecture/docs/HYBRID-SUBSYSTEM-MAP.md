# Ferrum Hybrid Architecture — Subsystem Responsibility Map

**Status:** Architecture responsibility map; accepted boundaries plus explicitly marked open details.  
**Normative inputs:** Accepted ADR-01–ADR-38 and the explicitly scoped frozen contracts.  
**Decision effect:** Records the accepted responsibility decomposition, including ADR-32. It does not authorize implementation or settle details explicitly left open.

## 1. How to read this map

Ferrum is a Hybrid Kernel: a substantial Kernel-mode executive works with isolated Userspace services and a hybrid driver model. “Kernel” and “Userspace” describe trust and execution boundaries, not a requirement that every subsystem be a separate process or crate.

- **Accepted:** responsibility follows an accepted ADR or frozen contract.
- **Proposed:** a candidate decomposition that still requires architecture review.
- **Deferred:** intentionally outside the current first vertical slice.
- **Implemented:** only when supported by implementation and verification records; a documentation entry alone never establishes this status.

## 2. Responsibility matrix

| Subsystem | Primary responsibility | Boundary / ownership | Current documentation | Status |
|---|---|---|---|---|
| Boot | Firmware handoff, adapter, normalized Boot Contract, early memory ownership | Boot layer publishes validated facts; Kernel consumes normalized contract | [Boot](../../boot/README.md), AC-06 | First-slice implementation exists |
| Architecture Layer | CPU/ISA mechanisms, entry/exit, low-level context operations | Kernel; architecture-specific, not platform policy | [Architecture-specific](../../arch/README.md), AC-06 | First-slice scope |
| Platform Layer | Firmware/platform discovery, topology, timers, interrupt-controller discovery, and validated hardware facts | Kernel platform mechanisms; responsible enumerator owns Device Identity and generation for each discovered instance; bus-specific enumeration remains below the policy layer; ACPI is not a generic HAL responsibility | [Firmware and Platform](../../firmware/README.md), ADR-23/33/38, proposed AC-11 | Accepted mechanism and identity boundary; detailed enumeration contract proposed |
| Interrupt Core | Interrupt mechanics, dispatch, bounded deferred handoff | Kernel mechanism; device-specific meaning remains with device subsystems | AC-06 | First-slice scope |
| Physical Memory Manager | Physical frame inventory, allocation, accounting and safe reclamation | Kernel; physical-frame identity and state remain PMM-owned | [Memory](../../memory/README.md), AC-03 | First-slice implementation exists |
| Virtual Memory Manager | Address Spaces, page tables, mappings and invalidation | Kernel; mapping lifetime and authority are explicit | [Memory](../../memory/README.md), AC-03 | First-slice implementation exists |
| Process Manager | Process creation, management and lifecycle | Kernel; distinct from execution and resource identity | [Process model](../../process/README.md), AC-02 | First-slice implementation exists |
| Thread Manager and Scheduler | Thread execution state, scheduling and context transitions | Kernel; Thread is independently schedulable | [Scheduler](../../scheduler/README.md), AC-02/06 | First-slice implementation exists |
| Capability / Security | Authority validation, rights/scope, revocation and security reference checks | Kernel-enforced mechanism; Handle is not authority | [Security](../../security/README.md), AC-01/07 | First-slice implementation exists |
| IPC Core | Bounded inter-domain communication, completion and transfer mechanics | Kernel mechanism; not a universal I/O broker | [IPC](../../ipc/README.md), AC-04 | First-slice implementation exists |
| I/O Manager | Generic request lifecycle, bounded queueing, completion and cancellation mechanics | Kernel; no device-family, filesystem, or network policy | [I/O Manager](../../io-manager/README.md), ADR-11/20/32/35/36/37, AC-05, proposed AC-11/AC-12 | Accepted boundary; detailed hardware-access and grant-lifecycle contracts proposed |
| Device Subsystems | Device-family semantics and resource-specific operations | Prefer isolated Userspace driver services; Kernel-mode placement is an exception requiring documented technical justification; no universal Device Object | [Driver model](../../driver-model/README.md), ADR-34, proposed AC-05/AC-11 | Accepted default placement policy; per-family details deferred |
| Driver Framework | Common registration, resource assignment, request, completion, cancellation, failure and teardown contract | Common contract across both modes; Userspace execution by default, Kernel-mode only by documented exception; Kernel enforces hardware authority and safety | [Driver API](../../driver-api/README.md), ADR-04/21/32/34/35/36/37, AC-05, proposed AC-11/AC-12 | Accepted boundary and default placement policy; detailed hardware-access and grant-lifecycle contracts proposed |
| Service Supervisor | Service startup, health monitoring, failure reporting, and policy-driven recovery coordination | Separate Userspace coordination service; does not automatically own supervised resources or Capabilities | [Service model](../../services/README.md), ADR-16/32 | Accepted role; detailed protocol and recovery semantics deferred |
| Device Management | Driver matching/selection policy, binding/unbinding coordination, and coordination with driver services using validated discovery snapshots | Userspace policy service; consumes immutable, versioned discovery snapshots and resynchronizes after revision gaps; enumeration mechanisms and privileged hardware operations remain Kernel-authorized | [Device management](../../device-management/README.md), ADR-32/33/38, proposed AC-11 | Accepted responsibility and discovery semantics; detailed protocol deferred |
| Storage Management | Storage discovery, volume policy and coordination | Candidate Userspace service; device/driver mechanics remain below | [Filesystems and storage](../../filesystems/README.md) | Proposed decomposition |
| Filesystem | Namespace, file/directory semantics, caching and persistence policy | Primarily Userspace service; Kernel supplies only reviewed primitives | [Filesystems](../../filesystems/README.md), ADR-03/16 | Accepted placement direction; API deferred |
| Networking | Protocol stack, sockets/policy and network service behavior | Primarily Userspace services; Kernel supplies bounded mechanisms and device access | [Networking](../../networking/README.md), ADR-03/16 | Accepted placement direction; API deferred |
| Graphics / Compositor | Display composition, windowing and graphics policy | Userspace services; device access via reviewed driver boundary | Future Userspace documentation | Deferred |
| Input | Input policy, device aggregation and event distribution | Userspace service above device/driver mechanisms | Future Userspace documentation | Deferred |
| Audio | Audio policy, mixing and application-facing interfaces | Userspace service above device/driver mechanisms | Future Userspace documentation | Deferred |
| Session / Application Runtime | User sessions, launch policy and application environment | Userspace | Future Userspace documentation | Deferred |
| Diagnostic CLI | Restricted command interpreter for boot/Kernel inspection and repeatable tests | Placement and transport remain open; see [planned shell stage](../../diagnostics/BOOT-SHELL.md) | Diagnostics | Future stage after WP-13; not designed or implemented |

## 3. Cross-cutting boundary rules

1. **Mechanism versus policy:** Kernel enforces authority, isolation, bounded resource use, and hardware safety. Userspace services own higher-level policy where the accepted architecture places it there.
2. **Enumeration versus binding:** Kernel platform/bus mechanisms discover and validate hardware facts and resource descriptions, assigning owner-scoped Device Identity and generation-protected instance references. Userspace Device Management consumes immutable, versioned discovery snapshots, decides which driver should bind, and coordinates that binding. Discovery never grants hardware authority.
3. **IPC versus I/O:** IPC is inter-domain communication. I/O Manager is generic device-I/O request lifecycle machinery. Neither replaces the other.
4. **Driver framework versus device semantics:** the common driver contract defines lifecycle and request mechanics; device-family protocols remain in their own subsystems.
5. **Ownership versus dependency:** a service dependency does not make the dependent service the lifecycle owner of another resource.
6. **Driver execution mode:** User-mode Driver is the default. Kernel-mode Driver is an exception requiring documented technical justification and explicit review of its additional trust and failure impact. Both modes use the common Driver Framework and remain subject to Kernel authorization. No device family is assigned an execution mode by this rule.
7. **Controlled direct hardware access:** Kernel authorization is authoritative, but an approved driver may receive a bounded grant (such as an authorized MMIO mapping) for direct repeated operations without a syscall per register access. Discovery is not authority; direct access is constrained delegation, not unrestricted ownership. Resource assignment, interrupt configuration/delivery, DMA/bus-mastering, IOMMU mappings, and revocation/quiescence remain Kernel-enforced. ADR-36/ADR-37 establish the grant representation, revocation boundary, and quiescence proof obligation; proposed AC-12 describes their lifecycle contract. Exact interfaces and device-specific mechanisms remain open.
8. **Resource identity:** Device Identity is owner-scoped and generation-protected; each resource retains an independent identity owned by its resource-owning subsystem. Locator, identity, Handle, Capability, and lifecycle ownership remain distinct. No universal Device Object or mandatory global Resource Registry is introduced by this map.
9. **DMA and interrupts:** no driver may infer DMA, bus-mastering, or interrupt authority from discovery alone. The grant lifecycle and generic quiescence proof obligation are established by ADR-36/ADR-37 and elaborated in proposed AC-12; concrete resource-specific stop, drain, and invalidation mechanisms remain to be designed and reviewed.

## 4. Explicitly unresolved (decision-stage inputs)

This map intentionally does not choose:
- exact I/O Manager request representation or whether it is one subsystem or a small set of cooperating components;
- exact bus/platform enumeration protocols, hotplug transport and event payloads, descriptor field schema/serialization, and concrete resource-description formats (collected in proposed AC-11; Device Identity ownership, generation semantics, immutable snapshots, and revision-gap recovery are established by ADR-38);
- exact Device Management authority grants, matching/binding protocols, and binding state transitions;
- Service Supervisor control protocol, health model, restart eligibility, and recovery-state ownership;
- driver registration, discovery, binding, loading, isolation, and failure policy;
- exact MMIO/port-I/O interfaces, allowed operation scope, mapping attributes, cacheability and ordering rules, and device/platform-specific revocation and quiescence mechanisms (design boundaries in proposed AC-11/AC-12; grant representation and generic revocation/quiescence obligations are established by ADR-36/ADR-37);
- kernel-mode driver admission and trust requirements, including the required justification and review process;
- per-family driver placement, isolation guarantees, IPC/API shape, and performance thresholds;
- DMA/IOMMU ownership, mapping, revocation, and device-quiescence semantics (design boundary in proposed AC-11);
- interrupt delivery to user-mode drivers (design boundary in proposed AC-11);
- storage discovery, block request API, cache ownership, and filesystem service decomposition;
- network device integration, protocol layering, socket/API compatibility, and packet ownership;
- diagnostic shell execution context, console transport, command set, and authorization.

These items are collected for later explicit decisions. They must not be inferred from this responsibility map.
