// SPDX-License-Identifier: GPL-2.0-or-later

//! Independent bounded Serial TX and Serial RX console backends (`WP-15`, `FNC-V-04`, `FNC-V-09`).
//!
//! Serial TX and Serial RX have independent lifecycle state, independent locks
//! (`CONSOLE_SERIAL_TX` vs `CONSOLE_SERIAL_RX`), independent queues, and independent
//! error/drop counters. TX availability NEVER implies RX availability.

use ferrum_abi::console::{
    DEGRADED_NONE, DEGRADED_QUEUE_OVERFLOW, DEGRADED_RX_LINE_ERROR, DEGRADED_TX_TIMEOUT,
};

use crate::diag::serial::{Com1, SerialError, SerialPortIo};

use super::gop::BackendLifecycle;
use super::{CONSOLE_RECORD_MAX, ConsoleError};

/// `32 * 256 B = 8 KiB` bounded FIFO queue for Serial TX in static `.bss`.
pub const SERIAL_TX_QUEUE_CAP: usize = 32;
pub const SERIAL_TX_BUDGET_BYTES_PER_STEP: usize = 128;
pub const SERIAL_TX_MAX_RECORDS_PER_STEP: usize = 4;

/// `512 B` (`2x` D-04 max 256-byte line) bounded FIFO ring for Serial RX.
pub const SERIAL_RX_RING_CAP: usize = 512;
pub const SERIAL_RX_BUDGET_BYTES_PER_STEP: usize = 64;

#[derive(Clone, Copy)]
struct SerialTxRecord {
    len: u16,
    sent: u16,
    bytes: [u8; CONSOLE_RECORD_MAX],
}

impl SerialTxRecord {
    const fn empty() -> Self {
        Self {
            len: 0,
            sent: 0,
            bytes: [0u8; CONSOLE_RECORD_MAX],
        }
    }
}

/// Independent Serial TX backend owning its own FIFO queue and bounded progress budget.
pub struct SerialTxBackend<IO: SerialPortIo> {
    uart: Com1<IO>,
    state: BackendLifecycle,
    degraded_mask: u32,
    queue_full_drops: u32,
    error_count: u32,
    consecutive_timeouts: u32,
    queue: [SerialTxRecord; SERIAL_TX_QUEUE_CAP],
    head: usize,
    tail: usize,
    len: usize,
}

impl<IO: SerialPortIo> SerialTxBackend<IO> {
    pub const fn new(io: IO, base_port: u16) -> Self {
        Self {
            uart: Com1::new(io, base_port),
            state: BackendLifecycle::Unavailable,
            degraded_mask: DEGRADED_NONE,
            queue_full_drops: 0,
            error_count: 0,
            consecutive_timeouts: 0,
            queue: [const { SerialTxRecord::empty() }; SERIAL_TX_QUEUE_CAP],
            head: 0,
            tail: 0,
            len: 0,
        }
    }

    pub const fn state(&self) -> BackendLifecycle {
        self.state
    }

    pub const fn degraded_mask(&self) -> u32 {
        self.degraded_mask
    }

    pub const fn queue_full_drops(&self) -> u32 {
        self.queue_full_drops
    }

    pub const fn error_count(&self) -> u32 {
        self.error_count
    }

    #[cfg(test)]
    pub fn set_counters_for_test(&mut self, drops: u32, errs: u32) {
        self.queue_full_drops = drops;
        self.error_count = errs;
    }

    pub const fn queued_len(&self) -> usize {
        self.len
    }

    pub const fn is_tx_capable(&self) -> bool {
        self.uart.is_available()
            && matches!(
                self.state,
                BackendLifecycle::Ready | BackendLifecycle::Degraded
            )
    }

    pub fn uart_mut(&mut self) -> &mut Com1<IO> {
        &mut self.uart
    }

    pub fn transition_state(&mut self, next: BackendLifecycle) -> Result<(), ConsoleError> {
        if !self.state.can_transition_to(next) {
            return Err(ConsoleError::InvalidTransition);
        }
        self.state = next;
        Ok(())
    }

