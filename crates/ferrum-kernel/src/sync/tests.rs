// SPDX-License-Identifier: GPL-2.0-or-later

use std::boxed::Box;

use super::*;
use crate::boot::{
    BootContract, BootloaderInfo, BoundedBytes, CapacityKind, KernelImageInfo, MemoryClass,
    PhysAddrWidth, PhysRange, RawMemoryRegion, normalize_memory_map_into,
};
use crate::pmm::{FRAME_SIZE, PmmError, PmmSlot};
use crate::vmm::VmmError;

fn make_pmm_contract() -> Box<BootContract> {
    let w = PhysAddrWidth::new(36).unwrap();
    let mut uninit = Box::<BootContract>::new_uninit();
    // SAFETY: `uninit.as_mut_ptr()` is valid and aligned for `BootContract`.
    unsafe {
        BootContract::init_empty_at(uninit.as_mut_ptr());
    }
    // SAFETY: `init_empty_at` initializes every field of `BootContract`.
    let mut c = unsafe { uninit.assume_init() };
    c.phys_addr_width = w;
    c.bootloader = BootloaderInfo {
        name: BoundedBytes::try_from_slice(b"test-boot", CapacityKind::BootloaderName).unwrap(),
        version: BoundedBytes::try_from_slice(b"1.0", CapacityKind::BootloaderVersion).unwrap(),
        protocol_revision: 3,
    };
    c.kernel_image = KernelImageInfo {
        phys_range: PhysRange::from_base_len(0x20_0000, 0x10_000, w).unwrap(),
        virtual_base: 0xFFFF_FFFF_8000_0000,
    };
    let raw = [RawMemoryRegion {
        range: PhysRange::from_base_len(0x100_0000, 64 * FRAME_SIZE, w).unwrap(),
        class: MemoryClass::Usable,
    }];
    let mut diags = c.diagnostics;
    normalize_memory_map_into(&raw, &[], w, &mut diags, &mut c.memory_map).unwrap();
    c.diagnostics = diags;
    c
}

#[test]
fn sync_preemption_nesting_overflow_underflow_and_reschedule() {
    assert!(preemptible());
    assert_eq!(preempt_count(), 0);
    assert_eq!(preempt_enable(), Err(SyncError::PreemptUnderflow));

    assert_eq!(preempt_disable(), Ok(1));
    assert!(!preemptible());
    {
        let _g = PreemptGuard::enter().unwrap();
        assert_eq!(preempt_count(), 2);
        request_reschedule();
        assert!(reschedule_pending());
    }
    assert_eq!(preempt_count(), 1);
    assert!(!preemptible());
    assert_eq!(preempt_enable(), Ok(0));
    assert!(preemptible());
    assert!(reschedule_pending());
    clear_reschedule();
    assert!(!reschedule_pending());

    // Overflow check on standalone PreemptState.
    let p = PreemptState::new();
    p.set_count_for_test(u32::MAX);
    assert_eq!(p.disable(), Err(SyncError::PreemptOverflow));
    p.set_count_for_test(3);
    assert_eq!(p.count(), 3);
    while p.count() > 0 {
        p.enable().unwrap();
    }
    assert_eq!(p.enable(), Err(SyncError::PreemptUnderflow));
}

