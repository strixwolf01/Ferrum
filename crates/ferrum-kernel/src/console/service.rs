// SPDX-License-Identifier: GPL-2.0-or-later

//! Narrow, version-negotiated, Capability-authorized Console IPC Service (`WP-15`,
//! `D-06`–`D-09`, `FNC-V-05`, `FNC-V-06`, `FNC-V-09`).
//!
//! All requests are authorized at the effect boundary via WP-07
//! `DomainAuthority::commit_effect` using Kernel-established `caller_domain`.
//! Lower-rank Kernel summary reads (`PMM`, `VMM`, `PROCESS`, `DOMAIN_MGR`,
//! `THREAD`, `SCHEDULER`, `IPC`) run strictly outside `commit_effect`.

use ferrum_abi::console::{
    CONSOLE_DETAIL_BAD_LENGTH, CONSOLE_DETAIL_BAD_OP, CONSOLE_DETAIL_BAD_TARGET,
    CONSOLE_DETAIL_BAD_UTF8, CONSOLE_DETAIL_CROSS_DOMAIN, CONSOLE_DETAIL_NOT_FOUND,
    CONSOLE_DETAIL_OK, CONSOLE_DETAIL_PLATFORM_UNSUPPORTED, CONSOLE_DETAIL_TEST_GATED,
    CONSOLE_OP_CONTROL, CONSOLE_OP_POWER, CONSOLE_OP_QUERY, CONSOLE_OP_READ, CONSOLE_OP_SELF_TEST,
    CONSOLE_OP_SYS_INSPECT, CONSOLE_OP_WRITE, CONSOLE_REQ_FLAG_ASYNC_PREF, CONSOLE_RESP_FLAG_NONE,
    CONSOLE_RESP_FLAG_PARTIAL, CTRL_CAP_RECOVER, CTRL_CAP_VIEW, CTRL_OP_CLEAR,
    CTRL_OP_QUERY_RESULT, CTRL_OP_RECOVER, CTRL_OP_REDRAW, CTRL_STATE_FAILED,
    CTRL_STATE_UNAVAILABLE, ConsoleControlReq, FANOUT_ALL_ACCEPTED, FANOUT_PARTIAL, INSPECT_ABOUT,
    INSPECT_CLOCK, INSPECT_CPU, INSPECT_RAM, INSPECT_SUMMARY, INSPECT_TASKS, INSPECT_THREADS,
    POWER_OP_POWEROFF, POWER_OP_RESTART, READ_STATUS_UNAVAILABLE, SELF_TEST_CLOCK_MONOTONIC,
    SELF_TEST_CONSOLE_ISOLATION, SELF_TEST_FPU_READY, SELF_TEST_LIST, SELF_TEST_PMM_FB_EXCLUSION,
    SHELL_RESULT_DENIED, SHELL_RESULT_FAILED, SHELL_RESULT_INVALID_INPUT, SHELL_RESULT_SUCCESS,
    SHELL_RESULT_UNAVAILABLE, SelfTestResultSnap, SysAboutSnap, SysClockSnap, SysCpuSnap,
    SysInspectSnap, SysRamSnap, SysTasksSnap, SysThreadsSnap, WRITE_REASON_ALL_UNAVAILABLE,
    decode_console_request, encode_console_response,
};
use ferrum_abi::syscall::MAX_ABI_INLINE_PAYLOAD;
use ferrum_abi::{as_bytes, from_bytes};

use crate::cap::{
    CapScope, CapToken, HandleToken, RIGHT_CONTROL, RIGHT_QUERY, RIGHT_READ, RIGHT_USE,
    RIGHT_WRITE, ResourceAuditEffect, ResourceEffectCommit, ResourceIdentity, ResourceKind,
    ResourceRights, RevocationAuthority, sealed,
};
use crate::diag::serial::SerialPortIo;
use crate::domain::{DomainManager, ManagedDomainId};
use crate::syscall::{unpack_cap_token, unpack_handle_token};

use super::renderer::TextColor;
use super::{ConsoleCore, ConsoleError, FramebufferSurface};

