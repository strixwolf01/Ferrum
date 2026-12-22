# Driver Model

**Status:** Accepted hybrid execution direction; detailed model deferred.

Ferrum supports both user-mode and kernel-mode drivers under a common minimal contract. Prefer user mode when isolation is practical; kernel mode requires a concrete technical justification. The Kernel remains responsible for hardware authority and safety invariants.

Device-family semantics remain with their device subsystems. This model does not introduce a universal Device Object or mandatory global resource registry.

Open design areas include device identity and discovery, driver registration and binding, trust/loading policy, resource grants, interrupt delivery, DMA/IOMMU, cancellation, teardown, and quiescence. See [AC-05](../architecture/docs/CONTRACTS/05-io-drivers.md), ADR-04, ADR-21, and ADR-23.
