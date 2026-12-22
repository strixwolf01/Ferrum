// SPDX-License-Identifier: GPL-2.0-or-later

//! Single-Core Preemptive Scheduler & WaitQueue Handshake (`WP-08`, `AC-02 §5`, `AC-06 §8`).
//!
//! Policy: Bounded round-robin across 3 priority classes (`High = 0`, `Normal = 1`, `Low = 2`)
//! with deterministic anti-starvation aging (`STARVATION_AGING_THRESHOLD = 4` dispatches)
//! and an explicit Idle context when no Thread is runnable.
//!
//! Lock order:
//! `WAIT_QUEUE (30) -> THREAD (55) -> SCHEDULER (60)`.
//! All locks are released before executing `ferrum_context_switch`.

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crate::arch::x86_64::context::SavedKernelContext;
use crate::arch::x86_64::fpu::ExecutionClass;
use crate::sync::{
    IrqLock, LockRank, SyncError, WaitOutcome, WaitQueue, WaitState, WaitToken, check_may_block,
    check_may_schedule,
};
use crate::thread::{
    MAX_THREADS, ThreadError, ThreadId, ThreadManager, ThreadPriority, ThreadState, WaitBinding,
};

pub const MAX_RUN_QUEUE: usize = MAX_THREADS;
pub const DEFAULT_TIME_SLICE_TICKS: u32 = 2;
pub const STARVATION_AGING_THRESHOLD: u32 = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SchedError {
    NotInitialized,
    NotReady,
    AlreadyEnqueued,
    RunQueueFull,
    NoCurrentThread,
    MissingWaitQueue,
    CannotSchedule(SyncError),
    Thread(ThreadError),
    Sync(SyncError),
}

impl From<SyncError> for SchedError {
    fn from(value: SyncError) -> Self {
        Self::Sync(value)
    }
}

impl From<ThreadError> for SchedError {
    fn from(value: ThreadError) -> Self {
        Self::Thread(value)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SchedulerStats {
    pub context_switches: u64,
    pub timer_preemptions: u64,
    pub voluntary_yields: u64,
    pub idle_entries: u64,
    pub aging_promotions: u64,
    pub lost_wakeup_avoids: u64,
}

/// Target state returned by [`Scheduler::prepare_switch_plan`] for updating
/// `TSS.rsp0`, `CpuLocal`, `CR3`, and eager FP/SIMD state (`WP-13 §8`) with `IF=0`
/// before `ferrum_context_switch`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SwitchPlan {
    pub prev_rsp_ptr: *mut u64,
    pub next_rsp: u64,
    pub next_thread: Option<ThreadId>,
    pub next_kernel_rsp: u64,
    pub next_cr3: Option<u64>,
    pub prev_class: ExecutionClass,
    pub prev_fpu_ptr: *mut u8,
    pub next_class: ExecutionClass,
    pub next_fpu_ptr: *const u8,
}

#[derive(Clone, Copy)]
struct RunQueue {
    ring: [ThreadId; MAX_RUN_QUEUE],
    head: usize,
    tail: usize,
    len: usize,
}

impl RunQueue {
    const fn new() -> Self {
        Self {
            ring: [ThreadId {
                slot_idx: 0,
                generation: 0,
            }; MAX_RUN_QUEUE],
            head: 0,
            tail: 0,
            len: 0,
        }
    }

    fn push(&mut self, id: ThreadId) -> Result<(), SchedError> {
        if self.len >= MAX_RUN_QUEUE {
            return Err(SchedError::RunQueueFull);
        }
        self.ring[self.tail] = id;
        self.tail = (self.tail + 1) % MAX_RUN_QUEUE;
        self.len += 1;
        Ok(())
    }

    fn pop(&mut self) -> Option<ThreadId> {
        if self.len == 0 {
            return None;
        }
        let val = self.ring[self.head];
        self.head = (self.head + 1) % MAX_RUN_QUEUE;
        self.len -= 1;
        Some(val)
    }

    fn clear(&mut self) {
        self.head = 0;
        self.tail = 0;
        self.len = 0;
    }
}

struct SchedulerInner {
    initialized: bool,
    current: Option<ThreadId>,
    idle_ctx: SavedKernelContext,
    queues: [RunQueue; 3],
    current_slice_remaining: u32,
    stats: SchedulerStats,
}

impl SchedulerInner {
    const fn new() -> Self {
        Self {
            initialized: false,
            current: None,
            idle_ctx: SavedKernelContext::zero(),
            queues: [const { RunQueue::new() }; 3],
            current_slice_remaining: DEFAULT_TIME_SLICE_TICKS,
            stats: SchedulerStats {
                context_switches: 0,
                timer_preemptions: 0,
                voluntary_yields: 0,
                idle_entries: 0,
                aging_promotions: 0,
                lost_wakeup_avoids: 0,
            },
        }
    }

