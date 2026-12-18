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

    let lease = dom.lookup_lease(h).unwrap();
    assert_eq!(lease.resource(), res);
    assert_eq!(
        dom.close_handle(&rev, h, Some(&lease)),
        Ok(CloseOutcome::DeferredInProgress { remaining_refs: 1 })
    );
    assert_eq!(dom.lookup_lease(h), Err(CapError::ResourceClosing));

    assert_eq!(dom.release_lease(&rev, lease), Ok(true));
    assert_eq!(dom.lookup_lease(h), Err(CapError::StaleHandle));
    assert_eq!(
        rev.with_authority(|r| r.active_or_reserved_count())
            .unwrap(),
        0
    );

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

    let mut ht = Box::new(HandleTable::new(DomainId(3)));
    ht.force_max_generation_for_test(0);
    let h_max = ht.insert(res, None).unwrap();
    assert_eq!(ht.close(h_max, None).unwrap().0, CloseOutcome::Closed);
    assert_eq!(ht.slot_state_for_test(0), HandleSlotState::Retired);
    assert_eq!(ht.lookup(h_max), Err(CapError::StaleHandle));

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
    dom.with_inner(|d| d.debug_verify_invariants()).unwrap();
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

    // Bare handle + lease without CapToken denied.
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

    // Substituting another valid CapToken (`c_second`) for the same resource denied.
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

    // Derivation broadening rejected; narrowing + revocation works.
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

    // Revoke root -> revokes root, child, and grandchild; existing lease cannot preserve authority.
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
fn cap_parent_close_invalidates_descendants_epoch_atomic_and_grant_refs_checked() {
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
    let mut probe = ResourceAuditEffect;

    // 1. Child close preserves parent and siblings.
    let (h_p, c_p) = d1.grant_root(&rev, res, rights, CapScope::Full).unwrap();
    let (h_c1, _c_c1) = d1
        .derive_local(&rev, h_p, c_p, rights, CapScope::Full)
        .unwrap();
    let child_derive =
        ResourceRights::new(ResourceKind::Channel, RIGHT_READ | RIGHT_DERIVE).unwrap();
    let (h_c2, c_c2) = d1
        .derive_local(&rev, h_p, c_p, child_derive, CapScope::Full)
        .unwrap();
    assert_eq!(d1.close_handle(&rev, h_c1, None), Ok(CloseOutcome::Closed));
    let l_p = d1.lookup_lease(h_p).unwrap();
    assert_eq!(
        d1.commit_effect(
            &rev,
            h_p,
            c_p,
            &l_p,
            res,
            read_req,
            &CapScope::Full,
            &mut probe
        ),
        Ok(55)
    );
    d1.release_lease(&rev, l_p).unwrap();
    let l_c2 = d1.lookup_lease(h_c2).unwrap();
    assert_eq!(
        d1.commit_effect(
            &rev,
            h_c2,
            c_c2,
            &l_c2,
            res,
            read_req,
            &CapScope::Full,
            &mut probe
        ),
        Ok(55)
    );
    d1.release_lease(&rev, l_c2).unwrap();

    // 2. Cross-domain descendant + nested grandchild: closing parent (`h_p`) IMMEDIATELY
    //    invalidates ALL descendants (including `h_d2` in `d2` and `h_gc` in `d1`), even with live lease!
    let (h_gc, c_gc) = d1
        .derive_local(&rev, h_c2, c_c2, read_req, CapScope::Full)
        .unwrap();
    let tx = reserve_transfer_source(
        &coord,
        &d1,
        &rev,
        h_p,
        c_p,
        TransferMode::Derive {
            rights: read_req,
            scope: CapScope::Full,
        },
    )
    .unwrap();
    reserve_transfer_destination(&coord, &d2, tx).unwrap();
    let CommitTransferResult::InstalledPendingAck {
        tx_id,
        handle: h_d2,
        cap: c_d2,
    } = commit_transfer(&coord, &d1, &d2, &rev, tx).unwrap()
    else {
        panic!("expected InstalledPendingAck");
    };
    acknowledge_transfer(&coord, tx_id).unwrap();

    let l_d2 = d2.lookup_lease(h_d2).unwrap();
    let l_gc = d1.lookup_lease(h_gc).unwrap();
    assert_eq!(d1.close_handle(&rev, h_p, None), Ok(CloseOutcome::Closed));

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
    assert_eq!(
        d1.commit_effect(
            &rev,
            h_gc,
            c_gc,
            &l_gc,
            res,
            read_req,
            &CapScope::Full,
            &mut probe
        ),
        Err(CapError::Revoked)
    );
    d2.release_lease(&rev, l_d2).unwrap();
    d1.release_lease(&rev, l_gc).unwrap();
    d2.close_handle(&rev, h_d2, None).unwrap();
    d1.close_handle(&rev, h_gc, None).unwrap();
    d1.close_handle(&rev, h_c2, None).unwrap();
    assert_eq!(
        rev.with_authority(|r| r.active_or_reserved_count())
            .unwrap(),
        0
    );

    // 3. Epoch exhaustion: preflight rejects `revoke_subtree` with ZERO node state changes!
    let (h_e, c_e) = d1.grant_root(&rev, res, rights, CapScope::Full).unwrap();
    let (h_ec, c_ec) = d1
        .derive_local(&rev, h_e, c_e, read_req, CapScope::Full)
        .unwrap();
    rev.with_authority(|r| r.force_max_epoch_for_test())
        .unwrap();
    assert_eq!(
        d1.revoke_handle(&rev, h_e, c_e),
        Err(CapError::ArithmeticOverflow)
    );
    // Child remains Active and usable because epoch preflight prevented partial revocation!
    let l_ec = d1.lookup_lease(h_ec).unwrap();
    assert_eq!(
        d1.commit_effect(
            &rev,
            h_ec,
            c_ec,
            &l_ec,
            res,
            read_req,
            &CapScope::Full,
            &mut probe
        ),
        Ok(55)
    );
    d1.release_lease(&rev, l_ec).unwrap();

    // 4. `close_grant_and_prune` on `grant_refs == 0` fails closed (never `saturating_sub`)
    //    and generation exhaustion permanently retires the Lineage node.
    let r2 = Box::new(RevocationAuthority::new());
    r2.with_authority(|ri| {
        ri.force_max_generation_for_test(0);
        let n = ri.alloc_root().unwrap();
        assert_eq!(ri.grant_refs_for_test(n.idx as usize), 1);
        ri.close_grant_and_prune(n).unwrap();
        assert_eq!(ri.node_state_for_test(0), LineageState::Retired);
        assert_eq!(ri.close_grant_and_prune(n), Err(CapError::StaleHandle));
    })
    .unwrap();
    let _ = h_ec;
}