pub const CONSOLE_RESOURCE_ID: u64 = 1;
pub const CONSOLE_RESOURCE_GEN: u32 = 1;
pub const SYS_DIAG_RESOURCE_ID: u64 = 1;
pub const SYS_DIAG_RESOURCE_GEN: u32 = 1;
pub const SELF_TEST_RESOURCE_ID: u64 = 1;
pub const SELF_TEST_RESOURCE_GEN: u32 = 1;
pub const POWER_RESOURCE_ID: u64 = 1;
pub const POWER_RESOURCE_GEN: u32 = 1;

pub const fn console_resource_identity() -> ResourceIdentity {
    ResourceIdentity::new(
        ResourceKind::Console,
        CONSOLE_RESOURCE_ID,
        CONSOLE_RESOURCE_GEN,
    )
}

pub const fn sys_diag_resource_identity() -> ResourceIdentity {
    ResourceIdentity::new(
        ResourceKind::SystemDiag,
        SYS_DIAG_RESOURCE_ID,
        SYS_DIAG_RESOURCE_GEN,
    )
}

pub const fn self_test_resource_identity() -> ResourceIdentity {
    ResourceIdentity::new(
        ResourceKind::SelfTest,
        SELF_TEST_RESOURCE_ID,
        SELF_TEST_RESOURCE_GEN,
    )
}

pub const fn power_resource_identity() -> ResourceIdentity {
    ResourceIdentity::new(
        ResourceKind::SystemPower,
        POWER_RESOURCE_ID,
        POWER_RESOURCE_GEN,
    )
}

/// Bitmask of all explicitly registered bounded self-tests (`D-07`).
pub const REGISTERED_SELF_TEST_MASK: u32 = (1 << SELF_TEST_CONSOLE_ISOLATION)
    | (1 << SELF_TEST_CLOCK_MONOTONIC)
    | (1 << SELF_TEST_PMM_FB_EXCLUSION)
    | (1 << SELF_TEST_FPU_READY);

/// Read-only subsystem summary provider used by `CONSOLE_OP_SYS_INSPECT` and
/// `CONSOLE_OP_SELF_TEST`. Always invoked outside `CAP_DOMAIN`/`REVOCATION` locks.
pub trait SystemInspectProvider {
    fn about_snap(&self, test_mode: bool) -> SysAboutSnap;
    fn inspect_snap(&self) -> SysInspectSnap;
    fn cpu_snap(&self) -> SysCpuSnap;
    fn ram_snap(&self) -> SysRamSnap;
    fn threads_snap(&self) -> SysThreadsSnap;
    fn tasks_snap(&self) -> SysTasksSnap;
    fn clock_snap(&self) -> SysClockSnap;
    /// Verifies that any validated framebuffer range has zero overlap with PMM free extents.
    /// Returns `(passed, fb_reserved_pages, fb_bytes)`.
    fn check_pmm_fb_exclusion(&self) -> (bool, u64, u64);
    /// Verifies that monotonic clock never regresses across bounded samples.
    fn check_clock_monotonic(&self) -> (bool, u64, u64);
    /// Verifies FPU/SIMD readiness snapshot invariants without executing SIMD instructions.
    fn check_fpu_ready(&self) -> (bool, u64, u64);
}

struct ConsoleQueryEffect<'a, SIO: SerialPortIo, FB: FramebufferSurface> {
    core: &'a ConsoleCore<SIO, FB>,
}
impl<SIO: SerialPortIo, FB: FramebufferSurface> sealed::KernelSubsystemSealed
    for ConsoleQueryEffect<'_, SIO, FB>
{
}
impl<SIO: SerialPortIo, FB: FramebufferSurface> ResourceEffectCommit
    for ConsoleQueryEffect<'_, SIO, FB>
{
    type Output = Result<ferrum_abi::console::ConsoleQueryPayload, ConsoleError>;
    fn execute_bounded(&mut self, _resource: &ResourceIdentity) -> Self::Output {
        self.core.query_snapshot()
    }
}

