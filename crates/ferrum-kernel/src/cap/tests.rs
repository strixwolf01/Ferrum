// SPDX-License-Identifier: GPL-2.0-or-later

use std::boxed::Box;
use std::vec::Vec;

use super::*;
use crate::sync::{SyncError, check_may_block, enter_hard_irq};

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
        dom.close_handle(h, Some(&lease)),
        Ok(CloseOutcome::DeferredInProgress { remaining_refs: 1 })
    );
    // New lookup on Closing handle is rejected!
    assert_eq!(dom.lookup_lease(h), Err(CapError::ResourceClosing));

    // Releasing final lease completes deferred close and advances generation.
    assert_eq!(dom.release_lease(lease), Ok(true));
    assert_eq!(dom.lookup_lease(h), Err(CapError::StaleHandle));

    // Reference overflow (`MAX_IN_FLIGHT_REFS`) and underflow.
    let (h2, _) = dom.grant_root(&rev, res, rights, CapScope::Full).unwrap();
    let mut leases = Vec::new();
    for _ in 0..MAX_IN_FLIGHT_REFS {
        leases.push(dom.lookup_lease(h2).unwrap());
    }
    assert_eq!(dom.lookup_lease(h2), Err(CapError::CapacityExceeded));
    for l in leases {
        assert_eq!(dom.release_lease(l), Ok(false));
    }
    assert_eq!(dom.close_handle(h2, None), Ok(CloseOutcome::Closed));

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
        assert_eq!(dom.close_handle(bh, None), Ok(CloseOutcome::Closed));
    }
}

#[test]
fn cap_rights_scope_derivation_revocation_and_effect_commit_race() {
    let dom = Box::new(DomainAuthority::new(DomainId(1)));
    let rev = Box::new(RevocationAuthority::new());

    // Unsupported right for MemoryObject (RIGHT_USE is not valid for MemoryObject).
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
    let (h_root, _) = dom
        .grant_root(&rev, mem_res, root_rights, root_scope)
        .unwrap();

    // Bare handle without capability is denied (`AUTH-001`).
    let h_bare = dom.insert_unprivileged_handle(mem_res).unwrap();
    let l_bare = dom.lookup_lease(h_bare).unwrap();
    let req_read = ResourceRights::new(ResourceKind::MemoryObject, RIGHT_READ).unwrap();
    assert_eq!(
        dom.commit_effect(
            &rev,
            h_bare,
            &l_bare,
            mem_res,
            req_read,
            &root_scope,
            |_| ()
        ),
        Err(CapError::AccessDenied)
    );
    dom.release_lease(l_bare).unwrap();
    dom.close_handle(h_bare, None).unwrap();

    // Derivation broadening (extra RIGHT_CONTROL or broader scope) is rejected (`AUTH-004`).
    let broader_rights =
        ResourceRights::new(ResourceKind::MemoryObject, RIGHT_READ | RIGHT_CONTROL).unwrap();
    assert_eq!(
        dom.derive_local(&rev, h_root, broader_rights, root_scope),
        Err(CapError::AccessDenied)
    );
    assert_eq!(
        dom.derive_local(&rev, h_root, req_read, CapScope::Full),
        Err(CapError::AccessDenied)
    );

    // Valid derivation narrowing (`READ` only, subrange `[0x2000, 0x3000)`), then child derivation.
    let child_rights =
        ResourceRights::new(ResourceKind::MemoryObject, RIGHT_READ | RIGHT_DERIVE).unwrap();
    let child_scope = CapScope::Range {
        offset: 0x2000,
        len: 0x1000,
    };
    let (h_child, _) = dom
        .derive_local(&rev, h_root, child_rights, child_scope)
        .unwrap();
    let (h_grandchild, _) = dom
        .derive_local(&rev, h_child, req_read, child_scope)
        .unwrap();

    // Insufficient rights (`WRITE` on `READ`-only child) and wrong scope denied.
    let lease_child = dom.lookup_lease(h_child).unwrap();
    let req_write = ResourceRights::new(ResourceKind::MemoryObject, RIGHT_WRITE).unwrap();
    assert_eq!(
        dom.commit_effect(
            &rev,
            h_child,
            &lease_child,
            mem_res,
            req_write,
            &child_scope,
            |_| ()
        ),
        Err(CapError::AccessDenied)
    );
    assert_eq!(
        dom.commit_effect(
            &rev,
            h_child,
            &lease_child,
            mem_res,
            req_read,
            &root_scope,
            |_| ()
        ),
        Err(CapError::AccessDenied)
    );
    // Wrong resource identity denied (`AUTH-002`).
    let wrong_res = ResourceIdentity::new(ResourceKind::MemoryObject, 999, 1);
    assert_eq!(
        dom.commit_effect(
            &rev,
            h_child,
            &lease_child,
            wrong_res,
            req_read,
            &child_scope,
            |_| ()
        ),
        Err(CapError::StaleHandle)
    );

    // Effect committed BEFORE revocation linearizes stands!
    let pre_revoke = dom
        .commit_effect(
            &rev,
            h_child,
            &lease_child,
            mem_res,
            req_read,
            &child_scope,
            |r| {
                assert_eq!(check_may_block(), Err(SyncError::BlockingWhileLocked));
                r.id
            },
        )
        .unwrap();
    assert_eq!(pre_revoke, 7);

    // Revoke `h_root` -> revokes root, child, and grandchild (3 nodes)!
    assert_eq!(dom.revoke_handle(&rev, h_root), Ok(3));

    // Operation lease does NOT preserve revoked authority (`AC-01 §4`)!
    assert_eq!(
        dom.commit_effect(
            &rev,
            h_child,
            &lease_child,
            mem_res,
            req_read,
            &child_scope,
            |_| ()
        ),
        Err(CapError::Revoked)
    );
    let lease_gc = dom.lookup_lease(h_grandchild).unwrap();
    assert_eq!(
        dom.commit_effect(
            &rev,
            h_grandchild,
            &lease_gc,
            mem_res,
            req_read,
            &child_scope,
            |_| ()
        ),
        Err(CapError::Revoked)
    );
    dom.release_lease(lease_child).unwrap();
    dom.release_lease(lease_gc).unwrap();

    // Lineage metadata exhaustion fails closed without leaking partial capabilities.
    let (h_fresh, _) = dom
        .grant_root(&rev, mem_res, root_rights, CapScope::Full)
        .unwrap();
    let mut extras = Vec::new();
    while let Ok((hx, _)) = dom.derive_local(&rev, h_fresh, req_read, CapScope::Full) {
        extras.push(hx);
    }
    assert_eq!(
        dom.derive_local(&rev, h_fresh, req_read, CapScope::Full),
        Err(CapError::CapacityExceeded)
    );
    let _ = extras;
}