#[test]
fn sync_task_lock_rank_recursion_and_guard_drop() {
    let low = TaskLock::new(LockRank::VMM, 10u64);
    let high = TaskLock::new(LockRank::PMM, 20u64);
    let equal = TaskLock::new(LockRank::PMM, 30u64);

    // Non-recursive & busy rejection restores preemption.
    {
        let mut g1 = low.try_lock().unwrap();
        assert_eq!(preempt_count(), 1);
        *g1 += 5;
        assert_eq!(low.try_lock().err(), Some(SyncError::BusyOrRecursive));
        assert_eq!(preempt_count(), 1);

        // Increasing rank (10 -> 20) succeeds and keeps prior IF=1 intact during critical section.
        assert!(host_if_enabled());
        assert_eq!(with_cpu_sync(|cpu| cpu.active_locks()), 1);
        let g2 = high.try_lock().unwrap();
        assert_eq!(*g2, 20);
        assert_eq!(preempt_count(), 2);
        assert!(host_if_enabled());
        assert_eq!(with_cpu_sync(|cpu| cpu.active_locks()), 2);

        // Equal rank (20 -> 20) rejected in Debug without leaking preempt_count, locks, or IF.
        #[cfg(debug_assertions)]
        {
            assert_eq!(equal.try_lock().err(), Some(SyncError::RankViolation));
            assert_eq!(preempt_count(), 2);
            assert_eq!(with_cpu_sync(|cpu| cpu.active_locks()), 2);
            assert!(!equal.is_locked());
            assert!(host_if_enabled());
        }
        #[cfg(not(debug_assertions))]
        let _ = &equal;
    }
    assert_eq!(preempt_count(), 0);
    assert_eq!(with_cpu_sync(|cpu| cpu.active_locks()), 0);
    assert!(!low.is_locked() && !high.is_locked());
    assert!(preemptible());

    // TaskLock entered with IF=0 preserves IF=0 throughout critical section and after drop.
    set_host_if(false);
    {
        let _g = low.try_lock().unwrap();
        assert!(!host_if_enabled());
        assert!(low.is_locked());
    }
    assert!(!host_if_enabled());
    assert!(!low.is_locked());
    set_host_if(true);

    // Decreasing rank (20 -> 10) rejected in Debug.
    {
        let _g_high = high.try_lock().unwrap();
        #[cfg(debug_assertions)]
        {
            assert_eq!(low.try_lock().err(), Some(SyncError::RankViolation));
            assert!(!low.is_locked());
            assert_eq!(preempt_count(), 1);
        }
    }
    assert_eq!(preempt_count(), 0);
    assert_eq!(*low.try_lock().unwrap(), 15);
}

#[test]
fn sync_irq_lock_preserves_if_zero_and_one_and_rejects_hard_irq_task_lock() {
    // IF=1 -> saved & disabled during lock, restored to 1 on drop.
    set_host_if(true);
    let irq_low = IrqLock::new(LockRank::VMM, 1u32);
    let irq_high = IrqLock::new(LockRank::PMM, 2u32);
    {
        let g1 = irq_low.try_lock().unwrap();
        assert!(!host_if_enabled());
        {
            let g2 = irq_high.try_lock().unwrap();
            assert!(!host_if_enabled());
            assert_eq!(*g2, 2);
            // Busy rejection inside nested IF=0 keeps IF=0.
            assert_eq!(irq_high.try_lock().err(), Some(SyncError::BusyOrRecursive));
            assert!(!host_if_enabled());
        }
        // Inner guard saw IF=0 on entry -> IF stays 0 until outer drops!
        assert!(!host_if_enabled());
        let _ = *g1;
    }
    assert!(host_if_enabled());

    // IF=0 -> remains 0 during and after drop.
    set_host_if(false);
    {
        let _g = irq_low.try_lock().unwrap();
        assert!(!host_if_enabled());
    }
    assert!(!host_if_enabled());
    set_host_if(true);

    // Hard IRQ context: TaskLock forbidden, IrqLock allowed.
    let task_lock = TaskLock::new(LockRank::VMM, 7u32);
    {
        let _irq_ctx = enter_hard_irq();
        assert_eq!(
            task_lock.try_lock().err(),
            Some(SyncError::ForbiddenInHardIrq)
        );
        let g = irq_low.try_lock().unwrap();
        assert_eq!(*g, 1);
    }
    assert!(task_lock.try_lock().is_ok());
}

#[test]
fn sync_no_block_while_locked_and_hooks() {
    assert_eq!(check_may_block(), Ok(()));
    assert_eq!(check_may_schedule(), Ok(()));
    assert_eq!(check_may_user_copy(), Ok(()));
    assert_eq!(check_may_wait_device(), Ok(()));

    let lock = TaskLock::new(LockRank::VMM, ());
    {
        let _g = lock.try_lock().unwrap();
        assert_eq!(check_may_block(), Err(SyncError::BlockingWhileLocked));
        assert_eq!(check_may_schedule(), Err(SyncError::BlockingWhileLocked));
        assert_eq!(check_may_user_copy(), Err(SyncError::BlockingWhileLocked));
        assert_eq!(check_may_wait_device(), Err(SyncError::BlockingWhileLocked));
    }
    assert_eq!(check_may_block(), Ok(()));

    let irq = IrqLock::new(LockRank::PMM, ());
    {
        let _g = irq.try_lock().unwrap();
        assert_eq!(check_may_block(), Err(SyncError::BlockingWhileLocked));
    }
    assert_eq!(check_may_block(), Ok(()));
}

