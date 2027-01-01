// SPDX-License-Identifier: GPL-2.0-or-later

//! Normalized, versioned, immutable Boot Contract and bounded storage.
//!
//! This module intentionally has no dependency on any bootloader protocol.

use core::cell::UnsafeCell;
use core::mem::MaybeUninit;
use core::sync::atomic::{AtomicU8, Ordering};

use super::memory_map::NormalizedMemoryMap;
use super::ownership::OwnershipInventory;

/// Current internal Boot Contract major version.
pub const CONTRACT_VERSION_MAJOR: u16 = 1;
/// Current internal Boot Contract minor version.
pub const CONTRACT_VERSION_MINOR: u16 = 0;

/// Maximum raw memory-map entries accepted from a boot adapter.
pub const MAX_RAW_MEMORY_MAP_ENTRIES: usize = 256;
/// Maximum explicit reservation overlay records.
pub const MAX_RESERVATION_RECORDS: usize = 128;
/// Maximum normalized non-overlapping memory regions.
pub const MAX_NORMALIZED_REGIONS: usize = 1024;
/// Maximum boot modules.
pub const MAX_BOOT_MODULES: usize = 32;
/// Maximum kernel command-line bytes retained.
pub const MAX_CMDLINE_BYTES: usize = 4096;
/// Maximum module name/path bytes; overflow rejects the contract.
pub const MAX_MODULE_NAME_BYTES: usize = 256;
/// Maximum bootloader identity name bytes.
pub const MAX_BOOTLOADER_NAME_BYTES: usize = 64;
/// Maximum bootloader version string bytes.
pub const MAX_BOOTLOADER_VERSION_BYTES: usize = 64;
/// Maximum bounded diagnostics recorded per contract.
pub const MAX_DIAGNOSTICS: usize = 32;

const MIN_X86_64_PHYS_BITS: u8 = 32;
const MAX_X86_64_PHYS_BITS: u8 = 52;

/// Resource whose fixed capacity was exceeded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapacityKind {
    RawMemoryMap,
    ReservationRecords,
    NormalizedRegions,
    BootModules,
    ModuleName,
    BootloaderName,
    BootloaderVersion,
    OwnershipRecords,
}

/// Errors produced when building, validating, or publishing a [`BootContract`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BootError {
    UnsupportedProtocolRevision,
    UnsupportedContractMajorVersion,
    MissingMandatoryData(&'static str),
    MalformedResponse(&'static str),
    UnsupportedPhysAddrWidth,
    ZeroLengthRange,
    InvalidRange,
    ArithmeticOverflow,
    MisalignedAddress,
    PhysAddressOutOfRange,
    CapacityOverflow(CapacityKind),
    OwnershipInconsistent,
    AlreadyPublished,
}

/// Validated CPU physical-address width in bits (`32..=52` for x86_64).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PhysAddrWidth(u8);

impl PhysAddrWidth {
    /// Constructs a validated physical-address width.
    pub const fn new(bits: u8) -> Result<Self, BootError> {
        if bits < MIN_X86_64_PHYS_BITS || bits > MAX_X86_64_PHYS_BITS {
            Err(BootError::UnsupportedPhysAddrWidth)
        } else {
            Ok(Self(bits))
        }
    }

    /// Returns the bit width.
    pub const fn bits(self) -> u8 {
        self.0
    }

    /// Exclusive upper bound (`1 << bits`) for half-open physical ranges.
    pub const fn exclusive_limit(self) -> u64 {
        1u64 << self.0
    }
}

/// Probes the supported physical-address width on the running CPU.
///
/// Fails closed if the CPU does not advertise extended leaf `0x8000_0008`
/// or reports an invalid width.
pub fn probe_phys_addr_width() -> Result<PhysAddrWidth, BootError> {
    #[cfg(target_arch = "x86_64")]
    {
        let max_ext = core::arch::x86_64::__cpuid(0x8000_0000).eax;
        if max_ext < 0x8000_0008 {
            return Err(BootError::UnsupportedPhysAddrWidth);
        }
        let leaf = core::arch::x86_64::__cpuid(0x8000_0008);
        let bits = (leaf.eax & 0xff) as u8;
        PhysAddrWidth::new(bits)
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        Err(BootError::UnsupportedPhysAddrWidth)
    }
}

/// Validated, non-empty, half-open physical address range `[start, end)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PhysRange {
    start: u64,
    end: u64,
}

