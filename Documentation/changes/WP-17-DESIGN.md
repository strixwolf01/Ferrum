# WP-17 — Driver and I/O Architecture

## Status and authority

- **Status:** PROPOSED — DESIGN ONLY; independent architecture review and explicit owner acceptance pending.
- **Implementation:** Not started; this record grants no implementation authorization.
- **Position:** Post-WP-13 Hybrid delivery, after WP-13/WP-14 foundations and WP-16 service infrastructure.
- **Package shape:** One integrated Work Package with one completion and acceptance gate. No child WPs, sub-stages, or separately accepted tracks.

## 1. Objective

Turn the accepted Hybrid driver and I/O boundaries into reviewed, implementable contracts and a minimal validated driver path. Preserve Kernel-enforced hardware authority, Userspace policy, User-mode Driver as the default, and resource-specific lifecycle ownership.

This package establishes the common driver/I/O architecture; it does not implement a catalogue of physical device drivers.

## 2. Scope

- Driver Framework lifecycle and registration contracts across User-mode and explicitly admitted Kernel-mode drivers.
- Device Management matching, desired binding, bind/unbind coordination, and immutable discovery-snapshot consumption.
- Binding lifecycle and exclusivity rules from ADR-41, including proof requirements for any shared-function exception.
- Generic I/O request lifecycle consistent with AC-05: ownership transfer, bounded queueing, completion, cancellation, terminal results, and buffer lifetime.
- Hardware Grant Request flow consistent with ADR-36/37/39 and AC-12, including delegation Capability validation, separate authority closure and access-path withdrawal, and resource-owner quiescence.
- Driver trust and Kernel-mode admission workflow consistent with ADR-40.
- Kernel-owned interrupt mechanics and bounded deferred notification to User-mode Drivers.
- MMIO and x86 port-I/O access contracts, including mapping granularity, memory type, ordering, and withdrawal constraints.
- DMA/IOMMU requester isolation, buffer pinning, stop/drain, invalidation, reset scope, and quarantine contracts consistent with ADR-42.
- One minimal end-to-end driver/device-function path sufficient to validate the common contracts.

## 3. Required architecture work before implementation

AC-05 remains Proposed, and AC-11/AC-12 remain Proposed rather than frozen implementation specifications. This WP must identify and review every required contract/ADR amendment before code relies on it. Exact IPC layouts, syscall numbers, package encodings, requester-ID formats, IOMMU APIs, and device-specific reset sequences must be selected only where the concrete validation path requires them.

Before admitting any Kernel-mode driver, WP-17 must assess the platform's SMEP/SMAP availability and readiness. Kernel-mode driver admission remains blocked if required protections are unavailable or their entry/user-copy invariants are not proven; User-mode driver implementation is not blocked by this specific gate. Any SMEP/SMAP enablement must follow a separately reviewed design, including CPUID feature checks, clearing AC with `clac` on Kernel entry, balanced `stac`/`clac` user-copy windows, and negative tests. WP-17 must not silently implement or assume these protections.

The design must preserve:
- discovery is not authority;
- one active driver binding per independently assignable function by default;
- User-mode Driver by default; Kernel-mode is an explicitly reviewed exception;
- no untrusted DMA without verified requester isolation;
- unknown quiescence or isolation state means deny/quarantine;
- the resource-owning Kernel subsystem retains preparation and quiescence responsibility.

## 4. Exclusions

- A universal I/O broker or universal request structure imposed on every subsystem.
- A global Device Registry, Grant Manager, or Trust Manager.
- Broad PCI/device-family driver catalogues.
- Storage/filesystem and networking service semantics (WP-18/WP-19).
- GPU, audio, and other device-family protocols except what is strictly needed for the minimal validation path.
- Relaxation of ADR-39–ADR-42 or frozen AC-03/06/07 scopes.

## 5. Dependencies

Depends on WP-13 completion, WP-14 platform/Kernel foundations, WP-16 service infrastructure, and the accepted WP-10–WP-12 execution/IPC baseline. Uses ADR-32–ADR-42 as the accepted architecture baseline and must preserve the proposed status of AC-05/AC-11/AC-12 until their required scopes are explicitly reviewed and accepted.

## 6. Integrated acceptance criteria

1. Driver Framework, Device Management, I/O Manager, Platform, Interrupt, Capability, and resource-owner responsibilities are unambiguous.
2. Binding, grant, revoke, access-path withdrawal, quiescence, teardown, and quarantine form one consistent lifecycle.
3. Driver trust, execution authorization, and Kernel-mode admission are distinct and testable.
4. Generic I/O request ownership, cancellation, buffer lifetime, and exactly-one terminal result are specified and tested.
5. Interrupt notification is bounded and deferred; Userspace never runs in hard-IRQ context.
6. DMA is denied unless verified isolation is active for the platform-proven requester isolation unit; teardown cannot release buffers before required stop/drain and invalidation evidence.
7. A minimal driver path passes positive, negative, failure, cancellation, stale-generation, revoke, and teardown tests.
8. All contract changes are reviewed before implementation; no ABI or hardware protocol is frozen by implication.

## 7. Final evidence

Provide accepted contract/ADR deltas, subsystem authority matrix, binding/grant state model, request lifecycle model, driver trust/admission record, interrupt and DMA safety evidence, minimal-driver QEMU/OVMF results, hardware-manual traceability, negative/property/fuzz test evidence, complete-diff review, and explicit platform limitations.
