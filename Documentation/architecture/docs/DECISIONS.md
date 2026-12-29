# Ferrum Kernel — Architecture Decision Register

**Status:** Working register. Do not renumber decisions.  
**Accepted:** ADR-01–ADR-43.  
**Proposed, not accepted:** None in this register.

## Accepted decisions

### ADR-01 — Long-term technical architecture
**Accepted.** General-purpose, modular system architecture; desktop remains a possible long-term target, not a current product-completion claim. Product-facing identity and current development scope are clarified and superseded where applicable by ADR-29.

### ADR-02 — Kernel architecture
**Accepted.** Modular Hybrid Kernel. Windows NT is a structural reference, not a template.

### ADR-03 — Kernel executive
**Accepted.** Kernel-mode executive includes Memory Manager, Process/Thread Manager, Scheduler, narrow Object/Handle Manager, Security Reference Monitor, IPC core, and limited I/O Manager. Filesystem, networking, graphics/compositor, and audio services are primarily user mode.

### ADR-04 — Driver execution
**Accepted.** Hybrid user-mode and kernel-mode drivers under a common minimal contract. Prefer user mode when practical; kernel mode requires technical justification. Kernel controls hardware authority.

### ADR-05 — Resource model
**Accepted.** Resource-centric, subsystem-owned identity/state/operations. No universal Base Object. Identity, Handle, Capability, and Ownership are distinct.

### ADR-06 — Capability security
**Accepted.** Capability is authority; Handle alone is not. Rights and scope are explicit. Transfer/delegation is explicit; derivation only narrows authority; sensitive access is kernel-validated.

### ADR-07 — Process and Thread
**Accepted.** Process is a management/lifecycle entity; Thread is a CPU execution/scheduling unit. Multiple threads may share an address space. Exact Process–Execution Domain relationship is deferred.

### ADR-08 — Memory
**Accepted.** Layer physical memory, virtual memory/address spaces, mapping, resource-specific memory representations, and higher-level user-space policy. Kernel enforces mapping and reclamation invariants.

### ADR-09 — IPC
**Accepted.** Bounded message passing, asynchronous endpoints, explicitly authorized shared memory, notifications, and capability-controlled access. No universal exactly-once promise; define cancellation and partial completion.

### ADR-10 — Scheduler
**Accepted.** Hybrid priority + fair preemptive scheduling. Add deadline, inheritance, and advanced affinity only when justified; begin with a simple measurable design.

### ADR-11 — I/O
**Accepted.** Limited I/O Manager for generic request/queue/completion mechanics. Device subsystems own device semantics. No mandatory universal Device Object.

### ADR-12 — Hardware abstraction
**Accepted.** Separate architecture, platform, interrupt, HAL, and device-subsystem responsibilities. Keep HAL small; x86_64 first.

### ADR-13 — Lifecycle and recovery
**Accepted.** At most one lifecycle owner per resource; standalone resources may have none. Parent failure does not imply cascade destruction or ownership transfer. Dependency is not ownership. Quarantine uncertain reclamation.

### ADR-14 — Boot
**Accepted.** x86_64 + UEFI initially. Limine behind a boot adapter; define an independent boot contract. Validate with QEMU/OVMF.

### ADR-15 — ABI
**Accepted.** Layered custom kernel/execution/IPC ABI. POSIX is optional compatibility, not foundational. Do not freeze ABI prematurely.

### ADR-16 — User space
**Accepted.** Modular user-space services for filesystem, networking, graphics/desktop, audio, input, session, and application runtime. Supervisor coordinates but does not own all resources. IPC/capability communication and failure isolation.

---

## Accepted decisions — owner approved

### ADR-17 — Process and Execution Domain separation
**Accepted.** Process is management/lifecycle; Execution Domain is the security/authority boundary; Thread is CPU execution; Address Space is a separate memory resource; Capability Space belongs to Execution Domain, not Thread. Initial implementation may use one primary Execution Domain per Process without making that a permanent invariant.

### ADR-18 — Narrow Object/Handle Manager
**Accepted.** Generic manager provides only proven shared mechanics (e.g. handle-table mechanics, safe reference tracking where needed, justified namespaces). Resource identity, state, and operations remain subsystem-owned. No universal object header or operation set.

### ADR-19 — Resource-specific memory representations
**Accepted.** Do not mandate a universal Memory Object. Use representations appropriate to physical frame extents, address spaces, mappings, shared-memory regions, and other distinct resource semantics.

