// SPDX-License-Identifier: GPL-2.0-or-later

//! x86_64 CPU FP/SIMD capability discovery, initialization, atomic readiness
//! publication, Thread state ownership, eager context switching, and scoped
//! Kernel FP ownership (`WP-13`, `Documentation/architecture/docs/CONTRACTS/CPU-CAPABILITY-ENABLEMENT.md`).
//!
//! Design invariants:
//! - Pure Rust owns all parsing, validation, ownership, publication, and policy.
//! - Low-level architectural instructions use narrowly scoped `core::arch::asm!` wrappers
//!   with explicit safety invariants (no C toolchain, no standalone `.S` file).
//! - Global Kernel target features remain soft-float (`no-redzone`, static, kernel model).
//! - `XSETBV` is NEVER called before all detectable preconditions pass; unexpected
//!   `#GP`/`#UD` faults during `XSETBV` are fatal (`FatalKernel`), not silently caught.
//! - AMD x87 error-pointer mitigation (`XSaveErPtr`, `CPUID.80000008H:EBX[2]`) uses
//!   address-free `FNINIT` inside the single common restore helper — never `FILD`.
//! - Eager switching only; `CR0.TS=1` is used exclusively to deny FP/SIMD in `SaveMode::None`.
//! - `VZEROUPPER` is never emitted in baseline, syscall, IRQ, NMI, panic, or post-restore paths.

use core::marker::PhantomData;
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU8, Ordering, compiler_fence};

use crate::pmm::FrameExtentHandle;
#[cfg(any(test, all(target_arch = "x86_64", target_os = "none")))]
use crate::sync;

/// Fixed byte size and required alignment for `FXSAVE64`/`FXRSTOR64`.
pub const FXSAVE_AREA_SIZE: usize = 512;
pub const FXSAVE_ALIGN: usize = 16;

/// Standard uncompacted `XSAVE` header geometry and alignment.
pub const XSAVE_HEADER_OFFSET: usize = 512;
pub const XSAVE_HEADER_SIZE: usize = 64;
pub const XSAVE_MIN_SIZE: usize = XSAVE_HEADER_OFFSET + XSAVE_HEADER_SIZE; // 576
pub const XSAVE_ALIGN: usize = 64;

/// Provisional maximum supported `XSAVE` area cap (`OD-3`, owner-reserved).
/// Matches 1 x 4 KiB PMM frame per FP-owning User Thread (`MAX_THREADS = 32` -> 128 KiB worst case).
pub const MAX_SUPPORTED_XSAVE_SIZE: usize = 4096;

/// Clean architectural x87/MXCSR defaults (all FP/SIMD exceptions masked).
pub const DEFAULT_X87_FCW: u16 = 0x037F;
pub const DEFAULT_MXCSR: u32 = 0x1F80;
pub const LEGACY_MXCSR_MASK: u32 = 0xFFBF;

/// `FXSAVE` / `XSAVE` legacy-region byte offsets.
pub const FXSAVE_OFF_FCW: usize = 0x00;
pub const FXSAVE_OFF_FTW: usize = 0x04;
pub const FXSAVE_OFF_MXCSR: usize = 0x18;
pub const FXSAVE_OFF_MXCSR_MASK: usize = 0x1C;
pub const XSAVE_OFF_XSTATE_BV: usize = 512;
pub const XSAVE_OFF_XCOMP_BV: usize = 520;

/// Control register bit definitions.
pub const CR0_MP: u64 = 1 << 1;
pub const CR0_EM: u64 = 1 << 2;
pub const CR0_TS: u64 = 1 << 3;
pub const CR0_NE: u64 = 1 << 5;
pub const CR4_OSFXSR: u64 = 1 << 9;
pub const CR4_OSXMMEXCPT: u64 = 1 << 10;
pub const CR4_OSXSAVE: u64 = 1 << 18;

/// `XCR0` component bits.
pub const XCR0_X87: u64 = 1 << 0;
pub const XCR0_SSE: u64 = 1 << 1;
pub const XCR0_AVX: u64 = 1 << 2;
pub const XCR0_AVX512_MASK: u64 = (1 << 5) | (1 << 6) | (1 << 7);

/// `CPUID` feature bit definitions.
pub const LEAF1_EDX_FPU: u32 = 1 << 0;
pub const LEAF1_EDX_MMX: u32 = 1 << 23;
pub const LEAF1_EDX_FXSR: u32 = 1 << 24;
pub const LEAF1_EDX_SSE: u32 = 1 << 25;
pub const LEAF1_EDX_SSE2: u32 = 1 << 26;

pub const LEAF1_ECX_SSE3: u32 = 1 << 0;
pub const LEAF1_ECX_SSSE3: u32 = 1 << 9;
pub const LEAF1_ECX_SSE4_1: u32 = 1 << 19;
pub const LEAF1_ECX_SSE4_2: u32 = 1 << 20;
pub const LEAF1_ECX_XSAVE: u32 = 1 << 26;
pub const LEAF1_ECX_OSXSAVE: u32 = 1 << 27;
pub const LEAF1_ECX_AVX: u32 = 1 << 28;

pub const LEAF7_EBX_AVX2: u32 = 1 << 5;
/// Intel SDM Vol. 2A `CPUID.(07H,0):EBX[6]` — informational behavior indicator ONLY.
pub const LEAF7_EBX_FDP_EXCPTN_ONLY: u32 = 1 << 6;
/// Intel SDM Vol. 2A `CPUID.(07H,0):EBX[13]` — informational de-feature indicator ONLY.
pub const LEAF7_EBX_ZERO_FCS_FDS: u32 = 1 << 13;
pub const LEAF7_EBX_AVX512F: u32 = 1 << 16;

pub const LEAFD1_EAX_XSAVEOPT: u32 = 1 << 0;
pub const LEAFD1_EAX_XSAVEC: u32 = 1 << 1;
pub const LEAFD1_EAX_XGETBV1: u32 = 1 << 2;
pub const LEAFD1_EAX_XSAVES: u32 = 1 << 3;

/// AMD64 APM `CPUID.80000008H:EBX[2]` — positive capability (`1` = always save/restore
/// x87 error pointers). Never conflate with leaf `07H` bits 6 or 13.
pub const EXT8_EBX_XSAVEERPTR: u32 = 1 << 2;

/// Selected FP/SIMD state save/restore mechanism for the current CPU.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveMode {
    None = 0,
    Fxsave = 1,
    Xsave = 2,
    Xsaveopt = 3,
}

impl SaveMode {
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::None),
            1 => Some(Self::Fxsave),
            2 => Some(Self::Xsave),
            3 => Some(Self::Xsaveopt),
            _ => None,
        }
    }

    pub const fn required_align(self) -> usize {
        match self {
            Self::None => 1,
            Self::Fxsave => FXSAVE_ALIGN,
            Self::Xsave | Self::Xsaveopt => XSAVE_ALIGN,
        }
    }

    pub const fn min_state_size(self) -> usize {
        match self {
            Self::None => 0,
            Self::Fxsave => FXSAVE_AREA_SIZE,
            Self::Xsave | Self::Xsaveopt => XSAVE_MIN_SIZE,
        }
    }
}

/// Monotonic linear dispatch tier for optional isolated Kernel routines.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum DispatchTier {
    Baseline = 0,
    Sse2 = 1,
    Sse42 = 2,
    Avx2 = 3,
}

impl DispatchTier {
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Baseline),
            1 => Some(Self::Sse2),
            2 => Some(Self::Sse42),
            3 => Some(Self::Avx2),
            _ => None,
        }
    }
}

/// Captured Thread execution class bound to every context switch.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecutionClass {
    KernelOnlyOrIdle = 0,
    User = 1,
}

/// Errors produced by FP/SIMD validation, admission, state setup, and guards.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FpuError {
    NotReady,
    SaveModeNone,
    AlreadyInitialized,
    InvalidContext,
    InterruptsEnabled,
    ReentrantGuard,
    InvalidStatePtr,
    AlignmentError,
    BufferTooSmall,
    OversizedState,
    InvalidXcr0,
    CrReadbackFailed,
    XgetbvMismatch,
    CpuidInconsistent,
    InvalidSwitchPlan,
    InvalidDispatch,
}

/// Single `CPUID.(EAX=0DH, ECX=n)` component descriptor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct XsaveComponent {
    pub index: u32,
    pub size: u32,
    pub offset: u32,
    pub ecx: u32,
}

/// Raw CPUID/control-register snapshot for pure, host-testable capability discovery.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FpCpuSnapshot {
    pub max_basic_leaf: u32,
    pub max_ext_leaf: u32,
    pub vendor: [u8; 12],
    pub leaf1_edx: u32,
    pub leaf1_ecx: u32,
    pub leaf7_ebx: u32,
    pub leafd0_eax: u32,
    pub leafd0_ebx: u32,
    pub leafd0_ecx: u32,
    pub leafd0_edx: u32,
    pub leafd1_eax: u32,
    pub avx_component: Option<XsaveComponent>,
    pub ext8_ebx: u32,
    pub cr0: u64,
    pub cr4: u64,
}

/// Immutable raw hardware capabilities separated from OS-enabled readiness.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FpHardwareCaps {
    pub is_amd: bool,
    pub has_fpu: bool,
    pub has_mmx: bool,
    pub has_fxsr: bool,
    pub has_sse: bool,
    pub has_sse2: bool,
    pub has_sse3: bool,
    pub has_ssse3: bool,
    pub has_sse41: bool,
    pub has_sse42: bool,
    pub has_xsave: bool,
    pub has_osxsave_hw: bool,
    pub has_avx: bool,
    pub has_avx2: bool,
    pub has_avx512f_hw: bool,
    pub has_xsaveopt: bool,
    pub has_xsavec: bool,
    pub has_xsaves: bool,
    pub has_xgetbv1: bool,
    /// Informational only (`CPUID.07H.0:EBX[6]`). Never gates AMD mitigation.
    pub fdp_excptn_only: bool,
    /// Informational only (`CPUID.07H.0:EBX[13]`). Never gates AMD mitigation.
    pub zero_fcs_fds: bool,
    /// AMD extended capability (`CPUID.80000008H:EBX[2]`).
    pub amd_xsaveerptr: bool,
    /// Conservative AMD mitigation trigger (`is_amd && (leaf 8000_0008 missing || !amd_xsaveerptr)`).
    pub needs_amd_fpu_ptr_clear: bool,
    pub xcr0_supported: u64,
    pub xsave_size_current: u32,
    pub xsave_size_max_all: u32,
    pub avx_component: Option<XsaveComponent>,
    pub hw_sse_consistent: bool,
    pub hw_avx_consistent: bool,
    pub hw_avx2_consistent: bool,
}

/// Pre-`XSETBV` validated initialization plan derived from [`FpHardwareCaps`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FpInitPlan {
    pub save_mode: SaveMode,
    pub target_xcr0: u64,
    pub expected_xsave_size: usize,
    pub has_avx_ready: bool,
    pub has_avx2_ready: bool,
    pub enabled_tier: DispatchTier,
    pub cr0_ts_final: bool,
    pub mxcsr_mask: u32,
    pub mxcsr_default: u32,
    pub needs_amd_fpu_ptr_clear: bool,
}

/// Snapshot returned by the central Ring 3 admission gate (`D8`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UserAdmissionCaps {
    pub save_mode: SaveMode,
    pub state_size: usize,
    pub state_align: usize,
    pub enabled_xcr0: u64,
    pub mxcsr_mask: u32,
    pub has_avx_ready: bool,
    pub has_avx2_ready: bool,
    pub enabled_tier: DispatchTier,
}

/// Parses raw [`FpCpuSnapshot`] into immutable [`FpHardwareCaps`] with guarded leaf bounds.
pub const fn parse_fp_hardware_caps(snap: &FpCpuSnapshot) -> FpHardwareCaps {
    let is_amd = snap.vendor[0] == b'A'
        && snap.vendor[1] == b'u'
        && snap.vendor[2] == b't'
        && snap.vendor[3] == b'h'
        && snap.vendor[4] == b'e'
        && snap.vendor[5] == b'n'
        && snap.vendor[6] == b't'
        && snap.vendor[7] == b'i'
        && snap.vendor[8] == b'c'
        && snap.vendor[9] == b'A'
        && snap.vendor[10] == b'M'
        && snap.vendor[11] == b'D';

    let (l1_edx, l1_ecx) = if snap.max_basic_leaf >= 1 {
        (snap.leaf1_edx, snap.leaf1_ecx)
    } else {
        (0, 0)
    };
    let l7_ebx = if snap.max_basic_leaf >= 7 {
        snap.leaf7_ebx
    } else {
        0
    };

    let has_fpu = (l1_edx & LEAF1_EDX_FPU) != 0;
    let has_mmx = (l1_edx & LEAF1_EDX_MMX) != 0;
    let has_fxsr = (l1_edx & LEAF1_EDX_FXSR) != 0;
    let has_sse = (l1_edx & LEAF1_EDX_SSE) != 0;
    let has_sse2 = (l1_edx & LEAF1_EDX_SSE2) != 0;

    let has_sse3 = (l1_ecx & LEAF1_ECX_SSE3) != 0;
    let has_ssse3 = (l1_ecx & LEAF1_ECX_SSSE3) != 0;
    let has_sse41 = (l1_ecx & LEAF1_ECX_SSE4_1) != 0;
    let has_sse42 = (l1_ecx & LEAF1_ECX_SSE4_2) != 0;
    let has_xsave = (l1_ecx & LEAF1_ECX_XSAVE) != 0;
    let has_osxsave_hw = (l1_ecx & LEAF1_ECX_OSXSAVE) != 0;
    let has_avx = (l1_ecx & LEAF1_ECX_AVX) != 0;

    let has_avx2 = (l7_ebx & LEAF7_EBX_AVX2) != 0;
    let fdp_excptn_only = (l7_ebx & LEAF7_EBX_FDP_EXCPTN_ONLY) != 0;
    let zero_fcs_fds = (l7_ebx & LEAF7_EBX_ZERO_FCS_FDS) != 0;
    let has_avx512f_hw = (l7_ebx & LEAF7_EBX_AVX512F) != 0;

    let (xcr0_supported, xsave_size_current, xsave_size_max_all, ld1_eax, avx_component) =
        if snap.max_basic_leaf >= 0x0D && has_xsave {
            let xcr0 = ((snap.leafd0_edx as u64) << 32) | (snap.leafd0_eax as u64);
            (
                xcr0,
                snap.leafd0_ebx,
                snap.leafd0_ecx,
                snap.leafd1_eax,
                snap.avx_component,
            )
        } else {
            (0, 0, 0, 0, None)
        };

    let has_xsaveopt = (ld1_eax & LEAFD1_EAX_XSAVEOPT) != 0;
    let has_xsavec = (ld1_eax & LEAFD1_EAX_XSAVEC) != 0;
    let has_xgetbv1 = (ld1_eax & LEAFD1_EAX_XGETBV1) != 0;
    let has_xsaves = (ld1_eax & LEAFD1_EAX_XSAVES) != 0;

    // AMD-specific error-pointer capability (`CPUID.80000008H:EBX[2]`).
    // Explicitly independent of leaf 07H bits 6 (`FDP_EXCPTN_ONLY`) and 13 (`ZERO_FCS_FDS`).
    let has_ext8 = snap.max_ext_leaf >= 0x8000_0008;
    let amd_xsaveerptr = is_amd && has_ext8 && (snap.ext8_ebx & EXT8_EBX_XSAVEERPTR) != 0;
    let needs_amd_fpu_ptr_clear = is_amd && (!has_ext8 || !amd_xsaveerptr);

    let hw_sse_consistent = has_fpu && has_fxsr && has_sse && has_sse2;
    // Architectural AVX/AVX2 prerequisites do NOT require SSE4.2.
    let hw_avx_consistent = hw_sse_consistent && has_xsave && has_avx;
    let hw_avx2_consistent = hw_avx_consistent && has_avx2;

    FpHardwareCaps {
        is_amd,
        has_fpu,
        has_mmx,
        has_fxsr,
        has_sse,
        has_sse2,
        has_sse3,
        has_ssse3,
        has_sse41,
        has_sse42,
        has_xsave,
        has_osxsave_hw,
        has_avx,
        has_avx2,
        has_avx512f_hw,
        has_xsaveopt,
        has_xsavec,
        has_xsaves,
        has_xgetbv1,
        fdp_excptn_only,
        zero_fcs_fds,
        amd_xsaveerptr,
        needs_amd_fpu_ptr_clear,
        xcr0_supported,
        xsave_size_current,
        xsave_size_max_all,
        avx_component,
        hw_sse_consistent,
        hw_avx_consistent,
        hw_avx2_consistent,
    }
}

