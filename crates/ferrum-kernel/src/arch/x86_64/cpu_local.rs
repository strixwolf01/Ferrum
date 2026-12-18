// SPDX-License-Identifier: GPL-2.0-or-later

//! Kernel-owned early-boot CPU-local state and GS MSR initialization.
//!
//! No `swapgs` is used in WP-02. `IA32_GS_BASE` points to [`BOOT_CPU_LOCAL`]
//! and `IA32_KERNEL_GS_BASE` remains `0`.

/// Magic tag identifying an initialized [`BootCpuLocal`] ("FERRUMGS").
pub const BOOT_CPU_LOCAL_MAGIC: u64 = 0x4645_5252_554d_4753;

/// Early-boot per-CPU state owned by the Kernel.
#[repr(C, align(16))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BootCpuLocal {
    pub self_ptr: u64,
    pub magic: u64,
    pub cpu_id: u32,
    pub tss_selector: u16,
    pub gs_published: bool,
    pub _reserved: u8,
}

impl BootCpuLocal {
    pub const fn uninit() -> Self {
        Self {
            self_ptr: 0,
            magic: 0,
            cpu_id: 0,
            tss_selector: 0,
            gs_published: false,
            _reserved: 0,
        }
    }
}

/// Initializes `local` with its own address and valid WP-02 metadata.
pub fn init_boot_cpu_local(local: &mut BootCpuLocal, tss_selector: u16) {
    let addr = (local as *const BootCpuLocal) as u64;
    local.self_ptr = addr;
    local.magic = BOOT_CPU_LOCAL_MAGIC;
    local.cpu_id = 0;
    local.tss_selector = tss_selector;
    local.gs_published = true;
    local._reserved = 0;
}

/// Validates that `local` is properly initialized and self-consistent.
pub fn validate_boot_cpu_local(local: &BootCpuLocal) -> Result<(), &'static str> {
    let expected = (local as *const BootCpuLocal) as u64;
    if expected == 0 || local.self_ptr != expected {
        return Err("cpu_local self_ptr mismatch");
    }
    if local.magic != BOOT_CPU_LOCAL_MAGIC {
        return Err("cpu_local magic mismatch");
    }
    if !local.gs_published {
        return Err("cpu_local gs_published is false");
    }
    Ok(())
}

#[cfg(target_arch = "x86_64")]
static mut BOOT_CPU_LOCAL: BootCpuLocal = BootCpuLocal::uninit();

#[cfg(target_arch = "x86_64")]
const MSR_IA32_FS_BASE: u32 = 0xC000_0100;
#[cfg(target_arch = "x86_64")]
const MSR_IA32_GS_BASE: u32 = 0xC000_0101;
#[cfg(target_arch = "x86_64")]
const MSR_IA32_KERNEL_GS_BASE: u32 = 0xC000_0102;

#[cfg(target_arch = "x86_64")]
unsafe fn wrmsr(msr: u32, value: u64) {
    let lo = value as u32;
    let hi = (value >> 32) as u32;
    // SAFETY: Caller ensures ring-0 execution and valid architectural MSR/value.
    unsafe {
        core::arch::asm!(
            "wrmsr",
            in("ecx") msr,
            in("eax") lo,
            in("edx") hi,
            options(nomem, nostack, preserves_flags)
        );
    }
}

/// Initializes, validates, and publishes [`BOOT_CPU_LOCAL`] to `IA32_GS_BASE`,
/// keeping `IA32_KERNEL_GS_BASE = 0` and `IA32_FS_BASE = 0`.
#[cfg(target_arch = "x86_64")]
pub fn install_boot_gs(tss_selector: u16) -> Result<u64, &'static str> {
    // SAFETY: Single-core WP-02 boot with IF=0 before any GS consumer exists.
    let local = unsafe { &mut *core::ptr::addr_of_mut!(BOOT_CPU_LOCAL) };
    init_boot_cpu_local(local, tss_selector);
    validate_boot_cpu_local(local)?;
    let addr = local.self_ptr;
    // SAFETY: `addr` points to static Kernel-owned `BOOT_CPU_LOCAL`.
    unsafe {
        wrmsr(MSR_IA32_FS_BASE, 0);
        wrmsr(MSR_IA32_KERNEL_GS_BASE, 0);
        wrmsr(MSR_IA32_GS_BASE, addr);
    }
    Ok(addr)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_local_init_and_validation() {
        let mut local = BootCpuLocal::uninit();
        assert!(validate_boot_cpu_local(&local).is_err());

        init_boot_cpu_local(&mut local, 0x38);
        assert!(validate_boot_cpu_local(&local).is_ok());

        local.magic = 0;
        assert!(validate_boot_cpu_local(&local).is_err());
    }
}
