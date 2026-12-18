// SPDX-License-Identifier: GPL-2.0-or-later

//! Bounded per-source interrupt storm detector and containment policy.

use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use super::pic::PIC_IRQ_COUNT;

/// Maximum consecutive IRQs allowed on a single source without Kernel-context
/// drain progress before storm containment masks that specific IRQ line.
pub const STORM_CONSECUTIVE_THRESHOLD: u32 = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StormAction {
    Allow,
    ContainSource(u8),
    AlreadyContained,
}

/// Per-source storm tracker for `0..16` PIC IRQ lines.
pub struct StormDetector {
    consecutive: [AtomicU32; PIC_IRQ_COUNT as usize],
    contained: [AtomicBool; PIC_IRQ_COUNT as usize],
}

impl StormDetector {
    pub const fn new() -> Self {
        Self {
            consecutive: [const { AtomicU32::new(0) }; PIC_IRQ_COUNT as usize],
            contained: [const { AtomicBool::new(false) }; PIC_IRQ_COUNT as usize],
        }
    }

    /// Records one delivery for `irq` from hard IRQ context.
    /// Returns `StormAction::ContainSource(irq)` on the exact transition that breaches
    /// `STORM_CONSECUTIVE_THRESHOLD`, leaving all other IRQ lines unaffected.
    pub fn record_irq(&self, irq: u8) -> StormAction {
        let idx = irq as usize;
        if idx >= PIC_IRQ_COUNT as usize {
            return StormAction::AlreadyContained;
        }
        if self.contained[idx].load(Ordering::Acquire) {
            return StormAction::AlreadyContained;
        }
        let count = self.consecutive[idx].fetch_add(1, Ordering::AcqRel) + 1;
        if count > STORM_CONSECUTIVE_THRESHOLD {
            if !self.contained[idx].swap(true, Ordering::AcqRel) {
                return StormAction::ContainSource(irq);
            }
            return StormAction::AlreadyContained;
        }
        StormAction::Allow
    }

    /// Resets un-drained streak for `irq` when ordinary Kernel context makes drain progress.
    pub fn record_drain_progress(&self, irq: u8) {
        let idx = irq as usize;
        if idx < PIC_IRQ_COUNT as usize && !self.contained[idx].load(Ordering::Acquire) {
            self.consecutive[idx].store(0, Ordering::Release);
        }
    }

    pub fn is_contained(&self, irq: u8) -> bool {
        let idx = irq as usize;
        idx < PIC_IRQ_COUNT as usize && self.contained[idx].load(Ordering::Acquire)
    }
}

impl Default for StormDetector {
    fn default() -> Self {
        Self::new()
    }
}

pub static STORM_DETECTOR: StormDetector = StormDetector::new();

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn storm_detector_contains_only_faulty_source() {
        let det = StormDetector::new();
        for _ in 0..STORM_CONSECUTIVE_THRESHOLD {
            assert_eq!(det.record_irq(0), StormAction::Allow);
        }
        // Threshold breached on IRQ 0.
        assert_eq!(det.record_irq(0), StormAction::ContainSource(0));
        assert!(det.is_contained(0));
        // Subsequent deliveries on IRQ 0 remain contained.
        assert_eq!(det.record_irq(0), StormAction::AlreadyContained);
        // Unrelated source (IRQ 1) is completely unaffected.
        assert!(!det.is_contained(1));
        assert_eq!(det.record_irq(1), StormAction::Allow);
    }

    #[test]
    fn storm_detector_resets_when_kernel_drains() {
        let det = StormDetector::new();
        for _ in 0..20 {
            assert_eq!(det.record_irq(0), StormAction::Allow);
        }
        det.record_drain_progress(0);
        for _ in 0..STORM_CONSECUTIVE_THRESHOLD {
            assert_eq!(det.record_irq(0), StormAction::Allow);
        }
        assert!(!det.is_contained(0));
    }
}