/// Validates a proposed `XCR0` value strictly *before* calling `XSETBV`.
///
/// Rejects clearing `XCR0[0]` (x87), missing `XCR0[1]` (SSE), `AVX` without `SSE`,
/// partial or unrequested `AVX-512` bits `[7:5]`, and any reserved/unsupported bit.
pub const fn validate_xcr0_target(target_xcr0: u64, xcr0_supported: u64) -> Result<(), FpuError> {
    if (target_xcr0 & !xcr0_supported) != 0 {
        return Err(FpuError::InvalidXcr0);
    }
    if (target_xcr0 & XCR0_X87) == 0 {
        return Err(FpuError::InvalidXcr0);
    }
    if (target_xcr0 & XCR0_SSE) == 0 {
        return Err(FpuError::InvalidXcr0);
    }
    // WP-13 does not enable AVX-512, MPX, AMX, or other extended components.
    if (target_xcr0 & XCR0_AVX512_MASK) != 0 {
        return Err(FpuError::InvalidXcr0);
    }
    if (target_xcr0 & !(XCR0_X87 | XCR0_SSE | XCR0_AVX)) != 0 {
        return Err(FpuError::InvalidXcr0);
    }
    Ok(())
}

/// Checks whether `CPUID.(0x0D, 0)` and `CPUID.(0x0D, 2)` satisfy uncompacted
/// bounds checks *before* `XSETBV` is ever executed.
pub const fn validate_xsave_avx_bounds(
    caps: &FpHardwareCaps,
    max_cap: usize,
) -> Result<usize, FpuError> {
    let max_all = caps.xsave_size_max_all as usize;
    let cur = caps.xsave_size_current as usize;
    if max_all < XSAVE_MIN_SIZE || cur < XSAVE_MIN_SIZE || cur > max_all {
        return Err(FpuError::CpuidInconsistent);
    }
    let Some(comp) = caps.avx_component else {
        return Err(FpuError::CpuidInconsistent);
    };
    // ECX[0] == 0 => user XCR0 component (not supervisor IA32_XSS).
    if (comp.ecx & 1) != 0 {
        return Err(FpuError::CpuidInconsistent);
    }
    if comp.size == 0 || comp.offset < XSAVE_MIN_SIZE as u32 {
        return Err(FpuError::CpuidInconsistent);
    }
    let Some(end_u32) = comp.offset.checked_add(comp.size) else {
        return Err(FpuError::OversizedState);
    };
    let end = end_u32 as usize;
    if end > max_all {
        return Err(FpuError::CpuidInconsistent);
    }
    if end > max_cap {
        return Err(FpuError::OversizedState);
    }
    let aligned_end = match end.checked_add(XSAVE_ALIGN - 1) {
        Some(v) => v & !(XSAVE_ALIGN - 1),
        None => return Err(FpuError::OversizedState),
    };
    if aligned_end > max_cap {
        return Err(FpuError::OversizedState);
    }
    Ok(aligned_end)
}

/// Computes `(target_cr4, verify_mask)` if unsupported firmware-inherited `CR4`
/// FP/SIMD bits remain set for the finalized `save_mode`.
pub const fn cr4_cleanup_for_mode(cr4_current: u64, save_mode: SaveMode) -> Option<(u64, u64)> {
    let forbidden = match save_mode {
        SaveMode::None => CR4_OSXSAVE | CR4_OSFXSR | CR4_OSXMMEXCPT,
        SaveMode::Fxsave => CR4_OSXSAVE,
        SaveMode::Xsave | SaveMode::Xsaveopt => 0,
    };
    if (cr4_current & forbidden) == 0 {
        None
    } else {
        Some((cr4_current & !forbidden, forbidden))
    }
}

/// Computes the deterministic pre-`XSETBV` initialization plan.
///
/// Architectural AVX/AVX2 readiness (`has_avx_ready`, `has_avx2_ready`) does NOT
/// require `SSE4.2`. Ferrum's linear `DispatchTier::Avx2` selection additionally
/// requires `has_sse42` solely as an explicit Kernel dispatch-tier policy restriction.
pub const fn plan_fp_init(
    caps: &FpHardwareCaps,
    raw_mxcsr_mask: u32,
    max_cap: usize,
) -> FpInitPlan {
    let mxcsr_mask = if raw_mxcsr_mask == 0 {
        LEGACY_MXCSR_MASK
    } else {
        raw_mxcsr_mask
    };
    let mxcsr_default = DEFAULT_MXCSR & mxcsr_mask;

    if !caps.hw_sse_consistent {
        return FpInitPlan {
            save_mode: SaveMode::None,
            target_xcr0: 0,
            expected_xsave_size: 0,
            has_avx_ready: false,
            has_avx2_ready: false,
            enabled_tier: DispatchTier::Baseline,
            cr0_ts_final: true,
            mxcsr_mask: 0,
            mxcsr_default: 0,
            needs_amd_fpu_ptr_clear: caps.needs_amd_fpu_ptr_clear,
        };
    }

    let has_sse42_tier = caps.has_sse3 && caps.has_ssse3 && caps.has_sse41 && caps.has_sse42;
    let fxsave_tier = if has_sse42_tier {
        DispatchTier::Sse42
    } else {
        DispatchTier::Sse2
    };

    if caps.hw_avx_consistent {
        let wanted = XCR0_X87 | XCR0_SSE | XCR0_AVX;
        if validate_xcr0_target(wanted, caps.xcr0_supported).is_ok()
            && let Ok(expected_size) = validate_xsave_avx_bounds(caps, max_cap)
        {
            let save_mode = if caps.has_xsaveopt {
                SaveMode::Xsaveopt
            } else {
                SaveMode::Xsave
            };
            let has_avx_ready = true;
            let has_avx2_ready = caps.hw_avx2_consistent;
            // Ferrum linear dispatch-tier policy: DispatchTier::Avx2 requires SSE4.2
            // even though architectural has_avx_ready/has_avx2_ready do NOT.
            let enabled_tier = if has_avx2_ready && has_sse42_tier {
                DispatchTier::Avx2
            } else {
                fxsave_tier
            };
            return FpInitPlan {
                save_mode,
                target_xcr0: wanted,
                expected_xsave_size: expected_size,
                has_avx_ready,
                has_avx2_ready,
                enabled_tier,
                cr0_ts_final: false,
                mxcsr_mask,
                mxcsr_default,
                needs_amd_fpu_ptr_clear: caps.needs_amd_fpu_ptr_clear,
            };
        }
    }

    FpInitPlan {
        save_mode: SaveMode::Fxsave,
        target_xcr0: 0,
        expected_xsave_size: FXSAVE_AREA_SIZE,
        has_avx_ready: false,
        has_avx2_ready: false,
        enabled_tier: fxsave_tier,
        cr0_ts_final: false,
        mxcsr_mask,
        mxcsr_default,
        needs_amd_fpu_ptr_clear: caps.needs_amd_fpu_ptr_clear,
    }
}

/// Validates post-`XSETBV` `CPUID.(0x0D, 0):EBX`/`ECX` size and AVX component bounds.
pub const fn validate_post_xsetbv_size(
    post_ebx_size: u32,
    post_ecx_max_all: u32,
    avx_component: Option<XsaveComponent>,
    max_cap: usize,
) -> Result<usize, FpuError> {
    let size = post_ebx_size as usize;
    let max_all = post_ecx_max_all as usize;
    if size < XSAVE_MIN_SIZE || size > max_cap {
        return Err(FpuError::OversizedState);
    }
    if size > max_all || !size.is_multiple_of(XSAVE_ALIGN) {
        return Err(FpuError::CpuidInconsistent);
    }
    let Some(comp) = avx_component else {
        return Err(FpuError::CpuidInconsistent);
    };
    if (comp.ecx & 1) != 0 || comp.size == 0 || comp.offset < XSAVE_MIN_SIZE as u32 {
        return Err(FpuError::CpuidInconsistent);
    }
    let Some(end_u32) = comp.offset.checked_add(comp.size) else {
        return Err(FpuError::OversizedState);
    };
    if (end_u32 as usize) > size {
        return Err(FpuError::CpuidInconsistent);
    }
    Ok(size)
}

/// Initializes a pre-allocated, aligned FP/SIMD state buffer deterministically.
///
/// Sets `FCW = 0x037F`, abridged `FTW = 0x00` (all empty), `MXCSR = 0x1F80 & mask`,
/// `MXCSR_MASK = mask`, and for `XSAVE*`, `XSTATE_BV = 0` and `XCOMP_BV = 0`.
pub fn init_clean_fpu_buffer(
    buf: &mut [u8],
    save_mode: SaveMode,
    mxcsr_mask: u32,
) -> Result<(), FpuError> {
    let min_len = match save_mode {
        SaveMode::None => return Err(FpuError::SaveModeNone),
        SaveMode::Fxsave => FXSAVE_AREA_SIZE,
        SaveMode::Xsave | SaveMode::Xsaveopt => XSAVE_MIN_SIZE,
    };
    let align = save_mode.required_align();
    if buf.len() < min_len {
        return Err(FpuError::BufferTooSmall);
    }
    if !(buf.as_ptr() as usize).is_multiple_of(align) {
        return Err(FpuError::AlignmentError);
    }
    buf.fill(0);

    let eff_mask = if mxcsr_mask == 0 {
        LEGACY_MXCSR_MASK
    } else {
        mxcsr_mask
    };
    let mxcsr = DEFAULT_MXCSR & eff_mask;
    buf[FXSAVE_OFF_FCW..FXSAVE_OFF_FCW + 2].copy_from_slice(&DEFAULT_X87_FCW.to_le_bytes());
    buf[FXSAVE_OFF_FTW] = 0x00; // FXSAVE abridged FTW: 0 = empty, 1 = valid.
    buf[FXSAVE_OFF_MXCSR..FXSAVE_OFF_MXCSR + 4].copy_from_slice(&mxcsr.to_le_bytes());
    buf[FXSAVE_OFF_MXCSR_MASK..FXSAVE_OFF_MXCSR_MASK + 4].copy_from_slice(&eff_mask.to_le_bytes());

    if matches!(save_mode, SaveMode::Xsave | SaveMode::Xsaveopt) {
        buf[XSAVE_OFF_XSTATE_BV..XSAVE_OFF_XSTATE_BV + 8].copy_from_slice(&0u64.to_le_bytes());
        buf[XSAVE_OFF_XCOMP_BV..XSAVE_OFF_XCOMP_BV + 8].copy_from_slice(&0u64.to_le_bytes());
    }
    Ok(())
}

/// Scrubs a backing FP/SIMD buffer with volatile writes so LLVM cannot elide zeroing.
pub fn zero_fpu_buffer(buf: &mut [u8]) {
    let ptr = buf.as_mut_ptr();
    for i in 0..buf.len() {
        // SAFETY: `i < buf.len()` is within the uniquely borrowed mutable slice.
        unsafe {
            core::ptr::write_volatile(ptr.add(i), 0u8);
        }
    }
    compiler_fence(Ordering::SeqCst);
}

/// Move-only owning handle for a User Thread's aligned FP/SIMD state buffer.
/// Intentionally does NOT implement `Copy`, `Clone`, or `Drop`.
#[derive(Debug, PartialEq, Eq)]
pub struct FpuStateHandle {
    backing: FrameExtentHandle,
    virt_addr: usize,
    byte_size: usize,
    align: usize,
    save_mode: SaveMode,
    xcr0: u64,
}

impl FpuStateHandle {
    /// Creates an owning handle wrapping a dedicated PMM frame extent mapped via HHDM.
    pub fn from_extent(
        backing: FrameExtentHandle,
        hhdm_offset: u64,
        byte_size: usize,
        save_mode: SaveMode,
        xcr0: u64,
        mxcsr_mask: u32,
    ) -> Result<Self, (FpuError, FrameExtentHandle)> {
        if save_mode == SaveMode::None {
            return Err((FpuError::SaveModeNone, backing));
        }
        let Some(ext_bytes) = (backing.frame_count() as usize).checked_mul(4096) else {
            return Err((FpuError::OversizedState, backing));
        };
        let align = save_mode.required_align();
        if byte_size < save_mode.min_state_size() {
            return Err((FpuError::BufferTooSmall, backing));
        }
        if byte_size > ext_bytes || byte_size > MAX_SUPPORTED_XSAVE_SIZE {
            return Err((FpuError::OversizedState, backing));
        }
        let Some(virt_u64) = hhdm_offset.checked_add(backing.start_phys()) else {
            return Err((FpuError::AlignmentError, backing));
        };
        let virt_addr = virt_u64 as usize;
        if virt_addr == 0 || !virt_addr.is_multiple_of(align) {
            return Err((FpuError::AlignmentError, backing));
        }
        // SAFETY: `backing` is uniquely owned and mapped in HHDM for `ext_bytes`.
        let slice = unsafe { core::slice::from_raw_parts_mut(virt_addr as *mut u8, ext_bytes) };
        if let Err(err) = init_clean_fpu_buffer(slice, save_mode, mxcsr_mask) {
            return Err((err, backing));
        }
        Ok(Self {
            backing,
            virt_addr,
            byte_size,
            align,
            save_mode,
            xcr0,
        })
    }

    /// Host-testable constructor backed by caller-owned memory at `virt_addr`.
    #[cfg(test)]
    pub(crate) fn from_test_buffer(
        backing: FrameExtentHandle,
        buf: &mut [u8],
        byte_size: usize,
        save_mode: SaveMode,
        xcr0: u64,
        mxcsr_mask: u32,
    ) -> Result<Self, (FpuError, FrameExtentHandle)> {
        if save_mode == SaveMode::None {
            return Err((FpuError::SaveModeNone, backing));
        }
        let Some(ext_bytes) = (backing.frame_count() as usize).checked_mul(4096) else {
            return Err((FpuError::OversizedState, backing));
        };
        let align = save_mode.required_align();
        if byte_size < save_mode.min_state_size() || byte_size > buf.len() || buf.len() < ext_bytes
        {
            return Err((FpuError::BufferTooSmall, backing));
        }
        if byte_size > MAX_SUPPORTED_XSAVE_SIZE {
            return Err((FpuError::OversizedState, backing));
        }
        if !(buf.as_ptr() as usize).is_multiple_of(align) {
            return Err((FpuError::AlignmentError, backing));
        }
        if let Err(err) = init_clean_fpu_buffer(buf, save_mode, mxcsr_mask) {
            return Err((err, backing));
        }
        // Capture `virt_addr` after `init_clean_fpu_buffer` completes so no mutable
        // reborrow invalidates the stored pointer tag under Stacked Borrows / Miri.
        let virt_addr = buf.as_mut_ptr() as usize;
        Ok(Self {
            backing,
            virt_addr,
            byte_size,
            align,
            save_mode,
            xcr0,
        })
    }

