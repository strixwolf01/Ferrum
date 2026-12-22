# WP-16 — Hybrid Service Infrastructure

## Status and authority

- **Status:** PROPOSED — DESIGN ONLY; independent review and explicit owner acceptance pending.
- **Implementation:** Not started; this record grants no implementation authorization.
- **Position:** Post-WP-13 Hybrid delivery, after the WP-13 and WP-14 foundations.
- **Package shape:** One integrated Work Package with one completion and acceptance gate. No child WPs, sub-stages, or separately accepted tracks.

## 1. Objective

Establish the common Userspace service infrastructure required to start, identify, discover, supervise, observe, and recover Ferrum services without turning the Kernel into a policy supervisor or creating a universal resource registry.

The package covers the shared service lifecycle and coordination mechanisms, not the internal implementation of every service.

## 2. Scope

- Service identity and incarnation semantics, including restart behavior.
- Explicit service startup and readiness protocol, with bounded failure reporting.
- Service registration and discovery consistent with subsystem-local ownership and the absence of a mandatory global Resource Registry.
- Health reporting and bounded monitoring signals.
- Dependency declarations and dependency-state handling, including Degraded and Blocked outcomes.
- Userspace Service Supervisor coordination for startup, health, restart policy, and failure reporting.
- Recovery workflows that distinguish service process recovery from resource recovery.
- IPC contracts and Capability requirements needed by the service infrastructure, defined only for concrete consumers.
- Deterministic tests for startup races, duplicate/stale registration, service exit, restart, dependency loss, and supervisor failure.

## 3. Ownership and lifecycle invariants

- The Supervisor coordinates policy; it does not own supervised resources or inherit their Capabilities.
- A restart creates a new execution identity. Handles and Capabilities are not implicitly inherited.
- Parent/child ownership and independent lifecycle execution remain governed by accepted lifecycle decisions.
- No implicit ownership transfer, automatic adoption, or automatic cascade destruction.
- A dependency does not make the dependent service the lifecycle owner of another service's resources.
- Hardware grant revocation and resource quiescence remain responsibilities of the resource-owning Kernel subsystem; a service exit or health timeout is not quiescence evidence.
- Unknown resource state remains denied or quarantined under the accepted contracts.

## 4. Exclusions

- Driver Framework and device-family implementation (WP-17).
- Storage/filesystem, networking, graphics, input, and audio service implementations.
- A mandatory global service/resource registry.
- Automatic resource ownership transfer or Capability inheritance.
- A generic workflow engine or distributed service manager.

## 5. Dependencies

Depends on WP-13 completion, WP-14 foundations, and the accepted WP-10–WP-12 Userspace/IPC baseline. It should precede service-dependent Driver Framework and device-management integration in WP-17.

## 6. Integrated acceptance criteria

1. Service identity, registration/discovery, startup/readiness, health, dependency, and restart semantics are documented as one coherent lifecycle.
2. Supervisor authority is limited to coordination and policy; Kernel-enforced Capability and resource authority remain independent.
3. Restart cannot inherit stale execution identity, Handles, Capabilities, or hardware grants.
4. Dependency failure and supervisor failure have explicit bounded outcomes without implicit ownership changes.
5. Hardware-resource recovery is gated by resource-owner quiescence evidence, not service health assertions.
6. IPC and Capability use is bounded and consumer-driven; no premature universal ABI or registry is introduced.
7. Host and QEMU/OVMF tests cover normal startup, races, restart, dependency loss, stale identity, and failure containment.

## 7. Final evidence

Provide lifecycle/state diagrams, authority matrix, service protocol contracts, failure/recovery matrix, dependency model, race/fault tests, QEMU/OVMF evidence, and documented limitations.
