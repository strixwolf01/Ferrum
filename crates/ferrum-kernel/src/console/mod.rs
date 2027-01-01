// SPDX-License-Identifier: GPL-2.0-or-later

//! Ferrum Native Console (FNC) Core (`WP-15`, `D-11`–`D-18`, `FNC-V-01`–`FNC-V-09`).
//!
//! Provides a backend-independent, bounded Console Core composing independently
//! locked Serial TX, Serial RX, and GOP framebuffer backends plus a Domain-scoped
//! asynchronous `Control` request table. Panic, NMI, and early diagnostic paths
//! bypass this subsystem completely.

pub mod font;
pub mod gop;
pub mod renderer;
pub mod serial;
pub mod service;
#[cfg(test)]
mod tests;

use ferrum_abi::console::{
    BACKEND_COUNT, BACKEND_ID_GOP, BACKEND_ID_SERIAL, CTRL_OP_CLEAR, CTRL_OP_QUERY_RESULT,
    CTRL_OP_RECOVER, CTRL_OP_REDRAW, CTRL_STATE_COMPLETED, CTRL_STATE_FAILED, CTRL_STATE_QUEUED,
    CTRL_STATE_UNAVAILABLE, ConsoleControlPayload, ConsoleQueryPayload, ConsoleWriteOutcomePayload,
    FANOUT_ALL_ACCEPTED, FANOUT_NONE_ACCEPTED, FANOUT_PARTIAL, READ_STATUS_DATA,
    READ_STATUS_NO_DATA, READ_STATUS_UNAVAILABLE, SHELL_MAX_LINE_BYTES, SHELL_MAX_OUTPUT_BYTES,
    TARGET_ALL, TARGET_GOP, TARGET_NONE, TARGET_SERIAL, WRITE_OUTCOME_ACCEPTED,
    WRITE_OUTCOME_FAILED, WRITE_OUTCOME_QUEUE_FULL, WRITE_OUTCOME_UNAVAILABLE,
    WRITE_REASON_ALL_UNAVAILABLE, WRITE_REASON_BACKEND_REJECTED, WRITE_REASON_NO_TARGET,
    WRITE_REASON_NONE,
};

use crate::diag::serial::SerialPortIo;
use crate::domain::ManagedDomainId;
use crate::sync::{LockRank, TaskLock};

pub use gop::{
    BackendLifecycle, FramebufferLifetime, FramebufferLifetimeState, FramebufferValidationError,
    GOP_RENDER_BUDGET_CHARS_PER_STEP, GOP_TX_QUEUE_CAP, GopBackend, ValidatedFramebuffer,
    VolatileMmioSurface, reconcile_framebuffer_with_contract, validate_and_reconcile_framebuffer,
    validate_framebuffer_descriptor,
};
pub use renderer::{FramebufferSurface, GopTextRenderer, PixelFormat, TextColor};
pub use serial::{
    SERIAL_RX_BUDGET_BYTES_PER_STEP, SERIAL_RX_RING_CAP, SERIAL_TX_BUDGET_BYTES_PER_STEP,
    SERIAL_TX_QUEUE_CAP, SerialRxBackend, SerialTxBackend,
};

/// Maximum UTF-8 bytes accepted in a single Console Core record (`>= CONSOLE_MAX_REQ_PAYLOAD`).
pub const CONSOLE_RECORD_MAX: usize = 256;
/// Maximum concurrent asynchronous `Control` requests retained in `ControlRequestTable`.
pub const MAX_PENDING_CONTROL_REQS: usize = 16;

/// Errors returned by Console Core and backend operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConsoleError {
    Unavailable,
    BackendFailed,
    QueueFull,
    InvalidUtf8,
    InvalidLength,
    InvalidGeometry,
    InvalidTarget,
    InvalidTransition,
    ForbiddenInIrqOrNmi,
    SurfaceInvalidated,
    OutOfBounds,
    ArithmeticOverflow,
    Timeout,
    Busy,
    NotFound,
    Denied,
    CapacityExceeded,
}

#[derive(Clone, Copy)]
struct ControlReqEntry {
    in_use: bool,
    kernel_req_id: u64,
    caller_domain: ManagedDomainId,
    ctrl_op: u16,
    state: u16,
    target_mask: u32,
    affected_backends: u32,
    detail: u32,
}