    pub const fn as_mut_ptr(&self) -> *mut u8 {
        self.virt_addr as *mut u8
    }

    pub const fn as_ptr(&self) -> *const u8 {
        self.virt_addr as *const u8
    }

    pub const fn byte_size(&self) -> usize {
        self.byte_size
    }

    pub const fn align(&self) -> usize {
        self.align
    }

    pub const fn save_mode(&self) -> SaveMode {
        self.save_mode
    }

    pub const fn xcr0(&self) -> u64 {
        self.xcr0
    }

    pub fn validate(&self, expected_mode: SaveMode) -> Result<(), FpuError> {
        if expected_mode == SaveMode::None || self.save_mode != expected_mode {
            return Err(FpuError::SaveModeNone);
        }
        if self.virt_addr == 0
            || !self
                .virt_addr
                .is_multiple_of(expected_mode.required_align())
        {
            return Err(FpuError::AlignmentError);
        }
        let Some(ext_bytes) = (self.backing.frame_count() as usize).checked_mul(4096) else {
            return Err(FpuError::OversizedState);
        };
        if self.byte_size < expected_mode.min_state_size() || self.byte_size > ext_bytes {
            return Err(FpuError::BufferTooSmall);
        }
        if self.byte_size > MAX_SUPPORTED_XSAVE_SIZE {
            return Err(FpuError::OversizedState);
        }
        Ok(())
    }

    /// Zeroes the full backing frame extent before yielding the move-only `FrameExtentHandle`
    /// for PMM reclamation (only call after the Thread is descheduled and no CPU holds its state).
    pub fn scrub_and_into_extent(self) -> FrameExtentHandle {
        if let Some(len) = (self.backing.frame_count() as usize).checked_mul(4096)
            && self.virt_addr != 0
            && len != 0
        {
            // SAFETY: Caller guarantees exclusive post-deschedule ownership of this extent.
            let slice = unsafe { core::slice::from_raw_parts_mut(self.virt_addr as *mut u8, len) };
            zero_fpu_buffer(slice);
        }
        self.backing
    }

    /// Extracts the backing `FrameExtentHandle` without touching `virt_addr`.
    #[cfg(all(test, target_os = "none"))]
    pub(crate) fn into_extent_for_test(self) -> FrameExtentHandle {
        self.backing
    }
}

/// Validates IF state, class/pointer pairs, and save-mode invariants before any FP/SIMD instruction.
#[allow(clippy::too_many_arguments)]
pub fn validate_switch_args(
    if_disabled: bool,
    ready: bool,
    save_mode: SaveMode,
    in_kernel_fpu: bool,
    prev_class: ExecutionClass,
    prev_ptr: *mut u8,
    next_class: ExecutionClass,
    next_ptr: *const u8,
) -> Result<(), FpuError> {
    if !if_disabled {
        return Err(FpuError::InterruptsEnabled);
    }
    if !ready {
        if matches!(prev_class, ExecutionClass::User) || matches!(next_class, ExecutionClass::User)
        {
            return Err(FpuError::NotReady);
        }
        if !prev_ptr.is_null() || !next_ptr.is_null() {
            return Err(FpuError::InvalidSwitchPlan);
        }
        return Ok(());
    }
    if in_kernel_fpu {
        return Err(FpuError::ReentrantGuard);
    }
    match save_mode {
        SaveMode::None => {
            if matches!(prev_class, ExecutionClass::User)
                || matches!(next_class, ExecutionClass::User)
            {
                return Err(FpuError::SaveModeNone);
            }
            if !prev_ptr.is_null() || !next_ptr.is_null() {
                return Err(FpuError::InvalidSwitchPlan);
            }
            Ok(())
        }
        mode => {
            let align = mode.required_align();
            match prev_class {
                ExecutionClass::User => {
                    if prev_ptr.is_null() || !(prev_ptr as usize).is_multiple_of(align) {
                        return Err(FpuError::InvalidStatePtr);
                    }
                }
                ExecutionClass::KernelOnlyOrIdle => {
                    if !prev_ptr.is_null() {
                        return Err(FpuError::InvalidSwitchPlan);
                    }
                }
            }
            match next_class {
                ExecutionClass::User => {
                    if next_ptr.is_null() || !(next_ptr as usize).is_multiple_of(align) {
                        return Err(FpuError::InvalidStatePtr);
                    }
                }
                ExecutionClass::KernelOnlyOrIdle => {
                    if !next_ptr.is_null() {
                        return Err(FpuError::InvalidSwitchPlan);
                    }
                }
            }
            Ok(())
        }
    }
}

const FPU_STATE_UNINIT: u8 = 0;
const FPU_STATE_PUBLISHING: u8 = 1;
const FPU_STATE_READY: u8 = 2;

/// Concrete atomic per-CPU FP/SIMD readiness state (`WP-13 §7.4`).
///
/// Kept separate from `CpuLocal` so `CpuLocal`'s existing `Copy`/`Clone`/`PartialEq`/`Eq`
/// derives remain untouched while `ready` is a genuine 3-state `AtomicU8`
/// (`0 = Uninit`, `1 = Publishing`, `2 = Ready`) with `Release`/`Acquire`.
#[repr(C, align(16))]
pub struct FpuCpuState {
    pub ready: AtomicU8,
    save_mode: AtomicU8,
    enabled_tier: AtomicU8,
    needs_amd_fpu_ptr_clear: AtomicU8,
    has_avx_ready: AtomicU8,
    has_avx2_ready: AtomicU8,
    /// Strictly CPU-local non-reentrant guard flag (accessed only on owning CPU).
    pub in_kernel_fpu: AtomicU8,
    dispatch_published: AtomicBool,
    xsave_area_size: core::sync::atomic::AtomicU32,
    mxcsr_mask: core::sync::atomic::AtomicU32,
    enabled_xcr0: core::sync::atomic::AtomicU64,
}

impl FpuCpuState {
    pub const fn uninit() -> Self {
        Self {
            ready: AtomicU8::new(FPU_STATE_UNINIT),
            save_mode: AtomicU8::new(SaveMode::None as u8),
            enabled_tier: AtomicU8::new(DispatchTier::Baseline as u8),
            needs_amd_fpu_ptr_clear: AtomicU8::new(0),
            has_avx_ready: AtomicU8::new(0),
            has_avx2_ready: AtomicU8::new(0),
            in_kernel_fpu: AtomicU8::new(0),
            dispatch_published: AtomicBool::new(false),
            xsave_area_size: core::sync::atomic::AtomicU32::new(0),
            mxcsr_mask: core::sync::atomic::AtomicU32::new(0),
            enabled_xcr0: core::sync::atomic::AtomicU64::new(0),
        }
    }

    /// Publishes immutable metadata once (`Uninit -> Publishing -> Ready`).
    /// Concurrent or repeat callers fail without mutating metadata.
    pub fn publish_once(&self, plan: &FpInitPlan, actual_state_size: u32) -> Result<(), FpuError> {
        if self
            .ready
            .compare_exchange(
                FPU_STATE_UNINIT,
                FPU_STATE_PUBLISHING,
                Ordering::Acquire,
                Ordering::Acquire,
            )
            .is_err()
        {
            return Err(FpuError::AlreadyInitialized);
        }
        self.save_mode
            .store(plan.save_mode as u8, Ordering::Relaxed);
        self.enabled_tier
            .store(plan.enabled_tier as u8, Ordering::Relaxed);
        self.needs_amd_fpu_ptr_clear
            .store(u8::from(plan.needs_amd_fpu_ptr_clear), Ordering::Relaxed);
        self.has_avx_ready
            .store(u8::from(plan.has_avx_ready), Ordering::Relaxed);
        self.has_avx2_ready
            .store(u8::from(plan.has_avx2_ready), Ordering::Relaxed);
        self.xsave_area_size
            .store(actual_state_size, Ordering::Relaxed);
        self.mxcsr_mask.store(plan.mxcsr_mask, Ordering::Relaxed);
        self.enabled_xcr0.store(plan.target_xcr0, Ordering::Relaxed);
        // Release store locks in every metadata write (and prior clean-init template init).
        self.ready.store(FPU_STATE_READY, Ordering::Release);
        Ok(())
    }

    /// Acquire-reads readiness and returns immutable metadata snapshot if published.
    pub fn snapshot_if_ready(&self) -> Option<FpuReadySnapshot> {
        if self.ready.load(Ordering::Acquire) != FPU_STATE_READY {
            return None;
        }
        let save_mode = SaveMode::from_u8(self.save_mode.load(Ordering::Relaxed))?;
        let enabled_tier = DispatchTier::from_u8(self.enabled_tier.load(Ordering::Relaxed))?;
        Some(FpuReadySnapshot {
            save_mode,
            enabled_tier,
            needs_amd_fpu_ptr_clear: self.needs_amd_fpu_ptr_clear.load(Ordering::Relaxed) != 0,
            has_avx_ready: self.has_avx_ready.load(Ordering::Relaxed) != 0,
            has_avx2_ready: self.has_avx2_ready.load(Ordering::Relaxed) != 0,
            xsave_area_size: self.xsave_area_size.load(Ordering::Relaxed) as usize,
            mxcsr_mask: self.mxcsr_mask.load(Ordering::Relaxed),
            enabled_xcr0: self.enabled_xcr0.load(Ordering::Relaxed),
        })
    }
}

impl Default for FpuCpuState {
    fn default() -> Self {
        Self::uninit()
    }
}

/// Immutable post-`Acquire` snapshot of [`FpuCpuState`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FpuReadySnapshot {
    pub save_mode: SaveMode,
    pub enabled_tier: DispatchTier,
    pub needs_amd_fpu_ptr_clear: bool,
    pub has_avx_ready: bool,
    pub has_avx2_ready: bool,
    pub xsave_area_size: usize,
    pub mxcsr_mask: u32,
    pub enabled_xcr0: u64,
}

/// Global BSP readiness instance (single-core today; array per CPU in future SMP).
pub static FPU_CPU_STATE: FpuCpuState = FpuCpuState::uninit();

/// Aligned 64-byte clean-init template buffer populated before `FPU_CPU_STATE.ready = FPU_STATE_READY`.
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
#[repr(C, align(64))]
struct AlignedTemplate([u8; MAX_SUPPORTED_XSAVE_SIZE]);

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
static mut CLEAN_INIT_TEMPLATE: AlignedTemplate = AlignedTemplate([0u8; MAX_SUPPORTED_XSAVE_SIZE]);

/// Immutable runtime dispatch table (integer/pointer-only C ABI, soft-float baseline).
#[repr(C)]
pub struct FpuDispatchTable {
    pub tier: DispatchTier,
    pub copy_bytes: fn(&mut [u8], &[u8]),
}

fn baseline_copy_bytes(dst: &mut [u8], src: &[u8]) {
    let n = dst.len().min(src.len());
    dst[..n].copy_from_slice(&src[..n]);
}

pub static BASELINE_DISPATCH_TABLE: FpuDispatchTable = FpuDispatchTable {
    tier: DispatchTier::Baseline,
    copy_bytes: baseline_copy_bytes,
};

pub static ACTIVE_DISPATCH_TABLE: AtomicPtr<FpuDispatchTable> =
    AtomicPtr::new(&BASELINE_DISPATCH_TABLE as *const FpuDispatchTable as *mut FpuDispatchTable);

/// Full dispatch-eligibility predicate (`WP-13 §6.2`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DispatchEligibility {
    pub compiler_isolated: bool,
    pub hw_consistent: bool,
    pub arch_regs_ready: bool,
    pub xcr0_verified: bool,
    pub state_buffer_policy_ready: bool,
    pub tier_policy_met: bool,
}

impl DispatchEligibility {
    pub const fn eligible(self) -> bool {
        self.compiler_isolated
            && self.hw_consistent
            && self.arch_regs_ready
            && self.xcr0_verified
            && self.state_buffer_policy_ready
            && self.tier_policy_met
    }
}

/// Returns the currently published immutable dispatch table (`Ordering::Acquire`).
pub fn active_dispatch_table() -> &'static FpuDispatchTable {
    let ptr = ACTIVE_DISPATCH_TABLE.load(Ordering::Acquire);
    // SAFETY: `ACTIVE_DISPATCH_TABLE` starts at `&BASELINE_DISPATCH_TABLE` and is only
    // ever updated via `publish_dispatch_table` to a valid `'static` immutable table.
    unsafe { &*ptr }
}

/// Publishes an immutable `'static` dispatch table once into `target` after
/// `state` is ready and full eligibility verification passes.
pub fn publish_dispatch_table_to(
    state: &FpuCpuState,
    target: &AtomicPtr<FpuDispatchTable>,
    table: &'static FpuDispatchTable,
    elig: DispatchEligibility,
) -> Result<(), FpuError> {
    let Some(snap) = state.snapshot_if_ready() else {
        return Err(FpuError::NotReady);
    };
    if table.tier != DispatchTier::Baseline {
        if snap.save_mode == SaveMode::None {
            return Err(FpuError::SaveModeNone);
        }
        if !elig.eligible() || table.tier > snap.enabled_tier {
            return Err(FpuError::InvalidDispatch);
        }
    }
    if state
        .dispatch_published
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return Err(FpuError::AlreadyInitialized);
    }
    target.store(
        table as *const FpuDispatchTable as *mut FpuDispatchTable,
        Ordering::Release,
    );
    Ok(())
}

/// Publishes an immutable `'static` dispatch table once into [`ACTIVE_DISPATCH_TABLE`]
/// after `state` is ready and full eligibility verification passes.
pub fn publish_dispatch_table(
    state: &FpuCpuState,
    table: &'static FpuDispatchTable,
    elig: DispatchEligibility,
) -> Result<(), FpuError> {
    publish_dispatch_table_to(state, &ACTIVE_DISPATCH_TABLE, table, elig)
}

/// Central Ring 3 admission gate (`D8`).
/// Returns `Ok(UserAdmissionCaps)` iff `FPU_CPU_STATE.ready == FPU_STATE_READY` and `save_mode != None`.
pub fn check_user_admission_from(state: &FpuCpuState) -> Result<UserAdmissionCaps, FpuError> {
    let Some(snap) = state.snapshot_if_ready() else {
        return Err(FpuError::NotReady);
    };
    if snap.save_mode == SaveMode::None {
        return Err(FpuError::SaveModeNone);
    }
    Ok(UserAdmissionCaps {
        save_mode: snap.save_mode,
        state_size: snap.xsave_area_size,
        state_align: snap.save_mode.required_align(),
        enabled_xcr0: snap.enabled_xcr0,
        mxcsr_mask: snap.mxcsr_mask,
        has_avx_ready: snap.has_avx_ready,
        has_avx2_ready: snap.has_avx2_ready,
        enabled_tier: snap.enabled_tier,
    })
}

/// Central Ring 3 admission gate against the global BSP [`FPU_CPU_STATE`].
pub fn check_user_admission() -> Result<UserAdmissionCaps, FpuError> {
    check_user_admission_from(&FPU_CPU_STATE)
}

/// Returns whether a `KernelFpuGuard` is currently held on this CPU.
pub fn in_kernel_fpu() -> bool {
    FPU_CPU_STATE.in_kernel_fpu.load(Ordering::Relaxed) != 0
}

// ============================================================================
// Pure model helpers (host-testable without ring-0 hardware instructions)
// ============================================================================

