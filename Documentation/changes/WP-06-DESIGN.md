# WP-06 Design — Single-Core Synchronization Core

**Status:** Implemented for review (`dev`); awaiting independent review and owner acceptance.  
**Normative baseline:** [AC-06 §6.1](../architecture/docs/CONTRACTS/06-boot-platform-scheduler.md), [AC-03](../architecture/docs/CONTRACTS/03-memory.md), [FREEZE-01](../architecture/docs/CONTRACTS/FREEZE-01-kernel-core.md), [WP-02](WP-02.md), [WP-03](WP-03.md), [WP-04](WP-04.md), [WP-05](WP-05.md).

---

## 1. Architecture Decisions (`WP06-01` – `WP06-12`)

| ID | Decision | Rationale & Invariants | Traceability |
|---|---|---|---|
| **WP06-01** | **Single-core synchronization model:** Separate preemption control, local interrupt control, atomic ordering, and mutual exclusion without SMP spinlocks, cross-CPU locking, or generic Per-CPU frameworks. | Preserves single-core non-spinning semantics while keeping clean module boundaries for future SMP extension. | AC-06 §6.1, FREEZE-01 |
| **WP06-02** | **Preemption control:** Checked nested `preempt_disable()` / `preempt_enable()` counter (`PreemptState`, `u32`, overflow/underflow checked) plus explicit `request_reschedule()` / `reschedule_pending()` flag. | Preemption is permitted iff `preempt_count == 0` and not in IRQ/NMI/fatal context. No scheduler or context switch is implemented in WP-06; WP-08 checks `preemptible()` before dispatching. | AC-06 §6.1, §8 |
| **WP06-03** | **Preemption-disabled `TaskLock<T>`:** Non-recursive lock for schedulable Kernel contexts. `try_lock()` rejects HardIRQ/NMI/Fatal, disables preemption, performs non-spinning `compare_exchange(false, true, Acquire, Relaxed)`, checks rank, and restores exact prior preemption nesting on error or `TaskLockGuard` drop. | Prevents spinning for a preempted owner on the same CPU (`AC-06 §6.1`). | AC-06 §6.1 |
| **WP06-04** | **`IrqLock<T>`:** Distinct IRQ-safe lock for state shared with hard interrupt handlers. `try_lock()` rejects NMI/Fatal, saves `IF`, disables local maskable interrupts (`cli`), acquires non-spinning `AtomicBool`, checks rank, and restores exact saved `IF` on error or `IrqLockGuard` drop (`IF=0` stays `0`). | `cli` does **not** mask NMI; `IrqLock` is explicitly not NMI-safe. | AC-06 §6.1, WP-03 |
| **WP06-05** | **Ownership & non-recursion:** All ordinary locks are non-recursive and bound to `!Send` RAII guards (`TaskLockGuard`, `IrqLockGuard`). Reacquisition is rejected (`BusyOrRecursive` / `RecursiveLock`); no public API can forge a guard. | Prevents double-borrow UB and cross-context unlock errors without heap allocation. | AC-06 §6.1 |
| **WP06-06** | **Global lock ranking & Debug lockdep:** Increasing numeric `LockRank(u8)`: `VMM (10) < PMM (20) < WAIT_QUEUE (30)`. Debug builds (`#[cfg(debug_assertions)]`) track up to `MAX_HELD_LOCKS = 8` `(rank, lock_ptr)` pairs in fixed stack/CPU-local storage, rejecting lower/equal rank (`RankViolation`) and recursion (`RecursiveLock`), and restoring cleanly on drop or error. Release builds track only an `active_locks` counter. | Enforces `VMM -> PMM` nesting with zero heap allocation and zero Release lockdep table overhead. Future subsystems assign strictly ordered `LockRank` constants between existing ranks or above `WAIT_QUEUE`. | AC-06 §6.1, WP-04, WP-05 |
| **WP06-07** | **No-block-while-locked contract:** `check_may_block()`, `check_may_schedule()`, `check_may_user_copy()`, and `check_may_wait_device()` reject (`Err(SyncError::BlockingWhileLocked)`) whenever `active_locks > 0`, `preempt_count > 0`, or in IRQ/NMI/Fatal context. | Provides the enforceable invariant required by WP-08 scheduler, user-copy, and device-wait paths. | AC-06 §6.1 |
| **WP06-08** | **Atomic synchronization contract:** Lock state uses `Acquire` on lock acquisition and `Release` on unlock (with `Relaxed` failure ordering); CPU-local counters on single-core use `Relaxed` / `Acquire`/`Release` where cross-context visibility applies; no blanket `SeqCst`. | Weakest sound ordering avoids unnecessary memory barriers. | AC-06 §6.1 |
| **WP06-09** | **Wait primitive foundation (`WaitQueue`):** Bounded (`MAX_WAITERS = 32`), zero-heap wait-state machine with generational `WaitToken { slot_idx, generation }` and explicit `Waiting -> {Woken, Cancelled, TimedOut}` single-winner transitions under `IrqLock(WAIT_QUEUE)`. Lost Wakeup is prevented via `register_waiter` -> recheck condition -> `poll_outcome` / `consume_outcome`. | Decouples wait-state correctness from WP-08 Thread/Scheduler structures. | AC-06 §6.1, §7 |
| **WP06-10** | **NMI & fatal-path isolation:** Ordinary `TaskLock` and `IrqLock` reject NMI and Fatal contexts (`ForbiddenInNmiOrFatal`). WP-02's `NmiEmergencySlot` and `ferrum_exception_fatal` remain completely lock-free. | Guarantees NMI and fatal diagnostics cannot deadlock on interrupted locks. | WP-02, AC-06 |
| **WP06-11** | **PMM / VMM migration:** `PmmSlot` (`KERNEL_PMM`) uses `TaskLock<PmmAllocator>` at `LockRank::PMM (20)`, and `VmmSlot` (`KERNEL_VMM`) uses `TaskLock<VmmManager>` at `LockRank::VMM (10)`, retaining atomic one-time `UNINIT -> INITING -> READY` initialization gates and dropping unnecessary local IRQ disabling (`cli`/`sti`). | Unifies exclusive access, preserves `VMM -> PMM` rank order, and enforces task-context-only access without touching hard IRQ/NMI isolation. | AC-03, WP-04, WP-05 |
| **WP06-12** | **Fail-closed failure policy:** Zero unbounded spinning, zero silent lock poisoning. Busy/reentrant acquisition, rank violations, recursion, preemption overflow/underflow, blocking-while-locked, and invalid wait tokens return explicit `SyncError` variants without corrupting guard or counter state. | Deterministic bounded failure consistent with Kernel diagnostic policy. | AC-06 §6.1 |