impl ControlReqEntry {
    const fn empty() -> Self {
        Self {
            in_use: false,
            kernel_req_id: 0,
            caller_domain: ManagedDomainId {
                slot_idx: 0,
                generation: 0,
            },
            ctrl_op: 0,
            state: CTRL_STATE_QUEUED,
            target_mask: 0,
            affected_backends: 0,
            detail: 0,
        }
    }

    const fn as_payload(&self) -> ConsoleControlPayload {
        ConsoleControlPayload {
            control_op: self.ctrl_op,
            control_state: self.state,
            target_mask: self.target_mask,
            affected_backends: self.affected_backends,
            detail: self.detail,
            kernel_req_id: self.kernel_req_id,
        }
    }
}

/// Bounded Domain-scoped asynchronous `Control` completion table (`WP-15 §12.5`).
///
/// Entries persist after completion so a caller Domain can re-query a committed
/// result if the initial Userspace response copy-out failed (`AC-07`, `FNC-V-06`).
pub struct ControlRequestTable {
    next_id: u64,
    entries: [ControlReqEntry; MAX_PENDING_CONTROL_REQS],
    cursor: usize,
}

impl ControlRequestTable {
    pub const fn new() -> Self {
        Self {
            next_id: 1,
            entries: [ControlReqEntry::empty(); MAX_PENDING_CONTROL_REQS],
            cursor: 0,
        }
    }

    fn alloc_queued(
        &mut self,
        caller_domain: ManagedDomainId,
        ctrl_op: u16,
        target_mask: u32,
    ) -> Result<u64, ConsoleError> {
        // Prefer an unused slot; otherwise recycle only the oldest completed (non-queued) slot.
        let mut chosen = self.entries.iter().position(|e| !e.in_use);
        if chosen.is_none() {
            for i in 0..MAX_PENDING_CONTROL_REQS {
                let idx = (self.cursor + i) % MAX_PENDING_CONTROL_REQS;
                if self.entries[idx].state != CTRL_STATE_QUEUED {
                    chosen = Some(idx);
                    self.cursor = (idx + 1) % MAX_PENDING_CONTROL_REQS;
                    break;
                }
            }
        }
        let Some(idx) = chosen else {
            return Err(ConsoleError::CapacityExceeded);
        };
        let next_id = self
            .next_id
            .checked_add(1)
            .ok_or(ConsoleError::ArithmeticOverflow)?;
        let id = self.next_id;
        self.next_id = next_id;
        self.entries[idx] = ControlReqEntry {
            in_use: true,
            kernel_req_id: id,
            caller_domain,
            ctrl_op,
            state: CTRL_STATE_QUEUED,
            target_mask,
            affected_backends: 0,
            detail: 0,
        };
        Ok(id)
    }

    fn next_queued(&self) -> Option<(usize, u64, u16, u32)> {
        self.entries
            .iter()
            .enumerate()
            .find(|(_, e)| e.in_use && e.state == CTRL_STATE_QUEUED)
            .map(|(idx, e)| (idx, e.kernel_req_id, e.ctrl_op, e.target_mask))
    }

    fn finish(
        &mut self,
        idx: usize,
        kernel_req_id: u64,
        state: u16,
        affected_backends: u32,
        detail: u32,
    ) {
        if let Some(e) = self.entries.get_mut(idx)
            && e.in_use
            && e.kernel_req_id == kernel_req_id
        {
            e.state = state;
            e.affected_backends = affected_backends;
            e.detail = detail;
        }
    }

    fn query(
        &self,
        caller_domain: ManagedDomainId,
        kernel_req_id: u64,
    ) -> Result<ConsoleControlPayload, ConsoleError> {
        let Some(e) = self
            .entries
            .iter()
            .find(|e| e.in_use && e.kernel_req_id == kernel_req_id)
        else {
            return Err(ConsoleError::NotFound);
        };
        if e.caller_domain != caller_domain {
            return Err(ConsoleError::Denied);
        }
        Ok(e.as_payload())
    }
}

impl Default for ControlRequestTable {
    fn default() -> Self {
        Self::new()
    }
}