    fn total_runnable(&self) -> usize {
        self.queues[0].len + self.queues[1].len + self.queues[2].len
    }

    fn pop_highest_priority(&mut self) -> Option<ThreadId> {
        for q in &mut self.queues {
            if let Some(id) = q.pop() {
                return Some(id);
            }
        }
        None
    }
}

pub struct Scheduler {
    inner: IrqLock<SchedulerInner>,
    active: AtomicBool,
    reschedule_pending: AtomicBool,
    ticks_observed: AtomicU64,
}

impl Scheduler {
    pub const fn new() -> Self {
        Self {
            inner: IrqLock::new(LockRank::SCHEDULER, SchedulerInner::new()),
            active: AtomicBool::new(false),
            reschedule_pending: AtomicBool::new(false),
            ticks_observed: AtomicU64::new(0),
        }
    }

    /// Initializes the single-core Scheduler and enables tick-based preemption requests.
    pub fn init(&self) -> Result<(), SchedError> {
        let mut sched = self.inner.try_lock()?;
        sched.initialized = true;
        sched.current = None;
        sched.idle_ctx = SavedKernelContext::zero();
        for q in &mut sched.queues {
            q.clear();
        }
        sched.current_slice_remaining = DEFAULT_TIME_SLICE_TICKS;
        sched.stats = SchedulerStats::default();
        self.reschedule_pending.store(false, Ordering::Release);
        self.active.store(true, Ordering::Release);
        Ok(())
    }

    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }

    /// Bounded, non-blocking hard-IRQ timer tick notification (`IF=0`).
    /// Never acquires locks or performs Thread lifecycle work.
    pub fn on_timer_tick_from_irq(&self) {
        if !self.active.load(Ordering::Acquire) {
            return;
        }
        self.ticks_observed.fetch_add(1, Ordering::Relaxed);
        self.reschedule_pending.store(true, Ordering::Release);
    }

    pub fn request_reschedule(&self) {
        if self.active.load(Ordering::Acquire) {
            self.reschedule_pending.store(true, Ordering::Release);
        }
    }

    pub fn take_reschedule_pending(&self) -> bool {
        self.reschedule_pending.swap(false, Ordering::AcqRel)
    }

    pub fn reschedule_pending(&self) -> bool {
        self.reschedule_pending.load(Ordering::Acquire)
    }

    pub fn stats(&self) -> Result<SchedulerStats, SchedError> {
        let sched = self.inner.try_lock()?;
        Ok(sched.stats)
    }

    pub fn current_thread(&self) -> Result<Option<ThreadId>, SchedError> {
        let sched = self.inner.try_lock()?;
        Ok(sched.current)
    }

    /// Marks the currently running Thread as `Exiting` with `exit_code`.
    pub fn request_current_exit(
        &self,
        threads: &ThreadManager,
        exit_code: i32,
    ) -> Result<(), SchedError> {
        let Some(cur) = self.current_thread()? else {
            return Err(SchedError::NoCurrentThread);
        };
        threads.request_exit(cur, exit_code)?;
        Ok(())
    }

    pub fn runnable_count(&self) -> Result<usize, SchedError> {
        let sched = self.inner.try_lock()?;
        Ok(sched.total_runnable())
    }

    /// Enqueues a `Ready` Thread onto the Scheduler Run Queue once (`THREAD -> SCHEDULER`).
    /// Rejects non-`Ready` or already-enqueued Threads.
    pub fn enqueue_ready(&self, threads: &ThreadManager, id: ThreadId) -> Result<(), SchedError> {
        threads.with_slots(|slots| {
            let idx = ThreadManager::validate_slot(slots, id)?;
            if slots[idx].state != ThreadState::Ready {
                return Err(SchedError::NotReady);
            }
            if slots[idx].enqueued {
                return Err(SchedError::AlreadyEnqueued);
            }
            let mut sched = self.inner.try_lock()?;
            if !sched.initialized {
                return Err(SchedError::NotInitialized);
            }
            let prio = slots[idx].effective_priority as usize;
            sched.queues[prio].push(id)?;
            slots[idx].enqueued = true;
            slots[idx].wait_ticks = 0;
            Ok(())
        })?
    }

