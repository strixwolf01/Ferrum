# Ferrum Kernel Documentation

This is the engineering documentation tree for Ferrum Kernel. Its organization follows the topic-oriented approach of the Linux kernel's `Documentation/` tree: a clear top-level index, subsystem-owned sections, and local indexes for navigation. The taxonomy and content are specific to Ferrum.

## Start here

- [Admin guide](admin-guide/README.md) — repository conventions and project-wide engineering guidance.
- [Development tools](dev-tools/README.md) — pinned toolchain, build, and validation workflows.
- [Maintainer guide](maintainer/README.md) — review, ownership, and change management.
- [Kernel hacking](kernel-hacking/README.md) — low-level development and debugging guidance.

## Kernel internals

- [Architecture](arch/README.md) — x86_64 and architecture-specific mechanisms.
- [Boot](boot/README.md) — boot adapter and normalized Boot Contract.
- [Core API](core-api/README.md) — internal Kernel contracts and subsystem interfaces.
- [Firmware and platform](firmware/README.md) — ACPI, platform discovery, timers, and HAL boundaries.
- [Locking](locking/README.md) — synchronization and interrupt/preemption discipline.
- [Memory management](memory/README.md) — PMM, VMM, Address Spaces, TLB, and reclamation.
- [Process model](process/README.md) — Process, Execution Domain, and Thread.
- [Scheduler](scheduler/README.md) — runnable state, dispatch, and scheduling policy.
- [IPC](ipc/README.md) — bounded Channels and transfer semantics.
- [Diagnostics](diagnostics/README.md) — early diagnostics, panic path, and diagnostic service.
- [Rust](rust/README.md) — Rust-specific Kernel engineering rules.

## Interfaces and extensibility

- [ABI and system calls](abi/README.md) — experimental syscall boundary.
- [Userspace API](userspace-api/README.md) — runtime and service-facing interfaces.
- [Driver API](driver-api/README.md) — future driver-facing interfaces.
- [Driver model](driver-model/README.md) — future device and driver model documentation.

## Engineering and assurance

- [Testing](testing/README.md) — unit, property, model/race, fault-injection, and integration tests.
- [Security](security/README.md) — authority, isolation, memory safety, and reporting.
- [Change management](changes/README.md) — work-package traceability and change records.

## Normative architecture

The architecture baseline and frozen contracts live in the separate [Init-DR design repository](https://github.com/Ferrum-Project/Init-DR). In particular:
- [ADR-29](https://github.com/Ferrum-Project/Init-DR/blob/design/architecture-baseline/docs/ADR-29-ferrum-kernel-identity.md) defines project identity and current development scope.
- [ADR-30](https://github.com/Ferrum-Project/Init-DR/blob/design/architecture-baseline/docs/ADR-30-ferrum-licensing-boundary.md) defines the licensing boundary between first-party Ferrum core and independent Userspace software.
- [ADR-31](https://github.com/Ferrum-Project/Init-DR/blob/design/architecture-baseline/docs/ADR-31-ferrum-kernel-license-gpl-2.0-or-later.md) selects GPL-2.0-or-later for Ferrum Kernel.

This implementation documentation explains how the implementation follows those contracts; it does not silently replace them.

## Documentation rules

1. Put each document in the subsystem or topic directory that owns it.
2. Give each section a `README.md` index that defines scope and links to its documents.
3. Link related contracts, ADRs, work packages, and implementation notes explicitly.
4. Distinguish normative contracts, implementation notes, proposals, and verified results.
5. Record validation evidence; never infer that code works because documentation exists.
6. Keep first-slice exclusions visible; a documentation section does not imply the subsystem is implemented.
