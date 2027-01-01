# Ferrum Hybrid Architecture — Subsystem Responsibility Map

**Status:** Architecture responsibility map; accepted boundaries plus explicitly marked open details.  
**Normative inputs:** Accepted ADR-01–ADR-43 and the explicitly scoped frozen contracts.  
**Decision effect:** Records the accepted responsibility decomposition, including ADR-32 and ADR-39–ADR-42. It does not authorize implementation or settle details explicitly left open.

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
| Console Core / FNC | Backend-independent bounded text input/output mechanism, output routing, and backend lifecycle | Kernel mechanism; Userspace Shell accesses it only through a narrow, bounded, versioned, Capability-authorized interface over existing IPC/syscall mechanisms. No raw framebuffer or hardware authority crosses to Shell. Current Limine Boot Adapter (temporary bootloader path) supplies normalized Boot Contract FramebufferInfo; the intended future Ferrum-owned bootloader must supply the same bootloader-neutral contract. A future UEFI adapter may also supply it. GOP output and Serial are independent; input is separate. Panic/NMI paths bypass FNC. | [Boot Shell and FNC](../../diagnostics/BOOT-SHELL.md), WP-15 | Owner-approved design direction; review resolutions recorded; interfaces and implementation remain pending |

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

## 4. Proposed defaults, accepted decisions, and remaining contract details

The following architecture-level defaults are documented in [Hybrid Default Design Resolutions](HYBRID-DEFAULT-DESIGN-RESOLUTIONS.md) and reviewed in [Review 11](REVIEW-11-HYBRID-OPEN-TOPICS.md). They are proposed directions, not accepted ADRs or frozen interfaces:

- producer-owned enumeration with Platform Layer context and bus-specific Kernel enumerators;
- bounded, revisioned hotplug notifications treated as hints, with snapshot resynchronization after gaps;
- a semantic binding lifecycle coordinated by Userspace Device Management and Driver Framework, with Kernel grants as an independent activation prerequisite;
- one exclusive active binding per independently assignable device function by default; shared binding only under an explicit device-class contract;
- Kernel-owned interrupt mechanics and bounded event/IPC notification to user-mode drivers, never Userspace execution in hard-IRQ context;
- MMIO as the preferred controlled direct-access path; x86 port I/O mediated per operation by default;
- untrusted DMA denied without verified IOMMU/equivalent containment;
- Service Supervisor as health/recovery coordinator only, with no resource ownership, grant inheritance, or authority to declare hardware quiescent;
- Userspace-first storage, filesystem, networking, graphics, input, and audio policy, with Kernel mechanisms kept narrow and resource-specific.

The following security-sensitive architecture choices are now accepted by ADR-39–ADR-42:

1. **Grant requester:** Device Management may request on behalf of a driver only through a bounded Kernel-issued Grant Request Delegation Capability; Kernel authorization remains independent.
2. **Driver trust:** package provenance, boot trust, execution authorization, and Kernel-mode admission are separate; Kernel-mode remains exceptional and requires explicit security/architecture admission.
3. **Shared binding:** one active driver binding per independently assignable function by default; independent sharing requires a device-class/platform proof of partitioning, arbitration, and isolation.
4. **DMA isolation:** use the smallest platform-proven requester isolation unit; an IOMMU group is the default minimum boundary unless narrower isolation is demonstrated.

The following remain open for narrower contracts or concrete consumers:
5. **Platform hardware contracts:** bus protocols, hotplug transport encoding, MMIO attributes/order, port-I/O exceptions, interrupt acknowledgement/masking, IOMMU APIs/requester mapping, reset topology, and hardware-specific quiescence evidence.
6. **Trust implementation:** package formats, algorithms, key enrollment/rotation, update and recovery protocol, and platform-specific verified-boot evidence.
7. **Public interfaces:** I/O request structures, Driver Framework negotiation wire format, Device Management IPC, Supervisor protocol, syscall/API numbers, and stable ABI compatibility policy.
8. **Subsystem-specific products:** filesystem namespace/format, block API, network protocol/socket compatibility, graphics/GPU command validation, and audio latency/API targets.
9. **Diagnostic shell and Console:** execution context, command authorization, command set, Console API details, GOP Boot Handoff, Framebuffer memory policy, rendering contract, and input integration are covered by WP-15. Owner decisions D-01 through D-18 establish the design direction; detailed contracts and implementation remain pending.

