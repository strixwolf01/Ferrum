// SPDX-License-Identifier: GPL-2.0-or-later

//! Bounded, versioned WP-15 Ferrum Native Console (FNC) & Shell IPC wire protocol (`v1`).
//!
//! Designed to travel over existing AC-04 point-to-point IPC Channels and existing
//! AC-07 ABI `v1` syscalls (`MAX_ABI_INLINE_PAYLOAD == 128` bytes). No new syscall
//! number or stable public ABI commitment is introduced.

use crate::syscall::MAX_ABI_INLINE_PAYLOAD;
use crate::{AbiPod, private};

pub const CONSOLE_PROTO_MAGIC: u32 = 0x464E_4331; // "FNC1"
pub const CONSOLE_PROTO_VERSION_1: u16 = 1;

pub const CONSOLE_MSG_KIND_REQUEST: u16 = 1;
pub const CONSOLE_MSG_KIND_RESPONSE: u16 = 2;
pub const CONSOLE_MSG_KIND_BOOTSTRAP: u16 = 3;

/// Narrow logical FNC operations (`WP-15-DESIGN.md` §12.1) plus read-only
/// inspection, test-gated self-test, and guarded power-control dispatch.
pub const CONSOLE_OP_QUERY: u16 = 1;
pub const CONSOLE_OP_WRITE: u16 = 2;
pub const CONSOLE_OP_READ: u16 = 3;
pub const CONSOLE_OP_CONTROL: u16 = 4;
pub const CONSOLE_OP_SYS_INSPECT: u16 = 5;
pub const CONSOLE_OP_SELF_TEST: u16 = 6;
pub const CONSOLE_OP_POWER: u16 = 7;

/// Request flags. Unknown flags are rejected fail-closed.
pub const CONSOLE_REQ_FLAG_NONE: u16 = 0;
/// Hint requesting asynchronous queued execution for `Control` (`Clear`/`Redraw`).
pub const CONSOLE_REQ_FLAG_ASYNC_PREF: u16 = 1 << 0;
pub const CONSOLE_REQ_SUPPORTED_FLAGS: u16 = CONSOLE_REQ_FLAG_ASYNC_PREF;

/// Response flags.
pub const CONSOLE_RESP_FLAG_NONE: u16 = 0;
pub const CONSOLE_RESP_FLAG_PARTIAL: u16 = 1 << 0;
pub const CONSOLE_RESP_SUPPORTED_FLAGS: u16 = CONSOLE_RESP_FLAG_PARTIAL;

/// Bootstrap capability flags (`ConsoleBootstrapCaps::flags`).
pub const BOOTSTRAP_FLAG_NONE: u32 = 0;
pub const BOOTSTRAP_FLAG_TEST_MODE: u32 = 1 << 0;

/// Outer Shell result classes (`WP-15-DESIGN.md` D-09).
pub const SHELL_RESULT_SUCCESS: u32 = 0;
pub const SHELL_RESULT_INVALID_INPUT: u32 = 1;
pub const SHELL_RESULT_UNKNOWN_COMMAND: u32 = 2;
pub const SHELL_RESULT_DENIED: u32 = 3;
pub const SHELL_RESULT_UNAVAILABLE: u32 = 4;
pub const SHELL_RESULT_FAILED: u32 = 5;

/// Stable backend identities and selection masks.
pub const BACKEND_ID_SERIAL: u8 = 0;
pub const BACKEND_ID_GOP: u8 = 1;
pub const BACKEND_COUNT: usize = 2;

pub const TARGET_NONE: u32 = 0;
pub const TARGET_SERIAL: u32 = 1 << 0;
pub const TARGET_GOP: u32 = 1 << 1;
pub const TARGET_ALL: u32 = TARGET_SERIAL | TARGET_GOP;

/// Backend lifecycle states (`WP-15-DESIGN.md` §12.2).
pub const BACKEND_STATE_UNAVAILABLE: u8 = 0;
pub const BACKEND_STATE_INITIALIZING: u8 = 1;
pub const BACKEND_STATE_READY: u8 = 2;
pub const BACKEND_STATE_DEGRADED: u8 = 3;
pub const BACKEND_STATE_FAILED: u8 = 4;

/// Backend degraded-capability bitmask bits.
pub const DEGRADED_NONE: u32 = 0;
pub const DEGRADED_TX_TIMEOUT: u32 = 1 << 0;
pub const DEGRADED_RX_LINE_ERROR: u32 = 1 << 1;
pub const DEGRADED_QUEUE_OVERFLOW: u32 = 1 << 2;
pub const DEGRADED_RENDER_PARTIAL: u32 = 1 << 3;

/// Per-backend Write fan-out outcome (`WP-15-DESIGN.md` §12.5).
pub const WRITE_OUTCOME_ACCEPTED: u8 = 0;
pub const WRITE_OUTCOME_QUEUE_FULL: u8 = 1;
pub const WRITE_OUTCOME_UNAVAILABLE: u8 = 2;
pub const WRITE_OUTCOME_FAILED: u8 = 3;

/// Aggregate Write fan-out result (`WP-15-DESIGN.md` §12.5).
pub const FANOUT_ALL_ACCEPTED: u8 = 0;
pub const FANOUT_PARTIAL: u8 = 1;
pub const FANOUT_NONE_ACCEPTED: u8 = 2;

/// Explicit reason codes for `ConsoleWriteOutcomePayload::reason_code`.
pub const WRITE_REASON_NONE: u8 = 0;
pub const WRITE_REASON_NO_TARGET: u8 = 1;
pub const WRITE_REASON_ALL_UNAVAILABLE: u8 = 2;
pub const WRITE_REASON_BACKEND_REJECTED: u8 = 3;

/// `Control` sub-operations.
pub const CTRL_OP_CLEAR: u16 = 1;
pub const CTRL_OP_REDRAW: u16 = 2;
pub const CTRL_OP_RECOVER: u16 = 3;
pub const CTRL_OP_QUERY_RESULT: u16 = 4;