### ADR-20 — IPC/I/O boundary
**Accepted.** IPC owns inter-domain communication. I/O Manager owns generic I/O request lifecycle. Device subsystems own device-specific meaning. Shared completion/cancellation vocabulary does not require shared implementation or ownership.

### ADR-21 — Minimal driver contract
**Accepted.** Common contract covers registration, resource assignment, request submission, completion, cancellation, failure reporting, and teardown. NVMe, USB, GPU, audio, and other family-specific semantics remain in their subsystems.

### ADR-22 — Incremental scheduler
**Accepted.** Stage implementation: single-core preemption; priority classes; fairness/starvation control; priority inheritance if needed; deadline scheduling only with evidence; SMP and advanced affinity later.

### ADR-23 — HAL/platform boundary
**Accepted.** Architecture Layer owns CPU/ISA behavior; Platform Layer owns firmware/platform discovery and topology; Interrupt Core owns interrupt mechanics; HAL exposes narrow upper-layer interfaces; Device Subsystems own device-family behavior.

### ADR-24 — Subsystem-local accounting
**Accepted.** Begin with subsystem-local accounting and explicit limits. Kernel enforces safety-critical bounds and checked invariants. Avoid mandatory global quota manager/hierarchical quota tree unless repeated cross-subsystem needs justify it.

### ADR-25 — Rust-first kernel language
**Accepted.** Rust is primary kernel language; Assembly is limited to machine boundaries; C is used only for concrete technical reasons. Do not introduce a co-equal second systems language without evidence.

### ADR-26 — Virtual-first hardware scope
**Accepted.** QEMU/OVMF first; incrementally bring up CPU, memory, interrupts, timers, scheduling, storage, basic input/display, then networking/audio/advanced graphics. Do not grant untrusted DMA authority without appropriate IOMMU protection; IOMMU need not block earliest boot.

### ADR-27 — Single-core before SMP
**Accepted.** Validate core invariants on one CPU first. Preserve room for SMP, but defer broad locking/cross-CPU coordination until memory, interrupt, scheduling, and lifecycle contracts stabilize.

### ADR-28 — Experimental ABI until stabilization
**Accepted.** Version early kernel, execution, and IPC contracts but treat them as experimental. Stabilize after an end-to-end user-space vertical slice; make incompatible changes explicit and controlled.

---

### ADR-29 — Ferrum Kernel identity and development scope
**Accepted.** The sole project is Ferrum Kernel and the Kernel is named Ferrum. The current effort is Kernel development, not a claim of a complete operating system. No separate parent project, Ferrum System, or product family is defined. ADR-29 supersedes only the product-facing framing of ADR-01; accepted technical architecture remains unchanged.

### ADR-30 — Ferrum core and independent Userspace licensing boundary
**Accepted.** Ferrum Kernel and first-party Ferrum core components are intended to share a strong-copyleft policy. Independent Userspace applications and independently maintained third-party components are not subject to a blanket requirement to use that license and may select their own license, subject to applicable legal and dependency terms. The exact license for Ferrum Kernel is selected by ADR-31; other first-party components remain subject to classification under this boundary. See [ADR-30](ADR-30-ferrum-licensing-boundary.md).

### ADR-31 — Ferrum Kernel license: GPL-2.0-or-later
**Accepted.** Ferrum Kernel is licensed under GNU GPL version 2 or any later version (`GPL-2.0-or-later`). This selection applies to the Kernel source in the implementation repository and does not impose GPL on independent Userspace applications. See [ADR-31](ADR-31-ferrum-kernel-license-gpl-2.0-or-later.md).

### ADR-32 — I/O, Driver Framework, Device Management and Service Supervision boundaries
**Accepted.** The Kernel I/O Manager owns only generic I/O request lifecycle mechanics, including bounded request handling, queueing, completion, and cancellation; it does not own device-family, filesystem, or network policy. The Driver Framework defines the common driver lifecycle/request contract and the Kernel enforces hardware authority and safety constraints across both user-mode and kernel-mode drivers. User-mode drivers are preferred when practical; kernel-mode placement requires a concrete technical justification. Device Management is a Userspace policy service responsible for device/driver discovery policy, matching/binding coordination, and coordination with driver services; privileged hardware operations remain Kernel-authorized. The Service Supervisor is a separate Userspace coordination service responsible for service startup, health monitoring, failure reporting, and policy-driven recovery; it does not automatically own the resources or capabilities of supervised services. This decision fixes these responsibility boundaries only. Exact bus-enumeration mechanisms, protocols, authority grants, binding state machines, kernel-driver admission, DMA/IOMMU, interrupt delivery, and recovery details remain open for subsequent contracts and decisions.


