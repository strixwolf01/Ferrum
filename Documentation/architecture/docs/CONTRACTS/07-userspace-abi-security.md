# AC-07 — Userspace Services, ABI, Security and Recovery

**Status:** Partially frozen by FREEZE-01: x86_64 syscall entry/return, fault-contained user-copy constraints, and owner-approved WP-13 FP/SIMD and Ring 3 safety addenda. Other sections remain proposed.  
**Architecture:** ADR-03, ADR-04, ADR-06, ADR-15, ADR-16, ADR-24, ADR-25, ADR-28, ADR-43.  
**Owners:** Each Userspace Service owns its protocol and policy; Kernel owns syscall entry, authority enforcement, and safety invariants; Supervisor owns service orchestration.

## 1. Userspace service model

Userspace services are independent execution instances communicating through explicit IPC and Capabilities. Candidate service roles include:
- Service Supervisor;
- Device Management;
- Storage/Volume and Filesystem;
- Network;
- Graphics/Compositor;
- Audio;
- Input;
- Session and Login;
- Application Runtime and package/update services.

These roles are architectural boundaries, not a requirement to create every service in the first milestone. A service may initially be combined with another implementation when separation would add complexity without isolation or ownership benefit. Contracts must preserve the ability to split later.

The Supervisor owns service startup coordination, dependency evaluation, health observation, and restart policy. It does not automatically own every service resource, every Capability, or every child lifecycle. Resource ownership remains with the resource-owning service or explicit lifecycle owner.

## 2. Service graph and identity

Boot services are described as a dependency graph:
- hard dependency: dependent service cannot reach Ready without it;
- soft dependency: service may start in Degraded mode;
- optional dependency: absence removes a feature but does not block service readiness.

Cycles are rejected or broken by an explicit staged-start contract; they are not resolved through unbounded retry.

A stable logical service name is distinct from an ephemeral instance identity/generation. Restart creates a new instance. Clients must detect PeerLost and reconnect through an explicit discovery/authorization path; stale endpoint references never silently resolve to the new instance.

Restart uses bounded backoff and crash-loop containment. Restart is not automatic for every failure class. A service whose state cannot be safely reconstructed may remain stopped or degraded pending recovery.

## 3. User, session and application identity

User and interactive Session identity are Userspace policy concepts. Kernel enforces Execution Domain and Capability authority, not a global username/password policy.

A session transition or logout revokes session-scoped grants and closes relevant Domains according to explicit lifecycle rules. Persistent grants, if later supported, are stored and authorized by a trusted Userspace security service; installation or manifest declaration alone never grants authority.

An application manifest is declarative metadata. It may describe executable identity, version, dependencies, and requested capabilities. A request is not a grant. Unknown or unsupported permissions fail closed or require an explicit compatibility rule.

## 4. Capability grant and revocation UX

A trusted authorization service presents sensitive grant requests and records the user's decision. It must distinguish one-shot, session-scoped, and persistent grants if those modes are supported.

The Kernel remains the enforcement point. A UI decision is not authority until the corresponding Capability is issued through a validated Kernel path. Revocation propagates through the Capability contract and reports incomplete revocation honestly.

The authorization UI and service must not be impersonable by ordinary applications for security-critical prompts. Secure attention and secure surface behavior are separate contracts to be defined by the relevant compositor/input services before production login use.

## 5. ABI layering

The architecture separates:
1. **Kernel Syscall ABI:** minimal, mechanism-oriented, versioned entry points.
2. **Execution Contract:** Process, Domain, Thread, Handle, Capability, and memory semantics.
3. **IPC Protocols:** service-specific, versioned message contracts.
4. **Userspace Runtime API:** startup, TLS, allocation, thread bootstrap, wrappers, and termination.
5. **Compatibility Layer:** optional Userspace implementation such as POSIX, not a Kernel design constraint.

Internal Kernel APIs are not public ABI merely because they are callable across crates. A contract becomes externally stable only when a consumer and compatibility requirement are explicitly identified.

The initial x86_64 register convention is proposed in AC-09. Syscall numbers, exact structure layouts, and final numeric error assignments remain experimental and require a separate ABI table and conformance tests. Input structures are size/version tagged where extensibility is required. Unknown required flags are rejected.

### Syscall entry and return constraints

The x86_64 entry implementation must configure `IA32_LSTAR`, `IA32_STAR`, and `IA32_FMASK` consistently. Because `SYSCALL` does not switch stacks, the entry stub must establish trusted per-core Kernel state and switch to the current Thread's Kernel stack before calling ordinary Kernel code. A reviewed `swapgs` protocol protects the transition between user and Kernel GS state. The NMI entry path must explicitly handle an NMI arriving in the narrow transition window before or after `swapgs`, using the interrupted privilege state and a reviewed GS-state protocol; it must not blindly assume Kernel GS is active. Interrupts remain disabled until the trusted entry stack and state are established.

`RCX` and `R11` are clobbered. `SYSRETQ` is used only after validating canonical user RIP/RSP and safe RFLAGS; unsafe return states use an `IRETQ` fallback. User-controlled selectors, flags, and return addresses are never copied blindly into privileged return state.

### FP/SIMD state across privilege transitions

On CPUs where FP/SIMD execution is enabled for Userspace, each Ring 3 Thread owns an independent x87/SSE/AVX state limited to the OS-enabled `XCR0` components. That state MUST be preserved across `SYSCALL`, `SYSRETQ`, and `IRETQ` transitions; the generic soft-float Kernel entry/return paths MUST NOT clobber it. Any Kernel-side FP/SIMD operation MUST preserve the calling Thread’s state through `KernelFpuGuard`. Initial Ring 3 entry MUST satisfy the System V AMD64 function-entry stack alignment: `RSP % 16 == 8` at `_start`.

