// SPDX-License-Identifier: GPL-2.0-or-later

use std::boxed::Box;
use std::vec::Vec;

use super::*;
use crate::sync::{SyncError, enter_hard_irq};

#[test]
fn cap_handle_lookup_close_self_close_refs_and_generation_retirement() {
    let dom = Box::new(DomainAuthority::new(DomainId(1)));
    let other_dom = Box::new(DomainAuthority::new(DomainId(2)));
    let rev = Box::new(RevocationAuthority::new());

    let res = ResourceIdentity::new(ResourceKind::MemoryObject, 42, 1);
    let rights = ResourceRights::new(ResourceKind::MemoryObject, RIGHT_READ | RIGHT_WRITE).unwrap();
    let (h, _) = dom.grant_root(&rev, res, rights, CapScope::Full).unwrap();

    // Wrong domain, invalid slot, stale generation.
    assert_eq!(other_dom.lookup_lease(h), Err(CapError::WrongDomain));
    let bad_slot = HandleToken {
        domain_id: DomainId(1),
        slot_idx: MAX_HANDLES_PER_DOMAIN as u16,
        generation: 1,
    };
    assert_eq!(dom.lookup_lease(bad_slot), Err(CapError::InvalidHandle));
    let stale = HandleToken {
        domain_id: DomainId(1),
        slot_idx: h.slot_idx,
        generation: 99,
    };
    assert_eq!(dom.lookup_lease(stale), Err(CapError::StaleHandle));

    // Valid lookup acquires lease; Close blocks new lookups and returns DeferredInProgress;
    // Self-close does NOT deadlock.
    let lease = dom.lookup_lease(h).unwrap();
    assert_eq!(lease.resource(), res);
    assert_eq!(
        dom.close_handle(&rev, h, Some(&lease)),
        Ok(CloseOutcome::DeferredInProgress { remaining_refs: 1 })
    );
    assert_eq!(dom.lookup_lease(h), Err(CapError::ResourceClosing));

    // Releasing final lease completes deferred close, advances generation, and prunes lineage.
    assert_eq!(dom.release_lease(&rev, lease), Ok(true));
    assert_eq!(dom.lookup_lease(h), Err(CapError::StaleHandle));
    assert_eq!(
        rev.with_authority(|r| r.active_or_reserved_count())
            .unwrap(),
        0
    );

    // Reference overflow (`MAX_IN_FLIGHT_REFS`) and normal close.
    let (h2, _) = dom.grant_root(&rev, res, rights, CapScope::Full).unwrap();
    let mut leases = Vec::new();
    for _ in 0..MAX_IN_FLIGHT_REFS {
        leases.push(dom.lookup_lease(h2).unwrap());
    }
    assert_eq!(dom.lookup_lease(h2), Err(CapError::CapacityExceeded));
    for l in leases {
        assert_eq!(dom.release_lease(&rev, l), Ok(false));
    }
    assert_eq!(dom.close_handle(&rev, h2, None), Ok(CloseOutcome::Closed));

    // Generation exhaustion permanently retires handle slot.
    let mut ht = Box::new(HandleTable::new(DomainId(3)));
    ht.force_max_generation_for_test(0);
    let h_max = ht.insert(res, None).unwrap();
    assert_eq!(ht.close(h_max, None).unwrap().0, CloseOutcome::Closed);
    assert_eq!(ht.slot_state_for_test(0), HandleSlotState::Retired);
    assert_eq!(ht.lookup(h_max), Err(CapError::StaleHandle));

    // Capacity exhaustion (`MAX_HANDLES_PER_DOMAIN`).
    let mut bare_handles = Vec::new();
    for i in 0..MAX_HANDLES_PER_DOMAIN {
        bare_handles.push(
            dom.insert_unprivileged_handle(ResourceIdentity::new(
                ResourceKind::Waitable,
                i as u64,
                1,
            ))
            .unwrap(),
        );
    }
    assert_eq!(
        dom.insert_unprivileged_handle(res),
        Err(CapError::CapacityExceeded)
    );
    for bh in bare_handles {
        assert_eq!(dom.close_handle(&rev, bh, None), Ok(CloseOutcome::Closed));
    }
    dom.with_inner(|d| d.handles.debug_verify_invariants())
        .unwrap();
}

