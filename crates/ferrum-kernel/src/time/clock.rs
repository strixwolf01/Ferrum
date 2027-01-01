// SPDX-License-Identifier: GPL-2.0-or-later

//! Monotonic Kernel clock interface (`TIME-001`).
//!
//! Units: nanoseconds since timer initialization (`u64`, ~584.9 years before saturation).
//! Time never moves backwards; wall-clock time is not represented here.

use core::sync::atomic::{AtomicU64, Ordering};

/// Monotonic timestamp in nanoseconds.
#[repr(transparent)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct MonotonicInstant(u64);

impl MonotonicInstant {
    pub const ZERO: Self = Self(0);
    pub const MAX: Self = Self(u64::MAX);

    pub const fn from_nanos(ns: u64) -> Self {
        Self(ns)
    }

    pub const fn as_nanos(self) -> u64 {
        self.0
    }

    pub const fn checked_add_ns(self, delta_ns: u64) -> Option<Self> {
        match self.0.checked_add(delta_ns) {
            Some(v) => Some(Self(v)),
            None => None,
        }
    }

    pub const fn saturating_add_ns(self, delta_ns: u64) -> Self {
        Self(self.0.saturating_add(delta_ns))
    }

    pub const fn saturating_duration_since(self, earlier: Self) -> u64 {
        self.0.saturating_sub(earlier.0)
    }

    pub const fn has_reached(self, deadline: Self) -> bool {
        self.0 >= deadline.0
    }
}

/// Lock-free single-core monotonic clock updated by timer IRQ (and optionally
/// refined by a calibrated Invariant TSC) and readable from Kernel context.
pub struct MonotonicClock {
    ticks: AtomicU64,
    ns_per_tick: AtomicU64,
    last_ns: AtomicU64,
    tsc_hz: AtomicU64,
    tsc_base: AtomicU64,
    tsc_base_ns: AtomicU64,
}

impl MonotonicClock {
    pub const fn new(ns_per_tick: u64) -> Self {
        Self {
            ticks: AtomicU64::new(0),
            ns_per_tick: AtomicU64::new(ns_per_tick),
            last_ns: AtomicU64::new(0),
            tsc_hz: AtomicU64::new(0),
            tsc_base: AtomicU64::new(0),
            tsc_base_ns: AtomicU64::new(0),
        }
    }

    pub fn configure_ns_per_tick(&self, ns_per_tick: u64) {
        self.ns_per_tick.store(ns_per_tick, Ordering::Release);
    }

    /// Enables Invariant-TSC monotonic refinement after frequency verification.
    pub fn configure_invariant_tsc(&self, tsc_hz: u64, base_tsc: u64) {
        if tsc_hz == 0 {
            return;
        }
        let base_ns = self.last_ns.load(Ordering::Acquire);
        self.tsc_base.store(base_tsc, Ordering::Release);
        self.tsc_base_ns.store(base_ns, Ordering::Release);
        self.tsc_hz.store(tsc_hz, Ordering::Release);
    }

    pub fn has_invariant_tsc(&self) -> bool {
        self.tsc_hz.load(Ordering::Acquire) != 0
    }

    /// Computes a non-decreasing monotonic instant from a raw TSC sample when
    /// calibrated Invariant TSC is enabled; falls back to tick-based `now()` otherwise.
    pub fn now_with_tsc(&self, raw_tsc: u64) -> MonotonicInstant {
        let hz = self.tsc_hz.load(Ordering::Acquire);
        if hz == 0 {
            return self.now();
        }
        let base_tsc = self.tsc_base.load(Ordering::Acquire);
        let base_ns = self.tsc_base_ns.load(Ordering::Acquire);
        let delta_cycles = raw_tsc.saturating_sub(base_tsc);
        let delta_ns = ((delta_cycles as u128).saturating_mul(1_000_000_000u128) / (hz as u128))
            .min(u64::MAX as u128) as u64;
        let candidate = base_ns.saturating_add(delta_ns);
        let prev = self.last_ns.fetch_max(candidate, Ordering::AcqRel);
        MonotonicInstant::from_nanos(if candidate > prev { candidate } else { prev })
    }

    /// Advances the monotonic clock by one timer tick from hard IRQ context.
    /// Returns `(new_tick, new_ns)` while guaranteeing `last_ns` never decreases.
    pub fn advance_tick(&self) -> (u64, u64) {
        let tick = self.ticks.fetch_add(1, Ordering::AcqRel).saturating_add(1);
        let step = self.ns_per_tick.load(Ordering::Acquire);
        let candidate = tick.saturating_mul(step);
        let prev = self.last_ns.fetch_max(candidate, Ordering::AcqRel);
        let actual = if candidate > prev { candidate } else { prev };
        (tick, actual)
    }

    /// Reads the current monotonic instant safely from ordinary Kernel context.
    pub fn now(&self) -> MonotonicInstant {
        MonotonicInstant::from_nanos(self.last_ns.load(Ordering::Acquire))
    }

    pub fn ticks(&self) -> u64 {
        self.ticks.load(Ordering::Acquire)
    }

    pub fn ns_per_tick(&self) -> u64 {
        self.ns_per_tick.load(Ordering::Acquire)
    }
}

/// Global Kernel monotonic clock (`10 ms` per tick at `100 Hz` PIT).
pub static MONOTONIC_CLOCK: MonotonicClock = MonotonicClock::new(10_000_000);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monotonic_clock_never_regresses_and_handles_saturation() {
        let clk = MonotonicClock::new(10_000_000);
        assert_eq!(clk.now(), MonotonicInstant::ZERO);

        let (t1, n1) = clk.advance_tick();
        let (t2, n2) = clk.advance_tick();
        assert_eq!(t1, 1);
        assert_eq!(t2, 2);
        assert_eq!(n1, 10_000_000);
        assert_eq!(n2, 20_000_000);
        assert!(clk.now() >= MonotonicInstant::from_nanos(n1));

        let max = MonotonicInstant::MAX;
        assert_eq!(max.checked_add_ns(1), None);
        assert_eq!(max.saturating_add_ns(1), MonotonicInstant::MAX);
        assert_eq!(
            MonotonicInstant::from_nanos(50)
                .saturating_duration_since(MonotonicInstant::from_nanos(100)),
            0
        );
        assert!(MonotonicInstant::from_nanos(100).has_reached(MonotonicInstant::from_nanos(100)));

        // Invariant TSC refinement stays strictly monotonic under forward & backward samples.
        assert!(!clk.has_invariant_tsc());
        clk.configure_invariant_tsc(1_000_000_000, 10_000); // 1 ns per cycle
        assert!(clk.has_invariant_tsc());
        let t_a = clk.now_with_tsc(15_000);
        let t_b = clk.now_with_tsc(12_000); // backward jitter
        let t_c = clk.now_with_tsc(5_000); // before base
        assert!(t_a >= MonotonicInstant::from_nanos(20_000_000));
        assert!(t_b >= t_a);
        assert!(t_c >= t_b);
    }
}