### ADR-33 — Hardware Enumeration and Device Binding Boundary
**Accepted.** Kernel-mode platform and bus-specific mechanisms own safe hardware enumeration and discovery of validated device facts, topology, and resource descriptions needed by the system. These mechanisms expose bounded, validated discovery results; discovery alone grants no device-control, interrupt, DMA, or bus-mastering authority. The Userspace Device Management service owns matching policy, driver selection, binding/unbinding coordination, and coordination with driver services. All privileged resource assignment and hardware access remain subject to explicit Kernel authorization. This decision establishes the mechanism/policy boundary only; exact bus protocols, enumeration ownership across platform layers, hotplug event delivery, device identity/generation, resource-description formats, binding state machines, and authority-grant/revocation contracts remain open.

### ADR-34 — User-mode Driver by Default
**Accepted.** Driver execution uses a user-mode-by-default policy. Drivers should execute in isolated Userspace services whenever the required hardware operations and performance constraints can be supported through the Kernel's validated interfaces. Kernel-mode driver execution is an exception and requires a documented technical justification showing why a user-mode placement is unsuitable, together with explicit review of the additional Kernel trust, failure, and maintenance impact. Both execution modes use the common Driver Framework contract; hardware authority, resource assignment, interrupt delivery, DMA/IOMMU access, and other privileged operations remain explicitly Kernel-authorized. This decision does not assign individual device families to an execution mode. It establishes the default placement policy only; exact admission criteria, isolation guarantees, IPC/API shape, performance thresholds, and per-family placement remain open for detailed contracts.

### ADR-35 — Kernel-mediated Hardware Authorization with Controlled Direct Access
**Accepted.** The Kernel is the authoritative reference monitor for privileged hardware access: device discovery does not grant authority, and every driver receives only explicitly assigned, bounded, and revocable access to the hardware resources and operations required for its role. Where technically appropriate, the Kernel MAY establish a constrained access grant (for example, mapping an authorized MMIO range) that lets a driver perform permitted, repeated device operations directly without a Kernel transition for every register access. Direct access is therefore controlled delegation, not implicit ownership or unrestricted device access. Operations whose safety depends on Kernel mediation—including resource assignment, interrupt configuration/delivery, DMA and bus-mastering authority, IOMMU mappings, and grant revocation/quiescence—remain subject to Kernel enforcement. The architecture does not require every hardware operation to cross the Kernel boundary. This decision establishes the authorization and delegation principle only; exact MMIO/port-I/O interfaces, grant representation and scope, interrupt delivery, DMA/IOMMU, cacheability and ordering rules, revocation/quiescence, and per-device access patterns remain open for detailed contracts and hardware validation.


### ADR-36 — Capability-backed Hardware Grant Lifecycle
**Accepted.** A Hardware Resource Grant is represented as a resource-scoped Capability associated with a distinct lifecycle record owned by the resource-owning Kernel subsystem. The Capability is the sole authority-bearing representation and is validated by the Kernel under AC-01/AC-07; it binds the authorized subject, target resource identity/generation, rights, and scope. The lifecycle record tracks operational state, resource-specific teardown obligations, quiescence evidence, and recovery state, but is not independently authority-bearing: possession of or reference to the record grants no access. The association must be unambiguous and protected against stale identity or slot reuse. The Capability Core owns authority validation and Capability lineage/revocation mechanics; the resource-owning subsystem owns the lifecycle record and resource-specific safety evidence. This preserves the accepted separation between authority, identity, and lifecycle ownership, avoids a global Grant Manager/Resource Registry, and does not prescribe in-memory layout, identifier encoding, syscall ABI, or device-specific revocation/quiescence mechanisms. See AC-12.

