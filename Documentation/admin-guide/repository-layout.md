# Repository Layout

The repository is organized by subsystem and engineering responsibility.

| Path | Responsibility |
|---|---|
| crates/ferrum-abi/ | Shared `no_std`, allocation-free Kernel/Userspace wire ABI definitions and validators |
| crates/ferrum-kernel/ | Kernel implementation crate (`x86_64-unknown-none` soft-float binary + host-testable library) |
| crates/ferrum-rt/ | Userspace runtime and diagnostic/integration binaries (`diag-service`, `ring3-integration-test`) |
| Documentation/ | Engineering documentation |
| Documentation/architecture/docs/ | Normative architecture, ADRs, contracts, reviews, and implementation plan |
| Documentation/architecture/archive/ | Historical research notes and working material; non-normative |
| .github/workflows/ | Continuous integration |
| scripts/ | Reproducible local validation and QEMU/OVMF entry points |
| .cargo/ | Target-specific Cargo configuration |

The Ferrum repository is the sole canonical home for implementation and project documentation. Accepted decisions and frozen contracts live under Documentation/architecture/docs/; do not create competing normative copies elsewhere. See [CURRENT-STATUS.md](../CURRENT-STATUS.md) for current work-package status.
