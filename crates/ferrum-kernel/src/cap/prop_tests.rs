// SPDX-License-Identifier: GPL-2.0-or-later

//! Deterministic host property-based state-machine tests for Capability authority,
//! lineage revocation, generation retirement, and transfer fault-injection (`WP-14`).
//!
//! Zero external dependencies; reproducible via `FERRUM_PROP_SEED=<u64>`.

use std::vec::Vec;

use crate::cap::{
    CapScope, HandleToken, RIGHT_CONTROL, RIGHT_DERIVE, RIGHT_READ, RIGHT_TRANSFER, RIGHT_USE,
    RIGHT_WRITE, ResourceAuditEffect, ResourceIdentity, ResourceKind, ResourceRights,
    RevocationAuthority, TransferCoordinator, TransferMode, abort_transfer, commit_transfer,
    reserve_transfer_destination, reserve_transfer_source,
};
use crate::domain::{DomainError, DomainKind, DomainManager, ManagedDomainId};

struct SplitMix64(u64);
impl SplitMix64 {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn pick(&mut self, bound: usize) -> usize {
        (self.next() as usize) % bound
    }
}

#[derive(Clone, Copy)]
struct LiveEntry {
    dom: ManagedDomainId,
    h: HandleToken,
    c: crate::cap::CapToken,
    parent_h: Option<HandleToken>,
    res: ResourceIdentity,
    rights: ResourceRights,
}

fn seed_from_env(default_seed: u64) -> u64 {
    std::env::var("FERRUM_PROP_SEED")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(default_seed)
}

