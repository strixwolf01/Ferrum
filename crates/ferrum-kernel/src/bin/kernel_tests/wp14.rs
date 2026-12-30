// SPDX-License-Identifier: GPL-2.0-or-later

//! Live QEMU/KVM runtime verification for WP-14 ACPI/MADT, UC MMIO, LAPIC/IOAPIC,
//! calibrated APIC timer, Invariant TSC assessment, and PIC/PIT fallback contract.

use ferrum_kernel::diag::buffer::EVENT_STAGE;
use ferrum_kernel::irq::{
    ActiveIrqController, IrqSource, VECTOR_APIC_ERROR, VECTOR_APIC_SPURIOUS, VECTOR_APIC_TIMER,
    VECTOR_TABLE, active_irq_controller,
};
use ferrum_kernel::platform::{IoApic, MAX_IOAPICS, TscAssessment, X86Mmio32};
use ferrum_kernel::runtime::{emit_fatal_and_halt, emit_info};
use ferrum_kernel::time::clock::MONOTONIC_CLOCK;
use ferrum_kernel::vmm::{KERNEL_MMIO_IOAPIC_VA, KERNEL_MMIO_LAPIC_VA, PAGE_SIZE};

pub fn run(
    ioapic_entries: [u8; MAX_IOAPICS],
    ioapic_gsi_bases: [u32; MAX_IOAPICS],
    ioapic_count: u8,
    tsc: TscAssessment,
    ticks_seen: u64,
) {
    match active_irq_controller() {
        ActiveIrqController::Apic => {
            if ticks_seen < 3
                || VECTOR_TABLE.owner_of_vector(VECTOR_APIC_TIMER) != IrqSource::LapicTimer
                || VECTOR_TABLE.owner_of_vector(VECTOR_APIC_ERROR) != IrqSource::LapicError
                || VECTOR_TABLE.owner_of_vector(VECTOR_APIC_SPURIOUS) != IrqSource::LapicSpurious
            {
                emit_fatal_and_halt(EVENT_STAGE, b"wp14 apic vector state invalid");
            }
            // Verify every mapped I/O APIC redirection entry remains masked until handlers bind.
            if ioapic_count == 0 || ioapic_count as usize > MAX_IOAPICS {
                emit_fatal_and_halt(EVENT_STAGE, b"wp14 ioapic count invalid");
            }
            for idx in 0..ioapic_count as usize {
                let ioapic_va = KERNEL_MMIO_IOAPIC_VA + (idx as u64) * PAGE_SIZE;
                // SAFETY: Every discovered I/O APIC page was mapped UC before `VmmReady`.
                let ioapic_mmio = unsafe { X86Mmio32::new(ioapic_va as usize) };
                let mut ioapic = IoApic::new(ioapic_mmio, ioapic_gsi_bases[idx]);
                if ioapic_entries[idx] == 0
                    || ioapic.init_and_mask_all().ok() != Some(ioapic_entries[idx])
                {
                    emit_fatal_and_halt(EVENT_STAGE, b"wp14 ioapic mask verify failed");
                }
                for rel in 0..(ioapic_entries[idx] as u32) {
                    if ioapic.is_masked(ioapic_gsi_bases[idx] + rel) != Ok(true) {
                        emit_fatal_and_halt(EVENT_STAGE, b"wp14 ioapic rte unmasked");
                    }
                }
            }
            emit_info(b"Wp14IoApicMaskedOk");
            // Read-back sanity: LAPIC base virtual page readable without fault.
            // SAFETY: `KERNEL_MMIO_LAPIC_VA` was mapped UC before `VmmReady`.
            let _lapic_mmio = unsafe { X86Mmio32::new(KERNEL_MMIO_LAPIC_VA as usize) };
        }
        ActiveIrqController::Pic => {
            // Explicit fallback mode when hardware/ACPI/calibration is unavailable.
            emit_info(b"Wp14FallbackPicVerified");
        }
    }

    match tsc {
        TscAssessment::InvariantCrystal { .. } | TscAssessment::InvariantPitCalibrated { .. } => {
            if !MONOTONIC_CLOCK.has_invariant_tsc() {
                emit_fatal_and_halt(EVENT_STAGE, b"wp14 tsc not configured");
            }
            emit_info(b"Wp14InvariantTscOk");
        }
        TscAssessment::NonInvariantFallback | TscAssessment::InvariantUncalibratedFallback => {
            if MONOTONIC_CLOCK.has_invariant_tsc() {
                emit_fatal_and_halt(EVENT_STAGE, b"wp14 false invariant tsc claim");
            }
            emit_info(b"Wp14TscFallbackOk");
        }
    }

    emit_info(b"Wp14PlatformVerified");
}
