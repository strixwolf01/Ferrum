# WP-06 Design — Single-Core Synchronization Core

**Status:** ACCEPTED / CLOSED (`7aecb2cbdefdaadf6ff60716defdecca76eb4dde`, CI [Run #50349407781](https://github.com/strixwolf01/Ferrum/actions/runs/50349407781); see [WP-06 log](WP-06.md)).  
**Normative baseline:** [AC-06 §6.1](../architecture/docs/CONTRACTS/06-boot-platform-scheduler.md), [AC-03](../architecture/docs/CONTRACTS/03-memory.md), [FREEZE-01](../architecture/docs/CONTRACTS/FREEZE-01-kernel-core.md), [WP-02](WP-02.md), [WP-03](WP-03.md), [WP-04](WP-04.md), [WP-05](WP-05.md).

---

## 1. Architecture Decisions (`WP06-01` – `WP06-12`)

| ID | Decision | Rationale & Invariants | Traceability |
|---|---|---|---|
| **WP06-01** | **Single-core synchronization model:** Separate preemption control, local interrupt control, atomic ordering, and mutual exclusion without SMP spinlocks, cross-CPU locking, or generic Per-CPU frameworks. | Preserves single-core non-spinning semantics while keeping clean module boundaries for future SMP extension. | AC-06 §6.1, FREEZE-01 |
| **WP06-02** | **Preemption control:** Checked nested `preempt_disable()` / `preempt_enable()` counter (`PreemptState`, `u32`, overflow/underflow checked) plus explicit `request_reschedule()` / `reschedule_pending()` flag. | Preemption is permitted iff `preempt_count == 0` and not in IRQ/NMI/fatal context. No scheduler or context switch is implemented in WP-06; WP-08 checks `preemptible()` before dispatching. | AC-06 §6.1, §8 |
| **WP06-03** | **Preemption-disabled `TaskLock<T>`:** Non-recursive lock for schedulable Kernel contexts. `try_lock()` rejects HardIRQ/NMI/Fatal, disables preemption, and performs non-spinning `compare_exchange(false, true, Acquire, Relaxed)` + `LockTracker` update inside a short bounded `IF`-disabled bookkeeping window before restoring `IF` for the critical section. `TaskLockGuard` drop reverses both under a short `IF`-disabled window and restores exact prior preemption nesting. | Prevents spinning for a preempted owner on the same CPU (`AC-06 §6.1`) and prevents Hard IRQ from observing inconsistent lock vs Debug rank-tracking state without disabling `IF` across the protected critical section. | AC-06 §6.1 |
| **WP06-04** | **`IrqLock<T>`:** Distinct IRQ-safe lock for state shared with hard interrupt handlers. `try_lock()` rejects NMI/Fatal, increments `CpuSyncState::irq_lock_depth` while saving outer `IF` on `0 -> 1` and disabling `IF`, acquires non-spinning `AtomicBool`, and checks rank. On error or `IrqLockGuard` drop, `IF` is restored to the saved outer value **only when `irq_lock_depth` returns to `0`** (safe even under non-LIFO guard drop order). | `cli` does **not** mask NMI; `IrqLock` is explicitly not NMI-safe. Depth-based `IF` restoration prevents premature `IF=1` if an outer guard drops before an inner guard. | AC-06 §6.1, WP-03 |
| **WP06-05** | **Ownership & non-recursion:** All ordinary locks are non-recursive and bound to `!Send` RAII guards (`TaskLockGuard`, `IrqLockGuard`). Reacquisition is rejected (`BusyOrRecursive` / `RecursiveLock`); no public API can forge a guard. `LockTracker` removes released guards by identity (`lock_ptr`) while preserving ascending rank order of remaining held locks, supporting valid non-LIFO guard destruction. | Prevents double-borrow UB, cross-context unlock errors, and tracking desynchronization under arbitrary Rust drop order without heap allocation. | AC-06 §6.1 |
| **WP06-06** | **Global lock ranking & Debug lockdep:** Increasing numeric `LockRank(u8)`: `VMM (10) < PMM (20) < WAIT_QUEUE (30)`. Debug builds (`#[cfg(debug_assertions)]`) track up to `MAX_HELD_LOCKS = 8` `(rank, lock_ptr)` pairs in fixed stack/CPU-local storage, rejecting lower/equal rank (`RankViolation`) and recursion (`RecursiveLock`), and restoring cleanly on drop or error. Release builds track only an `active_locks` counter. | Enforces `VMM -> PMM` nesting with zero heap allocation and zero Release lockdep table overhead. Future subsystems assign strictly ordered `LockRank` constants between existing ranks or above `WAIT_QUEUE`. | AC-06 §6.1, WP-04, WP-05 |
| **WP06-07** | **No-block-while-locked contract:** `check_may_block()`, `check_may_schedule()`, `check_may_user_copy()`, and `check_may_wait_device()` reject (`Err(SyncError::BlockingWhileLocked)`) whenever `active_locks > 0`, `preempt_count > 0`, or in IRQ/NMI/Fatal context. | Provides the enforceable invariant required by WP-08 scheduler, user-copy, and device-wait paths. | AC-06 §6.1 |
| **WP06-08** | **Atomic synchronization contract:** Lock state uses `Acquire` on lock acquisition and `Release` on unlock (with `Relaxed` failure ordering); CPU-local counters on single-core use `Relaxed` / `Acquire`/`Release` where cross-context visibility applies; no blanket `SeqCst`. | Weakest sound ordering avoids unnecessary memory barriers. | AC-06 §6.1 |
| **WP06-09** | **Wait primitive foundation (`WaitQueue`):** Bounded (`MAX_WAITERS = 32`), zero-heap wait-state machine with checked generational `WaitToken { slot_idx, generation }` (slots at `u32::MAX` transition permanently to `WaitState::Retired`, never wrapping), FIFO `wake_one()` via registration sequence `seq: u64`, and single-winner `Waiting -> {Woken, Cancelled, TimedOut}` transitions under `IrqLock(WAIT_QUEUE)`. | Decouples wait-state correctness from WP-08 Thread/Scheduler structures. Does **not** itself commit a Thread to `Blocked`; requires WP-08's atomic scheduler handshake before sleeping. | AC-06 §6.1, §7 |
| **WP06-10** | **NMI & fatal-path isolation:** Ordinary `TaskLock` and `IrqLock` reject synthetic `enter_nmi()` and `enter_fatal()` (`ForbiddenInNmiOrFatal`). Structurally, WP-02's real NMI emergency path (`_nmi_entry` / `NmiEmergencySlot`) remains completely lock-free, GS-independent, and separate from normal diagnostics. | Guarantees NMI and fatal diagnostics cannot deadlock on interrupted locks. | WP-02, AC-06 |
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

- **WP-06 provides:** Checked generational `WaitToken` registration (permanent `WaitState::Retired` at `u32::MAX`), FIFO `wake_one()` / `wake_all()` / `cancel()` / `expire_timeouts()`, `check_blocking_and_poll()` (enforcing `check_may_block()` + polling), and single-completion `consume_outcome()`.
- **WP-08 Lost-Wakeup handshake:** WP-06 does **not** atomically commit a `Thread` to `Blocked` in the Scheduler; no caller may treat `check_blocking_and_poll() == Ok(None)` as proof that sleeping is safe by itself. In WP-08, the Scheduler must synchronize the **waiter-side blocked-state commitment** with the **wake-side runnable-state publication** (for example, holding its IRQ-safe scheduler/runqueue lock or `IF=0` across: (1) `register_waiter*()`, (2) condition recheck, (3) committing `ThreadState::Blocked` + descheduling, and (4) checking `poll_outcome()` before switching away, while wake-side `wake_one`/`wake_all` synchronizes with the same scheduler lock before marking the Thread runnable).
- **Deferred to WP-08:** `Thread` association, runnable-queue enqueue on wake, context switching, sleep-on-wait-queue helper, and preemptive scheduling dispatch (`reschedule_pending()` consumption).
- **Explicit non-goals:** SMP spinlocks, ticket/MCS locks, cross-CPU IPI shootdowns, Per-CPU allocator, priority inheritance, recursive locks, or async/await executors.