/// Pure check verifying whether AMD `FNINIT` restore preparation is required.
/// Never uses `FILD` or any Kernel memory operand (`D9`).
pub const fn requires_amd_fninit_before_restore(
    needs_amd_clear: bool,
    save_mode: SaveMode,
    xcr0: u64,
) -> bool {
    if !needs_amd_clear {
        return false;
    }
    match save_mode {
        SaveMode::None => false,
        SaveMode::Fxsave => true,
        SaveMode::Xsave | SaveMode::Xsaveopt => (xcr0 & XCR0_X87) != 0,
    }
}

/// Validates entry preconditions for [`KernelFpuGuard`].
pub fn validate_kernel_fpu_entry(
    state: &FpuCpuState,
    in_hard_irq: bool,
    in_nmi_or_fatal: bool,
    caller_fpu_ptr: Option<*mut u8>,
) -> Result<FpuReadySnapshot, FpuError> {
    let Some(snap) = state.snapshot_if_ready() else {
        return Err(FpuError::NotReady);
    };
    if snap.save_mode == SaveMode::None {
        return Err(FpuError::SaveModeNone);
    }
    if in_hard_irq || in_nmi_or_fatal {
        return Err(FpuError::InvalidContext);
    }
    if state.in_kernel_fpu.load(Ordering::Relaxed) != 0 {
        return Err(FpuError::ReentrantGuard);
    }
    if let Some(ptr) = caller_fpu_ptr
        && (ptr.is_null() || !(ptr as usize).is_multiple_of(snap.save_mode.required_align()))
    {
        return Err(FpuError::InvalidStatePtr);
    }
    Ok(snap)
}

// ============================================================================
// Narrowly scoped Rust `core::arch::asm!` wrappers (x86_64-unknown-none only)
// ============================================================================

/// Executes `FNINIT` to reset x87 state (including clearing `FIP`/`FDP`/`FOP` without
/// touching any Kernel memory address).
///
/// # Safety
/// - Ring 0, `CR0.EM == 0`, `CR0.TS == 0`, x87 FPU present (`CPUID.01H:EDX.FPU == 1`).
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
#[inline(never)]
pub unsafe fn asm_fninit() {
    // SAFETY: Caller guarantees x87 is present and CR0.EM=0, CR0.TS=0.
    unsafe {
        core::arch::asm!("fninit", options(nostack));
    }
}

/// Loads `MXCSR` from `*val_ptr`.
///
/// # Safety
/// - Ring 0, `CR4.OSFXSR == 1`, `CR0.EM == 0`, `CR0.TS == 0`.
/// - `*val_ptr` must be valid, readable, and contain no reserved bits outside `MXCSR_MASK`.
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
#[inline(never)]
pub unsafe fn asm_ldmxcsr(val_ptr: *const u32) {
    // SAFETY: Caller guarantees CR4.OSFXSR=1, CR0.EM=0, CR0.TS=0, and masked MXCSR value.
    unsafe {
        core::arch::asm!("ldmxcsr [{}]", in(reg) val_ptr, options(nostack));
    }
}

/// Stores `MXCSR` to `*out_ptr`.
///
/// # Safety
/// - Ring 0, `CR4.OSFXSR == 1`, `CR0.EM == 0`, `CR0.TS == 0`.
/// - `*out_ptr` must be valid and writable.
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
#[inline(never)]
pub unsafe fn asm_stmxcsr(out_ptr: *mut u32) {
    // SAFETY: Caller guarantees CR4.OSFXSR=1, CR0.EM=0, CR0.TS=0, and writable output slot.
    unsafe {
        core::arch::asm!("stmxcsr [{}]", in(reg) out_ptr, options(nostack));
    }
}

/// Executes `FXSAVE64 [buf]`.
///
/// # Safety
/// - Ring 0, `CR4.OSFXSR == 1`, `CR0.EM == 0`, `CR0.TS == 0`.
/// - `buf` must be writable, >= 512 bytes, and 16-byte aligned.
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
#[inline(never)]
pub unsafe fn asm_fxsave64(buf: *mut u8) {
    // SAFETY: Caller enforces alignment, size, CR0/CR4 preconditions.
    unsafe {
        core::arch::asm!("fxsave64 [{}]", in(reg) buf, options(nostack));
    }
}

/// Executes `FXRSTOR64 [buf]`.
///
/// # Safety
/// - Ring 0, `CR4.OSFXSR == 1`, `CR0.EM == 0`, `CR0.TS == 0`.
/// - `buf` must be readable, >= 512 bytes, 16-byte aligned, with valid `MXCSR`.
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
#[inline(never)]
pub unsafe fn asm_fxrstor64(buf: *const u8) {
    // SAFETY: Caller enforces alignment, size, valid MXCSR, CR0/CR4 preconditions.
    unsafe {
        core::arch::asm!("fxrstor64 [{}]", in(reg) buf, options(nostack));
    }
}

/// Executes `XSAVE64 [buf]` for component mask `xcr0`.
///
/// # Safety
/// - Ring 0, `CR4.OSXSAVE == 1`, `CR0.TS == 0`, `XCR0` initialized.
/// - `buf` must be writable, sized for enabled `XCR0`, and 64-byte aligned.
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
#[inline(never)]
pub unsafe fn asm_xsave64(buf: *mut u8, xcr0: u64) {
    let lo = xcr0 as u32;
    let hi = (xcr0 >> 32) as u32;
    // SAFETY: Caller enforces 64-byte alignment, size, CR4.OSXSAVE=1, CR0.TS=0.
    unsafe {
        core::arch::asm!(
            "xsave64 [{}]",
            in(reg) buf,
            in("eax") lo,
            in("edx") hi,
            options(nostack),
        );
    }
}

/// Executes `XSAVEOPT64 [buf]` for component mask `xcr0`.
///
/// # Safety
/// - Same as [`asm_xsave64`] plus `CPUID.(0x0D,1):EAX[0] == 1` (`XSAVEOPT`).
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
#[inline(never)]
pub unsafe fn asm_xsaveopt64(buf: *mut u8, xcr0: u64) {
    let lo = xcr0 as u32;
    let hi = (xcr0 >> 32) as u32;
    // SAFETY: Caller enforces XSAVEOPT capability, alignment, size, CR4.OSXSAVE=1, CR0.TS=0.
    unsafe {
        core::arch::asm!(
            "xsaveopt64 [{}]",
            in(reg) buf,
            in("eax") lo,
            in("edx") hi,
            options(nostack),
        );
    }
}

/// Executes `XRSTOR64 [buf]` for component mask `xcr0`.
///
/// # Safety
/// - Ring 0, `CR4.OSXSAVE == 1`, `CR0.TS == 0`, `XCR0` initialized.
/// - `buf` must be readable, 64-byte aligned, standard uncompacted format (`XCOMP_BV == 0`).
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
#[inline(never)]
pub unsafe fn asm_xrstor64(buf: *const u8, xcr0: u64) {
    let lo = xcr0 as u32;
    let hi = (xcr0 >> 32) as u32;
    // SAFETY: Caller enforces alignment, valid uncompacted buffer, CR4.OSXSAVE=1, CR0.TS=0.
    unsafe {
        core::arch::asm!(
            "xrstor64 [{}]",
            in(reg) buf,
            in("eax") lo,
            in("edx") hi,
            options(nostack),
        );
    }
}

/// Executes `XGETBV` for index `ecx` (must be `0` unless `XG1` verified).
///
/// # Safety
/// - Ring 0, `CPUID.01H:ECX.XSAVE == 1`, `CR4.OSXSAVE == 1`, valid `ecx`.
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
#[inline(never)]
pub unsafe fn asm_xgetbv(index: u32) -> u64 {
    let lo: u32;
    let hi: u32;
    // SAFETY: Caller guarantees CR4.OSXSAVE=1 and valid XCR index (`0`).
    unsafe {
        core::arch::asm!(
            "xgetbv",
            in("ecx") index,
            out("eax") lo,
            out("edx") hi,
            options(nostack),
        );
    }
    ((hi as u64) << 32) | (lo as u64)
}

/// Executes `XSETBV` for `XCR0` (`index == 0`).
///
/// Note: Invalid inputs raise `#GP(0)` or `#UD` — NOT a recoverable Rust error.
/// Every detectable precondition MUST be validated before calling this wrapper.
///
/// # Safety
/// - Ring 0 (`CPL == 0`), `IF == 0`, `CR4.OSXSAVE == 1`, `index == 0`.
/// - `value` must have passed [`validate_xcr0_target`] and component bound checks.
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
#[inline(never)]
pub unsafe fn asm_xsetbv(index: u32, value: u64) {
    let lo = value as u32;
    let hi = (value >> 32) as u32;
    // SAFETY: Caller guarantees all XSETBV preconditions were validated prior to invocation.
    unsafe {
        core::arch::asm!(
            "xsetbv",
            in("ecx") index,
            in("eax") lo,
            in("edx") hi,
            options(nostack),
        );
    }
}

/// Reads `MXCSR` safely if and only if `FPU_CPU_STATE` is published with `save_mode != None`
/// (used for bounded `#XM` diagnostics; never triggers `#UD` in baseline/unready state).
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub fn read_mxcsr_if_ready() -> Option<u32> {
    let snap = FPU_CPU_STATE.snapshot_if_ready()?;
    if snap.save_mode == SaveMode::None {
        return None;
    }
    let cr0: u64;
    let cr4: u64;
    // SAFETY: Ring-0 control register reads.
    unsafe {
        core::arch::asm!("mov {}, cr0", out(reg) cr0, options(nomem, nostack, preserves_flags));
        core::arch::asm!("mov {}, cr4", out(reg) cr4, options(nomem, nostack, preserves_flags));
    }
    if (cr0 & (CR0_TS | CR0_EM)) != 0 || (cr4 & CR4_OSFXSR) == 0 {
        return None;
    }
    let mut val = 0u32;
    // SAFETY: Readiness, save_mode != None, and CR4.OSFXSR == 1 are verified above.
    unsafe {
        asm_stmxcsr(&mut val as *mut u32);
    }
    Some(val)
}

/// Single common restore helper used by EVERY restore path:
/// - User Thread restore
/// - Clean-init-template restore (Kernel-only/idle incoming)
/// - `KernelFpuGuard` exit
///
/// Applies address-free AMD `FNINIT` preparation immediately before restore whenever
/// `needs_amd_clear` is set and the restore mask includes x87 (`D9`).
///
/// # Safety
/// - `IF == 0`, `ptr` non-null, aligned for `save_mode`, and valid for `save_mode`/`xcr0`.
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
#[inline(never)]
unsafe fn restore_fpu_state_common(
    save_mode: SaveMode,
    xcr0: u64,
    needs_amd_clear: bool,
    ptr: *const u8,
) {
    if crate::irq::interrupts_enabled() {
        panic!("fpu restore invoked with IF=1");
    }
    if requires_amd_fninit_before_restore(needs_amd_clear, save_mode, xcr0) {
        // SAFETY: Address-free AMD x87 error-pointer clearing before x87-inclusive restore.
        unsafe {
            asm_fninit();
        }
    }
    match save_mode {
        SaveMode::None => {}
        SaveMode::Fxsave => {
            // SAFETY: Caller verified ptr alignment, size, CR4.OSFXSR=1, CR0.TS=0.
            unsafe {
                asm_fxrstor64(ptr);
            }
        }
        SaveMode::Xsave | SaveMode::Xsaveopt => {
            // SAFETY: Caller verified ptr alignment, size, CR4.OSXSAVE=1, CR0.TS=0.
            unsafe {
                asm_xrstor64(ptr, xcr0);
            }
        }
    }
}

/// Saves live FP/SIMD state to `ptr` according to `save_mode`.
///
/// # Safety
/// - `IF == 0`, `ptr` non-null, writable, aligned, and sized for `save_mode`/`xcr0`.
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
#[inline(never)]
unsafe fn save_fpu_state_common(save_mode: SaveMode, xcr0: u64, ptr: *mut u8) {
    if crate::irq::interrupts_enabled() {
        panic!("fpu save invoked with IF=1");
    }
    match save_mode {
        SaveMode::None => {}
        SaveMode::Fxsave => {
            // SAFETY: Caller verified ptr alignment, size, CR4.OSFXSR=1, CR0.TS=0.
            unsafe {
                asm_fxsave64(ptr);
            }
        }
        SaveMode::Xsave => {
            // SAFETY: Caller verified ptr alignment, size, CR4.OSXSAVE=1, CR0.TS=0.
            unsafe {
                asm_xsave64(ptr, xcr0);
            }
        }
        SaveMode::Xsaveopt => {
            // SAFETY: Caller verified XSAVEOPT capability, alignment, size, CR4.OSXSAVE=1, CR0.TS=0.
            unsafe {
                asm_xsaveopt64(ptr, xcr0);
            }
        }
    }
}

/// Single shared eager FP/SIMD context-switch helper invoked exactly once per switch
/// by both User-Thread and Kernel-only switch paths (`D6`, `WP-13 §8`).
///
/// # Safety
/// - Must run with `IF == 0` and all Kernel locks released.
/// - Must run after `CR3` is updated (if needed) and before `ferrum_context_switch`.
/// - Pointers must live in the immutable Kernel higher-half map.
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub unsafe fn switch_fpu_state(
    prev_class: ExecutionClass,
    prev_ptr: *mut u8,
    next_class: ExecutionClass,
    next_ptr: *const u8,
) {
    let if_disabled = !crate::irq::interrupts_enabled();
    let snap_opt = FPU_CPU_STATE.snapshot_if_ready();
    let in_guard = FPU_CPU_STATE.in_kernel_fpu.load(Ordering::Relaxed) != 0;
    let (ready, save_mode, xcr0, needs_amd_clear) = match snap_opt {
        Some(s) => (true, s.save_mode, s.enabled_xcr0, s.needs_amd_fpu_ptr_clear),
        None => (false, SaveMode::None, 0, false),
    };
    if validate_switch_args(
        if_disabled,
        ready,
        save_mode,
        in_guard,
        prev_class,
        prev_ptr,
        next_class,
        next_ptr,
    )
    .is_err()
    {
        panic!("invalid fpu switch_fpu_state invariant");
    }
    if save_mode == SaveMode::None {
        return;
    }
    // 1. Save outgoing User Thread state.
    if prev_class == ExecutionClass::User {
        // SAFETY: `validate_switch_args` verified `prev_ptr` non-null and aligned.
        unsafe {
            save_fpu_state_common(save_mode, xcr0, prev_ptr);
        }
    }
    // 2. Restore incoming User Thread state OR clean-init template via common helper.
    //    NO VZEROUPPER after restore!
    if next_class == ExecutionClass::User {
        // SAFETY: `validate_switch_args` verified `next_ptr` non-null and aligned.
        unsafe {
            restore_fpu_state_common(save_mode, xcr0, needs_amd_clear, next_ptr);
        }
    } else {
        // SAFETY: `CLEAN_INIT_TEMPLATE` is 64-byte aligned and initialized before `ready = FPU_STATE_READY`.
        let tpl = unsafe { core::ptr::addr_of!(CLEAN_INIT_TEMPLATE.0) as *const u8 };
        // SAFETY: `validate_switch_args` verified IF=0 and `tpl` is immutable after init.
        unsafe {
            restore_fpu_state_common(save_mode, xcr0, needs_amd_clear, tpl);
        }
    }
}