/// Capability badge bits authorizing specific `Control` sub-operations.
pub const CTRL_CAP_CLEAR: u64 = 1 << 0;
pub const CTRL_CAP_REDRAW: u64 = 1 << 1;
pub const CTRL_CAP_RECOVER: u64 = 1 << 2;
pub const CTRL_CAP_VIEW: u64 = CTRL_CAP_CLEAR | CTRL_CAP_REDRAW;

/// `Control` operation states.
pub const CTRL_STATE_COMPLETED: u16 = 0;
pub const CTRL_STATE_QUEUED: u16 = 1;
pub const CTRL_STATE_UNAVAILABLE: u16 = 2;
pub const CTRL_STATE_FAILED: u16 = 3;

/// `Read` detail status codes (`ConsoleResponseHeader::detail_code`).
pub const READ_STATUS_DATA: u32 = 0;
pub const READ_STATUS_NO_DATA: u32 = 1;
pub const READ_STATUS_UNAVAILABLE: u32 = 2;

/// `SysInspect` sub-operations.
pub const INSPECT_ABOUT: u16 = 1;
pub const INSPECT_SUMMARY: u16 = 2;
pub const INSPECT_CPU: u16 = 3;
pub const INSPECT_RAM: u16 = 4;
pub const INSPECT_THREADS: u16 = 5;
pub const INSPECT_TASKS: u16 = 6;
pub const INSPECT_CLOCK: u16 = 7;

/// Explicitly registered bounded self-test IDs (`D-07`).
pub const SELF_TEST_LIST: u16 = 0;
pub const SELF_TEST_CONSOLE_ISOLATION: u16 = 1;
pub const SELF_TEST_CLOCK_MONOTONIC: u16 = 2;
pub const SELF_TEST_PMM_FB_EXCLUSION: u16 = 3;
pub const SELF_TEST_FPU_READY: u16 = 4;

/// Guarded power sub-operations (`D-08`).
pub const POWER_OP_RESTART: u16 = 1;
pub const POWER_OP_POWEROFF: u16 = 2;

/// Detail codes returned when rejecting malformed/unsupported protocol frames.
pub const CONSOLE_DETAIL_OK: u32 = 0;
pub const CONSOLE_DETAIL_BAD_MAGIC: u32 = 1;
pub const CONSOLE_DETAIL_BAD_VERSION: u32 = 2;
pub const CONSOLE_DETAIL_BAD_OP: u32 = 3;
pub const CONSOLE_DETAIL_BAD_FLAGS: u32 = 4;
pub const CONSOLE_DETAIL_BAD_LENGTH: u32 = 5;
pub const CONSOLE_DETAIL_BAD_UTF8: u32 = 6;
pub const CONSOLE_DETAIL_BAD_TARGET: u32 = 7;
pub const CONSOLE_DETAIL_TEST_GATED: u32 = 8;
pub const CONSOLE_DETAIL_PLATFORM_UNSUPPORTED: u32 = 9;
pub const CONSOLE_DETAIL_CROSS_DOMAIN: u32 = 10;
pub const CONSOLE_DETAIL_NOT_FOUND: u32 = 11;
pub const CONSOLE_DETAIL_QUEUE_FULL: u32 = 12;

/// Initial D-04 Shell bounds shared between Kernel Query reporting and Userspace Shell.
pub const SHELL_MAX_LINE_BYTES: u32 = 256;
pub const SHELL_MAX_ARGS: u32 = 16;
pub const SHELL_MAX_ARG_BYTES: u32 = 64;
pub const SHELL_MAX_OUTPUT_BYTES: u32 = 4096;

pub const CONSOLE_REQ_HEADER_LEN: usize = core::mem::size_of::<ConsoleRequestHeader>();
pub const CONSOLE_MAX_REQ_PAYLOAD: usize = MAX_ABI_INLINE_PAYLOAD - CONSOLE_REQ_HEADER_LEN;
pub const CONSOLE_RESP_HEADER_LEN: usize = core::mem::size_of::<ConsoleResponseHeader>();
pub const CONSOLE_MAX_RESP_PAYLOAD: usize = MAX_ABI_INLINE_PAYLOAD - CONSOLE_RESP_HEADER_LEN;

/// Fixed 40-byte request header (`CONSOLE_MAX_REQ_PAYLOAD == 88` bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConsoleRequestHeader {
    pub magic: u32,
    pub version: u16,
    pub msg_kind: u16,
    pub op: u16,
    pub flags: u16,
    pub request_id: u32,
    pub cap_handle: u64,
    pub cap_token: u64,
    pub target_mask: u32,
    pub payload_len: u32,
}

const _: () = assert!(core::mem::size_of::<ConsoleRequestHeader>() == 40);
const _: () = assert!(core::mem::align_of::<ConsoleRequestHeader>() == 8);
const _: () = assert!(core::mem::offset_of!(ConsoleRequestHeader, magic) == 0);
const _: () = assert!(core::mem::offset_of!(ConsoleRequestHeader, version) == 4);
const _: () = assert!(core::mem::offset_of!(ConsoleRequestHeader, msg_kind) == 6);
const _: () = assert!(core::mem::offset_of!(ConsoleRequestHeader, op) == 8);
const _: () = assert!(core::mem::offset_of!(ConsoleRequestHeader, flags) == 10);
const _: () = assert!(core::mem::offset_of!(ConsoleRequestHeader, request_id) == 12);
const _: () = assert!(core::mem::offset_of!(ConsoleRequestHeader, cap_handle) == 16);
const _: () = assert!(core::mem::offset_of!(ConsoleRequestHeader, cap_token) == 24);
const _: () = assert!(core::mem::offset_of!(ConsoleRequestHeader, target_mask) == 32);
const _: () = assert!(core::mem::offset_of!(ConsoleRequestHeader, payload_len) == 36);

