# Driver API

**Status:** Reserved for future driver-facing interfaces.

The accepted minimal driver direction covers registration, resource assignment, request submission, completion, cancellation, failure reporting, and teardown. This page does not define concrete Rust traits, syscall structures, or a stable ABI.

Physical device drivers and DMA remain outside the first vertical slice. Do not add a generic driver API until the Driver Framework contract and its ownership, cancellation, quiescence, and authority semantics have been reviewed.

See [Driver Model](../driver-model/README.md), [AC-05](../architecture/docs/CONTRACTS/05-io-drivers.md), and ADR-04/21 in the [decision register](../architecture/docs/DECISIONS.md).
