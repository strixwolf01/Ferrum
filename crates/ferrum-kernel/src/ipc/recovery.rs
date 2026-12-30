// SPDX-License-Identifier: GPL-2.0-or-later

//! Durable transfer-install recovery ledger (`LockRank::IPC_RECOVERY = 53`).
//!
//! Separated from core `IPC_CHANNEL (52)` messaging so contention-recovery,
//! `OwnerGuard` token fencing, and pin-release accounting can be audited independently.

use core::sync::atomic::{AtomicU64, Ordering};

use crate::cap::{
    CapError, DomainId, RevocationAuthority, TransferCoordinator, TransferTxId,
    complete_committed_transfer, reclaim_abandoned_installed, recover_quarantined_transfer,
};
use crate::domain::{DomainManager, ManagedDomainId};
use crate::sync::SyncError;

#[cfg(test)]
use super::channel::ChannelId;
use super::channel::{
    ChannelLifecycleState, ChannelSlot, CompletionSlotState, EndpointLifecycleState, EndpointSide,
    MAX_PENDING_TRANSFER_RECORDS, MessageSlotState, PendingReclaimRecord,
};
use super::frame::TransferredCapability;
use super::{IpcError, IpcManager, channel};

#[derive(Clone, Copy)]
pub(super) enum LedgerContentionPoint {
    AfterInstall,
    OnPublish,
    OnPinRelease,
    OnCleanupReg,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RecoveryLedgerState {
    ActiveReserved,
    ActiveInstalled,
    CleanupPending,
    CleanupClaimed,
    PinReleasePending,
    PinReleaseClaimed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RecoveryLedgerEntry {
    pub(super) state: RecoveryLedgerState,
    pub(super) channel_slot: u16,
    pub(super) channel_gen: u32,
    pub(super) dir: u8,
    pub(super) comp_slot: u16,
    pub(super) comp_gen: u32,
    pub(super) tx_id: TransferTxId,
    pub(super) recv_domain_id: DomainId,
    pub(super) owner_token: u64,
    pub(super) requires_pending_reclaim: bool,
}

impl RecoveryLedgerEntry {
    pub(super) fn matches_identity(&self, other: &Self) -> bool {
        self.channel_slot == other.channel_slot
            && self.channel_gen == other.channel_gen
            && self.dir == other.dir
            && self.comp_slot == other.comp_slot
            && self.comp_gen == other.comp_gen
            && self.tx_id == other.tx_id
            && self.recv_domain_id == other.recv_domain_id
    }

    pub(super) fn as_pending_reclaim(&self) -> PendingReclaimRecord {
        PendingReclaimRecord {
            tx_id: self.tx_id,
            receiver_domain: self.recv_domain_id,
            dir: self.dir,
            comp_slot: self.comp_slot,
            comp_gen: self.comp_gen,
        }
    }
}

pub(super) struct OwnerGuard<'a> {
    pub(super) slot_owner: &'a AtomicU64,
    pub(super) token: u64,
}

impl Drop for OwnerGuard<'_> {
    fn drop(&mut self) {
        // Generation-safe release: never clears a newer occupant's ownership token.
        let _ =
            self.slot_owner
                .compare_exchange(self.token, 0, Ordering::AcqRel, Ordering::Acquire);
    }
}

/// Address-stable bounded IPC subsystem manager (`MAX_CHANNELS = 16`).
impl IpcManager {
    /// Retries receiver installation for a `CommittedInstalling` transfer message,
    /// revalidating the complete Channel, Endpoint, Completion, MessageSlot, and
    /// `TransferTxId` identity after out-of-lock transfer completion.
    pub fn recover_transfer_install(
        &self,
        domains: &DomainManager,
        coord: &TransferCoordinator,
        revocation: &RevocationAuthority,
        token: channel::CompletionToken,
    ) -> Result<(), IpcError> {
        self.recover_transfer_install_inner(domains, coord, revocation, token, || {})
    }

    #[cfg(test)]
    pub(crate) fn recover_transfer_install_with_hook_for_test(
        &self,
        domains: &DomainManager,
        coord: &TransferCoordinator,
        revocation: &RevocationAuthority,
        token: channel::CompletionToken,
        after_complete_hook: impl FnOnce(),
    ) -> Result<(), IpcError> {
        self.recover_transfer_install_inner(domains, coord, revocation, token, after_complete_hook)
    }

    #[cfg(test)]
    pub(crate) fn replace_msg_tx_id_for_test(
        &self,
        token: channel::CompletionToken,
        new_tx: TransferTxId,
    ) {
        if let Ok(slot) = self.channel_slot(token.channel_slot)
            && let Ok(mut ch) = slot.lock.try_lock()
            && ch.generation == token.channel_gen
            && let Some(c) = ch.dirs[token.dir as usize]
                .completions
                .get(token.comp_slot as usize)
            && let Some(m_idx) = c.msg_slot
        {
            ch.dirs[token.dir as usize].messages[m_idx as usize].tx_id = Some(new_tx);
        }
    }

