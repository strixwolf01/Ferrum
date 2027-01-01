// SPDX-License-Identifier: GPL-2.0-or-later

//! Explicit static command registration and D-09 result formatting for the
//! Ferrum Native Shell (`WP-15`, `D-05`–`D-10`).
//!
//! No dynamic command lookup, no global resource registry, no fake stubs for
//! deferred filesystem/program commands.

use ferrum_abi::console::{
    BACKEND_STATE_DEGRADED, BACKEND_STATE_FAILED, BACKEND_STATE_INITIALIZING, BACKEND_STATE_READY,
    CONSOLE_DETAIL_PLATFORM_UNSUPPORTED, CONSOLE_DETAIL_TEST_GATED, CTRL_OP_CLEAR,
    CTRL_STATE_COMPLETED, CTRL_STATE_QUEUED, ConsoleControlPayload, ConsoleQueryPayload,
    INSPECT_ABOUT, INSPECT_CLOCK, INSPECT_CPU, INSPECT_RAM, INSPECT_SUMMARY, INSPECT_TASKS,
    INSPECT_THREADS, POWER_OP_POWEROFF, POWER_OP_RESTART, SELF_TEST_CLOCK_MONOTONIC,
    SELF_TEST_CONSOLE_ISOLATION, SELF_TEST_FPU_READY, SELF_TEST_LIST, SELF_TEST_PMM_FB_EXCLUSION,
    SHELL_RESULT_DENIED, SHELL_RESULT_FAILED, SHELL_RESULT_INVALID_INPUT, SHELL_RESULT_SUCCESS,
    SHELL_RESULT_UNAVAILABLE, SHELL_RESULT_UNKNOWN_COMMAND, SelfTestResultSnap, SysAboutSnap,
    SysClockSnap, SysCpuSnap, SysInspectSnap, SysRamSnap, SysTasksSnap, SysThreadsSnap, TARGET_GOP,
};
use ferrum_abi::from_bytes;

use super::parser::{MAX_OUTPUT_BYTES, ParsedCommand};

/// Outer D-09 command result label.
pub const fn result_class_str(class: u32) -> &'static str {
    match class {
        SHELL_RESULT_SUCCESS => "SUCCESS",
        SHELL_RESULT_INVALID_INPUT => "INVALID_INPUT",
        SHELL_RESULT_UNKNOWN_COMMAND => "UNKNOWN_COMMAND",
        SHELL_RESULT_DENIED => "DENIED",
        SHELL_RESULT_UNAVAILABLE => "UNAVAILABLE",
        _ => "FAILED",
    }
}

const fn backend_state_str(st: u8) -> &'static str {
    match st {
        BACKEND_STATE_INITIALIZING => "Initializing",
        BACKEND_STATE_READY => "Ready",
        BACKEND_STATE_DEGRADED => "Degraded",
        BACKEND_STATE_FAILED => "Failed",
        _ => "Unavailable",
    }
}

const fn save_mode_str(m: u8) -> &'static str {
    match m {
        1 => "Fxsave",
        2 => "Xsave",
        3 => "Xsaveopt",
        _ => "None",
    }
}

const fn tier_str(t: u8) -> &'static str {
    match t {
        1 => "Sse2",
        2 => "Sse42",
        3 => "Avx2",
        _ => "Baseline",
    }
}

const fn irq_ctrl_str(c: u32) -> &'static str {
    match c {
        1 => "APIC",
        _ => "PIC",
    }
}

/// Fixed 4 KiB bounded output accumulator (no heap allocation, saturates cleanly).
pub struct BoundedOutputBuf {
    buf: [u8; MAX_OUTPUT_BYTES],
    len: usize,
    truncated: bool,
}

impl BoundedOutputBuf {
    pub const fn new() -> Self {
        Self {
            buf: [0u8; MAX_OUTPUT_BYTES],
            len: 0,
            truncated: false,
        }
    }

    pub fn clear(&mut self) {
        self.len = 0;
        self.truncated = false;
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.buf[..self.len]
    }

    pub const fn is_truncated(&self) -> bool {
        self.truncated
    }