    /// Transactional multi-thread startup commit helper: preflights `Scheduler`
    /// readiness, all `ids` (`Initialized && !enqueued`), and per-priority Run Queue
    /// capacities BEFORE transitioning any Thread to `Ready` or pushing to Run Queues.
    pub(crate) fn commit_initialized_threads(
        &self,
        threads: &ThreadManager,
        ids: &[ThreadId],
    ) -> Result<(), SchedError> {
        threads.with_slots(|slots| {
            let mut needed = [0usize; 3];
            for id in ids {
                let idx = ThreadManager::validate_slot(slots, *id)?;
                if slots[idx].state != ThreadState::Initialized || slots[idx].enqueued {
                    return Err(SchedError::NotReady);
                }
                needed[slots[idx].effective_priority as usize] += 1;
            }
            let mut sched = self.inner.try_lock()?;
            if !sched.initialized {
                return Err(SchedError::NotInitialized);
            }
            for (p, &need) in needed.iter().enumerate() {
                if sched.queues[p].len + need > MAX_RUN_QUEUE {
                    return Err(SchedError::RunQueueFull);
                }
            }
            for id in ids {
                let idx = ThreadManager::validate_slot(slots, *id)?;
                let prio = slots[idx].effective_priority as usize;
                slots[idx].state = ThreadState::Ready;
                sched.queues[prio].push(*id)?;
                slots[idx].enqueued = true;
                slots[idx].wait_ticks = 0;
            }
            Ok(())
        })?
    }

    /// Enqueues a `Ready` Thread while the caller already holds `slots` (`THREAD -> SCHEDULER`).
    pub(crate) fn enqueue_ready_with_slots(
        &self,
        slots: &mut [crate::thread::ThreadSlot; MAX_THREADS],
        idx: usize,
    ) -> Result<(), SchedError> {
        if slots[idx].state != ThreadState::Ready {
            return Err(SchedError::NotReady);
        }
        if slots[idx].enqueued {
            return Err(SchedError::AlreadyEnqueued);
        }
        let mut sched = self.inner.try_lock()?;
        if !sched.initialized {
            return Err(SchedError::NotInitialized);
        }
        let prio = slots[idx].effective_priority as usize;
        let id = ThreadId {
            slot_idx: idx as u16,
            generation: slots[idx].generation,
        };
        sched.queues[prio].push(id)?;
        slots[idx].enqueued = true;
        slots[idx].wait_ticks = 0;
        Ok(())
    }

    /// Performs starvation aging across queued `Ready` threads and promotes any thread
    /// waiting >= `STARVATION_AGING_THRESHOLD` dispatches.
    fn apply_aging(
        sched: &mut SchedulerInner,
        slots: &mut [crate::thread::ThreadSlot; MAX_THREADS],
    ) {
        let mut promote_normal = [0u16; MAX_RUN_QUEUE];
        let mut pn_len = 0usize;
        let mut promote_low = [0u16; MAX_RUN_QUEUE];
        let mut pl_len = 0usize;

        for (slot_idx, slot) in slots.iter_mut().enumerate() {
            if slot.state == ThreadState::Ready && slot.enqueued {
                slot.wait_ticks = slot.wait_ticks.saturating_add(1);
                if slot.wait_ticks >= STARVATION_AGING_THRESHOLD
                    && slot.effective_priority != ThreadPriority::High
                {
                    let old_prio = slot.effective_priority;
                    slot.effective_priority = ThreadPriority::High;
                    slot.wait_ticks = 0;
                    if old_prio == ThreadPriority::Normal {
                        promote_normal[pn_len] = slot_idx as u16;
                        pn_len += 1;
                    } else {
                        promote_low[pl_len] = slot_idx as u16;
                        pl_len += 1;
                    }
                }
            }
        }

        for (q_idx, promoted) in [
            (1usize, &promote_normal[..pn_len]),
            (2usize, &promote_low[..pl_len]),
        ] {
            if promoted.is_empty() {
                continue;
            }
            let count = sched.queues[q_idx].len;
            for _ in 0..count {
                if let Some(cand_id) = sched.queues[q_idx].pop() {
                    if promoted.contains(&cand_id.slot_idx) {
                        let _ = sched.queues[0].push(cand_id);
                        sched.stats.aging_promotions += 1;
                    } else {
                        let _ = sched.queues[q_idx].push(cand_id);
                    }
                }
            }
        }
    }

    /// Prepares the next context switch (`THREAD (55) -> SCHEDULER (60)`), returning
    /// `(prev_rsp_ptr, next_rsp, switched)` without holding any locks across the switch.
    ///
    /// If `from_irq` is true, records a timer preemption and decrements the slice counter;
    /// if the slice has not expired and no higher-priority thread is waiting, keeps current running.
    pub fn prepare_switch(
        &self,
        threads: &ThreadManager,
        from_irq: bool,
        outgoing_state: ThreadState,
    ) -> Result<Option<(*mut u64, u64)>, SchedError> {
        Ok(self
            .prepare_switch_plan(threads, from_irq, outgoing_state)?
            .map(|p| (p.prev_rsp_ptr, p.next_rsp)))
    }

