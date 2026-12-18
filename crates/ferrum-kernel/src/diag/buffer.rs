// SPDX-License-Identifier: GPL-2.0-or-later

//! Fixed-capacity 64 × 128-byte diagnostic buffer, reserved Fatal slot,
//! and lock-free NMI emergency slot.

use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};

pub const DIAG_TOTAL_RECORDS: usize = 64;
pub const DIAG_ORDINARY_CAPACITY: usize = 63;
pub const DIAG_FATAL_SLOT: usize = 63;
pub const DIAG_PAYLOAD_MAX: usize = 112;

/// Strict per-call CAS retry bound so neither ordinary nor fatal paths can spin.
pub const DIAG_MAX_CAS_RETRIES: usize = 16;

pub const LEVEL_INFO: u8 = 1;
pub const LEVEL_WARN: u8 = 2;
pub const LEVEL_FATAL: u8 = 3;

pub const FLAG_VALID: u8 = 1 << 0;
pub const FLAG_OVERFLOW: u8 = 1 << 1;
pub const FLAG_TRUNCATED: u8 = 1 << 2;

pub const EVENT_STAGE: u16 = 1;
pub const EVENT_EXCEPTION: u16 = 2;
pub const EVENT_PANIC: u16 = 3;
pub const EVENT_NMI: u16 = 4;

const SLOT_EMPTY: u8 = 0;
const SLOT_WRITING: u8 = 1;
const SLOT_COMMITTED: u8 = 2;

/// Fixed 128-byte diagnostic record (`repr(C)`).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiagRecord {
    pub sequence: u64,
    pub level: u8,
    pub flags: u8,
    pub event_id: u16,
    pub payload_len: u16,
    pub reserved: u16,
    pub payload: [u8; DIAG_PAYLOAD_MAX],
}

const _: () = assert!(core::mem::size_of::<DiagRecord>() == 128);

impl DiagRecord {
    pub const fn empty() -> Self {
        Self {
            sequence: 0,
            level: 0,
            flags: 0,
            event_id: 0,
            payload_len: 0,
            reserved: 0,
            payload: [0; DIAG_PAYLOAD_MAX],
        }
    }

    pub fn from_bytes(sequence: u64, level: u8, event_id: u16, msg: &[u8], overflow: bool) -> Self {
        let mut rec = Self::empty();
        rec.sequence = sequence;
        rec.level = level;
        rec.event_id = event_id;
        let copy_len = msg.len().min(DIAG_PAYLOAD_MAX);
        rec.payload[..copy_len].copy_from_slice(&msg[..copy_len]);
        rec.payload_len = copy_len as u16;
        rec.flags = FLAG_VALID
            | if overflow { FLAG_OVERFLOW } else { 0 }
            | if msg.len() > DIAG_PAYLOAD_MAX {
                FLAG_TRUNCATED
            } else {
                0
            };
        rec
    }
}

/// 8 KiB fixed diagnostic buffer (63 ordinary slots + 1 reserved Fatal slot).
///
/// Every slot (`0..=63`) enforces a monotonic `SLOT_EMPTY -> SLOT_WRITING -> SLOT_COMMITTED`
/// atomic state machine with strictly bounded CAS retries (`DIAG_MAX_CAS_RETRIES`):
/// - Writers reserve a unique slot index and claim `SLOT_WRITING` via CAS.
/// - Sequence numbers are allocated via bounded CAS without wrap-around.
/// - Writers publish `SLOT_COMMITTED` with `Ordering::Release` only after the
///   entire `DiagRecord` has been written.
/// - Readers load the slot state with `Ordering::Acquire` and return `None`
///   unless the state is `SLOT_COMMITTED`.
/// - On bounded retry or sequence exhaustion, writers fail safely without
///   exposing partial data, reusing slots, or producing duplicate sequences.
pub struct DiagBuffer {
    records: UnsafeCell<[DiagRecord; DIAG_TOTAL_RECORDS]>,
    ordinary_states: [AtomicU8; DIAG_ORDINARY_CAPACITY],
    ordinary_reserved: AtomicU8,
    ordinary_committed: AtomicU8,
    overflowed: AtomicBool,
    fatal_state: AtomicU8,
    next_seq: AtomicU64,
}