/// Hardware-agnostic backend for [`KernelFpuGuardCore`] so the production RAII
/// `begin`/`Drop` ordering and IF/preemption invariants are host-testable.
#[cfg(any(test, all(target_arch = "x86_64", target_os = "none")))]
pub(crate) trait KernelFpuBackend {
    /// Called only while `IF == 0`, `preempt_count >= 1`, and `in_kernel_fpu == 1`.
    unsafe fn save_caller(&mut self, snap: FpuReadySnapshot, dst: *mut u8);
    /// Called only while `IF == 0`, `preempt_count >= 1`, and `in_kernel_fpu == 1`.
    unsafe fn restore_clean(&mut self, snap: FpuReadySnapshot);
    /// Called only while `IF == 0`, `preempt_count >= 1`, and `in_kernel_fpu == 1`.
    unsafe fn restore_caller(&mut self, snap: FpuReadySnapshot, src: *const u8);
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
struct HardwareKernelFpuBackend;

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
impl KernelFpuBackend for HardwareKernelFpuBackend {
    unsafe fn save_caller(&mut self, snap: FpuReadySnapshot, dst: *mut u8) {
        if matches!(snap.save_mode, SaveMode::Xsave | SaveMode::Xsaveopt) {
            // Clear the 64-byte XSAVE header before XSAVE64/XSAVEOPT64 so stale
            // XCOMP_BV, reserved bytes, or out-of-RFBM XSTATE_BV bits from a caller
            // scratch buffer can never trigger #GP(0) on Drop's XRSTOR64.
            // SAFETY: Caller guarantees `dst` is writable and sized >= `snap.xsave_area_size`
            // (>= XSAVE_MIN_SIZE = 576 bytes).
            unsafe {
                core::ptr::write_bytes(dst.add(XSAVE_HEADER_OFFSET), 0, XSAVE_HEADER_SIZE);
            }
        }
        // SAFETY: Alignment, context, IF=0, preemption, and guard ownership enforced by caller.
        unsafe {
            save_fpu_state_common(snap.save_mode, snap.enabled_xcr0, dst);
        }
    }

    unsafe fn restore_clean(&mut self, snap: FpuReadySnapshot) {
        // SAFETY: CLEAN_INIT_TEMPLATE is immutable after init; IF=0 enforced by caller.
        let tpl = unsafe { core::ptr::addr_of!(CLEAN_INIT_TEMPLATE.0) as *const u8 };
        // SAFETY: Caller guarantees IF=0, preemption disabled, and guard ownership.
        unsafe {
            restore_fpu_state_common(
                snap.save_mode,
                snap.enabled_xcr0,
                snap.needs_amd_fpu_ptr_clear,
                tpl,
            );
        }
    }

    unsafe fn restore_caller(&mut self, snap: FpuReadySnapshot, src: *const u8) {
        // SAFETY: Caller state pointer validated on begin; IF=0 enforced by caller.
        unsafe {
            restore_fpu_state_common(
                snap.save_mode,
                snap.enabled_xcr0,
                snap.needs_amd_fpu_ptr_clear,
                src,
            );
        }
    }
}

#[cfg(any(test, all(target_arch = "x86_64", target_os = "none")))]
pub(crate) struct KernelFpuGuardCore<'a, B: KernelFpuBackend> {
    state: &'a FpuCpuState,
    snap: FpuReadySnapshot,
    caller_fpu_ptr: Option<*mut u8>,
    backend: B,
    _not_send_sync: PhantomData<*mut ()>,
}

#[cfg(any(test, all(target_arch = "x86_64", target_os = "none")))]
impl<'a, B: KernelFpuBackend> KernelFpuGuardCore<'a, B> {
    pub(crate) fn begin(
        state: &'a FpuCpuState,
        caller_fpu_ptr: Option<*mut u8>,
        mut backend: B,
    ) -> Result<Self, FpuError> {
        // Validate execution context, readiness, save mode, reentrancy, and pointer
        // BEFORE mutating `preempt_count` or `IF`.
        let (in_irq, in_nmi_fatal) =
            sync::with_cpu_sync(|c| (c.in_hard_irq(), c.in_nmi_or_fatal()));
        let snap = validate_kernel_fpu_entry(state, in_irq, in_nmi_fatal, caller_fpu_ptr)?;
        sync::preempt_disable().map_err(|_| FpuError::InvalidContext)?;
        // Disable maskable interrupts independently of preemption for the bounded
        // architectural FP/SIMD save/restore critical section.
        let caller_if_enabled = sync::save_and_disable_local_if();
        if state
            .in_kernel_fpu
            .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            let _ = sync::preempt_enable();
            sync::restore_local_if(caller_if_enabled);
            return Err(FpuError::ReentrantGuard);
        }
        if let Some(ptr) = caller_fpu_ptr {
            // SAFETY: Alignment, context, IF=0, preemption, and guard ownership verified above.
            unsafe {
                backend.save_caller(snap, ptr);
            }
        }
        // Establish clean architectural state for the Kernel FP region.
        // SAFETY: IF=0, preemption disabled, and guard ownership held.
        unsafe {
            backend.restore_clean(snap);
        }
        sync::restore_local_if(caller_if_enabled);
        Ok(Self {
            state,
            snap,
            caller_fpu_ptr,
            backend,
            _not_send_sync: PhantomData,
        })
    }
}

#[cfg(any(test, all(target_arch = "x86_64", target_os = "none")))]
impl<B: KernelFpuBackend> Drop for KernelFpuGuardCore<'_, B> {
    fn drop(&mut self) {
        // Preserve caller's current IF state while satisfying the common restore helper's
        // IF=0 contract. Keep the guard published until architectural state is restored.
        let caller_if_enabled = sync::save_and_disable_local_if();
        match self.caller_fpu_ptr {
            Some(p) => {
                // SAFETY: Restores caller state with IF=0; NO VZEROUPPER after restore.
                unsafe {
                    self.backend.restore_caller(self.snap, p as *const u8);
                }
            }
            None => {
                // SAFETY: Restores clean-init template with IF=0; NO VZEROUPPER after restore.
                unsafe {
                    self.backend.restore_clean(self.snap);
                }
            }
        }
        self.state.in_kernel_fpu.store(0, Ordering::Release);
        let _ = sync::preempt_enable();
        sync::restore_local_if(caller_if_enabled);
    }
}

/// Scoped, non-reentrant, preemption-disabled Kernel FP/SIMD ownership guard (`WP-13 §8.3`).
/// Maskable interrupts are disabled only while saving/restoring architectural state;
/// the caller's prior IF state is restored for the guarded computation.
pub struct KernelFpuGuard {
    #[cfg(all(target_arch = "x86_64", target_os = "none"))]
    _core: KernelFpuGuardCore<'static, HardwareKernelFpuBackend>,
    #[cfg(not(all(target_arch = "x86_64", target_os = "none")))]
    _not_send_sync: PhantomData<*mut ()>,
}

impl KernelFpuGuard {
    /// Enters a scoped Kernel FP/SIMD region on the current CPU.
    ///
    /// When `caller_fpu_ptr` is `Some(ptr)`, `ptr` must be writable, aligned for the
    /// active `SaveMode`, and sized `>= state_size`. Under `XSAVE`/`XSAVEOPT`, the
    /// 64-byte header at `ptr + 512` is zeroed before saving.
    #[cfg(all(target_arch = "x86_64", target_os = "none"))]
    pub fn begin(caller_fpu_ptr: Option<*mut u8>) -> Result<Self, FpuError> {
        let core =
            KernelFpuGuardCore::begin(&FPU_CPU_STATE, caller_fpu_ptr, HardwareKernelFpuBackend)?;
        Ok(Self { _core: core })
    }
}