### ADR-37 — Direct-access Revocation and Resource-specific Quiescence
**Accepted.** Hardware-grant revocation separates (1) Kernel authority closure, which prevents subsequent mediated authority validation from succeeding, from (2) withdrawal of every direct-access path established by the grant. A revoked metadata state alone does not establish that MMIO mappings, port-I/O access, interrupt paths, or device-side DMA permissions are unusable. The resource/platform-owning Kernel subsystem must withdraw applicable paths and obtain the required architecture-specific completion evidence before declaring teardown complete. No universal direct-access revocation primitive is mandated; the concrete mechanism belongs to the applicable resource/platform contract. The initial single-core implementation may rely only on its explicitly documented single-core assumptions and must not imply SMP safety; SMP requires appropriate cross-CPU synchronization and translation-invalidation completion. Quiescence uses a common proof obligation with resource-specific evidence: each applicable resource contract identifies activities/references to stop, evidence sources, responsible owners, ordering, bounded waits, and quarantine behavior. The resource-owning Kernel subsystem makes the final quiescence determination; driver or Userspace acknowledgements alone cannot authorize reuse. Unknown or incomplete evidence means Quarantined, never Released. See AC-12 Sections 11.12–11.13.

### ADR-38 — Owner-scoped Device Identity, Generation, and Discovery Snapshots
**Accepted.** Device Identity is issued and owned by the Kernel subsystem or bus/platform enumerator responsible for discovering the Device Instance; identity is scoped to that producer and does not require a global Device Registry or universal Device Object. A Device Instance reference distinguishes its owner scope, owner-local identity, and generation. Device Locator is not Device Identity, and Device/resource identity, Handle, Capability, and Ownership remain distinct. A new incarnation receives a generation that cannot make an old reference valid again; generation must not wrap or be reused into validity, and an identity slot that cannot advance safely is retired. Each Resource retains its own identity under its resource-owning subsystem; Device-to-resource associations do not transfer ownership or authority. Discovery is published as immutable, versioned snapshots that distinguish Kernel-validated facts from untrusted or advisory source claims. Producer Snapshot Revision orders publications and detects missed/out-of-order notifications; it is distinct from Device Generation, and consumers with uncertain event history must resynchronize from a current snapshot. Discovery, matching, binding, and authorization remain separate; discovery descriptors grant no authority. Exact identity encoding, generation width, descriptor field schema, serialization, transport, compatibility policy, and physical-address exposure details remain open for narrower contracts. See proposed AC-11 Sections 3 and 13.
---


### ADR-39 — Capability-authorized Hardware Grant Requests
**Accepted.** Userspace Device Management may request a Hardware Resource Grant for a selected driver Execution Domain only through an explicit, Kernel-issued, bounded Grant Request Delegation Capability. The requester, intended subject, target Device identity/generation, resource identity, rights, and scope remain distinct and are independently validated by the Kernel. The delegation Capability authorizes requesting only; it is not the resulting hardware grant and cannot bypass Capability Core or resource-owner checks. The resource-owning Kernel subsystem retains preparation, lifecycle, withdrawal, and quiescence responsibility. Exact representation, issuance policy, scope encoding, and transport remain open. See [ADR-39](ADR-39-hardware-grant-request-delegation.md).

### ADR-40 — Layered Driver Trust and Kernel-mode Admission
**Accepted.** Driver package provenance/integrity, boot trust, execution authorization, and Kernel-mode admission are separate trust decisions. A valid signature or package-manager result alone does not establish safety or execution authority. Secure Boot/equivalent verified boot is consumed as a platform trust input when available, but is not a universal boot prerequisite; unavailable verification must not be represented as verified. User-mode remains the default under ADR-34. Kernel-mode requires a documented technical case and explicit approval under the system's designated Kernel security/architecture admission policy, enforced by the Kernel; package signature alone is insufficient. Trust revocation does not prove active hardware quiescence; ADR-36/37 and AC-12 still govern teardown. Exact package, key, update, and platform trust mechanisms remain open. See [ADR-40](ADR-40-driver-trust-and-kernel-admission.md).

### ADR-41 — Exclusive Device Binding by Default
**Accepted.** Each independently assignable device function has at most one active Driver Framework binding by default. Multiple clients normally share the selected driver service/API. Multiple independent drivers may share a function only under an explicit device-class/platform contract proving partitioning, arbitration, grant-scope separation, buffer/queue/interrupt/DMA ownership, failure containment, and teardown/quiescence. The Kernel validates each grant independently and does not infer isolation from software-visible queues or interfaces. See [ADR-41](ADR-41-shared-device-binding.md).

