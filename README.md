# Ferrum Kernel

Ferrum is the Kernel under development in this repository. This repository contains Kernel implementation work; it does not claim to provide a complete operating system.

## Start here

- **Documentation:** [Documentation/README.md](Documentation/README.md)
- **Architecture and design:** [Documentation/architecture/README.md](Documentation/architecture/README.md)
- **Build guide:** [Documentation/dev-tools/building.md](Documentation/dev-tools/building.md)
- **Testing guide:** [Documentation/dev-tools/testing.md](Documentation/dev-tools/testing.md)
- **Contributing:** [CONTRIBUTING.md](CONTRIBUTING.md)
- **Security policy:** [SECURITY.md](SECURITY.md)

## License

Ferrum Kernel is licensed under [GNU GPL-2.0-or-later](LICENSE). Independent Userspace applications are not automatically covered by the Kernel license; see [the licensing policy](Documentation/admin-guide/licensing.md) and [ADR-30](Documentation/architecture/docs/ADR-30-ferrum-licensing-boundary.md).

## Development status

WP-00 through WP-12 are accepted and formally closed (WP-10, WP-11, and WP-12 owner-accepted and closed on 2026-12-21; see [WP-11](Documentation/changes/WP-11.md) and [WP-12](Documentation/changes/WP-12.md)). WP-13 (CPU Capability Enablement) is implemented, owner-accepted, and formally closed on 2026-12-29; see [the WP-13 closure record](Documentation/changes/WP-13.md) and [technical design and implementation evidence](Documentation/architecture/docs/CONTRACTS/CPU-CAPABILITY-ENABLEMENT.md). WP-14 (Kernel Engineering and x86_64 Platform Foundations) is implemented and awaiting owner review (not accepted or closed); see [CURRENT-STATUS.md](Documentation/CURRENT-STATUS.md) and [WP-14](Documentation/changes/WP-14.md). WP-15 through WP-20 are future design-only proposals and do not authorize implementation. The repository contains working boot, memory-management, scheduling, capability, bounded-IPC, syscall/runtime, tested Ring 3 paths, single-core ACPI/MADT/xAPIC/IOAPIC/APIC-timer foundations, and automatic production startup of the WP-11 diagnostic Userspace service. Ferrum remains a Kernel project, not a complete operating system.

The accepted architecture, ADRs, technical contracts, freeze records, reviews, and implementation plan are maintained in this repository under [Documentation/architecture/](Documentation/architecture/README.md). There is no separate design-repository dependency.

## Branch policy

- `main` is the stable repository baseline and must remain untouched unless the owner explicitly authorizes a change there.
- `dev` is the active integration branch and the target for authorized work-package changes.
- Do not create a separate work branch or pull request unless explicitly requested or required to contain an exceptional risk.
