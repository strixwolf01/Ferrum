# WP-08 Design — Process, Execution Domain, Thread & Scheduler

**Status:** Implemented for review (`dev`); awaiting independent review and owner acceptance.  
**Normative baseline:** [AC-02](../architecture/docs/CONTRACTS/02-process-execution.md), [AC-06](../architecture/docs/CONTRACTS/06-boot-platform-scheduler.md), [AC-01](../architecture/docs/CONTRACTS/01-identity-authority.md), [AC-03](../architecture/docs/CONTRACTS/03-memory.md), [FREEZE-01](../architecture/docs/CONTRACTS/FREEZE-01-kernel-core.md), [WP-06](WP-06-DESIGN.md), [WP-07](WP-07-DESIGN.md).

---

## 1. Ownership & Identity Model (`WP08-01` – `WP08-08`)

| ID | Decision | Rationale & Invariants | Traceability |
|---|---|---|---|
| **WP08-01** | **Process (`ProcessManager`, `MAX_PROCESSES = 16`):** Lifecycle entity owning staged creation (`Allocated -> Initialized -> Ready -> Exiting -> Exited | Quarantined -> Retired`), logical `service_tag`, attached Domains (`MAX_DOMAINS_PER_PROCESS = 4`, never hardcoded 1:1), and Threads (`MAX_THREADS_PER_PROCESS = 8`). `attach_domain` / `attach_thread` are restricted to `Initialized` (no post-commit mutation); `commit_process` atomically validates Domains, all attached initial Threads (`commit_initialized_threads`), Scheduler readiness, and per-priority Run Queue capacities before publishing `Ready`. `abort_creation` returns `ProcessRollbackOutcome` (`RolledBack` / `Quarantined` with `ProcessRollbackReport`, never dropping stack descriptors or pins, retryable on `Quarantined`). `exit_process` requires Domain `close_admission` to succeed before Thread termination (propagating any error while keeping `ProcessState::Exiting`, `exit_code`, and `domain_retired` intact for retry), cancels blocked waits (requiring the active `WaitQueue` and propagating lock errors), preserves original `exit_code`, and keeps Process `Exiting` until all owned Threads reach `Exited` and every Domain completes `drain_and_close` + `retire_closed_domain` (`domains_reclaimed`). | `PROC-001`, `PROC-002`, `PROC-003`, `PROC-005` |
| **WP08-02** | **Execution Domain (`DomainManager`, `MAX_DOMAINS = 16`):** Security/authority boundary wrapping WP-07 `DomainAuthority` (`HandleTable` + `CapabilitySpace`). Each Domain slot binds a generation-unique `DomainId` (`((gen & 0x0FFF_FFFF) << 4) | slot_idx`) via `rebind_domain_id` on creation/reuse so old tokens never revive. Enforces single-Process ownership (`owner_process: Option<ProcessRef>`) and `KernelWorker` isolation (`DomainKind::KernelWorker` cannot attach to User Processes; Kernel workers cannot execute under User Domains). | `DOM-001`, `DOM-002`, `DOM-003` |
| **WP08-03** | **Admission barrier & non-blocking drain:** `close_admission` rejects new grants/lookups (`AdmissionClosed`) before `drain_and_close` closes handles without waiting under lock, returning `DrainingInProgress` or `IncompleteQuarantined`. | AC-02 §8, `DOM-002` |
| **WP08-04** | **Thread & AddressSpace Ownership (`ThreadManager`, `MAX_THREADS = 32`):** Execution unit enforcing `Allocated -> Initialized -> Ready -> Running <-> Blocked -> Exiting -> Exited -> Empty|Retired`, 16-byte aligned >=16 KiB Kernel stacks, move-only `KernelStackDescriptor`, and move-only `AddressSpacePin` binding `(vmm_id, slot_idx, generation, root_phys)` (`VmmManager::pin_for_thread` / `unpin_for_thread`, validating all four fields before decrementing `thread_refs`, returning the unconsumed pin on any failure, and blocking `AddressSpace::destroy` while referenced). Failed `initialize_thread` returns `ThreadInitError` preserving both descriptors; `reclaim_exited` / `abort_uncommitted` return `ReclaimedThreadResources` only after execution ceases. | AC-02 §4, §6, `PROC-004` |
| **WP08-05** | **Single-Core Preemptive Scheduler (`Scheduler`, `MAX_RUN_QUEUE = 32`):** 3-priority (`High=0`, `Normal=1`, `Low=2`) round-robin with generation-safe `ThreadId` Run Queue entries (preventing stale-slot aliasing on reuse), `DEFAULT_TIME_SLICE_TICKS = 2`, anti-starvation aging (`STARVATION_AGING_THRESHOLD = 4`), and an explicit Idle context. | `SCHED-001`, `SCHED-002`, `SCHED-003`, AC-06 §8 |
| **WP08-06** | **x86_64 Context Switch & IRQ-Return Preemption:** `ferrum_context_switch` preserves callee-saved registers (`rbx, rbp, r12..r15`) and `RFLAGS` (`soft-float`, no SIMD). Hard-IRQ timer ticks only set `reschedule_pending` atomically; `ferrum_irq_maybe_preempt` switches at `_irq_common` return only when `frame.rflags.IF == 1`, `active_locks == 0`, `preempt_count == 0`, and `!in_hard_irq`, preserving `reschedule_pending` if deferred. `ferrum_thread_trampoline` tail-jumps (`jmp`) to preserve System V `RSP % 16 == 8`. | AC-06 §4, §6.1, `IRQ-001` |
| **WP08-07** | **Failure-Atomic Lost-Wakeup Prevention (`WaitQueue` <-> `Scheduler`):** `prepare_block_on_wait` holds `WAIT_QUEUE (30) -> THREAD (55) -> SCHEDULER (60)` across terminal-state/deadline recheck and `Blocked` commitment; `wake_one_waiter` / `cancel_waiter` / `expire_wait_deadlines` commit `Blocked -> Ready` + Run Queue insertion *before* mutating `WaitSlot` or `active_waiters`, preventing stranded `Blocked` Threads on failure; `terminate_thread_with_wait_queues` validates `WaitQueue::validate_slot` and `waiter_thread` identity (rejecting stale/invalid `WaitToken`s) and commits `Thread` `Exited` before decrementing `active_waiters` and retiring `WaitSlot`. | AC-02 §5, `WAIT-001`, WP-06 |
| **WP08-08** | **Global Acyclic Lock Rank Order:** `VMM (10) -> PMM (20) -> PROCESS (25) -> DOMAIN_MGR (28) -> WAIT_QUEUE (30) -> TRANSFER_COORD (35) -> CAP_DOMAIN (40) -> REVOCATION (50) -> THREAD (55) -> SCHEDULER (60)`. All locks are released before `ferrum_context_switch`. | AC-06 §6.1, `sync::rank` |

---

## 2. State Machines & Publication Points

- **Process (`ProcessState`):** `Empty -> Allocated -> Initialized -> Ready (commit_process) -> Exiting -> Exited -> Empty|Retired`, plus pre-commit `abort_creation` (`Empty|Quarantined`).
- **Domain (`DomainState`):** `Empty -> Active -> ClosingAdmission -> Draining -> Closed -> Empty|Retired`, plus `IncompleteQuarantined`.
- **Thread (`ThreadState`):** `Empty -> Allocated -> Initialized -> Ready -> Running <-> Blocked -> Exiting -> Exited -> Empty|Retired`.

---

## 3. Deferred Scope (Explicit Non-Goals)

WP-09 Channels/IPC, Syscall ABI, Ring 3 execution/user-mode return, ELF/executable image loading, SMP, priority inheritance, and device drivers are deferred to WP-09/WP-10+.
