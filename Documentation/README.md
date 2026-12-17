# Ferrum Kernel Documentation

This directory is the engineering documentation tree for Ferrum Kernel. Its organization is inspired by the topic-oriented structure of the Linux kernel's `Documentation/` tree, while its contents and taxonomy are specific to Ferrum.

## Documentation map

- [Admin guide](admin-guide/README.md) — repository conventions and project-wide engineering guidance.
- [Architecture](arch/README.md) — architecture-specific implementation notes.
- [Core API](core-api/README.md) — internal Kernel contracts and subsystem interfaces.
- [Development tools](dev-tools/README.md) — build, test, and validation workflows.
- [Driver API](driver-api/README.md) — future driver-facing interfaces; not part of WP-00 implementation.
- [Driver model](driver-model/README.md) — future device and driver model documentation.
- [Kernel hacking](kernel-hacking/README.md) — low-level development and debugging guidance.
- [Maintainer guide](maintainer/README.md) — review, ownership, and change-management rules.
- [Process model](process/README.md) — Process, Execution Domain, Thread, and scheduling.
- [Security](security/README.md) — authority, isolation, memory safety, and reporting.
- [Userspace API](userspace-api/README.md) — syscall, IPC, and runtime interfaces.

## Normative architecture

The architecture baseline and frozen contracts live in the separate [Init-DR design repository](https://github.com/Ferrum-Project/Init-DR). This implementation documentation explains how the implementation follows those contracts; it does not silently replace them.

## Documentation rules

1. Put a document in the subsystem or topic directory that owns it.
2. Give each directory a `README.md` that states its scope and links to its documents.
3. Link related contracts and implementation notes explicitly.
4. Distinguish normative contracts, implementation notes, proposals, and verified results.
5. Record validation evidence; never infer that code works because documentation exists.
