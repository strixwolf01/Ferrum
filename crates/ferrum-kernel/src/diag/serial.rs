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
///
/// TX availability (`available`) and RX verification (`rx_verified`) are tracked
/// independently (`FNC-V-09`): TX readiness never implies RX capability.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SerialError {
    Unavailable,
    Timeout,
    LineError,
    RxUnverified,
}

pub struct Com1<IO: SerialPortIo> {
    io: IO,
    base: u16,
    available: bool,
    rx_verified: bool,
}

impl<IO: SerialPortIo> Com1<IO> {
    pub const fn new(io: IO, base: u16) -> Self {
        Self {
            io,
            base,
            available: false,
            rx_verified: false,
        }
    }

    /// Initializes 16550 COM1 (115200 8N1, IRQs disabled). Returns `false` if
    /// floating bus (`0xFF`) indicates no UART is present. Leaves `rx_verified == false`
    /// until [`Self::probe_rx_loopback`] succeeds independently.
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
        self.rx_verified = false;
        self.available
    }

    /// Probes 16550 RX capability independently using MCR loopback (`0x1E`) and test byte `0xAE`.
    /// Clears stale FIFO state and restores normal MCR (`0x0B`) before returning.
    pub fn probe_rx_loopback(&mut self) -> bool {
        if !self.available {
            self.rx_verified = false;
            return false;
        }
        const TEST_BYTE: u8 = 0xAE;
        self.io.write_u8(self.base + 4, 0x1E); // Enable loopback mode
        // Drain up to 16 stale RBR bytes without blocking.
        for _ in 0..16 {
            let lsr = self.io.read_u8(self.base + 5);
            if lsr == 0xFF || (lsr & 0x01) == 0 {
                break;
            }
            let _ = self.io.read_u8(self.base);
        }

        let mut tx_ready = false;
        for _ in 0..COM1_POLL_BUDGET {
            let lsr = self.io.read_u8(self.base + 5);
            if lsr == 0xFF {
                break;
            }
            if (lsr & 0x20) != 0 {
                tx_ready = true;
                break;
            }
        }
        let mut matched = false;
        if tx_ready {
            self.io.write_u8(self.base, TEST_BYTE);
            for _ in 0..COM1_POLL_BUDGET {
                let lsr = self.io.read_u8(self.base + 5);
                if lsr == 0xFF {
                    break;
                }
                if (lsr & 0x01) != 0 {
                    let rx = self.io.read_u8(self.base);
                    matched = rx == TEST_BYTE;
                    break;
                }
            }
        }
        self.io.write_u8(self.base + 2, 0xC7); // Clear loopback FIFO bytes
        self.io.write_u8(self.base + 4, 0x0B); // Restore normal RTS/DSR mode
        self.rx_verified = matched;
        matched
    }

    pub const fn is_available(&self) -> bool {
        self.available
    }

    pub const fn is_rx_verified(&self) -> bool {
        self.rx_verified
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

    /// Writes up to `max_bytes` from `bytes` with a finite polling budget, returning the
    /// number of bytes handed to THR or an explicit error on unavailable bus or timeout.
    pub fn write_bytes_bounded(
        &self,
        bytes: &[u8],
        max_bytes: usize,
    ) -> Result<usize, SerialError> {
        if !self.available {
            return Err(SerialError::Unavailable);
        }
        let limit = bytes.len().min(max_bytes);
        let mut written = 0usize;
        for &b in &bytes[..limit] {
            let mut ready = false;
            for _ in 0..COM1_POLL_BUDGET {
                let lsr = self.io.read_u8(self.base + 5);
                if lsr == 0xFF {
                    return Err(SerialError::Unavailable);
                }
                if (lsr & 0x20) != 0 {
                    ready = true;
                    break;
                }
            }
            if !ready {
                return Err(SerialError::Timeout);
            }
            self.io.write_u8(self.base, b);
            written += 1;
        }
        Ok(written)
    }

    /// Non-blocking single-byte receive; requires prior [`Self::probe_rx_loopback`] verification.
    pub fn try_read_byte(&self) -> Result<Option<u8>, SerialError> {
        if !self.available {
            return Err(SerialError::Unavailable);
        }
        if !self.rx_verified {
            return Err(SerialError::RxUnverified);
        }
        let lsr = self.io.read_u8(self.base + 5);
        if lsr == 0xFF {
            return Err(SerialError::Unavailable);
        }
        // Overrun (bit 1), Parity (bit 2), Framing (bit 3).
        if (lsr & 0x0E) != 0 {
            if (lsr & 0x01) != 0 {
                let _ = self.io.read_u8(self.base);
            }
            return Err(SerialError::LineError);
        }
        if (lsr & 0x01) != 0 {
            Ok(Some(self.io.read_u8(self.base)))
        } else {
            Ok(None)
        }
    }

    /// Non-blocking bounded RX drain returning `(bytes_read, line_errors)`.
    pub fn drain_rx_bounded(
        &self,
        out: &mut [u8],
        max_bytes: usize,
    ) -> Result<(usize, u32), SerialError> {
        if !self.available {
            return Err(SerialError::Unavailable);
        }
        if !self.rx_verified {
            return Err(SerialError::RxUnverified);
        }
        let limit = out.len().min(max_bytes);
        let mut count = 0usize;
        let mut line_errors = 0u32;
        while count < limit {
            match self.try_read_byte() {
                Ok(Some(b)) => {
                    out[count] = b;
                    count += 1;
                }
                Ok(None) => break,
                Err(SerialError::LineError) => {
                    line_errors = line_errors.saturating_add(1);
                    if line_errors >= 16 {
                        break;
                    }
                }
                Err(e) => return Err(e),
            }
        }
        Ok((count, line_errors))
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
    use core::cell::{Cell, RefCell};
    use std::collections::VecDeque;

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

    struct LoopbackMockIo {
        loopback_enabled: Cell<bool>,
        loopback_broken: bool,
        lsr_override: Cell<Option<u8>>,
        rx_queue: RefCell<VecDeque<u8>>,
    }

    impl LoopbackMockIo {
        fn new(loopback_broken: bool) -> Self {
            Self {
                loopback_enabled: Cell::new(false),
                loopback_broken,
                lsr_override: Cell::new(None),
                rx_queue: RefCell::new(VecDeque::new()),
            }
        }
    }

    impl SerialPortIo for LoopbackMockIo {
        fn read_u8(&self, port: u16) -> u8 {
            match port - COM1_PORT {
                0 => self.rx_queue.borrow_mut().pop_front().unwrap_or(0),
                5 => {
                    if let Some(v) = self.lsr_override.get() {
                        return v;
                    }
                    0x20 | if self.rx_queue.borrow().is_empty() {
                        0
                    } else {
                        0x01
                    }
                }
                _ => 0,
            }
        }

        fn write_u8(&self, port: u16, val: u8) {
            match port - COM1_PORT {
                0 => {
                    if self.loopback_enabled.get() && !self.loopback_broken {
                        self.rx_queue.borrow_mut().push_back(val);
                    }
                }
                2 => {
                    if (val & 0x02) != 0 {
                        self.rx_queue.borrow_mut().clear();
                    }
                }
                4 => self.loopback_enabled.set((val & 0x10) != 0),
                _ => {}
            }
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
        assert!(!absent.is_rx_verified());
        assert!(!absent.probe_rx_loopback());
        let rec = DiagRecord::from_bytes(1, LEVEL_INFO, EVENT_STAGE, b"hi", false);
        assert!(!absent.write_record(&rec));
        assert_eq!(absent.try_read_byte(), Err(SerialError::Unavailable));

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
        assert!(!stuck.is_rx_verified());
        assert!(!stuck.write_bytes(b"A"));
        assert_eq!(stuck.io.reads.get(), 1 + COM1_POLL_BUDGET);
        assert_eq!(stuck.try_read_byte(), Err(SerialError::RxUnverified));
        assert_eq!(
            stuck.write_bytes_bounded(b"AB", 2),
            Err(SerialError::Timeout)
        );
    }

    #[test]
    fn com1_tx_does_not_imply_rx_and_loopback_verifies_independently() {
        let mut tx_only = Com1::new(LoopbackMockIo::new(true), COM1_PORT);
        assert!(tx_only.init());
        assert!(tx_only.is_available());
        assert!(!tx_only.is_rx_verified());
        assert!(!tx_only.probe_rx_loopback());
        assert!(!tx_only.is_rx_verified());
        assert_eq!(tx_only.try_read_byte(), Err(SerialError::RxUnverified));

        let mut duplex = Com1::new(LoopbackMockIo::new(false), COM1_PORT);
        assert!(duplex.init());
        assert!(!duplex.is_rx_verified());
        assert!(duplex.probe_rx_loopback());
        assert!(duplex.is_rx_verified());
        assert_eq!(duplex.try_read_byte(), Ok(None));

        duplex.io.rx_queue.borrow_mut().extend(b"hi!");
        let mut buf = [0u8; 8];
        assert_eq!(duplex.drain_rx_bounded(&mut buf, 2), Ok((2, 0)));
        assert_eq!(&buf[..2], b"hi");
        assert_eq!(duplex.drain_rx_bounded(&mut buf, 8), Ok((1, 0)));
        assert_eq!(&buf[..1], b"!");

        // Line error (framing/overrun/parity) reported cleanly without spinning.
        duplex.io.lsr_override.set(Some(0x2F));
        assert_eq!(duplex.try_read_byte(), Err(SerialError::LineError));
        assert_eq!(duplex.drain_rx_bounded(&mut buf, 8), Ok((0, 16)));
    }
}