#[test]
fn sync_nmi_and_fatal_isolation() {
    let task = TaskLock::new(LockRank::VMM, 0u32);
    let irq = IrqLock::new(LockRank::PMM, 0u32);

    {
        let _nmi = enter_nmi();
        assert_eq!(
            task.try_lock().err(),
            Some(SyncError::ForbiddenInNmiOrFatal)
        );
        assert_eq!(irq.try_lock().err(), Some(SyncError::ForbiddenInNmiOrFatal));
        assert_eq!(check_may_block(), Err(SyncError::ForbiddenInNmiOrFatal));
    }

    // Fatal context permanently forbids ordinary locks.
    enter_fatal();
    assert_eq!(
        task.try_lock().err(),
        Some(SyncError::ForbiddenInNmiOrFatal)
    );
    assert_eq!(irq.try_lock().err(), Some(SyncError::ForbiddenInNmiOrFatal));
    assert_eq!(check_may_block(), Err(SyncError::ForbiddenInNmiOrFatal));
}

#[test]
fn sync_wait_queue_lifecycle_races_and_capacity() {
    let wq = WaitQueue::new();

    // 1. Register -> wake before consume (Lost-Wakeup-free) -> consume once.
    let t1 = wq.register_waiter().unwrap();
    assert_eq!(wq.poll_outcome(t1), Ok(None));
    assert!(wq.wake_one().unwrap());
    assert_eq!(wq.check_blocking_and_poll(t1), Ok(Some(WaitOutcome::Woken)));
    assert_eq!(wq.consume_outcome(t1), Ok(Some(WaitOutcome::Woken)));
    // Second consume rejected as stale (no double completion).
    assert_eq!(wq.consume_outcome(t1), Err(SyncError::StaleWaitToken));

    // 2. Wake vs Cancel race: wake wins -> cancel fails with InvalidWaitTransition.
    let t2 = wq.register_waiter().unwrap();
    assert!(wq.wake_one().unwrap());
    assert_eq!(wq.cancel(t2), Err(SyncError::InvalidWaitTransition));
    assert_eq!(wq.consume_outcome(t2), Ok(Some(WaitOutcome::Woken)));

    // 3. Cancel vs Wake race: cancel wins -> wake_one finds no Waiting entry.
    let t3 = wq.register_waiter().unwrap();
    wq.cancel(t3).unwrap();
    assert!(!wq.wake_one().unwrap());
    assert_eq!(wq.consume_outcome(t3), Ok(Some(WaitOutcome::Cancelled)));

    // 4. Timeout vs Wake race: timeout wins -> wake_one finds nothing.
    let t4 = wq.register_waiter_with_deadline(Some(100)).unwrap();
    assert_eq!(wq.expire_timeouts(99).unwrap(), 0);
    assert_eq!(wq.expire_timeouts(100).unwrap(), 1);
    assert!(!wq.wake_one().unwrap());
    assert_eq!(wq.consume_outcome(t4), Ok(Some(WaitOutcome::TimedOut)));

    // 5. Blocking-while-locked check on commit_or_poll.
    let t5 = wq.register_waiter().unwrap();
    let lock = TaskLock::new(LockRank::VMM, ());
    {
        let _g = lock.try_lock().unwrap();
        assert_eq!(
            wq.check_blocking_and_poll(t5),
            Err(SyncError::BlockingWhileLocked)
        );
    }
    wq.cancel(t5).unwrap();
    assert_eq!(wq.consume_outcome(t5), Ok(Some(WaitOutcome::Cancelled)));

    // 6. Capacity exhaustion (MAX_WAITERS = 32) and slot reuse.
    let mut tokens: [Option<WaitToken>; MAX_WAITERS] = [None; MAX_WAITERS];
    for slot in &mut tokens {
        *slot = Some(wq.register_waiter().unwrap());
    }
    assert_eq!(
        wq.register_waiter(),
        Err(SyncError::WaiterCapacityExhausted)
    );
    assert_eq!(wq.wake_all().unwrap(), MAX_WAITERS);
    for t in tokens.into_iter().flatten() {
        assert_eq!(wq.consume_outcome(t), Ok(Some(WaitOutcome::Woken)));
    }
    assert_eq!(wq.active_waiting_count().unwrap(), 0);
    let reused = wq.register_waiter().unwrap();
    wq.cancel(reused).unwrap();
    assert_eq!(wq.consume_outcome(reused), Ok(Some(WaitOutcome::Cancelled)));
}