#[test]
fn cap_explicit_token_separation_substitution_revocation_and_effect_commit() {
    let dom = Box::new(DomainAuthority::new(DomainId(1)));
    let other_dom = Box::new(DomainAuthority::new(DomainId(2)));
    let rev = Box::new(RevocationAuthority::new());

    assert_eq!(
        ResourceRights::new(ResourceKind::MemoryObject, RIGHT_USE),
        Err(CapError::UnsupportedRight)
    );

    let mem_res = ResourceIdentity::new(ResourceKind::MemoryObject, 7, 1);
    let root_rights = ResourceRights::new(
        ResourceKind::MemoryObject,
        RIGHT_READ | RIGHT_WRITE | RIGHT_DERIVE | RIGHT_TRANSFER,
    )
    .unwrap();
    let root_scope = CapScope::Range {
        offset: 0x1000,
        len: 0x4000,
    };
    let (h_root, c_root) = dom
        .grant_root(&rev, mem_res, root_rights, root_scope)
        .unwrap();
    let (h_second, c_second) = dom
        .grant_root(&rev, mem_res, root_rights, root_scope)
        .unwrap();
    let (_h_other_dom, c_other_dom) = other_dom
        .grant_root(&rev, mem_res, root_rights, root_scope)
        .unwrap();

    // 1. Bare handle + lease WITHOUT capability is denied (`AUTH-001`).
    let h_bare = dom.insert_unprivileged_handle(mem_res).unwrap();
    let l_bare = dom.lookup_lease(h_bare).unwrap();
    let req_read = ResourceRights::new(ResourceKind::MemoryObject, RIGHT_READ).unwrap();
    let mut probe = ResourceAuditEffect;
    assert_eq!(
        dom.commit_effect(
            &rev,
            h_bare,
            c_root,
            &l_bare,
            mem_res,
            req_read,
            &root_scope,
            &mut probe
        ),
        Err(CapError::AccessDenied)
    );
    dom.release_lease(&rev, l_bare).unwrap();
    dom.close_handle(&rev, h_bare, None).unwrap();

    // 2. Substituting another valid CapToken (`c_second`) for the SAME resource is denied!
    let l_root = dom.lookup_lease(h_root).unwrap();
    assert_eq!(
        dom.commit_effect(
            &rev,
            h_root,
            c_second,
            &l_root,
            mem_res,
            req_read,
            &root_scope,
            &mut probe
        ),
        Err(CapError::AccessDenied)
    );
    // Wrong-domain CapToken and stale CapToken rejected.
    assert_eq!(
        dom.commit_effect(
            &rev,
            h_root,
            c_other_dom,
            &l_root,
            mem_res,
            req_read,
            &root_scope,
            &mut probe
        ),
        Err(CapError::WrongDomain)
    );
    let stale_cap = CapToken {
        domain_id: DomainId(1),
        slot_idx: c_root.slot_idx,
        generation: 999,
    };
    assert_eq!(
        dom.commit_effect(
            &rev,
            h_root,
            stale_cap,
            &l_root,
            mem_res,
            req_read,
            &root_scope,
            &mut probe
        ),
        Err(CapError::AccessDenied)
    );

    // Correct (Handle + CapToken + Lease) succeeds!
    assert_eq!(
        dom.commit_effect(
            &rev,
            h_root,
            c_root,
            &l_root,
            mem_res,
            req_read,
            &root_scope,
            &mut probe
        ),
        Ok(7)
    );
    dom.release_lease(&rev, l_root).unwrap();

    // 3. Derivation broadening rejected; narrowing + revocation works.
    let broader_rights =
        ResourceRights::new(ResourceKind::MemoryObject, RIGHT_READ | RIGHT_CONTROL).unwrap();
    assert_eq!(
        dom.derive_local(&rev, h_root, c_root, broader_rights, root_scope),
        Err(CapError::AccessDenied)
    );
    assert_eq!(
        dom.derive_local(&rev, h_root, c_root, req_read, CapScope::Full),
        Err(CapError::AccessDenied)
    );

    let child_rights =
        ResourceRights::new(ResourceKind::MemoryObject, RIGHT_READ | RIGHT_DERIVE).unwrap();
    let child_scope = CapScope::Range {
        offset: 0x2000,
        len: 0x1000,
    };
    let (h_child, c_child) = dom
        .derive_local(&rev, h_root, c_root, child_rights, child_scope)
        .unwrap();
    let (h_grandchild, c_grandchild) = dom
        .derive_local(&rev, h_child, c_child, req_read, child_scope)
        .unwrap();

    let lease_child = dom.lookup_lease(h_child).unwrap();
    assert_eq!(
        dom.commit_effect(
            &rev,
            h_child,
            c_child,
            &lease_child,
            mem_res,
            req_read,
            &child_scope,
            &mut probe
        ),
        Ok(7)
    );

    // Revoke root -> revokes root, child, and grandchild; existing lease cannot preserve authority!
    assert_eq!(dom.revoke_handle(&rev, h_root, c_root), Ok(3));
    assert_eq!(
        dom.commit_effect(
            &rev,
            h_child,
            c_child,
            &lease_child,
            mem_res,
            req_read,
            &child_scope,
            &mut probe
        ),
        Err(CapError::Revoked)
    );
    let lease_gc = dom.lookup_lease(h_grandchild).unwrap();
    assert_eq!(
        dom.commit_effect(
            &rev,
            h_grandchild,
            c_grandchild,
            &lease_gc,
            mem_res,
            req_read,
            &child_scope,
            &mut probe
        ),
        Err(CapError::Revoked)
    );
    dom.release_lease(&rev, lease_child).unwrap();
    dom.release_lease(&rev, lease_gc).unwrap();
    let _ = (h_second, c_second);
}