// SAFETY: Every slot `0..=63` is exclusively written only after transitioning
// its per-slot atomic state `SLOT_EMPTY -> SLOT_WRITING` via CAS, and read only
// after observing `SLOT_COMMITTED` via `Acquire` load. WP-02 is single-core
// (`IF=0`), and NMI never touches `DiagBuffer`.
unsafe impl Sync for DiagBuffer {}

impl DiagBuffer {
    pub const fn new() -> Self {
        Self {
            records: UnsafeCell::new([DiagRecord::empty(); DIAG_TOTAL_RECORDS]),
            ordinary_states: [const { AtomicU8::new(SLOT_EMPTY) }; DIAG_ORDINARY_CAPACITY],
            ordinary_reserved: AtomicU8::new(0),
            ordinary_committed: AtomicU8::new(0),
            overflowed: AtomicBool::new(false),
            fatal_state: AtomicU8::new(SLOT_EMPTY),
            next_seq: AtomicU64::new(1),
        }
    }

    /// Allocates a strictly unique monotonic sequence number with bounded CAS retries.
    /// Fails closed on `u64` exhaustion or retry exhaustion without duplicating sequences.
    fn alloc_seq(&self) -> Option<u64> {
        for _ in 0..DIAG_MAX_CAS_RETRIES {
            let cur = self.next_seq.load(Ordering::Acquire);
            let next = cur.checked_add(1)?;
            if self
                .next_seq
                .compare_exchange_weak(cur, next, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                return Some(cur);
            }
        }
        None
    }

    /// Atomically reserves a unique ordinary slot index with bounded CAS retries.
    fn reserve_ordinary_slot(&self) -> Option<usize> {
        for _ in 0..DIAG_MAX_CAS_RETRIES {
            let cur = self.ordinary_reserved.load(Ordering::Acquire);
            if (cur as usize) >= DIAG_ORDINARY_CAPACITY {
                self.overflowed.store(true, Ordering::Release);
                return None;
            }
            if self
                .ordinary_reserved
                .compare_exchange_weak(cur, cur + 1, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                return Some(cur as usize);
            }
        }
        None
    }