impl private::Sealed for ConsoleRequestHeader {}
// SAFETY: `#[repr(C)]` with packed integer fields totaling 40 bytes (zero padding).
unsafe impl AbiPod for ConsoleRequestHeader {}

/// Fixed 32-byte response header (`CONSOLE_MAX_RESP_PAYLOAD == 96` bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConsoleResponseHeader {
    pub magic: u32,
    pub version: u16,
    pub msg_kind: u16,
    pub op: u16,
    pub flags: u16,
    pub request_id: u32,
    pub result_class: u32,
    pub detail_code: u32,
    pub payload_len: u32,
    pub reserved: u32,
}

const _: () = assert!(core::mem::size_of::<ConsoleResponseHeader>() == 32);
const _: () = assert!(core::mem::align_of::<ConsoleResponseHeader>() == 4);
const _: () = assert!(core::mem::offset_of!(ConsoleResponseHeader, magic) == 0);
const _: () = assert!(core::mem::offset_of!(ConsoleResponseHeader, version) == 4);
const _: () = assert!(core::mem::offset_of!(ConsoleResponseHeader, msg_kind) == 6);
const _: () = assert!(core::mem::offset_of!(ConsoleResponseHeader, op) == 8);
const _: () = assert!(core::mem::offset_of!(ConsoleResponseHeader, flags) == 10);
const _: () = assert!(core::mem::offset_of!(ConsoleResponseHeader, request_id) == 12);
const _: () = assert!(core::mem::offset_of!(ConsoleResponseHeader, result_class) == 16);
const _: () = assert!(core::mem::offset_of!(ConsoleResponseHeader, detail_code) == 20);
const _: () = assert!(core::mem::offset_of!(ConsoleResponseHeader, payload_len) == 24);
const _: () = assert!(core::mem::offset_of!(ConsoleResponseHeader, reserved) == 28);

impl private::Sealed for ConsoleResponseHeader {}
// SAFETY: `#[repr(C)]` with packed integer fields totaling 32 bytes (zero padding).
unsafe impl AbiPod for ConsoleResponseHeader {}

/// Domain-local opaque `(handle, cap)` pairs delivered once at Shell startup.
/// Visibility never grants authority; the Kernel rechecks every token on each op.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConsoleBootstrapCaps {
    pub magic: u32,
    pub version: u16,
    pub msg_kind: u16,
    pub flags: u32,
    pub reserved: u32,
    pub console_query_h: u64,
    pub console_query_c: u64,
    pub console_write_h: u64,
    pub console_write_c: u64,
    pub console_read_h: u64,
    pub console_read_c: u64,
    pub console_ctrl_h: u64,
    pub console_ctrl_c: u64,
    pub sys_diag_h: u64,
    pub sys_diag_c: u64,
    pub self_test_h: u64,
    pub self_test_c: u64,
    pub power_h: u64,
    pub power_c: u64,
}

const _: () = assert!(core::mem::size_of::<ConsoleBootstrapCaps>() == 128);
const _: () = assert!(core::mem::align_of::<ConsoleBootstrapCaps>() == 8);
const _: () = assert!(core::mem::offset_of!(ConsoleBootstrapCaps, console_query_h) == 16);
const _: () = assert!(core::mem::offset_of!(ConsoleBootstrapCaps, power_c) == 120);

impl private::Sealed for ConsoleBootstrapCaps {}
// SAFETY: `#[repr(C)]` with packed integer fields totaling 128 bytes (zero padding).
unsafe impl AbiPod for ConsoleBootstrapCaps {}

/// Advisory backend capability, state, limit, and counter snapshot (`Query`).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConsoleQueryPayload {
    pub negotiated_version: u16,
    pub backend_count: u16,
    pub interactive_ready: u8,
    pub serial_tx_cap: u8,
    pub serial_rx_cap: u8,
    pub gop_output_cap: u8,
    pub max_line_bytes: u32,
    pub max_output_bytes: u32,
    pub max_ipc_text_bytes: u32,
    pub serial_tx_state: u8,
    pub serial_rx_state: u8,
    pub gop_state: u8,
    pub reserved0: u8,
    pub serial_tx_degraded_mask: u32,
    pub serial_rx_degraded_mask: u32,
    pub gop_degraded_mask: u32,
    pub gop_cols: u16,
    pub gop_rows: u16,
    pub gop_bpp: u16,
    pub reserved1: u16,
    pub gop_width: u32,
    pub gop_height: u32,
    pub serial_tx_drops: u32,
    pub serial_tx_errors: u32,
    pub serial_rx_drops: u32,
    pub serial_rx_errors: u32,
    pub gop_drops: u32,
    pub gop_errors: u32,
    pub reserved2: u32,
}

const _: () = assert!(core::mem::size_of::<ConsoleQueryPayload>() == 80);
const _: () = assert!(core::mem::align_of::<ConsoleQueryPayload>() == 4);
const _: () = assert!(core::mem::offset_of!(ConsoleQueryPayload, gop_errors) == 72);
const _: () = assert!(core::mem::offset_of!(ConsoleQueryPayload, reserved2) == 76);

impl private::Sealed for ConsoleQueryPayload {}
// SAFETY: `#[repr(C)]` with packed integer fields totaling 80 bytes (zero padding).
unsafe impl AbiPod for ConsoleQueryPayload {}

/// Bounded per-backend and aggregate outcome returned by `Write` fan-out.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConsoleWriteOutcomePayload {
    pub aggregate: u8,
    pub selected_mask: u8,
    pub outcome_count: u8,
    pub reason_code: u8,
    pub backend_ids: [u8; 4],
    pub backend_outcomes: [u8; 4],
    pub accepted_bytes: u32,
}

const _: () = assert!(core::mem::size_of::<ConsoleWriteOutcomePayload>() == 16);
const _: () = assert!(core::mem::align_of::<ConsoleWriteOutcomePayload>() == 4);
const _: () = assert!(core::mem::offset_of!(ConsoleWriteOutcomePayload, backend_ids) == 4);
const _: () = assert!(core::mem::offset_of!(ConsoleWriteOutcomePayload, backend_outcomes) == 8);
const _: () = assert!(core::mem::offset_of!(ConsoleWriteOutcomePayload, accepted_bytes) == 12);

