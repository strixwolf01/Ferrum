// SPDX-License-Identifier: GPL-2.0-or-later

//! Unit tests for Ferrum Native Shell parser, static command table, bounded output,
//! and interactive readiness gate (`WP-15`, `D-03`–`D-10`, `FNC-V-09`).

extern crate std;
use std::collections::VecDeque;
use std::string::String;
use std::vec::Vec;

use ferrum_abi::as_bytes;
use ferrum_abi::console::{
    BACKEND_STATE_READY, BACKEND_STATE_UNAVAILABLE, CONSOLE_DETAIL_PLATFORM_UNSUPPORTED,
    CONSOLE_DETAIL_TEST_GATED, CONSOLE_PROTO_VERSION_1, CTRL_STATE_COMPLETED,
    ConsoleControlPayload, ConsoleQueryPayload, READ_STATUS_DATA, READ_STATUS_NO_DATA,
    READ_STATUS_UNAVAILABLE, SHELL_RESULT_DENIED, SHELL_RESULT_INVALID_INPUT, SHELL_RESULT_SUCCESS,
    SHELL_RESULT_UNAVAILABLE, SHELL_RESULT_UNKNOWN_COMMAND, SelfTestResultSnap, SysAboutSnap,
    SysClockSnap, SysCpuSnap, SysInspectSnap, SysRamSnap, SysTasksSnap, SysThreadsSnap,
};

use super::*;

struct MockTransport {
    interactive_ready: bool,
    test_mode: bool,
    has_power_cap: bool,
    fpu_ready: u8,
    input: VecDeque<u8>,
    output: Vec<u8>,
    queries: usize,
}

impl MockTransport {
    fn new(interactive_ready: bool, test_mode: bool, has_power_cap: bool) -> Self {
        Self {
            interactive_ready,
            test_mode,
            has_power_cap,
            fpu_ready: 1,
            input: VecDeque::new(),
            output: Vec::new(),
            queries: 0,
        }
    }

    fn output_str(&self) -> &str {
        core::str::from_utf8(&self.output).unwrap()
    }
}

fn reply_with<T: ferrum_abi::AbiPod>(class: u32, detail: u32, val: &T) -> ServiceReply {
    let mut r = ServiceReply::empty(class, detail);
    let b = as_bytes(val);
    r.payload[..b.len()].copy_from_slice(b);
    r.payload_len = b.len();
    r
}

impl ShellTransport for MockTransport {
    fn query_console(&mut self) -> Result<ConsoleQueryPayload, u32> {
        self.queries += 1;
        Ok(ConsoleQueryPayload {
            negotiated_version: CONSOLE_PROTO_VERSION_1,
            backend_count: 2,
            interactive_ready: u8::from(self.interactive_ready),
            serial_tx_cap: 1,
            serial_rx_cap: u8::from(self.interactive_ready),
            gop_output_cap: 1,
            max_line_bytes: 256,
            max_output_bytes: 4096,
            max_ipc_text_bytes: 88,
            serial_tx_state: BACKEND_STATE_READY,
            serial_rx_state: if self.interactive_ready {
                BACKEND_STATE_READY
            } else {
                BACKEND_STATE_UNAVAILABLE
            },
            gop_state: BACKEND_STATE_READY,
            reserved0: 0,
            serial_tx_degraded_mask: 0,
            serial_rx_degraded_mask: 0,
            gop_degraded_mask: 0,
            gop_cols: 100,
            gop_rows: 37,
            gop_bpp: 32,
            reserved1: 0,
            gop_width: 800,
            gop_height: 600,
            serial_tx_drops: 0,
            serial_tx_errors: 0,
            serial_rx_drops: 0,
            serial_rx_errors: 0,
            gop_drops: 0,
            gop_errors: 0,
            reserved2: 0,
        })
    }

    fn write_console(&mut self, text: &[u8]) -> Result<ServiceReply, u32> {
        self.output.extend_from_slice(text);
        Ok(ServiceReply::empty(SHELL_RESULT_SUCCESS, 0))
    }

    fn read_console(&mut self, out: &mut [u8]) -> Result<(usize, u32), u32> {
        if !self.interactive_ready {
            return Ok((0, READ_STATUS_UNAVAILABLE));
        }
        let mut n = 0;
        while n < out.len() {
            let Some(b) = self.input.pop_front() else {
                break;
            };
            out[n] = b;
            n += 1;
        }
        if n == 0 {
            Ok((0, READ_STATUS_NO_DATA))
        } else {
            Ok((n, READ_STATUS_DATA))
        }
    }