    /// Atomically reserves and publishes an ordinary record (`0..63`);
    /// bounded, non-blocking, and never overwrites committed records.
    pub fn record_ordinary(&self, level: u8, event_id: u16, msg: &[u8]) -> Option<DiagRecord> {
        let idx = self.reserve_ordinary_slot()?;
        if self.ordinary_states[idx]
            .compare_exchange(
                SLOT_EMPTY,
                SLOT_WRITING,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
        {
            return None;
        }

        let Some(seq) = self.alloc_seq() else {
            // Keep slot in SLOT_WRITING so it is never reused or read.
            return None;
        };
        let rec = DiagRecord::from_bytes(seq, level, event_id, msg, false);
        // SAFETY: `idx < DIAG_ORDINARY_CAPACITY` and `ordinary_states[idx] == SLOT_WRITING`
        // grants exclusive write access to `records[idx]`.
        unsafe {
            (*self.records.get())[idx] = rec;
        }
        self.ordinary_states[idx].store(SLOT_COMMITTED, Ordering::Release);
        self.ordinary_committed.fetch_add(1, Ordering::Release);
        Some(rec)
    }

    /// Claims and publishes the reserved Fatal slot (`63`) once via
    /// `SLOT_EMPTY -> SLOT_WRITING -> SLOT_COMMITTED`.
    pub fn record_fatal(&self, event_id: u16, msg: &[u8]) -> Option<DiagRecord> {
        if self
            .fatal_state
            .compare_exchange(
                SLOT_EMPTY,
                SLOT_WRITING,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
        {
            return None;
        }
        let seq = self.alloc_seq()?;
        let ovf = self.overflowed.load(Ordering::Acquire);
        let rec = DiagRecord::from_bytes(seq, LEVEL_FATAL, event_id, msg, ovf);
        // SAFETY: `fatal_state == SLOT_WRITING` grants exclusive write access to slot 63.
        unsafe {
            (*self.records.get())[DIAG_FATAL_SLOT] = rec;
        }
        self.fatal_state.store(SLOT_COMMITTED, Ordering::Release);
        Some(rec)
    }

    /// Returns an eventually consistent count of committed ordinary records (never counts in-flight reservations).
    ///
    /// Because slot publication (`SLOT_COMMITTED`) precedes `ordinary_committed.fetch_add(1)`,
    /// a concurrent reader may briefly observe a newly committed slot before this counter increments.
    pub fn ordinary_len(&self) -> usize {
        self.ordinary_committed.load(Ordering::Acquire) as usize
    }

    pub fn is_overflowed(&self) -> bool {
        self.overflowed.load(Ordering::Acquire)
    }

    /// Returns the Fatal record only once `fatal_state == SLOT_COMMITTED`.
    pub fn fatal_record(&self) -> Option<DiagRecord> {
        if self.fatal_state.load(Ordering::Acquire) == SLOT_COMMITTED {
            // SAFETY: Slot 63 is immutable once `fatal_state == SLOT_COMMITTED`.
            Some(unsafe { (*self.records.get())[DIAG_FATAL_SLOT] })
        } else {
            None
        }
    }

    /// Returns ordinary record `idx` only once `ordinary_states[idx] == SLOT_COMMITTED`.
    pub fn ordinary_record(&self, idx: usize) -> Option<DiagRecord> {
        if idx < DIAG_ORDINARY_CAPACITY
            && self.ordinary_states[idx].load(Ordering::Acquire) == SLOT_COMMITTED
        {
            // SAFETY: Slot `idx` is immutable once `ordinary_states[idx] == SLOT_COMMITTED`.
            Some(unsafe { (*self.records.get())[idx] })
        } else {
            None
        }
    }
}

impl Default for DiagBuffer {
    fn default() -> Self {
        Self::new()
    }
}

const NMI_EMPTY: u8 = 0;
const NMI_WRITING: u8 = 1;
const NMI_COMMITTED: u8 = 2;

/// Separate preallocated NMI emergency slot (no normal locks, no serial, no GS).
pub struct NmiEmergencySlot {
    state: AtomicU8,
    reentrant_count: AtomicU64,
    record: UnsafeCell<DiagRecord>,
}

// SAFETY: `state` CAS (`NMI_EMPTY -> NMI_WRITING -> NMI_COMMITTED`) guarantees
// at most one writer ever writes `record`, even under nested/reentrant NMIs.
unsafe impl Sync for NmiEmergencySlot {}

impl NmiEmergencySlot {
    pub const fn new() -> Self {
        Self {
            state: AtomicU8::new(NMI_EMPTY),
            reentrant_count: AtomicU64::new(0),
            record: UnsafeCell::new(DiagRecord::empty()),
        }
    }

    /// Records the first NMI without locking, allocating, or touching GS/COM1.
    /// Nested/reentrant NMIs increment `reentrant_count` atomically without
    /// corrupting the slot.
    pub fn record_nmi(&self, rip: u64, rsp: u64) -> bool {
        if self
            .state
            .compare_exchange(NMI_EMPTY, NMI_WRITING, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            self.reentrant_count.fetch_add(1, Ordering::AcqRel);
            return false;
        }
        let mut rec = DiagRecord::empty();
        rec.sequence = 1;
        rec.level = LEVEL_FATAL;
        rec.flags = FLAG_VALID;
        rec.event_id = EVENT_NMI;
        rec.payload_len = 16;
        rec.payload[0..8].copy_from_slice(&rip.to_le_bytes());
        rec.payload[8..16].copy_from_slice(&rsp.to_le_bytes());
        // SAFETY: Exclusive writer while `state == NMI_WRITING`.
        unsafe {
            *self.record.get() = rec;
        }
        self.state.store(NMI_COMMITTED, Ordering::Release);
        true
    }

    pub fn committed_record(&self) -> Option<DiagRecord> {
        if self.state.load(Ordering::Acquire) == NMI_COMMITTED {
            // SAFETY: Immutable after `NMI_COMMITTED` Release store.
            Some(unsafe { *self.record.get() })
        } else {
            None
        }
    }

    pub fn reentrant_count(&self) -> u64 {
        self.reentrant_count.load(Ordering::Acquire)
    }
}

impl Default for NmiEmergencySlot {
    fn default() -> Self {
        Self::new()
    }
}

/// Global early diagnostic buffer.
pub static DIAG_BUFFER: DiagBuffer = DiagBuffer::new();

/// Global lock-free NMI emergency slot.
pub static NMI_EMERGENCY: NmiEmergencySlot = NmiEmergencySlot::new();

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diag_buffer_capacity_sequence_overflow_and_fatal_isolation() {
        let buf = DiagBuffer::new();
        assert_eq!(buf.ordinary_len(), 0);
        assert!(buf.ordinary_record(0).is_none());
        assert!(buf.fatal_record().is_none());

        for i in 0..DIAG_ORDINARY_CAPACITY {
            let rec = buf.record_ordinary(LEVEL_INFO, EVENT_STAGE, b"ok").unwrap();
            assert_eq!(rec.sequence, (i + 1) as u64);
            assert_eq!(buf.ordinary_record(i), Some(rec));
            assert_eq!(buf.ordinary_len(), i + 1);
        }
        assert!(!buf.is_overflowed());

        // 64th ordinary write overflows without overwriting earlier records.
        assert!(
            buf.record_ordinary(LEVEL_INFO, EVENT_STAGE, b"drop")
                .is_none()
        );
        assert!(buf.is_overflowed());
        assert_eq!(buf.ordinary_len(), DIAG_ORDINARY_CAPACITY);
        assert_eq!(buf.ordinary_record(0).unwrap().sequence, 1);

        // Fatal slot 63 remains available even when ordinary buffer is overflowed.
        let fatal = buf.record_fatal(EVENT_PANIC, b"fatal").unwrap();
        assert_eq!(fatal.level, LEVEL_FATAL);
        assert_ne!(fatal.flags & FLAG_OVERFLOW, 0);
        assert_eq!(buf.fatal_record(), Some(fatal));
        // Second fatal write does not overwrite first fatal record.
        assert!(buf.record_fatal(EVENT_PANIC, b"second").is_none());
        assert_eq!(buf.fatal_record(), Some(fatal));
    }

    #[test]
    fn diag_buffer_writing_state_hides_uncommitted_records_and_blocks_reentrant_claim() {
        let buf = DiagBuffer::new();

        // Simulate an in-flight ordinary writer holding slot 0 in SLOT_WRITING.
        buf.ordinary_states[0].store(SLOT_WRITING, Ordering::Release);
        assert_eq!(buf.ordinary_len(), 0);
        assert!(buf.ordinary_record(0).is_none());
        // A reentrant caller claiming slot 0 fails safely without corrupting slot 0.
        assert!(
            buf.record_ordinary(LEVEL_INFO, EVENT_STAGE, b"reentrant")
                .is_none()
        );
        assert!(buf.ordinary_record(0).is_none());
        assert_eq!(buf.ordinary_len(), 0);
        // Next reservation moves to slot 1 and succeeds independently.
        let rec1 = buf
            .record_ordinary(LEVEL_INFO, EVENT_STAGE, b"slot1")
            .unwrap();
        assert_eq!(buf.ordinary_record(1), Some(rec1));
        assert_eq!(buf.ordinary_len(), 1);

        // Simulate an in-flight Fatal writer holding slot 63 in SLOT_WRITING.
        buf.fatal_state.store(SLOT_WRITING, Ordering::Release);
        assert!(buf.fatal_record().is_none());
        assert!(buf.record_fatal(EVENT_PANIC, b"second").is_none());
        assert!(buf.fatal_record().is_none());
    }

    #[test]
    fn diag_buffer_sequence_exhaustion_fails_closed_without_duplicates() {
        let buf = DiagBuffer::new();
        buf.next_seq.store(u64::MAX, Ordering::Release);
        assert!(
            buf.record_ordinary(LEVEL_INFO, EVENT_STAGE, b"nope")
                .is_none()
        );
        assert_eq!(buf.ordinary_len(), 0);
        assert!(buf.ordinary_record(0).is_none());
        assert!(buf.record_fatal(EVENT_PANIC, b"nope").is_none());
        assert!(buf.fatal_record().is_none());
    }

    #[test]
    fn nmi_emergency_slot_handles_reentrancy_without_corruption() {
        let slot = NmiEmergencySlot::new();
        assert!(slot.committed_record().is_none());
        assert!(slot.record_nmi(0x1111, 0x2222));
        assert!(!slot.record_nmi(0x3333, 0x4444));
        assert_eq!(slot.reentrant_count(), 1);
        let rec = slot.committed_record().unwrap();
        assert_eq!(rec.event_id, EVENT_NMI);
        assert_eq!(&rec.payload[0..8], &0x1111u64.to_le_bytes());
        assert_eq!(&rec.payload[8..16], &0x2222u64.to_le_bytes());
    }

    #[test]
    fn diag_buffer_concurrent_writers_and_readers_preserve_invariants() {
        extern crate std;
        use std::collections::HashSet;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering as StdOrdering};
        use std::thread;

        let buf = Arc::new(DiagBuffer::new());
        let done = Arc::new(AtomicBool::new(false));
        let mut handles = std::vec::Vec::new();

        // 8 concurrent ordinary writers attempting 16 records each (128 > 63 capacity).
        for tid in 0u8..8 {
            let b = Arc::clone(&buf);
            handles.push(thread::spawn(move || {
                let mut local_seqs = std::vec::Vec::new();
                for iter in 0u8..16 {
                    let msg = [b'W', b'0' + tid, b'0' + (iter % 10)];
                    if let Some(rec) = b.record_ordinary(LEVEL_INFO, EVENT_STAGE, &msg) {
                        local_seqs.push(rec.sequence);
                    }
                }
                local_seqs
            }));
        }

        // 2 concurrent fatal writers racing first-fatal-wins.
        let mut fatal_handles = std::vec::Vec::new();
        for fid in 0u8..2 {
            let b = Arc::clone(&buf);
            fatal_handles.push(thread::spawn(move || {
                let msg = [b'F', b'0' + fid];
                b.record_fatal(EVENT_PANIC, &msg)
            }));
        }

        // 2 concurrent readers verifying no partially initialized records are ever observed.
        let mut reader_handles = std::vec::Vec::new();
        for _ in 0..2 {
            let b = Arc::clone(&buf);
            let d = Arc::clone(&done);
            reader_handles.push(thread::spawn(move || {
                while !d.load(StdOrdering::Acquire) {
                    assert!(b.ordinary_len() <= DIAG_ORDINARY_CAPACITY);
                    for i in 0..DIAG_ORDINARY_CAPACITY {
                        if let Some(rec) = b.ordinary_record(i) {
                            assert_eq!(rec.level, LEVEL_INFO);
                            assert_eq!(rec.event_id, EVENT_STAGE);
                            assert_ne!(rec.sequence, 0);
                            assert_eq!(rec.payload_len, 3);
                            assert_eq!(rec.payload[0], b'W');
                        }
                    }
                    if let Some(f) = b.fatal_record() {
                        assert_eq!(f.level, LEVEL_FATAL);
                        assert_eq!(f.event_id, EVENT_PANIC);
                        assert_ne!(f.sequence, 0);
                        assert_eq!(f.payload_len, 2);
                        assert_eq!(f.payload[0], b'F');
                    }
                    thread::yield_now();
                }
            }));
        }

        let mut writer_seqs = HashSet::new();
        for h in handles {
            for seq in h.join().unwrap() {
                assert!(writer_seqs.insert(seq), "duplicate writer sequence {seq}");
            }
        }
        let mut fatal_wins = 0usize;
        let mut winning_fatal = None;
        for h in fatal_handles {
            if let Some(rec) = h.join().unwrap() {
                fatal_wins += 1;
                winning_fatal = Some(rec);
            }
        }
        done.store(true, StdOrdering::Release);
        for h in reader_handles {
            h.join().unwrap();
        }

        assert_eq!(fatal_wins, 1);
        let fatal = buf.fatal_record().unwrap();
        assert_eq!(Some(fatal), winning_fatal);
        assert!(!writer_seqs.contains(&fatal.sequence));

        let mut slot_seqs = HashSet::new();
        for i in 0..DIAG_ORDINARY_CAPACITY {
            if let Some(rec) = buf.ordinary_record(i) {
                assert_eq!(rec.payload_len, 3);
                assert_eq!(rec.payload[0], b'W');
                assert!(slot_seqs.insert(rec.sequence));
            }
        }
        assert_eq!(slot_seqs.len(), buf.ordinary_len());
        assert!(slot_seqs.len() <= DIAG_ORDINARY_CAPACITY);
        assert_eq!(slot_seqs, writer_seqs);
    }
}