    pub fn push_bytes(&mut self, data: &[u8]) {
        let avail = MAX_OUTPUT_BYTES.saturating_sub(self.len);
        if data.len() > avail {
            self.truncated = true;
            // Truncate on a valid UTF-8 char boundary.
            let mut take = avail;
            while take > 0 && core::str::from_utf8(&data[..take]).is_err() {
                take -= 1;
            }
            self.buf[self.len..self.len + take].copy_from_slice(&data[..take]);
            self.len += take;
            return;
        }
        self.buf[self.len..self.len + data.len()].copy_from_slice(data);
        self.len += data.len();
    }

    pub fn push_str(&mut self, s: &str) {
        self.push_bytes(s.as_bytes());
    }

    pub fn push_u64(&mut self, mut v: u64) {
        if v == 0 {
            self.push_str("0");
            return;
        }
        let mut tmp = [0u8; 20];
        let mut n = 0usize;
        while v > 0 && n < tmp.len() {
            tmp[n] = b'0' + (v % 10) as u8;
            v /= 10;
            n += 1;
        }
        for i in (0..n).rev() {
            self.push_bytes(&[tmp[i]]);
        }
    }

    pub fn push_hex_u64(&mut self, v: u64) {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        self.push_str("0x");
        let mut started = false;
        for shift in (0..16).rev() {
            let nibble = ((v >> (shift * 4)) & 0xF) as usize;
            if nibble != 0 || started || shift == 0 {
                started = true;
                self.push_bytes(&[HEX[nibble]]);
            }
        }
    }
}

impl Default for BoundedOutputBuf {
    fn default() -> Self {
        Self::new()
    }
}

/// Narrow Userspace transport response returned by [`ShellTransport`].
#[derive(Clone, Copy)]
pub struct ServiceReply {
    pub result_class: u32,
    pub detail_code: u32,
    pub flags: u16,
    pub payload: [u8; ferrum_abi::console::CONSOLE_MAX_RESP_PAYLOAD],
    pub payload_len: usize,
}

impl ServiceReply {
    pub const fn empty(result_class: u32, detail_code: u32) -> Self {
        Self {
            result_class,
            detail_code,
            flags: 0,
            payload: [0u8; ferrum_abi::console::CONSOLE_MAX_RESP_PAYLOAD],
            payload_len: 0,
        }
    }

    pub fn payload_slice(&self) -> &[u8] {
        &self.payload[..self.payload_len]
    }
}

/// Abstract IPC transport used by both live Ring 3 `ferrum-shell` and host tests.
pub trait ShellTransport {
    fn query_console(&mut self) -> Result<ConsoleQueryPayload, u32>;
    fn write_console(&mut self, text: &[u8]) -> Result<ServiceReply, u32>;
    fn read_console(&mut self, out: &mut [u8]) -> Result<(usize, u32), u32>;
    fn control_console(&mut self, ctrl_op: u16, target_mask: u32) -> Result<ServiceReply, u32>;
    fn sys_inspect(&mut self, sub_op: u16) -> Result<ServiceReply, u32>;
    fn run_self_test(&mut self, test_id: u16) -> Result<ServiceReply, u32>;
    fn power_request(&mut self, power_op: u16) -> Result<ServiceReply, u32>;
}

/// Static command descriptor (explicit allow-list, D-05).
pub struct CommandSpec {
    pub name: &'static str,
    pub usage: &'static str,
    pub summary: &'static str,
    pub handler: fn(&ParsedCommand, &mut dyn ShellTransport, &mut BoundedOutputBuf) -> u32,
}