#[test]
fn cap_lineage_lifecycle_pruning_cross_domain_revocation_and_exhaustion() {
    let d1 = Box::new(DomainAuthority::new(DomainId(1)));
    let d2 = Box::new(DomainAuthority::new(DomainId(2)));
    let rev = Box::new(RevocationAuthority::new());
    let coord = Box::new(TransferCoordinator::new());

    let res = ResourceIdentity::new(ResourceKind::Channel, 55, 1);
    let rights = ResourceRights::new(
        ResourceKind::Channel,
        RIGHT_USE | RIGHT_READ | RIGHT_DERIVE | RIGHT_TRANSFER,
    )
    .unwrap();
    let read_req = ResourceRights::new(ResourceKind::Channel, RIGHT_READ).unwrap();

    // 1. Parent close while child exists: child remains live & usable; closing child prunes BOTH!
    let (h_p, c_p) = d1.grant_root(&rev, res, rights, CapScope::Full).unwrap();
    let (h_c, c_c) = d1
        .derive_local(&rev, h_p, c_p, read_req, CapScope::Full)
        .unwrap();
    assert_eq!(
        rev.with_authority(|r| r.active_or_reserved_count())
            .unwrap(),
        2
    );
    assert_eq!(d1.close_handle(&rev, h_p, None), Ok(CloseOutcome::Closed));
    // Parent node is retained while child is live (`active == 2`), child still works!
    let lc = d1.lookup_lease(h_c).unwrap();
    let mut probe = ResourceAuditEffect;
    assert_eq!(
        d1.commit_effect(
            &rev,
            h_c,
            c_c,
            &lc,
            res,
            read_req,
            &CapScope::Full,
            &mut probe
        ),
        Ok(55)
    );
    d1.release_lease(&rev, lc).unwrap();
    // Closing child prunes child AND unreferenced parent -> 0 lineage nodes leaked!
    assert_eq!(d1.close_handle(&rev, h_c, None), Ok(CloseOutcome::Closed));
    assert_eq!(
        rev.with_authority(|r| r.active_or_reserved_count())
            .unwrap(),
        0
    );

    // 2. Repeated grant/derive/close cycles do not leak lineage capacity.
    for _ in 0..200 {
        let (hp, cp) = d1.grant_root(&rev, res, rights, CapScope::Full).unwrap();
        let (hc, _cc) = d1
            .derive_local(&rev, hp, cp, read_req, CapScope::Full)
            .unwrap();
        d1.close_handle(&rev, hc, None).unwrap();
        d1.close_handle(&rev, hp, None).unwrap();
    }
    assert_eq!(
        rev.with_authority(|r| r.active_or_reserved_count())
            .unwrap(),
        0
    );

    // 3. Cross-domain parent revocation invalidates derived child in d2.
    let (hp2, cp2) = d1.grant_root(&rev, res, rights, CapScope::Full).unwrap();
    let tx = reserve_transfer_source(
        &coord,
        &d1,
        &rev,
        hp2,
        cp2,
        TransferMode::Derive {
            rights: read_req,
            scope: CapScope::Full,
        },
    )
    .unwrap();
    reserve_transfer_destination(&coord, &d2, tx).unwrap();
    let CommitTransferResult::Installed {
        handle: h_d2,
        cap: c_d2,
    } = commit_transfer(&coord, &d1, &d2, &rev, tx).unwrap()
    else {
        panic!("expected Installed");
    };
    assert_eq!(d1.revoke_handle(&rev, hp2, cp2), Ok(2));
    let l_d2 = d2.lookup_lease(h_d2).unwrap();
    assert_eq!(
        d2.commit_effect(
            &rev,
            h_d2,
            c_d2,
            &l_d2,
            res,
            read_req,
            &CapScope::Full,
            &mut probe
        ),
        Err(CapError::Revoked)
    );
    d2.release_lease(&rev, l_d2).unwrap();
    d2.close_handle(&rev, h_d2, None).unwrap();
    d1.close_handle(&rev, hp2, None).unwrap();
    assert_eq!(
        rev.with_authority(|r| r.active_or_reserved_count())
            .unwrap(),
        0
    );

    // 4. Lineage generation exhaustion permanently retires node; stale LineageNodeRef rejected.
    rev.with_authority(|r| {
        r.force_max_generation_for_test(0);
        let n = r.alloc_root().unwrap();
        r.release_grant_and_prune(n).unwrap();
        assert_eq!(r.node_state_for_test(0), LineageState::Retired);
        assert_eq!(r.validate_active(n), Err(CapError::StaleHandle));
    })
    .unwrap();
}

