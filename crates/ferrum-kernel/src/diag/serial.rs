// SPDX-License-Identifier: GPL-2.0-or-later

//! Bounded COM1 (16550) polling backend for early WP-02 diagnostics.
//!
//! Uses a finite polling budget so an absent or unresponsive UART never blocks
//! Kernel progress.

use super::buffer::DiagRecord;

pub const COM1_PORT: u16 = 0x3F8;
pub const COM1_POLL_BUDGET: usize = 10_000;

/// Minimal byte-port I/O abstraction for host testing.
pub trait SerialPortIo {
    fn read_u8(&self, port: u16) -> u8;
    fn write_u8(&self, port: u16, val: u8);
}

#[cfg(target_arch = "x86_64")]
pub struct X86PortIo;

#[cfg(target_arch = "x86_64")]
impl SerialPortIo for X86PortIo {
    fn read_u8(&self, port: u16) -> u8 {
        let val: u8;
        // SAFETY: Caller uses validated legacy COM1 I/O port range.
        unsafe {
            core::arch::asm!("in al, dx", out("al") val, in("dx") port, options(nomem, nostack, preserves_flags));
        }
        val
    }

    fn write_u8(&self, port: u16, val: u8) {
        // SAFETY: Caller uses validated legacy COM1 I/O port range.
        unsafe {
            core::arch::asm!("out dx, al", in("dx") port, in("al") val, options(nomem, nostack, preserves_flags));
        }
    }
}

/// Bounded COM1 16550 UART driver.
pub struct Com1<IO: SerialPortIo> {
    io: IO,
    base: u16,
    available: bool,
}

impl<IO: SerialPortIo> Com1<IO> {
    pub const fn new(io: IO, base: u16) -> Self {
        Self {
            io,
            base,
            available: false,
        }
    }

    /// Initializes 16550 COM1 (115200 8N1, IRQs disabled). Returns `false` if
    /// floating bus (`0xFF`) indicates no UART is present.
    pub fn init(&mut self) -> bool {
        self.io.write_u8(self.base + 1, 0x00); // Disable interrupts
        self.io.write_u8(self.base + 3, 0x80); // Enable DLAB
        self.io.write_u8(self.base, 0x01); // 115200 baud low
        self.io.write_u8(self.base + 1, 0x00); // high
        self.io.write_u8(self.base + 3, 0x03); // 8N1
        self.io.write_u8(self.base + 2, 0xC7); // Enable FIFO, clear
        self.io.write_u8(self.base + 4, 0x0B); // RTS/DSR set

        // Detect absent floating UART bus.
        let lsr = self.io.read_u8(self.base + 5);
        self.available = lsr != 0xFF;
        self.available
    }

    pub const fn is_available(&self) -> bool {
        self.available
    }

    /// Writes `bytes` with a finite per-byte TX-empty polling budget.
    pub fn write_bytes(&self, bytes: &[u8]) -> bool {
        if !self.available {
            return false;
        }
        for &b in bytes {
            let mut ready = false;
            for _ in 0..COM1_POLL_BUDGET {
                if (self.io.read_u8(self.base + 5) & 0x20) != 0 {
                    ready = true;
                    break;
                }
            }
            if !ready {
                return false;
            }
            self.io.write_u8(self.base, b);
        }
        true
    }

    /// Formats a bounded diagnostic line and attempts best-effort serial output.
    pub fn write_record(&self, rec: &DiagRecord) -> bool {
        if !self.available {
            return false;
        }
        let prefix = match rec.level {
            1 => b"[INFO] " as &[u8],
            2 => b"[WARN] ",
            3 => b"[FATAL] ",
            _ => b"[DIAG] ",
        };
        let len = (rec.payload_len as usize).min(rec.payload.len());
        self.write_bytes(prefix)
            && self.write_bytes(&rec.payload[..len])
            && self.write_bytes(b"\r\n")
    }
}

#[cfg(test)]
mod tests {
    use core::cell::Cell;

    use super::*;
    use crate::diag::buffer::{EVENT_STAGE, LEVEL_INFO};

    struct MockIo {
        lsr: u8,
        reads: Cell<usize>,
        writes: Cell<usize>,
    }

    impl SerialPortIo for MockIo {
        fn read_u8(&self, _port: u16) -> u8 {
            self.reads.set(self.reads.get() + 1);
            self.lsr
        }
        fn write_u8(&self, _port: u16, _val: u8) {
            self.writes.set(self.writes.get() + 1);
        }
    }

    #[test]
    fn com1_absent_or_timeout_is_bounded() {
        let mut absent = Com1::new(
            MockIo {
                lsr: 0xFF,
                reads: Cell::new(0),
                writes: Cell::new(0),
            },
            COM1_PORT,
        );
        assert!(!absent.init());
        let rec = DiagRecord::from_bytes(1, LEVEL_INFO, EVENT_STAGE, b"hi", false);
        assert!(!absent.write_record(&rec));

        // Present but TX never ready -> bounded by COM1_POLL_BUDGET.
        let mut stuck = Com1::new(
            MockIo {
                lsr: 0x00,
                reads: Cell::new(0),
                writes: Cell::new(0),
            },
            COM1_PORT,
        );
        assert!(stuck.init());
        assert!(!stuck.write_bytes(b"A"));
        assert_eq!(stuck.io.reads.get(), 1 + COM1_POLL_BUDGET);
    }
}
