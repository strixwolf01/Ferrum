# I/O Manager

**Status:** Accepted architectural responsibility; detailed contract proposed/deferred.

The I/O Manager is the Kernel-side owner of generic device-I/O request lifecycle mechanics. Its responsibility is distinct from IPC and from device-family semantics.

## Responsibility boundary

The accepted direction assigns generic request submission, queueing, completion, cancellation, and lifecycle coordination to the I/O Manager. Device subsystems retain device-specific operations and meaning. The I/O Manager is not a universal message broker, filesystem, network stack, or universal Device Object manager.

## Related architecture

- ADR-11 — limited I/O Manager.
- ADR-20 — IPC and I/O ownership boundary.
- ADR-21 — minimal common driver contract.
- ADR-23 — Architecture / Platform / Interrupt / HAL / Device Subsystem boundaries.
- [AC-05 — I/O and Driver Framework](../architecture/docs/CONTRACTS/05-io-drivers.md).

## Deferred design questions

Exact request representation, queue ownership, completion tokens, cancellation races, timeout policy, resource grants, interrupt handoff, DMA/IOMMU integration, and quiescence requirements remain subject to architecture review. This page does not freeze an API or authorize implementation.