/// Exact approved initial Ferrum Native Shell vocabulary (13 commands).
pub const COMMANDS: &[CommandSpec] = &[
    CommandSpec {
        name: "guide",
        usage: "guide",
        summary: "Show command help and usage",
        handler: cmd_guide,
    },
    CommandSpec {
        name: "say",
        usage: "say [text ...]",
        summary: "Print supplied UTF-8 text",
        handler: cmd_say,
    },
    CommandSpec {
        name: "reset-view",
        usage: "reset-view",
        summary: "Clear/redraw GOP view when available",
        handler: cmd_reset_view,
    },
    CommandSpec {
        name: "about",
        usage: "about",
        summary: "Show Ferrum build and handoff identity",
        handler: cmd_about,
    },
    CommandSpec {
        name: "inspect",
        usage: "inspect [console]",
        summary: "Show allow-listed system or console summary",
        handler: cmd_inspect,
    },
    CommandSpec {
        name: "cpu",
        usage: "cpu",
        summary: "Show validated CPU/FP/SIMD capability summary",
        handler: cmd_cpu,
    },
    CommandSpec {
        name: "ram",
        usage: "ram",
        summary: "Show PMM/VMM/framebuffer memory summary",
        handler: cmd_ram,
    },
    CommandSpec {
        name: "threads",
        usage: "threads",
        summary: "Show bounded scheduler and thread summary",
        handler: cmd_threads,
    },
    CommandSpec {
        name: "tasks",
        usage: "tasks",
        summary: "Show process, domain, and IPC summary",
        handler: cmd_tasks,
    },
    CommandSpec {
        name: "clock",
        usage: "clock",
        summary: "Show monotonic uptime and clock source",
        handler: cmd_clock,
    },
    CommandSpec {
        name: "verify",
        usage: "verify <list|console-isolation|clock-monotonic|pmm-fb-exclusion|fpu-ready>",
        summary: "Run registered bounded self-test (test-gated)",
        handler: cmd_verify,
    },
    CommandSpec {
        name: "restart",
        usage: "restart",
        summary: "Request controlled restart (auth + platform)",
        handler: cmd_restart,
    },
    CommandSpec {
        name: "poweroff",
        usage: "poweroff",
        summary: "Request controlled shutdown (auth + platform)",
        handler: cmd_poweroff,
    },
];

pub fn lookup_command(name: &str) -> Option<&'static CommandSpec> {
    COMMANDS.iter().find(|spec| spec.name == name)
}

/// Dispatches a parsed command and writes deterministic CI-friendly `[FSH]` framing into `out`.
pub fn execute_command(
    parsed: &ParsedCommand,
    transport: &mut dyn ShellTransport,
    out: &mut BoundedOutputBuf,
) -> u32 {
    let cmd_name = parsed.command_str();
    let Some(spec) = lookup_command(cmd_name) else {
        out.clear();
        out.push_str("[FSH] CMD=");
        out.push_str(cmd_name);
        out.push_str(" RESULT=UNKNOWN_COMMAND\n");
        out.push_str("Unknown command. Run 'guide'.\n");
        out.push_str("[FSH] END RESULT=UNKNOWN_COMMAND\n");
        return SHELL_RESULT_UNKNOWN_COMMAND;
    };

    // Write handler body into a fresh header/body sequence.
    out.clear();
    out.push_str("[FSH] CMD=");
    out.push_str(spec.name);
    out.push_str("\n");
    let res = (spec.handler)(parsed, transport, out);
    if out.is_truncated() {
        out.push_str("\n[truncated]\n");
    }
    out.push_str("[FSH] END RESULT=");
    out.push_str(result_class_str(res));
    out.push_str("\n");
    res
}

fn cmd_guide(
    parsed: &ParsedCommand,
    _transport: &mut dyn ShellTransport,
    out: &mut BoundedOutputBuf,
) -> u32 {
    if parsed.arg_count() != 0 {
        out.push_str("usage: guide\n");
        return SHELL_RESULT_INVALID_INPUT;
    }
    out.push_str("Ferrum Native Shell (WP-15, static commands):\n");
    for spec in COMMANDS {
        out.push_str("  ");
        out.push_str(spec.usage);
        out.push_str(" - ");
        out.push_str(spec.summary);
        out.push_str("\n");
    }
    SHELL_RESULT_SUCCESS
}

fn cmd_say(
    parsed: &ParsedCommand,
    _transport: &mut dyn ShellTransport,
    out: &mut BoundedOutputBuf,
) -> u32 {
    for i in 0..parsed.arg_count() {
        if i > 0 {
            out.push_str(" ");
        }
        if let Some(arg) = parsed.arg_str(i) {
            out.push_str(arg);
        }
    }
    out.push_str("\n");
    SHELL_RESULT_SUCCESS
}