    /// Extended switch preparation returning the incoming Thread's Kernel stack top,
    /// identity, and optional User `CR3` so the caller updates `TSS.rsp0`, `CpuLocal`,
    /// and `CR3` with `IF=0` before `ferrum_context_switch` (`WP-10-DESIGN.md` §10).
    pub fn prepare_switch_plan(
        &self,
        threads: &ThreadManager,
        from_irq: bool,
        outgoing_state: ThreadState,
    ) -> Result<Option<SwitchPlan>, SchedError> {
        check_may_schedule().map_err(SchedError::CannotSchedule)?;

        threads.with_slots(|slots| {
            let mut sched = self.inner.try_lock()?;
            if !sched.initialized {
                return Err(SchedError::NotInitialized);
            }

            // If timer IRQ preemption fired while a Thread is running, decrement slice first.
            if from_irq && let Some(cur_id) = sched.current {
                let c_idx = cur_id.slot_idx as usize;
                if slots[c_idx].state == ThreadState::Running {
                    slots[c_idx].ticks_run += 1;
                    if sched.current_slice_remaining > 1 {
                        sched.current_slice_remaining -= 1;
                        return Ok(None);
                    }
                }
            }

            Self::apply_aging(&mut sched, slots);

            let prev_id = sched.current;
            // Pick next runnable Thread, validating BOTH `slot_idx` and `generation`
            // so a stale Run Queue entry can never match a reused Thread slot.
            let mut next_idx: Option<usize> = None;
            while let Some(cand_id) = sched.pop_highest_priority() {
                if let Ok(c) = ThreadManager::validate_slot(slots, cand_id) {
                    slots[c].enqueued = false;
                    if slots[c].state == ThreadState::Ready {
                        next_idx = Some(c);
                        break;
                    }
                }
            }

            // If no other runnable thread exists and current wants to remain runnable (yield/preempt),
            // keep current running unless outgoing is Blocked/Exiting/Exited!
            if next_idx.is_none()
                && let Some(cur) = prev_id
                && outgoing_state == ThreadState::Ready
            {
                let c_idx = cur.slot_idx as usize;
                if slots[c_idx].state == ThreadState::Running {
                    sched.current_slice_remaining = DEFAULT_TIME_SLICE_TICKS;
                    return Ok(None);
                }
            }

            // Transition outgoing thread (or idle), capturing its execution class & FP state pointer.
            let (prev_rsp_ptr, prev_class, prev_fpu_ptr) = if let Some(cur) = prev_id {
                let c_idx = ThreadManager::validate_slot(slots, cur)?;
                let p_class = match &slots[c_idx].address_space {
                    crate::thread::ThreadAddressSpace::User(_) => ExecutionClass::User,
                    crate::thread::ThreadAddressSpace::KernelOnly => {
                        ExecutionClass::KernelOnlyOrIdle
                    }
                };
                let p_fpu = slots[c_idx]
                    .fpu_state
                    .as_ref()
                    .map(|h| h.as_mut_ptr())
                    .unwrap_or(core::ptr::null_mut());
                match outgoing_state {
                    ThreadState::Ready => {
                        if slots[c_idx].state == ThreadState::Running {
                            slots[c_idx].state = ThreadState::Ready;
                            slots[c_idx].effective_priority = slots[c_idx].base_priority;
                            slots[c_idx].wait_ticks = 0;
                            let prio = slots[c_idx].effective_priority as usize;
                            sched.queues[prio].push(cur)?;
                            slots[c_idx].enqueued = true;
                        }
                    }
                    ThreadState::Blocked => {
                        slots[c_idx].state = ThreadState::Blocked;
                    }
                    ThreadState::Exited | ThreadState::Exiting => {
                        slots[c_idx].state = ThreadState::Exited;
                        slots[c_idx].enqueued = false;
                    }
                    _ => {}
                }
                (&mut slots[c_idx].ctx.rsp as *mut u64, p_class, p_fpu)
            } else {
                (
                    &mut sched.idle_ctx.rsp as *mut u64,
                    ExecutionClass::KernelOnlyOrIdle,
                    core::ptr::null_mut(),
                )
            };

            let (next_rsp, next_thread, next_kernel_rsp, next_cr3, next_class, next_fpu_ptr) =
                if let Some(n_idx) = next_idx {
                    slots[n_idx].state = ThreadState::Running;
                    slots[n_idx].switches_in += 1;
                    slots[n_idx].wait_ticks = 0;
                    let tid = ThreadId {
                        slot_idx: n_idx as u16,
                        generation: slots[n_idx].generation,
                    };
                    sched.current = Some(tid);
                    sched.current_slice_remaining = DEFAULT_TIME_SLICE_TICKS;
                    let ktop = slots[n_idx]
                        .stack
                        .as_ref()
                        .map(|s| s.top as u64)
                        .unwrap_or(0);
                    let (cr3, n_class) = match &slots[n_idx].address_space {
                        crate::thread::ThreadAddressSpace::User(pin) => {
                            (Some(pin.root_phys()), ExecutionClass::User)
                        }
                        crate::thread::ThreadAddressSpace::KernelOnly => {
                            (None, ExecutionClass::KernelOnlyOrIdle)
                        }
                    };
                    let n_fpu = slots[n_idx]
                        .fpu_state
                        .as_ref()
                        .map(|h| h.as_ptr())
                        .unwrap_or(core::ptr::null());
                    (slots[n_idx].ctx.rsp, Some(tid), ktop, cr3, n_class, n_fpu)
                } else {
                    sched.current = None;
                    sched.stats.idle_entries += 1;
                    (
                        sched.idle_ctx.rsp,
                        None,
                        0,
                        None,
                        ExecutionClass::KernelOnlyOrIdle,
                        core::ptr::null(),
                    )
                };

            sched.stats.context_switches += 1;
            if from_irq {
                sched.stats.timer_preemptions += 1;
            } else if outgoing_state == ThreadState::Ready {
                sched.stats.voluntary_yields += 1;
            }

            Ok(Some(SwitchPlan {
                prev_rsp_ptr,
                next_rsp,
                next_thread,
                next_kernel_rsp,
                next_cr3,
                prev_class,
                prev_fpu_ptr,
                next_class,
                next_fpu_ptr,
            }))
        })?
    }

