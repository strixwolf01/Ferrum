# WP-07 Design — Handle & Capability Core

**Status:** Implemented for review (`dev`); awaiting independent review and owner acceptance.  
**Normative baseline:** [AC-01](../architecture/docs/CONTRACTS/01-identity-authority.md), [AC-04](../architecture/docs/CONTRACTS/04-ipc.md), [AC-06](../architecture/docs/CONTRACTS/06-boot-platform-scheduler.md), [FREEZE-01](../architecture/docs/CONTRACTS/FREEZE-01-kernel-core.md), [WP-06](WP-06.md).

---

## 1. Implementation Decisions (`WP07-01` – `WP07-08`)

| ID | Decision | Rationale & Invariants | Traceability |
|---|---|---|---|
| **WP07-01** | **Domain-local Handle Table (`HandleTable`):** Fixed-capacity (`MAX_HANDLES_PER_DOMAIN = 64`) table issuing opaque `HandleToken { domain_id, slot_idx, generation }` values. No raw pointers are exposed; Handle possession never grants authority. | Keeps handle mechanics local to an Execution Domain without a universal Base Object or global resource registry. | AC-01 §1, §3, `AUTH-001` |
| **WP07-02** | **Immediate deferred revocation, retry-safe `release_lease` & self-close:** Lookup validates `Live` state and generation, increments `in_flight_refs` (bounded by `MAX_IN_FLIGHT_REFS = 64`), and returns an `OperationLease`. Both immediate and deferred `close_handle` acquire `CAP_DOMAIN -> REVOCATION` and commit lineage revocation (`revoke_for_deferred_close` / `close_grant_and_prune`) *before* mutating the Handle slot, so cross-Domain descendants are invalidated immediately even while `OperationLease`s remain, and Revocation lock contention or epoch overflow leaves authority retryable. `release_lease` returns `Result<bool, (CapError, OperationLease)>` so an unconsumed `OperationLease` is never dropped on transient failure, and final `close_grant_and_prune` decrements `grant_refs` and prunes without advancing `revocation_epoch` a second time. | Satisfies `AUTH-006`, AC-01 §3 self-close rules, zero-heap bounded reference tracking, immediate descendant invalidation, and retry-safe lease release. | AC-01 §3, `AUTH-006` |
| **WP07-03** | **Checked generation retirement:** Handle slots, Capability slots, and Lineage nodes use `generation.checked_add(1)`. Exhausting `u32::MAX` transitions the slot permanently to `Retired` so stale tokens can never alias a newly allocated resource. | Matches PMM/WaitQueue fail-closed identity policy. | AC-01 §2, `AUTH-007` |
| **WP07-04** | **Separate Capability Space & resource-specific rights:** `CapabilitySpace` (`MAX_CAPS_PER_DOMAIN = 64`) stores unforgeable grants referencing `ResourceIdentity`, `ResourceRights { kind, bits }`, `CapScope`, and `LineageNodeRef`. Each `ResourceKind` validates its own supported rights bits (`UnsupportedRight` otherwise); `CONTROL` is never inferred from `USE|READ|WRITE`, and `TRANSFER`/`DERIVE` are distinct. | Enforces `AUTH-002` and AC-01 §4 without imposing a universal semantic bitmask. | AC-01 §4, `AUTH-002` |
| **WP07-05** | **Parent-close invalidation, checked `grant_refs` & atomic epoch (`RevocationAuthority`):** Cross-domain derivation shares a bounded (`MAX_LINEAGE_NODES = 128`) intrusive tree (`parent`, `first_child`, `next_sibling`, checked `grant_refs: u16`). `revoke_subtree()` preflights `revocation_epoch.checked_add(1)` BEFORE any mutation (failing closed with zero partial revocation if `u64::MAX` is reached; epoch wrap is permanently fatal to future revocations). Closing a parent grant (`close_grant_and_prune()`) invalidates all descendants in its subtree (including cross-Domain descendants), while closing a child preserves its parent and siblings and prunes childless `grant_refs == 0` nodes bottom-up. | Enforces the default WP-07 policy that child grants cannot outlive closed/revoked parent authority without an explicit resource-specific contract. | AC-01 §4, §6, `AUTH-008` |
| **WP07-06** | **Crate-sealed linearized effect commit (`commit_effect`):** Requires explicit `(HandleToken, CapToken, &OperationLease)` and validates exact Handle-to-Capability binding (`h_slot.cap_link == Some(cap_ref)`). Uses a crate-sealed [`ResourceEffectCommit`] (`sealed::KernelSubsystemSealed`, `pub(crate)`) so sibling Kernel resource modules (`pmm`, `vmm`, future `ipc`) can implement bounded resource effects while external arbitrary callbacks are prohibited. | Enforces `AUTH-001` and allows real Kernel subsystems to implement effects without exposing an unrestricted closure API. | AC-01 §4, `AUTH-001`, `AUTH-003` |
| **WP07-07** | **Transactionally atomic transfer, cleanup, rollback quarantine & acknowledgment (`TransferCoordinator`):** Bounded (`MAX_TRANSFER_RESERVATIONS = 32`) coordinator at `LockRank::TRANSFER_COORD (35)`. Pre-commit cleanup (`Aborting -> Aborted`) tracks `dst_cleaned` / `src_cleaned` and remains retryable (`Quarantined` on invariant failure). Receiver installation preflights both slots and rolls back `caps` to `Reserved` if `handles` commit fails (keeping `Committed` for idempotent recovery); if rollback itself fails, the transaction transitions to `Quarantined` with bounded `inspect_quarantined_transfer` / `recover_quarantined_transfer` cleanup. Successful install enters `InstalledPendingAcknowledgment` storing `(handle, cap)` for idempotent `complete_committed_transfer` retrieval until explicit `acknowledge_transfer` retires it (non-replayable) or `reclaim_abandoned_installed` performs deliberate failure-safe cancellation of installed receiver authority without treating abandonment as acknowledgment. | Guarantees zero authority duplication, zero silent loss, fail-closed rollback quarantine, and complete post-commit recoverability. | AC-01 §5, AC-04 §6, `AUTH-005` |
| **WP07-08** | **Synchronization & lock order:** Uses WP-06 `TaskLock` with `TRANSFER_COORD (35) < CAP_DOMAIN (40) < REVOCATION (50)` (all strictly above `VMM=10, PMM=20, WAIT_QUEUE=30`). No locks are held across blocking, scheduling, user copies, or device waits; NMI/Fatal/HardIRQ contexts are rejected. | Preserves single-core non-spinning discipline and WP-06 Debug lockdep verification without holding two `CAP_DOMAIN` locks simultaneously. | AC-06 §6.1, WP-06 |

---

## 2. State Models

- **Handle Slot (`HandleSlotState`):** `Empty -> Reserved (transfer dest) -> Live (in_flight_refs >= 0) -> Closing (in_flight_refs > 0) -> Empty (generation + 1) | Retired (at u32::MAX)`. Also `Live -> TransferPending -> Empty|Retired (on Move commit) | Live (on Move abort)`.
- **Capability Slot (`CapSlotState`):** `Empty -> Reserved -> Active -> TransferPending -> Empty|Retired | Active`. Revocation is tracked on the referenced `LineageNode` (`Active -> Revoked`), so revocation invalidates every grant referencing that lineage subtree immediately without scanning all domains.
- **Lineage Node (`LineageState`):** `Empty -> Reserved (derive transfer) -> Active -> Revoked -> Empty (generation + 1, bottom-up pruned when `grant_refs == 0 && first_child.is_none()`) | Retired`.
- **Transfer Transaction (`TransferTxState`):** `Empty -> Prepared -> ReadyToCommit -> Aborting -> Aborted -> Empty|Retired`, `ReadyToCommit -> Committed (irreversible) -> InstalledPendingAcknowledgment -> Acknowledged -> Empty|Retired`, plus fail-closed `Quarantined`.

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
