// SPDX-License-Identifier: GPL-2.0-or-later

//! Conservative x86_64 CPU feature and control-register validation.
//!
//! Validates mandatory baseline capabilities without enabling optional features
//! (FP/SIMD, PCID) or modifying CR3/paging mode.

/// Errors reported by x86_64 CPU validation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CpuError {
    MissingCpuidLeaf,
    MissingLongMode,
    MissingPae,
    MissingMsr,
    MissingCx8,
    PagingNotActive,
    UnsupportedFiveLevelPaging,
    InvalidNxState,
    NxNotSupported,
    WriteProtectFailed,
    InterruptsEnabled,
    UnsupportedPcidState,
    UnsupportedSmapState,
    SyscallMsrFailed,
}

/// Snapshot of CPUID leaves and control registers validated at boot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CpuSnapshot {
    pub max_basic_leaf: u32,
    pub max_ext_leaf: u32,
    pub leaf1_edx: u32,
    pub leaf1_ecx: u32,
    pub ext1_edx: u32,
    pub cr0: u64,
    pub cr4: u64,
    pub efer: u64,
    pub rflags: u64,
}

/// Validated baseline CPU capabilities.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CpuCapabilities {
    pub nx_supported: bool,
    pub nx_enabled: bool,
    pub wp_enabled: bool,
}

const LEAF1_EDX_MSR: u32 = 1 << 5;
const LEAF1_EDX_PAE: u32 = 1 << 6;
const LEAF1_EDX_CX8: u32 = 1 << 8;
const EXT1_EDX_NX: u32 = 1 << 20;
const EXT1_EDX_LM: u32 = 1 << 29;

const CR0_PE: u64 = 1 << 0;
const CR0_WP: u64 = 1 << 16;
const CR0_PG: u64 = 1 << 31;
const CR4_PAE: u64 = 1 << 5;
const CR4_LA57: u64 = 1 << 12;
const CR4_PCIDE: u64 = 1 << 17;
const CR4_SMAP: u64 = 1 << 21;
const EFER_SCE: u64 = 1 << 0;
const EFER_LME: u64 = 1 << 8;
const EFER_LMA: u64 = 1 << 10;
const EFER_NXE: u64 = 1 << 11;
const RFLAGS_IF: u64 = 1 << 9;

pub const MSR_IA32_EFER: u32 = 0xC000_0080;
pub const MSR_IA32_STAR: u32 = 0xC000_0081;
pub const MSR_IA32_LSTAR: u32 = 0xC000_0082;
pub const MSR_IA32_FMASK: u32 = 0xC000_0084;
/// Clears TF(8), IF(9), DF(10), IOPL(12..13), NT(14), RF(16), AC(18) on SYSCALL.
pub const SYSCALL_FMASK: u64 = 0x0004_7700;

/// Computes `IA32_STAR` for `KERNEL_CODE_SELECTOR = 0x28` and `USER_STAR_BASE = 0x48`.
/// On `SYSRETQ`, hardware loads `SS = (0x48 + 8) | 3 = 0x53` and `CS = (0x48 + 16) | 3 = 0x5B`.
pub const fn compute_star_msr() -> u64 {
    ((super::gdt_tss::USER_STAR_BASE as u64) << 48)
        | ((super::gdt_tss::KERNEL_CODE_SELECTOR as u64) << 32)
}

/// Pure validation of a [`CpuSnapshot`] against WP-02 mandatory invariants.
pub const fn validate_cpu_snapshot(snap: &CpuSnapshot) -> Result<CpuCapabilities, CpuError> {
    if snap.max_basic_leaf < 1 || snap.max_ext_leaf < 0x8000_0008 {
        return Err(CpuError::MissingCpuidLeaf);
    }
    if (snap.ext1_edx & EXT1_EDX_LM) == 0 {
        return Err(CpuError::MissingLongMode);
    }
    if (snap.leaf1_edx & LEAF1_EDX_PAE) == 0 || (snap.cr4 & CR4_PAE) == 0 {
        return Err(CpuError::MissingPae);
    }
    if (snap.leaf1_edx & LEAF1_EDX_MSR) == 0 {
        return Err(CpuError::MissingMsr);
    }
    if (snap.leaf1_edx & LEAF1_EDX_CX8) == 0 {
        return Err(CpuError::MissingCx8);
    }
    if (snap.cr0 & (CR0_PE | CR0_PG)) != (CR0_PE | CR0_PG)
        || (snap.efer & (EFER_LME | EFER_LMA)) != (EFER_LME | EFER_LMA)
    {
        return Err(CpuError::PagingNotActive);
    }
    if (snap.cr4 & CR4_LA57) != 0 {
        return Err(CpuError::UnsupportedFiveLevelPaging);
    }
    if (snap.cr4 & CR4_PCIDE) != 0 {
        return Err(CpuError::UnsupportedPcidState);
    }
    if (snap.cr4 & CR4_SMAP) != 0 {
        return Err(CpuError::UnsupportedSmapState);
    }
    if (snap.rflags & RFLAGS_IF) != 0 {
        return Err(CpuError::InterruptsEnabled);
    }

    let nx_supported = (snap.ext1_edx & EXT1_EDX_NX) != 0;
    let nx_enabled = (snap.efer & EFER_NXE) != 0;
    if nx_enabled && !nx_supported {
        return Err(CpuError::InvalidNxState);
    }

    Ok(CpuCapabilities {
        nx_supported,
        nx_enabled,
        wp_enabled: (snap.cr0 & CR0_WP) != 0,
    })
}