fn cmd_reset_view(
    parsed: &ParsedCommand,
    transport: &mut dyn ShellTransport,
    out: &mut BoundedOutputBuf,
) -> u32 {
    if parsed.arg_count() != 0 {
        out.push_str("usage: reset-view\n");
        return SHELL_RESULT_INVALID_INPUT;
    }
    let reply = match transport.control_console(CTRL_OP_CLEAR, TARGET_GOP) {
        Ok(r) => r,
        Err(cls) => {
            out.push_str("reset-view error\n");
            return cls;
        }
    };
    if reply.result_class == SHELL_RESULT_SUCCESS
        && let Ok(cp) = from_bytes::<ConsoleControlPayload>(reply.payload_slice())
    {
        match cp.control_state {
            CTRL_STATE_COMPLETED => out.push_str("view=cleared affected=gop\n"),
            CTRL_STATE_QUEUED => {
                out.push_str("view=queued req_id=");
                out.push_u64(cp.kernel_req_id);
                out.push_str("\n");
            }
            _ => out.push_str("view=unchanged\n"),
        }
    } else {
        out.push_str("reset-view status=");
        out.push_str(result_class_str(reply.result_class));
        out.push_str("\n");
    }
    reply.result_class
}

fn cmd_about(
    parsed: &ParsedCommand,
    transport: &mut dyn ShellTransport,
    out: &mut BoundedOutputBuf,
) -> u32 {
    if parsed.arg_count() != 0 {
        out.push_str("usage: about\n");
        return SHELL_RESULT_INVALID_INPUT;
    }
    let reply = match transport.sys_inspect(INSPECT_ABOUT) {
        Ok(r) => r,
        Err(cls) => return cls,
    };
    if reply.result_class != SHELL_RESULT_SUCCESS {
        out.push_str("about status=");
        out.push_str(result_class_str(reply.result_class));
        out.push_str("\n");
        return reply.result_class;
    }
    let Ok(snap) = from_bytes::<SysAboutSnap>(reply.payload_slice()) else {
        return SHELL_RESULT_FAILED;
    };
    let bl_len = (snap.bootloader_name_len as usize).min(snap.bootloader_name.len());
    let ver_len = (snap.bootloader_ver_len as usize).min(snap.bootloader_ver.len());
    out.push_str("os=Ferrum abi=v");
    out.push_u64(snap.abi_version as u64);
    out.push_str(" boot_contract=");
    out.push_u64(snap.boot_contract_major as u64);
    out.push_str(".");
    out.push_u64(snap.boot_contract_minor as u64);
    out.push_str(" pa_bits=");
    out.push_u64(snap.phys_addr_bits as u64);
    out.push_str(" test_mode=");
    out.push_u64(snap.test_mode as u64);
    out.push_str(" fb=");
    out.push_u64(snap.framebuffer_present as u64);
    out.push_str(" irq=");
    out.push_str(irq_ctrl_str(snap.irq_controller as u32));
    out.push_str(" bootloader=");
    if let Ok(name) = core::str::from_utf8(&snap.bootloader_name[..bl_len]) {
        out.push_str(name);
    }
    out.push_str("/");
    if let Ok(ver) = core::str::from_utf8(&snap.bootloader_ver[..ver_len]) {
        out.push_str(ver);
    }
    out.push_str("\n");
    SHELL_RESULT_SUCCESS
}

fn cmd_inspect(
    parsed: &ParsedCommand,
    transport: &mut dyn ShellTransport,
    out: &mut BoundedOutputBuf,
) -> u32 {
    if parsed.arg_count() == 1 && parsed.arg_str(0) == Some("console") {
        let q = match transport.query_console() {
            Ok(s) => s,
            Err(cls) => {
                out.push_str("inspect console status=");
                out.push_str(result_class_str(cls));
                out.push_str("\n");
                return cls;
            }
        };
        out.push_str("console ver=");
        out.push_u64(q.negotiated_version as u64);
        out.push_str(" interactive=");
        out.push_u64(q.interactive_ready as u64);
        out.push_str(" serial_tx=");
        out.push_str(backend_state_str(q.serial_tx_state));
        out.push_str(" serial_rx=");
        out.push_str(backend_state_str(q.serial_rx_state));
        out.push_str(" gop=");
        out.push_str(backend_state_str(q.gop_state));
        out.push_str(" cols=");
        out.push_u64(q.gop_cols as u64);
        out.push_str(" rows=");
        out.push_u64(q.gop_rows as u64);
        out.push_str(" bpp=");
        out.push_u64(q.gop_bpp as u64);
        out.push_str(" drops=");
        out.push_u64(q.serial_tx_drops as u64);
        out.push_str("/");
        out.push_u64(q.serial_rx_drops as u64);
        out.push_str("/");
        out.push_u64(q.gop_drops as u64);
        out.push_str("\n");
        return SHELL_RESULT_SUCCESS;
    }
    if parsed.arg_count() != 0 {
        out.push_str("usage: inspect [console]\n");
        return SHELL_RESULT_INVALID_INPUT;
    }
    let reply = match transport.sys_inspect(INSPECT_SUMMARY) {
        Ok(r) => r,
        Err(cls) => return cls,
    };
    if reply.result_class != SHELL_RESULT_SUCCESS {
        return reply.result_class;
    }
    let Ok(snap) = from_bytes::<SysInspectSnap>(reply.payload_slice()) else {
        return SHELL_RESULT_FAILED;
    };
    out.push_str("stage=");
    out.push_u64(snap.init_stage as u64);
    out.push_str(" irq=");
    out.push_str(irq_ctrl_str(snap.irq_controller));
    out.push_str(" diag=");
    out.push_u64(snap.diag_ordinary_len as u64);
    out.push_str(" ovf=");
    out.push_u64(snap.diag_overflowed as u64);
    out.push_str(" fatal=");
    out.push_u64(snap.diag_fatal_present as u64);
    out.push_str(" nmi=");
    out.push_u64(snap.nmi_recorded as u64);
    out.push_str(" fb_valid=");
    out.push_u64(snap.fb_validated as u64);
    out.push_str(" ipc_ch=");
    out.push_u64(snap.active_channels as u64);
    out.push_str(" free_frames=");
    out.push_u64(snap.free_frames);
    out.push_str("\n");
    SHELL_RESULT_SUCCESS
}

