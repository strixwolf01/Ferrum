// SPDX-License-Identifier: GPL-2.0-or-later

//! Fixed-capacity 64 × 128-byte diagnostic ring/buffer, reserved Fatal slot,
//! and lock-free NMI emergency slot.

use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};

pub const DIAG_TOTAL_RECORDS: usize = 64;
pub const DIAG_ORDINARY_CAPACITY: usize = 63;
pub const DIAG_FATAL_SLOT: usize = 63;
pub const DIAG_PAYLOAD_MAX: usize = 112;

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

/// Fixed 128-byte diagnostic record (`repr(C)`).
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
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
pub struct DiagBuffer {
    records: UnsafeCell<[DiagRecord; DIAG_TOTAL_RECORDS]>,
    ordinary_count: AtomicU8,
    overflowed: AtomicBool,
    fatal_claimed: AtomicBool,
    next_seq: AtomicU64,
}

// SAFETY: Single-core WP-02 boot (`IF=0`), Fatal slot uses `fatal_claimed` CAS
// independently of ordinary slots, and NMI never touches `DiagBuffer`.
unsafe impl Sync for DiagBuffer {}

impl DiagBuffer {
    pub const fn new() -> Self {
        Self {
            records: UnsafeCell::new([DiagRecord::empty(); DIAG_TOTAL_RECORDS]),
            ordinary_count: AtomicU8::new(0),
            overflowed: AtomicBool::new(false),
            fatal_claimed: AtomicBool::new(false),
            next_seq: AtomicU64::new(1),
        }
    }

    fn alloc_seq(&self) -> u64 {
        loop {
            let cur = self.next_seq.load(Ordering::Relaxed);
            let Some(next) = cur.checked_add(1) else {
                return u64::MAX;
            };
            if self
                .next_seq
                .compare_exchange_weak(cur, next, Ordering::Relaxed, Ordering::Relaxed)
                .is_ok()
            {
                return cur;
            }
        }
    }

    /// Appends an ordinary record if capacity (`63`) remains; never overwrites.
    pub fn record_ordinary(&self, level: u8, event_id: u16, msg: &[u8]) -> Option<DiagRecord> {
        let idx = self.ordinary_count.load(Ordering::Acquire) as usize;
        if idx >= DIAG_ORDINARY_CAPACITY {
            self.overflowed.store(true, Ordering::Release);
            return None;
        }
        let seq = self.alloc_seq();
        let rec = DiagRecord::from_bytes(seq, level, event_id, msg, false);
        // SAFETY: Single ordinary writer on WP-02 boot core (`idx < 63`).
        unsafe {
            (*self.records.get())[idx] = rec;
        }
        self.ordinary_count
            .store((idx + 1) as u8, Ordering::Release);
        Some(rec)
    }

    /// Claims the reserved Fatal slot (`63`) once; independent of ordinary slots.
    pub fn record_fatal(&self, event_id: u16, msg: &[u8]) -> Option<DiagRecord> {
        if self
            .fatal_claimed
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return None;
        }
        let seq = self.alloc_seq();
        let ovf = self.overflowed.load(Ordering::Acquire);
        let rec = DiagRecord::from_bytes(seq, LEVEL_FATAL, event_id, msg, ovf);
        // SAFETY: Exclusive owner of slot 63 after `fatal_claimed` CAS.
        unsafe {
            (*self.records.get())[DIAG_FATAL_SLOT] = rec;
        }
        Some(rec)
    }

    pub fn ordinary_len(&self) -> usize {
        self.ordinary_count.load(Ordering::Acquire) as usize
    }

    pub fn is_overflowed(&self) -> bool {
        self.overflowed.load(Ordering::Acquire)
    }

    pub fn fatal_record(&self) -> Option<DiagRecord> {
        if self.fatal_claimed.load(Ordering::Acquire) {
            // SAFETY: Slot 63 is immutable once `fatal_claimed` is true.
            Some(unsafe { (*self.records.get())[DIAG_FATAL_SLOT] })
        } else {
            None
        }
    }

    pub fn ordinary_record(&self, idx: usize) -> Option<DiagRecord> {
        if idx < self.ordinary_len() {
            // SAFETY: Indices `< ordinary_len()` were committed before Release store.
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
        for i in 0..DIAG_ORDINARY_CAPACITY {
            let rec = buf.record_ordinary(LEVEL_INFO, EVENT_STAGE, b"ok").unwrap();
            assert_eq!(rec.sequence, (i + 1) as u64);
        }
        assert_eq!(buf.ordinary_len(), DIAG_ORDINARY_CAPACITY);
        assert!(!buf.is_overflowed());

        // 64th ordinary write overflows without overwriting earlier records.
        assert!(
            buf.record_ordinary(LEVEL_INFO, EVENT_STAGE, b"drop")
                .is_none()
        );
        assert!(buf.is_overflowed());
        assert_eq!(buf.ordinary_record(0).unwrap().sequence, 1);

        // Fatal slot 63 remains available even when ordinary buffer is overflowed.
        let fatal = buf.record_fatal(EVENT_PANIC, b"fatal").unwrap();
        assert_eq!(fatal.level, LEVEL_FATAL);
        assert_ne!(fatal.flags & FLAG_OVERFLOW, 0);
        assert!(buf.fatal_record().is_some());
        // Second fatal write does not overwrite first fatal record.
        assert!(buf.record_fatal(EVENT_PANIC, b"second").is_none());
    }

    #[test]
    fn nmi_emergency_slot_handles_reentrancy_without_corruption() {
        let slot = NmiEmergencySlot::new();
        assert!(slot.record_nmi(0x1111, 0x2222));
        assert!(!slot.record_nmi(0x3333, 0x4444));
        assert_eq!(slot.reentrant_count(), 1);
        let rec = slot.committed_record().unwrap();
        assert_eq!(rec.event_id, EVENT_NMI);
        assert_eq!(&rec.payload[0..8], &0x1111u64.to_le_bytes());
        assert_eq!(&rec.payload[8..16], &0x2222u64.to_le_bytes());
    }
}
