// SPDX-License-Identifier: GPL-2.0-or-later

//! 8254 PIT Channel 0 periodic timer driver (`100 Hz` default).

pub const PIT_CHANNEL0_DATA: u16 = 0x40;
pub const PIT_COMMAND: u16 = 0x43;

pub const PIT_BASE_HZ: u32 = 1_193_182;
pub const PIT_DEFAULT_HZ: u32 = 100;
pub const PIT_MIN_HZ: u32 = 19;
pub const PIT_MAX_HZ: u32 = 10_000;

const PIT_CMD_CH0_MODE2: u8 = 0x34; // Channel 0, lobyte/hibyte, rate generator (mode 2)
const PIT_CMD_LATCH_CH0: u8 = 0x00;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PitError {
    UnsupportedFrequency,
    TimerNotResponding,
}

/// Minimal byte-port I/O trait for host testing.
pub trait PitPortIo {
    fn read_u8(&self, port: u16) -> u8;
    fn write_u8(&self, port: u16, val: u8);
}

#[cfg(target_arch = "x86_64")]
pub struct X86PitIo;

#[cfg(target_arch = "x86_64")]
impl PitPortIo for X86PitIo {
    fn read_u8(&self, port: u16) -> u8 {
        let val: u8;
        // SAFETY: Validated 8254 PIT I/O ports (`0x40`, `0x43`).
        unsafe {
            core::arch::asm!("in al, dx", out("al") val, in("dx") port, options(nomem, nostack, preserves_flags));
        }
        val
    }

    fn write_u8(&self, port: u16, val: u8) {
        // SAFETY: Validated 8254 PIT I/O ports (`0x40`, `0x43`).
        unsafe {
            core::arch::asm!("out dx, al", in("dx") port, in("al") val, options(nomem, nostack, preserves_flags));
        }
    }
}

/// Computes the nearest 16-bit PIT divisor and nominal nanoseconds per tick for `hz`.
pub const fn compute_pit_divisor(hz: u32) -> Result<(u16, u64), PitError> {
    if hz < PIT_MIN_HZ || hz > PIT_MAX_HZ {
        return Err(PitError::UnsupportedFrequency);
    }
    let hz_u64 = hz as u64;
    let div = ((PIT_BASE_HZ as u64) + (hz_u64 / 2)) / hz_u64;
    if div == 0 || div > 0xFFFF {
        return Err(PitError::UnsupportedFrequency);
    }
    let ns_per_tick = 1_000_000_000u64 / hz_u64;
    Ok((div as u16, ns_per_tick))
}

pub struct PitTimer<IO: PitPortIo> {
    io: IO,
}

impl<IO: PitPortIo> PitTimer<IO> {
    pub const fn new(io: IO) -> Self {
        Self { io }
    }

    /// Programs Channel 0 in periodic rate-generator mode and verifies counter response
    /// (fails closed if counter reads `0xFFFF` floating-bus / unresponsive).
    pub fn init_periodic(&self, hz: u32) -> Result<u64, PitError> {
        let (divisor, ns_per_tick) = compute_pit_divisor(hz)?;
        self.io.write_u8(PIT_COMMAND, PIT_CMD_CH0_MODE2);
        self.io.write_u8(PIT_CHANNEL0_DATA, (divisor & 0xFF) as u8);
        self.io
            .write_u8(PIT_CHANNEL0_DATA, ((divisor >> 8) & 0xFF) as u8);

        let count = self.read_counter();
        if count == 0xFFFF || count > divisor {
            return Err(PitError::TimerNotResponding);
        }
        Ok(ns_per_tick)
    }

    pub fn read_counter(&self) -> u16 {
        self.io.write_u8(PIT_COMMAND, PIT_CMD_LATCH_CH0);
        let lo = self.io.read_u8(PIT_CHANNEL0_DATA) as u16;
        let hi = self.io.read_u8(PIT_CHANNEL0_DATA) as u16;
        (hi << 8) | lo
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::RefCell;

    struct MockPitIo {
        counter_bytes: [u8; 2],
        writes: RefCell<[u8; 3]>,
        idx: RefCell<usize>,
    }

    impl MockPitIo {
        fn new(count: u16) -> Self {
            Self {
                counter_bytes: [(count & 0xFF) as u8, (count >> 8) as u8],
                writes: RefCell::new([0; 3]),
                idx: RefCell::new(0),
            }
        }
    }

    impl PitPortIo for MockPitIo {
        fn read_u8(&self, _port: u16) -> u8 {
            let mut i = self.idx.borrow_mut();
            let v = self.counter_bytes[*i % 2];
            *i += 1;
            v
        }

        fn write_u8(&self, _port: u16, val: u8) {
            let mut i = self.idx.borrow_mut();
            if *i < 3 {
                self.writes.borrow_mut()[*i] = val;
                *i += 1;
            } else {
                *i = 0;
            }
        }
    }

    #[test]
    fn pit_divisor_validation_and_unresponsive_detection() {
        assert_eq!(compute_pit_divisor(0), Err(PitError::UnsupportedFrequency));
        assert_eq!(compute_pit_divisor(18), Err(PitError::UnsupportedFrequency));
        assert_eq!(
            compute_pit_divisor(10_001),
            Err(PitError::UnsupportedFrequency)
        );
        assert_eq!(compute_pit_divisor(PIT_MIN_HZ), Ok((62_799, 52_631_578)));
        assert_eq!(compute_pit_divisor(PIT_MAX_HZ), Ok((119, 100_000)));

        let (div, ns) = compute_pit_divisor(100).unwrap();
        assert_eq!(div, 11_932);
        assert_eq!(ns, 10_000_000);

        // Verify 11_932 is the closest representable PIT divisor to 100 Hz.
        let err_chosen = (PIT_BASE_HZ as i64 - (div as i64) * 100).abs();
        let err_lo = (PIT_BASE_HZ as i64 - ((div - 1) as i64) * 100).abs();
        let err_hi = (PIT_BASE_HZ as i64 - ((div + 1) as i64) * 100).abs();
        assert!(err_chosen <= err_lo && err_chosen <= err_hi);

        let pit_ok = PitTimer::new(MockPitIo::new(11_900));
        assert_eq!(pit_ok.init_periodic(100), Ok(10_000_000));

        let pit_bad = PitTimer::new(MockPitIo::new(0xFFFF));
        assert_eq!(
            pit_bad.init_periodic(100),
            Err(PitError::TimerNotResponding)
        );
    }
}