impl PhysRange {
    /// Constructs `[start, end)` after validating non-emptiness and width.
    pub const fn new(start: u64, end: u64, width: PhysAddrWidth) -> Result<Self, BootError> {
        if start >= end {
            return if start == end {
                Err(BootError::ZeroLengthRange)
            } else {
                Err(BootError::InvalidRange)
            };
        }
        if end > width.exclusive_limit() {
            return Err(BootError::PhysAddressOutOfRange);
        }
        Ok(Self { start, end })
    }

    /// Constructs `[base, base + len)` with checked addition and width check.
    pub const fn from_base_len(
        base: u64,
        len: u64,
        width: PhysAddrWidth,
    ) -> Result<Self, BootError> {
        if len == 0 {
            return Err(BootError::ZeroLengthRange);
        }
        let Some(end) = base.checked_add(len) else {
            return Err(BootError::ArithmeticOverflow);
        };
        Self::new(base, end, width)
    }

    /// Constructs `[base, base + len)` requiring `align` (power of two) alignment.
    pub const fn from_base_len_aligned(
        base: u64,
        len: u64,
        align: u64,
        width: PhysAddrWidth,
    ) -> Result<Self, BootError> {
        if align == 0 || !align.is_power_of_two() {
            return Err(BootError::InvalidRange);
        }
        if (base & (align - 1)) != 0 || (len & (align - 1)) != 0 {
            return Err(BootError::MisalignedAddress);
        }
        Self::from_base_len(base, len, width)
    }

    pub const fn start(self) -> u64 {
        self.start
    }

    pub const fn end(self) -> u64 {
        self.end
    }

    pub const fn len(self) -> u64 {
        self.end - self.start
    }

    pub const fn is_empty(self) -> bool {
        false
    }

    pub const fn overlaps(self, other: Self) -> bool {
        self.start < other.end && other.start < self.end
    }

    pub const fn contains(self, other: Self) -> bool {
        self.start <= other.start && other.end <= self.end
    }
}

/// Fixed-capacity byte buffer with no heap allocation.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct BoundedBytes<const N: usize> {
    len: usize,
    data: [u8; N],
}

impl<const N: usize> BoundedBytes<N> {
    pub const fn empty() -> Self {
        Self {
            len: 0,
            data: [0; N],
        }
    }

    /// Copies `bytes` into `self` in place, failing with `kind` if `bytes.len() > N`.
    pub fn write_from_slice(&mut self, bytes: &[u8], kind: CapacityKind) -> Result<(), BootError> {
        if bytes.len() > N {
            return Err(BootError::CapacityOverflow(kind));
        }
        self.data[..bytes.len()].copy_from_slice(bytes);
        self.len = bytes.len();
        Ok(())
    }

    /// Copies `bytes` into fixed storage, failing with `kind` if `bytes.len() > N`.
    pub fn try_from_slice(bytes: &[u8], kind: CapacityKind) -> Result<Self, BootError> {
        if bytes.len() > N {
            return Err(BootError::CapacityOverflow(kind));
        }
        let mut out = Self::empty();
        out.data[..bytes.len()].copy_from_slice(bytes);
        out.len = bytes.len();
        Ok(out)
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.data[..self.len]
    }

    pub const fn len(&self) -> usize {
        self.len
    }

    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }
}

impl<const N: usize> core::fmt::Debug for BoundedBytes<N> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("BoundedBytes")
            .field("len", &self.len)
            .finish()
    }
}

/// Internal Boot Contract version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContractVersion {
    pub major: u16,
    pub minor: u16,
}

impl ContractVersion {
    pub const CURRENT: Self = Self {
        major: CONTRACT_VERSION_MAJOR,
        minor: CONTRACT_VERSION_MINOR,
    };

    pub const fn is_compatible_with(self, expected_major: u16) -> bool {
        self.major == expected_major
    }
}

/// Normalized boot feature flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BootFeatures(u64);

impl BootFeatures {
    pub const FRAMEBUFFER: Self = Self(1 << 0);
    pub const FIRMWARE_RSDP: Self = Self(1 << 1);
    pub const CMDLINE: Self = Self(1 << 2);
    pub const MODULES: Self = Self(1 << 3);
    pub const HHDM: Self = Self(1 << 4);

    pub const fn empty() -> Self {
        Self(0)
    }

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    pub const fn bits(self) -> u64 {
        self.0
    }
}

/// Bootloader identity and protocol revision metadata.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BootloaderInfo {
    pub name: BoundedBytes<MAX_BOOTLOADER_NAME_BYTES>,
    pub version: BoundedBytes<MAX_BOOTLOADER_VERSION_BYTES>,
    pub protocol_revision: u64,
}