#[test]
fn cap_prop_state_machine_and_dead_hook_coverage() {
    let base_seed = seed_from_env(0x4341_5050_524F_5031);
    let rev = RevocationAuthority::new();
    let coord = TransferCoordinator::new();
    let domains = DomainManager::new();

    // Exercise previously unused `force_max_generation_for_test` cleanly on an empty domain slot.
    domains.force_max_generation_for_test(0);
    let d0 = domains.create_domain(DomainKind::User, None).unwrap();
    let d1 = domains.create_domain(DomainKind::User, None).unwrap();
    let d2 = domains.create_domain(DomainKind::User, None).unwrap();
    let doms = [d0, d1, d2];

    // Exercise previously unused `inject_post_commit_install_failure_once` on a Move transfer.
    let res0 = ResourceIdentity::new(ResourceKind::Channel, 1, 1);
    let full_r = ResourceRights::new(
        ResourceKind::Channel,
        RIGHT_USE | RIGHT_READ | RIGHT_WRITE | RIGHT_DERIVE | RIGHT_TRANSFER | RIGHT_CONTROL,
    )
    .unwrap();
    let (h_src, c_src) = domains
        .grant_root(&rev, d0, res0, full_r, CapScope::Full)
        .unwrap();
    let lease_src = domains.lookup_lease(d0, h_src).unwrap();
    let tx = reserve_transfer_source(
        &coord,
        domains.authority(d0).unwrap(),
        &rev,
        h_src,
        c_src,
        TransferMode::Move,
    )
    .unwrap();
    reserve_transfer_destination(&coord, domains.authority(d1).unwrap(), tx).unwrap();
    coord.inject_post_commit_install_failure_once();
    let _ = commit_transfer(
        &coord,
        domains.authority(d0).unwrap(),
        domains.authority(d1).unwrap(),
        &rev,
        tx,
    );
    let _ = domains.release_lease(&rev, d0, lease_src);
    let _ = abort_transfer(
        &coord,
        domains.authority(d0).unwrap(),
        Some(domains.authority(d1).unwrap()),
        &rev,
        tx,
    );
    let _ = domains
        .authority(d0)
        .unwrap()
        .close_handle(&rev, h_src, None);

    let mut live: Vec<LiveEntry> = Vec::new();
    let mut stale_handles: Vec<(ManagedDomainId, HandleToken)> = Vec::new();

    for trial in 0..8u64 {
        let mut rng = SplitMix64(base_seed.wrapping_add(trial.wrapping_mul(0x1337)));
        for step in 0..160usize {
            let op = rng.pick(6);
            match op {
                0 => {
                    // Grant root on a random domain.
                    let dom = doms[rng.pick(doms.len())];
                    let res = ResourceIdentity::new(
                        ResourceKind::Endpoint,
                        (step as u64) + 100 + trial * 1000,
                        1,
                    );
                    let mask = RIGHT_USE
                        | RIGHT_READ
                        | if rng.pick(2) == 0 { RIGHT_DERIVE } else { 0 }
                        | if rng.pick(2) == 0 { RIGHT_CONTROL } else { 0 };
                    let rights = ResourceRights::new(ResourceKind::Endpoint, mask).unwrap();
                    if let Ok((h, c)) = domains.grant_root(&rev, dom, res, rights, CapScope::Full) {
                        live.push(LiveEntry {
                            dom,
                            h,
                            c,
                            parent_h: None,
                            res,
                            rights,
                        });
                    }
                }
                1 if !live.is_empty() => {
                    // Attempt derive: narrowing succeeds iff parent has RIGHT_DERIVE; broadening ALWAYS fails.
                    let idx = rng.pick(live.len());
                    let parent = live[idx];
                    let broaden = rng.pick(3) == 0;
                    let req_bits = if broaden {
                        parent.rights.bits() | RIGHT_WRITE
                    } else {
                        RIGHT_USE
                    };
                    let req_rights = ResourceRights::new(ResourceKind::Endpoint, req_bits).unwrap();
                    if let Ok(lease) = domains.lookup_lease(parent.dom, parent.h) {
                        let d_res = domains.authority(parent.dom).unwrap().derive_local(
                            &rev,
                            parent.h,
                            parent.c,
                            req_rights,
                            CapScope::Full,
                        );
                        let _ = domains.release_lease(&rev, parent.dom, lease);
                        if broaden && (parent.rights.bits() & RIGHT_WRITE) == 0 {
                            assert!(
                                d_res.is_err(),
                                "authority amplification allowed at trial={trial} step={step}"
                            );
                        } else if let Ok((nh, nc)) = d_res {
                            live.push(LiveEntry {
                                dom: parent.dom,
                                h: nh,
                                c: nc,
                                parent_h: Some(parent.h),
                                res: parent.res,
                                rights: req_rights,
                            });
                        }
                    }
                }
                2 if !live.is_empty() => {
                    // Verify cross-domain commit rejection (`AUTH-001`).
                    let entry = live[rng.pick(live.len())];
                    let wrong_dom =
                        doms[(doms.iter().position(|&x| x == entry.dom).unwrap() + 1) % 3];
                    assert!(matches!(
                        domains.lookup_lease(wrong_dom, entry.h),
                        Err(DomainError::Cap(_))
                    ));
                    if let Ok(lease) = domains.lookup_lease(entry.dom, entry.h) {
                        let mut eff = ResourceAuditEffect;
                        let r = domains.commit_effect(
                            &rev,
                            entry.dom,
                            entry.h,
                            entry.c,
                            &lease,
                            entry.res,
                            ResourceRights::new(ResourceKind::Endpoint, RIGHT_USE).unwrap(),
                            &CapScope::Full,
                            &mut eff,
                        );
                        assert!(
                            r.is_ok(),
                            "live cap failed commit at trial={trial} step={step}"
                        );
                        let _ = domains.release_lease(&rev, entry.dom, lease);
                    }
                }
                3 if !live.is_empty() => {
                    // Revoke or close a random live entry and prune its revoked descendants from `live`.
                    let idx = rng.pick(live.len());
                    let entry = live.swap_remove(idx);
                    let _ = domains
                        .authority(entry.dom)
                        .unwrap()
                        .close_handle(&rev, entry.h, None);
                    stale_handles.push((entry.dom, entry.h));
                    let mut revoked = std::vec![entry.h];
                    let mut changed = true;
                    while changed {
                        changed = false;
                        let mut i = 0;
                        while i < live.len() {
                            if live[i].dom == entry.dom
                                && live[i].parent_h.is_some_and(|p| revoked.contains(&p))
                            {
                                let child = live.swap_remove(i);
                                revoked.push(child.h);
                                changed = true;
                            } else {
                                i += 1;
                            }
                        }
                    }
                }
                4 if !stale_handles.is_empty() => {
                    // Stale replay must NEVER resolve to a valid lease.
                    let (dom, sh) = stale_handles[rng.pick(stale_handles.len())];
                    assert!(domains.lookup_lease(dom, sh).is_err());
                }
                _ => {}
            }
            for &dom in &doms {
                domains
                    .authority(dom)
                    .unwrap()
                    .with_inner(|d| {
                        d.debug_verify_invariants();
                    })
                    .unwrap();
            }
        }
        // Drain remaining live entries before next trial.
        for entry in live.drain(..) {
            let _ = domains
                .authority(entry.dom)
                .unwrap()
                .close_handle(&rev, entry.h, None);
            stale_handles.push((entry.dom, entry.h));
        }
    }
}