/// Validates NX activation readback (`supported`, pre-`wrmsr` EFER, post-`wrmsr` EFER).
pub const fn validate_nx_activation(
    nx_supported: bool,
    before_efer: u64,
    after_efer: u64,
) -> Result<bool, CpuError> {
    let before_nxe = (before_efer & EFER_NXE) != 0;
    if !nx_supported {
        return if before_nxe || (after_efer & EFER_NXE) != 0 {
            Err(CpuError::InvalidNxState)
        } else {
            Err(CpuError::NxNotSupported)
        };
    }
    if (after_efer & EFER_NXE) == 0 {
        return Err(CpuError::InvalidNxState);
    }
    Ok(true)
}

/// Validates `CR0.WP` (bit 16) readback after activation.
pub const fn validate_wp_activation(after_cr0: u64) -> Result<bool, CpuError> {
    if (after_cr0 & CR0_WP) == 0 {
        Err(CpuError::WriteProtectFailed)
    } else {
        Ok(true)
    }
}

/// Probes the running x86_64 CPU, validates mandatory baseline invariants,
/// activates `IA32_EFER.NXE` (if supported and disabled), and activates `CR0.WP`
/// (supervisor write protection) with readback verification.
#[cfg(target_arch = "x86_64")]
pub fn ensure_nx_enabled() -> Result<CpuCapabilities, CpuError> {
    let caps = probe_and_validate_cpu()?;
    if !caps.nx_supported {
        return Err(CpuError::NxNotSupported);
    }
    if !caps.nx_enabled {
        let efer_lo: u32;
        let efer_hi: u32;
        // SAFETY: MSR presence and NX support were verified by `probe_and_validate_cpu`.
        unsafe {
            core::arch::asm!(
                "rdmsr",
                in("ecx") 0xC000_0080u32,
                out("eax") efer_lo,
                out("edx") efer_hi,
                options(nomem, nostack, preserves_flags)
            );
        }
        let before_efer = ((efer_hi as u64) << 32) | (efer_lo as u64);
        let target_efer = before_efer | EFER_NXE;
        let new_lo = target_efer as u32;
        let new_hi = (target_efer >> 32) as u32;
        let rb_lo: u32;
        let rb_hi: u32;
        // SAFETY: Setting IA32_EFER.NXE (bit 11) after CPUID NX verification, with readback.
        unsafe {
            core::arch::asm!(
                "wrmsr",
                in("ecx") 0xC000_0080u32,
                in("eax") new_lo,
                in("edx") new_hi,
                options(nomem, nostack, preserves_flags)
            );
            core::arch::asm!(
                "rdmsr",
                in("ecx") 0xC000_0080u32,
                out("eax") rb_lo,
                out("edx") rb_hi,
                options(nomem, nostack, preserves_flags)
            );
        }
        let after_efer = ((rb_hi as u64) << 32) | (rb_lo as u64);
        validate_nx_activation(caps.nx_supported, before_efer, after_efer)?;
    }

    if !caps.wp_enabled {
        let cur_cr0: u64;
        let rb_cr0: u64;
        // SAFETY: Enabling CR0.WP (bit 16) in ring 0 with readback verification.
        unsafe {
            core::arch::asm!("mov {}, cr0", out(reg) cur_cr0, options(nomem, nostack, preserves_flags));
            let next_cr0 = cur_cr0 | CR0_WP;
            core::arch::asm!("mov cr0, {}", in(reg) next_cr0, options(nomem, nostack, preserves_flags));
            core::arch::asm!("mov {}, cr0", out(reg) rb_cr0, options(nomem, nostack, preserves_flags));
        }
        validate_wp_activation(rb_cr0)?;
    }

    Ok(CpuCapabilities {
        nx_supported: true,
        nx_enabled: true,
        wp_enabled: true,
    })
}