impl private::Sealed for ConsoleWriteOutcomePayload {}
// SAFETY: `#[repr(C)]` with packed byte/u32 fields totaling 16 bytes (zero padding).
unsafe impl AbiPod for ConsoleWriteOutcomePayload {}

/// Request payload for `CONSOLE_OP_CONTROL`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConsoleControlReq {
    pub control_op: u16,
    pub reserved: u16,
    pub target_mask: u32,
    pub kernel_req_id: u64,
}

const _: () = assert!(core::mem::size_of::<ConsoleControlReq>() == 16);
const _: () = assert!(core::mem::align_of::<ConsoleControlReq>() == 8);
const _: () = assert!(core::mem::offset_of!(ConsoleControlReq, kernel_req_id) == 8);

impl private::Sealed for ConsoleControlReq {}
// SAFETY: `#[repr(C)]` with packed integer fields totaling 16 bytes (zero padding).
unsafe impl AbiPod for ConsoleControlReq {}

/// Response payload for `CONSOLE_OP_CONTROL` (includes 64-bit Kernel request ID).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConsoleControlPayload {
    pub control_op: u16,
    pub control_state: u16,
    pub target_mask: u32,
    pub affected_backends: u32,
    pub detail: u32,
    pub kernel_req_id: u64,
}

const _: () = assert!(core::mem::size_of::<ConsoleControlPayload>() == 24);
const _: () = assert!(core::mem::align_of::<ConsoleControlPayload>() == 8);
const _: () = assert!(core::mem::offset_of!(ConsoleControlPayload, kernel_req_id) == 16);

impl private::Sealed for ConsoleControlPayload {}
// SAFETY: `#[repr(C)]` with packed integer fields totaling 24 bytes (zero padding).
unsafe impl AbiPod for ConsoleControlPayload {}

/// Read-only `about` snapshot (`INSPECT_ABOUT`).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SysAboutSnap {
    pub abi_version: u32,
    pub boot_contract_major: u16,
    pub boot_contract_minor: u16,
    pub phys_addr_bits: u8,
    pub test_mode: u8,
    pub framebuffer_present: u8,
    pub irq_controller: u8,
    pub boot_features: u32,
    pub bootloader_name_len: u8,
    pub bootloader_ver_len: u8,
    pub reserved: [u8; 6],
    pub bootloader_name: [u8; 16],
    pub bootloader_ver: [u8; 8],
}

const _: () = assert!(core::mem::size_of::<SysAboutSnap>() == 48);
const _: () = assert!(core::mem::align_of::<SysAboutSnap>() == 4);

impl private::Sealed for SysAboutSnap {}
// SAFETY: `#[repr(C)]` with packed integer/byte fields totaling 48 bytes (zero padding).
unsafe impl AbiPod for SysAboutSnap {}

/// Read-only `inspect` summary snapshot (`INSPECT_SUMMARY`).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SysInspectSnap {
    pub init_stage: u32,
    pub irq_controller: u32,
    pub diag_ordinary_len: u32,
    pub diag_overflowed: u8,
    pub diag_fatal_present: u8,
    pub nmi_recorded: u8,
    pub fb_validated: u8,
    pub active_channels: u32,
    pub reserved: u32,
    pub total_admitted_frames: u64,
    pub free_frames: u64,
    pub uptime_ns: u64,
}

const _: () = assert!(core::mem::size_of::<SysInspectSnap>() == 48);
const _: () = assert!(core::mem::align_of::<SysInspectSnap>() == 8);
const _: () = assert!(core::mem::offset_of!(SysInspectSnap, reserved) == 20);
const _: () = assert!(core::mem::offset_of!(SysInspectSnap, total_admitted_frames) == 24);

impl private::Sealed for SysInspectSnap {}
// SAFETY: `#[repr(C)]` with packed integer fields totaling 48 bytes (zero padding).
unsafe impl AbiPod for SysInspectSnap {}

/// Read-only `cpu` capability snapshot (`INSPECT_CPU`).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SysCpuSnap {
    pub fpu_ready: u8,
    pub save_mode: u8,
    pub dispatch_tier: u8,
    pub needs_amd_clear: u8,
    pub has_avx_ready: u8,
    pub has_avx2_ready: u8,
    pub nx_enabled: u8,
    pub wp_enabled: u8,
    pub xsave_area_size: u32,
    pub phys_addr_bits: u32,
    pub enabled_xcr0: u64,
    pub tsc_hz: u64,
    pub invariant_tsc: u8,
    pub reserved: [u8; 7],
}

const _: () = assert!(core::mem::size_of::<SysCpuSnap>() == 40);
const _: () = assert!(core::mem::align_of::<SysCpuSnap>() == 8);

impl private::Sealed for SysCpuSnap {}
// SAFETY: `#[repr(C)]` with packed integer/byte fields totaling 40 bytes (zero padding).
unsafe impl AbiPod for SysCpuSnap {}

/// Read-only `ram` accounting snapshot (`INSPECT_RAM`).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SysRamSnap {
    pub total_admitted_frames: u64,
    pub free_frames: u64,
    pub allocated_frames: u64,
    pub quarantined_frames: u64,
    pub free_extent_count: u32,
    pub active_extent_count: u32,
    pub kernel_pt_frames: u32,
    pub active_address_spaces: u32,
    pub fb_reserved_pages: u64,
    pub fb_bytes: u64,
}

const _: () = assert!(core::mem::size_of::<SysRamSnap>() == 64);
const _: () = assert!(core::mem::align_of::<SysRamSnap>() == 8);

impl private::Sealed for SysRamSnap {}
// SAFETY: `#[repr(C)]` with packed integer fields totaling 64 bytes (zero padding).
unsafe impl AbiPod for SysRamSnap {}

