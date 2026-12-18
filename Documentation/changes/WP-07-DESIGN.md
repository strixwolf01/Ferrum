# WP-07 Design — Handle & Capability Core

**Status:** Implemented for review (`dev`); awaiting independent review and owner acceptance.  
**Normative baseline:** [AC-01](../architecture/docs/CONTRACTS/01-identity-authority.md), [AC-04](../architecture/docs/CONTRACTS/04-ipc.md), [AC-06](../architecture/docs/CONTRACTS/06-boot-platform-scheduler.md), [FREEZE-01](../architecture/docs/CONTRACTS/FREEZE-01-kernel-core.md), [WP-06](WP-06.md).

---

## 1. Implementation Decisions (`WP07-01` – `WP07-08`)

| ID | Decision | Rationale & Invariants | Traceability |
|---|---|---|---|
| **WP07-01** | **Domain-local Handle Table (`HandleTable`):** Fixed-capacity (`MAX_HANDLES_PER_DOMAIN = 64`) table issuing opaque `HandleToken { domain_id, slot_idx, generation }` values. No raw pointers are exposed; Handle possession never grants authority. | Keeps handle mechanics local to an Execution Domain without a universal Base Object or global resource registry. | AC-01 §1, §3, `AUTH-001` |
| **WP07-02** | **In-flight reference & deferred self-close:** Lookup validates `Live` state and generation, increments `in_flight_refs` (bounded by `MAX_IN_FLIGHT_REFS = 64`), and returns an `OperationLease`. `close_handle` transitions `Live -> Closing` immediately (blocking new lookups); if `in_flight_refs > 0`, it returns `CloseOutcome::DeferredInProgress` rather than blocking synchronously (preventing self-close deadlock). Slot advancement/retirement occurs only when the last lease is released. | Satisfies `AUTH-006`, AC-01 §3 self-close rules, and zero-heap bounded reference tracking. | AC-01 §3, `AUTH-006` |
| **WP07-03** | **Checked generation retirement:** Handle slots, Capability slots, and Lineage nodes use `generation.checked_add(1)`. Exhausting `u32::MAX` transitions the slot permanently to `Retired` so stale tokens can never alias a newly allocated resource. | Matches PMM/WaitQueue fail-closed identity policy. | AC-01 §2, `AUTH-007` |
| **WP07-04** | **Separate Capability Space & resource-specific rights:** `CapabilitySpace` (`MAX_CAPS_PER_DOMAIN = 64`) stores unforgeable grants referencing `ResourceIdentity`, `ResourceRights { kind, bits }`, `CapScope`, and `LineageNodeRef`. Each `ResourceKind` validates its own supported rights bits (`UnsupportedRight` otherwise); `CONTROL` is never inferred from `USE|READ|WRITE`, and `TRANSFER`/`DERIVE` are distinct. | Enforces `AUTH-002` and AC-01 §4 without imposing a universal semantic bitmask. | AC-01 §4, `AUTH-002` |
| **WP07-05** | **Bounded lineage, pruning & checked epoch (`RevocationAuthority`):** Cross-domain derivation shares a bounded (`MAX_LINEAGE_NODES = 128`) intrusive tree (`parent`, `first_child`, `next_sibling`, `grant_refs: u16`). `revoke()` traverses the subtree iteratively (`[u16; MAX_LINEAGE_NODES]`), marks target + descendants `Revoked`, and advances `revocation_epoch` via `checked_add(1)` (failing closed on overflow). Closing a grant calls `release_grant_and_prune()`, keeping parent nodes alive while `first_child.is_some()` and pruning childless `grant_refs == 0` nodes bottom-up without invalidating still-live descendants. | Supports cross-domain delegation, full descendant revocation, and zero-leak metadata reclamation without heap allocation. | AC-01 §4, §6, `AUTH-008` |
| **WP07-06** | **Sealed linearized effect commit (`commit_effect`):** Requires explicit `(HandleToken, CapToken, &OperationLease)` and validates exact Handle-to-Capability binding (`h_slot.cap_link == Some(cap_ref)`), preventing Handle-only authorization and same-resource `CapToken` substitution. Accepts only a sealed [`ResourceEffectCommit`] trait implementation (no arbitrary public closures) inside `CAP_DOMAIN (40) -> REVOCATION (50)`. | Enforces `AUTH-001` and guarantees effects committed before `revoke()` linearizes stand while effects validated after `revoke()` fail with `Revoked`. | AC-01 §4, `AUTH-001`, `AUTH-003` |
| **WP07-07** | **Failure-atomic staged transfer (`TransferCoordinator`):** Bounded (`MAX_TRANSFER_RESERVATIONS = 32`) coordinator at `LockRank::TRANSFER_COORD (35)` (`PreparedSource -> ReadyToCommit -> Committed -> Empty|Retired`). Pre-checks receiver lock & reserved slots BEFORE the irreversible commit point on `sender -> revocation`; returns `(HandleToken, CapToken)` on `Installed`, or `CommittedPendingInstall { tx_id }` for idempotent recovery via `complete_committed_transfer` if post-commit installation fails. | Guarantees zero authority duplication or silent loss across failure boundaries and composes with WP-09 (`TRANSFER_COORD -> CAP_DOMAIN -> REVOCATION`). | AC-01 §5, AC-04 §6, `AUTH-005` |
| **WP07-08** | **Synchronization & lock order:** Uses WP-06 `TaskLock` with `TRANSFER_COORD (35) < CAP_DOMAIN (40) < REVOCATION (50)` (all strictly above `VMM=10, PMM=20, WAIT_QUEUE=30`). No locks are held across blocking, scheduling, user copies, or device waits; NMI/Fatal/HardIRQ contexts are rejected. | Preserves single-core non-spinning discipline and WP-06 Debug lockdep verification without holding two `CAP_DOMAIN` locks simultaneously. | AC-06 §6.1, WP-06 |

