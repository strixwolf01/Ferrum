// SPDX-License-Identifier: GPL-2.0-or-later

//! Single-core x86_64 platform foundations (`WP-14`, `PLAT-001`, `IRQ-001`, `IRQ-002`, `TIME-001`):
//! - bounded, defensive ACPI RSDP / XSDT / RSDT / MADT discovery and parsing;
//! - Local APIC (xAPIC MMIO) initialization, EOI, error, spurious, and timer control;
//! - I/O APIC masked-by-default initialization and validated GSI routing;
//! - PIT Channel 2 reference window calibration for LAPIC timer and Invariant TSC assessment.
//!
//! Single-core only: no AP bring-up, no SMP locking, no SMEP/SMAP activation.

pub mod acpi;
pub mod apic;
pub mod ioapic;
pub mod timer;

pub use acpi::{
    AcpiError, AcpiPhysReader, ClosureAcpiReader, IoApicEntry, IsoEntry, LapicEntry, LapicNmiEntry,
    MAX_ACPI_TABLE_BYTES, MAX_IOAPICS, MAX_ISOS, MAX_LAPIC_NMIS, MAX_LAPICS, MAX_SDT_ENTRIES,
    MadtInfo, Polarity, TriggerMode, discover_madt, parse_madt, parse_rsdp, parse_rsdt_entries,
    parse_xsdt_entries,
};
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub use apic::probe_platform_cpu_caps;
pub use apic::{
    ApicError, IA32_APIC_BASE_BSP, IA32_APIC_BASE_EN, IA32_APIC_BASE_EXTD, LocalApic,
    MSR_IA32_APIC_BASE, MSR_IA32_PAT, Mmio32, PlatformCpuCaps, X86Mmio32, parse_platform_cpu_caps,
    validate_xapic_caps,
};
pub use ioapic::{init_and_mask_ioapic_set, IoApic, IoApicError};
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub use timer::X86PitCh2Io;
pub use timer::{PitCh2Io, TscAssessment, assess_and_calibrate_tsc, calibrate_lapic_timer};