/// Backend-independent Kernel Console Core composing isolated, independently locked
/// Serial TX, Serial RX, GOP, and Control-table state (`D-11`, `D-16`, `D-17`).
pub struct ConsoleCore<SIO: SerialPortIo, FB: FramebufferSurface> {
    control: TaskLock<ControlRequestTable>,
    serial_tx: TaskLock<SerialTxBackend<SIO>>,
    serial_rx: TaskLock<SerialRxBackend<SIO>>,
    gop: TaskLock<GopBackend<FB>>,
}

impl<SIO: SerialPortIo, FB: FramebufferSurface> ConsoleCore<SIO, FB> {
    /// Creates an uninitialized Console Core suitable for static `.bss` storage.
    /// No lock is ever nested across backends.
    pub const fn new(tx_io: SIO, rx_io: SIO, serial_port: u16, fb_surface: FB) -> Self {
        Self {
            control: TaskLock::new(LockRank::CONSOLE_CONTROL, ControlRequestTable::new()),
            serial_tx: TaskLock::new(
                LockRank::CONSOLE_SERIAL_TX,
                SerialTxBackend::new(tx_io, serial_port),
            ),
            serial_rx: TaskLock::new(
                LockRank::CONSOLE_SERIAL_RX,
                SerialRxBackend::new(rx_io, serial_port),
            ),
            gop: TaskLock::new(LockRank::CONSOLE_GOP, GopBackend::new(fb_surface)),
        }
    }

    pub fn with_serial_tx<R>(
        &self,
        f: impl FnOnce(&mut SerialTxBackend<SIO>) -> R,
    ) -> Result<R, ConsoleError> {
        let mut g = self.serial_tx.try_lock().map_err(|_| ConsoleError::Busy)?;
        Ok(f(&mut g))
    }

    pub fn with_serial_rx<R>(
        &self,
        f: impl FnOnce(&mut SerialRxBackend<SIO>) -> R,
    ) -> Result<R, ConsoleError> {
        let mut g = self.serial_rx.try_lock().map_err(|_| ConsoleError::Busy)?;
        Ok(f(&mut g))
    }

    pub fn with_gop<R>(&self, f: impl FnOnce(&mut GopBackend<FB>) -> R) -> Result<R, ConsoleError> {
        let mut g = self.gop.try_lock().map_err(|_| ConsoleError::Busy)?;
        Ok(f(&mut g))
    }

    /// Initializes Serial TX and (independently) probes Serial RX (`FNC-V-09`).
    pub fn init_serial(&self, allow_rx_probe: bool) -> (bool, bool) {
        let tx_ok = self
            .with_serial_tx(|s| s.initialize().unwrap_or(false))
            .unwrap_or(false);
        let rx_ok = if tx_ok {
            self.with_serial_rx(|r| r.initialize(allow_rx_probe).unwrap_or(false))
                .unwrap_or(false)
        } else {
            false
        };
        (tx_ok, rx_ok)
    }

    /// Initializes the GOP backend from a validated framebuffer and surface (`FNC-V-01..03`).
    /// Failure disables GOP only; Serial remains unaffected.
    pub fn init_gop(
        &self,
        validated: ValidatedFramebuffer,
        surface: FB,
    ) -> Result<(), ConsoleError> {
        self.with_gop(|g| g.initialize(validated, surface))?
    }