#[test]
fn sync_pmm_vmm_rank_order_and_reentrancy() {
    let contract = make_pmm_contract();
    let pmm_slot = PmmSlot::new();
    pmm_slot.init_from_contract(&contract).unwrap();

    // Reentrant PMM access rejected and restores preemption.
    let res = pmm_slot.with_allocator(|_| pmm_slot.with_allocator(|_| ()));
    assert_eq!(res, Ok(Err(PmmError::ReentrantOrBusy)));
    assert_eq!(preempt_count(), 0);
    assert!(preemptible());

    // Valid rank order: VMM (10) -> PMM (20).
    let vmm_mock = TaskLock::new(LockRank::VMM, ());
    {
        let _vg = vmm_mock.try_lock().unwrap();
        assert!(
            pmm_slot
                .with_allocator(|pmm| pmm.stats().free_frames > 0)
                .unwrap()
        );
    }
    assert_eq!(preempt_count(), 0);

    // Reverse rank order: PMM (20) -> VMM (10) rejected in Debug!
    #[cfg(debug_assertions)]
    {
        let rev = pmm_slot.with_allocator(|_| vmm_mock.try_lock().err());
        assert_eq!(rev, Ok(Some(SyncError::RankViolation)));
        assert_eq!(preempt_count(), 0);
    }

    // Hard IRQ cannot access PMM TaskLock.
    {
        let _irq_ctx = enter_hard_irq();
        assert_eq!(
            pmm_slot.with_allocator(|_| ()),
            Err(PmmError::SyncViolation(SyncError::ForbiddenInHardIrq))
        );
    }
    assert_eq!(preempt_count(), 0);
    assert_eq!(
        VmmError::SyncViolation(SyncError::RankViolation),
        VmmError::SyncViolation(SyncError::RankViolation)
    );
}

#[test]
fn sync_wait_queue_fifo_slot_reuse_and_generation_retirement() {
    let wq = WaitQueue::new();

    // 1. FIFO wake order across out-of-order slot reuse:
    // Register t1 (slot 0), t2 (slot 1), t3 (slot 2). Cancel t1, consume t1 -> slot 0 becomes Empty.
    // Register t4 -> reuses slot 0, but has a newer sequence number than t2 and t3!
    let t1 = wq.register_waiter().unwrap();
    let t2 = wq.register_waiter().unwrap();
    let t3 = wq.register_waiter().unwrap();
    wq.cancel(t1).unwrap();
    assert_eq!(wq.consume_outcome(t1), Ok(Some(WaitOutcome::Cancelled)));

    let t4 = wq.register_waiter().unwrap();
    // `wake_one` MUST wake t2 (oldest), NOT t4 (which occupies slot 0).
    assert!(wq.wake_one().unwrap());
    assert_eq!(wq.poll_outcome(t2), Ok(Some(WaitOutcome::Woken)));
    assert_eq!(wq.poll_outcome(t4), Ok(None));
    assert!(wq.wake_one().unwrap());
    assert_eq!(wq.poll_outcome(t3), Ok(Some(WaitOutcome::Woken)));
    assert!(wq.wake_one().unwrap());
    assert_eq!(wq.poll_outcome(t4), Ok(Some(WaitOutcome::Woken)));

    for tok in [t2, t3, t4] {
        assert_eq!(wq.consume_outcome(tok), Ok(Some(WaitOutcome::Woken)));
    }

    // 2. Generation exhaustion permanently retires slot 0 and keeps old token stale.
    let wq_ret = WaitQueue::new();
    wq_ret.force_max_generation_for_test(0);
    let t_max = wq_ret.register_waiter().unwrap();
    assert!(wq_ret.wake_one().unwrap());
    assert_eq!(wq_ret.consume_outcome(t_max), Ok(Some(WaitOutcome::Woken)));
    assert_eq!(wq_ret.slot_state_for_test(0), WaitState::Retired);
    assert_eq!(wq_ret.poll_outcome(t_max), Err(SyncError::StaleWaitToken));
    assert_eq!(
        wq_ret.consume_outcome(t_max),
        Err(SyncError::StaleWaitToken)
    );

    // Retired slot 0 is never reused: only MAX_WAITERS - 1 registrations succeed.
    let mut others: [Option<WaitToken>; MAX_WAITERS - 1] = [None; MAX_WAITERS - 1];
    for slot in &mut others {
        *slot = Some(wq_ret.register_waiter().unwrap());
    }
    assert_eq!(
        wq_ret.register_waiter(),
        Err(SyncError::WaiterCapacityExhausted)
    );
    assert_eq!(wq_ret.wake_all().unwrap(), MAX_WAITERS - 1);
    for t in others.into_iter().flatten() {
        assert_eq!(wq_ret.consume_outcome(t), Ok(Some(WaitOutcome::Woken)));
    }
    assert_eq!(wq_ret.slot_state_for_test(0), WaitState::Retired);
}

