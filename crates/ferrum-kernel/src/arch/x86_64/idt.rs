// SPDX-License-Identifier: GPL-2.0-or-later

//! Final 256-entry x86_64 IDT, normalized exception frame, and IST policy.

use super::gdt_tss::KERNEL_CODE_SELECTOR;

pub const IDT_VECTOR_COUNT: usize = 256;
pub const IDT_GATE_TYPE_INTERRUPT: u8 = 0x8E; // Present=1, DPL=0, 64-bit Interrupt Gate

pub const VECTOR_NMI: u8 = 2;
pub const VECTOR_DOUBLE_FAULT: u8 = 8;
pub const VECTOR_MACHINE_CHECK: u8 = 18;

pub const IST_NONE: u8 = 0;
pub const IST_DOUBLE_FAULT: u8 = 1;
pub const IST_NMI: u8 = 2;
pub const IST_MACHINE_CHECK: u8 = 3;

/// Returns `true` if the x86_64 architecture pushes a hardware error code
/// for `vector` (SDM/APM: #DF, #TS, #NP, #SS, #GP, #PF, #AC, #CP, #VC, #SX).
pub const fn vector_has_error_code(vector: u8) -> bool {
    matches!(vector, 8 | 10 | 11 | 12 | 13 | 14 | 17 | 21 | 29 | 30)
}

/// Returns the approved IST index for `vector`.
pub const fn ist_for_vector(vector: u8) -> u8 {
    match vector {
        VECTOR_DOUBLE_FAULT => IST_DOUBLE_FAULT,
        VECTOR_NMI => IST_NMI,
        VECTOR_MACHINE_CHECK => IST_MACHINE_CHECK,
        _ => IST_NONE,
    }
}

/// Normalized exception/NMI stack frame passed by `_exception_common` / `_nmi_entry`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExceptionFrame {
    pub r15: u64,
    pub r14: u64,
    pub r13: u64,
    pub r12: u64,
    pub r11: u64,
    pub r10: u64,
    pub r9: u64,
    pub r8: u64,
    pub rbp: u64,
    pub rdi: u64,
    pub rsi: u64,
    pub rdx: u64,
    pub rcx: u64,
    pub rbx: u64,
    pub rax: u64,
    pub vector: u64,
    pub error_code: u64,
    pub rip: u64,
    pub cs: u64,
    pub rflags: u64,
    pub rsp: u64,
    pub ss: u64,
}

const _: () = assert!(core::mem::size_of::<ExceptionFrame>() == 22 * 8);

/// 16-byte x86_64 IDT gate descriptor.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IdtGate {
    pub offset_low: u16,
    pub selector: u16,
    pub ist: u8,
    pub type_attr: u8,
    pub offset_mid: u16,
    pub offset_high: u32,
    pub reserved: u32,
}

const _: () = assert!(core::mem::size_of::<IdtGate>() == 16);

impl IdtGate {
    pub const fn empty() -> Self {
        Self {
            offset_low: 0,
            selector: 0,
            ist: 0,
            type_attr: 0,
            offset_mid: 0,
            offset_high: 0,
            reserved: 0,
        }
    }

    pub const fn interrupt_gate(handler_addr: u64, selector: u16, ist: u8) -> Self {
        Self {
            offset_low: (handler_addr & 0xffff) as u16,
            selector,
            ist: ist & 0x7,
            type_attr: IDT_GATE_TYPE_INTERRUPT,
            offset_mid: ((handler_addr >> 16) & 0xffff) as u16,
            offset_high: ((handler_addr >> 32) & 0xffff_ffff) as u32,
            reserved: 0,
        }
    }

    pub const fn handler_addr(self) -> u64 {
        (self.offset_low as u64)
            | ((self.offset_mid as u64) << 16)
            | ((self.offset_high as u64) << 32)
    }

    pub const fn is_present(self) -> bool {
        (self.type_attr & 0x80) != 0
    }
}

/// Complete 256-entry IDT (`4096` bytes).
#[repr(C, align(16))]
#[derive(Clone, Copy)]
pub struct Idt256 {
    pub entries: [IdtGate; IDT_VECTOR_COUNT],
}

const _: () = assert!(core::mem::size_of::<Idt256>() == 4096);