/// Read-only `threads` scheduler/thread snapshot (`INSPECT_THREADS`).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SysThreadsSnap {
    pub ready: u32,
    pub running: u32,
    pub blocked: u32,
    pub exited: u32,
    pub sched_active: u32,
    pub reserved: u32,
    pub context_switches: u64,
    pub timer_preemptions: u64,
    pub idle_entries: u64,
}

const _: () = assert!(core::mem::size_of::<SysThreadsSnap>() == 48);
const _: () = assert!(core::mem::align_of::<SysThreadsSnap>() == 8);

impl private::Sealed for SysThreadsSnap {}
// SAFETY: `#[repr(C)]` with packed integer fields totaling 48 bytes (zero padding).
unsafe impl AbiPod for SysThreadsSnap {}

/// Read-only `tasks` process/domain snapshot (`INSPECT_TASKS`).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SysTasksSnap {
    pub proc_ready: u32,
    pub proc_exiting: u32,
    pub proc_exited: u32,
    pub proc_quarantined: u32,
    pub dom_active_user: u32,
    pub dom_active_kernel: u32,
    pub dom_closing: u32,
    pub dom_quarantined: u32,
    pub active_channels: u32,
    pub reserved: u32,
}

const _: () = assert!(core::mem::size_of::<SysTasksSnap>() == 40);
const _: () = assert!(core::mem::align_of::<SysTasksSnap>() == 4);

impl private::Sealed for SysTasksSnap {}
// SAFETY: `#[repr(C)]` with packed integer fields totaling 40 bytes (zero padding).
unsafe impl AbiPod for SysTasksSnap {}

/// Read-only `clock` snapshot (`INSPECT_CLOCK`).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SysClockSnap {
    pub uptime_ns: u64,
    pub ticks: u64,
    pub ns_per_tick: u64,
    pub irq_controller: u32,
    pub invariant_tsc: u32,
    pub reserved: u64,
}

const _: () = assert!(core::mem::size_of::<SysClockSnap>() == 40);
const _: () = assert!(core::mem::align_of::<SysClockSnap>() == 8);

impl private::Sealed for SysClockSnap {}
// SAFETY: `#[repr(C)]` with packed integer fields totaling 40 bytes (zero padding).
unsafe impl AbiPod for SysClockSnap {}

/// Bounded result payload for `CONSOLE_OP_SELF_TEST`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SelfTestResultSnap {
    pub test_id: u16,
    pub passed: u16,
    pub registered_mask: u32,
    pub detail0: u64,
    pub detail1: u64,
    pub reserved: u64,
}

const _: () = assert!(core::mem::size_of::<SelfTestResultSnap>() == 32);
const _: () = assert!(core::mem::align_of::<SelfTestResultSnap>() == 8);

impl private::Sealed for SelfTestResultSnap {}
// SAFETY: `#[repr(C)]` with packed integer fields totaling 32 bytes (zero padding).
unsafe impl AbiPod for SelfTestResultSnap {}

/// Decoded, structurally validated Console IPC request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecodedConsoleRequest<'a> {
    pub header: ConsoleRequestHeader,
    pub payload: &'a [u8],
}

/// Decoded, structurally validated Console IPC response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecodedConsoleResponse<'a> {
    pub header: ConsoleResponseHeader,
    pub payload: &'a [u8],
}

/// Pure structural decode error mapped directly to D-09 `INVALID_INPUT` + bounded detail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConsoleDecodeError {
    pub detail_code: u32,
    pub request_id: u32,
    pub op: u16,
}

pub const fn is_supported_console_op(op: u16) -> bool {
    matches!(
        op,
        CONSOLE_OP_QUERY
            | CONSOLE_OP_WRITE
            | CONSOLE_OP_READ
            | CONSOLE_OP_CONTROL
            | CONSOLE_OP_SYS_INSPECT
            | CONSOLE_OP_SELF_TEST
            | CONSOLE_OP_POWER
    )
}

pub const fn is_supported_shell_result(class: u32) -> bool {
    class <= SHELL_RESULT_FAILED
}

/// Encodes a `CONSOLE_PROTO_VERSION_1` request frame into `out`.
#[allow(clippy::too_many_arguments)]
pub fn encode_console_request(
    version: u16,
    op: u16,
    flags: u16,
    request_id: u32,
    cap_handle: u64,
    cap_token: u64,
    target_mask: u32,
    payload: &[u8],
    out: &mut [u8; MAX_ABI_INLINE_PAYLOAD],
) -> Option<usize> {
    if payload.len() > CONSOLE_MAX_REQ_PAYLOAD {
        return None;
    }
    let header = ConsoleRequestHeader {
        magic: CONSOLE_PROTO_MAGIC,
        version,
        msg_kind: CONSOLE_MSG_KIND_REQUEST,
        op,
        flags,
        request_id,
        cap_handle,
        cap_token,
        target_mask,
        payload_len: payload.len() as u32,
    };
    let h_bytes = crate::as_bytes(&header);
    out[..CONSOLE_REQ_HEADER_LEN].copy_from_slice(h_bytes);
    if !payload.is_empty() {
        out[CONSOLE_REQ_HEADER_LEN..CONSOLE_REQ_HEADER_LEN + payload.len()]
            .copy_from_slice(payload);
    }
    Some(CONSOLE_REQ_HEADER_LEN + payload.len())
}

