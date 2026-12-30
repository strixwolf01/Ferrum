# Ferrum Kernel Documentation

This is the engineering documentation index for Ferrum Kernel. The structure follows an audience- and subsystem-oriented model inspired by the Linux kernel documentation tree, while preserving Ferrum's own Hybrid Kernel boundaries. The directory taxonomy is a navigation aid; it does not imply that every listed subsystem is implemented.

## Start here

- [Current architecture and implementation status](CURRENT-STATUS.md) — canonical status summary (WP-00–WP-14).
- [Architecture and design records](architecture/README.md) — accepted architecture, ADRs, contracts, reviews, and planning.
- [Boot](boot/README.md) — boot adapter, normalized Boot Contract, and early ownership.
- [Kernel hacking](kernel-hacking/README.md) — practical low-level development guidance.
- [Development tools](dev-tools/README.md) — build and local validation.
- [Testing](testing/README.md) — unit, fault-injection, integration, and QEMU/OVMF evidence.
- [Maintainer guide](maintainer/README.md) — review and acceptance practices.
- [Admin guide](admin-guide/README.md) — repository and operational information.

## Kernel internals

- [Architecture-specific mechanisms](arch/README.md)
- [Firmware and platform](firmware/README.md)
- [Core API](core-api/README.md)
- [Memory management](memory/README.md)
- [Process and execution model](process/README.md)
- [Scheduler](scheduler/README.md)
- [IPC](ipc/README.md)
- [I/O Manager](io-manager/README.md)
- [Diagnostics](diagnostics/README.md)
- [Locking](locking/README.md)
- [Security](security/README.md)
- [Rust](rust/README.md)

## Drivers and device integration

- [Driver API](driver-api/README.md) — driver-facing contracts; currently reserved.
- [Driver model](driver-model/README.md) — device/driver identity, binding, and lifecycle; currently reserved.
- [Device management](device-management/README.md) — future Userspace device-management service; planning only.
- [Firmware and platform](firmware/README.md) — platform discovery and topology.

## Userspace services and interfaces

- [Userspace API](userspace-api/README.md) — experimental syscall/runtime/service interfaces.
- [Service model](services/README.md) — service lifecycle, supervision, and IPC boundaries.
- [Filesystems and storage](filesystems/README.md) — future storage and filesystem services.
- [Networking](networking/README.md) — future network services and protocol stack.
- [ABI](abi/README.md) — syscall and binary interface status.
- [Diagnostics](diagnostics/README.md) — early Kernel diagnostics and the planned diagnostic CLI.

## Normative architecture and design

The canonical architecture baseline, accepted ADRs, technical contracts, freeze records, reviews, and implementation plan live in this repository:

- [Architecture overview](architecture/docs/ARCHITECTURE.md)
- [Hybrid subsystem responsibility map](architecture/docs/HYBRID-SUBSYSTEM-MAP.md)
- [Hybrid architecture roadmap](architecture/docs/HYBRID-ROADMAP.md)
- [Documentation governance](architecture/docs/DOCUMENTATION-GOVERNANCE.md)
- [Decision register](architecture/docs/DECISIONS.md)
- [Architecture contracts](architecture/docs/CONTRACTS/README.md)
- [First-slice contract freeze](architecture/docs/CONTRACTS/FREEZE-01-kernel-core.md)
- [First vertical-slice implementation plan](architecture/docs/IMPLEMENTATION-PLAN.md)
- [Historical design archive](architecture/archive/README.md)

## Documentation rules

1. Keep one normative primary document per subject; other documents link to it.
2. Keep accepted architecture, ADRs, contracts, and freeze records under `Documentation/architecture/`.
3. Distinguish accepted, frozen, proposed, deferred, superseded, and verified status.
4. A directory or roadmap entry is not evidence that a subsystem is implemented.
5. Record test evidence and limitations; never infer correctness from documentation or a successful boot alone.
6. Preserve historical records with explicit supersession links rather than silently deleting their provenance.
7. Do not turn open design questions into implied decisions. Record them for explicit architecture review.