#[test]
fn cap_transfer_failure_atomicity_and_post_commit_recovery() {
    let sender = Box::new(DomainAuthority::new(DomainId(10)));
    let receiver = Box::new(DomainAuthority::new(DomainId(20)));
    let rev = Box::new(RevocationAuthority::new());
    let coord = Box::new(TransferCoordinator::new());

    let chan_res = ResourceIdentity::new(ResourceKind::Channel, 100, 1);
    let full_rights = ResourceRights::new(
        ResourceKind::Channel,
        RIGHT_USE | RIGHT_READ | RIGHT_WRITE | RIGHT_TRANSFER | RIGHT_DERIVE,
    )
    .unwrap();
    let (h_send, c_send) = sender
        .grant_root(&rev, chan_res, full_rights, CapScope::Badge(55))
        .unwrap();

    // 1. Pre-commit receiver lock unavailable -> fails cleanly, sender intact!
    let tx1 =
        reserve_transfer_source(&coord, &sender, &rev, h_send, c_send, TransferMode::Move).unwrap();
    reserve_transfer_destination(&coord, &receiver, tx1).unwrap();
    let lock_err = receiver
        .with_inner(|_| commit_transfer(&coord, &sender, &receiver, &rev, tx1))
        .unwrap();
    assert!(matches!(
        lock_err,
        Err(CapError::SyncViolation(
            SyncError::RankViolation | SyncError::BusyOrRecursive
        ))
    ));
    // Abort tx1 -> sender authority restored intact, receiver has 0 live handles.
    abort_transfer(&coord, &sender, Some(&receiver), &rev, tx1).unwrap();
    assert_eq!(
        abort_transfer(&coord, &sender, Some(&receiver), &rev, tx1),
        Err(CapError::StaleHandle)
    );
    assert_eq!(sender.with_inner(|d| d.handles.live_count()).unwrap(), 1);
    assert_eq!(receiver.with_inner(|d| d.handles.live_count()).unwrap(), 0);
    let l_ok = sender.lookup_lease(h_send).unwrap();
    sender.release_lease(&rev, l_ok).unwrap();

    // 2. Source revocation during pending transfer -> pre-commit failure, zero leaked/duplicated authority.
    let (h_rev, c_rev) = sender
        .grant_root(&rev, chan_res, full_rights, CapScope::Badge(56))
        .unwrap();
    let tx2 =
        reserve_transfer_source(&coord, &sender, &rev, h_rev, c_rev, TransferMode::Move).unwrap();
    reserve_transfer_destination(&coord, &receiver, tx2).unwrap();
    // Revoke before commit!
    assert_eq!(sender.revoke_handle(&rev, h_rev, c_rev), Ok(1));
    assert_eq!(
        commit_transfer(&coord, &sender, &receiver, &rev, tx2),
        Err(CapError::Revoked)
    );
    assert_eq!(coord.active_tx_count_for_test(), 0);
    assert_eq!(receiver.with_inner(|d| d.handles.live_count()).unwrap(), 0);
    sender.close_handle(&rev, h_rev, None).unwrap();

    // 3. Failure immediately AFTER irreversible commit point (`CommittedPendingInstall`) ->
    //    abort rejected (`TransferCommitted`), duplicate commit rejected (`TransferCommitted`),
    //    and `complete_committed_transfer` recovers `(handle, cap)` cleanly!
    let tx3 =
        reserve_transfer_source(&coord, &sender, &rev, h_send, c_send, TransferMode::Move).unwrap();
    reserve_transfer_destination(&coord, &receiver, tx3).unwrap();
    coord.inject_post_commit_install_failure_once();

    let res3 = commit_transfer(&coord, &sender, &receiver, &rev, tx3).unwrap();
    assert_eq!(
        res3,
        CommitTransferResult::CommittedPendingInstall { tx_id: tx3 }
    );
    assert_eq!(coord.tx_state_for_test(tx3), Ok(TransferTxState::Committed));
    // Sender authority is gone and cannot be restored by abort or duplicated by second commit!
    assert_eq!(sender.lookup_lease(h_send), Err(CapError::StaleHandle));
    assert_eq!(sender.with_inner(|d| d.handles.live_count()).unwrap(), 0);
    assert_eq!(
        abort_transfer(&coord, &sender, Some(&receiver), &rev, tx3),
        Err(CapError::TransferCommitted)
    );
    assert_eq!(
        commit_transfer(&coord, &sender, &receiver, &rev, tx3),
        Err(CapError::TransferCommitted)
    );

    // Recover installation idempotently!
    let (h_recv, c_recv) = complete_committed_transfer(&coord, &receiver, tx3).unwrap();
    assert_eq!(coord.active_tx_count_for_test(), 0);
    assert_eq!(receiver.with_inner(|d| d.handles.live_count()).unwrap(), 1);
    sender
        .with_inner(|d| d.handles.debug_verify_invariants())
        .unwrap();
    receiver
        .with_inner(|d| d.handles.debug_verify_invariants())
        .unwrap();

    let l_r = receiver.lookup_lease(h_recv).unwrap();
    let mut probe = ResourceAuditEffect;
    assert_eq!(
        receiver.commit_effect(
            &rev,
            h_recv,
            c_recv,
            &l_r,
            chan_res,
            full_rights,
            &CapScope::Badge(55),
            &mut probe
        ),
        Ok(100)
    );
    receiver.release_lease(&rev, l_r).unwrap();

    // 4. Hard IRQ cannot acquire DomainAuthority or TransferCoordinator.
    {
        let _irq = enter_hard_irq();
        assert_eq!(
            receiver.lookup_lease(h_recv),
            Err(CapError::SyncViolation(SyncError::ForbiddenInHardIrq))
        );
    }
    receiver.close_handle(&rev, h_recv, None).unwrap();
    assert_eq!(
        rev.with_authority(|r| r.active_or_reserved_count())
            .unwrap(),
        0
    );
}