    /// Host-testable deterministic dispatch step (updates Scheduler & Thread states
    /// identically to `prepare_switch`, without executing ring-0 `ferrum_context_switch`).
    #[cfg(test)]
    pub(crate) fn step_dispatch_for_test(
        &self,
        threads: &ThreadManager,
        from_irq: bool,
        outgoing_state: ThreadState,
    ) -> Result<Option<ThreadId>, SchedError> {
        let _ = self.prepare_switch(threads, from_irq, outgoing_state)?;
        self.current_thread()
    }

    /// Atomic WaitQueue/Scheduler waiter commitment (`WAIT_QUEUE (30) -> THREAD (55) -> SCHEDULER (60)`).
    ///
    /// - Enforces `check_may_block()` first.
    /// - Under `WAIT_QUEUE (30)`, checks whether `token` already reached a terminal state
    ///   (signal-before-sleep / wakeup-before-block) or timed out (`now_ns >= deadline_ns`).
    /// - Only if still `Waiting`, binds `current_thread` and commits `ThreadState::Blocked`
    ///   atomically before releasing all locks and switching out.
    pub fn prepare_block_on_wait(
        &self,
        threads: &ThreadManager,
        queue: &WaitQueue,
        token: WaitToken,
        now_ns: u64,
    ) -> Result<WaitBlockResult, SchedError> {
        check_may_block().map_err(SchedError::CannotSchedule)?;

        let queue_addr = queue as *const WaitQueue as usize;
        queue.with_locked_inner(|wq| {
            let w_idx = wq.validate_slot(token)?;
            let slot = &mut wq.slots[w_idx];

            // 1. Signal/cancel/timeout already occurred before blocking!
            if slot.state != WaitState::Waiting {
                let outcome = match slot.state {
                    WaitState::Woken => WaitOutcome::Woken,
                    WaitState::Cancelled => WaitOutcome::Cancelled,
                    WaitState::TimedOut => WaitOutcome::TimedOut,
                    _ => return Err(SchedError::Sync(SyncError::StaleWaitToken)),
                };
                wq.retire_slot(w_idx);
                let mut sched = self.inner.try_lock()?;
                sched.stats.lost_wakeup_avoids += 1;
                return Ok(WaitBlockResult::Immediate(outcome));
            }

            // 2. Monotonic deadline already expired before blocking!
            if let Some(dl) = slot.deadline_ns
                && now_ns >= dl
            {
                wq.active_waiters -= 1;
                wq.retire_slot(w_idx);
                return Ok(WaitBlockResult::Immediate(WaitOutcome::TimedOut));
            }

            // 3. Still Waiting: commit `ThreadState::Blocked` and bind waiter atomically
            //    while holding `WAIT_QUEUE (30) -> THREAD (55) -> SCHEDULER (60)`.
            threads.with_slots(|t_slots| {
                let mut sched = self.inner.try_lock()?;
                if !sched.initialized {
                    return Err(SchedError::NotInitialized);
                }
                let Some(cur_id) = sched.current else {
                    return Err(SchedError::NoCurrentThread);
                };
                let c_idx = ThreadManager::validate_slot(t_slots, cur_id)?;
                if t_slots[c_idx].state != ThreadState::Running {
                    return Err(SchedError::NotReady);
                }

                // Bind waiter -> Thread & Thread -> Blocked.
                wq.slots[w_idx].waiter_thread = Some((cur_id.slot_idx, cur_id.generation));
                t_slots[c_idx].state = ThreadState::Blocked;
                t_slots[c_idx].wait_binding = Some(WaitBinding { queue_addr, token });
                t_slots[c_idx].last_wait_outcome = None;

                // Select next runnable thread (or Idle), validating full generation.
                Self::apply_aging(&mut sched, t_slots);
                let mut next_idx: Option<usize> = None;
                while let Some(cand_id) = sched.pop_highest_priority() {
                    if let Ok(c) = ThreadManager::validate_slot(t_slots, cand_id) {
                        t_slots[c].enqueued = false;
                        if t_slots[c].state == ThreadState::Ready {
                            next_idx = Some(c);
                            break;
                        }
                    }
                }
                let prev_class = match &t_slots[c_idx].address_space {
                    crate::thread::ThreadAddressSpace::User(_) => ExecutionClass::User,
                    crate::thread::ThreadAddressSpace::KernelOnly => {
                        ExecutionClass::KernelOnlyOrIdle
                    }
                };
                let prev_fpu_ptr = t_slots[c_idx]
                    .fpu_state
                    .as_ref()
                    .map(|h| h.as_mut_ptr())
                    .unwrap_or(core::ptr::null_mut());
                let (next_rsp, next_thread, next_kernel_rsp, next_cr3, next_class, next_fpu_ptr) =
                    if let Some(n_idx) = next_idx {
                        t_slots[n_idx].state = ThreadState::Running;
                        t_slots[n_idx].switches_in += 1;
                        t_slots[n_idx].wait_ticks = 0;
                        let tid = ThreadId {
                            slot_idx: n_idx as u16,
                            generation: t_slots[n_idx].generation,
                        };
                        sched.current = Some(tid);
                        sched.current_slice_remaining = DEFAULT_TIME_SLICE_TICKS;
                        let ktop = t_slots[n_idx]
                            .stack
                            .as_ref()
                            .map(|s| s.top as u64)
                            .unwrap_or(0);
                        let (cr3, n_class) = match &t_slots[n_idx].address_space {
                            crate::thread::ThreadAddressSpace::User(pin) => {
                                (Some(pin.root_phys()), ExecutionClass::User)
                            }
                            crate::thread::ThreadAddressSpace::KernelOnly => {
                                (None, ExecutionClass::KernelOnlyOrIdle)
                            }
                        };
                        let n_fpu = t_slots[n_idx]
                            .fpu_state
                            .as_ref()
                            .map(|h| h.as_ptr())
                            .unwrap_or(core::ptr::null());
                        (t_slots[n_idx].ctx.rsp, Some(tid), ktop, cr3, n_class, n_fpu)
                    } else {
                        sched.current = None;
                        sched.stats.idle_entries += 1;
                        (
                            sched.idle_ctx.rsp,
                            None,
                            0,
                            None,
                            ExecutionClass::KernelOnlyOrIdle,
                            core::ptr::null(),
                        )
                    };
                sched.stats.context_switches += 1;
                let prev_rsp_ptr = &mut t_slots[c_idx].ctx.rsp as *mut u64;
                Ok(WaitBlockResult::SwitchRequired {
                    plan: SwitchPlan {
                        prev_rsp_ptr,
                        next_rsp,
                        next_thread,
                        next_kernel_rsp,
                        next_cr3,
                        prev_class,
                        prev_fpu_ptr,
                        next_class,
                        next_fpu_ptr,
                    },
                })
            })?
        })?
    }