impl Idt256 {
    pub const fn empty() -> Self {
        Self {
            entries: [IdtGate::empty(); IDT_VECTOR_COUNT],
        }
    }
}

/// 10-byte IDTR pseudo-descriptor.
#[repr(C, packed)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IdtDescriptor {
    pub limit: u16,
    pub base: u64,
}

const _: () = assert!(core::mem::size_of::<IdtDescriptor>() == 10);

/// Populates all 256 IDT gates from `stubs` with the approved selector, DPL 0
/// interrupt gate type, and IST assignments.
pub fn build_final_idt(idt: &mut Idt256, stubs: &[u64; IDT_VECTOR_COUNT]) {
    for (vec_idx, &handler) in stubs.iter().enumerate() {
        let vec = vec_idx as u8;
        idt.entries[vec_idx] =
            IdtGate::interrupt_gate(handler, KERNEL_CODE_SELECTOR, ist_for_vector(vec));
    }
}

/// Validates every gate in `idt` before `lidt`.
pub fn validate_final_idt(idt: &Idt256) -> Result<(), &'static str> {
    for (vec_idx, gate) in idt.entries.iter().enumerate() {
        let vec = vec_idx as u8;
        if !gate.is_present() {
            return Err("IDT gate not present");
        }
        if gate.selector != KERNEL_CODE_SELECTOR {
            return Err("IDT gate selector mismatch");
        }
        if gate.type_attr != IDT_GATE_TYPE_INTERRUPT {
            return Err("IDT gate type/DPL mismatch");
        }
        if gate.ist != ist_for_vector(vec) {
            return Err("IDT gate IST mismatch");
        }
        if gate.handler_addr() == 0 {
            return Err("IDT gate null handler");
        }
    }
    Ok(())
}

#[cfg(all(target_arch = "x86_64", target_os = "none", feature = "kernel-image"))]
static mut FINAL_IDT: Idt256 = Idt256::empty();

/// Builds, validates, and loads the final 256-entry Kernel IDT via `lidt`.
#[cfg(all(target_arch = "x86_64", target_os = "none", feature = "kernel-image"))]
pub fn install_final_idt() -> Result<(), &'static str> {
    unsafe extern "C" {
        static _isr_stub_table: [u64; IDT_VECTOR_COUNT];
    }

    // SAFETY: Single-core WP-02 boot with IF=0; `_isr_stub_table` is a static
    // 256-entry table of Assembly stub addresses.
    unsafe {
        let idt = &mut *core::ptr::addr_of_mut!(FINAL_IDT);
        build_final_idt(idt, &_isr_stub_table);
        validate_final_idt(idt)?;
        let idtr = IdtDescriptor {
            limit: (core::mem::size_of::<Idt256>() - 1) as u16,
            base: core::ptr::addr_of!(*idt) as u64,
        };
        core::arch::asm!("lidt [{}]", in(reg) &idtr, options(readonly, nostack, preserves_flags));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idt_all_256_gates_valid_and_ist_assigned() {
        let mut stubs = [0u64; IDT_VECTOR_COUNT];
        for (i, slot) in stubs.iter_mut().enumerate() {
            *slot = 0xffff_ffff_8000_2000 + (i as u64) * 16;
        }
        let mut idt = Idt256::empty();
        build_final_idt(&mut idt, &stubs);
        assert!(validate_final_idt(&idt).is_ok());

        assert_eq!(idt.entries[8].ist, IST_DOUBLE_FAULT);
        assert_eq!(idt.entries[2].ist, IST_NMI);
        assert_eq!(idt.entries[18].ist, IST_MACHINE_CHECK);
        assert_eq!(idt.entries[0].ist, IST_NONE);
        assert_eq!(idt.entries[14].ist, IST_NONE);
        assert_eq!(idt.entries[255].ist, IST_NONE);

        // Corrupting IST or selector fails validation.
        idt.entries[14].ist = 1;
        assert!(validate_final_idt(&idt).is_err());
    }

    #[test]
    fn idt_error_code_vector_set_matches_x86_64() {
        let expected = [8u8, 10, 11, 12, 13, 14, 17, 21, 29, 30];
        for v in 0..=255u8 {
            assert_eq!(vector_has_error_code(v), expected.contains(&v));
        }
    }
}
