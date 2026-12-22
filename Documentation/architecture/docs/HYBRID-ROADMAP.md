# Ferrum Hybrid Architecture — Documentation and Delivery Roadmap

**Status:** Planning proposal; no new architecture decisions accepted.  
**Scope:** Documentation consolidation first, explicit architecture decisions second, implementation planning only after dependencies are reviewed.  
**Current first-slice plan:** [IMPLEMENTATION-PLAN.md](IMPLEMENTATION-PLAN.md) remains authoritative for WP-00–WP-12 and the separately proposed WP-13.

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

## 3. Post-WP-13 delivery stages

The following stages are deliberately placed after WP-13. WP-13 remains its own design-only package and is not authorized by this roadmap.

### POST-13-A — Basic Boot and Kernel Diagnostic CLI Shell

**Intent:** Build a very small command-line diagnostic shell to interact with Ferrum during boot and early Kernel operation, inspect bounded diagnostic state, and invoke safe, repeatable Kernel tests.

**Expected outcomes (planning-level only):**
- a minimal command parser and bounded input/output path;
- a small, explicitly allow-listed command set;
- read-only inspection commands for boot state, memory summary, CPU capability summary (only after the relevant CPU state is safely established), scheduler/process/thread summaries when those facilities are available, and recent diagnostic events;
- controlled test commands that invoke registered Kernel self-tests or diagnostic routines, not arbitrary memory or register mutation;
- structured pass/fail output suitable for QEMU/OVMF automation and serial-log verification;
- clear separation between production diagnostics and test-only commands.

**Not included:** a general-purpose interactive user shell, POSIX command environment, scripting language, filesystem shell, unrestricted Kernel monitor, arbitrary memory editing, or a promise of a particular console device.

**Open decisions to resolve later:** whether the first shell runs in a restricted Kernel diagnostic context or as a tiny Userspace program; console transport (serial, framebuffer, keyboard, or a staged combination); command registration and authorization; how test commands are isolated from normal boot; and how output is captured by CI.

**Exit evidence:** deterministic command parsing tests, malformed/oversized input rejection, command authorization tests, bounded-output tests, QEMU/OVMF command transcripts, and at least one automated Kernel self-test invoked through the shell.

This is a planned stage, not a frozen architecture or implementation authorization.

### POST-13-B — Hybrid Service Infrastructure

Service startup, registration/discovery, supervision, health reporting, dependency handling, and failure recovery. Must preserve the accepted ownership/lifecycle rules; no implicit ownership transfer or automatic cascade destruction.

### POST-13-C — Driver and I/O Architecture

Refine the accepted minimal driver direction into reviewed contracts for device discovery/binding, request lifecycle, cancellation, interrupt delivery, resource grants, and driver execution modes. DMA/IOMMU must have its own explicit safety and quiescence design.

### POST-13-D — Storage and Filesystem Services

Define storage discovery and block-I/O service boundaries, then filesystem namespace, file/directory semantics, caching, persistence, and recovery contracts. Keep policy in Userspace unless a reviewed safety/mechanism requirement justifies Kernel support.

### POST-13-E — Networking Services

Define network device integration, packet ownership, protocol layering, service boundaries, and application-facing APIs. Do not assume POSIX sockets or a particular network architecture without an explicit decision.

### POST-13-F — Other OS Services

Graphics/compositor, input, audio, session management, and application runtime, each with a scoped contract and testable dependency chain.

## 4. Work-package creation gate

After the documentation stages and decision review:
1. map each accepted responsibility to an implementation owner and dependency set;
2. identify cross-contract changes and record ADR/contract amendments before implementation;
3. split work so each package has bounded scope and independent evidence;
4. sequence packages by dependency and risk, not by visual feature completeness;
5. require explicit owner authorization for each implementation package.

The assistant may propose and organize future work packages after WP-13 is completed, as previously authorized, but this roadmap does not pre-authorize any specific package.

## 5. Current status and guardrails

- WP-12 is accepted and closed; its formal closure record is in [WP-12](../../changes/WP-12.md).
- WP-13 remains deferred until separately authorized; this roadmap does not start it.
- POST-13-A is the first planned stage after WP-13, not a current task.
- No filesystem, networking, driver, DMA/IOMMU, service-supervisor, or shell implementation is authorized by the presence of these documents.