### ADR-42 — Hardware-proven DMA Isolation Boundary
**Accepted.** The DMA isolation boundary is the smallest requester/resource unit that the actual platform can demonstrably isolate. An IOMMU isolation group or equivalent requester group is the default minimum boundary unless a platform contract and evidence prove a narrower one. Untrusted DMA is denied absent verified IOMMU or equivalent containment. DMA grants bind current device identity/generation, isolation context, buffers/ranges, direction, and lifetime; memory remains pinned until device stop/drain and required IOMMU/IOTLB completion. Reset scope is not presumed to equal function scope; unknown isolation or quiescence means quarantine, not reassignment. See [ADR-42](ADR-42-iommu-isolation-boundary.md).

### [ADR-43 — Soft-float Kernel Baseline, Rust Inline-Assembly Dispatch, Eager FP/SIMD Switching, and Bounded XSAVE Sizing](ADR-43-soft-float-kernel-fpu-simd.md)
**Accepted by owner (2026-12-29).** Keep the core `ferrum-kernel` crate on the generic soft-float `x86_64-unknown-none` baseline with `no-redzone`, static relocation, the kernel code model, and no `target-cpu=native` or global SIMD enablement. Optimized Kernel FP/SIMD operations remain in narrowly scoped Rust-owned `core::arch::asm!` wrappers with integer/pointer-only interfaces and immutable runtime dispatch published with Release/Acquire ordering; the dispatch defaults to the baseline. Keep `ferrum_context_switch` GPR-only and perform eager per-Thread FP/SIMD save/restore through the shared Rust switch helper before the GPR context switch. Select the strongest verified state mechanism in order `XSAVEOPT64` → `XSAVE64` → `FXSAVE64` → `None`; use deterministic clean state for Kernel-only transitions and the AMD `XSAVEERPTR`-gated x87 pointer mitigation. Bound the maximum XSAVE state area to **4096 bytes**. Kernel-side FP/SIMD use is permitted only through a non-reentrant, non-blocking `KernelFpuGuard` that enforces the required interrupt/preemption invariants. Debug, Release, and Userspace executable artifacts require instruction-level auditing. No standalone C or `.S` implementation is justified by the validated Rust toolchain.

**Rationale and consequences.** This preserves the soft-float safety of early boot, interrupt, NMI, double-fault, machine-check, and panic paths; avoids LazyFP-style lazy acquisition; keeps the toolchain and ABI boundary Rust-first; and bounds per-Thread state allocation to one 4 KiB PMM frame. The decision does not enable AVX-512 execution, SMP, or a public ABI commitment. Those remain subject to their own readiness and review requirements.

## Open design questions — pending detailed contracts

**Hybrid architecture follow-up:** Proposed default resolutions for enumeration/hotplug, binding coordination, interrupt delivery, MMIO/port-I/O, DMA containment, and service supervision are recorded in [HYBRID-DEFAULT-DESIGN-RESOLUTIONS.md](HYBRID-DEFAULT-DESIGN-RESOLUTIONS.md) and [REVIEW-11](REVIEW-11-HYBRID-OPEN-TOPICS.md). These are not accepted ADRs. The genuinely owner-sensitive questions remain listed below; exact hardware protocols and public interfaces remain deferred until their consuming contracts are ready.


- Process-to-Execution-Domain cardinality and lifecycle rules.
- Handle representation, slot reuse, generations, and table ownership.
- Non-device resource identity/generation formats and concrete resource-specific identity strategies.
- Concrete per-platform/per-device access-path withdrawal, stop/drain, and quiescence mechanisms under ADR-36/ADR-37; any shared-function exception must satisfy ADR-41.
- Exact system-call set and calling convention.
- IPC wire format, IDL, and endpoint scheduling.
- Shared-memory mapping, pinning, and transfer.
- I/O request shape and cancellation/completion races.
- Driver trust, loading, signing, kernel-mode admission criteria, and recovery policy.
- Driver execution-mode isolation guarantees, IPC/API shape, performance thresholds, and per-family placement.
- Device Management discovery/binding protocols, exact grant-request delegation representation/issuance policy, and its interaction with bus-enumeration mechanisms.
- Bus/platform enumeration protocols, hotplug event transport/payloads, descriptor field schema/serialization, validated resource-description formats, and concrete IOMMU requester/reset mechanics; ADR-38 and ADR-42 establish the generic identity and isolation boundaries.
- Service Supervisor control protocol, health model, restart eligibility, and recovery-state ownership.
- Scheduler algorithm and priority policy.
- Filesystem format and namespace design.
- Network stack architecture and protocol ownership.
- Graphics API, compositor protocol, and GPU command validation.
- Audio architecture and latency targets.
- Secure Boot, update chain, and recovery environment.
- ABI stabilization criteria.
