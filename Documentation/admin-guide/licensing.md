# Licensing Policy and Status

## Ferrum Kernel license

<badge color="success">GPL-2.0-or-later selected</badge>

Ferrum Kernel is licensed under the **GNU General Public License, version 2 or (at your option) any later version**.

- SPDX identifier: `GPL-2.0-or-later`
- Full license text: repository-root [`LICENSE`](../../LICENSE)
- Kernel crate Cargo metadata inherits the same SPDX expression from the workspace.
- Kernel Rust source files use the exact SPDX identifier `GPL-2.0-or-later`.

The license text itself is the unmodified GNU GPL version 2 text. The "or later" option is expressed by the SPDX licensing notice, not by modifying the license text.

## Independent Userspace and third-party components

[ADR-30](https://github.com/Ferrum-Project/Init-DR/blob/design/architecture-baseline/docs/ADR-30-ferrum-licensing-boundary.md) establishes the policy boundary:

- This Kernel license does not impose GPL on independent Userspace applications distributed as separate works.
- Independent applications may choose their own license, including permissive licenses such as MIT, subject to the actual dependency, linking, combination, and distribution terms.
- A component's execution mode alone does not determine whether it is part of the first-party Ferrum core.
- Future first-party Ferrum components must be classified under ADR-30 before their licensing is declared.

## Exceptions and compatibility

No syscall exception or other additional licensing exception is granted by ADR-31. Third-party dependencies retain their own licenses; compatibility must be reviewed before inclusion and distribution.

## References

- [ADR-30 — Ferrum core and independent Userspace licensing boundary](https://github.com/Ferrum-Project/Init-DR/blob/design/architecture-baseline/docs/ADR-30-ferrum-licensing-boundary.md)
- [ADR-31 — Ferrum Kernel GPL-2.0-or-later selection](https://github.com/Ferrum-Project/Init-DR/blob/design/architecture-baseline/docs/ADR-31-ferrum-kernel-license-gpl-2.0-or-later.md)

This document records project policy and is not legal advice.