### Fault-contained user-memory access

Canonicality and range checks alone do not prove that user memory remains mapped or accessible. Bounded syscall input/output uses fault-contained copy helpers and Address Space page pins:
1. validate length, overflow, alignment, and permitted user range;
2. pin the pages needed for the bounded transfer;
3. copy input into Kernel-owned staging memory;
4. validate the staged copy, not the mutable original;
5. pin output pages before committing a side effect;
6. copy through a fault-contained helper and release pins.

No raw user pointer is retained by an asynchronous operation. The first vertical slice uses bounded copied payloads. Later asynchronous buffers require an explicit pin/shared-memory lifetime contract. A user-copy fault returns a defined fault result and cannot become an unhandled Kernel page fault. If output copying fails after an operation has committed, the ABI does not imply rollback; the Request ID/result remains queryable through its completion contract.

## 6. Runtime and linking

The initial native Runtime is Rust-first and owns process startup, syscall wrappers, TLS, allocator integration, Thread bootstrap, and process termination behavior.

New Userspace Threads MUST begin with deterministic clean FP/SIMD state: x87 control word `FCW=0x037F`, MXCSR initialized to `0x1F80 & MXCSR_MASK`, and enabled vector state initialized to zero. The AMD x87 error-pointer mitigation is applied on the applicable restore paths before state becomes visible to Ring 3.

Multiple Runtime implementations may target the same Kernel ABI. POSIX compatibility, if pursued, is a Userspace library/runtime layer.

Static linking is the initial path. Dynamic linking is deferred until the vertical slice and basic application model are validated. A future dynamic linker must validate image metadata, relocation bounds, library identity/version, and executable mapping permissions before execution.

## 7. Package and update lifecycle

Package installation stages immutable versioned content, verifies metadata/content, and activates through an atomic switch. A running Process may remain on its old image until exit or controlled restart.

Code rollback may be supported when the previous package remains intact. Data rollback is not assumed: it requires reversible migrations or an explicit backup/recovery contract. An interrupted update must leave either the prior valid version or the new verified version active, never a partially written active package.

## 8. Security model and audit

A versioned Threat Model is maintained per release gate. It records assets, attacker capabilities, trust boundaries, assumptions, out-of-scope threats, and required mitigations.

Kernel security responsibilities include:
- validating Capability authority at sensitive effects;
- enforcing Domain isolation and memory permissions;
- validating syscall pointers, lengths, and structure versions;
- constraining device/DMA access;
- preventing unauthorized mapping or resource transfer;
- preserving safe behavior under exhaustion and teardown failure.

Audit is metadata-only by default. It may record opaque identity, Domain, operation class, result, timestamp, and correlation ID. Message payloads, user content, secrets, keys, and raw memory are excluded by default. Audit access and export require explicit authority and bounded retention.

## 9. Recovery policy

Recovery is selected by failure class:
- Kernel invariant failure: controlled panic/stop and bounded diagnostic capture; no assumption of in-place Kernel restart.
- Userspace service crash: Supervisor may restart with backoff if the service contract defines safe reconstruction.
- Driver crash: Device Subsystem coordinates device/driver-specific recovery and quiescence.
- Device loss: report DeviceLost and quarantine uncertain resources.
- Update failure: retain/restore a verified package version; do not assume data rollback.
- Capability revocation failure: report incomplete revocation and retain affected resources as required.

Ring 3 `#MF`, `#XM`, `#UD`, and `#NM` faults are contained through bounded `TerminateUser` handling with metadata-only diagnostics and full Process/Execution Domain teardown. These faults do not trigger lazy FP/SIMD acquisition. Corresponding Kernel-context faults are fatal Kernel invariant failures and follow the bounded fatal-diagnostic path.

A restart does not inherit old authority, endpoint instances, or resource ownership automatically. Recovery must not create implicit grants.

## 10. Resource limits and exhaustion

Each subsystem maintains local accounting and admission limits. Kernel enforces hard safety ceilings and checked invariants. No global hierarchical quota manager is required.

Externally influenced queues, processes, mappings, requests, messages, and retries must have explicit bounds. A small emergency reserve may support teardown and diagnostics, not ordinary application work. Exhaustion returns an explicit result and must not corrupt existing resources.

## 11. Invariants

- **USR-001:** Supervisor coordinates services but does not automatically own their resources.
- **USR-002:** Logical service identity differs from instance generation.
- **USR-003:** Service restart does not transfer old authority implicitly.
- **USR-004:** Manifest/requested permission is not a Capability grant.
- **ABI-001:** Kernel ABI, execution contract, IPC protocol, Runtime API, and compatibility layer are distinct.
- **ABI-002:** ABI remains experimental until vertical-slice validation and explicit stabilization review.
- **ABI-003:** Syscall input structures are validated for size, version, pointer, length, and alignment.
- **SEC-001:** Kernel validates sensitive authority at the effect boundary.
- **SEC-002:** Audit excludes sensitive payload by default.
- **REC-001:** Recovery policy is failure-class-specific.
- **REC-002:** Restart never implies authority or ownership inheritance.
- **RES-001:** Externally influenced growth is bounded and exhaustion is explicit.

## 12. Required tests

- hard/soft/optional service dependency behavior and cycle rejection;
- service crash-loop backoff and new instance generation;
- stale client endpoint after restart;
- manifest requests authority but receives no grant absent authorization;
- grant/revoke propagation and incomplete revocation reporting;
- syscall malformed pointer/size/version/alignment fuzzing;
- unknown required ABI flags rejected;
- static-linked application startup through native Runtime;
- interrupted package activation preserves a verified version;
- audit redaction and bounded retention;
- service restart with no inherited Capability;
- per-subsystem exhaustion cannot consume critical teardown reserve.