struct ConsoleWriteEffect<'a, SIO: SerialPortIo, FB: FramebufferSurface> {
    core: &'a ConsoleCore<SIO, FB>,
    target_mask: u32,
    text: &'a [u8],
}
impl<SIO: SerialPortIo, FB: FramebufferSurface> sealed::KernelSubsystemSealed
    for ConsoleWriteEffect<'_, SIO, FB>
{
}
impl<SIO: SerialPortIo, FB: FramebufferSurface> ResourceEffectCommit
    for ConsoleWriteEffect<'_, SIO, FB>
{
    type Output = Result<ferrum_abi::console::ConsoleWriteOutcomePayload, ConsoleError>;
    fn execute_bounded(&mut self, _resource: &ResourceIdentity) -> Self::Output {
        self.core
            .write_fanout(self.target_mask, self.text, TextColor::Default)
    }
}

struct ConsoleReadEffect<'a, SIO: SerialPortIo, FB: FramebufferSurface> {
    core: &'a ConsoleCore<SIO, FB>,
    out_buf: &'a mut [u8],
}
impl<SIO: SerialPortIo, FB: FramebufferSurface> sealed::KernelSubsystemSealed
    for ConsoleReadEffect<'_, SIO, FB>
{
}
impl<SIO: SerialPortIo, FB: FramebufferSurface> ResourceEffectCommit
    for ConsoleReadEffect<'_, SIO, FB>
{
    type Output = Result<(usize, u32), ConsoleError>;
    fn execute_bounded(&mut self, _resource: &ResourceIdentity) -> Self::Output {
        self.core.read_nonblocking(self.out_buf)
    }
}

struct ConsoleControlEffect<'a, SIO: SerialPortIo, FB: FramebufferSurface> {
    core: &'a ConsoleCore<SIO, FB>,
    caller_domain: ManagedDomainId,
    ctrl_op: u16,
    target_mask: u32,
    kernel_req_id: u64,
    prefer_async: bool,
    allow_rx_probe: bool,
}
impl<SIO: SerialPortIo, FB: FramebufferSurface> sealed::KernelSubsystemSealed
    for ConsoleControlEffect<'_, SIO, FB>
{
}
impl<SIO: SerialPortIo, FB: FramebufferSurface> ResourceEffectCommit
    for ConsoleControlEffect<'_, SIO, FB>
{
    type Output = Result<ferrum_abi::console::ConsoleControlPayload, ConsoleError>;
    fn execute_bounded(&mut self, _resource: &ResourceIdentity) -> Self::Output {
        self.core.submit_control(
            self.caller_domain,
            self.ctrl_op,
            self.target_mask,
            self.kernel_req_id,
            self.prefer_async,
            self.allow_rx_probe,
        )
    }
}

#[allow(clippy::too_many_arguments)]
fn authorize_with_effect<E: ResourceEffectCommit>(
    domains: &DomainManager,
    revocation: &RevocationAuthority,
    caller_dom: ManagedDomainId,
    handle_raw: u64,
    cap_raw: u64,
    expected_resource: ResourceIdentity,
    required_rights_bits: u32,
    required_scope: &CapScope,
    effect: &mut E,
) -> Result<E::Output, (u32, u32)> {
    let handle: HandleToken = unpack_handle_token(caller_dom, handle_raw)
        .map_err(|_| (SHELL_RESULT_DENIED, CONSOLE_DETAIL_OK))?;
    let cap: CapToken = unpack_cap_token(caller_dom, cap_raw)
        .map_err(|_| (SHELL_RESULT_DENIED, CONSOLE_DETAIL_OK))?;
    let lease = domains
        .lookup_lease(caller_dom, handle)
        .map_err(|_| (SHELL_RESULT_DENIED, CONSOLE_DETAIL_OK))?;
    let req_rights = ResourceRights::new(expected_resource.kind, required_rights_bits)
        .map_err(|_| (SHELL_RESULT_DENIED, CONSOLE_DETAIL_OK))?;
    let res = domains.commit_effect(
        revocation,
        caller_dom,
        handle,
        cap,
        &lease,
        expected_resource,
        req_rights,
        required_scope,
        effect,
    );
    let _ = domains.release_lease(revocation, caller_dom, lease);
    match res {
        Ok(out) => Ok(out),
        Err(_) => Err((SHELL_RESULT_DENIED, CONSOLE_DETAIL_OK)),
    }
}