fn cmd_cpu(
    parsed: &ParsedCommand,
    transport: &mut dyn ShellTransport,
    out: &mut BoundedOutputBuf,
) -> u32 {
    if parsed.arg_count() != 0 {
        out.push_str("usage: cpu\n");
        return SHELL_RESULT_INVALID_INPUT;
    }
    let reply = match transport.sys_inspect(INSPECT_CPU) {
        Ok(r) => r,
        Err(cls) => return cls,
    };
    if reply.result_class != SHELL_RESULT_SUCCESS {
        return reply.result_class;
    }
    let Ok(snap) = from_bytes::<SysCpuSnap>(reply.payload_slice()) else {
        return SHELL_RESULT_FAILED;
    };
    if snap.fpu_ready == 0 {
        out.push_str("cpu capability state unavailable\n");
        return SHELL_RESULT_UNAVAILABLE;
    }
    out.push_str("fpu_ready=");
    out.push_u64(snap.fpu_ready as u64);
    out.push_str(" mode=");
    out.push_str(save_mode_str(snap.save_mode));
    out.push_str(" tier=");
    out.push_str(tier_str(snap.dispatch_tier));
    out.push_str(" xcr0=");
    out.push_u64(snap.enabled_xcr0);
    out.push_str(" xsave_sz=");
    out.push_u64(snap.xsave_area_size as u64);
    out.push_str(" amd_clr=");
    out.push_u64(snap.needs_amd_clear as u64);
    out.push_str(" avx=");
    out.push_u64(snap.has_avx_ready as u64);
    out.push_str(" avx2=");
    out.push_u64(snap.has_avx2_ready as u64);
    out.push_str(" pa_bits=");
    out.push_u64(snap.phys_addr_bits as u64);
    out.push_str(" inv_tsc=");
    out.push_u64(snap.invariant_tsc as u64);
    out.push_str("\n");
    SHELL_RESULT_SUCCESS
}

fn cmd_ram(
    parsed: &ParsedCommand,
    transport: &mut dyn ShellTransport,
    out: &mut BoundedOutputBuf,
) -> u32 {
    if parsed.arg_count() != 0 {
        out.push_str("usage: ram\n");
        return SHELL_RESULT_INVALID_INPUT;
    }
    let reply = match transport.sys_inspect(INSPECT_RAM) {
        Ok(r) => r,
        Err(cls) => return cls,
    };
    if reply.result_class != SHELL_RESULT_SUCCESS {
        return reply.result_class;
    }
    let Ok(snap) = from_bytes::<SysRamSnap>(reply.payload_slice()) else {
        return SHELL_RESULT_FAILED;
    };
    out.push_str("frames_total=");
    out.push_u64(snap.total_admitted_frames);
    out.push_str(" free=");
    out.push_u64(snap.free_frames);
    out.push_str(" alloc=");
    out.push_u64(snap.allocated_frames);
    out.push_str(" quar=");
    out.push_u64(snap.quarantined_frames);
    out.push_str(" kpt=");
    out.push_u64(snap.kernel_pt_frames as u64);
    out.push_str(" spaces=");
    out.push_u64(snap.active_address_spaces as u64);
    out.push_str(" fb_pages=");
    out.push_u64(snap.fb_reserved_pages);
    out.push_str(" fb_bytes=");
    out.push_u64(snap.fb_bytes);
    out.push_str("\n");
    SHELL_RESULT_SUCCESS
}

