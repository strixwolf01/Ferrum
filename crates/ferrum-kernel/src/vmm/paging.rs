// SPDX-License-Identifier: GPL-2.0-or-later

//! x86_64 4-level page-table types, W^X/NX validation, and hardware TLB primitives.

use crate::boot::PhysAddrWidth;
use crate::sync::SyncError;

pub const PAGE_SIZE: u64 = 4096;
pub const KERNEL_HALF_BASE: u64 = 0xFFFF_8000_0000_0000;
pub const USER_HALF_END: u64 = 0x0000_8000_0000_0000;

pub const PTE_PRESENT: u64 = 1 << 0;
pub const PTE_WRITABLE: u64 = 1 << 1;
pub const PTE_USER: u64 = 1 << 2;
pub const PTE_WRITE_THROUGH: u64 = 1 << 3;
pub const PTE_CACHE_DISABLE: u64 = 1 << 4;
pub const PTE_HUGE_PAGE: u64 = 1 << 7;
pub const PTE_GLOBAL: u64 = 1 << 8;
pub const PTE_NO_EXECUTE: u64 = 1 << 63;
const PTE_ADDR_MASK: u64 = 0x000F_FFFF_FFFF_F000;

/// Architectural cacheability mode for 4 KiB leaf mappings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheMode {
    /// Standard write-back RAM (`PAT=0, PCD=0, PWT=0` -> `PA0`).
    WriteBack,
    /// Strong uncacheable MMIO (`PAT=0, PCD=1, PWT=1` -> `PA3` = `UC`).
    Uncacheable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VmmError {
    NotInitialized,
    AlreadyInitialized,
    ReentrantOrBusy,
    NonCanonicalAddress,
    MisalignedAddress,
    ZeroLengthRange,
    InvalidRange,
    ArithmeticOverflow,
    PhysAddressOutOfRange,
    WxViolation,
    NxNotSupported,
    WriteProtectNotSupported,
    ProtectedKernelRange,
    SupervisorPermissionInUserSpace,
    KernelUserOverlap,
    UnsupportedPageSize,
    InvalidPageTableEntry,
    AlreadyMapped,
    NotMapped,
    PmmError(crate::pmm::PmmError),
    AddressSpaceCapacityExhausted,
    MappingCapacityExhausted,
    PtFrameCapacityExhausted,
    AddressSpaceIdExhausted,
    ForeignHandle,
    InvalidHandle,
    StaleHandle,
    SlotRetired,
    InvalidLifecycleState,
    AddressSpaceActive,
    AddressSpaceClosing,
    UserCopyInvalidRange,
    UserCopyPermissionDenied,
    UserCopyUnmapped,
    UserCopyPinExhausted,
    NotPublished,
    HardwareAccessFailed,
    SyncViolation(SyncError),
}

impl From<crate::pmm::PmmError> for VmmError {
    fn from(e: crate::pmm::PmmError) -> Self {
        Self::PmmError(e)
    }
}

/// Validated canonical x86_64 4 KiB-aligned virtual address.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct VirtAddr(u64);

impl VirtAddr {
    pub const fn new_aligned(addr: u64) -> Result<Self, VmmError> {
        if addr > 0x0000_7FFF_FFFF_FFFF && addr < KERNEL_HALF_BASE {
            return Err(VmmError::NonCanonicalAddress);
        }
        if (addr & (PAGE_SIZE - 1)) != 0 {
            return Err(VmmError::MisalignedAddress);
        }
        Ok(Self(addr))
    }

    pub const fn as_u64(self) -> u64 {
        self.0
    }

    pub const fn is_kernel_half(self) -> bool {
        self.0 >= KERNEL_HALF_BASE
    }

    pub const fn is_user_half(self) -> bool {
        self.0 < USER_HALF_END
    }

    pub const fn pml4_index(self) -> usize {
        ((self.0 >> 39) & 0x1FF) as usize
    }

    pub const fn pdpt_index(self) -> usize {
        ((self.0 >> 30) & 0x1FF) as usize
    }

    pub const fn pd_index(self) -> usize {
        ((self.0 >> 21) & 0x1FF) as usize
    }

    pub const fn pt_index(self) -> usize {
        ((self.0 >> 12) & 0x1FF) as usize
    }
}

/// Validated non-empty, 4 KiB-aligned, single-half canonical virtual range `[start, end)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirtRange {
    start: u64,
    end: u64,
}

impl VirtRange {
    pub const fn from_base_pages(base: u64, page_count: u64) -> Result<Self, VmmError> {
        if page_count == 0 {
            return Err(VmmError::ZeroLengthRange);
        }
        let start = match VirtAddr::new_aligned(base) {
            Ok(v) => v,
            Err(e) => return Err(e),
        };
        let Some(bytes) = page_count.checked_mul(PAGE_SIZE) else {
            return Err(VmmError::ArithmeticOverflow);
        };
        let Some(end) = base.checked_add(bytes) else {
            return Err(VmmError::ArithmeticOverflow);
        };
        let last = end - 1;
        if start.is_user_half() && end > USER_HALF_END {
            return Err(VmmError::KernelUserOverlap);
        }
        if start.is_kernel_half() && last < KERNEL_HALF_BASE {
            return Err(VmmError::NonCanonicalAddress);
        }
        Ok(Self { start: base, end })
    }

