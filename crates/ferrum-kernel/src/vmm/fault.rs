// SPDX-License-Identifier: GPL-2.0-or-later

//! Page-fault (`#PF`, vector 14) classification (`AC-03`).
//!
//! No demand paging, automatic stack growth, COW, or Ring 3 recovery is
//! implemented in WP-05; all `#PF` events classify the fault and halt via
//! the WP-02 fatal exception path.

pub const PF_ERR_PRESENT: u64 = 1 << 0;
pub const PF_ERR_WRITE: u64 = 1 << 1;
pub const PF_ERR_USER: u64 = 1 << 2;
pub const PF_ERR_RSVD: u64 = 1 << 3;
pub const PF_ERR_INSTR_FETCH: u64 = 1 << 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageFaultClass {
    NotPresent,
    ProtectionViolation,
    ReservedBitViolation,
    NonCanonicalAccess,
    UnsupportedUserMapping,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageFaultInfo {
    pub class: PageFaultClass,
    pub cr2: u64,
    pub error_code: u64,
    pub is_write: bool,
    pub is_user: bool,
    pub is_exec: bool,
}

pub const fn is_canonical_addr(addr: u64) -> bool {
    addr <= 0x0000_7FFF_FFFF_FFFF || addr >= 0xFFFF_8000_0000_0000
}

/// Classifies an x86_64 `#PF` using its hardware error code and `CR2` fault address.
pub const fn classify_page_fault(error_code: u64, cr2: u64) -> PageFaultInfo {
    let is_present = (error_code & PF_ERR_PRESENT) != 0;
    let is_write = (error_code & PF_ERR_WRITE) != 0;
    let is_user = (error_code & PF_ERR_USER) != 0;
    let is_rsvd = (error_code & PF_ERR_RSVD) != 0;
    let is_exec = (error_code & PF_ERR_INSTR_FETCH) != 0;

    let class = if !is_canonical_addr(cr2) {
        PageFaultClass::NonCanonicalAccess
    } else if is_rsvd {
        PageFaultClass::ReservedBitViolation
    } else if !is_present {
        if is_user {
            PageFaultClass::UnsupportedUserMapping
        } else {
            PageFaultClass::NotPresent
        }
    } else {
        PageFaultClass::ProtectionViolation
    };

    PageFaultInfo {
        class,
        cr2,
        error_code,
        is_write,
        is_user,
        is_exec,
    }
}

#[cfg(target_arch = "x86_64")]
pub fn read_cr2() -> u64 {
    let val: u64;
    // SAFETY: Reading CR2 in ring 0 is non-mutating.
    unsafe {
        core::arch::asm!("mov {}, cr2", out(reg) val, options(nomem, nostack, preserves_flags));
    }
    val
}