fn cmd_threads(
    parsed: &ParsedCommand,
    transport: &mut dyn ShellTransport,
    out: &mut BoundedOutputBuf,
) -> u32 {
    if parsed.arg_count() != 0 {
        out.push_str("usage: threads\n");
        return SHELL_RESULT_INVALID_INPUT;
    }
    let reply = match transport.sys_inspect(INSPECT_THREADS) {
        Ok(r) => r,
        Err(cls) => return cls,
    };
    if reply.result_class != SHELL_RESULT_SUCCESS {
        return reply.result_class;
    }
    let Ok(snap) = from_bytes::<SysThreadsSnap>(reply.payload_slice()) else {
        return SHELL_RESULT_FAILED;
    };
    out.push_str("ready=");
    out.push_u64(snap.ready as u64);
    out.push_str(" running=");
    out.push_u64(snap.running as u64);
    out.push_str(" blocked=");
    out.push_u64(snap.blocked as u64);
    out.push_str(" exited=");
    out.push_u64(snap.exited as u64);
    out.push_str(" sched=");
    out.push_u64(snap.sched_active as u64);
    out.push_str(" switches=");
    out.push_u64(snap.context_switches);
    out.push_str(" preempts=");
    out.push_u64(snap.timer_preemptions);
    out.push_str(" idle=");
    out.push_u64(snap.idle_entries);
    out.push_str("\n");
    SHELL_RESULT_SUCCESS
}

fn cmd_tasks(
    parsed: &ParsedCommand,
    transport: &mut dyn ShellTransport,
    out: &mut BoundedOutputBuf,
) -> u32 {
    if parsed.arg_count() != 0 {
        out.push_str("usage: tasks\n");
        return SHELL_RESULT_INVALID_INPUT;
    }
    let reply = match transport.sys_inspect(INSPECT_TASKS) {
        Ok(r) => r,
        Err(cls) => return cls,
    };
    if reply.result_class != SHELL_RESULT_SUCCESS {
        return reply.result_class;
    }
    let Ok(snap) = from_bytes::<SysTasksSnap>(reply.payload_slice()) else {
        return SHELL_RESULT_FAILED;
    };
    out.push_str("procs=");
    out.push_u64(snap.proc_ready as u64);
    out.push_str("/");
    out.push_u64(snap.proc_exiting as u64);
    out.push_str("/");
    out.push_u64(snap.proc_exited as u64);
    out.push_str("/");
    out.push_u64(snap.proc_quarantined as u64);
    out.push_str(" dom_user=");
    out.push_u64(snap.dom_active_user as u64);
    out.push_str(" dom_kern=");
    out.push_u64(snap.dom_active_kernel as u64);
    out.push_str(" dom_closing=");
    out.push_u64(snap.dom_closing as u64);
    out.push_str(" ipc_ch=");
    out.push_u64(snap.active_channels as u64);
    out.push_str("\n");
    SHELL_RESULT_SUCCESS
}

fn cmd_clock(
    parsed: &ParsedCommand,
    transport: &mut dyn ShellTransport,
    out: &mut BoundedOutputBuf,
) -> u32 {
    if parsed.arg_count() != 0 {
        out.push_str("usage: clock\n");
        return SHELL_RESULT_INVALID_INPUT;
    }
    let reply = match transport.sys_inspect(INSPECT_CLOCK) {
        Ok(r) => r,
        Err(cls) => return cls,
    };
    if reply.result_class != SHELL_RESULT_SUCCESS {
        return reply.result_class;
    }
    let Ok(snap) = from_bytes::<SysClockSnap>(reply.payload_slice()) else {
        return SHELL_RESULT_FAILED;
    };
    out.push_str("uptime_ns=");
    out.push_u64(snap.uptime_ns);
    out.push_str(" ticks=");
    out.push_u64(snap.ticks);
    out.push_str(" ns_per_tick=");
    out.push_u64(snap.ns_per_tick);
    out.push_str(" src=");
    out.push_str(irq_ctrl_str(snap.irq_controller));
    out.push_str(" inv_tsc=");
    out.push_u64(snap.invariant_tsc as u64);
    out.push_str("\n");
    SHELL_RESULT_SUCCESS
}