    /// Produces an advisory capability, state, limit, and counter snapshot (`Query`).
    pub fn query_snapshot(&self) -> Result<ConsoleQueryPayload, ConsoleError> {
        let (tx_cap, tx_state, tx_deg, tx_drops, tx_errs) = self.with_serial_tx(|s| {
            (
                u8::from(s.is_tx_capable()),
                s.state() as u8,
                s.degraded_mask(),
                s.queue_full_drops(),
                s.error_count(),
            )
        })?;
        let (rx_cap, rx_state, rx_deg, rx_drops, rx_errs, rx_ready) = self.with_serial_rx(|r| {
            (
                u8::from(r.is_rx_verified()),
                r.state() as u8,
                r.degraded_mask(),
                r.overflow_drops(),
                r.error_count(),
                r.is_ready_for_input(),
            )
        })?;
        let (gop_cap, gop_state, gop_deg, gop_cols, gop_rows, gop_bpp, gop_w, gop_h, gop_d, gop_e) =
            self.with_gop(|g| {
                let st = g.state();
                (
                    u8::from(matches!(
                        st,
                        BackendLifecycle::Ready | BackendLifecycle::Degraded
                    )),
                    st as u8,
                    g.degraded_mask(),
                    g.cols(),
                    g.rows(),
                    g.bpp(),
                    g.width(),
                    g.height(),
                    g.queue_full_drops(),
                    g.error_count(),
                )
            })?;

        Ok(ConsoleQueryPayload {
            negotiated_version: ferrum_abi::console::CONSOLE_PROTO_VERSION_1,
            backend_count: BACKEND_COUNT as u16,
            interactive_ready: u8::from(rx_ready),
            serial_tx_cap: tx_cap,
            serial_rx_cap: rx_cap,
            gop_output_cap: gop_cap,
            max_line_bytes: SHELL_MAX_LINE_BYTES,
            max_output_bytes: SHELL_MAX_OUTPUT_BYTES,
            max_ipc_text_bytes: ferrum_abi::console::CONSOLE_MAX_REQ_PAYLOAD as u32,
            serial_tx_state: tx_state,
            serial_rx_state: rx_state,
            gop_state,
            reserved0: 0,
            serial_tx_degraded_mask: tx_deg,
            serial_rx_degraded_mask: rx_deg,
            gop_degraded_mask: gop_deg,
            gop_cols,
            gop_rows,
            gop_bpp,
            reserved1: 0,
            gop_width: gop_w,
            gop_height: gop_h,
            serial_tx_drops: tx_drops,
            serial_tx_errors: tx_errs,
            serial_rx_drops: rx_drops,
            serial_rx_errors: rx_errs,
            gop_drops: gop_d,
            gop_errors: gop_e,
            reserved2: 0,
        })
    }

    /// Fans out a bounded UTF-8 text record across selected backends independently.
    /// Reports one outcome per selected backend in stable `[Serial, Gop]` order (`WP-15 §12.5`).
    pub fn write_fanout(
        &self,
        target_mask: u32,
        text: &[u8],
        color: TextColor,
    ) -> Result<ConsoleWriteOutcomePayload, ConsoleError> {
        if crate::sync::in_hard_irq() || crate::sync::in_nmi_or_fatal() {
            return Err(ConsoleError::ForbiddenInIrqOrNmi);
        }
        if (target_mask & !TARGET_ALL) != 0 {
            return Err(ConsoleError::InvalidTarget);
        }
        if text.is_empty() || text.len() > CONSOLE_RECORD_MAX {
            return Err(ConsoleError::InvalidLength);
        }
        core::str::from_utf8(text).map_err(|_| ConsoleError::InvalidUtf8)?;

        if target_mask == TARGET_NONE {
            return Ok(ConsoleWriteOutcomePayload {
                aggregate: FANOUT_NONE_ACCEPTED,
                selected_mask: 0,
                outcome_count: 0,
                reason_code: WRITE_REASON_NO_TARGET,
                backend_ids: [0; 4],
                backend_outcomes: [0; 4],
                accepted_bytes: 0,
            });
        }

        let mut backend_ids = [0u8; 4];
        let mut backend_outcomes = [0u8; 4];
        let mut count = 0usize;
        let mut accepted = 0usize;
        let mut unavailable = 0usize;

        if (target_mask & TARGET_SERIAL) != 0 {
            let outcome = match self.with_serial_tx(|s| s.enqueue(text)) {
                Ok(Ok(())) => WRITE_OUTCOME_ACCEPTED,
                Ok(Err(ConsoleError::QueueFull)) => WRITE_OUTCOME_QUEUE_FULL,
                Ok(Err(ConsoleError::Unavailable)) => WRITE_OUTCOME_UNAVAILABLE,
                Ok(Err(_)) | Err(_) => WRITE_OUTCOME_FAILED,
            };
            backend_ids[count] = BACKEND_ID_SERIAL;
            backend_outcomes[count] = outcome;
            count += 1;
            if outcome == WRITE_OUTCOME_ACCEPTED {
                accepted += 1;
            } else if outcome == WRITE_OUTCOME_UNAVAILABLE {
                unavailable += 1;
            }
        }

        if (target_mask & TARGET_GOP) != 0 {
            let outcome = match self.with_gop(|g| g.enqueue(text, color)) {
                Ok(Ok(())) => WRITE_OUTCOME_ACCEPTED,
                Ok(Err(ConsoleError::QueueFull)) => WRITE_OUTCOME_QUEUE_FULL,
                Ok(Err(ConsoleError::Unavailable)) => WRITE_OUTCOME_UNAVAILABLE,
                Ok(Err(_)) | Err(_) => WRITE_OUTCOME_FAILED,
            };
            backend_ids[count] = BACKEND_ID_GOP;
            backend_outcomes[count] = outcome;
            count += 1;
            if outcome == WRITE_OUTCOME_ACCEPTED {
                accepted += 1;
            } else if outcome == WRITE_OUTCOME_UNAVAILABLE {
                unavailable += 1;
            }
        }

        let (aggregate, reason_code) = if accepted == count {
            (FANOUT_ALL_ACCEPTED, WRITE_REASON_NONE)
        } else if accepted > 0 {
            (FANOUT_PARTIAL, WRITE_REASON_NONE)
        } else if unavailable == count {
            (FANOUT_NONE_ACCEPTED, WRITE_REASON_ALL_UNAVAILABLE)
        } else {
            (FANOUT_NONE_ACCEPTED, WRITE_REASON_BACKEND_REJECTED)
        };

        Ok(ConsoleWriteOutcomePayload {
            aggregate,
            selected_mask: target_mask as u8,
            outcome_count: count as u8,
            reason_code,
            backend_ids,
            backend_outcomes,
            accepted_bytes: if accepted > 0 { text.len() as u32 } else { 0 },
        })
    }

