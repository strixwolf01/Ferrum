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

The repository is bootstrapped for WP-00. It currently contains a minimal Rust workspace and a no_std Kernel crate. Bootloader integration, Kernel entry, memory management, scheduling, capabilities, IPC, and Userspace execution are future work packages.

The accepted architecture, ADRs, technical contracts, freeze records, reviews, and implementation plan are maintained in this repository under [Documentation/architecture/](Documentation/architecture/README.md). There is no separate design-repository dependency.

## Branch policy

- main is the stable repository baseline.
- dev is the active integration branch.
- Work-package changes should be developed on focused branches and reviewed into dev.
