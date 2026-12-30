// SPDX-License-Identifier: GPL-2.0-or-later

//! Dual 8259A PIC driver with host-testable port I/O trait.

pub const PIC1_CMD: u16 = 0x20;
pub const PIC1_DATA: u16 = 0x21;
pub const PIC2_CMD: u16 = 0xA0;
pub const PIC2_DATA: u16 = 0xA1;

pub const PIC_VECTOR_OFFSET_MASTER: u8 = 0x20;
pub const PIC_VECTOR_OFFSET_SLAVE: u8 = 0x28;
pub const PIC_IRQ_COUNT: u8 = 16;

const ICW1_INIT: u8 = 0x11;
const ICW4_8086: u8 = 0x01;
const PIC_EOI: u8 = 0x20;
const PIC_READ_ISR: u8 = 0x0B;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PicError {
    ControllerNotPresent,
    InvalidIrqLine,
}

/// Minimal byte-port I/O trait for host testing.
pub trait PicPortIo {
    fn read_u8(&self, port: u16) -> u8;
    fn write_u8(&self, port: u16, val: u8);
    fn io_wait(&self);
}

#[cfg(target_arch = "x86_64")]
pub struct X86PicIo;

#[cfg(target_arch = "x86_64")]
impl PicPortIo for X86PicIo {
    fn read_u8(&self, port: u16) -> u8 {
        let val: u8;
        // SAFETY: Validated 8259A PIC I/O ports (`0x20..=0x21`, `0xA0..=0xA1`).
        unsafe {
            core::arch::asm!("in al, dx", out("al") val, in("dx") port, options(nomem, nostack, preserves_flags));
        }
        val
    }

    fn write_u8(&self, port: u16, val: u8) {
        // SAFETY: Validated 8259A PIC I/O ports (`0x20..=0x21`, `0xA0..=0xA1`).
        unsafe {
            core::arch::asm!("out dx, al", in("dx") port, in("al") val, options(nomem, nostack, preserves_flags));
        }
    }

    fn io_wait(&self) {
        // SAFETY: Port `0x80` POST diagnostic write provides ~1us ISA I/O wait.
        unsafe {
            core::arch::asm!("out 0x80, al", in("al") 0u8, options(nomem, nostack, preserves_flags));
        }
    }
}

/// Dual 8259A PIC controller remapped to vectors `0x20..=0x2F`.
pub struct DualPic<IO: PicPortIo> {
    io: IO,
    master_mask: u8,
    slave_mask: u8,
}

impl<IO: PicPortIo> DualPic<IO> {
    pub const fn new(io: IO) -> Self {
        Self {
            io,
            master_mask: 0xFF,
            slave_mask: 0xFF,
        }
    }

    /// Remaps both 8259A PICs to `0x20..=0x2F`, masks all IRQ lines except
    /// cascade IRQ2 (`0xFB`), and verifies IMR readback to detect absent hardware.
    pub fn init_and_mask_all(&mut self) -> Result<(), PicError> {
        // ICW1: start initialization sequence in cascade mode.
        self.io.write_u8(PIC1_CMD, ICW1_INIT);
        self.io.io_wait();
        self.io.write_u8(PIC2_CMD, ICW1_INIT);
        self.io.io_wait();

        // ICW2: vector offsets.
        self.io.write_u8(PIC1_DATA, PIC_VECTOR_OFFSET_MASTER);
        self.io.io_wait();
        self.io.write_u8(PIC2_DATA, PIC_VECTOR_OFFSET_SLAVE);
        self.io.io_wait();

        // ICW3: master has slave on IRQ2 (bit 2), slave cascade identity = 2.
        self.io.write_u8(PIC1_DATA, 0x04);
        self.io.io_wait();
        self.io.write_u8(PIC2_DATA, 0x02);
        self.io.io_wait();

        // ICW4: 8086/88 mode.
        self.io.write_u8(PIC1_DATA, ICW4_8086);
        self.io.io_wait();
        self.io.write_u8(PIC2_DATA, ICW4_8086);
        self.io.io_wait();

        // Mask all IRQs except master cascade bit 2 (`0xFB`) and all slave IRQs (`0xFF`).
        self.master_mask = 0xFB;
        self.slave_mask = 0xFF;
        self.io.write_u8(PIC1_DATA, self.master_mask);
        self.io.io_wait();
        self.io.write_u8(PIC2_DATA, self.slave_mask);
        self.io.io_wait();

        // Verify IMR readback matches programmed masks.
        let m_read = self.io.read_u8(PIC1_DATA);
        let s_read = self.io.read_u8(PIC2_DATA);
        if m_read != self.master_mask || s_read != self.slave_mask {
            return Err(PicError::ControllerNotPresent);
        }
        Ok(())
    }

    pub fn mask_all_including_cascade(&mut self) -> Result<(), PicError> {
        self.master_mask = 0xFF;
        self.slave_mask = 0xFF;
        self.io.write_u8(PIC1_DATA, 0xFF);
        self.io.io_wait();
        self.io.write_u8(PIC2_DATA, 0xFF);
        self.io.io_wait();
        let m = self.io.read_u8(PIC1_DATA);
        let s = self.io.read_u8(PIC2_DATA);
        if m != 0xFF || s != 0xFF {
            return Err(PicError::ControllerNotPresent);
        }
        Ok(())
    }

    pub fn mask_irq(&mut self, irq: u8) -> Result<(), PicError> {
        if irq >= PIC_IRQ_COUNT {
            return Err(PicError::InvalidIrqLine);
        }
        if irq < 8 {
            self.master_mask |= 1 << irq;
            self.io.write_u8(PIC1_DATA, self.master_mask);
        } else {
            self.slave_mask |= 1 << (irq - 8);
            self.io.write_u8(PIC2_DATA, self.slave_mask);
        }
        Ok(())
    }