/// Probes the running x86_64 CPU, executes the exact WP-13 §7.1 initialization order,
/// verifies all control-register / `XCR0` / `CPUID` readbacks, initializes the static
/// clean-init template, and publishes `FPU_CPU_STATE.ready = FPU_STATE_READY` exactly once (`Release`).
///
/// Must run with `IF == 0` AFTER `install_wp10_cpu_local`.
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub fn init_bsp_fpu() -> Result<FpuReadySnapshot, FpuError> {
    if FPU_CPU_STATE.ready.load(Ordering::Acquire) != 0 {
        return Err(FpuError::AlreadyInitialized);
    }

    let rflags: u64;
    let cr0_initial: u64;
    let cr4_initial: u64;
    // SAFETY: Privileged ring-0 read-only register inspection (`pushfq` touches stack).
    unsafe {
        core::arch::asm!("pushfq; pop {}", out(reg) rflags, options(preserves_flags));
        core::arch::asm!("mov {}, cr0", out(reg) cr0_initial, options(nomem, nostack, preserves_flags));
        core::arch::asm!("mov {}, cr4", out(reg) cr4_initial, options(nomem, nostack, preserves_flags));
    }
    if (rflags & (1 << 9)) != 0 {
        return Err(FpuError::InterruptsEnabled);
    }

    let snap = read_hardware_fp_snapshot(cr0_initial, cr4_initial);
    let caps = parse_fp_hardware_caps(&snap);

    // Step 5: Configure CR0 baseline (MP=1, EM=0, NE=1, TS=1 initially while probing).
    let cr0_probe = (cr0_initial | CR0_MP | CR0_NE | CR0_TS) & !CR0_EM;
    write_cr0_and_verify(cr0_probe, CR0_MP | CR0_EM | CR0_NE | CR0_TS)?;

    // If hardware lacks consistent FPU/FXSR/SSE/SSE2, clear any firmware-inherited
    // CR4 FP/SIMD bits, verify CR0.TS=1, and remain in SaveMode::None.
    if !caps.hw_sse_consistent {
        if let Some((target, mask)) = cr4_cleanup_for_mode(cr4_initial, SaveMode::None) {
            write_cr4_and_verify(target, mask)?;
        }
        let cr0_none: u64;
        // SAFETY: Ring-0 control register readback before SaveMode::None publication.
        unsafe {
            core::arch::asm!("mov {}, cr0", out(reg) cr0_none, options(nomem, nostack, preserves_flags));
        }
        if (cr0_none & CR0_TS) == 0 || (cr0_none & CR0_EM) != 0 {
            return Err(FpuError::CrReadbackFailed);
        }
        let plan = plan_fp_init(&caps, 0, MAX_SUPPORTED_XSAVE_SIZE);
        FPU_CPU_STATE.publish_once(&plan, 0)?;
        return FPU_CPU_STATE.snapshot_if_ready().ok_or(FpuError::NotReady);
    }

    // Step 6: Enable CR4.OSFXSR and CR4.OSXMMEXCPT with readback verification.
    let cr4_sse = cr4_initial | CR4_OSFXSR | CR4_OSXMMEXCPT;
    let cr4_after_sse = match write_cr4_and_verify(cr4_sse, CR4_OSFXSR | CR4_OSXMMEXCPT) {
        Ok(v) => v,
        Err(_) => {
            let cr4_now: u64;
            let cr0_now: u64;
            // SAFETY: Ring-0 control register readback before SaveMode::None fallback.
            unsafe {
                core::arch::asm!("mov {}, cr4", out(reg) cr4_now, options(nomem, nostack, preserves_flags));
                core::arch::asm!("mov {}, cr0", out(reg) cr0_now, options(nomem, nostack, preserves_flags));
            }
            if let Some((target, mask)) = cr4_cleanup_for_mode(cr4_now, SaveMode::None) {
                write_cr4_and_verify(target, mask)?;
            }
            if (cr0_now & CR0_TS) == 0 || (cr0_now & CR0_EM) != 0 {
                return Err(FpuError::CrReadbackFailed);
            }
            let none_plan = FpInitPlan {
                save_mode: SaveMode::None,
                target_xcr0: 0,
                expected_xsave_size: 0,
                has_avx_ready: false,
                has_avx2_ready: false,
                enabled_tier: DispatchTier::Baseline,
                cr0_ts_final: true,
                mxcsr_mask: 0,
                mxcsr_default: 0,
                needs_amd_fpu_ptr_clear: caps.needs_amd_fpu_ptr_clear,
            };
            FPU_CPU_STATE.publish_once(&none_plan, 0)?;
            return FPU_CPU_STATE.snapshot_if_ready().ok_or(FpuError::NotReady);
        }
    };

    // Temporarily clear CR0.TS=0 to run FXSAVE64/LDMXCSR/FNINIT (verified readback).
    let cr0_active = (cr0_probe & !CR0_TS) | CR0_MP | CR0_NE;
    write_cr0_and_verify(cr0_active, CR0_MP | CR0_EM | CR0_NE | CR0_TS)?;

    // Step 7: Discover MXCSR_MASK via FXSAVE64 into a 16-byte aligned scratch buffer.
    #[repr(C, align(16))]
    struct Scratch([u8; FXSAVE_AREA_SIZE]);
    let mut scratch = Scratch([0u8; FXSAVE_AREA_SIZE]);
    // SAFETY: CR4.OSFXSR=1, CR0.EM=0, CR0.TS=0 verified above; scratch is 512 B, 16 B aligned.
    unsafe {
        asm_fxsave64(scratch.0.as_mut_ptr());
    }
    let raw_mxcsr_mask = u32::from_le_bytes([
        scratch.0[FXSAVE_OFF_MXCSR_MASK],
        scratch.0[FXSAVE_OFF_MXCSR_MASK + 1],
        scratch.0[FXSAVE_OFF_MXCSR_MASK + 2],
        scratch.0[FXSAVE_OFF_MXCSR_MASK + 3],
    ]);
    let plan = plan_fp_init(&caps, raw_mxcsr_mask, MAX_SUPPORTED_XSAVE_SIZE);

    // Load masked MXCSR default.
    let mxcsr_default = plan.mxcsr_default;
    // SAFETY: `mxcsr_default` is masked against `mxcsr_mask` (fallback 0xFFBF).
    unsafe {
        asm_ldmxcsr(&mxcsr_default as *const u32);
    }

    // Step 8: Initialize x87 state when hardware reports FPU.
    if caps.has_fpu {
        // SAFETY: CPUID.01H:EDX.FPU == 1, CR0.EM=0, CR0.TS=0.
        unsafe {
            asm_fninit();
        }
    }

    // Steps 9-14: XSAVE/AVX path — strictly pre-validate BEFORE calling XSETBV.
    let mut final_save_mode = SaveMode::Fxsave;
    let mut final_xcr0 = 0u64;
    let mut final_size = FXSAVE_AREA_SIZE;
    let mut final_avx = false;
    let mut final_avx2 = false;
    let mut final_tier = if caps.has_sse3 && caps.has_ssse3 && caps.has_sse41 && caps.has_sse42 {
        DispatchTier::Sse42
    } else {
        DispatchTier::Sse2
    };

    if matches!(plan.save_mode, SaveMode::Xsave | SaveMode::Xsaveopt) {
        // Step 10: Enable CR4.OSXSAVE and confirm both CR4 readback and CPUID.01H:ECX.OSXSAVE.
        let cr4_osx = cr4_after_sse | CR4_OSXSAVE;
        if write_cr4_and_verify(cr4_osx, CR4_OSXSAVE).is_ok()
            && (core::arch::x86_64::__cpuid(1).ecx & LEAF1_ECX_OSXSAVE) != 0
        {
            // Step 11: Re-confirm XCR0 target & component bounds strictly BEFORE XSETBV.
            if validate_xcr0_target(plan.target_xcr0, caps.xcr0_supported).is_ok()
                && validate_xsave_avx_bounds(&caps, MAX_SUPPORTED_XSAVE_SIZE).is_ok()
            {
                // Step 12: Execute XSETBV(0, target_xcr0). Unexpected #GP/#UD is FatalKernel.
                // SAFETY: CPL=0, IF=0, CR4.OSXSAVE=1 verified, all XCR0/bounds checks passed.
                unsafe {
                    asm_xsetbv(0, plan.target_xcr0);
                }
                // Step 13: Verify XGETBV(0) readback. Non-faulting mismatch fails closed (no 2nd XSETBV).
                // SAFETY: CR4.OSXSAVE=1 verified above and index == 0.
                let actual_xcr0 = unsafe { asm_xgetbv(0) };
                if actual_xcr0 != plan.target_xcr0 {
                    return Err(FpuError::XgetbvMismatch);
                }
                // Step 14: Post-enable CPUID.(0x0D, 0):EBX size/component verification.
                let post_d0 = core::arch::x86_64::__cpuid_count(0x0D, 0);
                let post_d2 = core::arch::x86_64::__cpuid_count(0x0D, 2);
                let post_comp = Some(XsaveComponent {
                    index: 2,
                    size: post_d2.eax,
                    offset: post_d2.ebx,
                    ecx: post_d2.ecx,
                });
                let verified_size = validate_post_xsetbv_size(
                    post_d0.ebx,
                    post_d0.ecx,
                    post_comp,
                    MAX_SUPPORTED_XSAVE_SIZE,
                )?;
                final_save_mode = plan.save_mode;
                final_xcr0 = actual_xcr0;
                final_size = verified_size;
                final_avx = plan.has_avx_ready;
                final_avx2 = plan.has_avx2_ready;
                final_tier = plan.enabled_tier;
            } else {
                // Pre-XSETBV rejection: clear CR4.OSXSAVE (verify 0) and fall back to FXSAVE.
                write_cr4_and_verify(cr4_after_sse & !CR4_OSXSAVE, CR4_OSXSAVE)?;
            }
        } else {
            write_cr4_and_verify(cr4_after_sse & !CR4_OSXSAVE, CR4_OSXSAVE)?;
        }
    }

    if final_save_mode == SaveMode::Fxsave {
        let cr4_fx: u64;
        // SAFETY: Ring-0 control register readback ensuring firmware-inherited
        // CR4.OSXSAVE is never left enabled under FXSAVE/FXRSTOR.
        unsafe {
            core::arch::asm!("mov {}, cr4", out(reg) cr4_fx, options(nomem, nostack, preserves_flags));
        }
        if let Some((target, mask)) = cr4_cleanup_for_mode(cr4_fx, SaveMode::Fxsave) {
            write_cr4_and_verify(target, mask)?;
        }
    }

    // Step 4/15: Populate static 64-byte aligned clean-init template before publication.
    // SAFETY: Single-core init before `FPU_CPU_STATE.ready` transitions 0 -> 1.
    unsafe {
        let tpl = &mut *core::ptr::addr_of_mut!(CLEAN_INIT_TEMPLATE.0);
        init_clean_fpu_buffer(tpl, final_save_mode, plan.mxcsr_mask)?;
    }

    // Step 16: Verify final CR0.TS == 0 for active save mode.
    let cr0_final: u64;
    // SAFETY: Ring-0 control register read.
    unsafe {
        core::arch::asm!("mov {}, cr0", out(reg) cr0_final, options(nomem, nostack, preserves_flags));
    }
    if (cr0_final & CR0_TS) != 0 || (cr0_final & CR0_EM) != 0 {
        return Err(FpuError::CrReadbackFailed);
    }

    // Steps 17-18: Publish immutable metadata record once via Release store.
    let final_plan = FpInitPlan {
        save_mode: final_save_mode,
        target_xcr0: final_xcr0,
        expected_xsave_size: final_size,
        has_avx_ready: final_avx,
        has_avx2_ready: final_avx2,
        enabled_tier: final_tier,
        cr0_ts_final: false,
        mxcsr_mask: plan.mxcsr_mask,
        mxcsr_default: plan.mxcsr_default,
        needs_amd_fpu_ptr_clear: caps.needs_amd_fpu_ptr_clear,
    };
    FPU_CPU_STATE.publish_once(&final_plan, final_size as u32)?;
    FPU_CPU_STATE.snapshot_if_ready().ok_or(FpuError::NotReady)
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
fn write_cr0_and_verify(target: u64, verify_mask: u64) -> Result<u64, FpuError> {
    let rb: u64;
    // SAFETY: Ring-0 CR0 configuration with immediate readback verification.
    unsafe {
        core::arch::asm!("mov cr0, {}", in(reg) target, options(nomem, nostack, preserves_flags));
        core::arch::asm!("mov {}, cr0", out(reg) rb, options(nomem, nostack, preserves_flags));
    }
    if (rb & verify_mask) != (target & verify_mask) {
        return Err(FpuError::CrReadbackFailed);
    }
    Ok(rb)
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
fn write_cr4_and_verify(target: u64, verify_mask: u64) -> Result<u64, FpuError> {
    let rb: u64;
    // SAFETY: Ring-0 CR4 configuration with immediate readback verification.
    unsafe {
        core::arch::asm!("mov cr4, {}", in(reg) target, options(nomem, nostack, preserves_flags));
        core::arch::asm!("mov {}, cr4", out(reg) rb, options(nomem, nostack, preserves_flags));
    }
    if (rb & verify_mask) != (target & verify_mask) {
        return Err(FpuError::CrReadbackFailed);
    }
    Ok(rb)
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
fn read_hardware_fp_snapshot(cr0: u64, cr4: u64) -> FpCpuSnapshot {
    let l0 = core::arch::x86_64::__cpuid(0);
    let e0 = core::arch::x86_64::__cpuid(0x8000_0000);
    let mut vendor = [0u8; 12];
    vendor[0..4].copy_from_slice(&l0.ebx.to_le_bytes());
    vendor[4..8].copy_from_slice(&l0.edx.to_le_bytes());
    vendor[8..12].copy_from_slice(&l0.ecx.to_le_bytes());

    let (leaf1_edx, leaf1_ecx) = if l0.eax >= 1 {
        let l1 = core::arch::x86_64::__cpuid(1);
        (l1.edx, l1.ecx)
    } else {
        (0, 0)
    };
    let leaf7_ebx = if l0.eax >= 7 {
        core::arch::x86_64::__cpuid_count(7, 0).ebx
    } else {
        0
    };
    let has_xsave = (leaf1_ecx & LEAF1_ECX_XSAVE) != 0;
    let (leafd0_eax, leafd0_ebx, leafd0_ecx, leafd0_edx, leafd1_eax, avx_component) =
        if l0.eax >= 0x0D && has_xsave {
            let d0 = core::arch::x86_64::__cpuid_count(0x0D, 0);
            let d1 = core::arch::x86_64::__cpuid_count(0x0D, 1);
            let d2 = core::arch::x86_64::__cpuid_count(0x0D, 2);
            (
                d0.eax,
                d0.ebx,
                d0.ecx,
                d0.edx,
                d1.eax,
                Some(XsaveComponent {
                    index: 2,
                    size: d2.eax,
                    offset: d2.ebx,
                    ecx: d2.ecx,
                }),
            )
        } else {
            (0, 0, 0, 0, 0, None)
        };
    let ext8_ebx = if e0.eax >= 0x8000_0008 {
        core::arch::x86_64::__cpuid(0x8000_0008).ebx
    } else {
        0
    };

    FpCpuSnapshot {
        max_basic_leaf: l0.eax,
        max_ext_leaf: e0.eax,
        vendor,
        leaf1_edx,
        leaf1_ecx,
        leaf7_ebx,
        leafd0_eax,
        leafd0_ebx,
        leafd0_ecx,
        leafd0_edx,
        leafd1_eax,
        avx_component,
        ext8_ebx,
        cr0,
        cr4,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn haswell_snap() -> FpCpuSnapshot {
        FpCpuSnapshot {
            max_basic_leaf: 0x0D,
            max_ext_leaf: 0x8000_0008,
            vendor: *b"GenuineIntel",
            leaf1_edx: LEAF1_EDX_FPU
                | LEAF1_EDX_MMX
                | LEAF1_EDX_FXSR
                | LEAF1_EDX_SSE
                | LEAF1_EDX_SSE2,
            leaf1_ecx: LEAF1_ECX_SSE3
                | LEAF1_ECX_SSSE3
                | LEAF1_ECX_SSE4_1
                | LEAF1_ECX_SSE4_2
                | LEAF1_ECX_XSAVE
                | LEAF1_ECX_AVX,
            leaf7_ebx: LEAF7_EBX_AVX2,
            leafd0_eax: (XCR0_X87 | XCR0_SSE | XCR0_AVX) as u32,
            leafd0_ebx: 576,
            leafd0_ecx: 832,
            leafd0_edx: 0,
            leafd1_eax: LEAFD1_EAX_XSAVEOPT,
            avx_component: Some(XsaveComponent {
                index: 2,
                size: 256,
                offset: 576,
                ecx: 0,
            }),
            ext8_ebx: 0,
            cr0: 0,
            cr4: 0,
        }
    }

    #[test]
    fn th01_capability_consistency_and_avx2_without_sse42() {
        // AVX + AVX2 WITHOUT SSE4.2: architectural readiness must stay true.
        let mut s = haswell_snap();
        s.leaf1_ecx &= !LEAF1_ECX_SSE4_2;
        let caps = parse_fp_hardware_caps(&s);
        assert!(caps.hw_avx_consistent);
        assert!(caps.hw_avx2_consistent);
        let plan = plan_fp_init(&caps, 0, MAX_SUPPORTED_XSAVE_SIZE);
        assert_eq!(plan.save_mode, SaveMode::Xsaveopt);
        assert!(plan.has_avx_ready);
        assert!(plan.has_avx2_ready);
        // Ferrum linear dispatch-tier policy keeps enabled_tier at Sse2 without SSE4.2.
        assert_eq!(plan.enabled_tier, DispatchTier::Sse2);

        // Missing FXSR -> SaveMode::None, CR0.TS=1.
        let mut no_fxsr = haswell_snap();
        no_fxsr.leaf1_edx &= !LEAF1_EDX_FXSR;
        let p_none = plan_fp_init(
            &parse_fp_hardware_caps(&no_fxsr),
            0,
            MAX_SUPPORTED_XSAVE_SIZE,
        );
        assert_eq!(p_none.save_mode, SaveMode::None);
        assert_eq!(p_none.enabled_tier, DispatchTier::Baseline);
        assert!(p_none.cr0_ts_final);

        // Missing x87 FPU -> SaveMode::None, CR0.TS=1 (never schedules FNINIT or XCR0_X87).
        let mut no_fpu = haswell_snap();
        no_fpu.leaf1_edx &= !LEAF1_EDX_FPU;
        let p_no_fpu = plan_fp_init(
            &parse_fp_hardware_caps(&no_fpu),
            0,
            MAX_SUPPORTED_XSAVE_SIZE,
        );
        assert_eq!(p_no_fpu.save_mode, SaveMode::None);
        assert_eq!(p_no_fpu.enabled_tier, DispatchTier::Baseline);
        assert!(p_no_fpu.cr0_ts_final);

        // AVX without XSAVE -> falls back cleanly to FXSAVE/Sse42.
        let mut no_xsave = haswell_snap();
        no_xsave.leaf1_ecx &= !LEAF1_ECX_XSAVE;
        let p_fx = plan_fp_init(
            &parse_fp_hardware_caps(&no_xsave),
            0,
            MAX_SUPPORTED_XSAVE_SIZE,
        );
        assert_eq!(p_fx.save_mode, SaveMode::Fxsave);
        assert_eq!(p_fx.enabled_tier, DispatchTier::Sse42);
        assert!(!p_fx.has_avx_ready);
    }

    #[test]
    fn th01c_cr4_cleanup_on_fxsave_and_none_fallback() {
        let fw_all = CR4_OSXSAVE | CR4_OSFXSR | CR4_OSXMMEXCPT | (1 << 5);
        assert_eq!(
            cr4_cleanup_for_mode(fw_all, SaveMode::None),
            Some((1 << 5, CR4_OSXSAVE | CR4_OSFXSR | CR4_OSXMMEXCPT))
        );
        assert_eq!(
            cr4_cleanup_for_mode(fw_all, SaveMode::Fxsave),
            Some((CR4_OSFXSR | CR4_OSXMMEXCPT | (1 << 5), CR4_OSXSAVE,))
        );
        assert_eq!(
            cr4_cleanup_for_mode(CR4_OSFXSR | CR4_OSXMMEXCPT, SaveMode::Fxsave),
            None
        );
        assert_eq!(cr4_cleanup_for_mode(fw_all, SaveMode::Xsave), None);
        assert_eq!(cr4_cleanup_for_mode(fw_all, SaveMode::Xsaveopt), None);
    }

    #[test]
    fn th01b_amd_cpuid_field_separation() {
        // Intel with leaf 07H bits 6 and 13 cleared/set: never sets AMD clear flag.
        let mut intel = haswell_snap();
        intel.leaf7_ebx = LEAF7_EBX_FDP_EXCPTN_ONLY | LEAF7_EBX_ZERO_FCS_FDS;
        let ic = parse_fp_hardware_caps(&intel);
        assert!(!ic.is_amd);
        assert!(ic.fdp_excptn_only);
        assert!(ic.zero_fcs_fds);
        assert!(!ic.needs_amd_fpu_ptr_clear);

        // AMD lacking XSaveErPtr (even with EBX[6] and EBX[13] set!): must clear!
        let mut amd_vuln = haswell_snap();
        amd_vuln.vendor = *b"AuthenticAMD";
        amd_vuln.leaf7_ebx = LEAF7_EBX_FDP_EXCPTN_ONLY | LEAF7_EBX_ZERO_FCS_FDS;
        amd_vuln.ext8_ebx = 0;
        let av = parse_fp_hardware_caps(&amd_vuln);
        assert!(av.is_amd);
        assert!(!av.amd_xsaveerptr);
        assert!(av.needs_amd_fpu_ptr_clear);

        // AMD with XSaveErPtr == 1: mitigation not required.
        let mut amd_ok = amd_vuln;
        amd_ok.ext8_ebx = EXT8_EBX_XSAVEERPTR;
        let ao = parse_fp_hardware_caps(&amd_ok);
        assert!(ao.amd_xsaveerptr);
        assert!(!ao.needs_amd_fpu_ptr_clear);

        // AMD missing extended leaf 0x8000_0008: conservative fail-closed clear!
        let mut amd_short = amd_ok;
        amd_short.max_ext_leaf = 0x8000_0001;
        assert!(parse_fp_hardware_caps(&amd_short).needs_amd_fpu_ptr_clear);
    }

    #[test]
    fn th02_cpuid_leaf_bounds() {
        let mut s = haswell_snap();
        s.max_basic_leaf = 1;
        let caps = parse_fp_hardware_caps(&s);
        assert!(!caps.has_avx2);
        assert_eq!(caps.xcr0_supported, 0);
        assert_eq!(caps.xsave_size_max_all, 0);
        assert!(caps.avx_component.is_none());
    }

    #[test]
    fn th03_xsave_size_and_component_bounds_before_xsetbv() {
        let mut s = haswell_snap();
        s.leafd0_ebx = 511;
        assert_eq!(
            validate_xsave_avx_bounds(&parse_fp_hardware_caps(&s), MAX_SUPPORTED_XSAVE_SIZE),
            Err(FpuError::CpuidInconsistent)
        );

        let mut s2 = haswell_snap();
        s2.leafd0_ecx = 4097;
        s2.avx_component = Some(XsaveComponent {
            index: 2,
            size: 3521,
            offset: 576,
            ecx: 0,
        });
        assert_eq!(
            validate_xsave_avx_bounds(&parse_fp_hardware_caps(&s2), MAX_SUPPORTED_XSAVE_SIZE),
            Err(FpuError::OversizedState)
        );
        // Oversized pre-XSETBV falls back cleanly to FXSAVE plan.
        let p = plan_fp_init(&parse_fp_hardware_caps(&s2), 0, MAX_SUPPORTED_XSAVE_SIZE);
        assert_eq!(p.save_mode, SaveMode::Fxsave);
        assert!(!p.has_avx_ready);

        // Overflowing component offset + size rejected.
        let mut s3 = haswell_snap();
        s3.avx_component = Some(XsaveComponent {
            index: 2,
            size: u32::MAX,
            offset: 600,
            ecx: 0,
        });
        assert_eq!(
            validate_xsave_avx_bounds(&parse_fp_hardware_caps(&s3), MAX_SUPPORTED_XSAVE_SIZE),
            Err(FpuError::OversizedState)
        );

        // Supervisor component rejected.
        let mut s4 = haswell_snap();
        s4.avx_component = Some(XsaveComponent {
            index: 2,
            size: 256,
            offset: 576,
            ecx: 1,
        });
        assert_eq!(
            validate_xsave_avx_bounds(&parse_fp_hardware_caps(&s4), MAX_SUPPORTED_XSAVE_SIZE),
            Err(FpuError::CpuidInconsistent)
        );

        // Post-XSETBV size/component/alignment invariants.
        let ok_comp = Some(XsaveComponent {
            index: 2,
            size: 256,
            offset: 576,
            ecx: 0,
        });
        assert_eq!(
            validate_post_xsetbv_size(832, 832, ok_comp, MAX_SUPPORTED_XSAVE_SIZE),
            Ok(832)
        );
        assert_eq!(
            validate_post_xsetbv_size(832, 576, ok_comp, MAX_SUPPORTED_XSAVE_SIZE),
            Err(FpuError::CpuidInconsistent)
        );
        assert_eq!(
            validate_post_xsetbv_size(836, 1024, ok_comp, MAX_SUPPORTED_XSAVE_SIZE),
            Err(FpuError::CpuidInconsistent)
        );
        assert_eq!(
            validate_post_xsetbv_size(
                832,
                832,
                Some(XsaveComponent {
                    index: 2,
                    size: 256,
                    offset: 576,
                    ecx: 1,
                }),
                MAX_SUPPORTED_XSAVE_SIZE
            ),
            Err(FpuError::CpuidInconsistent)
        );
        assert_eq!(
            validate_post_xsetbv_size(
                832,
                832,
                Some(XsaveComponent {
                    index: 2,
                    size: 0,
                    offset: 576,
                    ecx: 0,
                }),
                MAX_SUPPORTED_XSAVE_SIZE
            ),
            Err(FpuError::CpuidInconsistent)
        );
    }

    #[test]
    fn th04_invalid_xcr0_combinations() {
        let sup = XCR0_X87 | XCR0_SSE | XCR0_AVX | XCR0_AVX512_MASK;
        assert_eq!(validate_xcr0_target(0, sup), Err(FpuError::InvalidXcr0));
        assert_eq!(
            validate_xcr0_target(XCR0_X87, sup),
            Err(FpuError::InvalidXcr0)
        );
        assert_eq!(
            validate_xcr0_target(XCR0_X87 | XCR0_AVX, sup),
            Err(FpuError::InvalidXcr0)
        );
        assert_eq!(
            validate_xcr0_target(XCR0_X87 | XCR0_SSE | (1 << 5), sup),
            Err(FpuError::InvalidXcr0)
        );
        assert_eq!(
            validate_xcr0_target(XCR0_X87 | XCR0_SSE | (1 << 9), sup),
            Err(FpuError::InvalidXcr0)
        );
        assert_eq!(
            validate_xcr0_target(XCR0_X87 | XCR0_SSE | XCR0_AVX, XCR0_X87 | XCR0_SSE),
            Err(FpuError::InvalidXcr0)
        );
        assert_eq!(
            validate_xcr0_target(XCR0_X87 | XCR0_SSE | XCR0_AVX, sup),
            Ok(())
        );
    }

    #[test]
    fn th06_clean_init_and_zero_on_free() {
        #[repr(C, align(64))]
        struct Buf([u8; XSAVE_MIN_SIZE]);
        let mut buf = Buf([0xAA; XSAVE_MIN_SIZE]);
        init_clean_fpu_buffer(&mut buf.0, SaveMode::Xsaveopt, 0).unwrap();
        assert_eq!(
            u16::from_le_bytes([buf.0[FXSAVE_OFF_FCW], buf.0[FXSAVE_OFF_FCW + 1]]),
            DEFAULT_X87_FCW
        );
        assert_eq!(buf.0[FXSAVE_OFF_FTW], 0x00);
        assert_eq!(
            u32::from_le_bytes(
                buf.0[FXSAVE_OFF_MXCSR..FXSAVE_OFF_MXCSR + 4]
                    .try_into()
                    .unwrap()
            ),
            DEFAULT_MXCSR & LEGACY_MXCSR_MASK
        );
        assert_eq!(
            u32::from_le_bytes(
                buf.0[FXSAVE_OFF_MXCSR_MASK..FXSAVE_OFF_MXCSR_MASK + 4]
                    .try_into()
                    .unwrap()
            ),
            LEGACY_MXCSR_MASK
        );
        assert_eq!(
            u64::from_le_bytes(
                buf.0[XSAVE_OFF_XSTATE_BV..XSAVE_OFF_XSTATE_BV + 8]
                    .try_into()
                    .unwrap()
            ),
            0
        );
        assert_eq!(
            u64::from_le_bytes(
                buf.0[XSAVE_OFF_XCOMP_BV..XSAVE_OFF_XCOMP_BV + 8]
                    .try_into()
                    .unwrap()
            ),
            0
        );
        zero_fpu_buffer(&mut buf.0);
        assert!(buf.0.iter().all(|&b| b == 0));

        // FpuStateHandle enforces min_state_size and MAX_SUPPORTED_XSAVE_SIZE.
        use crate::boot::{
            BootContract, BootloaderInfo, BoundedBytes, CapacityKind, KernelImageInfo, MemoryClass,
            PhysAddrWidth, PhysRange, RawMemoryRegion, normalize_memory_map_into,
        };
        use crate::pmm::PmmAllocator;
        let w = PhysAddrWidth::new(36).unwrap();
        let mut uninit = std::boxed::Box::<BootContract>::new_uninit();
        // SAFETY: valid uninit BootContract pointer.
        unsafe { BootContract::init_empty_at(uninit.as_mut_ptr()) };
        // SAFETY: initialized above.
        let mut contract = unsafe { uninit.assume_init() };
        contract.phys_addr_width = w;
        contract.hhdm_offset = Some(0xFFFF_8000_0000_0000);
        contract.bootloader = BootloaderInfo {
            name: BoundedBytes::try_from_slice(b"test-boot", CapacityKind::BootloaderName).unwrap(),
            version: BoundedBytes::try_from_slice(b"1.0", CapacityKind::BootloaderVersion).unwrap(),
            protocol_revision: 3,
        };
        contract.kernel_image = KernelImageInfo {
            phys_range: PhysRange::from_base_len(0x200_000, 0x10_000, w).unwrap(),
            virtual_base: 0xFFFF_FFFF_8000_0000,
        };
        let raw = [RawMemoryRegion {
            range: PhysRange::from_base_len(0x400_000, 32 * 4096, w).unwrap(),
            class: MemoryClass::Usable,
        }];
        let mut diags = contract.diagnostics;
        normalize_memory_map_into(&raw, &[], w, &mut diags, &mut contract.memory_map).unwrap();
        contract.diagnostics = diags;
        let mut pmm = std::boxed::Box::new(PmmAllocator::uninit());
        pmm.init_from_boot_contract(&contract).unwrap();

        #[repr(C, align(64))]
        struct BigBuf([u8; MAX_SUPPORTED_XSAVE_SIZE + 64]);
        let mut big = BigBuf([0u8; MAX_SUPPORTED_XSAVE_SIZE + 64]);
        assert_eq!(
            FpuStateHandle::from_test_buffer(
                pmm.allocate_frames(1, 1).unwrap(),
                &mut big.0,
                1,
                SaveMode::Xsaveopt,
                7,
                0
            )
            .unwrap_err()
            .0,
            FpuError::BufferTooSmall
        );
        assert_eq!(
            FpuStateHandle::from_test_buffer(
                pmm.allocate_frames(1, 1).unwrap(),
                &mut big.0,
                575,
                SaveMode::Xsaveopt,
                7,
                0
            )
            .unwrap_err()
            .0,
            FpuError::BufferTooSmall
        );
        assert_eq!(
            FpuStateHandle::from_test_buffer(
                pmm.allocate_frames(1, 1).unwrap(),
                &mut big.0,
                511,
                SaveMode::Fxsave,
                0,
                0
            )
            .unwrap_err()
            .0,
            FpuError::BufferTooSmall
        );
        assert_eq!(
            FpuStateHandle::from_test_buffer(
                pmm.allocate_frames(1, 1).unwrap(),
                &mut big.0,
                MAX_SUPPORTED_XSAVE_SIZE + 64,
                SaveMode::Xsaveopt,
                7,
                0
            )
            .unwrap_err()
            .0,
            FpuError::OversizedState
        );
        assert_eq!(
            FpuStateHandle::from_test_buffer(
                pmm.allocate_frames(1, 1).unwrap(),
                &mut big.0,
                512,
                SaveMode::None,
                0,
                0
            )
            .unwrap_err()
            .0,
            FpuError::SaveModeNone
        );
        let ok_fx = FpuStateHandle::from_test_buffer(
            pmm.allocate_frames(1, 1).unwrap(),
            &mut big.0,
            512,
            SaveMode::Fxsave,
            0,
            0,
        )
        .unwrap();
        assert_eq!(ok_fx.validate(SaveMode::Fxsave), Ok(()));
        assert_eq!(
            ok_fx.validate(SaveMode::Xsaveopt),
            Err(FpuError::SaveModeNone)
        );
    }

    #[test]
    fn th07_th10_atomic_publication_and_admission_gate() {
        let state = FpuCpuState::uninit();
        assert!(state.snapshot_if_ready().is_none());
        assert_eq!(check_user_admission_from(&state), Err(FpuError::NotReady));

        // Publish SaveMode::None -> valid metadata, but Ring 3 admission DENIED.
        let mut no_fxsr = haswell_snap();
        no_fxsr.leaf1_edx &= !LEAF1_EDX_FXSR;
        let none_plan = plan_fp_init(
            &parse_fp_hardware_caps(&no_fxsr),
            0,
            MAX_SUPPORTED_XSAVE_SIZE,
        );
        state.publish_once(&none_plan, 0).unwrap();
        assert_eq!(state.snapshot_if_ready().unwrap().save_mode, SaveMode::None);
        assert_eq!(
            check_user_admission_from(&state),
            Err(FpuError::SaveModeNone)
        );
        assert_eq!(
            state.publish_once(&none_plan, 0),
            Err(FpuError::AlreadyInitialized)
        );

        // Ready state with Xsaveopt admits User Threads.
        let state2 = FpuCpuState::uninit();
        let ok_plan = plan_fp_init(
            &parse_fp_hardware_caps(&haswell_snap()),
            0,
            MAX_SUPPORTED_XSAVE_SIZE,
        );
        state2.publish_once(&ok_plan, 832).unwrap();
        let adm = check_user_admission_from(&state2).unwrap();
        assert_eq!(adm.save_mode, SaveMode::Xsaveopt);
        assert_eq!(adm.state_size, 832);
        assert_eq!(adm.state_align, 64);

        // Dispatch rejects non-baseline when SaveMode::None or ineligible.
        static TEST_SSE2_TABLE: FpuDispatchTable = FpuDispatchTable {
            tier: DispatchTier::Sse2,
            copy_bytes: baseline_copy_bytes,
        };
        let bad_elig = DispatchEligibility {
            compiler_isolated: true,
            hw_consistent: true,
            arch_regs_ready: true,
            xcr0_verified: false,
            state_buffer_policy_ready: true,
            tier_policy_met: true,
        };
        assert_eq!(
            publish_dispatch_table(&state2, &TEST_SSE2_TABLE, bad_elig),
            Err(FpuError::InvalidDispatch)
        );
        assert_eq!(
            publish_dispatch_table(
                &state,
                &TEST_SSE2_TABLE,
                DispatchEligibility {
                    xcr0_verified: true,
                    ..bad_elig
                }
            ),
            Err(FpuError::SaveModeNone)
        );
        assert_eq!(active_dispatch_table().tier, DispatchTier::Baseline);

        // Local AtomicPtr verifies write-once dispatch publication without mutating global table.
        let local_tbl = AtomicPtr::new(
            &BASELINE_DISPATCH_TABLE as *const FpuDispatchTable as *mut FpuDispatchTable,
        );
        let ok_elig = DispatchEligibility {
            xcr0_verified: true,
            ..bad_elig
        };
        assert_eq!(
            publish_dispatch_table_to(&state2, &local_tbl, &TEST_SSE2_TABLE, ok_elig),
            Ok(())
        );
        assert_eq!(
            // SAFETY: local_tbl points to static immutable TEST_SSE2_TABLE.
            unsafe { &*local_tbl.load(Ordering::Acquire) }.tier,
            DispatchTier::Sse2
        );
        assert_eq!(
            publish_dispatch_table_to(&state2, &local_tbl, &BASELINE_DISPATCH_TABLE, ok_elig),
            Err(FpuError::AlreadyInitialized)
        );
    }

    #[test]
    fn th08_kernel_fpu_guard_restrictions() {
        let state = FpuCpuState::uninit();
        assert_eq!(
            validate_kernel_fpu_entry(&state, false, false, None),
            Err(FpuError::NotReady)
        );
        let ok_plan = plan_fp_init(
            &parse_fp_hardware_caps(&haswell_snap()),
            0,
            MAX_SUPPORTED_XSAVE_SIZE,
        );
        state.publish_once(&ok_plan, 832).unwrap();
        assert_eq!(
            validate_kernel_fpu_entry(&state, true, false, None),
            Err(FpuError::InvalidContext)
        );
        assert_eq!(
            validate_kernel_fpu_entry(&state, false, true, None),
            Err(FpuError::InvalidContext)
        );
        state.in_kernel_fpu.store(1, Ordering::Relaxed);
        assert_eq!(
            validate_kernel_fpu_entry(&state, false, false, None),
            Err(FpuError::ReentrantGuard)
        );
        state.in_kernel_fpu.store(0, Ordering::Relaxed);
        // Misaligned pointer rejected.
        assert_eq!(
            validate_kernel_fpu_entry(&state, false, false, Some(0x1010 as *mut u8)),
            Err(FpuError::InvalidStatePtr)
        );
        assert!(validate_kernel_fpu_entry(&state, false, false, Some(0x1040 as *mut u8)).is_ok());
    }

    #[test]
    fn th08b_kernel_fpu_guard_production_raii_if_and_state() {
        use core::cell::RefCell;
        use std::vec::Vec;

        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        enum OpKind {
            SaveCaller,
            RestoreClean,
            RestoreCaller,
        }
        struct BackendState {
            hw_regs: [u8; 64],
            ops: Vec<(OpKind, bool, u32, u8)>,
            expected_clean: [u8; 64],
        }
        struct RecordingBackend<'a> {
            state: &'a FpuCpuState,
            shared: &'a RefCell<BackendState>,
        }
        impl KernelFpuBackend for RecordingBackend<'_> {
            unsafe fn save_caller(&mut self, _snap: FpuReadySnapshot, dst: *mut u8) {
                let if_on = sync::host_if_enabled();
                let pc = sync::preempt_count();
                let ig = self.state.in_kernel_fpu.load(Ordering::Acquire);
                assert!(!if_on, "save_caller must execute with IF=0");
                assert!(pc >= 1, "save_caller must execute with preempt disabled");
                assert_eq!(ig, 1, "save_caller must hold in_kernel_fpu");
                let mut st = self.shared.borrow_mut();
                st.ops.push((OpKind::SaveCaller, if_on, pc, ig));
                // SAFETY: caller passed valid 64-byte buffer in test.
                unsafe {
                    core::ptr::copy_nonoverlapping(st.hw_regs.as_ptr(), dst, 64);
                }
            }
            unsafe fn restore_clean(&mut self, _snap: FpuReadySnapshot) {
                let if_on = sync::host_if_enabled();
                let pc = sync::preempt_count();
                let ig = self.state.in_kernel_fpu.load(Ordering::Acquire);
                assert!(!if_on, "restore_clean must execute with IF=0");
                assert!(pc >= 1, "restore_clean must execute with preempt disabled");
                assert_eq!(ig, 1, "restore_clean must hold in_kernel_fpu");
                let mut st = self.shared.borrow_mut();
                st.ops.push((OpKind::RestoreClean, if_on, pc, ig));
                st.hw_regs = st.expected_clean;
            }
            unsafe fn restore_caller(&mut self, _snap: FpuReadySnapshot, src: *const u8) {
                let if_on = sync::host_if_enabled();
                let pc = sync::preempt_count();
                let ig = self.state.in_kernel_fpu.load(Ordering::Acquire);
                assert!(!if_on, "restore_caller must execute with IF=0");
                assert!(pc >= 1, "restore_caller must execute with preempt disabled");
                assert_eq!(ig, 1, "restore_caller must hold in_kernel_fpu");
                let mut st = self.shared.borrow_mut();
                st.ops.push((OpKind::RestoreCaller, if_on, pc, ig));
                // SAFETY: caller passed valid 64-byte buffer in test.
                unsafe {
                    core::ptr::copy_nonoverlapping(src, st.hw_regs.as_mut_ptr(), 64);
                }
            }
        }

        // Static trait assertion: KernelFpuGuard must be !Send and !Sync.
        // Type inference resolves the single impl only when the bound does NOT hold.
        const fn assert_not_send_sync() {
            trait NotSend<A> {
                fn check() {}
            }
            impl<T: ?Sized> NotSend<()> for T {}
            impl<T: Send + ?Sized> NotSend<bool> for T {}

            trait NotSync<A> {
                fn check() {}
            }
            impl<T: ?Sized> NotSync<()> for T {}
            impl<T: Sync + ?Sized> NotSync<bool> for T {}

            let _ = <KernelFpuGuard as NotSend<_>>::check;
            let _ = <KernelFpuGuard as NotSync<_>>::check;
        }
        assert_not_send_sync();

        #[repr(C, align(64))]
        struct Aligned64([u8; 64]);

        let state = FpuCpuState::uninit();
        let ok_plan = plan_fp_init(
            &parse_fp_hardware_caps(&haswell_snap()),
            0,
            MAX_SUPPORTED_XSAVE_SIZE,
        );
        state.publish_once(&ok_plan, 832).unwrap();
        let clean = [0xC1u8; 64];
        let orig = [0xA5u8; 64];
        let mk_backend = |shared| RecordingBackend {
            state: &state,
            shared,
        };

        // 1. Entry with IF=0, save/clean/restore + preempt_count + blocking forbidden.
        sync::set_host_if(false);
        assert_eq!(sync::preempt_count(), 0);
        let mut buf = Aligned64([0u8; 64]);
        let shared = RefCell::new(BackendState {
            hw_regs: orig,
            ops: Vec::new(),
            expected_clean: clean,
        });
        {
            let _g =
                KernelFpuGuardCore::begin(&state, Some(buf.0.as_mut_ptr()), mk_backend(&shared))
                    .unwrap();
            assert!(!sync::host_if_enabled());
            assert_eq!(sync::preempt_count(), 1);
            assert_eq!(state.in_kernel_fpu.load(Ordering::Acquire), 1);
            assert_eq!(
                sync::check_may_schedule(),
                Err(sync::SyncError::BlockingWhileLocked)
            );
        }
        assert_eq!(shared.borrow().hw_regs, orig);
        assert_eq!(buf.0, orig);
        assert_eq!(
            shared.borrow().ops,
            std::vec![
                (OpKind::SaveCaller, false, 1, 1),
                (OpKind::RestoreClean, false, 1, 1),
                (OpKind::RestoreCaller, false, 1, 1),
            ]
        );
        assert!(!sync::host_if_enabled());
        assert_eq!(sync::preempt_count(), 0);
        assert_eq!(state.in_kernel_fpu.load(Ordering::Acquire), 0);
        assert_eq!(sync::check_may_schedule(), Ok(()));

        // 2. Entry with IF=1 restores IF=1 inside body and after Drop (while ops ran at IF=0).
        shared.borrow_mut().ops.clear();
        shared.borrow_mut().hw_regs = orig;
        sync::set_host_if(true);
        {
            let _g =
                KernelFpuGuardCore::begin(&state, Some(buf.0.as_mut_ptr()), mk_backend(&shared))
                    .unwrap();
            assert!(sync::host_if_enabled());
            assert_eq!(sync::preempt_count(), 1);
            assert_eq!(state.in_kernel_fpu.load(Ordering::Acquire), 1);
        }
        assert!(sync::host_if_enabled());
        assert_eq!(sync::preempt_count(), 0);
        assert_eq!(state.in_kernel_fpu.load(Ordering::Acquire), 0);
        assert_eq!(shared.borrow().hw_regs, orig);
        assert_eq!(
            shared.borrow().ops,
            std::vec![
                (OpKind::SaveCaller, false, 1, 1),
                (OpKind::RestoreClean, false, 1, 1),
                (OpKind::RestoreCaller, false, 1, 1),
            ]
        );

        // 3. Entry with IF=1, caller clears IF=0 inside body -> Drop never re-enables IF.
        shared.borrow_mut().ops.clear();
        sync::set_host_if(true);
        {
            let _g = KernelFpuGuardCore::begin(&state, None, mk_backend(&shared)).unwrap();
            assert!(sync::host_if_enabled());
            sync::set_host_if(false);
        }
        assert!(!sync::host_if_enabled());
        assert_eq!(sync::preempt_count(), 0);
        assert_eq!(state.in_kernel_fpu.load(Ordering::Acquire), 0);
        assert_eq!(
            shared.borrow().ops,
            std::vec![
                (OpKind::RestoreClean, false, 1, 1),
                (OpKind::RestoreClean, false, 1, 1),
            ]
        );

        // 4. Nested guard rejected without mutating IF, preempt_count, or invoking backend ops.
        shared.borrow_mut().ops.clear();
        shared.borrow_mut().hw_regs = orig;
        sync::set_host_if(true);
        {
            let _outer =
                KernelFpuGuardCore::begin(&state, Some(buf.0.as_mut_ptr()), mk_backend(&shared))
                    .unwrap();
            let ops_after_outer = shared.borrow().ops.len();
            assert!(matches!(
                KernelFpuGuardCore::begin(&state, None, mk_backend(&shared)),
                Err(FpuError::ReentrantGuard)
            ));
            assert!(sync::host_if_enabled());
            assert_eq!(sync::preempt_count(), 1);
            assert_eq!(state.in_kernel_fpu.load(Ordering::Acquire), 1);
            assert_eq!(shared.borrow().ops.len(), ops_after_outer);
        }
        assert!(sync::host_if_enabled());
        assert_eq!(sync::preempt_count(), 0);
        assert_eq!(state.in_kernel_fpu.load(Ordering::Acquire), 0);

        // 5. Early return drops guard and restores IF, preempt_count, and caller state.
        shared.borrow_mut().ops.clear();
        shared.borrow_mut().hw_regs = orig;
        sync::set_host_if(false);
        let early = |sh: &RefCell<BackendState>, buf_ptr: *mut u8| -> u32 {
            let b = RecordingBackend {
                state: &state,
                shared: sh,
            };
            let _g = KernelFpuGuardCore::begin(&state, Some(buf_ptr), b).unwrap();
            sh.borrow_mut().hw_regs = [0xEEu8; 64];
            42
        };
        assert_eq!(early(&shared, buf.0.as_mut_ptr()), 42);
        assert_eq!(shared.borrow().hw_regs, orig);
        assert!(!sync::host_if_enabled());
        assert_eq!(sync::preempt_count(), 0);
        assert_eq!(state.in_kernel_fpu.load(Ordering::Acquire), 0);

        // 6. HardIRQ and NMI rejection leave preempt_count, IF, and backend untouched.
        shared.borrow_mut().ops.clear();
        sync::set_host_if(true);
        {
            let _irq = sync::enter_hard_irq();
            assert!(matches!(
                KernelFpuGuardCore::begin(&state, None, mk_backend(&shared)),
                Err(FpuError::InvalidContext)
            ));
            assert_eq!(sync::preempt_count(), 0);
            assert!(sync::host_if_enabled());
            assert_eq!(state.in_kernel_fpu.load(Ordering::Acquire), 0);
            assert!(shared.borrow().ops.is_empty());
        }
        {
            let _nmi = sync::enter_nmi();
            assert!(matches!(
                KernelFpuGuardCore::begin(&state, None, mk_backend(&shared)),
                Err(FpuError::InvalidContext)
            ));
            assert_eq!(sync::preempt_count(), 0);
            assert!(sync::host_if_enabled());
            assert!(shared.borrow().ops.is_empty());
        }

        // 7. Fatal context rejection (run on a dedicated thread so thread-local fatal stays isolated).
        let fatal_res = std::thread::spawn(move || {
            let s = FpuCpuState::uninit();
            let p = plan_fp_init(
                &parse_fp_hardware_caps(&haswell_snap()),
                0,
                MAX_SUPPORTED_XSAVE_SIZE,
            );
            s.publish_once(&p, 832).unwrap();
            sync::set_host_if(true);
            sync::enter_fatal();
            let sh = RefCell::new(BackendState {
                hw_regs: [0u8; 64],
                ops: Vec::new(),
                expected_clean: [0u8; 64],
            });
            let b = RecordingBackend {
                state: &s,
                shared: &sh,
            };
            let err = KernelFpuGuardCore::begin(&s, None, b).err();
            assert_eq!(err, Some(FpuError::InvalidContext));
            assert_eq!(sync::preempt_count(), 0);
            assert!(sync::host_if_enabled());
            assert!(sh.borrow().ops.is_empty());
        })
        .join();
        assert!(fatal_res.is_ok());

        // 8. Unready, SaveMode::None, misaligned pointer, and preempt overflow fail cleanly.
        let uninit = FpuCpuState::uninit();
        assert!(matches!(
            KernelFpuGuardCore::begin(&uninit, None, mk_backend(&shared)),
            Err(FpuError::NotReady)
        ));
        let none_state = FpuCpuState::uninit();
        let mut no_fxsr = haswell_snap();
        no_fxsr.leaf1_edx &= !LEAF1_EDX_FXSR;
        none_state
            .publish_once(
                &plan_fp_init(
                    &parse_fp_hardware_caps(&no_fxsr),
                    0,
                    MAX_SUPPORTED_XSAVE_SIZE,
                ),
                0,
            )
            .unwrap();
        assert!(matches!(
            KernelFpuGuardCore::begin(&none_state, None, mk_backend(&shared)),
            Err(FpuError::SaveModeNone)
        ));
        assert!(matches!(
            KernelFpuGuardCore::begin(&state, Some(0x1010 as *mut u8), mk_backend(&shared)),
            Err(FpuError::InvalidStatePtr)
        ));
        sync::with_cpu_sync(|c| c.preempt.set_count_for_test(u32::MAX));
        assert!(matches!(
            KernelFpuGuardCore::begin(&state, None, mk_backend(&shared)),
            Err(FpuError::InvalidContext)
        ));
        assert_eq!(sync::preempt_count(), u32::MAX);
        sync::with_cpu_sync(|c| c.preempt.set_count_for_test(0));
        assert_eq!(state.in_kernel_fpu.load(Ordering::Acquire), 0);
    }

    #[test]
    fn th11_th12_amd_restore_helper_and_switch_plan_validation() {
        assert!(!requires_amd_fninit_before_restore(
            false,
            SaveMode::Fxsave,
            0
        ));
        assert!(requires_amd_fninit_before_restore(
            true,
            SaveMode::Fxsave,
            0
        ));
        assert!(requires_amd_fninit_before_restore(
            true,
            SaveMode::Xsaveopt,
            XCR0_X87 | XCR0_SSE | XCR0_AVX
        ));
        assert!(!requires_amd_fninit_before_restore(
            true,
            SaveMode::Xsaveopt,
            XCR0_SSE
        ));
        assert!(!requires_amd_fninit_before_restore(
            true,
            SaveMode::None,
            XCR0_X87
        ));

        // T-H12: Switch IF/role/pointer matrix.
        let p64 = 0x1040 as *mut u8;
        let p_bad = 0x1010 as *mut u8;
        assert_eq!(
            validate_switch_args(
                false,
                false,
                SaveMode::None,
                false,
                ExecutionClass::KernelOnlyOrIdle,
                core::ptr::null_mut(),
                ExecutionClass::KernelOnlyOrIdle,
                core::ptr::null(),
            ),
            Err(FpuError::InterruptsEnabled)
        );
        assert_eq!(
            validate_switch_args(
                false,
                true,
                SaveMode::None,
                false,
                ExecutionClass::KernelOnlyOrIdle,
                core::ptr::null_mut(),
                ExecutionClass::KernelOnlyOrIdle,
                core::ptr::null(),
            ),
            Err(FpuError::InterruptsEnabled)
        );
        assert_eq!(
            validate_switch_args(
                false,
                true,
                SaveMode::Xsaveopt,
                false,
                ExecutionClass::User,
                p64,
                ExecutionClass::User,
                p64,
            ),
            Err(FpuError::InterruptsEnabled)
        );
        assert_eq!(
            validate_switch_args(
                true,
                false,
                SaveMode::None,
                false,
                ExecutionClass::User,
                p64,
                ExecutionClass::KernelOnlyOrIdle,
                core::ptr::null(),
            ),
            Err(FpuError::NotReady)
        );
        assert_eq!(
            validate_switch_args(
                true,
                true,
                SaveMode::None,
                false,
                ExecutionClass::KernelOnlyOrIdle,
                core::ptr::null_mut(),
                ExecutionClass::User,
                p64,
            ),
            Err(FpuError::SaveModeNone)
        );
        assert_eq!(
            validate_switch_args(
                true,
                true,
                SaveMode::Xsaveopt,
                true,
                ExecutionClass::KernelOnlyOrIdle,
                core::ptr::null_mut(),
                ExecutionClass::KernelOnlyOrIdle,
                core::ptr::null(),
            ),
            Err(FpuError::ReentrantGuard)
        );
        assert_eq!(
            validate_switch_args(
                true,
                true,
                SaveMode::Xsaveopt,
                false,
                ExecutionClass::User,
                core::ptr::null_mut(),
                ExecutionClass::KernelOnlyOrIdle,
                core::ptr::null(),
            ),
            Err(FpuError::InvalidStatePtr)
        );
        assert_eq!(
            validate_switch_args(
                true,
                true,
                SaveMode::Xsaveopt,
                false,
                ExecutionClass::User,
                p_bad,
                ExecutionClass::KernelOnlyOrIdle,
                core::ptr::null(),
            ),
            Err(FpuError::InvalidStatePtr)
        );
        assert_eq!(
            validate_switch_args(
                true,
                true,
                SaveMode::Xsaveopt,
                false,
                ExecutionClass::KernelOnlyOrIdle,
                p64,
                ExecutionClass::KernelOnlyOrIdle,
                core::ptr::null(),
            ),
            Err(FpuError::InvalidSwitchPlan)
        );
        assert_eq!(
            validate_switch_args(
                true,
                true,
                SaveMode::Xsaveopt,
                false,
                ExecutionClass::User,
                p64,
                ExecutionClass::User,
                p64,
            ),
            Ok(())
        );
    }
}
