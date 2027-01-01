# Ferrum Hybrid Architecture — Documentation and Delivery Roadmap

**Status:** Planning proposal; no new architecture decisions accepted.  
**Scope:** Documentation consolidation first, explicit architecture decisions second, implementation planning only after dependencies are reviewed.  
**Current first-slice plan:** [IMPLEMENTATION-PLAN.md](IMPLEMENTATION-PLAN.md) remains authoritative for WP-00–WP-12; WP-13 is accepted and closed (2026-12-29), and WP-14 is accepted and closed (2027-01-01) (see [CURRENT-STATUS.md](../../CURRENT-STATUS.md)).

## 1. Sequencing principles

- Complete and validate the documentation baseline before asking for architecture decisions.
- Preserve accepted ADRs and frozen contracts. A new document must not silently amend them.
- Keep the first vertical-slice plan separate from the long-term Hybrid roadmap.
- Treat subsystem directories as documentation ownership locations, not implementation claims.
- For every future implementation package, establish its contract, dependencies, invariants, negative/failure tests, and evidence requirements first.
- Do not begin future Hybrid implementation packages until the post-WP-13 planning and decision gates are explicitly reviewed.

## 2. Documentation preparation stages

| Stage | Work | Outputs | Gate |
|---|---|---|---|
| DOC-H01 | Documentation navigation and governance | Root index, status vocabulary, one-primary-document rule, audience paths | Documentation review |
| DOC-H02 | Hybrid architecture consolidation | Updated architecture overview and subsystem responsibility map | Boundary consistency review |
| DOC-H03 | Kernel / Userspace / driver documentation ownership | I/O Manager, service, device-management, filesystem, networking landing pages | Documentation review |
| DOC-H04 | Cross-subsystem dependency and contract-gap inventory | Open decision list, contract references, dependency map | Owner decision session |
| DOC-H05 | Verification and traceability planning | Per-subsystem verification expectations and evidence mapping | Verification review |
| DOC-H06 | Future work-package decomposition | Dependency-ordered implementation candidates and acceptance criteria | Explicit owner authorization |

DOC-H01 through DOC-H05 are documentation activities. They do not authorize implementation or freeze new contracts. DOC-H06 is not to be finalized until the relevant architecture decisions are accepted.

## 3. Post-WP-13 Hybrid Work Packages

The following future packages turn the previously recorded POST-13-A through POST-13-F delivery intentions into individually reviewable Work Package proposals. They are ordered by shared dependency and risk. They are not child packages of WP-13 or WP-14, and none authorizes implementation.

| WP | Work Package | Roadmap source | Principal dependency |
|---|---|---|---|
| WP-15 | Basic Boot and Kernel Diagnostic CLI Shell | POST-13-A | WP-13, WP-14, WP-10–WP-12 |
| WP-16 | Hybrid Service Infrastructure | POST-13-B | WP-13, WP-14, WP-10–WP-12 |
| WP-17 | Driver and I/O Architecture | POST-13-C | WP-13, WP-14, WP-16 |
| WP-18 | Storage and Filesystem Services | POST-13-D | WP-13, WP-14, WP-16, WP-17 |
| WP-19 | Networking Services | POST-13-E | WP-13, WP-14, WP-16, WP-17 |
| WP-20 | User-Facing OS Service Architecture | POST-13-F | WP-13, WP-14, WP-16, WP-17 |

### WP-15 — Basic Boot and Kernel Diagnostic CLI Shell

A restricted diagnostic CLI for bounded boot/Kernel inspection and safe, registered Kernel self-tests. It is not a general-purpose shell, POSIX environment, scripting language, or unrestricted Kernel monitor. Execution context, console transport, command authorization, and CI capture remain design-review decisions. See [WP-15 Design](../../changes/WP-15-DESIGN.md).

### WP-16 — Hybrid Service Infrastructure

Common Userspace service identity, startup/readiness, registration/discovery, health, dependency handling, supervision, and failure recovery. It must preserve independent lifecycle execution, ownership, no implicit Capability inheritance, and resource-owner quiescence. See [WP-16 Design](../../changes/WP-16-DESIGN.md).

### WP-17 — Driver and I/O Architecture

Reviewed Driver Framework, Device Management, generic I/O request lifecycle, hardware grants, driver trust/admission, interrupt delivery, MMIO/port-I/O, and DMA/IOMMU contracts, validated through one minimal driver path. AC-05, AC-11, and AC-12 remain subject to explicit contract review; this proposal does not freeze them. See [WP-17 Design](../../changes/WP-17-DESIGN.md).

### WP-18 — Storage and Filesystem Services

Userspace-first Storage Management, storage/block-I/O boundary, filesystem namespace and metadata, cache ownership, persistence, and recovery, validated through one minimal storage-to-filesystem path. No filesystem format or POSIX compatibility is preselected. See [WP-18 Design](../../changes/WP-18-DESIGN.md).

### WP-19 — Networking Services

Userspace-first network service architecture, NIC integration, packet/buffer ownership, protocol layering, bounded queues, and application-facing APIs, validated through a minimal end-to-end path. No POSIX socket ABI or protocol suite is assumed. See [WP-19 Design](../../changes/WP-19-DESIGN.md).

### WP-20 — User-Facing OS Service Architecture

One architecture package defining responsibility and dependency contracts for graphics/compositor, input, audio, session management, and application runtime. It does not implement a desktop environment or silently create child WPs. See [WP-20 Design](../../changes/WP-20-DESIGN.md).

## 4. Work-package creation gate

After the documentation stages and decision review:
1. map each accepted responsibility to an implementation owner and dependency set;
2. identify cross-contract changes and record ADR/contract amendments before implementation;
3. split work so each package has bounded scope and independent evidence;
4. sequence packages by dependency and risk, not by visual feature completeness;
5. require explicit owner authorization for each implementation package.

The owner has explicitly requested preparation of the WP-15–WP-20 proposals recorded here. Their presence authorizes documentation and review only; each package still requires independent design review, explicit owner acceptance, and separate implementation authorization.

## 5. Current status and guardrails

- WP-12 is accepted and closed; its formal closure record is in [WP-12](../../changes/WP-12.md).
- WP-13 (CPU Capability Enablement) is owner-accepted and formally closed on 2026-12-29; see [WP-13](../../changes/WP-13.md).
- WP-14 (Kernel Engineering and x86_64 Platform Foundations) is owner-accepted and formally closed on 2027-01-01; see [WP-14](../../changes/WP-14.md).
- WP-15 (Ferrum Native Boot and Diagnostic Command Environment) is implemented on `dev` pending independent review and explicit owner acceptance; see [WP-15](../../changes/WP-15.md).
- WP-16–WP-20 are proposed future packages only; none is accepted or authorized for implementation.
- WP-15–WP-20 are single integrated WPs, not parent packages containing sub-WPs or separately accepted tracks.
- Driver, DMA/IOMMU, service-supervisor, storage, filesystem, networking, and user-facing service implementation remain unauthorized until their respective owner gates.
