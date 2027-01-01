// SPDX-License-Identifier: GPL-2.0-or-later

//! Single-core I/O APIC driver (`WP-14`, Intel 82093AA I/O APIC specification).
//!
//! All redirection table entries (RTEs) are initialized masked and validated on readback;
//! routes remain masked until their handler and destination state are ready.

use super::acpi::{Polarity, TriggerMode};
use super::apic::Mmio32;

const IOREGSEL: usize = 0x00;
const IOWIN: usize = 0x10;

const IOAPIC_REG_VER: u32 = 0x01;
const IOAPIC_REG_REDTBL_BASE: u32 = 0x10;

const RTE_MASK: u64 = 1 << 16;
const RTE_POLARITY_LOW: u64 = 1 << 13;
const RTE_TRIGGER_LEVEL: u64 = 1 << 15;
const RTE_VECTOR_MASK: u64 = 0xFF;
const RTE_DESTINATION_MASK: u64 = 0xFF << 56;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IoApicError {
    InvalidEntryCount,
    InvalidGsi,
    InvalidGsiRange,
    OverlappingGsiRanges,
    InvalidVector,
    ReadbackFailed,
}

pub struct IoApic<M: Mmio32> {
    mmio: M,
    gsi_base: u32,
    entry_count: u8,
}

impl<M: Mmio32> IoApic<M> {
    pub const fn new(mmio: M, gsi_base: u32) -> Self {
        Self {
            mmio,
            gsi_base,
            entry_count: 0,
        }
    }

    fn read_reg(&self, reg: u32) -> u32 {
        self.mmio.write_u32(IOREGSEL, reg);
        self.mmio.read_u32(IOWIN)
    }

    fn write_reg(&self, reg: u32, val: u32) {
        self.mmio.write_u32(IOREGSEL, reg);
        self.mmio.write_u32(IOWIN, val);
    }

    fn read_rte(&self, idx: u8) -> u64 {
        let lo = self.read_reg(IOAPIC_REG_REDTBL_BASE + (idx as u32) * 2) as u64;
        let hi = self.read_reg(IOAPIC_REG_REDTBL_BASE + (idx as u32) * 2 + 1) as u64;
        (hi << 32) | lo
    }

    fn write_rte(&self, idx: u8, rte: u64) {
        let base = IOAPIC_REG_REDTBL_BASE + (idx as u32) * 2;
        self.write_reg(base, rte as u32);
        self.write_reg(base + 1, (rte >> 32) as u32);
    }

    /// Reads `IOAPICVER`, validates entry count (`1..=240`), masks every RTE, and verifies readback.
    pub fn init_and_mask_all(&mut self) -> Result<u8, IoApicError> {
        let ver = self.read_reg(IOAPIC_REG_VER);
        let max_redir = ((ver >> 16) & 0xFF) as u8;
        let count = max_redir
            .checked_add(1)
            .ok_or(IoApicError::InvalidEntryCount)?;
        if count == 0 || count > 240 {
            return Err(IoApicError::InvalidEntryCount);
        }
        self.entry_count = count;
        for idx in 0..count {
            let masked = self.read_rte(idx) | RTE_MASK;
            self.write_rte(idx, masked);
            if (self.read_rte(idx) & RTE_MASK) == 0 {
                return Err(IoApicError::ReadbackFailed);
            }
        }
        Ok(count)
    }

    pub const fn entry_count(&self) -> u8 {
        self.entry_count
    }