    fn control_console(&mut self, ctrl_op: u16, target_mask: u32) -> Result<ServiceReply, u32> {
        let p = ConsoleControlPayload {
            control_op: ctrl_op,
            control_state: CTRL_STATE_COMPLETED,
            target_mask,
            affected_backends: target_mask,
            detail: 0,
            kernel_req_id: 0,
        };
        Ok(reply_with(SHELL_RESULT_SUCCESS, 0, &p))
    }

    fn sys_inspect(&mut self, sub_op: u16) -> Result<ServiceReply, u32> {
        match sub_op {
            1 => {
                let mut name = [0u8; 16];
                name[..6].copy_from_slice(b"Limine");
                let mut ver = [0u8; 8];
                ver[..3].copy_from_slice(b"8.7");
                Ok(reply_with(
                    SHELL_RESULT_SUCCESS,
                    sub_op as u32,
                    &SysAboutSnap {
                        abi_version: 1,
                        boot_contract_major: 1,
                        boot_contract_minor: 0,
                        phys_addr_bits: 40,
                        test_mode: u8::from(self.test_mode),
                        framebuffer_present: 1,
                        irq_controller: 1,
                        boot_features: 0x1F,
                        bootloader_name_len: 6,
                        bootloader_ver_len: 3,
                        reserved: [0; 6],
                        bootloader_name: name,
                        bootloader_ver: ver,
                    },
                ))
            }
            2 => Ok(reply_with(
                SHELL_RESULT_SUCCESS,
                sub_op as u32,
                &SysInspectSnap {
                    init_stage: 6,
                    irq_controller: 1,
                    diag_ordinary_len: 12,
                    diag_overflowed: 0,
                    diag_fatal_present: 0,
                    nmi_recorded: 0,
                    fb_validated: 1,
                    active_channels: 1,
                    reserved: 0,
                    total_admitted_frames: 60000,
                    free_frames: 59000,
                    uptime_ns: 123_456,
                },
            )),
            3 => Ok(reply_with(
                SHELL_RESULT_SUCCESS,
                sub_op as u32,
                &SysCpuSnap {
                    fpu_ready: self.fpu_ready,
                    save_mode: 1,
                    dispatch_tier: 1,
                    needs_amd_clear: 0,
                    has_avx_ready: 0,
                    has_avx2_ready: 0,
                    nx_enabled: 1,
                    wp_enabled: 1,
                    xsave_area_size: 512,
                    phys_addr_bits: 40,
                    enabled_xcr0: 0,
                    tsc_hz: 0,
                    invariant_tsc: 0,
                    reserved: [0; 7],
                },
            )),
            4 => Ok(reply_with(
                SHELL_RESULT_SUCCESS,
                sub_op as u32,
                &SysRamSnap {
                    total_admitted_frames: 60000,
                    free_frames: 59000,
                    allocated_frames: 1000,
                    quarantined_frames: 0,
                    free_extent_count: 4,
                    active_extent_count: 10,
                    kernel_pt_frames: 20,
                    active_address_spaces: 1,
                    fb_reserved_pages: 469,
                    fb_bytes: 1_920_000,
                },
            )),
            5 => Ok(reply_with(
                SHELL_RESULT_SUCCESS,
                sub_op as u32,
                &SysThreadsSnap {
                    ready: 1,
                    running: 1,
                    blocked: 0,
                    exited: 0,
                    sched_active: 1,
                    reserved: 0,
                    context_switches: 5,
                    timer_preemptions: 2,
                    idle_entries: 1,
                },
            )),
            6 => Ok(reply_with(
                SHELL_RESULT_SUCCESS,
                sub_op as u32,
                &SysTasksSnap {
                    proc_ready: 1,
                    proc_exiting: 0,
                    proc_exited: 0,
                    proc_quarantined: 0,
                    dom_active_user: 1,
                    dom_active_kernel: 1,
                    dom_closing: 0,
                    dom_quarantined: 0,
                    active_channels: 1,
                    reserved: 0,
                },
            )),
            7 => Ok(reply_with(
                SHELL_RESULT_SUCCESS,
                sub_op as u32,
                &SysClockSnap {
                    uptime_ns: 42_000_000,
                    ticks: 4,
                    ns_per_tick: 10_000_000,
                    irq_controller: 1,
                    invariant_tsc: 0,
                    reserved: 0,
                },
            )),
            _ => Ok(ServiceReply::empty(SHELL_RESULT_INVALID_INPUT, 0)),
        }
    }

    fn run_self_test(&mut self, test_id: u16) -> Result<ServiceReply, u32> {
        if !self.test_mode {
            return Ok(ServiceReply::empty(
                SHELL_RESULT_DENIED,
                CONSOLE_DETAIL_TEST_GATED,
            ));
        }
        Ok(reply_with(
            SHELL_RESULT_SUCCESS,
            test_id as u32,
            &SelfTestResultSnap {
                test_id,
                passed: 1,
                registered_mask: 0x1E,
                detail0: 1,
                detail1: 2,
                reserved: 0,
            },
        ))
    }