The generic I/O request ownership, Accept/terminal-result, cancellation, and buffer-lifetime semantics already have a proposed home in AC-05; choosing concrete request structures is intentionally deferred until the relevant device/service consumers exist. These open items must not be inferred from this map, and none authorizes implementation.


## Diagnostic command environment — WP-15 direction

The diagnostic command environment is a small interactive Ferrum-native command interpreter, not a POSIX shell or utility compatibility layer. Ferrum owns its command vocabulary and semantics. The interpreter dispatches to narrow subsystem interfaces and does not bypass Capability authorization or create a global resource registry.

WP-15 proposes an initial command set including guide, say, reset-view, about, inspect, cpu, ram, threads, tasks, clock, and test-gated verify. System-control commands require explicit authorization and platform support. Filesystem and program-execution commands remain deferred until their real subsystem contracts exist.

See the [WP-15 design](../../changes/WP-15-DESIGN.md) and [command environment note](../../diagnostics/BOOT-SHELL.md). This direction is proposed only and does not authorize implementation.


## 5. Ferrum Native Console boundary

WP-15 defines a small Ferrum Native Console (FNC) for interactive Shell and diagnostic consumers. FNC is a Console mechanism, not a graphics/compositor subsystem and not a global resource registry.

Its owner-approved direction includes a backend-independent Console Core; Serial as the independent diagnostic/CI backend; GOP-compatible framebuffer output as an additional graphical backend role (independent of the bootloader); separately abstracted input; bounded bitmap text rendering; Kernel validation and ownership of the Framebuffer handoff; and backend failure isolation. GOP is output-only. Headless operation remains supported, and no consumer may assume a display is present.

This Console boundary does not imply a general graphics stack, Window Manager, mouse support, keyboard driver implementation, or VGA Text Mode. Those remain outside the initial WP-15 scope. See [WP-15 design](../../changes/WP-15-DESIGN.md) and [Boot Shell / FNC](../../diagnostics/BOOT-SHELL.md). The design direction does not authorize implementation.



### WP-15 Console interface and lifecycle constraints

The FNC/Shell boundary is a narrow version-negotiated logical interface over existing IPC/syscall mechanisms: Query, Write, Read, and separately authorized Control. Query uses read-only diagnostic authority, Write diagnostic-output authority, Read distinct input authority, and Control operation-specific authority. Read is initially a bounded non-blocking dequeue. Rights are Domain-scoped; a write acknowledgement means bounded Kernel acceptance, not guaranteed physical delivery. Fan-out outcomes are explicit, queued Control uses existing AC-04 completion with AC-07 committed-result queryability, and D-09 remains the outer command-result vocabulary. No new syscall or stable ABI is implied.

Serial and GOP have independent bounded queues, worker progress, state, ordering, timeout/error handling, and failure domains. Queue-full rejects new work for the affected backend without blocking producers or overwriting queued records. Degraded means safe but reduced capability; recovery is owner-controlled and requires revalidation before Ready. Exact finite capacities and work budgets require implementation evidence.

GOP consumes normalized Boot Contract FramebufferInfo from the active Boot adapter. Limine is temporary; a future Ferrum-owned bootloader is intended and must satisfy the same bootloader-neutral contract. Its lifecycle is validate, reserve from PMM, safely map, initialize, then Ready. Invalid metadata, reservation conflicts, or unsafe mapping disable GOP only. The framebuffer reservation remains while ownership/mappings may still be live; release requires proof that access has ended. Dynamic hot-unplug is not assumed. IRQ/NMI and panic paths remain independent. See WP-15 §12 for interface semantics, backend concurrency, lifecycle transitions, and required verification.


The current Limine bootloader is a temporary bring-up solution, not Ferrum's intended permanent boot architecture. A future Ferrum-owned bootloader is a long-term direction, but its design and implementation are outside WP-15. Kernel and subsystem contracts must consume normalized Boot Contract data rather than Limine-specific structures.

The Shell must not advertise an interactive prompt until Userspace prerequisites and at least one independently verified input backend are Ready. If no input backend is available, the prompt remains unavailable without affecting boot, panic reporting, diagnostic capture, or non-interactive Serial output.
