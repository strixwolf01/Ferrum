// SPDX-License-Identifier: GPL-2.0-or-later

//! Ferrum Native Shell (`WP-15`, `D-01`–`D-10`).
//!
//! Runs as an independent Userspace command environment communicating with the
//! Kernel Console Core exclusively over the narrow versioned Console IPC protocol.
//! Enforces interactive readiness: never prints a fake prompt unless a verified
//! input backend is `Ready` AND the caller holds Console Read authority.

pub mod commands;
pub mod parser;
#[cfg(test)]
mod tests;

use ferrum_abi::console::{
    CONSOLE_MAX_REQ_PAYLOAD, READ_STATUS_DATA, READ_STATUS_UNAVAILABLE, SHELL_RESULT_INVALID_INPUT,
};

pub use commands::{
    BoundedOutputBuf, COMMANDS, CommandSpec, ServiceReply, ShellTransport, execute_command,
    lookup_command, result_class_str,
};
pub use parser::{
    MAX_ARG_BYTES, MAX_ARGS, MAX_LINE_BYTES, MAX_OUTPUT_BYTES, ParseError, ParsedCommand,
    parse_command_line, parse_command_line_into,
};

pub const SHELL_PROMPT: &[u8] = b"ferrum> ";
pub const SHELL_BANNER: &[u8] = b"[FSH] Ferrum Native Shell v1 ready (run 'guide')\n";
pub const SHELL_NO_INPUT_MSG: &[u8] =
    b"[FSH] INTERACTIVE=UNAVAILABLE REASON=NO_VERIFIED_INPUT_BACKEND\n";

/// Maximum read/idle polls before terminating a session when no input arrives.
pub const DEFAULT_MAX_IDLE_POLLS: usize = 200_000;
/// Hard bound on commands handled per interactive session.
pub const DEFAULT_MAX_SESSION_COMMANDS: usize = 64;

/// Writes valid UTF-8 output in IPC-sized chunks (`<= CONSOLE_MAX_REQ_PAYLOAD`)
/// without ever splitting a multi-byte UTF-8 character across chunk boundaries.
pub fn write_chunked(transport: &mut dyn ShellTransport, bytes: &[u8]) {
    let mut offset = 0usize;
    while offset < bytes.len() {
        let rem = &bytes[offset..];
        let mut take = rem.len().min(CONSOLE_MAX_REQ_PAYLOAD);
        while take > 0 && core::str::from_utf8(&rem[..take]).is_err() {
            take -= 1;
        }
        if take == 0 {
            break;
        }
        let _ = transport.write_console(&rem[..take]);
        offset += take;
    }
}

/// Interactive Shell session outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionExit {
    CleanEot,
    InteractiveUnavailable,
    CommandLimitReached,
    IdleTimeout,
}

/// Reusable static-friendly session state (`~4.5 KiB`) so Ring 3 stacks stay small.
pub struct ShellSessionState {
    line: [u8; MAX_LINE_BYTES],
    line_len: usize,
    oversized: bool,
    parsed: ParsedCommand,
    pub out_buf: BoundedOutputBuf,
}

impl ShellSessionState {
    pub const fn new() -> Self {
        Self {
            line: [0u8; MAX_LINE_BYTES],
            line_len: 0,
            oversized: false,
            parsed: ParsedCommand::empty(),
            out_buf: BoundedOutputBuf::new(),
        }
    }

