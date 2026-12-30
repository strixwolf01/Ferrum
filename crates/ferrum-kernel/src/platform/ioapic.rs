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
        self.write_reg(base, rte as u32);

        let readback = self.read_rte(idx);
        let verify_mask =
            RTE_MASK | RTE_POLARITY_LOW | RTE_TRIGGER_LEVEL | RTE_VECTOR_MASK | RTE_DESTINATION_MASK;
        if (readback & verify_mask) != (rte & verify_mask) {
            return Err(IoApicError::ReadbackFailed);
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

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::RefCell;

    struct MockIoApic {
        sel: RefCell<u32>,
        regs: RefCell<[u32; 64]>,
        writes: RefCell<Vec<(u32, u32)>>,
    }
    impl MockIoApic {
        fn new(max_redir: u8) -> Self {
            let mut regs = [0u32; 64];
            regs[1] = (max_redir as u32) << 16;
            Self {
                sel: RefCell::new(0),
                regs: RefCell::new(regs),
                writes: RefCell::new(Vec::new()),
            }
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
                if let Some(slot) = self.regs.borrow_mut().get_mut(r) {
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
            ioapic.configure_gsi(2, 0x30, 0x2A, Polarity::ActiveLow, TriggerMode::Level, false),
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
        let tail = &writes[writes.len() - 3..];
        assert_eq!(tail[0].0, IOAPIC_REG_REDTBL_BASE + 4);
        assert_ne!(tail[0].1 & (RTE_MASK as u32), 0);
        assert_eq!(tail[1].0, IOAPIC_REG_REDTBL_BASE + 5);
        assert_eq!(tail[2].0, IOAPIC_REG_REDTBL_BASE + 4);
        assert_eq!(tail[2].1 & (RTE_MASK as u32), 0);
        let unmasked_rte = ioapic.read_rte(2);
        assert_eq!((unmasked_rte >> 56) as u8, 0x17);
        assert_eq!((unmasked_rte & RTE_VECTOR_MASK) as u8, 0x31);
    }
}