#[test]
fn sync_non_lifo_guard_destruction_preserves_rank_preemption_and_if() {
    // 1–3. TaskLock non-LIFO drop: acquire A (rank 10) then B (rank 20), drop A first, then B.
    let lock_a = TaskLock::new(LockRank::VMM, 1u32);
    let lock_b = TaskLock::new(LockRank::PMM, 2u32);
    let lock_c = TaskLock::new(LockRank::WAIT_QUEUE, 3u32);

    let ga = lock_a.try_lock().unwrap();
    let gb = lock_b.try_lock().unwrap();
    assert_eq!(preempt_count(), 2);
    assert_eq!(with_cpu_sync(|cpu| cpu.active_locks()), 2);

    // Drop outer guard `ga` first while `gb` (rank 20) remains held!
    drop(ga);
    assert!(!lock_a.is_locked());
    assert!(lock_b.is_locked());
    assert_eq!(preempt_count(), 1);
    assert_eq!(with_cpu_sync(|cpu| cpu.active_locks()), 1);

    // Rank validation remains accurate: rank 10 (`lock_a`) <= held rank 20 (`lock_b`) is rejected in Debug,
    // while higher rank 30 (`lock_c`) succeeds and drops cleanly.
    #[cfg(debug_assertions)]
    {
        assert_eq!(lock_a.try_lock().err(), Some(SyncError::RankViolation));
        assert!(!lock_a.is_locked());
        assert_eq!(preempt_count(), 1);
        assert_eq!(with_cpu_sync(|cpu| cpu.active_locks()), 1);
    }
    {
        let _gc = lock_c.try_lock().unwrap();
        assert_eq!(preempt_count(), 2);
    }
    assert_eq!(preempt_count(), 1);

    // Drop remaining inner guard `gb`.
    drop(gb);
    assert!(!lock_b.is_locked());
    assert_eq!(with_cpu_sync(|cpu| cpu.active_locks()), 0);
    assert_eq!(preempt_count(), 0);
    assert!(preemptible());

    // 4–5. IrqLock non-LIFO drop with initial IF=1: IF stays 0 until FINAL guard drops!
    let irq_a = IrqLock::new(LockRank::VMM, 10u32);
    let irq_b = IrqLock::new(LockRank::PMM, 20u32);
    set_host_if(true);
    let ia = irq_a.try_lock().unwrap();
    let ib = irq_b.try_lock().unwrap();
    assert!(!host_if_enabled());
    drop(ia);
    assert!(!irq_a.is_locked());
    assert!(irq_b.is_locked());
    assert!(
        !host_if_enabled(),
        "IF must remain disabled while inner IrqLock is still held"
    );
    drop(ib);
    assert!(!irq_b.is_locked());
    assert!(host_if_enabled());
    assert_eq!(with_cpu_sync(|cpu| cpu.active_locks()), 0);

    // 6. IrqLock non-LIFO drop with initial IF=0: IF stays 0 throughout and after final drop.
    set_host_if(false);
    let ia0 = irq_a.try_lock().unwrap();
    let ib0 = irq_b.try_lock().unwrap();
    assert!(!host_if_enabled());
    drop(ia0);
    assert!(!host_if_enabled());
    drop(ib0);
    assert!(!host_if_enabled());
    set_host_if(true);
}