fn encode_err(
    op: u16,
    req_id: u32,
    result_class: u32,
    detail_code: u32,
    out: &mut [u8; MAX_ABI_INLINE_PAYLOAD],
) -> usize {
    encode_console_response(
        op,
        CONSOLE_RESP_FLAG_NONE,
        req_id,
        result_class,
        detail_code,
        &[],
        out,
    )
    .unwrap_or(0)
}

/// Validates, authorizes, and executes one bounded Console IPC request frame.
/// Always uses Kernel-established `caller_dom` (never trusts payload identities).
#[allow(clippy::too_many_arguments)]
pub fn dispatch_console_request<SIO: SerialPortIo, FB: FramebufferSurface>(
    core: &ConsoleCore<SIO, FB>,
    domains: &DomainManager,
    revocation: &RevocationAuthority,
    inspector: &dyn SystemInspectProvider,
    caller_dom: ManagedDomainId,
    test_mode_enabled: bool,
    allow_rx_probe: bool,
    req_bytes: &[u8],
    out_resp: &mut [u8; MAX_ABI_INLINE_PAYLOAD],
) -> usize {
    let req = match decode_console_request(req_bytes) {
        Ok(r) => r,
        Err(e) => {
            return encode_err(
                if ferrum_abi::console::is_supported_console_op(e.op) {
                    e.op
                } else {
                    0
                },
                e.request_id,
                SHELL_RESULT_INVALID_INPUT,
                e.detail_code,
                out_resp,
            );
        }
    };
    let h = req.header;

    match h.op {
        CONSOLE_OP_QUERY => {
            if !req.payload.is_empty() {
                return encode_err(
                    h.op,
                    h.request_id,
                    SHELL_RESULT_INVALID_INPUT,
                    CONSOLE_DETAIL_BAD_LENGTH,
                    out_resp,
                );
            }
            let mut eff = ConsoleQueryEffect { core };
            match authorize_with_effect(
                domains,
                revocation,
                caller_dom,
                h.cap_handle,
                h.cap_token,
                console_resource_identity(),
                RIGHT_QUERY,
                &CapScope::Full,
                &mut eff,
            ) {
                Err((cls, det)) => encode_err(h.op, h.request_id, cls, det, out_resp),
                Ok(Ok(snap)) => encode_console_response(
                    h.op,
                    CONSOLE_RESP_FLAG_NONE,
                    h.request_id,
                    SHELL_RESULT_SUCCESS,
                    CONSOLE_DETAIL_OK,
                    as_bytes(&snap),
                    out_resp,
                )
                .unwrap_or(0),
                Ok(Err(_)) => encode_err(
                    h.op,
                    h.request_id,
                    SHELL_RESULT_FAILED,
                    CONSOLE_DETAIL_OK,
                    out_resp,
                ),
            }
        }
        CONSOLE_OP_WRITE => {
            if req.payload.is_empty() {
                return encode_err(
                    h.op,
                    h.request_id,
                    SHELL_RESULT_INVALID_INPUT,
                    CONSOLE_DETAIL_BAD_LENGTH,
                    out_resp,
                );
            }
            let mut eff = ConsoleWriteEffect {
                core,
                target_mask: h.target_mask,
                text: req.payload,
            };
            match authorize_with_effect(
                domains,
                revocation,
                caller_dom,
                h.cap_handle,
                h.cap_token,
                console_resource_identity(),
                RIGHT_WRITE,
                &CapScope::Full,
                &mut eff,
            ) {
                Err((cls, det)) => encode_err(h.op, h.request_id, cls, det, out_resp),
                Ok(Ok(outcome)) => {
                    let (res_cls, resp_flags) = match outcome.aggregate {
                        FANOUT_ALL_ACCEPTED => (SHELL_RESULT_SUCCESS, CONSOLE_RESP_FLAG_NONE),
                        FANOUT_PARTIAL => (SHELL_RESULT_SUCCESS, CONSOLE_RESP_FLAG_PARTIAL),
                        _ if outcome.reason_code == WRITE_REASON_ALL_UNAVAILABLE
                            || outcome.outcome_count == 0 =>
                        {
                            (SHELL_RESULT_UNAVAILABLE, CONSOLE_RESP_FLAG_NONE)
                        }
                        _ => (SHELL_RESULT_FAILED, CONSOLE_RESP_FLAG_NONE),
                    };
                    encode_console_response(
                        h.op,
                        resp_flags,
                        h.request_id,
                        res_cls,
                        outcome.reason_code as u32,
                        as_bytes(&outcome),
                        out_resp,
                    )
                    .unwrap_or(0)
                }
                Ok(Err(ConsoleError::InvalidUtf8)) => encode_err(
                    h.op,
                    h.request_id,
                    SHELL_RESULT_INVALID_INPUT,
                    CONSOLE_DETAIL_BAD_UTF8,
                    out_resp,
                ),
                Ok(Err(ConsoleError::InvalidTarget)) => encode_err(
                    h.op,
                    h.request_id,
                    SHELL_RESULT_INVALID_INPUT,
                    CONSOLE_DETAIL_BAD_TARGET,
                    out_resp,
                ),
                Ok(Err(ConsoleError::InvalidLength)) => encode_err(
                    h.op,
                    h.request_id,
                    SHELL_RESULT_INVALID_INPUT,
                    CONSOLE_DETAIL_BAD_LENGTH,
                    out_resp,
                ),
                Ok(Err(_)) => encode_err(
                    h.op,
                    h.request_id,
                    SHELL_RESULT_FAILED,
                    CONSOLE_DETAIL_OK,
                    out_resp,
                ),
            }
        }
        CONSOLE_OP_READ => {
            if !req.payload.is_empty() {
                return encode_err(
                    h.op,
                    h.request_id,
                    SHELL_RESULT_INVALID_INPUT,
                    CONSOLE_DETAIL_BAD_LENGTH,
                    out_resp,
                );
            }
            let mut rx_buf = [0u8; ferrum_abi::console::CONSOLE_MAX_RESP_PAYLOAD];
            let mut eff = ConsoleReadEffect {
                core,
                out_buf: &mut rx_buf,
            };
            match authorize_with_effect(
                domains,
                revocation,
                caller_dom,
                h.cap_handle,
                h.cap_token,
                console_resource_identity(),
                RIGHT_READ,
                &CapScope::Full,
                &mut eff,
            ) {
                Err((cls, det)) => encode_err(h.op, h.request_id, cls, det, out_resp),
                Ok(Ok((n, status))) => {
                    let cls = if status == READ_STATUS_UNAVAILABLE {
                        SHELL_RESULT_UNAVAILABLE
                    } else {
                        SHELL_RESULT_SUCCESS
                    };
                    encode_console_response(
                        h.op,
                        CONSOLE_RESP_FLAG_NONE,
                        h.request_id,
                        cls,
                        status,
                        &rx_buf[..n],
                        out_resp,
                    )
                    .unwrap_or(0)
                }
                Ok(Err(_)) => encode_err(
                    h.op,
                    h.request_id,
                    SHELL_RESULT_FAILED,
                    CONSOLE_DETAIL_OK,
                    out_resp,
                ),
            }
        }
        CONSOLE_OP_CONTROL => {
            let creq: ConsoleControlReq = match from_bytes(req.payload) {
                Ok(c) => c,
                Err(_) => {
                    return encode_err(
                        h.op,
                        h.request_id,
                        SHELL_RESULT_INVALID_INPUT,
                        CONSOLE_DETAIL_BAD_LENGTH,
                        out_resp,
                    );
                }
            };
            let required_scope = match creq.control_op {
                CTRL_OP_CLEAR | CTRL_OP_REDRAW | CTRL_OP_QUERY_RESULT => {
                    CapScope::Badge(CTRL_CAP_VIEW)
                }
                CTRL_OP_RECOVER => CapScope::Badge(CTRL_CAP_RECOVER),
                _ => {
                    return encode_err(
                        h.op,
                        h.request_id,
                        SHELL_RESULT_INVALID_INPUT,
                        CONSOLE_DETAIL_BAD_OP,
                        out_resp,
                    );
                }
            };
            let prefer_async = (h.flags & CONSOLE_REQ_FLAG_ASYNC_PREF) != 0;
            let mut eff = ConsoleControlEffect {
                core,
                caller_domain: caller_dom,
                ctrl_op: creq.control_op,
                target_mask: creq.target_mask,
                kernel_req_id: creq.kernel_req_id,
                prefer_async,
                allow_rx_probe,
            };
            match authorize_with_effect(
                domains,
                revocation,
                caller_dom,
                h.cap_handle,
                h.cap_token,
                console_resource_identity(),
                RIGHT_CONTROL,
                &required_scope,
                &mut eff,
            ) {
                Err((cls, det)) => encode_err(h.op, h.request_id, cls, det, out_resp),
                Ok(Ok(cpayload)) => {
                    let cls = match cpayload.control_state {
                        CTRL_STATE_UNAVAILABLE => SHELL_RESULT_UNAVAILABLE,
                        CTRL_STATE_FAILED => SHELL_RESULT_FAILED,
                        _ => SHELL_RESULT_SUCCESS,
                    };
                    encode_console_response(
                        h.op,
                        CONSOLE_RESP_FLAG_NONE,
                        h.request_id,
                        cls,
                        cpayload.detail,
                        as_bytes(&cpayload),
                        out_resp,
                    )
                    .unwrap_or(0)
                }
                Ok(Err(ConsoleError::Denied)) => encode_err(
                    h.op,
                    h.request_id,
                    SHELL_RESULT_DENIED,
                    CONSOLE_DETAIL_CROSS_DOMAIN,
                    out_resp,
                ),
                Ok(Err(ConsoleError::NotFound)) => encode_err(
                    h.op,
                    h.request_id,
                    SHELL_RESULT_INVALID_INPUT,
                    CONSOLE_DETAIL_NOT_FOUND,
                    out_resp,
                ),
                Ok(Err(ConsoleError::InvalidTarget)) => encode_err(
                    h.op,
                    h.request_id,
                    SHELL_RESULT_INVALID_INPUT,
                    CONSOLE_DETAIL_BAD_TARGET,
                    out_resp,
                ),
                Ok(Err(_)) => encode_err(
                    h.op,
                    h.request_id,
                    SHELL_RESULT_FAILED,
                    CONSOLE_DETAIL_OK,
                    out_resp,
                ),
            }
        }
        CONSOLE_OP_SYS_INSPECT => {
            if req.payload.len() != 2 {
                return encode_err(
                    h.op,
                    h.request_id,
                    SHELL_RESULT_INVALID_INPUT,
                    CONSOLE_DETAIL_BAD_LENGTH,
                    out_resp,
                );
            }
            let sub_op = u16::from_le_bytes([req.payload[0], req.payload[1]]);
            let mut audit = ResourceAuditEffect;
            if let Err((cls, det)) = authorize_with_effect(
                domains,
                revocation,
                caller_dom,
                h.cap_handle,
                h.cap_token,
                sys_diag_resource_identity(),
                RIGHT_QUERY,
                &CapScope::Full,
                &mut audit,
            ) {
                return encode_err(h.op, h.request_id, cls, det, out_resp);
            }
            // Locks released: safe to read lower-rank Kernel managers.
            match sub_op {
                INSPECT_ABOUT => {
                    let snap = inspector.about_snap(test_mode_enabled);
                    encode_console_response(
                        h.op,
                        CONSOLE_RESP_FLAG_NONE,
                        h.request_id,
                        SHELL_RESULT_SUCCESS,
                        sub_op as u32,
                        as_bytes(&snap),
                        out_resp,
                    )
                    .unwrap_or(0)
                }
                INSPECT_SUMMARY => {
                    let snap = inspector.inspect_snap();
                    encode_console_response(
                        h.op,
                        CONSOLE_RESP_FLAG_NONE,
                        h.request_id,
                        SHELL_RESULT_SUCCESS,
                        sub_op as u32,
                        as_bytes(&snap),
                        out_resp,
                    )
                    .unwrap_or(0)
                }
                INSPECT_CPU => {
                    let snap = inspector.cpu_snap();
                    encode_console_response(
                        h.op,
                        CONSOLE_RESP_FLAG_NONE,
                        h.request_id,
                        SHELL_RESULT_SUCCESS,
                        sub_op as u32,
                        as_bytes(&snap),
                        out_resp,
                    )
                    .unwrap_or(0)
                }
                INSPECT_RAM => {
                    let snap = inspector.ram_snap();
                    encode_console_response(
                        h.op,
                        CONSOLE_RESP_FLAG_NONE,
                        h.request_id,
                        SHELL_RESULT_SUCCESS,
                        sub_op as u32,
                        as_bytes(&snap),
                        out_resp,
                    )
                    .unwrap_or(0)
                }
                INSPECT_THREADS => {
                    let snap = inspector.threads_snap();
                    encode_console_response(
                        h.op,
                        CONSOLE_RESP_FLAG_NONE,
                        h.request_id,
                        SHELL_RESULT_SUCCESS,
                        sub_op as u32,
                        as_bytes(&snap),
                        out_resp,
                    )
                    .unwrap_or(0)
                }
                INSPECT_TASKS => {
                    let snap = inspector.tasks_snap();
                    encode_console_response(
                        h.op,
                        CONSOLE_RESP_FLAG_NONE,
                        h.request_id,
                        SHELL_RESULT_SUCCESS,
                        sub_op as u32,
                        as_bytes(&snap),
                        out_resp,
                    )
                    .unwrap_or(0)
                }
                INSPECT_CLOCK => {
                    let snap = inspector.clock_snap();
                    encode_console_response(
                        h.op,
                        CONSOLE_RESP_FLAG_NONE,
                        h.request_id,
                        SHELL_RESULT_SUCCESS,
                        sub_op as u32,
                        as_bytes(&snap),
                        out_resp,
                    )
                    .unwrap_or(0)
                }
                _ => encode_err(
                    h.op,
                    h.request_id,
                    SHELL_RESULT_INVALID_INPUT,
                    CONSOLE_DETAIL_BAD_OP,
                    out_resp,
                ),
            }
        }
        CONSOLE_OP_SELF_TEST => {
            if req.payload.len() != 2 {
                return encode_err(
                    h.op,
                    h.request_id,
                    SHELL_RESULT_INVALID_INPUT,
                    CONSOLE_DETAIL_BAD_LENGTH,
                    out_resp,
                );
            }
            if !test_mode_enabled {
                return encode_err(
                    h.op,
                    h.request_id,
                    SHELL_RESULT_DENIED,
                    CONSOLE_DETAIL_TEST_GATED,
                    out_resp,
                );
            }
            let test_id = u16::from_le_bytes([req.payload[0], req.payload[1]]);
            let mut audit = ResourceAuditEffect;
            if let Err((cls, det)) = authorize_with_effect(
                domains,
                revocation,
                caller_dom,
                h.cap_handle,
                h.cap_token,
                self_test_resource_identity(),
                RIGHT_USE,
                &CapScope::Full,
                &mut audit,
            ) {
                return encode_err(h.op, h.request_id, cls, det, out_resp);
            }
            let Some(snap) = run_registered_self_test(core, inspector, test_id) else {
                return encode_err(
                    h.op,
                    h.request_id,
                    SHELL_RESULT_INVALID_INPUT,
                    CONSOLE_DETAIL_BAD_OP,
                    out_resp,
                );
            };
            let res_cls = if snap.passed != 0 {
                SHELL_RESULT_SUCCESS
            } else {
                SHELL_RESULT_FAILED
            };
            encode_console_response(
                h.op,
                CONSOLE_RESP_FLAG_NONE,
                h.request_id,
                res_cls,
                test_id as u32,
                as_bytes(&snap),
                out_resp,
            )
            .unwrap_or(0)
        }
        CONSOLE_OP_POWER => {
            if req.payload.len() != 2 {
                return encode_err(
                    h.op,
                    h.request_id,
                    SHELL_RESULT_INVALID_INPUT,
                    CONSOLE_DETAIL_BAD_LENGTH,
                    out_resp,
                );
            }
            let sub_op = u16::from_le_bytes([req.payload[0], req.payload[1]]);
            if !matches!(sub_op, POWER_OP_RESTART | POWER_OP_POWEROFF) {
                return encode_err(
                    h.op,
                    h.request_id,
                    SHELL_RESULT_INVALID_INPUT,
                    CONSOLE_DETAIL_BAD_OP,
                    out_resp,
                );
            }
            let mut audit = ResourceAuditEffect;
            if let Err((cls, det)) = authorize_with_effect(
                domains,
                revocation,
                caller_dom,
                h.cap_handle,
                h.cap_token,
                power_resource_identity(),
                RIGHT_CONTROL,
                &CapScope::Full,
                &mut audit,
            ) {
                return encode_err(h.op, h.request_id, cls, det, out_resp);
            }
            // D-08: authorized callers receive honest UNAVAILABLE because no safe ACPI
            // reset/S5 platform mechanism is implemented in WP-15.
            encode_err(
                h.op,
                h.request_id,
                SHELL_RESULT_UNAVAILABLE,
                CONSOLE_DETAIL_PLATFORM_UNSUPPORTED,
                out_resp,
            )
        }
        _ => encode_err(
            h.op,
            h.request_id,
            SHELL_RESULT_INVALID_INPUT,
            CONSOLE_DETAIL_BAD_OP,
            out_resp,
        ),
    }
}