    /// Bounded non-blocking dequeue from Serial RX (`WP-15 §12.1`).
    /// Returns `(bytes_read, READ_STATUS_*)`.
    pub fn read_nonblocking(&self, out: &mut [u8]) -> Result<(usize, u32), ConsoleError> {
        if crate::sync::in_hard_irq() || crate::sync::in_nmi_or_fatal() {
            return Err(ConsoleError::ForbiddenInIrqOrNmi);
        }
        self.with_serial_rx(|r| {
            if !r.is_ready_for_input() {
                return (0, READ_STATUS_UNAVAILABLE);
            }
            let _ = r.poll_hardware();
            match r.dequeue_nonblocking(out) {
                Ok(0) => (0, READ_STATUS_NO_DATA),
                Ok(n) => (n, READ_STATUS_DATA),
                Err(_) => (0, READ_STATUS_UNAVAILABLE),
            }
        })
    }

    /// Executes or queues a Domain-scoped `Control` operation (`WP-15 §12.5`).
    pub fn submit_control(
        &self,
        caller_domain: ManagedDomainId,
        ctrl_op: u16,
        target_mask: u32,
        kernel_req_id_in: u64,
        prefer_async: bool,
        allow_rx_probe: bool,
    ) -> Result<ConsoleControlPayload, ConsoleError> {
        if crate::sync::in_hard_irq() || crate::sync::in_nmi_or_fatal() {
            return Err(ConsoleError::ForbiddenInIrqOrNmi);
        }
        match ctrl_op {
            CTRL_OP_QUERY_RESULT => {
                let tbl = self.control.try_lock().map_err(|_| ConsoleError::Busy)?;
                tbl.query(caller_domain, kernel_req_id_in)
            }
            CTRL_OP_CLEAR | CTRL_OP_REDRAW => {
                if target_mask == TARGET_NONE || (target_mask & !TARGET_ALL) != 0 {
                    return Err(ConsoleError::InvalidTarget);
                }
                if (target_mask & TARGET_GOP) == 0 {
                    return Ok(ConsoleControlPayload {
                        control_op: ctrl_op,
                        control_state: CTRL_STATE_UNAVAILABLE,
                        target_mask,
                        affected_backends: 0,
                        detail: 0,
                        kernel_req_id: 0,
                    });
                }
                let (gop_ready, gop_queued) = self.with_gop(|g| {
                    (
                        matches!(
                            g.state(),
                            BackendLifecycle::Ready | BackendLifecycle::Degraded
                        ),
                        g.queued_len(),
                    )
                })?;
                if !gop_ready {
                    return Ok(ConsoleControlPayload {
                        control_op: ctrl_op,
                        control_state: CTRL_STATE_UNAVAILABLE,
                        target_mask,
                        affected_backends: 0,
                        detail: 0,
                        kernel_req_id: 0,
                    });
                }
                if !prefer_async && gop_queued == 0 {
                    let res = self.with_gop(|g| {
                        if ctrl_op == CTRL_OP_CLEAR {
                            g.clear_now()
                        } else {
                            g.redraw_now()
                        }
                    })?;
                    return Ok(match res {
                        Ok(()) => ConsoleControlPayload {
                            control_op: ctrl_op,
                            control_state: CTRL_STATE_COMPLETED,
                            target_mask,
                            affected_backends: TARGET_GOP,
                            detail: 0,
                            kernel_req_id: 0,
                        },
                        Err(_) => ConsoleControlPayload {
                            control_op: ctrl_op,
                            control_state: CTRL_STATE_FAILED,
                            target_mask,
                            affected_backends: 0,
                            detail: 1,
                            kernel_req_id: 0,
                        },
                    });
                }
                let req_id = {
                    let mut tbl = self.control.try_lock().map_err(|_| ConsoleError::Busy)?;
                    tbl.alloc_queued(caller_domain, ctrl_op, target_mask)?
                };
                Ok(ConsoleControlPayload {
                    control_op: ctrl_op,
                    control_state: CTRL_STATE_QUEUED,
                    target_mask,
                    affected_backends: 0,
                    detail: 0,
                    kernel_req_id: req_id,
                })
            }
            CTRL_OP_RECOVER => {
                if target_mask == TARGET_NONE || (target_mask & !TARGET_ALL) != 0 {
                    return Err(ConsoleError::InvalidTarget);
                }
                let mut affected = 0u32;
                let mut failed = false;
                if (target_mask & TARGET_SERIAL) != 0 {
                    let tx_res = self.with_serial_tx(|s| s.recover_owner_controlled());
                    if matches!(tx_res, Ok(Ok(true))) {
                        affected |= TARGET_SERIAL;
                    } else {
                        failed = true;
                    }
                    if allow_rx_probe {
                        let _ = self.with_serial_rx(|r| r.recover_owner_controlled(true));
                    }
                }
                if (target_mask & TARGET_GOP) != 0 {
                    let gop_res = self.with_gop(|g| g.recover_owner_controlled());
                    if matches!(gop_res, Ok(Ok(()))) {
                        affected |= TARGET_GOP;
                    } else {
                        failed = true;
                    }
                }
                let state = if affected == target_mask {
                    CTRL_STATE_COMPLETED
                } else if affected > 0 || failed {
                    CTRL_STATE_FAILED
                } else {
                    CTRL_STATE_UNAVAILABLE
                };
                Ok(ConsoleControlPayload {
                    control_op: ctrl_op,
                    control_state: state,
                    target_mask,
                    affected_backends: affected,
                    detail: 0,
                    kernel_req_id: 0,
                })
            }
            _ => Err(ConsoleError::InvalidTarget),
        }
    }