/// Configures `IA32_EFER.SCE`, `IA32_STAR`, `IA32_LSTAR`, and `IA32_FMASK` with
/// readback verification, asserting `CR4.SMAP == 0` (`WP-10-DESIGN.md` §4.1).
#[cfg(target_arch = "x86_64")]
pub fn enable_syscall_msrs(lstar: u64) -> Result<(), CpuError> {
    if (lstar >> 63) == 0 {
        return Err(CpuError::SyscallMsrFailed);
    }
    let cr4: u64;
    // SAFETY: Ring-0 control register read.
    unsafe {
        core::arch::asm!("mov {}, cr4", out(reg) cr4, options(nomem, nostack, preserves_flags));
    }
    if (cr4 & CR4_SMAP) != 0 {
        return Err(CpuError::UnsupportedSmapState);
    }

    let rd = |msr: u32| -> u64 {
        let lo: u32;
        let hi: u32;
        // SAFETY: Ring-0 MSR read.
        unsafe {
            core::arch::asm!(
                "rdmsr",
                in("ecx") msr,
                out("eax") lo,
                out("edx") hi,
                options(nomem, nostack, preserves_flags)
            );
        }
        ((hi as u64) << 32) | (lo as u64)
    };
    let wr = |msr: u32, val: u64| {
        let lo = val as u32;
        let hi = (val >> 32) as u32;
        // SAFETY: Ring-0 MSR write for validated SYSCALL MSRs.
        unsafe {
            core::arch::asm!(
                "wrmsr",
                in("ecx") msr,
                in("eax") lo,
                in("edx") hi,
                options(nomem, nostack, preserves_flags)
            );
        }
    };

    let star = compute_star_msr();
    let efer = rd(MSR_IA32_EFER) | EFER_SCE;
    wr(MSR_IA32_EFER, efer);
    wr(MSR_IA32_STAR, star);
    wr(MSR_IA32_LSTAR, lstar);
    wr(MSR_IA32_FMASK, SYSCALL_FMASK);

    if (rd(MSR_IA32_EFER) & EFER_SCE) == 0
        || rd(MSR_IA32_STAR) != star
        || rd(MSR_IA32_LSTAR) != lstar
        || rd(MSR_IA32_FMASK) != SYSCALL_FMASK
    {
        return Err(CpuError::SyscallMsrFailed);
    }
    Ok(())
}