    /// Initializes UART TX path via `Initializing -> Ready` (or `Unavailable` if absent).
    /// Leaves Serial RX completely untouched (`FNC-V-09`).
    pub fn initialize(&mut self) -> Result<bool, ConsoleError> {
        self.transition_state(BackendLifecycle::Initializing)?;
        if self.uart.init() {
            self.degraded_mask = DEGRADED_NONE;
            self.consecutive_timeouts = 0;
            self.head = 0;
            self.tail = 0;
            self.len = 0;
            self.transition_state(BackendLifecycle::Ready)?;
            Ok(true)
        } else {
            self.transition_state(BackendLifecycle::Unavailable)?;
            Ok(false)
        }
    }

    /// Owner-controlled recovery from `Failed` -> `Initializing` -> `Ready`.
    pub fn recover_owner_controlled(&mut self) -> Result<bool, ConsoleError> {
        if self.state == BackendLifecycle::Ready {
            return Ok(true);
        }
        if self.state == BackendLifecycle::Degraded {
            if !self.uart.is_available() {
                let _ = self.transition_state(BackendLifecycle::Failed);
                return Ok(false);
            }
            self.degraded_mask = DEGRADED_NONE;
            self.consecutive_timeouts = 0;
            self.transition_state(BackendLifecycle::Ready)?;
            return Ok(true);
        }
        self.initialize()
    }

    pub fn mark_failed(&mut self) {
        if self.state.can_transition_to(BackendLifecycle::Failed) {
            self.state = BackendLifecycle::Failed;
        }
        self.error_count = self.error_count.saturating_add(1);
    }

    /// Enqueues a bounded UTF-8 record in FIFO order; never overwrites or blocks.
    pub fn enqueue(&mut self, bytes: &[u8]) -> Result<(), ConsoleError> {
        if matches!(
            self.state,
            BackendLifecycle::Unavailable | BackendLifecycle::Initializing
        ) {
            return Err(ConsoleError::Unavailable);
        }
        if self.state == BackendLifecycle::Failed {
            return Err(ConsoleError::BackendFailed);
        }
        if bytes.is_empty() || bytes.len() > CONSOLE_RECORD_MAX {
            return Err(ConsoleError::InvalidLength);
        }
        core::str::from_utf8(bytes).map_err(|_| ConsoleError::InvalidUtf8)?;
        if self.len >= SERIAL_TX_QUEUE_CAP {
            self.queue_full_drops = self.queue_full_drops.saturating_add(1);
            self.degraded_mask |= DEGRADED_QUEUE_OVERFLOW;
            return Err(ConsoleError::QueueFull);
        }
        let mut rec = SerialTxRecord::empty();
        rec.bytes[..bytes.len()].copy_from_slice(bytes);
        rec.len = bytes.len() as u16;
        self.queue[self.tail] = rec;
        self.tail = (self.tail + 1) % SERIAL_TX_QUEUE_CAP;
        self.len += 1;
        Ok(())
    }

