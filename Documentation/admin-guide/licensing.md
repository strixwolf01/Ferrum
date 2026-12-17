# Licensing Policy and Status

## Accepted policy boundary

[ADR-30](https://github.com/Ferrum-Project/Init-DR/blob/design/architecture-baseline/docs/ADR-30-ferrum-licensing-boundary.md) establishes the project policy:

- Ferrum Kernel and first-party Ferrum core components are intended to share a strong-copyleft license.
- Independent Userspace applications and independently maintained third-party components are not subject to a blanket requirement to use the Kernel's license. They may choose their own license, including permissive licenses such as MIT, subject to the actual dependency, linking, combination, and distribution terms.
- A component's execution mode alone does not determine whether it is part of the first-party Ferrum core.

## What remains undecided

The exact GPL version and variant (for example, GPL-2.0-only, GPL-2.0-or-later, or GPL-3.0-or-later) have **not** been selected. The repository currently has no LICENSE grant. Do not treat this policy decision as permission to redistribute the source.

Before a public source release, the project owner must select the exact license, add its complete license text, define source-header and contribution requirements, and review third-party dependency compatibility.

## Scope note

This policy is not legal advice. Whether a particular component is independent or a derivative/combined work depends on its actual source relationship and distribution model, not simply on whether it runs in Userspace.