/// Probes the running x86_64 CPU and validates mandatory WP-02 invariants.
#[cfg(target_arch = "x86_64")]
pub fn probe_and_validate_cpu() -> Result<CpuCapabilities, CpuError> {
    let l0 = core::arch::x86_64::__cpuid(0);
    let e0 = core::arch::x86_64::__cpuid(0x8000_0000);
    let l1 = if l0.eax >= 1 {
        core::arch::x86_64::__cpuid(1)
    } else {
        return Err(CpuError::MissingCpuidLeaf);
    };
    let e1 = if e0.eax >= 0x8000_0001 {
        core::arch::x86_64::__cpuid(0x8000_0001)
    } else {
        return Err(CpuError::MissingCpuidLeaf);
    };

    let cr0: u64;
    let cr4: u64;
    let rflags: u64;
    let efer_lo: u32;
    let efer_hi: u32;
    // SAFETY: Reading CR0, CR4, RFLAGS, and IA32_EFER (0xC000_0080) is
    // privileged ring-0 read-only inspection; MSR presence was verified above.
    // `pushfq; pop` accesses stack memory (`[rsp - 8]`), so `nomem` must not be set.
    unsafe {
        core::arch::asm!("mov {}, cr0", out(reg) cr0, options(nomem, nostack, preserves_flags));
        core::arch::asm!("mov {}, cr4", out(reg) cr4, options(nomem, nostack, preserves_flags));
        core::arch::asm!("pushfq; pop {}", out(reg) rflags, options(preserves_flags));
        core::arch::asm!(
            "rdmsr",
            in("ecx") 0xC000_0080u32,
            out("eax") efer_lo,
            out("edx") efer_hi,
            options(nomem, nostack, preserves_flags)
        );
    }
    let efer = ((efer_hi as u64) << 32) | (efer_lo as u64);

    let snap = CpuSnapshot {
        max_basic_leaf: l0.eax,
        max_ext_leaf: e0.eax,
        leaf1_edx: l1.edx,
        leaf1_ecx: l1.ecx,
        ext1_edx: e1.edx,
        cr0,
        cr4,
        efer,
        rflags,
    };
    validate_cpu_snapshot(&snap)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid_snap() -> CpuSnapshot {
        CpuSnapshot {
            max_basic_leaf: 1,
            max_ext_leaf: 0x8000_0008,
            leaf1_edx: LEAF1_EDX_MSR | LEAF1_EDX_PAE | LEAF1_EDX_CX8,
            leaf1_ecx: 0,
            ext1_edx: EXT1_EDX_LM | EXT1_EDX_NX,
            cr0: CR0_PE | CR0_PG,
            cr4: CR4_PAE,
            efer: EFER_LME | EFER_LMA | EFER_NXE,
            rflags: 0x2,
        }
    }

    #[test]
    fn cpu_valid_snapshot_passes() {
        let caps = validate_cpu_snapshot(&valid_snap()).unwrap();
        assert!(caps.nx_supported);
        assert!(caps.nx_enabled);
    }

    #[test]
    fn cpu_rejects_missing_mandatory_and_invalid_states() {
        let mut s = valid_snap();
        s.ext1_edx &= !EXT1_EDX_LM;
        assert_eq!(validate_cpu_snapshot(&s), Err(CpuError::MissingLongMode));

        let mut s = valid_snap();
        s.cr4 |= CR4_LA57;
        assert_eq!(
            validate_cpu_snapshot(&s),
            Err(CpuError::UnsupportedFiveLevelPaging)
        );

        let mut s = valid_snap();
        s.rflags |= RFLAGS_IF;
        assert_eq!(validate_cpu_snapshot(&s), Err(CpuError::InterruptsEnabled));

        let mut s = valid_snap();
        s.ext1_edx &= !EXT1_EDX_NX;
        assert_eq!(validate_cpu_snapshot(&s), Err(CpuError::InvalidNxState));

        // D7: Missing mandatory CPU validation gap closure tests.
        let mut s = valid_snap();
        s.leaf1_edx &= !LEAF1_EDX_PAE;
        assert_eq!(validate_cpu_snapshot(&s), Err(CpuError::MissingPae));
        let mut s = valid_snap();
        s.cr4 &= !CR4_PAE;
        assert_eq!(validate_cpu_snapshot(&s), Err(CpuError::MissingPae));

        let mut s = valid_snap();
        s.leaf1_edx &= !LEAF1_EDX_MSR;
        assert_eq!(validate_cpu_snapshot(&s), Err(CpuError::MissingMsr));

        let mut s = valid_snap();
        s.leaf1_edx &= !LEAF1_EDX_CX8;
        assert_eq!(validate_cpu_snapshot(&s), Err(CpuError::MissingCx8));

        let mut s = valid_snap();
        s.cr4 |= CR4_PCIDE;
        assert_eq!(
            validate_cpu_snapshot(&s),
            Err(CpuError::UnsupportedPcidState)
        );

        let mut s = valid_snap();
        s.cr4 |= CR4_SMAP;
        assert_eq!(
            validate_cpu_snapshot(&s),
            Err(CpuError::UnsupportedSmapState)
        );

        let mut s = valid_snap();
        s.cr0 &= !CR0_PG;
        assert_eq!(validate_cpu_snapshot(&s), Err(CpuError::PagingNotActive));
        let mut s = valid_snap();
        s.efer &= !EFER_LMA;
        assert_eq!(validate_cpu_snapshot(&s), Err(CpuError::PagingNotActive));

        // NX activation cases: supported+enabled, supported+disabled, unsupported, invalid NXE.
        assert_eq!(
            validate_nx_activation(
                true,
                EFER_LME | EFER_LMA | EFER_NXE,
                EFER_LME | EFER_LMA | EFER_NXE
            ),
            Ok(true)
        );
        assert_eq!(
            validate_nx_activation(true, EFER_LME | EFER_LMA, EFER_LME | EFER_LMA | EFER_NXE),
            Ok(true)
        );
        assert_eq!(
            validate_nx_activation(true, EFER_LME | EFER_LMA, EFER_LME | EFER_LMA),
            Err(CpuError::InvalidNxState)
        );
        assert_eq!(
            validate_nx_activation(false, EFER_LME | EFER_LMA, EFER_LME | EFER_LMA),
            Err(CpuError::NxNotSupported)
        );
        assert_eq!(
            validate_nx_activation(
                false,
                EFER_LME | EFER_LMA | EFER_NXE,
                EFER_LME | EFER_LMA | EFER_NXE
            ),
            Err(CpuError::InvalidNxState)
        );
        assert_eq!(validate_wp_activation(CR0_PE | CR0_PG | CR0_WP), Ok(true));
        assert_eq!(
            validate_wp_activation(CR0_PE | CR0_PG),
            Err(CpuError::WriteProtectFailed)
        );
    }
}