    fn recover_transfer_install_inner(
        &self,
        domains: &DomainManager,
        coord: &TransferCoordinator,
        revocation: &RevocationAuthority,
        token: channel::CompletionToken,
        after_complete_hook: impl FnOnce(),
    ) -> Result<(), IpcError> {
        self.require_init()?;
        let slot = self.channel_slot(token.channel_slot)?;
        let (tx_id, msg_slot, msg_gen, recv_domain_id, ledger_idx, owner_tok, expected_entry) = {
            let mut ch = slot.lock.try_lock()?;
            if ch.generation != token.channel_gen {
                return Err(IpcError::StaleChannel);
            }
            match ch.state {
                ChannelLifecycleState::Active => {}
                ChannelLifecycleState::Closing => return Err(IpcError::ChannelClosing),
                ChannelLifecycleState::Closed => return Err(IpcError::EndpointClosed),
                ChannelLifecycleState::Quarantined => return Err(IpcError::ChannelQuarantined),
                ChannelLifecycleState::Empty
                | ChannelLifecycleState::Constructing
                | ChannelLifecycleState::Retired => return Err(IpcError::StaleChannel),
            }
            let dir = token.dir as usize;
            if dir >= 2 {
                return Err(IpcError::StaleCompletion);
            }
            let peer_side = EndpointSide::from_idx(dir).peer() as usize;
            if ch.endpoints[dir].state != EndpointLifecycleState::Active {
                return Err(IpcError::EndpointClosed);
            }
            if ch.endpoints[peer_side].state != EndpointLifecycleState::Active {
                return Err(IpcError::PeerLost);
            }
            let c_idx = token.comp_slot as usize;
            let c = ch.dirs[dir]
                .completions
                .get(c_idx)
                .ok_or(IpcError::StaleCompletion)?;
            if c.generation != token.comp_gen
                || c.sender_domain != token.sender_domain
                || c.sender_thread != token.sender_thread
            {
                return Err(IpcError::StaleCompletion);
            }
            if c.state != CompletionSlotState::InFlight {
                return Err(IpcError::AlreadyTerminal);
            }
            let Some(m_idx) = c.msg_slot else {
                return Err(IpcError::AlreadyTerminal);
            };
            let m = &ch.dirs[dir].messages[m_idx as usize];
            if m.state != MessageSlotState::CommittedInstalling {
                return Err(IpcError::AlreadyTerminal);
            }
            let tx = m.tx_id.ok_or(IpcError::NotFound)?;
            let m_gen = m.generation;
            let recv_dom_id = ch.endpoints[peer_side].domain_id;
            let next_pins = ch
                .active_recovery_count
                .checked_add(1)
                .ok_or(IpcError::CapacityExceeded)?;
            if !ch.pending_reclaims.iter().any(|s| s.is_none()) {
                return Err(IpcError::CapacityExceeded);
            }

            // Enforce at most one recovery ledger record per live TransferTxId under
            // `IPC_CHANNEL (52) -> IPC_RECOVERY (53)`.
            let mut ledger = self.recovery_ledger.try_lock()?;
            let mut candidate = RecoveryLedgerEntry {
                state: RecoveryLedgerState::ActiveReserved,
                channel_slot: token.channel_slot,
                channel_gen: token.channel_gen,
                dir: dir as u8,
                comp_slot: token.comp_slot,
                comp_gen: token.comp_gen,
                tx_id: tx,
                recv_domain_id: recv_dom_id,
                owner_token: 0,
                requires_pending_reclaim: false,
            };
            let (l_idx, owner_tok) = if let Some(existing_idx) =
                ledger.iter().position(|s| s.is_some_and(|e| e.tx_id == tx))
            {
                let existing = ledger[existing_idx].as_mut().unwrap();
                if !existing.matches_identity(&candidate) {
                    return Err(IpcError::StaleCompletion);
                }
                if self.owner_tokens[existing_idx].load(Ordering::Acquire) != 0 {
                    return Err(IpcError::Sync(SyncError::BusyOrRecursive));
                }
                match existing.state {
                    RecoveryLedgerState::ActiveReserved | RecoveryLedgerState::ActiveInstalled => {
                        let tok = self.alloc_owner_token()?;
                        existing.owner_token = tok;
                        self.owner_tokens[existing_idx].store(tok, Ordering::Release);
                        (existing_idx, tok)
                    }
                    RecoveryLedgerState::CleanupPending
                    | RecoveryLedgerState::CleanupClaimed
                    | RecoveryLedgerState::PinReleasePending
                    | RecoveryLedgerState::PinReleaseClaimed => {
                        return Err(IpcError::Sync(SyncError::BusyOrRecursive));
                    }
                }
            } else {
                let Some(free_idx) = (0..MAX_PENDING_TRANSFER_RECORDS).find(|&i| {
                    ledger[i].is_none() && self.owner_tokens[i].load(Ordering::Acquire) == 0
                }) else {
                    return Err(IpcError::CapacityExceeded);
                };
                let tok = self.alloc_owner_token()?;
                candidate.owner_token = tok;
                ledger[free_idx] = Some(candidate);
                self.owner_tokens[free_idx].store(tok, Ordering::Release);
                ch.active_recovery_count = next_pins;
                (free_idx, tok)
            };
            candidate.owner_token = owner_tok;
            (
                tx,
                m_idx as usize,
                m_gen,
                recv_dom_id,
                l_idx,
                owner_tok,
                candidate,
            )
        };
        let _owner_guard = OwnerGuard {
            slot_owner: &self.owner_tokens[ledger_idx],
            token: owner_tok,
        };

        let recv_dom = ManagedDomainId::from_domain_id_for_ipc(recv_domain_id);
        let receiver_auth = match domains.authority(recv_dom) {
            Ok(a) => a,
            Err(e) => {
                let _ = self.atomic_release_pin_and_clear_ledger(
                    slot,
                    &expected_entry,
                    ledger_idx,
                    owner_tok,
                    false,
                    RecoveryLedgerState::ActiveReserved,
                );
                return Err(e.into());
            }
        };
        let (handle, cap) = match complete_committed_transfer(coord, receiver_auth, tx_id) {
            Ok(pair) => pair,
            Err(e) => {
                let _ = self.atomic_release_pin_and_clear_ledger(
                    slot,
                    &expected_entry,
                    ledger_idx,
                    owner_tok,
                    false,
                    RecoveryLedgerState::ActiveReserved,
                );
                return Err(e.into());
            }
        };

        // Irreversible receiver installation succeeded: transition to ActiveInstalled
        // (owner_tokens[ledger_idx] remains owner_tok even if recovery_ledger is contended).
        if let Ok(mut ledger) = self.try_lock_recovery_ledger(LedgerContentionPoint::AfterInstall)
            && let Some(entry) = ledger[ledger_idx].as_mut()
            && entry.tx_id == tx_id
            && entry.owner_token == owner_tok
        {
            entry.state = RecoveryLedgerState::ActiveInstalled;
        }

        after_complete_hook();

        let dir = token.dir as usize;
        let peer_side = EndpointSide::from_idx(dir).peer() as usize;

        // Reacquire `IPC_CHANNEL` without `?` so contention NEVER orphans installed authority.
        #[cfg(test)]
        let injected_contention = self
            .force_reacquire_contention_once
            .swap(false, Ordering::AcqRel);
        #[cfg(not(test))]
        let injected_contention = false;
        let lock_res = if injected_contention {
            Err(SyncError::BusyOrRecursive)
        } else {
            slot.lock.try_lock()
        };
        let mut ch = match lock_res {
            Ok(g) => g,
            Err(sync_err) => {
                self.handle_contended_post_install(
                    slot,
                    coord,
                    receiver_auth,
                    revocation,
                    &expected_entry,
                    ledger_idx,
                    owner_tok,
                );
                return Err(IpcError::Sync(sync_err));
            }
        };

        let same_channel = ch.generation == token.channel_gen;
        let publish_check: Result<(), IpcError> = if !same_channel {
            Err(IpcError::StaleChannel)
        } else if ch.state != ChannelLifecycleState::Active {
            Err(match ch.state {
                ChannelLifecycleState::Closing => IpcError::ChannelClosing,
                ChannelLifecycleState::Closed => IpcError::EndpointClosed,
                ChannelLifecycleState::Quarantined => IpcError::ChannelQuarantined,
                _ => IpcError::StaleChannel,
            })
        } else if ch.endpoints[dir].state != EndpointLifecycleState::Active
            || ch.endpoints[dir].domain_id != token.sender_domain
        {
            Err(IpcError::EndpointClosed)
        } else if ch.endpoints[peer_side].state != EndpointLifecycleState::Active {
            Err(IpcError::PeerLost)
        } else if ch.endpoints[peer_side].domain_id != recv_domain_id {
            Err(IpcError::DomainMismatch)
        } else {
            let c_idx = token.comp_slot as usize;
            let comp_valid = ch.dirs[dir].completions.get(c_idx).is_some_and(|c| {
                c.generation == token.comp_gen
                    && c.sender_domain == token.sender_domain
                    && c.sender_thread == token.sender_thread
                    && c.state == CompletionSlotState::InFlight
                    && c.msg_slot == Some(msg_slot as u16)
            });
            let m = &ch.dirs[dir].messages[msg_slot];
            if !comp_valid
                || m.generation != msg_gen
                || m.state != MessageSlotState::CommittedInstalling
                || m.tx_id != Some(tx_id)
            {
                Err(IpcError::StaleCompletion)
            } else {
                Ok(())
            }
        };

        match publish_check {
            Ok(()) => {
                // Atomic publication under `IPC_CHANNEL (52) -> IPC_RECOVERY (53)`:
                // message becomes `Visible` ONLY if pin accounting & ledger retirement succeed.
                match self.try_lock_recovery_ledger(LedgerContentionPoint::OnPublish) {
                    Ok(mut ledger) => {
                        let ledger_valid = ledger[ledger_idx].is_some_and(|e| {
                            e.matches_identity(&expected_entry) && e.owner_token == owner_tok
                        }) && self.owner_tokens[ledger_idx]
                            .load(Ordering::Acquire)
                            == owner_tok;
                        let Some(next_pins) = ch.active_recovery_count.checked_sub(1) else {
                            ch.state = ChannelLifecycleState::Quarantined;
                            drop(ledger);
                            drop(ch);
                            self.relinquish_ledger_state(
                                ledger_idx,
                                owner_tok,
                                tx_id,
                                RecoveryLedgerState::CleanupPending,
                            );
                            return Err(IpcError::PinAccountingViolation);
                        };
                        if !ledger_valid {
                            drop(ledger);
                            drop(ch);
                            self.relinquish_ledger_state(
                                ledger_idx,
                                owner_tok,
                                tx_id,
                                RecoveryLedgerState::CleanupPending,
                            );
                            return Err(IpcError::PinAccountingViolation);
                        }
                        let m = &mut ch.dirs[dir].messages[msg_slot];
                        m.installed_cap = Some(TransferredCapability { handle, cap });
                        m.state = MessageSlotState::Visible;
                        ch.active_recovery_count = next_pins;
                        ledger[ledger_idx] = None;
                        let _ = self.owner_tokens[ledger_idx].compare_exchange(
                            owner_tok,
                            0,
                            Ordering::AcqRel,
                            Ordering::Acquire,
                        );
                        drop(ledger);
                        drop(ch);
                        let _ = slot.waiters.readable[dir].wake_all();
                        Ok(())
                    }
                    Err(sync_err) => {
                        drop(ch);
                        self.relinquish_ledger_state(
                            ledger_idx,
                            owner_tok,
                            tx_id,
                            RecoveryLedgerState::CleanupPending,
                        );
                        Err(IpcError::Sync(sync_err))
                    }
                }
            }
            Err(err) => {
                drop(ch);
                self.handle_invalid_post_install(
                    slot,
                    coord,
                    receiver_auth,
                    revocation,
                    token,
                    &expected_entry,
                    ledger_idx,
                    owner_tok,
                    same_channel,
                );
                Err(err)
            }
        }
    }

