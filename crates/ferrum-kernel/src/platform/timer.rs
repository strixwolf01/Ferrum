// SPDX-License-Identifier: GPL-2.0-or-later

//! Bounded PIT Channel 2 calibration for Local APIC timer and Invariant TSC assessment (`WP-14`).
//!
//! Never assumes TSC is invariant merely because `RDTSC` exists. If calibration fails or
//! `CPUID.80000007H:EDX[8]` is absent, reports fallback explicitly.

use super::apic::{LocalApic, Mmio32, PlatformCpuCaps};

pub const PIT_CH2_DATA: u16 = 0x42;
pub const PIT_CMD: u16 = 0x43;
pub const PIT_CH2_GATE_PORT: u16 = 0x61;

const PIT_BASE_HZ: u64 = 1_193_182;
/// 10 ms calibration window (`11_932` PIT ticks at `1_193_182 Hz`).
const CALIBRATION_WINDOW_DIVISOR: u16 = 11_932;
/// Bounded poll iteration limit so dead/emulated PIT Ch2 fails closed.
const MAX_POLL_ITERS: u32 = 5_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimerCalError {
    PitWindowTimeout,
    LapicUnresponsive,
    CountOutOfRange,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TscAssessment {
    /// `CPUID.80000007H:EDX[8]` == 1 and calibrated via `CPUID.15H` crystal clock.
    InvariantCrystal { hz: u64 },
    /// `CPUID.80000007H:EDX[8]` == 1 and calibrated via bounded 10 ms PIT Ch2 window.
    InvariantPitCalibrated { hz: u64 },
    /// `RDTSC` present or absent without Invariant TSC guarantee; tick fallback retained.
    NonInvariantFallback,
    /// `Invariant TSC` reported, but frequency could not be calibrated safely.
    InvariantUncalibratedFallback,
}

pub trait PitCh2Io {
    fn read_u8(&self, port: u16) -> u8;
    fn write_u8(&self, port: u16, val: u8);
    fn read_tsc(&self) -> u64;
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub struct X86PitCh2Io;

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
impl PitCh2Io for X86PitCh2Io {
    fn read_u8(&self, port: u16) -> u8 {
        let val: u8;
        // SAFETY: Validated PIT Channel 2 / speaker-gate ports (`0x42`, `0x43`, `0x61`).
        unsafe {
            core::arch::asm!("in al, dx", out("al") val, in("dx") port, options(nomem, nostack, preserves_flags));
        }
        val
    }

    fn write_u8(&self, port: u16, val: u8) {
        // SAFETY: Validated PIT Channel 2 / speaker-gate ports (`0x42`, `0x43`, `0x61`).
        unsafe {
            core::arch::asm!("out dx, al", in("dx") port, in("al") val, options(nomem, nostack, preserves_flags));
        }
    }

    fn read_tsc(&self) -> u64 {
        let lo: u32;
        let hi: u32;
        // SAFETY: Serialized `RDTSC` via `lfence` is safe in ring 0 (SSE2 always present on x86_64 baseline).
        unsafe {
            core::arch::asm!("lfence", "rdtsc", out("eax") lo, out("edx") hi, options(nomem, nostack, preserves_flags));
        }
        ((hi as u64) << 32) | (lo as u64)
    }
}

/// Runs one bounded 10 ms PIT Channel 2 Mode 0 one-shot window, invoking `start` and `end`.
fn run_pit_ch2_window<P: PitCh2Io>(
    pit: &P,
    on_start: impl FnOnce(&P),
    on_end: impl FnOnce(&P),
) -> Result<(), TimerCalError> {
    let gate = pit.read_u8(PIT_CH2_GATE_PORT);
    // Gate Ch2 enabled (bit 0 = 1), speaker output disabled (bit 1 = 0).
    let gate_armed = (gate & 0xFC) | 0x01;
    pit.write_u8(PIT_CH2_GATE_PORT, gate_armed & !0x01);
    // Channel 2, lobyte/hibyte, Mode 0 (interrupt on terminal count).
    pit.write_u8(PIT_CMD, 0xB0);
    pit.write_u8(PIT_CH2_DATA, (CALIBRATION_WINDOW_DIVISOR & 0xFF) as u8);
    pit.write_u8(
        PIT_CH2_DATA,
        ((CALIBRATION_WINDOW_DIVISOR >> 8) & 0xFF) as u8,
    );
    on_start(pit);
    // Rising edge on gate starts countdown.
    pit.write_u8(PIT_CH2_GATE_PORT, gate_armed);

    let mut expired = false;
    for _ in 0..MAX_POLL_ITERS {
        if (pit.read_u8(PIT_CH2_GATE_PORT) & 0x20) != 0 {
            expired = true;
            break;
        }
    }
    on_end(pit);
    // Restore original gate state cleanly.
    pit.write_u8(PIT_CH2_GATE_PORT, gate);
    if !expired {
        return Err(TimerCalError::PitWindowTimeout);
    }
    Ok(())
}

/// Calibrates the Local APIC periodic timer initial count for a 10 ms (`100 Hz`) tick
/// using the bounded 10 ms PIT Channel 2 window.
pub fn calibrate_lapic_timer<M: Mmio32, P: PitCh2Io>(
    lapic: &LocalApic<M>,
    pit: &P,
) -> Result<u32, TimerCalError> {
    lapic.stop_timer();
    let mut after: u32 = 0;
    run_pit_ch2_window(
        pit,
        |_| lapic.arm_timer_oneshot_masked(u32::MAX),
        |_| after = lapic.read_timer_current(),
    )?;
    lapic.stop_timer();
    if after == u32::MAX || after == 0 {
        return Err(TimerCalError::LapicUnresponsive);
    }
    let elapsed_ticks = u32::MAX - after;
    // Sanity bound: reject implausibly tiny (< 100) or saturated counts.
    if elapsed_ticks < 100 {
        return Err(TimerCalError::CountOutOfRange);
    }
    // Scale exact elapsed count from actual PIT window (`CALIBRATION_WINDOW_DIVISOR / PIT_BASE_HZ`).
    let scaled = ((elapsed_ticks as u128) * (PIT_BASE_HZ as u128))
        / ((CALIBRATION_WINDOW_DIVISOR as u128) * 100u128);
    if scaled < 100 || scaled > u32::MAX as u128 {
        return Err(TimerCalError::CountOutOfRange);
    }
    Ok(scaled as u32)
}

/// Assesses TSC stability and calibrates frequency only when `Invariant TSC` is present.
pub fn assess_and_calibrate_tsc<P: PitCh2Io>(caps: &PlatformCpuCaps, pit: &P) -> TscAssessment {
    if !caps.has_tsc || !caps.has_invariant_tsc {
        return TscAssessment::NonInvariantFallback;
    }
    if let Some(hz) = caps.crystal_tsc_hz {
        return TscAssessment::InvariantCrystal { hz };
    }
    let mut t0 = 0u64;
    let mut t1 = 0u64;
    if run_pit_ch2_window(pit, |p| t0 = p.read_tsc(), |p| t1 = p.read_tsc()).is_err() {
        return TscAssessment::InvariantUncalibratedFallback;
    }
    let delta = t1.wrapping_sub(t0);
    if delta < 1_000 {
        return TscAssessment::InvariantUncalibratedFallback;
    }
    let hz = ((delta as u128) * (PIT_BASE_HZ as u128)) / (CALIBRATION_WINDOW_DIVISOR as u128);
    if !(100_000..=20_000_000_000).contains(&hz) {
        return TscAssessment::InvariantUncalibratedFallback;
    }
    TscAssessment::InvariantPitCalibrated { hz: hz as u64 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::apic::{PlatformCpuSnapshot, parse_platform_cpu_caps};
    use core::cell::{Cell, RefCell};

    struct MockPitCh2 {
        timeout: bool,
        polls: Cell<u32>,
        tsc: Cell<u64>,
        tsc_step: u64,
    }
    impl PitCh2Io for MockPitCh2 {
        fn read_u8(&self, port: u16) -> u8 {
            if port == PIT_CH2_GATE_PORT {
                let p = self.polls.get();
                self.polls.set(p + 1);
                if !self.timeout && p >= 2 { 0x20 } else { 0x01 }
            } else {
                0
            }
        }
        fn write_u8(&self, _port: u16, _val: u8) {}
        fn read_tsc(&self) -> u64 {
            let v = self.tsc.get();
            self.tsc.set(v + self.tsc_step);
            v
        }
    }

    struct MockLapicMmio {
        cur: RefCell<u32>,
    }
    impl Mmio32 for MockLapicMmio {
        fn read_u32(&self, offset: usize) -> u32 {
            if offset == super::super::apic::LAPIC_REG_TIMER_CUR {
                *self.cur.borrow()
            } else {
                0
            }
        }
        fn write_u32(&self, _offset: usize, _val: u32) {}
    }

    #[test]
    fn lapic_and_tsc_calibration_and_fallback() {
        let lapic_ok = LocalApic::new(MockLapicMmio {
            cur: RefCell::new(u32::MAX - 625_000),
        });
        let pit_ok = MockPitCh2 {
            timeout: false,
            polls: Cell::new(0),
            tsc: Cell::new(1000),
            tsc_step: 25_000_000,
        };
        let count = calibrate_lapic_timer(&lapic_ok, &pit_ok).unwrap();
        assert!((624_000..=626_000).contains(&count));

        let pit_to = MockPitCh2 {
            timeout: true,
            polls: Cell::new(0),
            tsc: Cell::new(0),
            tsc_step: 0,
        };
        assert_eq!(
            calibrate_lapic_timer(&lapic_ok, &pit_to),
            Err(TimerCalError::PitWindowTimeout)
        );

        let lapic_dead = LocalApic::new(MockLapicMmio {
            cur: RefCell::new(u32::MAX),
        });
        assert_eq!(
            calibrate_lapic_timer(
                &lapic_dead,
                &MockPitCh2 {
                    timeout: false,
                    polls: Cell::new(0),
                    tsc: Cell::new(0),
                    tsc_step: 0,
                }
            ),
            Err(TimerCalError::LapicUnresponsive)
        );

        // Non-invariant TSC (like qemu64) must NEVER claim calibrated.
        let mut s = PlatformCpuSnapshot {
            max_basic_leaf: 0x0D,
            max_ext_leaf: 0x8000_0001,
            leaf1_edx: (1 << 9) | (1 << 4),
            leaf1_ecx: 0,
            leaf7_ebx: 0,
            leaf15_eax: 0,
            leaf15_ebx: 0,
            leaf15_ecx: 0,
            leaf16_eax: 0,
            ext1_edx: 0,
            ext7_edx: 0,
            apic_base_msr: 0xFEE0_0000 | (1 << 11) | (1 << 8),
            pat_msr: 0,
        };
        assert_eq!(
            assess_and_calibrate_tsc(&parse_platform_cpu_caps(&s), &pit_ok),
            TscAssessment::NonInvariantFallback
        );
        // With Invariant TSC and no leaf 15H -> PIT Ch2 calibration (~2.5 GHz).
        s.max_ext_leaf = 0x8000_0007;
        s.ext7_edx = 1 << 8;
        match assess_and_calibrate_tsc(&parse_platform_cpu_caps(&s), &pit_ok) {
            TscAssessment::InvariantPitCalibrated { hz } => {
                assert!((2_400_000_000..=2_600_000_000).contains(&hz));
            }
            other => panic!("unexpected {other:?}"),
        }
        // With leaf 15H crystal -> uses crystal directly.
        s.max_basic_leaf = 0x15;
        s.leaf15_eax = 2;
        s.leaf15_ebx = 240;
        s.leaf15_ecx = 25_000_000;
        assert_eq!(
            assess_and_calibrate_tsc(&parse_platform_cpu_caps(&s), &pit_to),
            TscAssessment::InvariantCrystal { hz: 3_000_000_000 }
        );
    }
}