/// Kernel image physical and virtual placement metadata.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KernelImageInfo {
    pub phys_range: PhysRange,
    pub virtual_base: u64,
}

/// Normalized descriptor for a bootloader-provided module.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BootModule {
    pub name: BoundedBytes<MAX_MODULE_NAME_BYTES>,
    pub phys_range: PhysRange,
}

/// Normalized framebuffer metadata (no virtual mapping implied).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FramebufferInfo {
    pub phys_range: PhysRange,
    pub width: u64,
    pub height: u64,
    pub pitch: u64,
    pub bpp: u16,
    pub memory_model: u8,
    pub red_mask_size: u8,
    pub red_mask_shift: u8,
    pub green_mask_size: u8,
    pub green_mask_shift: u8,
    pub blue_mask_size: u8,
    pub blue_mask_shift: u8,
}

/// Kind of validated firmware table locator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FirmwareLocatorKind {
    AcpiRsdp,
}

/// Validated firmware-table locator (no table parsing implied).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FirmwareLocator {
    pub kind: FirmwareLocatorKind,
    pub phys_addr: u64,
}

/// Bounded diagnostic events emitted during normalization and validation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BootDiagnostic {
    CmdlineOmittedOversized,
    MemoryMapConflictNormalized,
    UncertainOwnershipReserved,
    FramebufferOmittedInvalid,
}

/// Fixed-capacity diagnostic log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BoundedDiagnostics {
    items: [Option<BootDiagnostic>; MAX_DIAGNOSTICS],
    len: usize,
    overflowed: bool,
}

impl BoundedDiagnostics {
    pub const fn new() -> Self {
        Self {
            items: [None; MAX_DIAGNOSTICS],
            len: 0,
            overflowed: false,
        }
    }

    pub fn push(&mut self, diag: BootDiagnostic) {
        if self.len < MAX_DIAGNOSTICS {
            self.items[self.len] = Some(diag);
            self.len += 1;
        } else {
            self.overflowed = true;
        }
    }

    pub fn as_slice(&self) -> &[Option<BootDiagnostic>] {
        &self.items[..self.len]
    }

    pub const fn len(&self) -> usize {
        self.len
    }

    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub const fn overflowed(&self) -> bool {
        self.overflowed
    }
}

impl Default for BoundedDiagnostics {
    fn default() -> Self {
        Self::new()
    }
}

/// Fixed-capacity list of boot modules.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BootModuleList {
    items: [Option<BootModule>; MAX_BOOT_MODULES],
    len: usize,
}

impl BootModuleList {
    pub const fn new() -> Self {
        Self {
            items: [None; MAX_BOOT_MODULES],
            len: 0,
        }
    }

    /// Initializes an uninitialized `BootModuleList` slot in place without
    /// staging a full-size value on the stack.
    ///
    /// # Safety
    /// `ptr` must be valid for writes and properly aligned for `Self`.
    pub(crate) unsafe fn init_empty_at(ptr: *mut Self) {
        // SAFETY: Caller guarantees `ptr` is valid and aligned for `Self`.
        unsafe {
            let items_ptr = core::ptr::addr_of_mut!((*ptr).items).cast::<Option<BootModule>>();
            for i in 0..MAX_BOOT_MODULES {
                items_ptr.add(i).write(None);
            }
            core::ptr::addr_of_mut!((*ptr).len).write(0);
        }
    }

    /// Appends a new module slot in place and returns a mutable reference to it
    /// so callers can populate fields without staging a full `BootModule`.
    pub(crate) fn push_empty(&mut self) -> Result<&mut BootModule, BootError> {
        if self.len >= MAX_BOOT_MODULES {
            return Err(BootError::CapacityOverflow(CapacityKind::BootModules));
        }
        let idx = self.len;
        self.items[idx] = Some(BootModule {
            name: BoundedBytes::empty(),
            phys_range: PhysRange { start: 0, end: 1 },
        });
        self.len += 1;
        Ok(self.items[idx].as_mut().unwrap())
    }

    pub fn push(&mut self, module: BootModule) -> Result<(), BootError> {
        if self.len >= MAX_BOOT_MODULES {
            return Err(BootError::CapacityOverflow(CapacityKind::BootModules));
        }
        self.items[self.len] = Some(module);
        self.len += 1;
        Ok(())
    }

    pub const fn len(&self) -> usize {
        self.len
    }

    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn get(&self, idx: usize) -> Option<&BootModule> {
        if idx < self.len {
            self.items[idx].as_ref()
        } else {
            None
        }
    }
}

