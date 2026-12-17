# Repository Layout

The repository is organized by subsystem and engineering responsibility.

| Path | Responsibility |
|---|---|
| `crates/ferrum-kernel/` | Kernel implementation crate |
| `Documentation/` | Topic-oriented engineering documentation |
| `.github/workflows/` | Continuous integration |
| `scripts/` | Reproducible local validation entry points |
| `.cargo/` | Target-specific Cargo configuration |

Architecture decisions and frozen contracts are maintained in the separate Init-DR design repository. Do not copy competing normative contract versions into this repository.

The workspace is intentionally minimal in WP-00. Subsystem crates should be added only when their ownership boundary and dependency direction are clear.