/// Validates and decodes an incoming Console IPC request frame.
pub fn decode_console_request(
    bytes: &[u8],
) -> Result<DecodedConsoleRequest<'_>, ConsoleDecodeError> {
    if bytes.len() < CONSOLE_REQ_HEADER_LEN || bytes.len() > MAX_ABI_INLINE_PAYLOAD {
        return Err(ConsoleDecodeError {
            detail_code: CONSOLE_DETAIL_BAD_LENGTH,
            request_id: 0,
            op: 0,
        });
    }
    let header: ConsoleRequestHeader = crate::from_bytes(&bytes[..CONSOLE_REQ_HEADER_LEN])
        .map_err(|_| ConsoleDecodeError {
            detail_code: CONSOLE_DETAIL_BAD_LENGTH,
            request_id: 0,
            op: 0,
        })?;
    if header.magic != CONSOLE_PROTO_MAGIC || header.msg_kind != CONSOLE_MSG_KIND_REQUEST {
        return Err(ConsoleDecodeError {
            detail_code: CONSOLE_DETAIL_BAD_MAGIC,
            request_id: header.request_id,
            op: header.op,
        });
    }
    if header.version != CONSOLE_PROTO_VERSION_1 {
        return Err(ConsoleDecodeError {
            detail_code: CONSOLE_DETAIL_BAD_VERSION,
            request_id: header.request_id,
            op: header.op,
        });
    }
    if (header.flags & !CONSOLE_REQ_SUPPORTED_FLAGS) != 0 {
        return Err(ConsoleDecodeError {
            detail_code: CONSOLE_DETAIL_BAD_FLAGS,
            request_id: header.request_id,
            op: header.op,
        });
    }
    if !is_supported_console_op(header.op) {
        return Err(ConsoleDecodeError {
            detail_code: CONSOLE_DETAIL_BAD_OP,
            request_id: header.request_id,
            op: header.op,
        });
    }
    let payload_len = header.payload_len as usize;
    let total_len = match CONSOLE_REQ_HEADER_LEN.checked_add(payload_len) {
        Some(v) => v,
        None => {
            return Err(ConsoleDecodeError {
                detail_code: CONSOLE_DETAIL_BAD_LENGTH,
                request_id: header.request_id,
                op: header.op,
            });
        }
    };
    if payload_len > CONSOLE_MAX_REQ_PAYLOAD || total_len != bytes.len() {
        return Err(ConsoleDecodeError {
            detail_code: CONSOLE_DETAIL_BAD_LENGTH,
            request_id: header.request_id,
            op: header.op,
        });
    }
    Ok(DecodedConsoleRequest {
        header,
        payload: &bytes[CONSOLE_REQ_HEADER_LEN..total_len],
    })
}

/// Encodes a `CONSOLE_PROTO_VERSION_1` response frame into `out`.
#[allow(clippy::too_many_arguments)]
pub fn encode_console_response(
    op: u16,
    flags: u16,
    request_id: u32,
    result_class: u32,
    detail_code: u32,
    payload: &[u8],
    out: &mut [u8; MAX_ABI_INLINE_PAYLOAD],
) -> Option<usize> {
    if payload.len() > CONSOLE_MAX_RESP_PAYLOAD {
        return None;
    }
    let header = ConsoleResponseHeader {
        magic: CONSOLE_PROTO_MAGIC,
        version: CONSOLE_PROTO_VERSION_1,
        msg_kind: CONSOLE_MSG_KIND_RESPONSE,
        op,
        flags,
        request_id,
        result_class,
        detail_code,
        payload_len: payload.len() as u32,
        reserved: 0,
    };
    let h_bytes = crate::as_bytes(&header);
    out[..CONSOLE_RESP_HEADER_LEN].copy_from_slice(h_bytes);
    if !payload.is_empty() {
        out[CONSOLE_RESP_HEADER_LEN..CONSOLE_RESP_HEADER_LEN + payload.len()]
            .copy_from_slice(payload);
    }
    Some(CONSOLE_RESP_HEADER_LEN + payload.len())
}

/// Validates and decodes a Console IPC response frame.
pub fn decode_console_response(bytes: &[u8]) -> Option<DecodedConsoleResponse<'_>> {
    if bytes.len() < CONSOLE_RESP_HEADER_LEN || bytes.len() > MAX_ABI_INLINE_PAYLOAD {
        return None;
    }
    let header: ConsoleResponseHeader =
        crate::from_bytes(&bytes[..CONSOLE_RESP_HEADER_LEN]).ok()?;
    if header.magic != CONSOLE_PROTO_MAGIC
        || header.version != CONSOLE_PROTO_VERSION_1
        || header.msg_kind != CONSOLE_MSG_KIND_RESPONSE
        || (header.flags & !CONSOLE_RESP_SUPPORTED_FLAGS) != 0
        || !is_supported_shell_result(header.result_class)
        || header.reserved != 0
    {
        return None;
    }
    let valid_op = is_supported_console_op(header.op)
        || (header.op == 0 && header.result_class == SHELL_RESULT_INVALID_INPUT);
    if !valid_op {
        return None;
    }
    let payload_len = header.payload_len as usize;
    let total_len = CONSOLE_RESP_HEADER_LEN.checked_add(payload_len)?;
    if payload_len > CONSOLE_MAX_RESP_PAYLOAD || total_len != bytes.len() {
        return None;
    }
    Some(DecodedConsoleResponse {
        header,
        payload: &bytes[CONSOLE_RESP_HEADER_LEN..total_len],
    })
}