    /// Wakes the oldest `Waiting` waiter in FIFO order (`WAIT_QUEUE -> THREAD -> SCHEDULER`),
    /// transitioning any bound `Blocked` Thread to `Ready` BEFORE committing the `WaitSlot`
    /// transition so a Thread/Scheduler failure never strands a `Blocked` Thread.
    pub fn wake_one_waiter(
        &self,
        threads: &ThreadManager,
        queue: &WaitQueue,
    ) -> Result<bool, SchedError> {
        queue.with_locked_inner(|wq| {
            let mut oldest_idx: Option<usize> = None;
            let mut oldest_seq = u64::MAX;
            for (idx, slot) in wq.slots.iter().enumerate() {
                if slot.state == WaitState::Waiting && slot.seq < oldest_seq {
                    oldest_seq = slot.seq;
                    oldest_idx = Some(idx);
                }
            }
            let Some(w_idx) = oldest_idx else {
                return Ok(false);
            };
            let waiter = wq.slots[w_idx].waiter_thread;
            if let Some((slot_idx, generation)) = waiter {
                self.wake_bound_thread_locked(
                    threads,
                    ThreadId {
                        slot_idx,
                        generation,
                    },
                    WaitOutcome::Woken,
                )?;
                // Outcome is durably preserved on the Thread; retire the slot immediately
                // so bounded WaitQueue capacity is never leaked.
                wq.active_waiters -= 1;
                wq.retire_slot(w_idx);
            } else {
                wq.slots[w_idx].state = WaitState::Woken;
                wq.active_waiters -= 1;
            }
            Ok(true)
        })?
    }