    pub const fn start(self) -> u64 {
        self.start
    }

    pub const fn end(self) -> u64 {
        self.end
    }

    pub const fn page_count(self) -> u64 {
        (self.end - self.start) / PAGE_SIZE
    }

    pub const fn is_kernel_half(self) -> bool {
        self.start >= KERNEL_HALF_BASE
    }

    pub const fn overlaps(self, other: Self) -> bool {
        self.start < other.end && other.start < self.end
    }
}

/// Explicit W^X-enforced page mapping permissions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MapPermissions {
    pub writable: bool,
    pub executable: bool,
    pub user: bool,
}

impl MapPermissions {
    pub const KERNEL_RX: Self = Self {
        writable: false,
        executable: true,
        user: false,
    };
    pub const KERNEL_R: Self = Self {
        writable: false,
        executable: false,
        user: false,
    };
    pub const KERNEL_RW: Self = Self {
        writable: true,
        executable: false,
        user: false,
    };
    pub const USER_R: Self = Self {
        writable: false,
        executable: false,
        user: true,
    };
    pub const USER_RW: Self = Self {
        writable: true,
        executable: false,
        user: true,
    };
    pub const USER_RX: Self = Self {
        writable: false,
        executable: true,
        user: true,
    };

    pub const fn validate(self) -> Result<(), VmmError> {
        if self.writable && self.executable {
            return Err(VmmError::WxViolation);
        }
        Ok(())
    }
}

/// 64-bit x86_64 page-table entry.
#[repr(transparent)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageTableEntry(u64);

impl PageTableEntry {
    pub const EMPTY: Self = Self(0);

    pub const fn raw(self) -> u64 {
        self.0
    }

    pub const fn is_present(self) -> bool {
        (self.0 & PTE_PRESENT) != 0
    }

    pub const fn is_writable(self) -> bool {
        (self.0 & PTE_WRITABLE) != 0
    }

    pub const fn is_no_execute(self) -> bool {
        (self.0 & PTE_NO_EXECUTE) != 0
    }

    pub const fn phys_addr(self) -> u64 {
        self.0 & PTE_ADDR_MASK
    }

    pub const fn validate_raw(
        raw: u64,
        width: PhysAddrWidth,
        nx_enabled: bool,
    ) -> Result<Self, VmmError> {
        if (raw & PTE_PRESENT) == 0 {
            return Ok(Self(raw));
        }
        if (raw & PTE_HUGE_PAGE) != 0 {
            return Err(VmmError::UnsupportedPageSize);
        }
        if !nx_enabled && (raw & PTE_NO_EXECUTE) != 0 {
            return Err(VmmError::NxNotSupported);
        }
        let phys = raw & PTE_ADDR_MASK;
        if phys >= width.exclusive_limit() {
            return Err(VmmError::PhysAddressOutOfRange);
        }
        let reserved_high_mask = 0x7FF0_0000_0000_0000u64;
        if (raw & reserved_high_mask) != 0 {
            return Err(VmmError::InvalidPageTableEntry);
        }
        if (raw & PTE_WRITABLE) != 0 && (raw & PTE_NO_EXECUTE) == 0 && nx_enabled {
            // Note: intermediate entries allow writable with NX=0; callers check leaf W^X separately.
        }
        Ok(Self(raw))
    }

    pub const fn from_leaf(
        phys_frame_addr: u64,
        perms: MapPermissions,
        nx_enabled: bool,
        width: PhysAddrWidth,
    ) -> Result<Self, VmmError> {
        Self::from_leaf_cached(
            phys_frame_addr,
            perms,
            CacheMode::WriteBack,
            nx_enabled,
            width,
        )
    }

    pub const fn from_leaf_cached(
        phys_frame_addr: u64,
        perms: MapPermissions,
        cache: CacheMode,
        nx_enabled: bool,
        width: PhysAddrWidth,
    ) -> Result<Self, VmmError> {
        if let Err(e) = perms.validate() {
            return Err(e);
        }
        if (phys_frame_addr & (PAGE_SIZE - 1)) != 0 {
            return Err(VmmError::MisalignedAddress);
        }
        if phys_frame_addr >= width.exclusive_limit() {
            return Err(VmmError::PhysAddressOutOfRange);
        }
        let mut raw = PTE_PRESENT | (phys_frame_addr & PTE_ADDR_MASK);
        if perms.writable {
            raw |= PTE_WRITABLE;
        }
        if perms.user {
            raw |= PTE_USER;
        }
        // Keep PAT (bit 7) == 0 so `PWT=1, PCD=1` selects `PA3` (architectural default UC).
        if matches!(cache, CacheMode::Uncacheable) {
            raw |= PTE_WRITE_THROUGH | PTE_CACHE_DISABLE;
        }
        // TLB-003: never set PTE_GLOBAL on first-slice mappings.
        if !perms.executable && nx_enabled {
            raw |= PTE_NO_EXECUTE;
        }
        Ok(Self(raw))
    }

