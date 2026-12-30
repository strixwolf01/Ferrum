// SPDX-License-Identifier: GPL-2.0-or-later

//! Deterministic host property-based state-machine tests for bounded point-to-point IPC
//! (`WP-14`): strict FIFO, per-sender quota (`<= 4`), queue cap (`<= 16`), single terminal
//! completion outcome, and point-to-point isolation.

use std::collections::VecDeque;

use crate::cap::{RevocationAuthority, TransferCoordinator};
use crate::domain::{DomainKind, DomainManager};
use crate::ipc::{
    CompletionOutcome, EndpointAuth, IpcError, IpcManager, IpcMessage, MAX_MESSAGES_PER_DIRECTION,
    MAX_OUTSTANDING_PER_SENDER,
};
use crate::thread::{ThreadManager, ThreadPriority};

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

#[test]
fn ipc_prop_fifo_quota_isolation_and_single_terminal_outcome() {
    let seed = std::env::var("FERRUM_PROP_SEED")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0x4950_4350_524F_5031);
    let mut rng = SplitMix64(seed);

    let rev = RevocationAuthority::new();
    let coord = TransferCoordinator::new();
    let domains = DomainManager::new();
    let threads = ThreadManager::new();
    let ipc = IpcManager::new();
    ipc.init().unwrap();

    let d0 = domains
        .create_domain(DomainKind::KernelWorker, None)
        .unwrap();
    let d1 = domains
        .create_domain(DomainKind::KernelWorker, None)
        .unwrap();
    let d2 = domains
        .create_domain(DomainKind::KernelWorker, None)
        .unwrap();
    let pair = ipc.create_channel_pair(&domains, &rev, d0, d1).unwrap();

    let senders = [
        threads
            .allocate_thread(&domains, d0, None, ThreadPriority::Normal)
            .unwrap(),
        threads
            .allocate_thread(&domains, d0, None, ThreadPriority::Normal)
            .unwrap(),
        threads
            .allocate_thread(&domains, d0, None, ThreadPriority::Normal)
            .unwrap(),
        threads
            .allocate_thread(&domains, d0, None, ThreadPriority::Normal)
            .unwrap(),
        threads
            .allocate_thread(&domains, d0, None, ThreadPriority::Normal)
            .unwrap(),
    ];
    let mut sender_outstanding = [0usize; 5];
    let mut shadow_fifo: VecDeque<(usize, u64, crate::ipc::channel::CompletionToken)> =
        VecDeque::new();
    let mut terminal_tokens: std::vec::Vec<(
        crate::ipc::channel::CompletionToken,
        CompletionOutcome,
    )> = std::vec::Vec::new();
    let mut next_tag = 1u64;

    for _step in 0..320usize {
        match rng.pick(4) {
            0 | 1 => {
                // Send from a random sender thread in d0 to d1.
                let s_idx = rng.pick(senders.len());
                let tid = senders[s_idx];
                let tag = next_tag;
                next_tag += 1;
                let msg = IpcMessage::from_slice(1, 0, tag, &tag.to_le_bytes()).unwrap();
                let lease = domains.lookup_lease(d0, pair.handle_a).unwrap();
                let auth = EndpointAuth {
                    domain: d0,
                    endpoint: pair.ep_a,
                    handle: pair.handle_a,
                    cap: pair.cap_a,
                    lease: &lease,
                };
                let res = ipc.send_async(&domains, &rev, &auth, tid, msg, None);
                let _ = domains.release_lease(&rev, d0, lease);
                match res {
                    Ok(tok) => {
                        assert!(sender_outstanding[s_idx] < MAX_OUTSTANDING_PER_SENDER as usize);
                        assert!(shadow_fifo.len() < MAX_MESSAGES_PER_DIRECTION);
                        sender_outstanding[s_idx] += 1;
                        shadow_fifo.push_back((s_idx, tag, tok));
                    }
                    Err(IpcError::SenderQuotaExceeded) => {
                        assert_eq!(
                            sender_outstanding[s_idx],
                            MAX_OUTSTANDING_PER_SENDER as usize
                        );
                    }
                    Err(IpcError::QueueFull) => {
                        assert_eq!(shadow_fifo.len(), MAX_MESSAGES_PER_DIRECTION);
                    }
                    Err(other) => panic!("unexpected send_async error: {other:?}"),
                }
            }
            2 => {
                // Receive on d1 and confirm exact FIFO match.
                let lease = domains.lookup_lease(d1, pair.handle_b).unwrap();
                let auth = EndpointAuth {
                    domain: d1,
                    endpoint: pair.ep_b,
                    handle: pair.handle_b,
                    cap: pair.cap_b,
                    lease: &lease,
                };
                let got = ipc.receive(&domains, &rev, &coord, &auth).unwrap();
                let _ = domains.release_lease(&rev, d1, lease);
                if let Some(m) = got {
                    let (s_idx, exp_tag, tok) = shadow_fifo.pop_front().expect("unexpected msg");
                    assert_eq!(m.header.correlation_id, exp_tag);
                    sender_outstanding[s_idx] -= 1;
                    let outcome = ipc.poll_completion(tok).unwrap().unwrap();
                    assert_eq!(outcome, CompletionOutcome::Completed);
                    assert_eq!(
                        ipc.consume_completion(tok),
                        Ok(CompletionOutcome::Completed)
                    );
                    assert!(ipc.consume_completion(tok).is_err());
                    terminal_tokens.push((tok, outcome));
                } else {
                    assert!(shadow_fifo.is_empty());
                }
            }
            _ => {
                // Point-to-point isolation: d2 must never use d0's handle/cap.
                assert!(domains.lookup_lease(d2, pair.handle_a).is_err());
                // Consumed terminal tokens must never replay.
                if !terminal_tokens.is_empty() {
                    let (tok, _) = terminal_tokens[rng.pick(terminal_tokens.len())];
                    assert!(ipc.consume_completion(tok).is_err());
                }
            }
        }
    }

    // Drain remaining queued messages cleanly and verify zero residual outstanding counts.
    while let Some((s_idx, exp_tag, tok)) = shadow_fifo.pop_front() {
        let lease = domains.lookup_lease(d1, pair.handle_b).unwrap();
        let auth = EndpointAuth {
            domain: d1,
            endpoint: pair.ep_b,
            handle: pair.handle_b,
            cap: pair.cap_b,
            lease: &lease,
        };
        let m = ipc.receive(&domains, &rev, &coord, &auth).unwrap().unwrap();
        let _ = domains.release_lease(&rev, d1, lease);
        assert_eq!(m.header.correlation_id, exp_tag);
        sender_outstanding[s_idx] -= 1;
        assert_eq!(
            ipc.consume_completion(tok),
            Ok(CompletionOutcome::Completed)
        );
    }
    assert!(sender_outstanding.iter().all(|&c| c == 0));
}