impl Default for BootModuleList {
    fn default() -> Self {
        Self::new()
    }
}

/// Complete, normalized, bootloader-independent Boot Contract.
#[derive(Debug, Clone)]
pub struct BootContract {
    pub version: ContractVersion,
    pub phys_addr_width: PhysAddrWidth,
    pub features: BootFeatures,
    pub bootloader: BootloaderInfo,
    pub hhdm_offset: Option<u64>,
    pub kernel_image: KernelImageInfo,
    pub memory_map: NormalizedMemoryMap,
    pub modules: BootModuleList,
    pub framebuffer: Option<FramebufferInfo>,
    pub firmware: Option<FirmwareLocator>,
    pub cmdline: Option<BoundedBytes<MAX_CMDLINE_BYTES>>,
    pub ownership: OwnershipInventory,
    pub diagnostics: BoundedDiagnostics,
}

impl BootContract {
    /// Initializes an uninitialized `BootContract` in place with safe empty
    /// defaults so callers can populate it without staging a ~70 KiB stack copy.
    ///
    /// # Safety
    /// `ptr` must be valid for writes and properly aligned for `Self`.
    pub(crate) unsafe fn init_empty_at(ptr: *mut Self) {
        // SAFETY: Caller guarantees `ptr` is valid and aligned for `Self`;
        // every field is initialized before `ptr` is read as `&mut Self`.
        unsafe {
            core::ptr::addr_of_mut!((*ptr).version).write(ContractVersion::CURRENT);
            core::ptr::addr_of_mut!((*ptr).phys_addr_width)
                .write(PhysAddrWidth(MIN_X86_64_PHYS_BITS));
            core::ptr::addr_of_mut!((*ptr).features).write(BootFeatures::empty());
            core::ptr::addr_of_mut!((*ptr).bootloader).write(BootloaderInfo {
                name: BoundedBytes::empty(),
                version: BoundedBytes::empty(),
                protocol_revision: 0,
            });
            core::ptr::addr_of_mut!((*ptr).hhdm_offset).write(None);
            core::ptr::addr_of_mut!((*ptr).kernel_image).write(KernelImageInfo {
                phys_range: PhysRange { start: 0, end: 1 },
                virtual_base: 0,
            });
            NormalizedMemoryMap::init_empty_at(core::ptr::addr_of_mut!((*ptr).memory_map));
            BootModuleList::init_empty_at(core::ptr::addr_of_mut!((*ptr).modules));
            core::ptr::addr_of_mut!((*ptr).framebuffer).write(None);
            core::ptr::addr_of_mut!((*ptr).firmware).write(None);
            core::ptr::addr_of_mut!((*ptr).cmdline).write(None);
            OwnershipInventory::init_empty_at(core::ptr::addr_of_mut!((*ptr).ownership));
            core::ptr::addr_of_mut!((*ptr).diagnostics).write(BoundedDiagnostics::new());
        }
    }

    /// Validates mandatory invariants before publication.
    pub fn validate(&self) -> Result<(), BootError> {
        if !self.version.is_compatible_with(CONTRACT_VERSION_MAJOR) {
            return Err(BootError::UnsupportedContractMajorVersion);
        }
        if self.bootloader.name.is_empty() {
            return Err(BootError::MissingMandatoryData("bootloader name"));
        }
        if self.memory_map.is_empty() {
            return Err(BootError::MissingMandatoryData("normalized memory map"));
        }
        // Re-validate kernel image range against declared width.
        PhysRange::new(
            self.kernel_image.phys_range.start(),
            self.kernel_image.phys_range.end(),
            self.phys_addr_width,
        )?;
        // Validate sortedness, non-overlap, and width of every normalized region.
        self.memory_map.validate(self.phys_addr_width)?;
        // Validate module ranges and non-empty names.
        for i in 0..self.modules.len() {
            let m = self
                .modules
                .get(i)
                .ok_or(BootError::MalformedResponse("module slot"))?;
            if m.name.is_empty() {
                return Err(BootError::MissingMandatoryData("module name"));
            }
            PhysRange::new(
                m.phys_range.start(),
                m.phys_range.end(),
                self.phys_addr_width,
            )?;
        }
        if let Some(fb) = self.framebuffer {
            PhysRange::new(
                fb.phys_range.start(),
                fb.phys_range.end(),
                self.phys_addr_width,
            )?;
            if fb.width == 0 || fb.height == 0 || fb.pitch == 0 || fb.bpp == 0 {
                return Err(BootError::MalformedResponse("framebuffer geometry"));
            }
        }
        if let Some(fw) = self.firmware
            && fw.phys_addr >= self.phys_addr_width.exclusive_limit()
        {
            return Err(BootError::PhysAddressOutOfRange);
        }
        self.ownership.validate()?;
        Ok(())
    }
}

