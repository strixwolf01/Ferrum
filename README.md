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

WP-00 through WP-09 are accepted and formally closed. WP-10's design is accepted and closed; its implementation is implemented and owner-accepted (2026-12-21), with the documentation-only closure commit still pending. WP-11 (Diagnostic Userspace service) is **IMPLEMENTED — AWAITING INDEPENDENT REVIEW AND OWNER ACCEPTANCE** (see [WP-11](Documentation/changes/WP-11.md)). WP-12 (Vertical-slice verification) has not started. WP-13 (CPU Capability Enablement Design) is defined as a separate proposed, design-only work package; it is not yet accepted or implemented and does not authorize enabling CPU features. The repository contains working boot, memory-management, scheduling, capability, bounded-IPC, syscall/runtime, tested Ring 3 paths, and automatic production startup of the WP-11 diagnostic Userspace service. Ferrum remains a Kernel project, not a complete operating system.

The accepted architecture, ADRs, technical contracts, freeze records, reviews, and implementation plan are maintained in this repository under [Documentation/architecture/](Documentation/architecture/README.md). There is no separate design-repository dependency.

## Branch policy

- `main` is the stable repository baseline and must remain untouched unless the owner explicitly authorizes a change there.
- `dev` is the active integration branch and the target for authorized work-package changes.
- Do not create a separate work branch or pull request unless explicitly requested or required to contain an exceptional risk.
