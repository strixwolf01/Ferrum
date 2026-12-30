// SPDX-License-Identifier: GPL-2.0-or-later

//! Single-core xAPIC Local APIC driver and platform CPUID/MSR capability discovery
//! (`WP-14`, Intel SDM Vol. 2A Ch. 3 CPUID, Vol. 3A Ch. 11/12).
//!
//! SMEP/SMAP bits are recorded read-only for audit readiness; this module never sets
//! `CR4.SMEP` or `CR4.SMAP` and never emits `STAC`/`CLAC`.

pub const MSR_IA32_APIC_BASE: u32 = 0x0000_001B;
pub const MSR_IA32_PAT: u32 = 0x0000_0277;

pub const IA32_APIC_BASE_BSP: u64 = 1 << 8;
pub const IA32_APIC_BASE_EXTD: u64 = 1 << 10;
pub const IA32_APIC_BASE_EN: u64 = 1 << 11;

pub const LAPIC_REG_ID: usize = 0x020;
pub const LAPIC_REG_VER: usize = 0x030;
pub const LAPIC_REG_TPR: usize = 0x080;
pub const LAPIC_REG_EOI: usize = 0x0B0;
pub const LAPIC_REG_SVR: usize = 0x0F0;
pub const LAPIC_REG_ESR: usize = 0x280;
pub const LAPIC_REG_LVT_TIMER: usize = 0x320;
pub const LAPIC_REG_LVT_LINT0: usize = 0x350;
pub const LAPIC_REG_LVT_LINT1: usize = 0x360;
pub const LAPIC_REG_LVT_ERROR: usize = 0x370;
pub const LAPIC_REG_TIMER_INIT: usize = 0x380;
pub const LAPIC_REG_TIMER_CUR: usize = 0x390;
pub const LAPIC_REG_TIMER_DIV: usize = 0x3E0;

const LVT_MASK: u32 = 1 << 16;
const LVT_MODE_PERIODIC: u32 = 1 << 17;
const LVT_DELIVERY_NMI: u32 = 0b100 << 8;
const LVT_POLARITY_LOW: u32 = 1 << 13;
const LVT_TRIGGER_LEVEL: u32 = 1 << 15;
const SVR_ENABLE: u32 = 1 << 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApicError {
    ApicNotSupported,
    ApicDisabled,
    NotBootstrapProcessor,
    X2ApicActiveUnsupported,
    PatPa3NotUncacheable,
    BaseMismatch,
    InvalidSpuriousVector,
    InvalidTimerVector,
    InvalidErrorVector,
    ZeroInitialCount,
}

/// Snapshot of platform-relevant CPUID leaves and MSRs (no control-register mutation).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlatformCpuSnapshot {
    pub max_basic_leaf: u32,
    pub max_ext_leaf: u32,
    pub leaf1_edx: u32,
    pub leaf1_ecx: u32,
    pub leaf7_ebx: u32,
    pub leaf15_eax: u32,
    pub leaf15_ebx: u32,
    pub leaf15_ecx: u32,
    pub leaf16_eax: u32,
    pub ext1_edx: u32,
    pub ext7_edx: u32,
    pub apic_base_msr: u64,
    pub pat_msr: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlatformCpuCaps {
    pub has_apic: bool,
    pub has_x2apic: bool,
    pub has_pat: bool,
    pub pat_pa3_is_uc: bool,
    pub has_tsc: bool,
    pub has_rdtscp: bool,
    pub has_invariant_tsc: bool,
    pub has_tsc_deadline: bool,
    pub crystal_tsc_hz: Option<u64>,
    pub nominal_base_mhz: Option<u16>,
    pub apic_base_phys: u64,
    pub apic_enabled: bool,
    pub apic_is_bsp: bool,
    pub apic_x2apic_active: bool,
    /// Read-only audit fields (WP-14 never enables SMEP or SMAP).
    pub smep_supported: bool,
    pub smap_supported: bool,
}