#[test]
fn cap_transfer_move_derive_abort_and_commit_atomicity() {
    let sender = Box::new(DomainAuthority::new(DomainId(10)));
    let receiver = Box::new(DomainAuthority::new(DomainId(20)));
    let rev = Box::new(RevocationAuthority::new());

    let chan_res = ResourceIdentity::new(ResourceKind::Channel, 100, 1);
    let full_rights = ResourceRights::new(
        ResourceKind::Channel,
        RIGHT_USE | RIGHT_READ | RIGHT_WRITE | RIGHT_TRANSFER | RIGHT_DERIVE,
    )
    .unwrap();
    let (h_send, _) = sender
        .grant_root(&rev, chan_res, full_rights, CapScope::Badge(55))
        .unwrap();

    // 1. Abort before commit leaves sender authority intact and nothing visible at receiver.
    let src_res = reserve_transfer_source(&sender, &rev, h_send, TransferMode::Move).unwrap();
    let dst_res = reserve_transfer_destination(&receiver).unwrap();
    // Receiver cannot observe authority while Reserved.
    assert_eq!(
        receiver.lookup_lease(HandleToken {
            domain_id: DomainId(20),
            slot_idx: dst_res.handle_slot_idx,
            generation: dst_res.handle_generation,
        }),
        Err(CapError::InvalidHandle)
    );
    abort_source_transfer(&sender, &rev, src_res).unwrap();
    abort_destination_transfer(&receiver, dst_res).unwrap();
    let l_check = sender.lookup_lease(h_send).unwrap();
    sender.release_lease(l_check).unwrap();

    // 2. Derive transfer: receiver gets narrowed local Handle; sender keeps original Handle.
    let narrow = ResourceRights::new(ResourceKind::Channel, RIGHT_READ).unwrap();
    let src_d = reserve_transfer_source(
        &sender,
        &rev,
        h_send,
        TransferMode::Derive {
            rights: narrow,
            scope: CapScope::Badge(55),
        },
    )
    .unwrap();
    let dst_d = reserve_transfer_destination(&receiver).unwrap();
    let h_recv_derived = commit_transfer(&sender, &receiver, &rev, src_d, dst_d).unwrap();
    assert_eq!(h_recv_derived.domain_id(), DomainId(20));
    let l_rd = receiver.lookup_lease(h_recv_derived).unwrap();
    assert_eq!(
        receiver.commit_effect(
            &rev,
            h_recv_derived,
            &l_rd,
            chan_res,
            narrow,
            &CapScope::Badge(55),
            |r| r.id
        ),
        Ok(100)
    );
    receiver.release_lease(l_rd).unwrap();

    // 3. Move transfer: after commit, receiver has one unambiguous Handle and sender cannot use `h_send`.
    let src_m = reserve_transfer_source(&sender, &rev, h_send, TransferMode::Move).unwrap();
    let dst_m = reserve_transfer_destination(&receiver).unwrap();
    let h_recv_moved = commit_transfer(&sender, &receiver, &rev, src_m, dst_m).unwrap();
    assert_eq!(sender.lookup_lease(h_send), Err(CapError::StaleHandle));
    let l_rm = receiver.lookup_lease(h_recv_moved).unwrap();
    assert_eq!(
        receiver.commit_effect(
            &rev,
            h_recv_moved,
            &l_rm,
            chan_res,
            full_rights,
            &CapScope::Badge(55),
            |r| r.id
        ),
        Ok(100)
    );
    receiver.release_lease(l_rm).unwrap();

    // 4. Hard IRQ cannot acquire DomainAuthority or RevocationAuthority TaskLocks.
    {
        let _irq = enter_hard_irq();
        assert_eq!(
            receiver.lookup_lease(h_recv_moved),
            Err(CapError::SyncViolation(SyncError::ForbiddenInHardIrq))
        );
    }
}
