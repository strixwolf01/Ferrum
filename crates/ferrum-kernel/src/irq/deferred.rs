// SPDX-License-Identifier: GPL-2.0-or-later

//! Bounded single-core deferred-work ring buffer for hard-IRQ to Kernel-context handoff.
//!
//! Synchronization model (single-core, `AC-06`):
//! - Producer (`enqueue_from_irq`) runs only in hard IRQ context (`IF=0`, or
//!   under an IRQ-disabled guard in tests) and owns `tail`.
//! - Consumer (`drain_one`) runs in ordinary Kernel context and owns `head`.
//! - Linearization: producer writes `slots[tail % CAP]` then stores `tail + 1`
//!   with `Ordering::Release`; consumer loads `tail` with `Ordering::Acquire`
//!   before reading the slot and stores `head + 1` with `Ordering::Release`.
//! - Queue full returns `Err(DeferredQueueError::Full)` and increments
//!   `overflow_count` without corrupting any queued item.

use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

pub const DEFERRED_QUEUE_CAP: usize = 64;

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeferredKind {
    Empty = 0,
    TimerTick = 1,
    StormContained = 2,
    SpuriousIrq = 3,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeferredWorkItem {
    pub kind: DeferredKind,
    pub irq: u8,
    pub tick: u64,
    pub timestamp_ns: u64,
    pub detail: u64,
}

impl DeferredWorkItem {
    pub const fn empty() -> Self {
        Self {
            kind: DeferredKind::Empty,
            irq: 0,
            tick: 0,
            timestamp_ns: 0,
            detail: 0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeferredQueueError {
    Full,
}

/// Fixed-capacity SPSC ring buffer between hard IRQ (`IF=0`) and ordinary Kernel context.
/// Atomic `enqueue_busy` / `drain_busy` flags enforce non-blocking exclusive slot access
/// so `Sync` remains sound even if called from concurrent safe Rust contexts.
pub struct DeferredQueue {
    head: AtomicUsize,
    tail: AtomicUsize,
    overflow_count: AtomicU64,
    enqueue_busy: AtomicBool,
    drain_busy: AtomicBool,
    slots: UnsafeCell<[DeferredWorkItem; DEFERRED_QUEUE_CAP]>,
}

// SAFETY: `enqueue_busy` guarantees at most one active producer mutating `tail` and
// `slots[tail % CAP]`, and `drain_busy` guarantees at most one active consumer reading
// committed slots (`Acquire` on `tail`) and advancing `head` (`Release`).
unsafe impl Sync for DeferredQueue {}

impl DeferredQueue {
    pub const fn new() -> Self {
        Self {
            head: AtomicUsize::new(0),
            tail: AtomicUsize::new(0),
            overflow_count: AtomicU64::new(0),
            enqueue_busy: AtomicBool::new(false),
            drain_busy: AtomicBool::new(false),
            slots: UnsafeCell::new([DeferredWorkItem::empty(); DEFERRED_QUEUE_CAP]),
        }
    }

    /// Bounded, non-blocking enqueue safe for hard IRQ context (`IF=0`).
    pub fn enqueue_from_irq(&self, item: DeferredWorkItem) -> Result<(), DeferredQueueError> {
        if self
            .enqueue_busy
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            self.overflow_count.fetch_add(1, Ordering::AcqRel);
            return Err(DeferredQueueError::Full);
        }
        let tail = self.tail.load(Ordering::Relaxed);
        let head = self.head.load(Ordering::Acquire);
        if tail.wrapping_sub(head) >= DEFERRED_QUEUE_CAP {
            self.overflow_count.fetch_add(1, Ordering::AcqRel);
            self.enqueue_busy.store(false, Ordering::Release);
            return Err(DeferredQueueError::Full);
        }
        let idx = tail % DEFERRED_QUEUE_CAP;
        // SAFETY: `enqueue_busy` held exclusively and `tail - head < CAP`, so consumer cannot touch `slots[idx]`.
        unsafe {
            (*self.slots.get())[idx] = item;
        }
        self.tail.store(tail.wrapping_add(1), Ordering::Release);
        self.enqueue_busy.store(false, Ordering::Release);
        Ok(())
    }

    /// Bounded, non-blocking drain of one committed item from ordinary Kernel context.
    pub fn drain_one(&self) -> Option<DeferredWorkItem> {
        if self
            .drain_busy
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            return None;
        }
        let head = self.head.load(Ordering::Relaxed);
        let tail = self.tail.load(Ordering::Acquire);
        if head == tail {
            self.drain_busy.store(false, Ordering::Release);
            return None;
        }
        let idx = head % DEFERRED_QUEUE_CAP;
        // SAFETY: `drain_busy` held exclusively and `head != tail` with `Acquire` guarantees `slots[idx]` is committed.
        let item = unsafe { (*self.slots.get())[idx] };
        self.head.store(head.wrapping_add(1), Ordering::Release);
        self.drain_busy.store(false, Ordering::Release);
        Some(item)
    }

    pub fn len(&self) -> usize {
        let tail = self.tail.load(Ordering::Acquire);
        let head = self.head.load(Ordering::Acquire);
        tail.wrapping_sub(head)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn overflow_count(&self) -> u64 {
        self.overflow_count.load(Ordering::Acquire)
    }
}

impl Default for DeferredQueue {
    fn default() -> Self {
        Self::new()
    }
}

/// Global Kernel deferred-work queue.
pub static DEFERRED_QUEUE: DeferredQueue = DeferredQueue::new();

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deferred_queue_capacity_overflow_and_fifo_order() {
        let q = DeferredQueue::new();
        assert!(q.is_empty());

        for i in 0..DEFERRED_QUEUE_CAP {
            let item = DeferredWorkItem {
                kind: DeferredKind::TimerTick,
                irq: 0,
                tick: (i + 1) as u64,
                timestamp_ns: ((i + 1) as u64) * 10_000_000,
                detail: 0,
            };
            assert!(q.enqueue_from_irq(item).is_ok());
        }
        assert_eq!(q.len(), DEFERRED_QUEUE_CAP);

        // Next enqueue overflows without corrupting earlier slots.
        let drop_item = DeferredWorkItem {
            kind: DeferredKind::TimerTick,
            irq: 0,
            tick: 999,
            timestamp_ns: 999,
            detail: 0,
        };
        assert_eq!(q.enqueue_from_irq(drop_item), Err(DeferredQueueError::Full));
        assert_eq!(q.overflow_count(), 1);
        assert_eq!(q.len(), DEFERRED_QUEUE_CAP);

        for i in 0..DEFERRED_QUEUE_CAP {
            let got = q.drain_one().unwrap();
            assert_eq!(got.tick, (i + 1) as u64);
            assert_eq!(got.kind, DeferredKind::TimerTick);
        }
        assert!(q.drain_one().is_none());
        assert!(q.is_empty());
    }

    #[test]
    fn deferred_queue_concurrent_spsc_producer_consumer() {
        extern crate std;
        use std::sync::Arc;
        use std::thread;

        let q = Arc::new(DeferredQueue::new());
        let total = 2_000u64;

        let prod_q = Arc::clone(&q);
        let producer = thread::spawn(move || {
            let mut next = 1u64;
            while next <= total {
                let item = DeferredWorkItem {
                    kind: DeferredKind::TimerTick,
                    irq: 0,
                    tick: next,
                    timestamp_ns: next * 10_000_000,
                    detail: next ^ 0xA5A5,
                };
                if prod_q.enqueue_from_irq(item).is_ok() {
                    next += 1;
                } else {
                    thread::yield_now();
                }
            }
        });

        let cons_q = Arc::clone(&q);
        let consumer = thread::spawn(move || {
            let mut expected = 1u64;
            while expected <= total {
                if let Some(item) = cons_q.drain_one() {
                    assert_eq!(item.kind, DeferredKind::TimerTick);
                    assert_eq!(item.tick, expected);
                    assert_eq!(item.timestamp_ns, expected * 10_000_000);
                    assert_eq!(item.detail, expected ^ 0xA5A5);
                    expected += 1;
                } else {
                    thread::yield_now();
                }
            }
        });

        producer.join().unwrap();
        consumer.join().unwrap();
        assert!(q.is_empty());
    }
}