    pub fn unmask_irq(&mut self, irq: u8) -> Result<(), PicError> {
        if irq >= PIC_IRQ_COUNT {
            return Err(PicError::InvalidIrqLine);
        }
        if irq < 8 {
            self.master_mask &= !(1 << irq);
            self.io.write_u8(PIC1_DATA, self.master_mask);
        } else {
            self.slave_mask &= !(1 << (irq - 8));
            self.io.write_u8(PIC2_DATA, self.slave_mask);
        }
        Ok(())
    }

    pub const fn is_masked(&self, irq: u8) -> bool {
        if irq < 8 {
            (self.master_mask & (1 << irq)) != 0
        } else if irq < PIC_IRQ_COUNT {
            (self.slave_mask & (1 << (irq - 8))) != 0
        } else {
            true
        }
    }

    /// Checks whether `irq` (7 or 15) is a spurious PIC interrupt by reading ISR.
    /// Sends cascade EOI to Master if slave IRQ15 is spurious; sends no EOI for spurious IRQ7.
    pub fn check_spurious(&self, irq: u8) -> bool {
        if irq == 7 {
            self.io.write_u8(PIC1_CMD, PIC_READ_ISR);
            let isr = self.io.read_u8(PIC1_CMD);
            (isr & 0x80) == 0
        } else if irq == 15 {
            self.io.write_u8(PIC2_CMD, PIC_READ_ISR);
            let isr = self.io.read_u8(PIC2_CMD);
            if (isr & 0x80) == 0 {
                // Spurious slave IRQ: still acknowledge cascade IRQ2 on master.
                self.io.write_u8(PIC1_CMD, PIC_EOI);
                true
            } else {
                false
            }
        } else {
            false
        }
    }

    /// Sends non-specific EOI for a genuine external `irq`.
    pub fn send_eoi(&self, irq: u8) {
        if irq >= 8 {
            self.io.write_u8(PIC2_CMD, PIC_EOI);
        }
        self.io.write_u8(PIC1_CMD, PIC_EOI);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::RefCell;

    extern crate std;
    use std::vec::Vec;

    struct MockPicIo {
        master_imr: RefCell<u8>,
        slave_imr: RefCell<u8>,
        master_isr: u8,
        slave_isr: u8,
        fail_readback: bool,
        writes: RefCell<Vec<(u16, u8)>>,
    }

    impl MockPicIo {
        fn new() -> Self {
            Self {
                master_imr: RefCell::new(0),
                slave_imr: RefCell::new(0),
                master_isr: 0,
                slave_isr: 0,
                fail_readback: false,
                writes: RefCell::new(Vec::new()),
            }
        }
    }

    impl PicPortIo for MockPicIo {
        fn read_u8(&self, port: u16) -> u8 {
            if self.fail_readback {
                return 0xFF;
            }
            match port {
                PIC1_DATA => *self.master_imr.borrow(),
                PIC2_DATA => *self.slave_imr.borrow(),
                PIC1_CMD => self.master_isr,
                PIC2_CMD => self.slave_isr,
                _ => 0xFF,
            }
        }

        fn write_u8(&self, port: u16, val: u8) {
            self.writes.borrow_mut().push((port, val));
            match port {
                PIC1_DATA => *self.master_imr.borrow_mut() = val,
                PIC2_DATA => *self.slave_imr.borrow_mut() = val,
                _ => {}
            }
        }

        fn io_wait(&self) {}
    }

    #[test]
    fn pic_init_mask_unmask_and_absent_controller() {
        let mut pic = DualPic::new(MockPicIo::new());
        assert!(pic.init_and_mask_all().is_ok());
        assert!(pic.is_masked(0));
        assert!(pic.is_masked(1));
        assert!(pic.is_masked(8));

        assert!(pic.unmask_irq(0).is_ok());
        assert!(!pic.is_masked(0));
        assert!(pic.is_masked(1));

        assert_eq!(pic.mask_irq(16), Err(PicError::InvalidIrqLine));
        assert!(pic.mask_irq(0).is_ok());
        assert!(pic.is_masked(0));

        let mut bad_io = MockPicIo::new();
        bad_io.fail_readback = true;
        let mut bad_pic = DualPic::new(bad_io);
        assert_eq!(
            bad_pic.init_and_mask_all(),
            Err(PicError::ControllerNotPresent)
        );
    }

    #[test]
    fn pic_spurious_and_eoi_protocol() {
        let mut io = MockPicIo::new();
        io.master_isr = 0x00; // IRQ7 not in-service -> spurious
        io.slave_isr = 0x00; // IRQ15 not in-service -> spurious
        let pic = DualPic::new(io);

        assert!(pic.check_spurious(7));
        // Spurious IRQ7 must NOT send EOI.
        assert!(!pic.io.writes.borrow().contains(&(PIC1_CMD, PIC_EOI)));

        assert!(pic.check_spurious(15));
        // Spurious IRQ15 sends EOI to Master only, not Slave.
        assert!(pic.io.writes.borrow().contains(&(PIC1_CMD, PIC_EOI)));
        assert!(!pic.io.writes.borrow().contains(&(PIC2_CMD, PIC_EOI)));

        pic.io.writes.borrow_mut().clear();
        pic.send_eoi(9);
        assert_eq!(
            *pic.io.writes.borrow(),
            std::vec![(PIC2_CMD, PIC_EOI), (PIC1_CMD, PIC_EOI)]
        );
    }
}
