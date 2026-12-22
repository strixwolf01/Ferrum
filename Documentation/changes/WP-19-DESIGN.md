# WP-19 — Networking Services

## Status and authority

- **Status:** PROPOSED — DESIGN ONLY; independent review and explicit owner acceptance pending.
- **Implementation:** Not started; this record grants no implementation authorization.
- **Position:** Post-WP-13 Hybrid delivery, after WP-17 Driver and I/O Architecture.
- **Package shape:** One integrated Work Package with one completion and acceptance gate. No child WPs, sub-stages, or separately accepted tracks.

## 1. Objective

Establish a Userspace-first networking architecture with explicit NIC integration, packet ownership, protocol layering, service boundaries, and application-facing interfaces. The design must preserve Kernel mechanism/policy separation and avoid premature commitment to a compatibility model.

## 2. Scope

- Network device integration through WP-17's Driver Framework and reviewed hardware grants.
- Explicit packet and buffer ownership/lifetime across NIC driver, network service, and application-facing boundaries.
- Protocol-stack layering and service composition, including bounded queues, backpressure, and failure behavior.
- Network service identity, startup, supervision, and recovery through WP-16.
- Application-facing communication API semantics, designed from a concrete initial network vertical slice.
- Copying versus shared-buffer/zero-copy trade-offs with explicit isolation, lifetime, and revocation requirements.
- A minimal end-to-end network path and deterministic host/QEMU tests appropriate to the supported virtual platform.

## 3. Architecture constraints

- Network protocol stack and policy remain Userspace-first.
- Kernel supplies only reviewed scheduling, memory, IPC, and hardware-authority mechanisms.
- NIC access requires the Driver Framework and resource-grant path; discovery alone grants no authority.
- Packet ownership and buffer lifetime must remain explicit through queueing, cancellation, service restart, and driver failure.
- Do not assume POSIX sockets, a specific socket ABI, packet representation, zero-copy model, or protocol suite without explicit review.
- Any DMA/bus-mastering path must satisfy ADR-42's verified requester-isolation boundary and the relevant quiescence requirements.

## 4. Exclusions

- A universal networking API imposed before a concrete consumer exists.
- Kernel-resident general-purpose network policy or protocol stack.
- Wireless management UI, VPN product behavior, or application-specific protocols.
- A broad physical NIC driver catalogue.
- Filesystem/storage semantics (WP-18).

## 5. Dependencies

Depends on WP-13 completion, WP-14 foundations, WP-16 service infrastructure, and WP-17 Driver and I/O Architecture. WP-18 is not a prerequisite; storage and networking remain independent consumers of the shared driver/I/O contracts.

## 6. Integrated acceptance criteria

1. Network device, driver, network service, and application-facing responsibilities are explicit.
2. Packet/buffer ownership, queue bounds, backpressure, cancellation, and service-restart behavior are defined and tested.
3. Protocol layering and the initial application-facing API are justified by a concrete vertical slice, not assumed compatibility.
4. DMA use is denied unless the required requester isolation is verified; buffer release requires complete device and translation quiescence evidence.
5. A minimal end-to-end network path demonstrates transmit/receive ownership and failure handling on the supported virtual platform.
6. Tests cover malformed packets/metadata, queue exhaustion, peer/service loss, cancellation, and stale device generations.
7. No premature POSIX or public ABI stability claim is made.

## 7. Final evidence

Provide the network subsystem map, packet ownership state model, API/compatibility rationale, driver integration contract, bounded-queue and fault tests, QEMU/OVMF evidence, and explicit protocol/platform limitations.