/// Pure host-testable parser for [`PlatformCpuSnapshot`].
pub const fn parse_platform_cpu_caps(s: &PlatformCpuSnapshot) -> PlatformCpuCaps {
    let has_apic = s.max_basic_leaf >= 1 && (s.leaf1_edx & (1 << 9)) != 0;
    let has_x2apic = s.max_basic_leaf >= 1 && (s.leaf1_ecx & (1 << 21)) != 0;
    let has_pat = s.max_basic_leaf >= 1 && (s.leaf1_edx & (1 << 16)) != 0;
    let pa3 = ((s.pat_msr >> 24) & 0xFF) as u8;
    let pat_pa3_is_uc = !has_pat || pa3 == 0x00;
    let has_tsc = s.max_basic_leaf >= 1 && (s.leaf1_edx & (1 << 4)) != 0;
    let has_tsc_deadline = s.max_basic_leaf >= 1 && (s.leaf1_ecx & (1 << 24)) != 0;
    let has_rdtscp = s.max_ext_leaf >= 0x8000_0001 && (s.ext1_edx & (1 << 27)) != 0;
    let has_invariant_tsc = s.max_ext_leaf >= 0x8000_0007 && (s.ext7_edx & (1 << 8)) != 0;

    let crystal_tsc_hz = if s.max_basic_leaf >= 0x15
        && s.leaf15_eax != 0
        && s.leaf15_ebx != 0
        && s.leaf15_ecx != 0
    {
        let hz = (s.leaf15_ecx as u128) * (s.leaf15_ebx as u128) / (s.leaf15_eax as u128);
        if hz > 0 && hz <= u64::MAX as u128 {
            Some(hz as u64)
        } else {
            None
        }
    } else {
        None
    };

    let nominal_base_mhz = if s.max_basic_leaf >= 0x16 && (s.leaf16_eax & 0xFFFF) != 0 {
        Some((s.leaf16_eax & 0xFFFF) as u16)
    } else {
        None
    };

    let smep_supported = s.max_basic_leaf >= 7 && (s.leaf7_ebx & (1 << 7)) != 0;
    let smap_supported = s.max_basic_leaf >= 7 && (s.leaf7_ebx & (1 << 20)) != 0;

    PlatformCpuCaps {
        has_apic,
        has_x2apic,
        has_pat,
        pat_pa3_is_uc,
        has_tsc,
        has_rdtscp,
        has_invariant_tsc,
        has_tsc_deadline,
        crystal_tsc_hz,
        nominal_base_mhz,
        apic_base_phys: s.apic_base_msr & 0x000F_FFFF_FFFF_F000,
        apic_enabled: (s.apic_base_msr & IA32_APIC_BASE_EN) != 0,
        apic_is_bsp: (s.apic_base_msr & IA32_APIC_BASE_BSP) != 0,
        apic_x2apic_active: (s.apic_base_msr & IA32_APIC_BASE_EXTD) != 0,
        smep_supported,
        smap_supported,
    }
}

