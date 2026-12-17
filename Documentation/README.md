# Ferrum Kernel Documentation

This is the engineering documentation tree for Ferrum Kernel. Its organization is topic-oriented and subsystem-owned; the taxonomy and content are specific to Ferrum.

## Start here

- [Admin guide](admin-guide/README.md)
- [Development tools](dev-tools/README.md)
- [Maintainer guide](maintainer/README.md)
- [Kernel hacking](kernel-hacking/README.md)

## Kernel internals

- [Architecture-specific mechanisms](arch/README.md)
- [Boot](boot/README.md)
- [Core API](core-api/README.md)
- [Firmware and platform](firmware/README.md)
- [Locking](locking/README.md)
- [Memory management](memory/README.md)
- [Process model](process/README.md)
- [Scheduler](scheduler/README.md)
- [IPC](ipc/README.md)
- [Diagnostics](diagnostics/README.md)
- [Rust](rust/README.md)

## Interfaces and engineering

- [ABI](abi/README.md)
- [Userspace API](userspace-api/README.md)
- [Driver API](driver-api/README.md)
- [Driver model](driver-model/README.md)
- [Testing](testing/README.md)
- [Security](security/README.md)
- [Change management](changes/README.md)

## Normative architecture and design

The canonical architecture baseline, accepted ADRs, technical contracts, freeze records, reviews, and implementation plan are maintained inside this repository:

- [Architecture and design index](architecture/README.md)
- [Architecture overview](architecture/docs/ARCHITECTURE.md)
- [Decision register (ADR-01–ADR-31)](architecture/docs/DECISIONS.md)
- [Architecture contracts](architecture/docs/CONTRACTS/README.md)
- [First-slice contract freeze](architecture/docs/CONTRACTS/FREEZE-01-kernel-core.md)
- [Implementation plan](architecture/docs/IMPLEMENTATION-PLAN.md)
- [Historical design archive](architecture/archive/README.md)

There is no external design-repository dependency. Historical drafts and research notes are retained in the archive and do not override accepted ADRs or frozen contracts.

## Documentation rules

1. Put each document in the subsystem or topic directory that owns it.
2. Keep normative architecture and contract records under Documentation/architecture/.
3. Distinguish accepted decisions, frozen contracts, proposals, implementation notes, and verified results.
4. Record validation evidence; never infer that code works because documentation exists.
5. Keep first-slice exclusions visible; a documentation section does not imply the subsystem is implemented.