    /// Runs one bounded, independent progress step across Serial TX, Serial RX, GOP,
    /// and any queued asynchronous `Control` request (never holds two locks at once).
    pub fn step_all_bounded(&self) {
        if crate::sync::in_hard_irq() || crate::sync::in_nmi_or_fatal() {
            return;
        }
        let _ = self.with_serial_tx(|s| s.step());
        let _ = self.with_serial_rx(|r| r.poll_hardware());
        let _ = self.with_gop(|g| g.step());

        let pending = self
            .control
            .try_lock()
            .ok()
            .and_then(|tbl| tbl.next_queued());
        if let Some((idx, req_id, ctrl_op, _target_mask)) = pending {
            let gop_res = self.with_gop(|g| {
                if !matches!(
                    g.state(),
                    BackendLifecycle::Ready | BackendLifecycle::Degraded
                ) {
                    return (CTRL_STATE_UNAVAILABLE, 0u32, 0u32);
                }
                let op_res = if ctrl_op == CTRL_OP_CLEAR {
                    g.clear_now()
                } else {
                    g.redraw_now()
                };
                match op_res {
                    Ok(()) => (CTRL_STATE_COMPLETED, TARGET_GOP, 0),
                    Err(_) => (CTRL_STATE_FAILED, 0, 1),
                }
            });
            let (st, affected, detail) = gop_res.unwrap_or((CTRL_STATE_FAILED, 0, 2));
            if let Ok(mut tbl) = self.control.try_lock() {
                tbl.finish(idx, req_id, st, affected, detail);
            }
        }
    }
}