/// Executes an explicitly registered bounded self-test (`D-07`).
pub fn run_registered_self_test<SIO: SerialPortIo, FB: FramebufferSurface>(
    core: &ConsoleCore<SIO, FB>,
    inspector: &dyn SystemInspectProvider,
    test_id: u16,
) -> Option<SelfTestResultSnap> {
    match test_id {
        SELF_TEST_LIST => Some(SelfTestResultSnap {
            test_id,
            passed: 1,
            registered_mask: REGISTERED_SELF_TEST_MASK,
            detail0: 4,
            detail1: 0,
            reserved: 0,
        }),
        SELF_TEST_CONSOLE_ISOLATION => {
            // Prove invalid target/UTF-8 fails closed and Query state remains coherent.
            let bad_target_rejected = core.write_fanout(0x80, b"x", TextColor::Default).is_err();
            let bad_utf8_rejected = core
                .write_fanout(
                    ferrum_abi::console::TARGET_SERIAL,
                    &[0xFF, 0xFE],
                    TextColor::Default,
                )
                .is_err();
            let snap_ok = core.query_snapshot().is_ok();
            let ok = bad_target_rejected && bad_utf8_rejected && snap_ok;
            Some(SelfTestResultSnap {
                test_id,
                passed: u16::from(ok),
                registered_mask: REGISTERED_SELF_TEST_MASK,
                detail0: u64::from(bad_target_rejected) | (u64::from(bad_utf8_rejected) << 1),
                detail1: u64::from(snap_ok),
                reserved: 0,
            })
        }
        SELF_TEST_CLOCK_MONOTONIC => {
            let (ok, d0, d1) = inspector.check_clock_monotonic();
            Some(SelfTestResultSnap {
                test_id,
                passed: u16::from(ok),
                registered_mask: REGISTERED_SELF_TEST_MASK,
                detail0: d0,
                detail1: d1,
                reserved: 0,
            })
        }
        SELF_TEST_PMM_FB_EXCLUSION => {
            let (ok, d0, d1) = inspector.check_pmm_fb_exclusion();
            Some(SelfTestResultSnap {
                test_id,
                passed: u16::from(ok),
                registered_mask: REGISTERED_SELF_TEST_MASK,
                detail0: d0,
                detail1: d1,
                reserved: 0,
            })
        }
        SELF_TEST_FPU_READY => {
            let (ok, d0, d1) = inspector.check_fpu_ready();
            Some(SelfTestResultSnap {
                test_id,
                passed: u16::from(ok),
                registered_mask: REGISTERED_SELF_TEST_MASK,
                detail0: d0,
                detail1: d1,
                reserved: 0,
            })
        }
        _ => None,
    }
}