    /// Programs an IOAPIC redirection entry in physical destination mode (kept masked unless
    /// `unmask == true` after handler and vector ownership are established).
    pub fn configure_gsi(
        &self,
        gsi: u32,
        vector: u8,
        dest_apic_id: u8,
        polarity: Polarity,
        trigger: TriggerMode,
        unmask: bool,
    ) -> Result<(), IoApicError> {
        if !(crate::irq::VECTOR_IOAPIC_BASE..crate::irq::VECTOR_IOAPIC_END).contains(&vector) {
            return Err(IoApicError::InvalidVector);
        }
        let Some(rel) = gsi.checked_sub(self.gsi_base) else {
            return Err(IoApicError::InvalidGsi);
        };
        if rel >= self.entry_count as u32 {
            return Err(IoApicError::InvalidGsi);
        }
        let mut rte = (vector as u64) | ((dest_apic_id as u64) << 56);
        if matches!(polarity, Polarity::ActiveLow) {
            rte |= RTE_POLARITY_LOW;
        }
        if matches!(trigger, TriggerMode::Level) {
            rte |= RTE_TRIGGER_LEVEL;
        }
        if !unmask {
            rte |= RTE_MASK;
        }

        // Never expose a partially updated destination: first mask the existing entry,
        // then program the high destination dword, and only then publish the final low dword.
        let idx = rel as u8;
        let base = IOAPIC_REG_REDTBL_BASE + (idx as u32) * 2;
        let old_low = self.read_reg(base);
        self.write_reg(base, old_low | (RTE_MASK as u32));
        if (self.read_reg(base) & (RTE_MASK as u32)) == 0 {
            return Err(IoApicError::ReadbackFailed);
        }
        self.write_reg(base + 1, (rte >> 32) as u32);

        // Verify the destination while the old low dword is still masked. If the high-dword
        // write did not take effect, return without ever publishing an unmasked low dword.
        let expected_destination = (rte >> 32) as u32;
        if self.read_reg(base + 1) != expected_destination {
            return Err(IoApicError::ReadbackFailed);
        }

        // Publish and verify the complete route while masked. Only after every field matches
        // may the mask bit be cleared as a separate final operation.
        let masked_rte = rte | RTE_MASK;
        self.write_reg(base, masked_rte as u32);
        let masked_readback = self.read_rte(idx);
        let verify_mask = RTE_MASK
            | RTE_POLARITY_LOW
            | RTE_TRIGGER_LEVEL
            | RTE_VECTOR_MASK
            | RTE_DESTINATION_MASK;
        if (masked_readback & verify_mask) != (masked_rte & verify_mask) {
            return Err(IoApicError::ReadbackFailed);
        }

        if unmask {
            self.write_reg(base, rte as u32);
            let readback = self.read_rte(idx);
            if (readback & verify_mask) != (rte & verify_mask) {
                // Best-effort fail-closed recovery: retain the just-observed fields but force
                // the route masked before reporting the failed unmask publication.
                self.write_reg(base, readback as u32 | RTE_MASK as u32);
                let _ = self.read_reg(base);
                return Err(IoApicError::ReadbackFailed);
            }
        }
        Ok(())
    }

    pub fn is_masked(&self, gsi: u32) -> Result<bool, IoApicError> {
        let Some(rel) = gsi.checked_sub(self.gsi_base) else {
            return Err(IoApicError::InvalidGsi);
        };
        if rel >= self.entry_count as u32 {
            return Err(IoApicError::InvalidGsi);
        }
        Ok((self.read_rte(rel as u8) & RTE_MASK) != 0)
    }
}