    /// Runs the interactive Shell session after validating real input readiness.
    pub fn run(
        &mut self,
        transport: &mut dyn ShellTransport,
        has_read_cap: bool,
        max_commands: usize,
        max_idle_polls: usize,
    ) -> SessionExit {
        let query = match transport.query_console() {
            Ok(q) => q,
            Err(_) => {
                write_chunked(transport, SHELL_NO_INPUT_MSG);
                return SessionExit::InteractiveUnavailable;
            }
        };
        if query.interactive_ready == 0 || !has_read_cap {
            write_chunked(transport, SHELL_NO_INPUT_MSG);
            return SessionExit::InteractiveUnavailable;
        }

        write_chunked(transport, SHELL_BANNER);
        write_chunked(transport, SHELL_PROMPT);

        let mut rx_buf = [0u8; 64];
        let mut cmds_run = 0usize;
        let mut idle_polls = 0usize;
        self.line_len = 0;
        self.oversized = false;

        loop {
            let (n, status) = match transport.read_console(&mut rx_buf) {
                Ok(pair) => pair,
                Err(_) => {
                    write_chunked(transport, SHELL_NO_INPUT_MSG);
                    return SessionExit::InteractiveUnavailable;
                }
            };
            if status == READ_STATUS_UNAVAILABLE {
                write_chunked(transport, SHELL_NO_INPUT_MSG);
                return SessionExit::InteractiveUnavailable;
            }
            if status != READ_STATUS_DATA || n == 0 {
                idle_polls += 1;
                if idle_polls >= max_idle_polls {
                    return SessionExit::IdleTimeout;
                }
                continue;
            }
            idle_polls = 0;

            for &b in &rx_buf[..n] {
                match b {
                    0x04 => {
                        write_chunked(transport, b"\n[FSH] SESSION=CLOSED\n");
                        return SessionExit::CleanEot;
                    }
                    b'\r' | b'\n' => {
                        write_chunked(transport, b"\n");
                        if self.oversized {
                            self.out_buf.clear();
                            self.out_buf
                                .push_str("[FSH] CMD= RESULT=INVALID_INPUT\nLINE_TOO_LONG\n[FSH] END RESULT=INVALID_INPUT\n");
                            write_chunked(transport, self.out_buf.as_bytes());
                            cmds_run += 1;
                        } else {
                            match parse_command_line_into(
                                &self.line[..self.line_len],
                                &mut self.parsed,
                            ) {
                                Ok(false) => {}
                                Ok(true) => {
                                    let _ =
                                        execute_command(&self.parsed, transport, &mut self.out_buf);
                                    write_chunked(transport, self.out_buf.as_bytes());
                                    cmds_run += 1;
                                }
                                Err(err) => {
                                    self.out_buf.clear();
                                    self.out_buf.push_str("[FSH] CMD= RESULT=");
                                    self.out_buf
                                        .push_str(result_class_str(SHELL_RESULT_INVALID_INPUT));
                                    self.out_buf.push_str("\n");
                                    self.out_buf.push_str(err.as_str());
                                    self.out_buf.push_str("\n[FSH] END RESULT=");
                                    self.out_buf
                                        .push_str(result_class_str(SHELL_RESULT_INVALID_INPUT));
                                    self.out_buf.push_str("\n");
                                    write_chunked(transport, self.out_buf.as_bytes());
                                    cmds_run += 1;
                                }
                            }
                        }
                        self.line_len = 0;
                        self.oversized = false;
                        if cmds_run >= max_commands {
                            write_chunked(transport, b"[FSH] SESSION=LIMIT\n");
                            return SessionExit::CommandLimitReached;
                        }
                        write_chunked(transport, SHELL_PROMPT);
                    }
                    0x08 | 0x7F => {
                        if !self.oversized && self.line_len > 0 {
                            self.line_len -= 1;
                            // Pop trailing UTF-8 continuation bytes so backspace removes a whole char.
                            while self.line_len > 0 && (self.line[self.line_len] & 0xC0) == 0x80 {
                                self.line_len -= 1;
                            }
                        }
                    }
                    byte => {
                        if self.line_len < MAX_LINE_BYTES {
                            self.line[self.line_len] = byte;
                            self.line_len += 1;
                        } else {
                            self.oversized = true;
                        }
                    }
                }
            }
        }
    }
}

impl Default for ShellSessionState {
    fn default() -> Self {
        Self::new()
    }
}
