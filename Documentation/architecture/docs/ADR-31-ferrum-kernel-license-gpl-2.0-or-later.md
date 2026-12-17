# ADR-31 — Ferrum Kernel License: GPL-2.0-or-later

**Status:** Accepted by project owner.  
**Date:** 2026-12-17  
**Scope:** The Ferrum Kernel source maintained in the `strixwolf01/Ferrum` implementation repository.  
**SPDX identifier:** `GPL-2.0-or-later`

## Context

ADR-30 established the licensing boundary between first-party Ferrum core components and independent Userspace applications, while leaving the exact GPL version and variant open.

The project owner has now selected GNU General Public License version 2 or any later version for Ferrum Kernel.

## Decision

1. The Ferrum Kernel source in the implementation repository is licensed under **GNU GPL version 2 or (at the recipient's option) any later version**, identified by SPDX as `GPL-2.0-or-later`.
2. The repository-level `LICENSE` file contains the unmodified GNU GPL version 2 license text. The "or any later version" grant is established by the SPDX identifier and the corresponding source-file licensing notices.
3. Kernel source files must use the exact SPDX identifier `GPL-2.0-or-later`; do not use `GPL-2.0-only`, the legacy ambiguous `GPL-2.0`, or a different variant.
4. The Cargo package metadata must declare `GPL-2.0-or-later` so package metadata and source notices agree.
5. This decision applies to Ferrum Kernel and materials distributed as part of this Kernel repository. It does not impose GPL on independent Userspace applications distributed as separate works; ADR-30's boundary remains in force.
6. This ADR selects the Kernel's license only. It does not automatically settle licensing for every future first-party Userspace service or third-party component; those must be classified under ADR-30 and reviewed before distribution.
7. No syscall exception or other additional licensing exception is granted by this decision.

## Consequences

- The implementation repository must include the complete, unmodified GPL version 2 license text.
- The Kernel crate's Cargo metadata and Rust source header must identify `GPL-2.0-or-later`.
- Third-party dependencies remain subject to their own licenses and must be checked for compatibility before inclusion/distribution.
- The project must not claim that this choice makes all software running on Ferrum GPL-licensed.
- Architecture, Kernel/Userspace boundaries, ABI, and technical contracts are unchanged.

## Acceptance

The project owner has selected `GPL-2.0-or-later` for Ferrum Kernel. Repository application and metadata updates are tracked in the implementation repository's WP-00 change record.