const SLOT_UNINIT: u8 = 0;
const SLOT_PUBLISHING: u8 = 1;
const SLOT_PUBLISHED: u8 = 2;

/// Single-assignment, all-or-nothing immutable publication slot.
pub struct BootContractSlot {
    state: AtomicU8,
    value: UnsafeCell<MaybeUninit<BootContract>>,
}

// SAFETY: `state` synchronizes one-time initialization before shared `&BootContract` access.
unsafe impl Sync for BootContractSlot {}

impl BootContractSlot {
    pub const fn new() -> Self {
        Self {
            state: AtomicU8::new(SLOT_UNINIT),
            value: UnsafeCell::new(MaybeUninit::uninit()),
        }
    }

    /// Transactionally constructs, validates, and publishes a `BootContract`
    /// directly inside this slot's storage without staging a full `BootContract`
    /// on the stack.
    ///
    /// On any construction or validation error, the slot reverts to
    /// uninitialized (`SLOT_UNINIT`), keeping `get()` == `None`.
    pub fn publish_with<F>(&self, build: F) -> Result<&BootContract, BootError>
    where
        F: FnOnce(&mut BootContract) -> Result<(), BootError>,
    {
        if self
            .state
            .compare_exchange(
                SLOT_UNINIT,
                SLOT_PUBLISHING,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
        {
            return Err(BootError::AlreadyPublished);
        }

        // SAFETY: Exclusive writer while state is SLOT_PUBLISHING.
        let ptr = unsafe { (*self.value.get()).as_mut_ptr() };
        // SAFETY: Exclusive writer while state is SLOT_PUBLISHING.
        unsafe {
            BootContract::init_empty_at(ptr);
        }
        // SAFETY: `init_empty_at` initialized every field of `BootContract`.
        let contract_mut = unsafe { &mut *ptr };

        if let Err(err) = build(contract_mut).and_then(|()| contract_mut.validate()) {
            // SAFETY: `contract_mut` is initialized and exclusively owned;
            // revert to SLOT_UNINIT before returning so no partial state is visible.
            unsafe {
                core::ptr::drop_in_place(ptr);
            }
            self.state.store(SLOT_UNINIT, Ordering::Release);
            return Err(err);
        }

        self.state.store(SLOT_PUBLISHED, Ordering::Release);
        // SAFETY: State is now SLOT_PUBLISHED and immutable for the slot's lifetime.
        Ok(unsafe { (*self.value.get()).assume_init_ref() })
    }

    /// Validates `contract` and publishes it immutably if valid.
    ///
    /// On any validation failure, the slot remains uninitialized so no partial
    /// contract is ever visible.
    pub fn publish(&self, contract: BootContract) -> Result<&BootContract, BootError> {
        contract.validate()?;
        if self
            .state
            .compare_exchange(
                SLOT_UNINIT,
                SLOT_PUBLISHING,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
        {
            return Err(BootError::AlreadyPublished);
        }
        // SAFETY: Exclusive writer while state is SLOT_PUBLISHING.
        unsafe {
            (*self.value.get()).write(contract);
        }
        self.state.store(SLOT_PUBLISHED, Ordering::Release);
        // SAFETY: State is now SLOT_PUBLISHED and immutable for the slot's lifetime.
        Ok(unsafe { (*self.value.get()).assume_init_ref() })
    }

    /// Returns the published immutable contract, or `None` if not yet published.
    pub fn get(&self) -> Option<&BootContract> {
        if self.state.load(Ordering::Acquire) == SLOT_PUBLISHED {
            // SAFETY: SLOT_PUBLISHED is only reached after `value` is initialized.
            Some(unsafe { (*self.value.get()).assume_init_ref() })
        } else {
            None
        }
    }
}

impl Default for BootContractSlot {
    fn default() -> Self {
        Self::new()
    }
}

/// Global immutable Boot Contract publication slot.
pub static BOOT_CONTRACT: BootContractSlot = BootContractSlot::new();

/// Returns the published global Boot Contract, if publication succeeded.
pub fn published_contract() -> Option<&'static BootContract> {
    BOOT_CONTRACT.get()
}