    fn power_request(&mut self, _power_op: u16) -> Result<ServiceReply, u32> {
        if !self.has_power_cap {
            return Ok(ServiceReply::empty(SHELL_RESULT_DENIED, 0));
        }
        Ok(ServiceReply::empty(
            SHELL_RESULT_UNAVAILABLE,
            CONSOLE_DETAIL_PLATFORM_UNSUPPORTED,
        ))
    }
}

#[test]
fn parser_bounds_quoting_utf8_and_forbidden_syntax() {
    assert!(matches!(parse_command_line(b"   \t "), Ok(None)));

    let Some(p) = parse_command_line(b"say \"hello \\\"world\\\"\" 'a | b' \xC3\xA9").unwrap()
    else {
        panic!("expected command");
    };
    assert_eq!(p.command_str(), "say");
    assert_eq!(p.arg_count(), 3);
    assert_eq!(p.arg_str(0), Some("hello \"world\""));
    assert_eq!(p.arg_str(1), Some("a | b"));
    assert_eq!(p.arg_str(2), Some("é"));

    // Exact 16 arguments and 64-byte argument succeed.
    let mut line = String::from("cmd");
    for i in 0..MAX_ARGS {
        line.push(' ');
        line.push((b'a' + (i as u8)) as char);
    }
    let Some(p16) = parse_command_line(line.as_bytes()).unwrap() else {
        panic!("expected 16 args");
    };
    assert_eq!(p16.arg_count(), MAX_ARGS);

    // 17th argument fails.
    line.push_str(" z");
    assert_eq!(
        parse_command_line(line.as_bytes()).err(),
        Some(ParseError::TooManyArguments)
    );

    // 64-byte arg succeeds; 65-byte arg fails.
    let mut exact_arg = String::from("say ");
    exact_arg.extend(core::iter::repeat_n('x', MAX_ARG_BYTES));
    assert!(parse_command_line(exact_arg.as_bytes()).is_ok());
    exact_arg.push('x');
    assert_eq!(
        parse_command_line(exact_arg.as_bytes()).err(),
        Some(ParseError::ArgumentTooLong)
    );

    // 257-byte line fails.
    let long_line = [b'a'; MAX_LINE_BYTES + 1];
    assert_eq!(
        parse_command_line(&long_line).err(),
        Some(ParseError::LineTooLong)
    );

    // Invalid UTF-8, control chars, unterminated quotes, bad escapes, forbidden syntax.
    assert_eq!(
        parse_command_line(&[0xFF, 0xFE]).err(),
        Some(ParseError::InvalidUtf8)
    );
    assert_eq!(
        parse_command_line(b"say \x1b[31m").err(),
        Some(ParseError::ControlCharacter)
    );
    assert_eq!(
        parse_command_line(b"say \"unterminated").err(),
        Some(ParseError::UnterminatedQuote)
    );
    assert_eq!(
        parse_command_line(b"say \"bad\\nescape\"").err(),
        Some(ParseError::InvalidEscape)
    );
    assert_eq!(
        parse_command_line(b"say foo\"bar\"").err(),
        Some(ParseError::MalformedTokenBoundary)
    );
    for bad in [
        &b"about | ram"[..],
        b"about > x",
        b"about < x",
        b"about; ram",
        b"about &",
        b"say $HOME",
        b"say `id`",
        b"say *",
    ] {
        assert_eq!(
            parse_command_line(bad).err(),
            Some(ParseError::UnsupportedSyntax),
            "expected syntax rejection for {:?}",
            bad
        );
    }
}

