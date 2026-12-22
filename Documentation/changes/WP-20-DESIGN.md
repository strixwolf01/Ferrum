# WP-20 — User-Facing OS Service Architecture

## Status and authority

- **Status:** PROPOSED — DESIGN ONLY; independent review and explicit owner acceptance pending.
- **Implementation:** Not started; this record grants no implementation authorization.
- **Position:** Post-WP-13 Hybrid architecture work, after WP-16 service infrastructure and WP-17 Driver and I/O Architecture.
- **Package shape:** One integrated architecture Work Package with one completion and acceptance gate. No child WPs, sub-stages, or separately accepted tracks.

## 1. Objective

Define coherent Userspace service boundaries and dependency contracts for the remaining user-facing OS facilities without prematurely implementing or coupling them to a desktop environment.

This package is intentionally an architecture and contract package. Its purpose is to make the service responsibilities, shared mechanisms, and dependency order explicit before any one of these facilities receives an implementation package.

## 2. Scope

- Graphics and compositor responsibilities, including the boundary between display-device drivers, graphics services, composition, and applications.
- Input-device aggregation, event ownership, delivery, and policy boundaries.
- Audio-device integration, stream ownership, mixing policy, and application-facing service boundary.
- Session management, service composition, application launch/runtime responsibilities, and their interaction with WP-16 service infrastructure.
- Shared Userspace service lifecycle, IPC, Capability, buffer-lifetime, and failure-recovery requirements.
- Dependency mapping among graphics, input, audio, session management, and application runtime.
- Identification of the smallest coherent future implementation candidates, with explicit acceptance evidence and cross-contract changes.

## 3. Architecture constraints

- Graphics/compositor, input, audio, session, and application policy remain Userspace responsibilities by default.
- Kernel provides only reviewed scheduling, memory, IPC, interrupt, and hardware-authority mechanisms.
- Device access uses WP-17's Driver Framework and grant boundaries.
- GPU command validation and DMA isolation require explicit contracts; a Userspace service is not itself proof of hardware isolation.
- Do not create a generic desktop framework, universal event bus, or global service registry without demonstrated cross-subsystem need.
- Do not assume a window system, graphics API, audio API, input API, or application binary format before owner review.
- Each subsystem's resource ownership, failure isolation, and restart semantics must remain explicit.

## 4. Exclusions

- Implementation of a complete desktop environment or graphical shell.
- A mandatory display server, compositor protocol, graphics API, or application ABI.
- Full graphics, input, or audio driver catalogues.
- Application store/package manager and end-user desktop product scope.
- Reopening accepted Kernel/Userspace authority and lifecycle decisions.

## 5. Dependencies

Depends on WP-13 completion, WP-14 foundations, WP-16 service infrastructure, and WP-17 Driver and I/O Architecture. It may consume the contracts from WP-18 or WP-19 where a concrete user-facing service requires storage or networking, but neither is a blanket prerequisite.

## 6. Integrated acceptance criteria

1. Each included service has a clear responsibility, trust boundary, resource owner, and Kernel/Userspace interface.
2. Cross-service dependencies and failure propagation are explicit and do not imply ownership transfer.
3. Device access, DMA, interrupt delivery, and buffer lifetimes conform to WP-17's reviewed contracts.
4. Shared IPC/lifecycle mechanisms are reused only where semantics genuinely match; no universal event bus or framework is introduced by default.
5. The architecture identifies bounded implementation candidates and their evidence requirements without silently creating child WPs.
6. All required contract/ADR changes are reviewed before any implementation is authorized.

## 7. Final evidence

Provide service responsibility and dependency maps, trust/authority matrices, lifecycle and failure models, contract deltas, and a reviewed sequence of bounded future implementation work. This WP does not itself claim that graphics, input, audio, session, or application runtime has been implemented.