fn cmd_verify(
    parsed: &ParsedCommand,
    transport: &mut dyn ShellTransport,
    out: &mut BoundedOutputBuf,
) -> u32 {
    if parsed.arg_count() != 1 {
        out.push_str(
            "usage: verify <list|console-isolation|clock-monotonic|pmm-fb-exclusion|fpu-ready>\n",
        );
        return SHELL_RESULT_INVALID_INPUT;
    }
    let name = parsed.arg_str(0).unwrap_or("");
    let test_id = match name {
        "list" => SELF_TEST_LIST,
        "console-isolation" => SELF_TEST_CONSOLE_ISOLATION,
        "clock-monotonic" => SELF_TEST_CLOCK_MONOTONIC,
        "pmm-fb-exclusion" => SELF_TEST_PMM_FB_EXCLUSION,
        "fpu-ready" => SELF_TEST_FPU_READY,
        _ => {
            out.push_str("unknown self-test: ");
            out.push_str(name);
            out.push_str("\n");
            return SHELL_RESULT_INVALID_INPUT;
        }
    };
    let reply = match transport.run_self_test(test_id) {
        Ok(r) => r,
        Err(cls) => return cls,
    };
    if reply.result_class == SHELL_RESULT_DENIED {
        if reply.detail_code == CONSOLE_DETAIL_TEST_GATED {
            out.push_str("verify denied: test-image gated\n");
        } else {
            out.push_str("verify denied: missing SelfTest capability\n");
        }
        return SHELL_RESULT_DENIED;
    }
    if let Ok(snap) = from_bytes::<SelfTestResultSnap>(reply.payload_slice()) {
        if test_id == SELF_TEST_LIST {
            out.push_str(
                "tests=console-isolation,clock-monotonic,pmm-fb-exclusion,fpu-ready mask=",
            );
            out.push_hex_u64(snap.registered_mask as u64);
            out.push_str("\n");
        } else {
            out.push_str("test=");
            out.push_str(name);
            out.push_str(" pass=");
            out.push_u64(snap.passed as u64);
            out.push_str(" d0=");
            out.push_hex_u64(snap.detail0);
            out.push_str(" d1=");
            out.push_hex_u64(snap.detail1);
            out.push_str("\n");
        }
    }
    reply.result_class
}

fn cmd_power_inner(
    parsed: &ParsedCommand,
    transport: &mut dyn ShellTransport,
    out: &mut BoundedOutputBuf,
    op: u16,
    name: &str,
) -> u32 {
    if parsed.arg_count() != 0 {
        out.push_str("usage: ");
        out.push_str(name);
        out.push_str("\n");
        return SHELL_RESULT_INVALID_INPUT;
    }
    let reply = match transport.power_request(op) {
        Ok(r) => r,
        Err(cls) => return cls,
    };
    if reply.result_class == SHELL_RESULT_DENIED {
        out.push_str(name);
        out.push_str(" denied: missing SystemPower capability\n");
    } else if reply.detail_code == CONSOLE_DETAIL_PLATFORM_UNSUPPORTED
        || reply.result_class == SHELL_RESULT_UNAVAILABLE
    {
        out.push_str(name);
        out.push_str(" unavailable: platform mechanism not implemented\n");
    } else {
        out.push_str(name);
        out.push_str(" status=");
        out.push_str(result_class_str(reply.result_class));
        out.push_str("\n");
    }
    reply.result_class
}

fn cmd_restart(
    parsed: &ParsedCommand,
    transport: &mut dyn ShellTransport,
    out: &mut BoundedOutputBuf,
) -> u32 {
    cmd_power_inner(parsed, transport, out, POWER_OP_RESTART, "restart")
}

fn cmd_poweroff(
    parsed: &ParsedCommand,
    transport: &mut dyn ShellTransport,
    out: &mut BoundedOutputBuf,
) -> u32 {
    cmd_power_inner(parsed, transport, out, POWER_OP_POWEROFF, "poweroff")
}