/// Initializes every present controller, proves all RTEs masked, then rejects invalid
/// or overlapping GSI ranges. Callers must not switch interrupt-controller ownership on error.
pub fn init_and_mask_ioapic_set<M: Mmio32, const N: usize>(
    ioapics: &mut [Option<IoApic<M>>; N],
) -> Result<[u8; N], IoApicError> {
    let mut counts = [0u8; N];
    for (idx, ioapic) in ioapics.iter_mut().enumerate() {
        if let Some(controller) = ioapic.as_mut() {
            counts[idx] = controller.init_and_mask_all()?;
        }
    }

    for left in 0..N {
        let Some(left_controller) = ioapics[left].as_ref() else {
            continue;
        };
        let left_count = counts[left] as u32;
        let left_end = left_controller
            .gsi_base
            .checked_add(left_count)
            .ok_or(IoApicError::InvalidGsiRange)?;
        if left_count == 0 {
            return Err(IoApicError::InvalidGsiRange);
        }
        for right in (left + 1)..N {
            let Some(right_controller) = ioapics[right].as_ref() else {
                continue;
            };
            let right_count = counts[right] as u32;
            let right_end = right_controller
                .gsi_base
                .checked_add(right_count)
                .ok_or(IoApicError::InvalidGsiRange)?;
            if right_count == 0 {
                return Err(IoApicError::InvalidGsiRange);
            }
            if left_controller.gsi_base < right_end && right_controller.gsi_base < left_end {
                return Err(IoApicError::OverlappingGsiRanges);
            }
        }
    }
    Ok(counts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::RefCell;
    use std::vec::Vec;

    struct MockIoApic {
        sel: RefCell<u32>,
        regs: RefCell<[u32; 64]>,
        writes: RefCell<Vec<(u32, u32)>>,
        ignored_write_reg: RefCell<Option<u32>>,
    }
    impl MockIoApic {
        fn new(max_redir: u8) -> Self {
            let mut regs = [0u32; 64];
            regs[1] = (max_redir as u32) << 16;
            Self {
                sel: RefCell::new(0),
                regs: RefCell::new(regs),
                writes: RefCell::new(Vec::new()),
                ignored_write_reg: RefCell::new(None),
            }
        }

        fn ignore_writes_to(&self, reg: u32) {
            *self.ignored_write_reg.borrow_mut() = Some(reg);
        }
    }
    impl Mmio32 for MockIoApic {
        fn read_u32(&self, offset: usize) -> u32 {
            if offset == IOWIN {
                let r = *self.sel.borrow() as usize;
                self.regs.borrow().get(r).copied().unwrap_or(0)
            } else {
                *self.sel.borrow()
            }
        }
        fn write_u32(&self, offset: usize, val: u32) {
            if offset == IOREGSEL {
                *self.sel.borrow_mut() = val;
            } else {
                let selected = *self.sel.borrow();
                self.writes.borrow_mut().push((selected, val));
                let r = selected as usize;
                if *self.ignored_write_reg.borrow() != Some(selected)
                    && let Some(slot) = self.regs.borrow_mut().get_mut(r)
                {
                    *slot = val;
                }
            }
        }
    }

    #[test]
    fn ioapic_masks_all_and_validates_routes() {
        let mut bad = IoApic::new(MockIoApic::new(255), 0);
        assert_eq!(bad.init_and_mask_all(), Err(IoApicError::InvalidEntryCount));

        let mut ioapic = IoApic::new(MockIoApic::new(23), 0);
        assert_eq!(ioapic.init_and_mask_all(), Ok(24));
        for gsi in 0..24 {
            assert_eq!(ioapic.is_masked(gsi), Ok(true));
        }
        assert_eq!(
            ioapic.configure_gsi(2, 0x20, 0, Polarity::ActiveHigh, TriggerMode::Edge, false),
            Err(IoApicError::InvalidVector)
        );
        assert_eq!(
            ioapic.configure_gsi(99, 0x30, 0, Polarity::ActiveHigh, TriggerMode::Edge, false),
            Err(IoApicError::InvalidGsi)
        );
        assert_eq!(
            ioapic.configure_gsi(
                2,
                0x30,
                0x2A,
                Polarity::ActiveLow,
                TriggerMode::Level,
                false
            ),
            Ok(())
        );
        assert_eq!(ioapic.is_masked(2), Ok(true));
        let masked_rte = ioapic.read_rte(2);
        assert_eq!((masked_rte >> 56) as u8, 0x2A);
        assert_ne!(masked_rte & RTE_POLARITY_LOW, 0);
        assert_ne!(masked_rte & RTE_TRIGGER_LEVEL, 0);

        ioapic.mmio.writes.borrow_mut().clear();
        assert_eq!(
            ioapic.configure_gsi(2, 0x31, 0x17, Polarity::ActiveHigh, TriggerMode::Edge, true),
            Ok(())
        );
        assert_eq!(ioapic.is_masked(2), Ok(false));
        let writes = ioapic.mmio.writes.borrow();
        let tail = &writes[writes.len() - 4..];
        assert_eq!(tail[0].0, IOAPIC_REG_REDTBL_BASE + 4);
        assert_ne!(tail[0].1 & (RTE_MASK as u32), 0);
        assert_eq!(tail[1].0, IOAPIC_REG_REDTBL_BASE + 5);
        assert_eq!(tail[2].0, IOAPIC_REG_REDTBL_BASE + 4);
        assert_ne!(tail[2].1 & (RTE_MASK as u32), 0);
        assert_eq!(tail[3].0, IOAPIC_REG_REDTBL_BASE + 4);
        assert_eq!(tail[3].1 & (RTE_MASK as u32), 0);
        let unmasked_rte = ioapic.read_rte(2);
        assert_eq!((unmasked_rte >> 56) as u8, 0x17);
        assert_eq!((unmasked_rte & RTE_VECTOR_MASK) as u8, 0x31);
    }

    #[test]
    fn ioapic_destination_readback_failure_never_unmasks_route() {
        let mut ioapic = IoApic::new(MockIoApic::new(23), 0);
        assert_eq!(ioapic.init_and_mask_all(), Ok(24));
        let target = IOAPIC_REG_REDTBL_BASE + 5;
        ioapic.mmio.ignore_writes_to(target);

        assert_eq!(
            ioapic.configure_gsi(2, 0x31, 0x17, Polarity::ActiveHigh, TriggerMode::Edge, true),
            Err(IoApicError::ReadbackFailed)
        );
        assert_eq!(ioapic.is_masked(2), Ok(true));
    }

    #[test]
    fn ioapic_low_dword_publish_failure_does_not_unmask_route() {
        let mut ioapic = IoApic::new(MockIoApic::new(23), 0);
        assert_eq!(ioapic.init_and_mask_all(), Ok(24));
        ioapic.mmio.ignore_writes_to(IOAPIC_REG_REDTBL_BASE + 4);

        assert_eq!(
            ioapic.configure_gsi(2, 0x31, 0x17, Polarity::ActiveHigh, TriggerMode::Edge, true),
            Err(IoApicError::ReadbackFailed)
        );
        assert_eq!(ioapic.is_masked(2), Ok(true));
    }

    #[test]
    fn ioapic_set_rejects_overlap_and_fails_closed_on_second_controller() {
        let mut overlapping = [
            Some(IoApic::new(MockIoApic::new(23), 0)),
            Some(IoApic::new(MockIoApic::new(23), 16)),
        ];
        assert_eq!(
            init_and_mask_ioapic_set(&mut overlapping),
            Err(IoApicError::OverlappingGsiRanges)
        );
        assert!(overlapping.iter().flatten().all(|io| {
            (0..io.entry_count() as u32).all(|rel| io.is_masked(io.gsi_base + rel) == Ok(true))
        }));

        let first = IoApic::new(MockIoApic::new(23), 0);
        let second_mmio = MockIoApic::new(23);
        second_mmio.ignore_writes_to(IOAPIC_REG_REDTBL_BASE);
        let second = IoApic::new(second_mmio, 24);
        let mut failing = [Some(first), Some(second)];
        assert_eq!(
            init_and_mask_ioapic_set(&mut failing),
            Err(IoApicError::ReadbackFailed)
        );
    }

    #[test]
    fn ioapic_set_accepts_adjacent_non_overlapping_ranges() {
        let mut controllers = [
            Some(IoApic::new(MockIoApic::new(23), 0)),
            Some(IoApic::new(MockIoApic::new(23), 24)),
        ];
        assert_eq!(init_and_mask_ioapic_set(&mut controllers), Ok([24, 24]));
    }
}
