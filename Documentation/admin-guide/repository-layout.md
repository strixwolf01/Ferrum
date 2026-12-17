# Repository Layout

The repository is organized by subsystem and engineering responsibility.

| Path | Responsibility |
|---|---|
| crates/ferrum-kernel/ | Kernel implementation crate |
| Documentation/ | Engineering documentation |
| Documentation/architecture/docs/ | Normative architecture, ADRs, contracts, reviews, and implementation plan |
| Documentation/architecture/archive/ | Historical research notes and working material; non-normative |
| .github/workflows/ | Continuous integration |
| scripts/ | Reproducible local validation entry points |
| .cargo/ | Target-specific Cargo configuration |

The Ferrum repository is the sole canonical home for implementation and project documentation. Accepted decisions and frozen contracts live under Documentation/architecture/docs/; do not create competing normative copies elsewhere.

The workspace is intentionally minimal in WP-00. Subsystem crates should be added only when their ownership boundary and dependency direction are clear.