#[test]
fn cap_transfer_atomic_install_retryable_cleanup_and_ack_recovery() {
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

    // 1. Pre-commit cleanup fault injection (dst fails once, then src fails once, then succeeds).
    let tx1 =
        reserve_transfer_source(&coord, &sender, &rev, h_send, c_send, TransferMode::Move).unwrap();
    reserve_transfer_destination(&coord, &receiver, tx1).unwrap();
    coord.inject_cleanup_failures(true, true);

    assert_eq!(
        abort_transfer(&coord, &sender, Some(&receiver), &rev, tx1),
        Err(CapError::InProgress)
    );
    assert_eq!(coord.tx_state_for_test(tx1), Ok(TransferTxState::Aborting));
    assert_eq!(
        abort_transfer(&coord, &sender, Some(&receiver), &rev, tx1),
        Err(CapError::InProgress)
    );
    assert_eq!(coord.tx_state_for_test(tx1), Ok(TransferTxState::Aborting));
    // Third retry succeeds and retires tx1; sender authority is intact!
    abort_transfer(&coord, &sender, Some(&receiver), &rev, tx1).unwrap();
    assert_eq!(coord.active_tx_count_for_test(), 0);
    let l_ok = sender.lookup_lease(h_send).unwrap();
    sender.release_lease(&rev, l_ok).unwrap();

    // 2. Failure between `caps.commit_reserved` and `handles.commit_reserved` ->
    //    `caps` rolled back to `Reserved` (zero orphan Capability!), `tx` stays `Committed`,
    //    and `complete_committed_transfer` recovers `(handle, cap)` cleanly!
    let tx2 =
        reserve_transfer_source(&coord, &sender, &rev, h_send, c_send, TransferMode::Move).unwrap();
    reserve_transfer_destination(&coord, &receiver, tx2).unwrap();
    coord.inject_handle_commit_after_cap_failure_once();

    assert_eq!(
        commit_transfer(&coord, &sender, &receiver, &rev, tx2),
        Ok(CommitTransferResult::CommittedPendingInstall { tx_id: tx2 })
    );
    receiver
        .with_inner(|d| d.debug_verify_invariants())
        .unwrap();
    assert_eq!(coord.tx_state_for_test(tx2), Ok(TransferTxState::Committed));

    // Recover installation -> transitions to `InstalledPendingAcknowledgment`.
    let (h_recv, c_recv) = complete_committed_transfer(&coord, &receiver, tx2).unwrap();
    assert_eq!(
        coord.tx_state_for_test(tx2),
        Ok(TransferTxState::InstalledPendingAcknowledgment)
    );
    // Repeated recovery returns the EXACT same `(h_recv, c_recv)` without allocating new slots!
    assert_eq!(
        complete_committed_transfer(&coord, &receiver, tx2),
        Ok((h_recv, c_recv))
    );
    assert_eq!(receiver.with_inner(|d| d.handles.live_count()).unwrap(), 1);
    receiver
        .with_inner(|d| d.debug_verify_invariants())
        .unwrap();

    // Explicit acknowledgment retires `tx2`; duplicate ack returns `AlreadyAcknowledged`.
    // An acknowledged transaction is not replayable.
    assert_eq!(
        acknowledge_transfer(&coord, tx2),
        Ok(AckOutcome::Acknowledged)
    );
    assert_eq!(
        acknowledge_transfer(&coord, tx2),
        Ok(AckOutcome::AlreadyAcknowledged)
    );
    assert_eq!(
        complete_committed_transfer(&coord, &receiver, tx2),
        Err(CapError::StaleHandle)
    );
    assert_eq!(coord.active_tx_count_for_test(), 0);

    // 3. Abandoned `InstalledPendingAcknowledgment`:
    //    - `reclaim_abandoned_installed` refuses to retire while an OperationLease is active.
    //    - Once idle, it performs deliberate failure-safe cancellation of installed receiver authority,
    //      retires the record without marking it acknowledged, and leaves zero orphaned authority.
    let (h_ab, c_ab) = sender
        .grant_root(&rev, chan_res, full_rights, CapScope::Badge(77))
        .unwrap();
    let tx3 =
        reserve_transfer_source(&coord, &sender, &rev, h_ab, c_ab, TransferMode::Move).unwrap();
    reserve_transfer_destination(&coord, &receiver, tx3).unwrap();
    let CommitTransferResult::InstalledPendingAck {
        tx_id: tx3_id,
        handle: h_r3,
        cap: c_r3,
    } = commit_transfer(&coord, &sender, &receiver, &rev, tx3).unwrap()
    else {
        panic!("expected InstalledPendingAck");
    };

    // Receiver holds an active lease -> cancellation returns InProgress and preserves tx3_id.
    let l_r3 = receiver.lookup_lease(h_r3).unwrap();
    assert_eq!(
        reclaim_abandoned_installed(&coord, &receiver, &rev, tx3_id),
        Err(CapError::InProgress)
    );
    assert_eq!(
        coord.tx_state_for_test(tx3_id),
        Ok(TransferTxState::InstalledPendingAcknowledgment)
    );
    // Exact token recovery still works while unacknowledged.
    assert_eq!(
        complete_committed_transfer(&coord, &receiver, tx3_id),
        Ok((h_r3, c_r3))
    );

    // Hard IRQ rejected.
    {
        let _irq = enter_hard_irq();
        assert_eq!(
            receiver.lookup_lease(h_r3),
            Err(CapError::SyncViolation(SyncError::ForbiddenInHardIrq))
        );
    }

    // Release lease, then deliberately cancel the abandoned transfer.
    receiver.release_lease(&rev, l_r3).unwrap();
    reclaim_abandoned_installed(&coord, &receiver, &rev, tx3_id).unwrap();
    assert_eq!(coord.active_tx_count_for_test(), 0);
    // Abandoned cancellation is NOT acknowledgment: subsequent ack fails as StaleHandle.
    assert_eq!(
        acknowledge_transfer(&coord, tx3_id),
        Err(CapError::StaleHandle)
    );
    // Installed receiver authority is closed/revoked; no orphan remains.
    assert_eq!(receiver.lookup_lease(h_r3), Err(CapError::StaleHandle));
    receiver
        .with_inner(|d| d.debug_verify_invariants())
        .unwrap();

    receiver.close_handle(&rev, h_recv, None).unwrap();
    assert_eq!(
        rev.with_authority(|r| r.active_or_reserved_count())
            .unwrap(),
        0
    );
}