---

## 2. State Models

- **Handle Slot (`HandleSlotState`):** `Empty -> Reserved (transfer dest) -> Live (in_flight_refs >= 0) -> Closing (in_flight_refs > 0) -> Empty (generation + 1) | Retired (at u32::MAX)`. Also `Live -> TransferPending -> Empty|Retired (on Move commit) | Live (on Move abort)`.
- **Capability Slot (`CapSlotState`):** `Empty -> Reserved -> Active -> TransferPending -> Empty|Retired | Active`. Revocation is tracked on the referenced `LineageNode` (`Active -> Revoked`), so revocation invalidates every grant referencing that lineage subtree immediately without scanning all domains.
- **Lineage Node (`LineageState`):** `Empty -> Reserved (derive transfer) -> Active -> Revoked -> Empty (generation + 1, bottom-up pruned when `grant_refs == 0 && first_child.is_none()`) | Retired`.
- **Transfer Transaction (`TransferTxState`):** `Empty -> PreparedSource -> ReadyToCommit -> Committed (irreversible) -> Empty (generation + 1) | Retired`.

---

## 3. Capacities & First-Slice Rationale

| Structure | Capacity | Rationale |
|---|---|---|
| `MAX_HANDLES_PER_DOMAIN` | `64` | Matches `MAX_MAPPINGS_PER_SPACE = 64` in WP-05; sufficient for initial vertical-slice processes, channels, and memory objects without heap. |
| `MAX_CAPS_PER_DOMAIN` | `64` | 1:1 upper bound with primary domain handles plus derived authority slots. |
| `MAX_LINEAGE_NODES` | `128` | Supports multi-domain derivation trees across initial domains with bounded `O(128)` iterative revocation. |
| `MAX_IN_FLIGHT_REFS` | `64` | Bounds concurrent operation leases per handle slot without overflow. |
| `MAX_TRANSFER_RESERVATIONS` | `32` | Matches `MAX_WAITERS = 32`; bounds staged IPC transfer reservations before WP-09. |

---

## 4. WP-08 & WP-09 Integration Boundaries & Exclusions

- **WP-08 (Process/Domain/Thread/Scheduler):** Each Execution Domain owns one `DomainAuthority` (`HandleTable` + `CapabilitySpace`) protected by `TaskLock(CAP_DOMAIN)`. Domain close calls `close_handle` across live slots and uses `check_may_block()` / `WaitQueue` outside locks if draining references.
- **WP-09 (Bounded IPC):** Composes `reserve_transfer_source` -> Channel slot reservation -> `reserve_transfer_destination` -> `commit_transfer` without reversing lock order (`CAP_DOMAIN` / `Channel` / `REVOCATION`) or holding locks across waits.
- **Exclusions:** No Process, Domain Manager, Thread, Scheduler, Channel, IPC queue, Ring 3, or syscall ABI is implemented in WP-07.