#[test]
fn commands_cover_all_13_and_reject_deferred_or_unknown() {
    let mut tx = MockTransport::new(true, true, false);
    let mut out = BoundedOutputBuf::new();

    assert_eq!(COMMANDS.len(), 13);
    for line in [
        &b"guide"[..],
        b"say \"hello ferrum\"",
        b"reset-view",
        b"about",
        b"inspect",
        b"inspect console",
        b"cpu",
        b"ram",
        b"threads",
        b"tasks",
        b"clock",
        b"verify list",
        b"verify console-isolation",
        b"verify clock-monotonic",
        b"verify pmm-fb-exclusion",
        b"verify fpu-ready",
    ] {
        let Some(p) = parse_command_line(line).unwrap() else {
            panic!("expected command");
        };
        assert_eq!(
            execute_command(&p, &mut tx, &mut out),
            SHELL_RESULT_SUCCESS,
            "failed line {:?}",
            line
        );
    }

    // `ram` reports reserved page count and never leaks a raw framebuffer physical address.
    let Some(ram_p) = parse_command_line(b"ram").unwrap() else {
        panic!("expected ram");
    };
    assert_eq!(
        execute_command(&ram_p, &mut tx, &mut out),
        SHELL_RESULT_SUCCESS
    );
    let ram_out = core::str::from_utf8(out.as_bytes()).unwrap();
    assert!(ram_out.contains("fb_pages=469"));
    assert!(!ram_out.contains("fb_phys="));

    // `cpu` reports UNAVAILABLE if capability state is not ready.
    tx.fpu_ready = 0;
    let Some(cpu_p) = parse_command_line(b"cpu").unwrap() else {
        panic!("expected cpu");
    };
    assert_eq!(
        execute_command(&cpu_p, &mut tx, &mut out),
        SHELL_RESULT_UNAVAILABLE
    );
    let cpu_out = core::str::from_utf8(out.as_bytes()).unwrap();
    assert!(cpu_out.contains("cpu capability state unavailable"));
    tx.fpu_ready = 1;

    // Power without capability -> DENIED; with capability -> honest UNAVAILABLE.
    let Some(rp) = parse_command_line(b"restart").unwrap() else {
        panic!("expected restart");
    };
    assert_eq!(execute_command(&rp, &mut tx, &mut out), SHELL_RESULT_DENIED);
    tx.has_power_cap = true;
    assert_eq!(
        execute_command(&rp, &mut tx, &mut out),
        SHELL_RESULT_UNAVAILABLE
    );
    let Some(pp) = parse_command_line(b"poweroff").unwrap() else {
        panic!("expected poweroff");
    };
    assert_eq!(
        execute_command(&pp, &mut tx, &mut out),
        SHELL_RESULT_UNAVAILABLE
    );

    // Production mode denies `verify`.
    tx.test_mode = false;
    let Some(vp) = parse_command_line(b"verify console-isolation").unwrap() else {
        panic!("expected verify");
    };
    assert_eq!(execute_command(&vp, &mut tx, &mut out), SHELL_RESULT_DENIED);

    // Deferred commands and `exe` must stay UNKNOWN_COMMAND (never fake stubs).
    for unknown in [
        &b"catalog"[..],
        b"open-data",
        b"make-node",
        b"duplicate",
        b"relocate",
        b"remove-node",
        b"launch",
        b"exe",
    ] {
        let Some(up) = parse_command_line(unknown).unwrap() else {
            panic!("expected command");
        };
        assert_eq!(
            execute_command(&up, &mut tx, &mut out),
            SHELL_RESULT_UNKNOWN_COMMAND
        );
    }

    // Output buffer clamps strictly at 4 KiB on UTF-8 boundaries.
    out.clear();
    for _ in 0..200 {
        out.push_str("0123456789abcdef0123456789abcdef");
    }
    assert!(out.is_truncated());
    assert!(out.as_bytes().len() <= MAX_OUTPUT_BYTES);
    assert!(core::str::from_utf8(out.as_bytes()).is_ok());
}

#[test]
fn interactive_session_gates_on_verified_input_and_handles_oversized_line() {
    // 1. No verified input -> NEVER emit prompt.
    let mut no_rx = MockTransport::new(false, true, false);
    let mut session = ShellSessionState::new();
    assert_eq!(
        session.run(&mut no_rx, true, 16, 10),
        SessionExit::InteractiveUnavailable
    );
    assert!(!no_rx.output_str().contains("ferrum> "));
    assert!(no_rx.output_str().contains("INTERACTIVE=UNAVAILABLE"));

    // 2. Verified input but missing Read capability -> NEVER emit prompt.
    let mut no_cap = MockTransport::new(true, true, false);
    assert_eq!(
        session.run(&mut no_cap, false, 16, 10),
        SessionExit::InteractiveUnavailable
    );
    assert!(!no_cap.output_str().contains("ferrum> "));

    // 3. Verified input + Read cap -> prompt, backspace, oversized rejection, clean EOT.
    let mut ok_rx = MockTransport::new(true, true, false);
    ok_rx.input.extend(b"sax\x08y hi\n");
    ok_rx
        .input
        .extend(core::iter::repeat_n(b'z', MAX_LINE_BYTES + 10));
    ok_rx.input.push_back(b'\n');
    ok_rx.input.push_back(0x04);
    assert_eq!(
        session.run(&mut ok_rx, true, 16, 100),
        SessionExit::CleanEot
    );
    let s = ok_rx.output_str();
    assert!(s.contains("ferrum> "));
    assert!(s.contains("hi\n[FSH] END RESULT=SUCCESS"));
    assert!(s.contains("LINE_TOO_LONG"));
    assert!(s.contains("SESSION=CLOSED"));
}