#[test]
fn cap_closure_and_lease_release_are_failure_atomic_across_revocation_faults() {
    let rev = Box::new(RevocationAuthority::new());
    let dom = Box::new(DomainAuthority::new(DomainId(20)));
    let dom_child = Box::new(DomainAuthority::new(DomainId(21)));
    let coord = Box::new(TransferCoordinator::new());

    let res = ResourceIdentity {
        kind: ResourceKind::Channel,
        id: 707,
        generation: 1,
    };
    let rights = ResourceRights::new(
        ResourceKind::Channel,
        RIGHT_USE | RIGHT_READ | RIGHT_DERIVE | RIGHT_TRANSFER,
    )
    .unwrap();

    // 1. Immediate close with Revocation lock unavailable -> Handle, Cap, and Lineage remain intact & retryable.
    let (h1, c1) = dom.grant_root(&rev, res, rights, CapScope::Full).unwrap();
    rev.with_authority(|_| {
        assert_eq!(
            dom.close_handle(&rev, h1, None),
            Err(CapError::SyncViolation(SyncError::RankViolation))
        );
    })
    .unwrap();
    let l1 = dom.lookup_lease(h1).unwrap();
    let mut probe = ResourceAuditEffect;
    assert_eq!(
        dom.commit_effect(&rev, h1, c1, &l1, res, rights, &CapScope::Full, &mut probe),
        Ok(707)
    );

    // 2. Deferred close + final lease release with Revocation lock unavailable -> Lease, Closing Handle, Cap, and Lineage remain intact & retryable.
    assert_eq!(
        dom.close_handle(&rev, h1, None),
        Ok(CloseOutcome::DeferredInProgress { remaining_refs: 1 })
    );
    let l1_retry = rev
        .with_authority(|_| match dom.release_lease(&rev, l1) {
            Err((CapError::SyncViolation(SyncError::RankViolation), returned_lease)) => {
                returned_lease
            }
            other => panic!("expected RankViolation with returned lease, got {other:?}"),
        })
        .unwrap();
    // Returned lease preserves exact identity and ref count unchanged; retry succeeds!
    assert_eq!(l1_retry.slot_idx, h1.slot_idx);
    assert_eq!(l1_retry.generation, h1.generation);
    assert_eq!(dom.release_lease(&rev, l1_retry), Ok(true));
    assert_eq!(dom.lookup_lease(h1), Err(CapError::StaleHandle));
    assert_eq!(rev.with_authority(|r| r.active_or_reserved_count()), Ok(0));

    // 3. Epoch overflow during immediate AND deferred close on parent grant -> Handle, Cap, and Lineage remain Live/Active;
    //    child closure preserves parent and siblings.
    let rev_max = Box::new(RevocationAuthority::new());
    let (h_p, c_p) = dom
        .grant_root(&rev_max, res, rights, CapScope::Full)
        .unwrap();
    let (h_c1, _c_c1) = dom
        .derive_local(&rev_max, h_p, c_p, rights, CapScope::Full)
        .unwrap();
    rev_max
        .with_authority(|r| r.force_max_epoch_for_test())
        .unwrap();
    assert_eq!(
        dom.close_handle(&rev_max, h_p, None),
        Err(CapError::ArithmeticOverflow)
    );
    let l_p = dom.lookup_lease(h_p).unwrap();
    assert_eq!(
        dom.commit_effect(
            &rev_max,
            h_p,
            c_p,
            &l_p,
            res,
            rights,
            &CapScope::Full,
            &mut probe
        ),
        Ok(707)
    );

    // 4. Epoch overflow during deferred close -> Handle stays `Live` (not `Closing`) and Lease remains intact.
    assert_eq!(
        dom.close_handle(&rev_max, h_p, None),
        Err(CapError::ArithmeticOverflow)
    );
    assert_eq!(
        dom.with_inner(|d| d.handles.slot_ref(h_p.slot_idx as usize).state),
        Ok(HandleSlotState::Live)
    );
    assert_eq!(
        dom.with_inner(|d| d.handles.slot_ref(h_p.slot_idx as usize).in_flight_refs),
        Ok(1)
    );
    // Child close (no children under h_c1) succeeds without needing epoch increment and preserves parent.
    assert_eq!(
        dom.close_handle(&rev_max, h_c1, None),
        Ok(CloseOutcome::Closed)
    );
    // With child pruned, parent no longer has children so deferred close + final lease release succeed!
    assert_eq!(
        dom.close_handle(&rev_max, h_p, None),
        Ok(CloseOutcome::DeferredInProgress { remaining_refs: 1 })
    );
    assert_eq!(dom.release_lease(&rev_max, l_p), Ok(true));
    assert_eq!(
        rev_max.with_authority(|r| r.active_or_reserved_count()),
        Ok(0)
    );

    // 5. Cross-domain parent deferred close revokes descendant IMMEDIATELY (before final Lease release)
    //    and advances `revocation_epoch` only ONCE across deferred close + final Lease release.
    let (h_root, c_root) = dom.grant_root(&rev, res, rights, CapScope::Full).unwrap();
    let tx = reserve_transfer_source(
        &coord,
        &dom,
        &rev,
        h_root,
        c_root,
        TransferMode::Derive {
            rights,
            scope: CapScope::Full,
        },
    )
    .unwrap();
    reserve_transfer_destination(&coord, &dom_child, tx).unwrap();
    let CommitTransferResult::InstalledPendingAck {
        tx_id,
        handle: h_remote,
        cap: c_remote,
    } = commit_transfer(&coord, &dom, &dom_child, &rev, tx).unwrap()
    else {
        panic!("expected InstalledPendingAck");
    };
    acknowledge_transfer(&coord, tx_id).unwrap();

    let l_root = dom.lookup_lease(h_root).unwrap();
    let l_remote = dom_child.lookup_lease(h_remote).unwrap();
    let epoch_before = rev
        .with_authority(|r| r.revocation_epoch_for_test())
        .unwrap();

    // Revocation lock contention during deferred close leaves parent Live and retryable.
    rev.with_authority(|_| {
        assert_eq!(
            dom.close_handle(&rev, h_root, None),
            Err(CapError::SyncViolation(SyncError::RankViolation))
        );
    })
    .unwrap();
    assert_eq!(
        dom.with_inner(|d| d.handles.slot_ref(h_root.slot_idx as usize).state),
        Ok(HandleSlotState::Live)
    );

    // Deferred close succeeds: parent is `Closing`, descendant in `dom_child` is ALREADY Revoked!
    assert_eq!(
        dom.close_handle(&rev, h_root, None),
        Ok(CloseOutcome::DeferredInProgress { remaining_refs: 1 })
    );
    let epoch_after_defer = rev
        .with_authority(|r| r.revocation_epoch_for_test())
        .unwrap();
    assert_eq!(epoch_after_defer, epoch_before + 1);

    // In-flight lease on parent cannot authorize an effect after deferred close.
    assert_eq!(
        dom.commit_effect(
            &rev,
            h_root,
            c_root,
            &l_root,
            res,
            rights,
            &CapScope::Full,
            &mut probe
        ),
        Err(CapError::ResourceClosing)
    );
    // Remote descendant is unusable immediately, BEFORE parent's final lease is released!
    assert_eq!(
        dom_child.commit_effect(
            &rev,
            h_remote,
            c_remote,
            &l_remote,
            res,
            rights,
            &CapScope::Full,
            &mut probe
        ),
        Err(CapError::Revoked)
    );

    // Final lease release on parent completes cleanup without advancing `revocation_epoch` again.
    let stale_lease_copy = OperationLease {
        domain_id: l_root.domain_id,
        slot_idx: l_root.slot_idx,
        generation: l_root.generation,
        resource: l_root.resource,
    };
    assert_eq!(dom.release_lease(&rev, l_root), Ok(true));
    assert_eq!(
        rev.with_authority(|r| r.revocation_epoch_for_test()),
        Ok(epoch_after_defer)
    );
    // Duplicate release is rejected with `StaleHandle`.
    assert!(matches!(
        dom.release_lease(&rev, stale_lease_copy),
        Err((CapError::StaleHandle, _))
    ));

    dom_child.release_lease(&rev, l_remote).unwrap();
    dom_child.close_handle(&rev, h_remote, None).unwrap();
    assert_eq!(rev.with_authority(|r| r.active_or_reserved_count()), Ok(0));
}