    pub const fn from_table(
        phys_table_addr: u64,
        user_accessible: bool,
        width: PhysAddrWidth,
    ) -> Result<Self, VmmError> {
        if (phys_table_addr & (PAGE_SIZE - 1)) != 0 {
            return Err(VmmError::MisalignedAddress);
        }
        if phys_table_addr >= width.exclusive_limit() {
            return Err(VmmError::PhysAddressOutOfRange);
        }
        let mut raw = PTE_PRESENT | PTE_WRITABLE | (phys_table_addr & PTE_ADDR_MASK);
        if user_accessible {
            raw |= PTE_USER;
        }
        Ok(Self(raw))
    }
}

/// 4 KiB-aligned 512-entry x86_64 page table.
#[repr(C, align(4096))]
pub struct PageTable {
    pub entries: [PageTableEntry; 512],
}

impl PageTable {
    pub fn zero(&mut self) {
        self.entries.fill(PageTableEntry::EMPTY);
    }
}

/// Safe abstraction for accessing physical page-table frames (HHDM in Kernel, mock in host tests).
pub trait PhysPageAccessor {
    /// # Safety
    /// `phys_addr` must be a valid 4 KiB-aligned page-table frame owned by VMM/PMM.
    unsafe fn page_ref(&self, phys_addr: u64) -> Result<&PageTable, VmmError>;

    /// # Safety
    /// `phys_addr` must be a valid 4 KiB-aligned page-table frame exclusively accessible to VMM.
    unsafe fn page_mut(&mut self, phys_addr: u64) -> Result<&mut PageTable, VmmError>;
}

/// Validated Limine HHDM physical-to-virtual page-table accessor.
pub struct HhdmPageAccessor {
    pub hhdm_offset: u64,
    pub phys_limit: u64,
}

impl HhdmPageAccessor {
    fn translate(&self, phys_addr: u64) -> Result<u64, VmmError> {
        if (phys_addr & (PAGE_SIZE - 1)) != 0 {
            return Err(VmmError::MisalignedAddress);
        }
        let end = phys_addr
            .checked_add(PAGE_SIZE)
            .ok_or(VmmError::ArithmeticOverflow)?;
        if end > self.phys_limit {
            return Err(VmmError::PhysAddressOutOfRange);
        }
        let vaddr = self
            .hhdm_offset
            .checked_add(phys_addr)
            .ok_or(VmmError::ArithmeticOverflow)?;
        if vaddr < KERNEL_HALF_BASE {
            return Err(VmmError::HardwareAccessFailed);
        }
        Ok(vaddr)
    }
}

impl PhysPageAccessor for HhdmPageAccessor {
    unsafe fn page_ref(&self, phys_addr: u64) -> Result<&PageTable, VmmError> {
        let vaddr = self.translate(phys_addr)?;
        // SAFETY: `vaddr` is a validated HHDM mapping of a 4 KiB-aligned page-table frame.
        Ok(unsafe { &*(vaddr as *const PageTable) })
    }

    unsafe fn page_mut(&mut self, phys_addr: u64) -> Result<&mut PageTable, VmmError> {
        let vaddr = self.translate(phys_addr)?;
        // SAFETY: `vaddr` is a validated HHDM mapping of an exclusively held page-table frame.
        Ok(unsafe { &mut *(vaddr as *mut PageTable) })
    }
}

/// Hardware CR3 and local `invlpg` interface (real x86_64 instructions in Kernel, mock in tests).
pub trait HardwareTlb {
    fn read_cr3(&self) -> u64;
    fn write_cr3(&self, phys_root: u64);
    fn invlpg(&self, vaddr: u64);
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub struct X86Tlb;

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
impl HardwareTlb for X86Tlb {
    fn read_cr3(&self) -> u64 {
        let val: u64;
        // SAFETY: Reading CR3 in ring 0 is safe and non-mutating.
        unsafe {
            core::arch::asm!("mov {}, cr3", out(reg) val, options(nomem, nostack, preserves_flags));
        }
        val
    }

    fn write_cr3(&self, phys_root: u64) {
        // SAFETY: Caller has validated `phys_root` is a published Kernel/AddressSpace PML4 root.
        unsafe {
            core::arch::asm!("mov cr3, {}", in(reg) phys_root, options(nostack, preserves_flags));
        }
    }

    fn invlpg(&self, vaddr: u64) {
        // SAFETY: `invlpg` invalidates the local TLB entry for `vaddr` without side effects.
        unsafe {
            core::arch::asm!("invlpg [{}]", in(reg) vaddr, options(nostack, preserves_flags));
        }
    }
}