---

## 2. API & Context Matrix

| Primitive / Operation | Task (`preemptible`) | Task (`preempt_count > 0` / lock held) | Hard IRQ (`IF=0`) | NMI / Fatal |
|---|---|---|---|---|
| `preempt_disable()` / `preempt_enable()` | Allowed | Allowed (nested) | Allowed (balanced) | Forbidden / bypassed |
| `TaskLock::try_lock()` | Allowed | Allowed (if higher rank & uncontended) | **Rejected (`ForbiddenInHardIrq`)** | **Rejected (`ForbiddenInNmiOrFatal`)** |
| `IrqLock::try_lock()` | Allowed (saves/clears `IF`) | Allowed (if higher rank; keeps `IF=0`) | Allowed (if higher rank; keeps `IF=0`) | **Rejected (`ForbiddenInNmiOrFatal`)** |
| `check_may_block()` / `schedule` / `user_copy` / `wait_device` | **Allowed (`Ok`)** | **Rejected (`BlockingWhileLocked`)** | **Rejected (`ForbiddenInHardIrq`)** | **Rejected (`ForbiddenInNmiOrFatal`)** |
| `WaitQueue::register_waiter*` / `wake_*` / `cancel` / `expire_timeouts` | Allowed | Allowed (except blocking commit) | Allowed (`IrqLock`) | Forbidden |

---

## 3. Lock-Rank Policy

| Subsystem / Lock | `LockRank` | Lock Class | Permitted Nesting |
|---|---|---|---|
| `KERNEL_VMM` (`VmmSlot`) | `10` | `TaskLock` | `VMM -> PMM` |
| `KERNEL_PMM` (`PmmSlot`) | `20` | `TaskLock` | Leaf (or `-> WAIT_QUEUE` if ever needed) |
| `WaitQueue` internal lock | `30` | `IrqLock` | Leaf |

**Future rank assignment:** Any new Kernel lock must declare a named `LockRank` constant in `sync::rank` with an explicit proof of acyclicity relative to existing ranks; acquiring `rank <= current_max_held_rank` fails in Debug with `RankViolation` or `RecursiveLock`.

---

## 4. Wait Queue Boundary with WP-08 & Non-Goals

- **WP-06 provides:** Generational `WaitToken` registration, condition-recheck protocol, IRQ-safe `wake_one` / `wake_all` / `cancel` / `expire_timeouts`, single-completion `consume_outcome`, and `check_may_block()` enforcement.
- **Deferred to WP-08:** `Thread` association, runnable-queue enqueue on wake, context switching, sleep-on-wait-queue helper, and preemptive scheduling dispatch (`reschedule_pending()` consumption).
- **Explicit non-goals:** SMP spinlocks, ticket/MCS locks, cross-CPU IPI shootdowns, Per-CPU allocator, priority inheritance, recursive locks, or async/await executors.