/// Validates that hardware supports single-core xAPIC MMIO mapped via `PA3 = UC`.
pub const fn validate_xapic_caps(
    caps: &PlatformCpuCaps,
    madt_lapic_phys: u64,
) -> Result<(), ApicError> {
    if !caps.has_apic {
        return Err(ApicError::ApicNotSupported);
    }
    if !caps.apic_enabled {
        return Err(ApicError::ApicDisabled);
    }
    if !caps.apic_is_bsp {
        return Err(ApicError::NotBootstrapProcessor);
    }
    if caps.apic_x2apic_active {
        return Err(ApicError::X2ApicActiveUnsupported);
    }
    if !caps.pat_pa3_is_uc {
        return Err(ApicError::PatPa3NotUncacheable);
    }
    if caps.apic_base_phys != madt_lapic_phys {
        return Err(ApicError::BaseMismatch);
    }
    Ok(())
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
fn rdmsr(msr: u32) -> u64 {
    let lo: u32;
    let hi: u32;
    // SAFETY: Caller verified feature presence for `msr` in ring 0.
    unsafe {
        core::arch::asm!(
            "rdmsr",
            in("ecx") msr,
            out("eax") lo,
            out("edx") hi,
            options(nomem, nostack, preserves_flags),
        );
    }
    ((hi as u64) << 32) | (lo as u64)
}

/// Probes the running CPU for APIC, x2APIC, PAT, TSC, and read-only SMEP/SMAP capabilities.
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub fn probe_platform_cpu_caps() -> PlatformCpuCaps {
    use core::arch::x86_64::{__cpuid, __cpuid_count};
    let l0 = __cpuid(0);
    let max_basic = l0.eax;
    let l_ext0 = __cpuid(0x8000_0000);
    let max_ext = l_ext0.eax;
    let l1 = if max_basic >= 1 {
        __cpuid(1)
    } else {
        core::arch::x86_64::CpuidResult {
            eax: 0,
            ebx: 0,
            ecx: 0,
            edx: 0,
        }
    };
    let l7 = if max_basic >= 7 {
        __cpuid_count(7, 0)
    } else {
        core::arch::x86_64::CpuidResult {
            eax: 0,
            ebx: 0,
            ecx: 0,
            edx: 0,
        }
    };
    let l15 = if max_basic >= 0x15 {
        __cpuid(0x15)
    } else {
        core::arch::x86_64::CpuidResult {
            eax: 0,
            ebx: 0,
            ecx: 0,
            edx: 0,
        }
    };
    let l16 = if max_basic >= 0x16 {
        __cpuid(0x16)
    } else {
        core::arch::x86_64::CpuidResult {
            eax: 0,
            ebx: 0,
            ecx: 0,
            edx: 0,
        }
    };
    let le1 = if max_ext >= 0x8000_0001 {
        __cpuid(0x8000_0001)
    } else {
        core::arch::x86_64::CpuidResult {
            eax: 0,
            ebx: 0,
            ecx: 0,
            edx: 0,
        }
    };
    let le7 = if max_ext >= 0x8000_0007 {
        __cpuid(0x8000_0007)
    } else {
        core::arch::x86_64::CpuidResult {
            eax: 0,
            ebx: 0,
            ecx: 0,
            edx: 0,
        }
    };
    let has_apic = max_basic >= 1 && (l1.edx & (1 << 9)) != 0;
    let has_pat = max_basic >= 1 && (l1.edx & (1 << 16)) != 0;
    let apic_base_msr = if has_apic {
        rdmsr(MSR_IA32_APIC_BASE)
    } else {
        0
    };
    let pat_msr = if has_pat { rdmsr(MSR_IA32_PAT) } else { 0 };
    parse_platform_cpu_caps(&PlatformCpuSnapshot {
        max_basic_leaf: max_basic,
        max_ext_leaf: max_ext,
        leaf1_edx: l1.edx,
        leaf1_ecx: l1.ecx,
        leaf7_ebx: l7.ebx,
        leaf15_eax: l15.eax,
        leaf15_ebx: l15.ebx,
        leaf15_ecx: l15.ecx,
        leaf16_eax: l16.eax,
        ext1_edx: le1.edx,
        ext7_edx: le7.edx,
        apic_base_msr,
        pat_msr,
    })
}

/// 32-bit MMIO access trait for host-testable LAPIC/IOAPIC drivers.
pub trait Mmio32 {
    fn read_u32(&self, offset: usize) -> u32;
    fn write_u32(&self, offset: usize, val: u32);
}

/// Volatile 32-bit MMIO window over a VMM-mapped Strong Uncacheable (`UC`) page.
pub struct X86Mmio32 {
    base_va: usize,
}

impl X86Mmio32 {
    /// # Safety
    /// `base_va` must point to a mapped 4 KiB Strong Uncacheable (`UC`), supervisor-only
    /// MMIO page that stays mapped for the lifetime of this handle.
    pub const unsafe fn new(base_va: usize) -> Self {
        Self { base_va }
    }
}

impl Mmio32 for X86Mmio32 {
    fn read_u32(&self, offset: usize) -> u32 {
        debug_assert!(offset + 4 <= 4096 && offset.is_multiple_of(4));
        // SAFETY: `base_va` is a mapped 4 KiB UC MMIO page and `offset` is bounded and aligned.
        unsafe { core::ptr::read_volatile((self.base_va + offset) as *const u32) }
    }

    fn write_u32(&self, offset: usize, val: u32) {
        debug_assert!(offset + 4 <= 4096 && offset.is_multiple_of(4));
        // SAFETY: `base_va` is a mapped 4 KiB UC MMIO page and `offset` is bounded and aligned.
        unsafe { core::ptr::write_volatile((self.base_va + offset) as *mut u32, val) }
    }
}

/// Single-core Local APIC (xAPIC MMIO) controller.
pub struct LocalApic<M: Mmio32> {
    mmio: M,
}

impl<M: Mmio32> LocalApic<M> {
    pub const fn new(mmio: M) -> Self {
        Self { mmio }
    }

    /// Enables the Local APIC with masked LVT entries and sets TPR = 0.
    pub fn init(&self, spurious_vec: u8, error_vec: u8) -> Result<(), ApicError> {
        if (spurious_vec & 0x0F) != 0x0F || spurious_vec < 0x20 {
            return Err(ApicError::InvalidSpuriousVector);
        }
        if error_vec < 0x20 {
            return Err(ApicError::InvalidErrorVector);
        }
        self.mmio.write_u32(LAPIC_REG_TPR, 0);
        self.mmio.write_u32(LAPIC_REG_LVT_TIMER, LVT_MASK);
        self.mmio.write_u32(LAPIC_REG_LVT_LINT0, LVT_MASK);
        self.mmio.write_u32(LAPIC_REG_LVT_LINT1, LVT_MASK);
        self.mmio
            .write_u32(LAPIC_REG_LVT_ERROR, (error_vec as u32) | LVT_MASK);
        // Clear pending ESR errors (write-then-read per Intel SDM Vol. 3A §12.5.3).
        self.mmio.write_u32(LAPIC_REG_ESR, 0);
        let _ = self.mmio.read_u32(LAPIC_REG_ESR);
        self.mmio
            .write_u32(LAPIC_REG_SVR, SVR_ENABLE | (spurious_vec as u32));
        // Unmask Error LVT once SVR is active.
        self.mmio.write_u32(LAPIC_REG_LVT_ERROR, error_vec as u32);
        Ok(())
    }

    /// Configures Local APIC `LINT0`/`LINT1` NMI delivery from validated MADT Type 4 entries
    /// (ACPI 6.5 §5.2.12.7). Preserves hardware NMI reachability (e.g. `IST2` emergency handler).
    pub fn configure_nmi_entries(
        &self,
        nmis: &[Option<super::acpi::LapicNmiEntry>],
        lapics: &[Option<super::acpi::LapicEntry>],
    ) {
        let local_id = self.read_id();
        for nmi in nmis.iter().flatten() {
            // MADT Type 4 carries an ACPI Processor UID, not a Local APIC ID.
            // Resolve the UID through an enabled MADT Type 0 entry before targeting this LAPIC.
            let targets_local = nmi.acpi_processor_uid == 0xFF
                || {
                    let mut matches = lapics.iter().flatten().filter(|entry| {
                        entry.acpi_processor_uid == nmi.acpi_processor_uid
                            && (entry.flags & 1) != 0
                    });
                    matches
                        .next()
                        .is_some_and(|entry| {
                            entry.apic_id == local_id && matches.next().is_none()
                        })
                };
            if !targets_local {
                continue;
            }
            let reg = match nmi.lint {
                0 => LAPIC_REG_LVT_LINT0,
                1 => LAPIC_REG_LVT_LINT1,
                _ => continue,
            };
            let mut val = LVT_DELIVERY_NMI;
            if matches!(nmi.polarity, super::acpi::Polarity::ActiveLow) {
                val |= LVT_POLARITY_LOW;
            }
            if matches!(nmi.trigger, super::acpi::TriggerMode::Level) {
                val |= LVT_TRIGGER_LEVEL;
            }
            self.mmio.write_u32(reg, val);
        }
    }

    pub fn read_id(&self) -> u8 {
        (self.mmio.read_u32(LAPIC_REG_ID) >> 24) as u8
    }

    pub fn read_version(&self) -> u32 {
        self.mmio.read_u32(LAPIC_REG_VER)
    }

    pub fn clear_and_read_esr(&self) -> u32 {
        self.mmio.write_u32(LAPIC_REG_ESR, 0);
        self.mmio.read_u32(LAPIC_REG_ESR)
    }

    pub fn send_eoi(&self) {
        self.mmio.write_u32(LAPIC_REG_EOI, 0);
    }

    pub fn stop_timer(&self) {
        self.mmio.write_u32(LAPIC_REG_LVT_TIMER, LVT_MASK);
        self.mmio.write_u32(LAPIC_REG_TIMER_INIT, 0);
    }

    /// Starts one-shot timer with divide-by-16 (`0x03`) for calibration.
    pub fn arm_timer_oneshot_masked(&self, initial_count: u32) {
        self.mmio.write_u32(LAPIC_REG_TIMER_DIV, 0x03); // divide by 16
        self.mmio.write_u32(LAPIC_REG_LVT_TIMER, LVT_MASK);
        self.mmio.write_u32(LAPIC_REG_TIMER_INIT, initial_count);
    }

    pub fn read_timer_current(&self) -> u32 {
        self.mmio.read_u32(LAPIC_REG_TIMER_CUR)
    }

    /// Starts periodic APIC timer on `vector` with divide-by-16 (`0x03`).
    pub fn arm_timer_periodic(&self, vector: u8, initial_count: u32) -> Result<(), ApicError> {
        if vector < 0x20 {
            return Err(ApicError::InvalidTimerVector);
        }
        if initial_count == 0 {
            return Err(ApicError::ZeroInitialCount);
        }
        self.mmio.write_u32(LAPIC_REG_TIMER_DIV, 0x03);
        self.mmio
            .write_u32(LAPIC_REG_LVT_TIMER, LVT_MODE_PERIODIC | (vector as u32));
        self.mmio.write_u32(LAPIC_REG_TIMER_INIT, initial_count);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::RefCell;

    struct MockMmio(RefCell<[u32; 1024]>);
    impl MockMmio {
        fn new() -> Self {
            Self(RefCell::new([0; 1024]))
        }
    }
    impl Mmio32 for MockMmio {
        fn read_u32(&self, offset: usize) -> u32 {
            self.0.borrow()[offset / 4]
        }
        fn write_u32(&self, offset: usize, val: u32) {
            self.0.borrow_mut()[offset / 4] = val;
        }
    }

    #[test]
    fn platform_caps_and_lapic_validation() {
        let base_snap = PlatformCpuSnapshot {
            max_basic_leaf: 0x16,
            max_ext_leaf: 0x8000_0007,
            leaf1_edx: (1 << 9) | (1 << 16) | (1 << 4),
            leaf1_ecx: (1 << 21) | (1 << 24),
            leaf7_ebx: (1 << 7) | (1 << 20),
            leaf15_eax: 2,
            leaf15_ebx: 200,
            leaf15_ecx: 25_000_000,
            leaf16_eax: 2500,
            ext1_edx: 1 << 27,
            ext7_edx: 1 << 8,
            apic_base_msr: 0xFEE0_0000 | IA32_APIC_BASE_EN | IA32_APIC_BASE_BSP,
            pat_msr: 0x0007_0406_0007_0406,
        };
        let caps = parse_platform_cpu_caps(&base_snap);
        assert!(caps.has_apic && caps.has_x2apic && caps.pat_pa3_is_uc);
        assert!(caps.has_invariant_tsc && caps.has_tsc_deadline);
        assert_eq!(caps.crystal_tsc_hz, Some(2_500_000_000));
        assert_eq!(caps.nominal_base_mhz, Some(2500));
        assert!(caps.smep_supported && caps.smap_supported);
        assert_eq!(validate_xapic_caps(&caps, 0xFEE0_0000), Ok(()));
        assert_eq!(
            validate_xapic_caps(&caps, 0xFEE1_0000),
            Err(ApicError::BaseMismatch)
        );

        let mut x2 = base_snap;
        x2.apic_base_msr |= IA32_APIC_BASE_EXTD;
        assert_eq!(
            validate_xapic_caps(&parse_platform_cpu_caps(&x2), 0xFEE0_0000),
            Err(ApicError::X2ApicActiveUnsupported)
        );

        let mut bad_pat = base_snap;
        bad_pat.pat_msr = 0x0007_0406_0607_0406; // PA3 = WB (0x06) instead of UC (0x00)
        assert_eq!(
            validate_xapic_caps(&parse_platform_cpu_caps(&bad_pat), 0xFEE0_0000),
            Err(ApicError::PatPa3NotUncacheable)
        );

        let mock = MockMmio::new();
        mock.write_u32(LAPIC_REG_ID, 0x2A00_0000);
        let lapic = LocalApic::new(mock);
        assert_eq!(
            lapic.init(0xF0, 0xFE),
            Err(ApicError::InvalidSpuriousVector)
        );
        assert_eq!(lapic.init(0xFF, 0x10), Err(ApicError::InvalidErrorVector));
        assert_eq!(lapic.init(0xFF, 0xFE), Ok(()));
        let lapic_entries = [
            Some(super::super::acpi::LapicEntry {
                acpi_processor_uid: 7,
                apic_id: 0x2A,
                flags: 1,
            }),
            Some(super::super::acpi::LapicEntry {
                acpi_processor_uid: 8,
                apic_id: 0x2A,
                flags: 1,
            }),
        ];
        lapic.configure_nmi_entries(
            &[Some(super::super::acpi::LapicNmiEntry {
                acpi_processor_uid: 7,
                polarity: super::super::acpi::Polarity::ActiveHigh,
                trigger: super::super::acpi::TriggerMode::Edge,
                lint: 1,
            })],
            &lapic_entries,
        );
        assert_eq!(lapic.mmio.read_u32(LAPIC_REG_LVT_LINT1), LVT_DELIVERY_NMI);
        // UID 8 must not be treated as APIC ID 8 (or accidentally match this LAPIC).
        lapic.configure_nmi_entries(
            &[Some(super::super::acpi::LapicNmiEntry {
                acpi_processor_uid: 8,
                polarity: super::super::acpi::Polarity::ActiveHigh,
                trigger: super::super::acpi::TriggerMode::Edge,
                lint: 0,
            })],
            &lapic_entries,
        );
        assert_eq!(lapic.mmio.read_u32(LAPIC_REG_LVT_LINT0), LVT_MASK);
        lapic.configure_nmi_entries(
            &[Some(super::super::acpi::LapicNmiEntry {
                acpi_processor_uid: 0xFF,
                polarity: super::super::acpi::Polarity::ActiveHigh,
                trigger: super::super::acpi::TriggerMode::Edge,
                lint: 0,
            })],
            &lapic_entries,
        );
        assert_eq!(lapic.mmio.read_u32(LAPIC_REG_LVT_LINT0), LVT_DELIVERY_NMI);
        assert_eq!(
            lapic.arm_timer_periodic(0x10, 100),
            Err(ApicError::InvalidTimerVector)
        );
        assert_eq!(
            lapic.arm_timer_periodic(0xEC, 0),
            Err(ApicError::ZeroInitialCount)
        );
        assert_eq!(lapic.arm_timer_periodic(0xEC, 12345), Ok(()));
    }
}