/// Validates and decodes a response matching the caller's expected `(op, request_id)`.
pub fn decode_console_response_for_request(
    bytes: &[u8],
    expected_op: u16,
    expected_request_id: u32,
) -> Option<DecodedConsoleResponse<'_>> {
    let resp = decode_console_response(bytes)?;
    if resp.header.op != expected_op || resp.header.request_id != expected_request_id {
        return None;
    }
    Some(resp)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{as_bytes, from_bytes};

    #[test]
    fn console_request_and_response_roundtrip_and_rejection() {
        let mut buf = [0u8; MAX_ABI_INLINE_PAYLOAD];
        let n = encode_console_request(
            CONSOLE_PROTO_VERSION_1,
            CONSOLE_OP_WRITE,
            CONSOLE_REQ_FLAG_NONE,
            7,
            0x11,
            0x22,
            TARGET_ALL,
            b"hello fnc",
            &mut buf,
        )
        .unwrap();
        assert_eq!(n, CONSOLE_REQ_HEADER_LEN + 9);
        let req = decode_console_request(&buf[..n]).unwrap();
        assert_eq!(req.header.op, CONSOLE_OP_WRITE);
        assert_eq!(req.header.request_id, 7);
        assert_eq!(req.header.cap_handle, 0x11);
        assert_eq!(req.header.cap_token, 0x22);
        assert_eq!(req.header.target_mask, TARGET_ALL);
        assert_eq!(req.payload, b"hello fnc");

        // Oversized payload rejected by encoder.
        assert!(
            encode_console_request(
                CONSOLE_PROTO_VERSION_1,
                CONSOLE_OP_WRITE,
                0,
                8,
                0,
                0,
                TARGET_SERIAL,
                &[b'x'; CONSOLE_MAX_REQ_PAYLOAD + 1],
                &mut buf,
            )
            .is_none()
        );

        // Wrong version, bad magic, bad flags, bad op, truncated length rejected.
        let n_ver =
            encode_console_request(2, CONSOLE_OP_QUERY, 0, 9, 0, 0, 0, b"", &mut buf).unwrap();
        assert_eq!(
            decode_console_request(&buf[..n_ver])
                .unwrap_err()
                .detail_code,
            CONSOLE_DETAIL_BAD_VERSION
        );
        let n_op = encode_console_request(1, 99, 0, 10, 0, 0, 0, b"", &mut buf).unwrap();
        assert_eq!(
            decode_console_request(&buf[..n_op])
                .unwrap_err()
                .detail_code,
            CONSOLE_DETAIL_BAD_OP
        );
        let n_fl =
            encode_console_request(1, CONSOLE_OP_QUERY, 0x80, 11, 0, 0, 0, b"", &mut buf).unwrap();
        assert_eq!(
            decode_console_request(&buf[..n_fl])
                .unwrap_err()
                .detail_code,
            CONSOLE_DETAIL_BAD_FLAGS
        );
        assert_eq!(
            decode_console_request(&buf[..CONSOLE_REQ_HEADER_LEN - 1])
                .unwrap_err()
                .detail_code,
            CONSOLE_DETAIL_BAD_LENGTH
        );
        let mut bad_magic = buf;
        bad_magic[0] ^= 0xFF;
        assert_eq!(
            decode_console_request(&bad_magic[..n_fl])
                .unwrap_err()
                .detail_code,
            CONSOLE_DETAIL_BAD_MAGIC
        );

        // Response roundtrip and mismatch rejection.
        let out_payload = ConsoleWriteOutcomePayload {
            aggregate: FANOUT_PARTIAL,
            selected_mask: TARGET_ALL as u8,
            outcome_count: 2,
            reason_code: WRITE_REASON_NONE,
            backend_ids: [BACKEND_ID_SERIAL, BACKEND_ID_GOP, 0, 0],
            backend_outcomes: [WRITE_OUTCOME_ACCEPTED, WRITE_OUTCOME_UNAVAILABLE, 0, 0],
            accepted_bytes: 9,
        };
        let rn = encode_console_response(
            CONSOLE_OP_WRITE,
            CONSOLE_RESP_FLAG_PARTIAL,
            7,
            SHELL_RESULT_SUCCESS,
            0,
            as_bytes(&out_payload),
            &mut buf,
        )
        .unwrap();
        let resp = decode_console_response_for_request(&buf[..rn], CONSOLE_OP_WRITE, 7).unwrap();
        assert_eq!(
            from_bytes::<ConsoleWriteOutcomePayload>(resp.payload).unwrap(),
            out_payload
        );
        assert!(decode_console_response_for_request(&buf[..rn], CONSOLE_OP_READ, 7).is_none());
        assert!(decode_console_response_for_request(&buf[..rn], CONSOLE_OP_WRITE, 8).is_none());
        assert!(decode_console_response(&buf[..rn - 1]).is_none());

        // Non-zero reserved field rejected.
        let mut bad_res = buf;
        bad_res[28] = 1;
        assert!(decode_console_response(&bad_res[..rn]).is_none());
    }

    #[test]
    fn console_pod_structs_fit_inline_ipc_bounds() {
        assert!(core::mem::size_of::<ConsoleBootstrapCaps>() <= MAX_ABI_INLINE_PAYLOAD);
        assert!(core::mem::size_of::<ConsoleQueryPayload>() <= CONSOLE_MAX_RESP_PAYLOAD);
        assert!(core::mem::size_of::<ConsoleWriteOutcomePayload>() <= CONSOLE_MAX_RESP_PAYLOAD);
        assert!(core::mem::size_of::<ConsoleControlReq>() <= CONSOLE_MAX_REQ_PAYLOAD);
        assert!(core::mem::size_of::<ConsoleControlPayload>() <= CONSOLE_MAX_RESP_PAYLOAD);
        assert!(core::mem::size_of::<SysAboutSnap>() <= CONSOLE_MAX_RESP_PAYLOAD);
        assert!(core::mem::size_of::<SysInspectSnap>() <= CONSOLE_MAX_RESP_PAYLOAD);
        assert!(core::mem::size_of::<SysCpuSnap>() <= CONSOLE_MAX_RESP_PAYLOAD);
        assert!(core::mem::size_of::<SysRamSnap>() <= CONSOLE_MAX_RESP_PAYLOAD);
        assert!(core::mem::size_of::<SysThreadsSnap>() <= CONSOLE_MAX_RESP_PAYLOAD);
        assert!(core::mem::size_of::<SysTasksSnap>() <= CONSOLE_MAX_RESP_PAYLOAD);
        assert!(core::mem::size_of::<SysClockSnap>() <= CONSOLE_MAX_RESP_PAYLOAD);
        assert!(core::mem::size_of::<SelfTestResultSnap>() <= CONSOLE_MAX_RESP_PAYLOAD);

        // Exercise `as_bytes` on every `AbiPod` struct so Miri catches any implicit padding.
        fn check_pod_bytes<T: AbiPod>(val: &T) {
            let b = as_bytes(val);
            assert_eq!(b.len(), core::mem::size_of::<T>());
            let mut sum = 0u8;
            for &x in b {
                sum ^= x;
            }
            let _ = sum;
        }
        check_pod_bytes(&ConsoleRequestHeader {
            magic: CONSOLE_PROTO_MAGIC,
            version: 1,
            msg_kind: 1,
            op: 1,
            flags: 0,
            request_id: 1,
            cap_handle: 0,
            cap_token: 0,
            target_mask: 0,
            payload_len: 0,
        });
        check_pod_bytes(&ConsoleResponseHeader {
            magic: CONSOLE_PROTO_MAGIC,
            version: 1,
            msg_kind: 2,
            op: 1,
            flags: 0,
            request_id: 1,
            result_class: 0,
            detail_code: 0,
            payload_len: 0,
            reserved: 0,
        });
        check_pod_bytes(&ConsoleBootstrapCaps {
            magic: CONSOLE_PROTO_MAGIC,
            version: 1,
            msg_kind: 3,
            flags: 0,
            reserved: 0,
            console_query_h: 0,
            console_query_c: 0,
            console_write_h: 0,
            console_write_c: 0,
            console_read_h: 0,
            console_read_c: 0,
            console_ctrl_h: 0,
            console_ctrl_c: 0,
            sys_diag_h: 0,
            sys_diag_c: 0,
            self_test_h: 0,
            self_test_c: 0,
            power_h: 0,
            power_c: 0,
        });
        check_pod_bytes(&ConsoleQueryPayload {
            negotiated_version: 1,
            backend_count: 2,
            interactive_ready: 1,
            serial_tx_cap: 1,
            serial_rx_cap: 1,
            gop_output_cap: 1,
            max_line_bytes: 256,
            max_output_bytes: 4096,
            max_ipc_text_bytes: 88,
            serial_tx_state: 2,
            serial_rx_state: 2,
            gop_state: 2,
            reserved0: 0,
            serial_tx_degraded_mask: 0,
            serial_rx_degraded_mask: 0,
            gop_degraded_mask: 0,
            gop_cols: 80,
            gop_rows: 25,
            gop_bpp: 32,
            reserved1: 0,
            gop_width: 640,
            gop_height: 400,
            serial_tx_drops: 0,
            serial_tx_errors: 0,
            serial_rx_drops: 0,
            serial_rx_errors: 0,
            gop_drops: 0,
            gop_errors: 0,
            reserved2: 0,
        });
        check_pod_bytes(&ConsoleWriteOutcomePayload {
            aggregate: 0,
            selected_mask: 0,
            outcome_count: 0,
            reason_code: 0,
            backend_ids: [0; 4],
            backend_outcomes: [0; 4],
            accepted_bytes: 0,
        });
        check_pod_bytes(&ConsoleControlReq {
            control_op: 1,
            reserved: 0,
            target_mask: 0,
            kernel_req_id: 0,
        });
        check_pod_bytes(&ConsoleControlPayload {
            control_op: 1,
            control_state: 0,
            target_mask: 0,
            affected_backends: 0,
            detail: 0,
            kernel_req_id: 0,
        });
        check_pod_bytes(&SysAboutSnap {
            abi_version: 1,
            boot_contract_major: 1,
            boot_contract_minor: 0,
            phys_addr_bits: 40,
            test_mode: 0,
            framebuffer_present: 0,
            irq_controller: 0,
            boot_features: 0,
            bootloader_name_len: 0,
            bootloader_ver_len: 0,
            reserved: [0; 6],
            bootloader_name: [0; 16],
            bootloader_ver: [0; 8],
        });
        check_pod_bytes(&SysInspectSnap {
            init_stage: 0,
            irq_controller: 0,
            diag_ordinary_len: 0,
            diag_overflowed: 0,
            diag_fatal_present: 0,
            nmi_recorded: 0,
            fb_validated: 0,
            active_channels: 0,
            reserved: 0,
            total_admitted_frames: 0,
            free_frames: 0,
            uptime_ns: 0,
        });
        check_pod_bytes(&SysCpuSnap {
            fpu_ready: 0,
            save_mode: 0,
            dispatch_tier: 0,
            needs_amd_clear: 0,
            has_avx_ready: 0,
            has_avx2_ready: 0,
            nx_enabled: 0,
            wp_enabled: 0,
            xsave_area_size: 0,
            phys_addr_bits: 0,
            enabled_xcr0: 0,
            tsc_hz: 0,
            invariant_tsc: 0,
            reserved: [0; 7],
        });
        check_pod_bytes(&SysRamSnap {
            total_admitted_frames: 0,
            free_frames: 0,
            allocated_frames: 0,
            quarantined_frames: 0,
            free_extent_count: 0,
            active_extent_count: 0,
            kernel_pt_frames: 0,
            active_address_spaces: 0,
            fb_reserved_pages: 0,
            fb_bytes: 0,
        });
        check_pod_bytes(&SysThreadsSnap {
            ready: 0,
            running: 0,
            blocked: 0,
            exited: 0,
            sched_active: 0,
            reserved: 0,
            context_switches: 0,
            timer_preemptions: 0,
            idle_entries: 0,
        });
        check_pod_bytes(&SysTasksSnap {
            proc_ready: 0,
            proc_exiting: 0,
            proc_exited: 0,
            proc_quarantined: 0,
            dom_active_user: 0,
            dom_active_kernel: 0,
            dom_closing: 0,
            dom_quarantined: 0,
            active_channels: 0,
            reserved: 0,
        });
        check_pod_bytes(&SysClockSnap {
            uptime_ns: 0,
            ticks: 0,
            ns_per_tick: 0,
            irq_controller: 0,
            invariant_tsc: 0,
            reserved: 0,
        });
        check_pod_bytes(&SelfTestResultSnap {
            test_id: 0,
            passed: 0,
            registered_mask: 0,
            detail0: 0,
            detail1: 0,
            reserved: 0,
        });
    }
}