    fn try_lock_channel_pin_release<'a>(
        &self,
        slot: &'a ChannelSlot,
    ) -> Result<crate::sync::TaskLockGuard<'a, channel::ChannelInner>, SyncError> {
        #[cfg(test)]
        if self
            .force_channel_contention_on_pin_release_once
            .swap(false, Ordering::AcqRel)
        {
            return Err(SyncError::BusyOrRecursive);
        }
        slot.lock.try_lock()
    }

    fn try_lock_channel_cleanup_reg<'a>(
        &self,
        slot: &'a ChannelSlot,
    ) -> Result<crate::sync::TaskLockGuard<'a, channel::ChannelInner>, SyncError> {
        #[cfg(test)]
        if self
            .force_channel_contention_on_cleanup_reg_once
            .swap(false, Ordering::AcqRel)
        {
            return Err(SyncError::BusyOrRecursive);
        }
        slot.lock.try_lock()
    }

    fn try_lock_recovery_ledger(
        &self,
        point: LedgerContentionPoint,
    ) -> Result<
        crate::sync::TaskLockGuard<'_, [Option<RecoveryLedgerEntry>; MAX_PENDING_TRANSFER_RECORDS]>,
        SyncError,
    > {
        #[cfg(test)]
        {
            let contended = match point {
                LedgerContentionPoint::AfterInstall => self
                    .force_ledger_contention_after_install_once
                    .swap(false, Ordering::AcqRel),
                LedgerContentionPoint::OnPublish => self
                    .force_ledger_contention_on_publish_once
                    .swap(false, Ordering::AcqRel),
                LedgerContentionPoint::OnPinRelease => self
                    .force_ledger_contention_on_pin_release_once
                    .swap(false, Ordering::AcqRel),
                LedgerContentionPoint::OnCleanupReg => self
                    .force_ledger_contention_on_cleanup_reg_once
                    .swap(false, Ordering::AcqRel),
            };
            if contended {
                return Err(SyncError::BusyOrRecursive);
            }
        }
        #[cfg(not(test))]
        let _ = point;
        self.recovery_ledger.try_lock()
    }

    fn relinquish_ledger_state(
        &self,
        ledger_idx: usize,
        expected_owner_tok: u64,
        tx_id: TransferTxId,
        new_state: RecoveryLedgerState,
    ) {
        if let Ok(mut ledger) = self.recovery_ledger.try_lock()
            && let Some(entry) = ledger[ledger_idx].as_mut()
            && entry.tx_id == tx_id
            && entry.owner_token == expected_owner_tok
        {
            entry.state = new_state;
            entry.owner_token = 0;
        }
    }

    /// Atomically validates exact Channel + ledger + ownership + pin invariants and releases
    /// exactly one pin under `IPC_CHANNEL (52) -> IPC_RECOVERY (53)`. Never uses `saturating_sub`.
    fn atomic_release_pin_and_clear_ledger(
        &self,
        slot: &ChannelSlot,
        expected: &RecoveryLedgerEntry,
        ledger_idx: usize,
        expected_owner_tok: u64,
        remove_pending_reclaim: bool,
        fallback_state: RecoveryLedgerState,
    ) -> Result<(), IpcError> {
        let mut ch = match self.try_lock_channel_pin_release(slot) {
            Ok(g) => g,
            Err(sync_err) => {
                self.relinquish_ledger_state(
                    ledger_idx,
                    expected_owner_tok,
                    expected.tx_id,
                    fallback_state,
                );
                return Err(IpcError::Sync(sync_err));
            }
        };
        let mut ledger = match self.try_lock_recovery_ledger(LedgerContentionPoint::OnPinRelease) {
            Ok(g) => g,
            Err(sync_err) => {
                drop(ch);
                self.relinquish_ledger_state(
                    ledger_idx,
                    expected_owner_tok,
                    expected.tx_id,
                    fallback_state,
                );
                return Err(IpcError::Sync(sync_err));
            }
        };

        let Some(entry) = ledger[ledger_idx] else {
            return Err(IpcError::NotFound);
        };
        if !entry.matches_identity(expected)
            || entry.owner_token != expected_owner_tok
            || self.owner_tokens[ledger_idx].load(Ordering::Acquire) != expected_owner_tok
        {
            return Err(IpcError::StaleCompletion);
        }
        if ch.generation != entry.channel_gen {
            return Err(IpcError::StaleChannel);
        }
        let Some(next_pins) = ch.active_recovery_count.checked_sub(1) else {
            if !matches!(
                ch.state,
                ChannelLifecycleState::Empty | ChannelLifecycleState::Retired
            ) {
                ch.state = ChannelLifecycleState::Quarantined;
            }
            return Err(IpcError::PinAccountingViolation);
        };
        if remove_pending_reclaim
            && !ch.validate_and_remove_pending_reclaim(
                entry.as_pending_reclaim(),
                entry.requires_pending_reclaim,
            )
        {
            if !matches!(
                ch.state,
                ChannelLifecycleState::Empty | ChannelLifecycleState::Retired
            ) {
                ch.state = ChannelLifecycleState::Quarantined;
            }
            return Err(IpcError::PinAccountingViolation);
        }

        ch.active_recovery_count = next_pins;
        ledger[ledger_idx] = None;
        let _ = self.owner_tokens[ledger_idx].compare_exchange(
            expected_owner_tok,
            0,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
        Ok(())
    }

    fn resolve_installed_tx(
        coord: &TransferCoordinator,
        receiver_auth: &crate::cap::DomainAuthority,
        revocation: &RevocationAuthority,
        tx_id: TransferTxId,
    ) -> bool {
        match reclaim_abandoned_installed(coord, receiver_auth, revocation, tx_id) {
            Ok(()) => true,
            Err(CapError::TransferNotCommitted) => {
                recover_quarantined_transfer(coord, receiver_auth, revocation, tx_id).is_ok()
                    || !coord.is_tx_unresolved(tx_id)
            }
            Err(_) => !coord.is_tx_unresolved(tx_id),
        }
    }

    /// Idempotently registers `expected.as_pending_reclaim()` on `slot` and transitions the
    /// ledger entry to `CleanupPending { requires_pending_reclaim: true }` under `IPC_CHANNEL -> IPC_RECOVERY`.
    /// On contention or capacity exhaustion, rolls back any newly inserted record and preserves
    /// the caller's ledger entry and recovery pin.
    fn register_pending_reclaim_from_ledger(
        &self,
        slot: &ChannelSlot,
        expected: &RecoveryLedgerEntry,
        ledger_idx: usize,
        owner_tok: u64,
    ) -> Result<(), IpcError> {
        let mut ch = self.try_lock_channel_cleanup_reg(slot)?;
        if ch.generation != expected.channel_gen {
            return Err(IpcError::StaleChannel);
        }
        let inserted = ch.register_pending_reclaim_idempotent(expected.as_pending_reclaim())?;
        let mut ledger = match self.try_lock_recovery_ledger(LedgerContentionPoint::OnCleanupReg) {
            Ok(g) => g,
            Err(sync_err) => {
                if inserted {
                    ch.remove_pending_reclaim(expected.tx_id);
                }
                return Err(IpcError::Sync(sync_err));
            }
        };
        let Some(entry) = ledger[ledger_idx].as_mut() else {
            if inserted {
                ch.remove_pending_reclaim(expected.tx_id);
            }
            return Err(IpcError::NotFound);
        };
        if !entry.matches_identity(expected)
            || entry.owner_token != owner_tok
            || self.owner_tokens[ledger_idx].load(Ordering::Acquire) != owner_tok
        {
            if inserted {
                ch.remove_pending_reclaim(expected.tx_id);
            }
            return Err(IpcError::StaleCompletion);
        }
        entry.requires_pending_reclaim = true;
        entry.state = RecoveryLedgerState::CleanupPending;
        entry.owner_token = 0;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_contended_post_install(
        &self,
        slot: &ChannelSlot,
        coord: &TransferCoordinator,
        receiver_auth: &crate::cap::DomainAuthority,
        revocation: &RevocationAuthority,
        expected: &RecoveryLedgerEntry,
        ledger_idx: usize,
        owner_tok: u64,
    ) {
        if Self::resolve_installed_tx(coord, receiver_auth, revocation, expected.tx_id) {
            let _ = self.atomic_release_pin_and_clear_ledger(
                slot,
                expected,
                ledger_idx,
                owner_tok,
                false,
                RecoveryLedgerState::PinReleasePending,
            );
        } else if self
            .register_pending_reclaim_from_ledger(slot, expected, ledger_idx, owner_tok)
            .is_err()
        {
            self.relinquish_ledger_state(
                ledger_idx,
                owner_tok,
                expected.tx_id,
                RecoveryLedgerState::CleanupPending,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_invalid_post_install(
        &self,
        slot: &ChannelSlot,
        coord: &TransferCoordinator,
        receiver_auth: &crate::cap::DomainAuthority,
        revocation: &RevocationAuthority,
        token: channel::CompletionToken,
        expected: &RecoveryLedgerEntry,
        ledger_idx: usize,
        owner_tok: u64,
        same_channel: bool,
    ) {
        if Self::resolve_installed_tx(coord, receiver_auth, revocation, expected.tx_id) {
            let _ = self.atomic_release_pin_and_clear_ledger(
                slot,
                expected,
                ledger_idx,
                owner_tok,
                false,
                RecoveryLedgerState::PinReleasePending,
            );
            return;
        }

        // Unresolved: never restore moved sender authority and never attach to a replacement Channel.
        if same_channel
            && let Ok(mut ch) = slot.lock.try_lock()
            && ch.generation == token.channel_gen
        {
            let mut cleared = false;
            if let Ok(inserted) =
                ch.register_pending_reclaim_idempotent(expected.as_pending_reclaim())
            {
                if let Ok(mut ledger) = self.recovery_ledger.try_lock()
                    && ledger[ledger_idx]
                        .is_some_and(|e| e.matches_identity(expected) && e.owner_token == owner_tok)
                    && self.owner_tokens[ledger_idx].load(Ordering::Acquire) == owner_tok
                    && let Some(next_pins) = ch.active_recovery_count.checked_sub(1)
                {
                    ch.active_recovery_count = next_pins;
                    ledger[ledger_idx] = None;
                    let _ = self.owner_tokens[ledger_idx].compare_exchange(
                        owner_tok,
                        0,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    );
                    cleared = true;
                } else if inserted {
                    ch.remove_pending_reclaim(expected.tx_id);
                }
            }
            if matches!(
                ch.state,
                ChannelLifecycleState::Closing | ChannelLifecycleState::Closed
            ) {
                ch.state = ChannelLifecycleState::Quarantined;
            }
            drop(ch);
            if !cleared {
                self.relinquish_ledger_state(
                    ledger_idx,
                    owner_tok,
                    expected.tx_id,
                    RecoveryLedgerState::CleanupPending,
                );
            }
        } else {
            self.relinquish_ledger_state(
                ledger_idx,
                owner_tok,
                expected.tx_id,
                RecoveryLedgerState::CleanupPending,
            );
        }
    }

    /// Retries any durable `recovery_ledger` entries retained after lock contention
    /// or out-of-lock Channel lifecycle changes, returning remaining entry count.
    pub fn recover_ledger_entries(
        &self,
        domains: &DomainManager,
        coord: &TransferCoordinator,
        revocation: &RevocationAuthority,
    ) -> Result<usize, IpcError> {
        self.recover_ledger_entries_with_hook(domains, coord, revocation, || {})
    }

    #[cfg(test)]
    pub(crate) fn recover_ledger_entries_with_hook_for_test(
        &self,
        domains: &DomainManager,
        coord: &TransferCoordinator,
        revocation: &RevocationAuthority,
        after_claim_hook: impl FnOnce(),
    ) -> Result<usize, IpcError> {
        self.recover_ledger_entries_with_hook(domains, coord, revocation, after_claim_hook)
    }

    fn recover_ledger_entries_with_hook(
        &self,
        domains: &DomainManager,
        coord: &TransferCoordinator,
        revocation: &RevocationAuthority,
        after_claim_hook: impl FnOnce(),
    ) -> Result<usize, IpcError> {
        #[derive(Clone, Copy)]
        enum ClaimKind {
            Cleanup,
            PinRelease,
            InspectReserved,
        }

        self.require_init()?;
        let mut claimed: [Option<(RecoveryLedgerEntry, u64, ClaimKind)>;
            MAX_PENDING_TRANSFER_RECORDS] = [None; MAX_PENDING_TRANSFER_RECORDS];
        let mut claim_guards: [Option<OwnerGuard<'_>>; MAX_PENDING_TRANSFER_RECORDS] =
            [const { None }; MAX_PENDING_TRANSFER_RECORDS];

        {
            let mut ledger = self.recovery_ledger.try_lock()?;
            for idx in 0..MAX_PENDING_TRANSFER_RECORDS {
                if self.owner_tokens[idx].load(Ordering::Acquire) != 0 {
                    continue;
                }
                let Some(entry) = ledger[idx].as_mut() else {
                    continue;
                };
                let (claim_state, kind) = match entry.state {
                    RecoveryLedgerState::CleanupPending
                    | RecoveryLedgerState::ActiveInstalled
                    | RecoveryLedgerState::CleanupClaimed => {
                        (RecoveryLedgerState::CleanupClaimed, ClaimKind::Cleanup)
                    }
                    RecoveryLedgerState::PinReleasePending
                    | RecoveryLedgerState::PinReleaseClaimed => (
                        RecoveryLedgerState::PinReleaseClaimed,
                        ClaimKind::PinRelease,
                    ),
                    // Keep ActiveReserved intact until coordinator state is safely inspected.
                    RecoveryLedgerState::ActiveReserved => (
                        RecoveryLedgerState::ActiveReserved,
                        ClaimKind::InspectReserved,
                    ),
                };
                let tok = self.alloc_owner_token()?;
                entry.state = claim_state;
                entry.owner_token = tok;
                self.owner_tokens[idx].store(tok, Ordering::Release);
                claim_guards[idx] = Some(OwnerGuard {
                    slot_owner: &self.owner_tokens[idx],
                    token: tok,
                });
                claimed[idx] = Some((*entry, tok, kind));
            }
        }

        after_claim_hook();

        for (idx, item) in claimed.iter().enumerate() {
            let Some((mut entry, tok, kind)) = *item else {
                continue;
            };
            let run_cleanup = match kind {
                ClaimKind::Cleanup => true,
                ClaimKind::PinRelease => {
                    if let Ok(slot) = self.channel_slot(entry.channel_slot) {
                        let _ = self.atomic_release_pin_and_clear_ledger(
                            slot,
                            &entry,
                            idx,
                            tok,
                            true,
                            RecoveryLedgerState::PinReleasePending,
                        );
                    } else {
                        self.relinquish_ledger_state(
                            idx,
                            tok,
                            entry.tx_id,
                            RecoveryLedgerState::PinReleasePending,
                        );
                    }
                    false
                }
                ClaimKind::InspectReserved => match coord.tx_state_for_recovery(entry.tx_id) {
                    Ok(crate::cap::TransferTxState::Committed) => {
                        if let Ok(slot) = self.channel_slot(entry.channel_slot) {
                            let _ = self.atomic_release_pin_and_clear_ledger(
                                slot,
                                &entry,
                                idx,
                                tok,
                                true,
                                RecoveryLedgerState::PinReleasePending,
                            );
                        } else {
                            self.relinquish_ledger_state(
                                idx,
                                tok,
                                entry.tx_id,
                                RecoveryLedgerState::PinReleasePending,
                            );
                        }
                        false
                    }
                    Ok(
                        crate::cap::TransferTxState::InstalledPendingAcknowledgment
                        | crate::cap::TransferTxState::Quarantined,
                    ) => {
                        let transitioned = if let Ok(mut ledger) = self.recovery_ledger.try_lock()
                            && let Some(cur) = ledger[idx].as_mut()
                            && cur.matches_identity(&entry)
                            && cur.owner_token == tok
                        {
                            cur.state = RecoveryLedgerState::CleanupClaimed;
                            entry.state = RecoveryLedgerState::CleanupClaimed;
                            true
                        } else {
                            false
                        };
                        if !transitioned {
                            self.relinquish_ledger_state(
                                idx,
                                tok,
                                entry.tx_id,
                                RecoveryLedgerState::ActiveReserved,
                            );
                        }
                        transitioned
                    }
                    Err(CapError::SyncViolation(_)) => {
                        self.relinquish_ledger_state(
                            idx,
                            tok,
                            entry.tx_id,
                            RecoveryLedgerState::ActiveReserved,
                        );
                        false
                    }
                    Ok(_) | Err(_) => {
                        if let Ok(slot) = self.channel_slot(entry.channel_slot) {
                            let _ = self.atomic_release_pin_and_clear_ledger(
                                slot,
                                &entry,
                                idx,
                                tok,
                                true,
                                RecoveryLedgerState::PinReleasePending,
                            );
                        } else {
                            self.relinquish_ledger_state(
                                idx,
                                tok,
                                entry.tx_id,
                                RecoveryLedgerState::PinReleasePending,
                            );
                        }
                        false
                    }
                },
            };

            if run_cleanup {
                let recv_dom = ManagedDomainId::from_domain_id_for_ipc(entry.recv_domain_id);
                let mut tx_done = !coord.is_tx_unresolved(entry.tx_id);
                if !tx_done && let Ok(recv_auth) = domains.authority(recv_dom) {
                    tx_done = Self::resolve_installed_tx(coord, recv_auth, revocation, entry.tx_id);
                }
                if tx_done {
                    if let Ok(slot) = self.channel_slot(entry.channel_slot) {
                        let _ = self.atomic_release_pin_and_clear_ledger(
                            slot,
                            &entry,
                            idx,
                            tok,
                            true,
                            RecoveryLedgerState::PinReleasePending,
                        );
                    } else {
                        self.relinquish_ledger_state(
                            idx,
                            tok,
                            entry.tx_id,
                            RecoveryLedgerState::PinReleasePending,
                        );
                    }
                } else {
                    if let Ok(slot) = self.channel_slot(entry.channel_slot)
                        && let Ok(mut ch) = slot.lock.try_lock()
                        && ch.generation == entry.channel_gen
                        && matches!(
                            ch.state,
                            ChannelLifecycleState::Closing | ChannelLifecycleState::Closed
                        )
                    {
                        ch.state = ChannelLifecycleState::Quarantined;
                    }
                    self.relinquish_ledger_state(
                        idx,
                        tok,
                        entry.tx_id,
                        RecoveryLedgerState::CleanupPending,
                    );
                }
            }
        }

        drop(claim_guards);
        let ledger = self.recovery_ledger.try_lock()?;
        Ok(ledger.iter().flatten().count())
    }

    #[cfg(test)]
    pub(crate) fn fill_recovery_ledger_for_test(&self, _tx_id: TransferTxId, dom_id: DomainId) {
        if let Ok(mut ledger) = self.recovery_ledger.try_lock() {
            for (idx, slot) in ledger.iter_mut().enumerate() {
                if slot.is_none() && self.owner_tokens[idx].load(Ordering::Acquire) == 0 {
                    *slot = Some(RecoveryLedgerEntry {
                        state: RecoveryLedgerState::CleanupPending,
                        channel_slot: 0,
                        channel_gen: u32::MAX,
                        dir: 0,
                        comp_slot: 0,
                        comp_gen: 1,
                        tx_id: TransferTxId {
                            slot_idx: 100 + idx as u16,
                            generation: u32::MAX,
                        },
                        recv_domain_id: dom_id,
                        owner_token: 0,
                        requires_pending_reclaim: false,
                    });
                }
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn clear_recovery_ledger_for_test(&self) {
        if let Ok(mut ledger) = self.recovery_ledger.try_lock() {
            *ledger = [None; MAX_PENDING_TRANSFER_RECORDS];
            for tok in &self.owner_tokens {
                tok.store(0, Ordering::Release);
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn inject_reacquire_contention_once_for_test(&self) {
        self.force_reacquire_contention_once
            .store(true, Ordering::Release);
    }

    #[cfg(test)]
    pub(crate) fn inject_ledger_contention_after_install_once_for_test(&self) {
        self.force_ledger_contention_after_install_once
            .store(true, Ordering::Release);
    }

    #[cfg(test)]
    pub(crate) fn inject_ledger_contention_on_publish_once_for_test(&self) {
        self.force_ledger_contention_on_publish_once
            .store(true, Ordering::Release);
    }

    #[cfg(test)]
    pub(crate) fn inject_channel_contention_on_pin_release_once_for_test(&self) {
        self.force_channel_contention_on_pin_release_once
            .store(true, Ordering::Release);
    }

    #[cfg(test)]
    pub(crate) fn inject_ledger_contention_on_pin_release_once_for_test(&self) {
        self.force_ledger_contention_on_pin_release_once
            .store(true, Ordering::Release);
    }

    #[cfg(test)]
    pub(crate) fn inject_channel_contention_on_cleanup_reg_once_for_test(&self) {
        self.force_channel_contention_on_cleanup_reg_once
            .store(true, Ordering::Release);
    }

    #[cfg(test)]
    pub(crate) fn inject_ledger_contention_on_cleanup_reg_once_for_test(&self) {
        self.force_ledger_contention_on_cleanup_reg_once
            .store(true, Ordering::Release);
    }

    #[cfg(test)]
    pub(crate) fn register_pending_reclaim_for_test(
        &self,
        id: ChannelId,
        ledger_idx: usize,
    ) -> Result<(), IpcError> {
        let slot = self.channel_slot(id.slot_idx)?;
        let expected = self
            .recovery_ledger
            .try_lock()?
            .get(ledger_idx)
            .and_then(|s| *s)
            .ok_or(IpcError::NotFound)?;
        let tok = self.alloc_owner_token()?;
        {
            let mut ledger = self.recovery_ledger.try_lock()?;
            if let Some(e) = ledger[ledger_idx].as_mut() {
                e.owner_token = tok;
            }
            self.owner_tokens[ledger_idx].store(tok, Ordering::Release);
        }
        let _g = OwnerGuard {
            slot_owner: &self.owner_tokens[ledger_idx],
            token: tok,
        };
        let res = self.register_pending_reclaim_from_ledger(slot, &expected, ledger_idx, tok);
        if res.is_err() {
            self.relinquish_ledger_state(
                ledger_idx,
                tok,
                expected.tx_id,
                RecoveryLedgerState::CleanupPending,
            );
        }
        res
    }

    #[cfg(test)]
    pub(crate) fn set_requires_pending_reclaim_for_test(&self, idx: usize, required: bool) {
        if let Ok(mut ledger) = self.recovery_ledger.try_lock()
            && let Some(entry) = ledger[idx].as_mut()
        {
            entry.requires_pending_reclaim = required;
        }
    }

    #[cfg(test)]
    pub(crate) fn requires_pending_reclaim_for_test(&self, idx: usize) -> Option<bool> {
        self.recovery_ledger
            .try_lock()
            .ok()
            .and_then(|l| l.get(idx).and_then(|e| *e))
            .map(|e| e.requires_pending_reclaim)
    }

    #[cfg(test)]
    pub(crate) fn channel_pending_reclaim_count_for_test(&self, id: ChannelId) -> usize {
        self.channel_slot(id.slot_idx)
            .ok()
            .and_then(|s| s.lock.try_lock().ok())
            .filter(|ch| ch.generation == id.generation)
            .map(|ch| ch.pending_reclaims.iter().flatten().count())
            .unwrap_or(0)
    }

    #[cfg(test)]
    pub(crate) fn fill_pending_reclaims_for_test(&self, id: ChannelId, dom_id: DomainId) {
        if let Ok(slot) = self.channel_slot(id.slot_idx)
            && let Ok(mut ch) = slot.lock.try_lock()
            && ch.generation == id.generation
        {
            for idx in 0..MAX_PENDING_TRANSFER_RECORDS {
                let _ = ch.register_pending_reclaim_idempotent(PendingReclaimRecord {
                    tx_id: TransferTxId {
                        slot_idx: 200 + idx as u16,
                        generation: u32::MAX,
                    },
                    receiver_domain: dom_id,
                    dir: 0,
                    comp_slot: 0,
                    comp_gen: 1,
                });
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn clear_pending_reclaims_for_test(&self, id: ChannelId) {
        if let Ok(slot) = self.channel_slot(id.slot_idx)
            && let Ok(mut ch) = slot.lock.try_lock()
            && ch.generation == id.generation
        {
            ch.pending_reclaims = [None; MAX_PENDING_TRANSFER_RECORDS];
        }
    }

    #[cfg(test)]
    pub(crate) fn ledger_count_for_test(&self) -> usize {
        self.recovery_ledger
            .try_lock()
            .map(|l| l.iter().flatten().count())
            .unwrap_or(0)
    }

    #[cfg(test)]
    pub(crate) fn channel_recovery_pin_count_for_test(&self, id: ChannelId) -> usize {
        self.channel_slot(id.slot_idx)
            .ok()
            .and_then(|s| s.lock.try_lock().ok())
            .filter(|ch| ch.generation == id.generation)
            .map(|ch| ch.active_recovery_count as usize)
            .unwrap_or(0)
    }

    #[cfg(test)]
    pub(crate) fn owner_token_for_test(&self, idx: usize) -> u64 {
        self.owner_tokens[idx].load(Ordering::Acquire)
    }

    #[cfg(test)]
    pub(crate) fn drop_stale_owner_guard_for_test(&self, idx: usize, old_token: u64) {
        let guard = OwnerGuard {
            slot_owner: &self.owner_tokens[idx],
            token: old_token,
        };
        drop(guard);
    }

    #[cfg(test)]
    pub(crate) fn set_owner_token_raw_for_test(&self, idx: usize, token: u64) {
        self.owner_tokens[idx].store(token, Ordering::Release);
    }

    #[cfg(test)]
    pub(crate) fn set_channel_pin_count_for_test(&self, id: ChannelId, count: u16) {
        if let Ok(slot) = self.channel_slot(id.slot_idx)
            && let Ok(mut ch) = slot.lock.try_lock()
            && ch.generation == id.generation
        {
            ch.active_recovery_count = count;
        }
    }

    #[cfg(test)]
    pub(crate) fn corrupt_ledger_channel_gen_for_test(&self, idx: usize, new_gen: u32) {
        if let Ok(mut ledger) = self.recovery_ledger.try_lock()
            && let Some(entry) = ledger[idx].as_mut()
        {
            entry.channel_gen = new_gen;
        }
    }

    #[cfg(test)]
    pub(crate) fn force_pin_release_for_test(
        &self,
        id: ChannelId,
        ledger_idx: usize,
    ) -> Result<(), IpcError> {
        let slot = self.channel_slot(id.slot_idx)?;
        let expected = self
            .recovery_ledger
            .try_lock()?
            .get(ledger_idx)
            .and_then(|s| *s)
            .ok_or(IpcError::NotFound)?;
        let tok = self.alloc_owner_token()?;
        {
            let mut ledger = self.recovery_ledger.try_lock()?;
            if let Some(e) = ledger[ledger_idx].as_mut() {
                e.owner_token = tok;
            }
            self.owner_tokens[ledger_idx].store(tok, Ordering::Release);
        }
        let _g = OwnerGuard {
            slot_owner: &self.owner_tokens[ledger_idx],
            token: tok,
        };
        let res = self.atomic_release_pin_and_clear_ledger(
            slot,
            &expected,
            ledger_idx,
            tok,
            true,
            RecoveryLedgerState::PinReleasePending,
        );
        if res.is_err() {
            self.relinquish_ledger_state(
                ledger_idx,
                tok,
                expected.tx_id,
                RecoveryLedgerState::PinReleasePending,
            );
        }
        res
    }
}
