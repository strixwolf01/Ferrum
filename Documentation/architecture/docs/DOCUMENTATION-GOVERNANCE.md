# Ferrum Documentation Governance

**Status:** Proposed documentation policy for owner review.  
**Purpose:** Keep Ferrum's engineering documentation navigable, auditable, and aligned with its Hybrid Kernel boundaries.

## 1. Organization model

Ferrum uses an audience- and subsystem-oriented documentation tree inspired by the Linux kernel documentation project's separation of development process, internal APIs, subsystem manuals, architecture-specific material, testing/tools, and user-facing guides.

Ferrum adapts that organization to its own architecture:
- architecture, ADRs, contracts, and normative records have one canonical home under `Documentation/architecture/`;
- Kernel mechanisms are documented by subsystem;
- driver interfaces and device-family responsibilities are distinct;
- Userspace services have their own documentation areas;
- engineering process, build, testing, and diagnostics remain discoverable from the root index.

This is an organizational proposal, not a decision to copy Linux's kernel/userspace boundaries.

## 2. One primary source per subject

1. Each subject has one primary document that owns its normative description.
2. Indexes and subsystem landing pages summarize and link; they do not duplicate contracts.
3. Architecture decisions belong in the ADR register or a dedicated ADR.
4. Technical invariants belong in the relevant contract.
5. Implementation evidence belongs in the corresponding work-package record or verification report.
6. Historical drafts remain in the archive and must be marked non-normative.

## 3. Status vocabulary

Use these labels consistently:
- **Accepted:** an architecture direction explicitly approved by the owner.
- **Frozen:** a scoped contract whose normative semantics are approved for a named milestone.
- **Proposed:** a candidate design or policy awaiting review/acceptance.
- **Deferred:** intentionally postponed; not an implicit rejection.
- **Implemented:** code exists; this label alone does not establish correctness.
- **Verified:** specific evidence passed for a stated environment and scope.
- **Partial:** some stated properties are verified while others remain open.
- **Superseded:** replaced by a newer record; retain a link to the replacement.

Never use “implemented” and “verified” interchangeably.

## 4. Normative language

Use MUST / MUST NOT for requirements, SHOULD / SHOULD NOT for defaults with justified exceptions, and MAY for optional behavior. Avoid normative language in proposals unless explicitly identifying it as a candidate rule.

Every normative statement must have a clear source: accepted ADR, frozen contract, or explicit owner-approved decision.

## 5. Change control

- A change to an accepted architectural boundary requires an ADR update or new ADR.
- A change to frozen semantics requires the documented contract-unfreeze/re-freeze process.
- Cross-subsystem changes require review by affected subsystem owners.
- New subsystem landing pages do not create APIs, resource types, authority, or implementation commitments.
- A proposal must list the decisions it does not make.

## 6. Traceability

For each important invariant, maintain links to:
- its ADR or contract source;
- positive behavior tests;
- negative/denial tests where authority or validation is involved;
- failure/fault-injection tests for critical lifecycle invariants;
- integration or QEMU/OVMF evidence where multiple subsystems interact.

A successful boot is not sufficient evidence for authority, lifecycle, failure, or recovery claims.

## 7. Review paths

- **New contributor:** root index → architecture overview → subsystem landing page → build/test guides.
- **Kernel developer:** architecture overview → relevant contract → subsystem guide → implementation and tests.
- **Driver developer:** Hybrid subsystem map → driver model → driver API → device-family contract (when available).
- **Userspace service developer:** architecture overview → service model → Userspace API/IPC → service-specific contract.
- **Reviewer:** ADR/contract → work-package report → exact CI/runtime evidence.