    /// Wakes all `Waiting` waiters on `queue` (`WAIT_QUEUE -> THREAD -> SCHEDULER`),
    /// transitioning any bound `Blocked` Thread to `Ready` and preserving `WaitOutcome::Woken`
    /// BEFORE retiring the `WaitSlot`. Also wakes any bound `Blocked` Thread whose `WaitSlot`
    /// was previously transitioned to `Woken` by lock-only `WaitQueue::wake_all()`.
    pub fn wake_all_waiters(
        &self,
        threads: &ThreadManager,
        queue: &WaitQueue,
    ) -> Result<usize, SchedError> {
        queue.with_locked_inner(|wq| {
            let mut woken = 0usize;
            for idx in 0..wq.slots.len() {
                match wq.slots[idx].state {
                    WaitState::Waiting => {
                        if let Some((slot_idx, generation)) = wq.slots[idx].waiter_thread {
                            self.wake_bound_thread_locked(
                                threads,
                                ThreadId {
                                    slot_idx,
                                    generation,
                                },
                                WaitOutcome::Woken,
                            )?;
                            wq.active_waiters -= 1;
                            wq.retire_slot(idx);
                        } else {
                            wq.slots[idx].state = WaitState::Woken;
                            wq.active_waiters -= 1;
                        }
                        woken += 1;
                    }
                    WaitState::Woken => {
                        if let Some((slot_idx, generation)) = wq.slots[idx].waiter_thread {
                            self.wake_bound_thread_locked(
                                threads,
                                ThreadId {
                                    slot_idx,
                                    generation,
                                },
                                WaitOutcome::Woken,
                            )?;
                            wq.retire_slot(idx);
                            woken += 1;
                        }
                    }
                    _ => {}
                }
            }
            Ok(woken)
        })?
    }

    /// Cancels `token` (`Waiting -> Cancelled`) failure-atomically (`WAIT_QUEUE -> THREAD -> SCHEDULER`):
    /// wakes any bound `Blocked` Thread (preserving `WaitOutcome::Cancelled`) BEFORE retiring the slot.
    pub fn cancel_waiter(
        &self,
        threads: &ThreadManager,
        queue: &WaitQueue,
        token: WaitToken,
    ) -> Result<(), SchedError> {
        queue.with_locked_inner(|wq| {
            let w_idx = wq.validate_slot(token)?;
            if wq.slots[w_idx].state != WaitState::Waiting {
                return Err(SchedError::Sync(SyncError::InvalidWaitTransition));
            }
            let waiter = wq.slots[w_idx].waiter_thread;
            if let Some((slot_idx, generation)) = waiter {
                self.wake_bound_thread_locked(
                    threads,
                    ThreadId {
                        slot_idx,
                        generation,
                    },
                    WaitOutcome::Cancelled,
                )?;
                wq.active_waiters -= 1;
                wq.retire_slot(w_idx);
            } else {
                wq.slots[w_idx].state = WaitState::Cancelled;
                wq.active_waiters -= 1;
            }
            Ok(())
        })?
    }

    /// Expires all `Waiting` waiters with `deadline_ns <= now_ns` (`Waiting -> TimedOut`)
    /// failure-atomically: wakes each bound `Blocked` Thread (preserving `WaitOutcome::TimedOut`)
    /// BEFORE retiring its `WaitSlot`.
    pub fn expire_wait_deadlines(
        &self,
        threads: &ThreadManager,
        queue: &WaitQueue,
        now_ns: u64,
    ) -> Result<usize, SchedError> {
        queue.with_locked_inner(|wq| {
            let mut expired = 0usize;
            for idx in 0..wq.slots.len() {
                if wq.slots[idx].state == WaitState::Waiting
                    && let Some(dl) = wq.slots[idx].deadline_ns
                    && now_ns >= dl
                {
                    if let Some((slot_idx, generation)) = wq.slots[idx].waiter_thread {
                        self.wake_bound_thread_locked(
                            threads,
                            ThreadId {
                                slot_idx,
                                generation,
                            },
                            WaitOutcome::TimedOut,
                        )?;
                        wq.active_waiters -= 1;
                        wq.retire_slot(idx);
                    } else {
                        wq.slots[idx].state = WaitState::TimedOut;
                        wq.active_waiters -= 1;
                    }
                    expired += 1;
                }
            }
            Ok(expired)
        })?
    }