    /// Drains up to `SERIAL_TX_BUDGET_BYTES_PER_STEP` bytes / `SERIAL_TX_MAX_RECORDS_PER_STEP`
    /// records in FIFO order. Transient timeout degrades; persistent timeout fails closed.
    pub fn step(&mut self) -> Result<usize, ConsoleError> {
        if !matches!(
            self.state,
            BackendLifecycle::Ready | BackendLifecycle::Degraded
        ) {
            return Ok(0);
        }
        if crate::sync::in_hard_irq() || crate::sync::in_nmi_or_fatal() {
            return Err(ConsoleError::ForbiddenInIrqOrNmi);
        }
        let mut budget = SERIAL_TX_BUDGET_BYTES_PER_STEP;
        let mut records_done = 0usize;
        let mut total_written = 0usize;
        while self.len > 0 && budget > 0 && records_done < SERIAL_TX_MAX_RECORDS_PER_STEP {
            let rec = self.queue[self.head];
            let start = rec.sent as usize;
            let end = rec.len as usize;
            let slice = &rec.bytes[start..end];
            match self.uart.write_bytes_bounded(slice, budget) {
                Ok(written) => {
                    self.consecutive_timeouts = 0;
                    total_written += written;
                    budget = budget.saturating_sub(written);
                    let new_sent = start + written;
                    if new_sent >= end {
                        self.head = (self.head + 1) % SERIAL_TX_QUEUE_CAP;
                        self.len -= 1;
                        records_done += 1;
                    } else {
                        self.queue[self.head].sent = new_sent as u16;
                        break;
                    }
                }
                Err(SerialError::Timeout) => {
                    self.error_count = self.error_count.saturating_add(1);
                    self.consecutive_timeouts = self.consecutive_timeouts.saturating_add(1);
                    self.degraded_mask |= DEGRADED_TX_TIMEOUT;
                    if self.consecutive_timeouts >= 3 {
                        self.mark_failed();
                        return Err(ConsoleError::BackendFailed);
                    }
                    if self.state == BackendLifecycle::Ready {
                        let _ = self.transition_state(BackendLifecycle::Degraded);
                    }
                    return Err(ConsoleError::Timeout);
                }
                Err(_) => {
                    self.mark_failed();
                    return Err(ConsoleError::BackendFailed);
                }
            }
        }
        Ok(total_written)
    }
}

/// Independent Serial RX backend with separate verification, lifecycle, and FIFO ring.
pub struct SerialRxBackend<IO: SerialPortIo> {
    uart: Com1<IO>,
    state: BackendLifecycle,
    rx_verified: bool,
    degraded_mask: u32,
    overflow_drops: u32,
    error_count: u32,
    ring: [u8; SERIAL_RX_RING_CAP],
    head: usize,
    tail: usize,
    len: usize,
}

impl<IO: SerialPortIo> SerialRxBackend<IO> {
    pub const fn new(io: IO, base_port: u16) -> Self {
        Self {
            uart: Com1::new(io, base_port),
            state: BackendLifecycle::Unavailable,
            rx_verified: false,
            degraded_mask: DEGRADED_NONE,
            overflow_drops: 0,
            error_count: 0,
            ring: [0u8; SERIAL_RX_RING_CAP],
            head: 0,
            tail: 0,
            len: 0,
        }
    }

    pub const fn state(&self) -> BackendLifecycle {
        self.state
    }

    pub const fn is_rx_verified(&self) -> bool {
        self.rx_verified
    }

    pub const fn degraded_mask(&self) -> u32 {
        self.degraded_mask
    }

    pub const fn overflow_drops(&self) -> u32 {
        self.overflow_drops
    }

    pub const fn error_count(&self) -> u32 {
        self.error_count
    }

    #[cfg(test)]
    pub fn set_counters_for_test(&mut self, drops: u32, errs: u32) {
        self.overflow_drops = drops;
        self.error_count = errs;
    }

    pub const fn buffered_len(&self) -> usize {
        self.len
    }

    pub const fn is_ready_for_input(&self) -> bool {
        self.rx_verified
            && matches!(
                self.state,
                BackendLifecycle::Ready | BackendLifecycle::Degraded
            )
    }

    pub fn uart_mut(&mut self) -> &mut Com1<IO> {
        &mut self.uart
    }

    pub fn transition_state(&mut self, next: BackendLifecycle) -> Result<(), ConsoleError> {
        if !self.state.can_transition_to(next) {
            return Err(ConsoleError::InvalidTransition);
        }
        self.state = next;
        Ok(())
    }

    /// Independently initializes UART and verifies RX via 16550 loopback (`FNC-V-09`).
    /// If `allow_rx_probe == false`, RX stays explicitly `Unavailable` even if TX works.
    pub fn initialize(&mut self, allow_rx_probe: bool) -> Result<bool, ConsoleError> {
        self.transition_state(BackendLifecycle::Initializing)?;
        self.rx_verified = false;
        if !allow_rx_probe || !self.uart.init() || !self.uart.probe_rx_loopback() {
            self.transition_state(BackendLifecycle::Unavailable)?;
            return Ok(false);
        }
        self.rx_verified = true;
        self.degraded_mask = DEGRADED_NONE;
        self.head = 0;
        self.tail = 0;
        self.len = 0;
        self.transition_state(BackendLifecycle::Ready)?;
        Ok(true)
    }

