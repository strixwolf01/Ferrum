// SPDX-License-Identifier: GPL-2.0-or-later

//! WP-06 sync and WP-07 capability QEMU integration harnesses.

use ferrum_kernel::diag::buffer::EVENT_STAGE;
use ferrum_kernel::pmm::KERNEL_PMM;
use ferrum_kernel::runtime::{emit_fatal_and_halt, emit_info};
use ferrum_kernel::vmm::KERNEL_VMM;

#[allow(unused_imports)]
pub fn run() {
    #[cfg(feature = "test-wp06-sync")]
    {
        use ferrum_kernel::irq::{
            interrupts_enabled, restore_interrupts, save_and_disable_interrupts,
        };
        use ferrum_kernel::pmm::PmmError;
        use ferrum_kernel::sync::{
            IrqLock, LockRank, SyncError, WaitOutcome, WaitQueue, check_may_block, enter_hard_irq,
            preempt_count, preemptible,
        };
        use ferrum_kernel::vmm::VmmError;

        let was_if_entry = save_and_disable_interrupts();
        let irq_low = IrqLock::new(LockRank::VMM, 1u32);
        let irq_high = IrqLock::new(LockRank::PMM, 2u32);

        // 1. IF=0 preservation across IrqLock.
        {
            let g = irq_low.try_lock().expect("irq_low at IF=0");
            assert!(!interrupts_enabled());
            let _ = *g;
        }
        assert!(!interrupts_enabled());

        // 2. IF=1 save/disable/restore across nested IrqLock guards.
        restore_interrupts(true);
        assert!(interrupts_enabled());
        {
            let _g1 = irq_low.try_lock().expect("irq_low at IF=1");
            assert!(!interrupts_enabled());
            {
                let _g2 = irq_high.try_lock().expect("irq_high nested");
                assert!(!interrupts_enabled());
            }
            assert!(!interrupts_enabled());
        }
        assert!(interrupts_enabled());

        // 3. VMM -> PMM rank order, blocking-while-locked check, and reverse-rank rejection.
        let vmm_pmm_ok = KERNEL_VMM
            .with_vmm(|_vmm| {
                if check_may_block() != Err(SyncError::BlockingWhileLocked) {
                    return false;
                }
                KERNEL_PMM
                    .with_allocator(|pmm| pmm.stats().free_frames > 0)
                    .unwrap_or(false)
            })
            .unwrap_or(false);
        if !vmm_pmm_ok || !preemptible() || preempt_count() != 0 {
            emit_fatal_and_halt(EVENT_STAGE, b"wp06 vmm->pmm sync failed");
        }

        #[cfg(debug_assertions)]
        {
            let rev = KERNEL_PMM.with_allocator(|_| KERNEL_VMM.with_vmm(|_| ()));
            if rev != Ok(Err(VmmError::SyncViolation(SyncError::RankViolation))) {
                emit_fatal_and_halt(EVENT_STAGE, b"wp06 reverse rank not rejected");
            }
        }

        // 4. Hard IRQ context rejects TaskLock (KERNEL_PMM) while allowing IrqLock.
        {
            let _irq_ctx = enter_hard_irq();
            if KERNEL_PMM.with_allocator(|_| ())
                != Err(PmmError::SyncViolation(SyncError::ForbiddenInHardIrq))
            {
                emit_fatal_and_halt(EVENT_STAGE, b"wp06 hard irq task lock not rejected");
            }
            if irq_low.try_lock().is_err() {
                emit_fatal_and_halt(EVENT_STAGE, b"wp06 hard irq IrqLock failed");
            }
        }

        // 5. WaitQueue Lost-Wakeup-free cycle.
        let wq = WaitQueue::new();
        let tok = wq.register_waiter().expect("register waiter");
        if !wq.wake_one().expect("wake_one")
            || wq.check_blocking_and_poll(tok) != Ok(Some(WaitOutcome::Woken))
            || wq.consume_outcome(tok) != Ok(Some(WaitOutcome::Woken))
        {
            emit_fatal_and_halt(EVENT_STAGE, b"wp06 waitqueue failed");
        }

        if !was_if_entry {
            let _ = save_and_disable_interrupts();
        }
        emit_info(b"Wp06SyncVerified");
    }

    #[cfg(feature = "test-wp07-cap")]
    {
        use ferrum_kernel::cap::{
            AckOutcome, CapError, CapScope, CommitTransferResult, DomainAuthority, DomainId,
            RIGHT_DERIVE, RIGHT_READ, RIGHT_TRANSFER, ResourceAuditEffect, ResourceIdentity,
            ResourceKind, ResourceRights, RevocationAuthority, TransferCoordinator, TransferMode,
            acknowledge_transfer, commit_transfer, reserve_transfer_destination,
            reserve_transfer_source,
        };
        use ferrum_kernel::sync::{SyncError, enter_hard_irq};

        let d1 = DomainAuthority::new(DomainId(1));
        let d2 = DomainAuthority::new(DomainId(2));
        let rev = RevocationAuthority::new();
        let coord = TransferCoordinator::new();
        let res = ResourceIdentity::new(ResourceKind::Channel, 77, 1);
        let rights = ResourceRights::new(
            ResourceKind::Channel,
            RIGHT_READ | RIGHT_DERIVE | RIGHT_TRANSFER,
        )
        .expect("channel rights");
        let read_req = ResourceRights::new(ResourceKind::Channel, RIGHT_READ).expect("read");

        let (h1, c1) = d1
            .grant_root(&rev, res, rights, CapScope::Badge(9))
            .expect("grant_root");
        let (h_child, c_child) = d1
            .derive_local(&rev, h1, c1, read_req, CapScope::Badge(9))
            .expect("derive_local");
        let lease_c = d1.lookup_lease(h_child).expect("lookup child");
        let mut probe = ResourceAuditEffect;
        if d1.commit_effect(
            &rev,
            h_child,
            c_child,
            &lease_c,
            res,
            read_req,
            &CapScope::Badge(9),
            &mut probe,
        ) != Ok(77)
        {
            emit_fatal_and_halt(EVENT_STAGE, b"wp07 pre-revoke commit failed");
        }

        // Move (h1, c1) -> d2, then revoke from d2 and verify d1 child lease fails with Revoked.
        let tx = reserve_transfer_source(&coord, &d1, &rev, h1, c1, TransferMode::Move)
            .expect("reserve src");
        reserve_transfer_destination(&coord, &d2, tx).expect("reserve dst");
        let CommitTransferResult::InstalledPendingAck {
            tx_id,
            handle: h2,
            cap: c2,
        } = commit_transfer(&coord, &d1, &d2, &rev, tx).expect("commit transfer")
        else {
            emit_fatal_and_halt(EVENT_STAGE, b"wp07 transfer not installed");
        };
        if acknowledge_transfer(&coord, tx_id) != Ok(AckOutcome::Acknowledged) {
            emit_fatal_and_halt(EVENT_STAGE, b"wp07 transfer ack failed");
        }
        if d1.lookup_lease(h1) != Err(CapError::StaleHandle) {
            emit_fatal_and_halt(EVENT_STAGE, b"wp07 moved handle still valid");
        }
        if d2.revoke_handle(&rev, h2, c2).is_err() {
            emit_fatal_and_halt(EVENT_STAGE, b"wp07 revoke failed");
        }
        if d1.commit_effect(
            &rev,
            h_child,
            c_child,
            &lease_c,
            res,
            read_req,
            &CapScope::Badge(9),
            &mut probe,
        ) != Err(CapError::Revoked)
        {
            emit_fatal_and_halt(EVENT_STAGE, b"wp07 revoked lease not rejected");
        }
        d1.release_lease(&rev, lease_c)
            .expect("release child lease");

        {
            let _irq = enter_hard_irq();
            if d2.lookup_lease(h2) != Err(CapError::SyncViolation(SyncError::ForbiddenInHardIrq)) {
                emit_fatal_and_halt(EVENT_STAGE, b"wp07 hard irq not rejected");
            }
        }
        emit_info(b"Wp07CapVerified");
    }
}
