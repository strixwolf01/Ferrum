// SPDX-License-Identifier: GPL-2.0-or-later

//! Kernel-owned GDT and 64-bit TSS layout, descriptor encoding, and validation.

pub const KERNEL_CODE_SELECTOR: u16 = 0x28;
pub const KERNEL_DATA_SELECTOR: u16 = 0x30;
pub const KERNEL_TSS_SELECTOR: u16 = 0x38;
pub const TSS_SIZE: usize = 104;
pub const GDT_ENTRY_COUNT: usize = 9;

/// Architectural 64-bit Task State Segment (`104` bytes).
#[repr(C, packed)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tss64 {
    pub reserved0: u32,
    pub rsp0: u64,
    pub rsp1: u64,
    pub rsp2: u64,
    pub reserved1: u64,
    pub ist: [u64; 7],
    pub reserved2: u64,
    pub reserved3: u16,
    pub iopb_offset: u16,
}

const _: () = assert!(core::mem::size_of::<Tss64>() == TSS_SIZE);

/// Encodes a 16-byte 64-bit Available TSS GDT descriptor (`type = 0x9`, `P = 1`, `DPL = 0`).
pub const fn encode_tss_descriptor(tss_base: u64, tss_limit: u32) -> [u64; 2] {
    let limit_lo = (tss_limit as u64) & 0xffff;
    let limit_hi = ((tss_limit as u64) >> 16) & 0x0f;
    let base_0_15 = (tss_base & 0xffff) << 16;
    let base_16_23 = ((tss_base >> 16) & 0xff) << 32;
    let base_24_31 = ((tss_base >> 24) & 0xff) << 56;
    let access = 0x89u64 << 40; // Present=1, DPL=0, Type=9 (64-bit TSS Available)
    let flags = limit_hi << 48;
    let low = limit_lo | base_0_15 | access | flags | base_16_23 | base_24_31;
    let high = tss_base >> 32;
    [low, high]
}

/// Validates TSS stack pointers and deny-by-default I/O Permission Bitmap.
pub fn validate_tss(
    tss: &Tss64,
    expected_rsp0: u64,
    expected_ist1: u64,
    expected_ist2: u64,
    expected_ist3: u64,
) -> Result<(), &'static str> {
    let rsp0 = tss.rsp0;
    let ist = tss.ist;
    let iopb = tss.iopb_offset;
    if rsp0 != expected_rsp0 || rsp0 == 0 {
        return Err("TSS RSP0 mismatch");
    }
    if ist[0] != expected_ist1 || ist[1] != expected_ist2 || ist[2] != expected_ist3 {
        return Err("TSS IST1..3 mismatch");
    }
    if ist[3] != 0 || ist[4] != 0 || ist[5] != 0 || ist[6] != 0 {
        return Err("TSS unused IST slots must be zero");
    }
    if (iopb as usize) < TSS_SIZE {
        return Err("TSS I/O bitmap must deny all ports");
    }
    Ok(())
}

/// Validates the Kernel-owned GDT and TSS populated by `entry.S`.
#[cfg(all(target_arch = "x86_64", feature = "kernel-image"))]
pub fn validate_kernel_gdt_and_tss() -> Result<(), &'static str> {
    unsafe extern "C" {
        static _kernel_tss: Tss64;
        static _kernel_gdt: [u64; GDT_ENTRY_COUNT];
        static __entry_stack_top: u8;
        static __df_ist_top: u8;
        static __nmi_ist_top: u8;
        static __mc_ist_top: u8;
    }

    // SAFETY: Linker-defined static GDT/TSS/stack symbols initialized by `entry.S`.
    unsafe {
        let tss_addr = core::ptr::addr_of!(_kernel_tss) as u64;
        let rsp0 = core::ptr::addr_of!(__entry_stack_top) as u64;
        let ist1 = core::ptr::addr_of!(__df_ist_top) as u64;
        let ist2 = core::ptr::addr_of!(__nmi_ist_top) as u64;
        let ist3 = core::ptr::addr_of!(__mc_ist_top) as u64;

        validate_tss(&_kernel_tss, rsp0, ist1, ist2, ist3)?;

        let expected_tss_desc = encode_tss_descriptor(tss_addr, (TSS_SIZE - 1) as u32);
        // Note: `ltr` sets the Busy bit (bit 41 -> 0x8b) in the GDT TSS descriptor.
        let low = _kernel_gdt[7];
        let high = _kernel_gdt[8];
        if (low & !(1u64 << 41)) != expected_tss_desc[0] || high != expected_tss_desc[1] {
            return Err("GDT TSS descriptor mismatch");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tss_descriptor_encoding_matches_architecture() {
        let base = 0xffff_8000_1234_5678u64;
        let [low, high] = encode_tss_descriptor(base, 103);
        assert_eq!(low & 0xffff, 103);
        assert_eq!((low >> 16) & 0xffff, 0x5678);
        assert_eq!((low >> 32) & 0xff, 0x34);
        assert_eq!((low >> 40) & 0xff, 0x89);
        assert_eq!((low >> 56) & 0xff, 0x12);
        assert_eq!(high, 0xffff_8000);
    }

    #[test]
    fn tss_validation_enforces_stacks_and_iopb() {
        let mut tss = Tss64 {
            reserved0: 0,
            rsp0: 0x1000,
            rsp1: 0,
            rsp2: 0,
            reserved1: 0,
            ist: [0x2000, 0x3000, 0x4000, 0, 0, 0, 0],
            reserved2: 0,
            reserved3: 0,
            iopb_offset: 104,
        };
        assert!(validate_tss(&tss, 0x1000, 0x2000, 0x3000, 0x4000).is_ok());

        tss.iopb_offset = 0;
        assert!(validate_tss(&tss, 0x1000, 0x2000, 0x3000, 0x4000).is_err());
    }
}