    /// Owner-controlled recovery from `Failed` -> `Initializing` -> `Ready` (re-probes RX).
    pub fn recover_owner_controlled(&mut self, allow_rx_probe: bool) -> Result<bool, ConsoleError> {
        if self.state == BackendLifecycle::Ready && self.rx_verified {
            return Ok(true);
        }
        if self.state == BackendLifecycle::Degraded {
            if !self.rx_verified || !self.uart.is_available() {
                let _ = self.transition_state(BackendLifecycle::Failed);
                return Ok(false);
            }
            self.degraded_mask = DEGRADED_NONE;
            self.transition_state(BackendLifecycle::Ready)?;
            return Ok(true);
        }
        self.initialize(allow_rx_probe)
    }

    pub fn mark_failed(&mut self) {
        if self.state.can_transition_to(BackendLifecycle::Failed) {
            self.state = BackendLifecycle::Failed;
        }
        self.rx_verified = false;
        self.error_count = self.error_count.saturating_add(1);
    }

    /// Pushes bytes into the RX ring without overwriting unread bytes (`FNC-V-04`, `FNC-V-09`).
    pub fn push_bytes_no_overwrite(&mut self, bytes: &[u8]) -> usize {
        let mut pushed = 0usize;
        for &b in bytes {
            if self.len >= SERIAL_RX_RING_CAP {
                self.overflow_drops = self.overflow_drops.saturating_add(1);
                self.degraded_mask |= DEGRADED_QUEUE_OVERFLOW;
                continue;
            }
            self.ring[self.tail] = b;
            self.tail = (self.tail + 1) % SERIAL_RX_RING_CAP;
            self.len += 1;
            pushed += 1;
        }
        pushed
    }

    /// Non-blocking bounded poll from UART RBR into the RX ring.
    pub fn poll_hardware(&mut self) -> Result<usize, ConsoleError> {
        if !self.is_ready_for_input() {
            return Ok(0);
        }
        if crate::sync::in_hard_irq() || crate::sync::in_nmi_or_fatal() {
            return Err(ConsoleError::ForbiddenInIrqOrNmi);
        }
        let mut tmp = [0u8; SERIAL_RX_BUDGET_BYTES_PER_STEP];
        match self
            .uart
            .drain_rx_bounded(&mut tmp, SERIAL_RX_BUDGET_BYTES_PER_STEP)
        {
            Ok((n, line_errs)) => {
                if line_errs > 0 {
                    self.error_count = self.error_count.saturating_add(line_errs);
                    self.degraded_mask |= DEGRADED_RX_LINE_ERROR;
                    if self.state == BackendLifecycle::Ready {
                        let _ = self.transition_state(BackendLifecycle::Degraded);
                    }
                }
                if n > 0 {
                    self.push_bytes_no_overwrite(&tmp[..n]);
                }
                Ok(n)
            }
            Err(SerialError::Unavailable) => {
                self.mark_failed();
                Err(ConsoleError::BackendFailed)
            }
            Err(_) => {
                self.error_count = self.error_count.saturating_add(1);
                Err(ConsoleError::BackendFailed)
            }
        }
    }

    /// Bounded non-blocking FIFO dequeue into `out` (`WP-15 §12.1`).
    pub fn dequeue_nonblocking(&mut self, out: &mut [u8]) -> Result<usize, ConsoleError> {
        if !self.is_ready_for_input() {
            return Err(ConsoleError::Unavailable);
        }
        let take = self.len.min(out.len());
        for dst in out.iter_mut().take(take) {
            *dst = self.ring[self.head];
            self.head = (self.head + 1) % SERIAL_RX_RING_CAP;
            self.len -= 1;
        }
        Ok(take)
    }
}
