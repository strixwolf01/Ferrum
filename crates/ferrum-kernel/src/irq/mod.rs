// SPDX-License-Identifier: GPL-2.0-or-later

//! Interrupt architecture, vector-to-source ownership separation, deferred work,
//! and storm containment (`AC-06`).

pub mod deferred;
pub mod pic;
pub mod storm;

use core::sync::atomic::{AtomicU8, Ordering};

use pic::{PIC_IRQ_COUNT, PIC_VECTOR_OFFSET_MASTER};

pub const VECTOR_PIC_BASE: u8 = PIC_VECTOR_OFFSET_MASTER; // 32 (0x20)
pub const VECTOR_PIC_END: u8 = VECTOR_PIC_BASE + PIC_IRQ_COUNT; // 48 (0x30)

/// Explicit source ownership bound to an allocated external vector (`IRQ-002`).
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IrqSource {
    Unowned = 0,
    TimerTick = 1,
    SpuriousMaster = 2,
    SpuriousSlave = 3,
}

impl IrqSource {
    const fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::TimerTick,
            2 => Self::SpuriousMaster,
            3 => Self::SpuriousSlave,
            _ => Self::Unowned,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VectorAllocError {
    ReservedForExceptions,
    InvalidIrqLine,
    AlreadyOwned,
}

/// Separates physical IRQ source ownership from external vector numbers (`0x20..=0x2F`).
pub struct VectorTable {
    owners: [AtomicU8; PIC_IRQ_COUNT as usize],
}

impl VectorTable {
    pub const fn new() -> Self {
        Self {
            owners: [const { AtomicU8::new(IrqSource::Unowned as u8) }; PIC_IRQ_COUNT as usize],
        }
    }

    /// Allocates and binds `source` to `irq_line`, returning its IDT vector `0x20 + irq_line`.
    pub fn bind_pic_irq(&self, irq_line: u8, source: IrqSource) -> Result<u8, VectorAllocError> {
        if irq_line >= PIC_IRQ_COUNT {
            return Err(VectorAllocError::InvalidIrqLine);
        }
        let vector = VECTOR_PIC_BASE + irq_line;
        if vector < 32 {
            return Err(VectorAllocError::ReservedForExceptions);
        }
        if self.owners[irq_line as usize]
            .compare_exchange(
                IrqSource::Unowned as u8,
                source as u8,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
        {
            return Err(VectorAllocError::AlreadyOwned);
        }
        Ok(vector)
    }

    pub fn owner_of_irq(&self, irq_line: u8) -> IrqSource {
        if irq_line >= PIC_IRQ_COUNT {
            return IrqSource::Unowned;
        }
        IrqSource::from_u8(self.owners[irq_line as usize].load(Ordering::Acquire))
    }

    pub const fn vector_to_pic_irq(vector: u8) -> Option<u8> {
        if vector >= VECTOR_PIC_BASE && vector < VECTOR_PIC_END {
            Some(vector - VECTOR_PIC_BASE)
        } else {
            None
        }
    }
}

impl Default for VectorTable {
    fn default() -> Self {
        Self::new()
    }
}

pub static VECTOR_TABLE: VectorTable = VectorTable::new();

/// Reads current `RFLAGS.IF` bit (`true` if maskable interrupts are enabled).
#[cfg(target_arch = "x86_64")]
pub fn interrupts_enabled() -> bool {
    let rflags: u64;
    // SAFETY: Reading RFLAGS is non-mutating and safe in ring 0.
    // `pushfq; pop` accesses stack memory (`[rsp - 8]`), so `nomem` must not be set.
    unsafe {
        core::arch::asm!("pushfq; pop {}", out(reg) rflags, options(preserves_flags));
    }
    (rflags & (1 << 9)) != 0
}

/// Disables maskable interrupts (`cli`) and returns whether `IF` was previously set.
#[cfg(target_arch = "x86_64")]
pub fn save_and_disable_interrupts() -> bool {
    let rflags: u64;
    // SAFETY: Ring-0 RFLAGS capture immediately followed by `cli` (`pushfq; pop` accesses stack).
    unsafe {
        core::arch::asm!("pushfq; pop {}; cli", out(reg) rflags);
    }
    (rflags & (1 << 9)) != 0
}

/// Restores `IF` if `was_enabled` is `true`.
#[cfg(target_arch = "x86_64")]
pub fn restore_interrupts(was_enabled: bool) {
    if was_enabled {
        // SAFETY: Caller only passes true when restoring a previously active IF=1 state.
        unsafe {
            core::arch::asm!("sti", options(nomem, nostack));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vector_table_separates_exceptions_and_prevents_double_claim() {
        let vt = VectorTable::new();
        assert_eq!(vt.bind_pic_irq(0, IrqSource::TimerTick), Ok(0x20));
        assert_eq!(vt.owner_of_irq(0), IrqSource::TimerTick);
        assert_eq!(
            vt.bind_pic_irq(0, IrqSource::SpuriousMaster),
            Err(VectorAllocError::AlreadyOwned)
        );
        assert_eq!(
            vt.bind_pic_irq(16, IrqSource::TimerTick),
            Err(VectorAllocError::InvalidIrqLine)
        );
        assert_eq!(VectorTable::vector_to_pic_irq(31), None);
        assert_eq!(VectorTable::vector_to_pic_irq(32), Some(0));
        assert_eq!(VectorTable::vector_to_pic_irq(47), Some(15));
        assert_eq!(VectorTable::vector_to_pic_irq(48), None);
    }
}