#[test]
fn cap_rollback_failure_quarantines_and_activate_reserved_overflow_is_atomic() {
    let rev = Box::new(RevocationAuthority::new());
    let sender = Box::new(DomainAuthority::new(DomainId(30)));
    let receiver = Box::new(DomainAuthority::new(DomainId(31)));
    let coord = Box::new(TransferCoordinator::new());

    let res = ResourceIdentity {
        kind: ResourceKind::Channel,
        id: 808,
        generation: 2,
    };
    let rights = ResourceRights::new(
        ResourceKind::Channel,
        RIGHT_USE | RIGHT_READ | RIGHT_DERIVE | RIGHT_TRANSFER,
    )
    .unwrap();

    // 1. Rollback failure during `commit_transfer` transitions tx to `Quarantined`.
    let (h_s, c_s) = sender
        .grant_root(&rev, res, rights, CapScope::Full)
        .unwrap();
    let tx = reserve_transfer_source(&coord, &sender, &rev, h_s, c_s, TransferMode::Move).unwrap();
    reserve_transfer_destination(&coord, &receiver, tx).unwrap();
    coord.inject_handle_commit_after_cap_failure_once();
    coord.inject_rollback_failure_once();

    assert_eq!(
        commit_transfer(&coord, &sender, &receiver, &rev, tx),
        Err(CapError::ResourceQuarantined)
    );
    assert_eq!(
        coord.tx_state_for_test(tx),
        Ok(TransferTxState::Quarantined)
    );
    // Retrying `complete_committed_transfer` or `abort_transfer` cannot proceed or duplicate authority.
    assert_eq!(
        complete_committed_transfer(&coord, &receiver, tx),
        Err(CapError::ResourceQuarantined)
    );
    assert_eq!(
        abort_transfer(&coord, &sender, Some(&receiver), &rev, tx),
        Err(CapError::ResourceQuarantined)
    );

    // Bounded inspection exposes exact quarantined slot identities.
    let info = inspect_quarantined_transfer(&coord, tx).unwrap();
    assert_eq!(info.tx_id, tx);
    assert_eq!(info.receiver_domain, DomainId(31));
    assert_eq!(receiver.with_inner(|d| d.handles.live_count()), Ok(0));

    // Revocation lock contention during `recover_quarantined_transfer` leaves receiver
    // CapSlot (`Active`), HandleSlot (`Reserved`), and `Quarantined` tx completely intact!
    rev.with_authority(|_| {
        assert_eq!(
            recover_quarantined_transfer(&coord, &receiver, &rev, tx),
            Err(CapError::SyncViolation(SyncError::RankViolation))
        );
    })
    .unwrap();
    assert_eq!(
        coord.tx_state_for_test(tx),
        Ok(TransferTxState::Quarantined)
    );
    assert_eq!(
        receiver.with_inner(|d| d.handles.slot_ref(info.dst_handle_slot as usize).state),
        Ok(HandleSlotState::Reserved)
    );
    assert_eq!(
        receiver.with_inner(|d| d.caps.slots_iter()[info.dst_cap_slot as usize].state),
        Ok(CapSlotState::Active)
    );

    // Explicit quarantined recovery cleans up Lineage FIRST, then orphan CapSlot and Reserved HandleSlot.
    recover_quarantined_transfer(&coord, &receiver, &rev, tx).unwrap();
    assert_eq!(coord.active_tx_count_for_test(), 0);
    assert_eq!(rev.with_authority(|r| r.active_or_reserved_count()), Ok(0));
    receiver
        .with_inner(|d| d.debug_verify_invariants())
        .unwrap();

    // 2. `activate_reserved` checked `grant_refs` overflow leaves node `Reserved` (not `Active`).
    rev.with_authority(|r| {
        let root = r.alloc_root().unwrap();
        let child = r.alloc_child(root, LineageState::Reserved).unwrap();
        r.force_max_grant_refs_for_test(child.idx as usize);
        assert_eq!(
            r.activate_reserved(child),
            Err(CapError::ArithmeticOverflow)
        );
        assert_eq!(
            r.node_state_for_test(child.idx as usize),
            LineageState::Reserved
        );
        assert_eq!(r.grant_refs_for_test(child.idx as usize), u16::MAX);
    })
    .unwrap();
}