    /// Terminates a Thread during `Process` exit, atomically retiring any bound
    /// `WaitQueue` registration (`WAIT_QUEUE (30) -> THREAD (55)`) BEFORE clearing
    /// `wait_binding` and transitioning `Blocked -> Exited`.
    ///
    /// Returns `Err(SchedError::MissingWaitQueue)` if a `Blocked` Thread has a
    /// `wait_binding` whose queue is absent from `queues`, and propagates any
    /// `WaitQueue` lock failure without clearing `wait_binding`.
    pub(crate) fn terminate_thread_with_wait_queues(
        &self,
        threads: &ThreadManager,
        queues: &[&WaitQueue],
        id: ThreadId,
        exit_code: i32,
    ) -> Result<ThreadState, SchedError> {
        let (state, binding) = threads.with_slots(|slots| {
            let idx = ThreadManager::validate_slot(slots, id)?;
            Ok::<(ThreadState, Option<WaitBinding>), ThreadError>((
                slots[idx].state,
                slots[idx].wait_binding,
            ))
        })??;

        if state == ThreadState::Exited {
            return Ok(ThreadState::Exited);
        }

        if let Some(wb) = binding {
            let Some(q) = queues
                .iter()
                .find(|q| (**q as *const WaitQueue as usize) == wb.queue_addr)
            else {
                return Err(SchedError::MissingWaitQueue);
            };
            return q.with_locked_inner(|wq| {
                let w_idx = wq.validate_slot(wb.token).map_err(SchedError::Sync)?;
                if wq.slots[w_idx].waiter_thread != Some((id.slot_idx, id.generation)) {
                    return Err(SchedError::Sync(SyncError::InvalidWaitTransition));
                }
                let res = threads.with_slots(|slots| {
                    let idx = ThreadManager::validate_slot(slots, id)?;
                    slots[idx].wait_binding = None;
                    slots[idx].enqueued = false;
                    slots[idx].exit_code = Some(exit_code);
                    slots[idx].state = ThreadState::Exited;
                    Ok::<ThreadState, SchedError>(ThreadState::Exited)
                })??;
                if wq.slots[w_idx].state == WaitState::Waiting {
                    wq.active_waiters -= 1;
                }
                wq.retire_slot(w_idx);
                Ok(res)
            })?;
        }

        threads.with_slots(|slots| {
            let idx = ThreadManager::validate_slot(slots, id)?;
            match slots[idx].state {
                ThreadState::Exited => Ok(ThreadState::Exited),
                ThreadState::Running => {
                    slots[idx].state = ThreadState::Exiting;
                    slots[idx].exit_code = Some(exit_code);
                    Ok(ThreadState::Exiting)
                }
                ThreadState::Exiting => Ok(ThreadState::Exiting),
                ThreadState::Allocated
                | ThreadState::Initialized
                | ThreadState::Ready
                | ThreadState::Blocked => {
                    slots[idx].enqueued = false;
                    slots[idx].exit_code = Some(exit_code);
                    slots[idx].state = ThreadState::Exited;
                    Ok::<ThreadState, SchedError>(ThreadState::Exited)
                }
                ThreadState::Empty | ThreadState::Retired => {
                    Err(SchedError::Thread(ThreadError::StaleThread))
                }
            }
        })?
    }

    fn wake_bound_thread_locked(
        &self,
        threads: &ThreadManager,
        id: ThreadId,
        outcome: WaitOutcome,
    ) -> Result<(), SchedError> {
        threads.with_slots(|slots| {
            let idx = match ThreadManager::validate_slot(slots, id) {
                Ok(i) => i,
                Err(ThreadError::StaleThread) => return Ok(()),
                Err(e) => return Err(SchedError::Thread(e)),
            };
            if slots[idx].state == ThreadState::Blocked {
                let prev_binding = slots[idx].wait_binding;
                slots[idx].last_wait_outcome = Some(outcome);
                slots[idx].wait_binding = None;
                slots[idx].state = ThreadState::Ready;
                if let Err(e) = self.enqueue_ready_with_slots(slots, idx) {
                    // Roll back ALL modified Thread fields on Scheduler failure so
                    // `Blocked`, `last_wait_outcome`, and `wait_binding` stay consistent
                    // with the still-active `WaitSlot` for safe retry or teardown.
                    slots[idx].state = ThreadState::Blocked;
                    slots[idx].last_wait_outcome = None;
                    slots[idx].wait_binding = prev_binding;
                    return Err(e);
                }
            }
            Ok(())
        })?
    }
}

impl Default for Scheduler {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitBlockResult {
    Immediate(WaitOutcome),
    SwitchRequired { plan: SwitchPlan },
}

/// Global Kernel ThreadManager and Scheduler instances used by freestanding runtime.
pub static KERNEL_THREADS: ThreadManager = ThreadManager::new();
pub static KERNEL_SCHEDULER: Scheduler = Scheduler::new();

#[cfg(test)]
mod tests;
