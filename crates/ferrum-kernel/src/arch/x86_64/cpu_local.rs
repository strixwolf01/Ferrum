// SPDX-License-Identifier: GPL-2.0-or-later

//! Kernel-owned early-boot CPU-local state and GS MSR initialization.
//!
//! No `swapgs` is used in WP-02. `IA32_GS_BASE` points to [`BOOT_CPU_LOCAL`]
//! and `IA32_KERNEL_GS_BASE` remains `0`.

/// Magic tag identifying an initialized [`BootCpuLocal`] ("FERRUMGS").
pub const BOOT_CPU_LOCAL_MAGIC: u64 = 0x4645_5252_554d_4753;

/// Extended WP-10 per-CPU state accessed via `gs:[offset]` during `SYSCALL`,
/// `SYSRETQ`/`IRETQ`, and fault-contained user-copy (`WP-10-DESIGN.md` §5).
#[repr(C, align(16))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CpuLocal {
    pub self_ptr: u64,              // +0
    pub magic: u64,                 // +8
    pub current_kernel_rsp: u64,    // +16
    pub user_rsp_scratch: u64,      // +24
    pub current_thread_slot: u32,   // +32
    pub current_thread_gen: u32,    // +36
    pub user_copy_active: u64,      // +40
    pub user_copy_landing_rip: u64, // +48
    pub user_copy_start: u64,       // +56
    pub user_copy_end: u64,         // +64
    pub cpu_id: u32,                // +72
    pub tss_selector: u16,          // +76
    pub gs_published: u8,           // +78
    pub _reserved: u8,              // +79
}

const _: () = assert!(core::mem::offset_of!(CpuLocal, self_ptr) == 0);
const _: () = assert!(core::mem::offset_of!(CpuLocal, magic) == 8);
const _: () = assert!(core::mem::offset_of!(CpuLocal, current_kernel_rsp) == 16);
const _: () = assert!(core::mem::offset_of!(CpuLocal, user_rsp_scratch) == 24);
const _: () = assert!(core::mem::offset_of!(CpuLocal, current_thread_slot) == 32);
const _: () = assert!(core::mem::offset_of!(CpuLocal, current_thread_gen) == 36);
const _: () = assert!(core::mem::offset_of!(CpuLocal, user_copy_active) == 40);
const _: () = assert!(core::mem::offset_of!(CpuLocal, user_copy_landing_rip) == 48);
const _: () = assert!(core::mem::offset_of!(CpuLocal, user_copy_start) == 56);
const _: () = assert!(core::mem::offset_of!(CpuLocal, user_copy_end) == 64);

impl CpuLocal {
    pub const fn uninit() -> Self {
        Self {
            self_ptr: 0,
            magic: 0,
            current_kernel_rsp: 0,
            user_rsp_scratch: 0,
            current_thread_slot: u32::MAX,
            current_thread_gen: 0,
            user_copy_active: 0,
            user_copy_landing_rip: 0,
            user_copy_start: 0,
            user_copy_end: 0,
            cpu_id: 0,
            tss_selector: 0,
            gs_published: 0,
            _reserved: 0,
        }
    }
}

pub fn init_cpu_local(local: &mut CpuLocal, tss_selector: u16, kernel_rsp: u64) {
    let addr = (local as *const CpuLocal) as u64;
    local.self_ptr = addr;
    local.magic = BOOT_CPU_LOCAL_MAGIC;
    local.current_kernel_rsp = kernel_rsp;
    local.user_rsp_scratch = 0;
    local.current_thread_slot = u32::MAX;
    local.current_thread_gen = 0;
    local.user_copy_active = 0;
    local.user_copy_landing_rip = 0;
    local.user_copy_start = 0;
    local.user_copy_end = 0;
    local.cpu_id = 0;
    local.tss_selector = tss_selector;
    local.gs_published = 1;
    local._reserved = 0;
}

pub fn validate_cpu_local(local: &CpuLocal) -> Result<(), &'static str> {
    let expected = (local as *const CpuLocal) as u64;
    if expected == 0 || local.self_ptr != expected {
        return Err("cpu_local self_ptr mismatch");
    }
    if local.magic != BOOT_CPU_LOCAL_MAGIC {
        return Err("cpu_local magic mismatch");
    }
    if local.gs_published == 0 {
        return Err("cpu_local gs_published is false");
    }
    Ok(())
}

#[cfg(target_arch = "x86_64")]
static mut CPU_LOCAL: CpuLocal = CpuLocal::uninit();

/// Installs the extended WP-10 [`CpuLocal`] into `IA32_GS_BASE`, keeping
/// `IA32_FS_BASE = 0` and `IA32_KERNEL_GS_BASE = 0`.
#[cfg(target_arch = "x86_64")]
pub fn install_wp10_cpu_local(tss_selector: u16, kernel_rsp: u64) -> Result<u64, &'static str> {
    // SAFETY: Single-core init with IF=0.
    let local = unsafe { &mut *core::ptr::addr_of_mut!(CPU_LOCAL) };
    init_cpu_local(local, tss_selector, kernel_rsp);
    validate_cpu_local(local)?;
    let addr = local.self_ptr;
    // Higher-half invariant required by bit-63 swapgs check in exceptions.S.
    if (addr >> 63) == 0 {
        return Err("cpu_local must reside in higher half");
    }
    // SAFETY: `addr` points to static Kernel-owned `CPU_LOCAL`.
    unsafe {
        wrmsr(MSR_IA32_FS_BASE, 0);
        wrmsr(MSR_IA32_KERNEL_GS_BASE, 0);
        wrmsr(MSR_IA32_GS_BASE, addr);
    }
    Ok(addr)
}

/// Returns an exclusive reference to the single-core BSP [`CpuLocal`].
///
/// # Safety
/// Caller must ensure single-core execution with Kernel GS active, `IF=0` (or
/// non-reentrant context), and no other live reference to `CPU_LOCAL`.
#[cfg(target_arch = "x86_64")]
pub unsafe fn cpu_local_mut() -> &'static mut CpuLocal {
    // SAFETY: Caller enforces exclusivity and Kernel-GS invariant.
    unsafe { &mut *core::ptr::addr_of_mut!(CPU_LOCAL) }
}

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
