// SPDX-License-Identifier: GPL-2.0-or-later

//! GOP-compatible framebuffer validation, memory-map reconciliation, ownership
//! lifetime state machine, volatile MMIO surface, and bounded GOP backend (`WP-15`,
//! `FNC-V-01`, `FNC-V-02`, `FNC-V-03`, `FNC-V-04`).
//!
//! Consumes normalized Boot Contract [`FramebufferInfo`] only; zero Limine or
//! post-boot UEFI Boot Services dependencies.

use ferrum_abi::console::{
    BACKEND_STATE_DEGRADED, BACKEND_STATE_FAILED, BACKEND_STATE_INITIALIZING, BACKEND_STATE_READY,
    BACKEND_STATE_UNAVAILABLE, DEGRADED_NONE, DEGRADED_QUEUE_OVERFLOW,
};

use crate::boot::{
    BootContract, FramebufferInfo, MemoryClass, OwnerClass, PhysAddrWidth, ReservationKind,
};
use crate::vmm::PAGE_SIZE;

use super::renderer::{FramebufferSurface, GopTextRenderer, PixelFormat, TextColor};
use super::{CONSOLE_RECORD_MAX, ConsoleError};

/// Conservative GOP validation bounds.
pub const MIN_FB_WIDTH: u64 = 8;
pub const MIN_FB_HEIGHT: u64 = 16;
pub const MAX_FB_WIDTH: u64 = 8192;
pub const MAX_FB_HEIGHT: u64 = 8192;
pub const MAX_FB_BYTES: u64 = 64 * 1024 * 1024;

/// Independent GOP queue capacity and per-step rendering budget.
/// `32 * 256 B = 8 KiB` statically allocated in `.bss`.
pub const GOP_TX_QUEUE_CAP: usize = 32;
pub const GOP_RENDER_BUDGET_CHARS_PER_STEP: usize = 256;

/// Explicit validation and reconciliation failure reasons (`FNC-V-01`, `FNC-V-02`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FramebufferValidationError {
    MissingDescriptor,
    NullBase,
    MisalignedBase,
    ZeroDimension,
    DimensionOutOfBounds,
    UnsupportedMemoryModel,
    UnsupportedBpp,
    InvalidColorMask,
    OverlappingColorMasks,
    UndersizedPitch,
    ArithmeticOverflow,
    RangeTooSmall,
    PhysAddressOutOfRange,
    ExceedsMaxBytes,
    MemoryMapConflictUsable,
    MemoryMapConflictReclaimable,
    MemoryMapConflictUnusableOrUnknown,
    KernelImageOverlap,
    BootModuleOverlap,
    UncoveredByDeviceOrReserved,
    OwnershipReclaimableOverlap,
    PmmNotExcluded,
}

/// Completely validated framebuffer geometry and 4 KiB-page mapping envelope.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ValidatedFramebuffer {
    pub phys_base: u64,
    pub total_bytes: u64,
    pub mapped_phys_start: u64,
    pub mapped_phys_end: u64,
    pub mapped_page_count: u64,
    pub width: u64,
    pub height: u64,
    pub pitch: u64,
    pub pixel_format: PixelFormat,
}

/// Validates a normalized [`FramebufferInfo`] descriptor with checked arithmetic
/// before any reservation, mapping, or surface access (`FNC-V-01`).
pub fn validate_framebuffer_descriptor(
    fb: &FramebufferInfo,
    width: PhysAddrWidth,
) -> Result<ValidatedFramebuffer, FramebufferValidationError> {
    let base = fb.phys_range.start();
    if base == 0 {
        return Err(FramebufferValidationError::NullBase);
    }
    if (base & (PAGE_SIZE - 1)) != 0 {
        return Err(FramebufferValidationError::MisalignedBase);
    }
    if fb.width == 0 || fb.height == 0 || fb.pitch == 0 {
        return Err(FramebufferValidationError::ZeroDimension);
    }
    if fb.width < MIN_FB_WIDTH
        || fb.height < MIN_FB_HEIGHT
        || fb.width > MAX_FB_WIDTH
        || fb.height > MAX_FB_HEIGHT
    {
        return Err(FramebufferValidationError::DimensionOutOfBounds);
    }
    // 1 == normalized RGB pixel model.
    if fb.memory_model != 1 {
        return Err(FramebufferValidationError::UnsupportedMemoryModel);
    }
    let bytes_per_pixel: u8 = match fb.bpp {
        16 => 2,
        24 => 3,
        32 => 4,
        _ => return Err(FramebufferValidationError::UnsupportedBpp),
    };

    // Validate RGB color masks fit within `bpp` and do not overlap.
    let masks = [
        (fb.red_mask_size, fb.red_mask_shift),
        (fb.green_mask_size, fb.green_mask_shift),
        (fb.blue_mask_size, fb.blue_mask_shift),
    ];
    let mut used_bits = 0u32;
    for (size, shift) in masks {
        if size == 0 {
            return Err(FramebufferValidationError::InvalidColorMask);
        }
        let end_bit = (shift as u16)
            .checked_add(size as u16)
            .ok_or(FramebufferValidationError::ArithmeticOverflow)?;
        if end_bit > fb.bpp {
            return Err(FramebufferValidationError::InvalidColorMask);
        }
        let mask_bits = if size >= 32 {
            u32::MAX
        } else {
            ((1u32 << size) - 1) << shift
        };
        if (used_bits & mask_bits) != 0 {
            return Err(FramebufferValidationError::OverlappingColorMasks);
        }
        used_bits |= mask_bits;
    }

    let min_row_bytes = fb
        .width
        .checked_mul(bytes_per_pixel as u64)
        .ok_or(FramebufferValidationError::ArithmeticOverflow)?;
    if fb.pitch < min_row_bytes {
        return Err(FramebufferValidationError::UndersizedPitch);
    }

    let total_bytes = fb
        .height
        .checked_mul(fb.pitch)
        .ok_or(FramebufferValidationError::ArithmeticOverflow)?;
    if total_bytes > MAX_FB_BYTES {
        return Err(FramebufferValidationError::ExceedsMaxBytes);
    }
    if fb.phys_range.len() < total_bytes {
        return Err(FramebufferValidationError::RangeTooSmall);
    }

    // Prove the last pixel byte offset stays strictly within `total_bytes`.
    let last_row = (fb.height - 1)
        .checked_mul(fb.pitch)
        .ok_or(FramebufferValidationError::ArithmeticOverflow)?;
    let last_col = (fb.width - 1)
        .checked_mul(bytes_per_pixel as u64)
        .ok_or(FramebufferValidationError::ArithmeticOverflow)?;
    let last_end = last_row
        .checked_add(last_col)
        .and_then(|v| v.checked_add(bytes_per_pixel as u64))
        .ok_or(FramebufferValidationError::ArithmeticOverflow)?;
    if last_end > total_bytes {
        return Err(FramebufferValidationError::UndersizedPitch);
    }

    let phys_end = base
        .checked_add(total_bytes)
        .ok_or(FramebufferValidationError::ArithmeticOverflow)?;
    if phys_end > width.exclusive_limit() {
        return Err(FramebufferValidationError::PhysAddressOutOfRange);
    }

    let mapped_phys_start = base & !(PAGE_SIZE - 1);
    let mapped_phys_end = phys_end
        .checked_add(PAGE_SIZE - 1)
        .map(|v| v & !(PAGE_SIZE - 1))
        .ok_or(FramebufferValidationError::ArithmeticOverflow)?;
    if mapped_phys_end > width.exclusive_limit() || mapped_phys_end <= mapped_phys_start {
        return Err(FramebufferValidationError::PhysAddressOutOfRange);
    }
    let mapped_page_count = (mapped_phys_end - mapped_phys_start) / PAGE_SIZE;

    Ok(ValidatedFramebuffer {
        phys_base: base,
        total_bytes,
        mapped_phys_start,
        mapped_phys_end,
        mapped_page_count,
        width: fb.width,
        height: fb.height,
        pitch: fb.pitch,
        pixel_format: PixelFormat {
            bpp: fb.bpp,
            bytes_per_pixel,
            red_mask_size: fb.red_mask_size,
            red_mask_shift: fb.red_mask_shift,
            green_mask_size: fb.green_mask_size,
            green_mask_shift: fb.green_mask_shift,
            blue_mask_size: fb.blue_mask_size,
            blue_mask_shift: fb.blue_mask_shift,
        },
    })
}

/// Reconciles the validated framebuffer page envelope against the normalized Boot Contract
/// memory map, Kernel image, boot modules, and ownership inventory (`FNC-V-02`).
pub fn reconcile_framebuffer_with_contract(
    validated: &ValidatedFramebuffer,
    contract: &BootContract,
) -> Result<(), FramebufferValidationError> {
    let start = validated.mapped_phys_start;
    let end = validated.mapped_phys_end;

    let k_range = contract.kernel_image.phys_range;
    if start < k_range.end() && k_range.start() < end {
        return Err(FramebufferValidationError::KernelImageOverlap);
    }
    for i in 0..contract.modules.len() {
        if let Some(m) = contract.modules.get(i)
            && start < m.phys_range.end()
            && m.phys_range.start() < end
        {
            return Err(FramebufferValidationError::BootModuleOverlap);
        }
    }

    // Track complete contiguous coverage across `[start, end)` by Device/Reserved entries.
    // The normalized memory map is sorted and non-overlapping.
    let mut covered_cursor = start;
    for i in 0..contract.memory_map.len() {
        let Some(reg) = contract.memory_map.get(i) else {
            continue;
        };
        if !(start < reg.range.end() && reg.range.start() < end) {
            continue;
        }
        match reg.class {
            MemoryClass::Usable => {
                return Err(FramebufferValidationError::MemoryMapConflictUsable);
            }
            MemoryClass::BootloaderReclaimable | MemoryClass::FirmwareReclaimable => {
                return Err(FramebufferValidationError::MemoryMapConflictReclaimable);
            }
            MemoryClass::Unusable | MemoryClass::Unknown => {
                return Err(FramebufferValidationError::MemoryMapConflictUnusableOrUnknown);
            }
            MemoryClass::Device | MemoryClass::Reserved => {
                if (reg.overlay_mask & (ReservationKind::UncertainOwnership as u8)) != 0 {
                    return Err(FramebufferValidationError::MemoryMapConflictUnusableOrUnknown);
                }
                if (reg.overlay_mask & (ReservationKind::KernelImage as u8)) != 0 {
                    return Err(FramebufferValidationError::KernelImageOverlap);
                }
                if (reg.overlay_mask & (ReservationKind::BootModule as u8)) != 0 {
                    return Err(FramebufferValidationError::BootModuleOverlap);
                }
                let forbidden_reclaim_or_meta = (ReservationKind::BootloaderResponse as u8)
                    | (ReservationKind::MemoryMapStorage as u8)
                    | (ReservationKind::FirmwareReference as u8)
                    | (ReservationKind::BootContractStorage as u8);
                if (reg.overlay_mask & forbidden_reclaim_or_meta) != 0 {
                    return Err(FramebufferValidationError::OwnershipReclaimableOverlap);
                }
                let seg_start = reg.range.start().max(start);
                let seg_end = reg.range.end().min(end);
                if seg_start > covered_cursor {
                    return Err(FramebufferValidationError::UncoveredByDeviceOrReserved);
                }
                if seg_end > covered_cursor {
                    covered_cursor = seg_end;
                }
            }
        }
    }
    if covered_cursor < end {
        return Err(FramebufferValidationError::UncoveredByDeviceOrReserved);
    }

    for i in 0..contract.ownership.len() {
        if let Some(rec) = contract.ownership.get(i)
            && matches!(
                rec.owner,
                OwnerClass::BootloaderReclaimable | OwnerClass::FirmwareRetained
            )
            && let Some(r) = rec.range
            && start < r.end()
            && r.start() < end
        {
            return Err(FramebufferValidationError::OwnershipReclaimableOverlap);
        }
    }

    Ok(())
}

/// Validates and reconciles the optional framebuffer in `contract`.
pub fn validate_and_reconcile_framebuffer(
    contract: &BootContract,
) -> Result<ValidatedFramebuffer, FramebufferValidationError> {
    let fb = contract
        .framebuffer
        .as_ref()
        .ok_or(FramebufferValidationError::MissingDescriptor)?;
    let validated = validate_framebuffer_descriptor(fb, contract.phys_addr_width)?;
    reconcile_framebuffer_with_contract(&validated, contract)?;
    Ok(validated)
}

/// Strict framebuffer ownership/mapping lifetime state machine (`WP-15 §12.3`, `FNC-V-03`).
///
/// The PMM reservation remains held through `Invalidated` and can only reach `Released`
/// after explicit proof that all mappings/access have quiesced AND platform ownership ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FramebufferLifetimeState {
    Unreserved,
    Reserved,
    Mapped,
    Active,
    Invalidated,
    Quiesced,
    Released,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FramebufferLifetime {
    state: FramebufferLifetimeState,
    pmm_reserved: bool,
}

impl FramebufferLifetime {
    pub const fn new() -> Self {
        Self {
            state: FramebufferLifetimeState::Unreserved,
            pmm_reserved: false,
        }
    }

    pub const fn state(&self) -> FramebufferLifetimeState {
        self.state
    }

    pub const fn is_pmm_reserved(&self) -> bool {
        self.pmm_reserved
    }

    pub const fn is_accessible(&self) -> bool {
        matches!(self.state, FramebufferLifetimeState::Active)
    }

    pub fn mark_reserved(&mut self) -> Result<(), ConsoleError> {
        if self.state != FramebufferLifetimeState::Unreserved {
            return Err(ConsoleError::InvalidTransition);
        }
        self.state = FramebufferLifetimeState::Reserved;
        self.pmm_reserved = true;
        Ok(())
    }

    pub fn mark_mapped(&mut self) -> Result<(), ConsoleError> {
        if self.state != FramebufferLifetimeState::Reserved {
            return Err(ConsoleError::InvalidTransition);
        }
        self.state = FramebufferLifetimeState::Mapped;
        Ok(())
    }

    pub fn activate(&mut self) -> Result<(), ConsoleError> {
        if self.state != FramebufferLifetimeState::Mapped {
            return Err(ConsoleError::InvalidTransition);
        }
        self.state = FramebufferLifetimeState::Active;
        Ok(())
    }

    /// Disables surface access immediately while preserving the PMM reservation.
    pub fn invalidate(&mut self) {
        if matches!(
            self.state,
            FramebufferLifetimeState::Reserved
                | FramebufferLifetimeState::Mapped
                | FramebufferLifetimeState::Active
        ) {
            self.state = FramebufferLifetimeState::Invalidated;
        }
    }

    /// Advances from `Invalidated` to `Quiesced` once worker/access quiescence is proven.
    pub fn mark_quiesced(&mut self, access_quiesced: bool) -> Result<(), ConsoleError> {
        if !access_quiesced || self.state != FramebufferLifetimeState::Invalidated {
            return Err(ConsoleError::InvalidTransition);
        }
        self.state = FramebufferLifetimeState::Quiesced;
        Ok(())
    }

    /// Releases the reservation ONLY when both quiescence and ended platform ownership are proven.
    pub fn try_release(&mut self, platform_ownership_ended: bool) -> Result<(), ConsoleError> {
        if !platform_ownership_ended || self.state != FramebufferLifetimeState::Quiesced {
            return Err(ConsoleError::InvalidTransition);
        }
        self.state = FramebufferLifetimeState::Released;
        self.pmm_reserved = false;
        Ok(())
    }
}

impl Default for FramebufferLifetime {
    fn default() -> Self {
        Self::new()
    }
}

/// Volatile MMIO framebuffer surface mapped at `virt_base` with `CacheMode::Uncacheable`.
pub struct VolatileMmioSurface {
    virt_base: usize,
    total_bytes: usize,
    lifetime: FramebufferLifetime,
}

impl VolatileMmioSurface {
    pub const fn empty() -> Self {
        Self {
            virt_base: 0,
            total_bytes: 0,
            lifetime: FramebufferLifetime::new(),
        }
    }

    /// Attaches a validated, UC-mapped framebuffer virtual range.
    ///
    /// # Safety
    /// Caller must guarantee `[virt_base, virt_base + total_bytes)` is mapped read-write,
    /// supervisor-only, non-executable, and Strong Uncacheable (`UC`) with no incompatible
    /// alias for the entire duration `lifetime.is_accessible()` remains `true`.
    pub unsafe fn attach_mapped(
        &mut self,
        virt_base: usize,
        total_bytes: usize,
    ) -> Result<(), ConsoleError> {
        if virt_base == 0 || total_bytes == 0 || virt_base.checked_add(total_bytes).is_none() {
            return Err(ConsoleError::InvalidGeometry);
        }
        self.virt_base = virt_base;
        self.total_bytes = total_bytes;
        self.lifetime = FramebufferLifetime::new();
        self.lifetime.mark_reserved()?;
        self.lifetime.mark_mapped()?;
        self.lifetime.activate()?;
        Ok(())
    }

    pub const fn lifetime(&self) -> &FramebufferLifetime {
        &self.lifetime
    }

    pub fn invalidate(&mut self) {
        self.lifetime.invalidate();
    }

    pub fn try_quiesce_and_release(
        &mut self,
        access_quiesced: bool,
        platform_ownership_ended: bool,
    ) -> Result<(), ConsoleError> {
        if self.lifetime.state() != FramebufferLifetimeState::Invalidated {
            self.lifetime.invalidate();
        }
        self.lifetime.mark_quiesced(access_quiesced)?;
        self.lifetime.try_release(platform_ownership_ended)
    }
}

impl FramebufferSurface for VolatileMmioSurface {
    fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    fn is_accessible(&self) -> bool {
        self.lifetime.is_accessible() && self.virt_base != 0
    }

    fn write_pixel_bytes(
        &mut self,
        byte_offset: usize,
        pixel: u32,
        bpp_bytes: u8,
    ) -> Result<(), ConsoleError> {
        if !self.is_accessible() {
            return Err(ConsoleError::SurfaceInvalidated);
        }
        let end = byte_offset
            .checked_add(bpp_bytes as usize)
            .ok_or(ConsoleError::ArithmeticOverflow)?;
        if end > self.total_bytes {
            return Err(ConsoleError::OutOfBounds);
        }
        let base_ptr = self.virt_base as *mut u8;
        match bpp_bytes {
            4 => {
                if (byte_offset & 3) == 0 && (self.virt_base & 3) == 0 {
                    // SAFETY: `attach_mapped` guarantees the validated UC MMIO mapping covers
                    // `[virt_base, virt_base + total_bytes)` and `end <= total_bytes`.
                    unsafe {
                        core::ptr::write_volatile(base_ptr.add(byte_offset) as *mut u32, pixel);
                    }
                } else {
                    let b = pixel.to_le_bytes();
                    for (i, &byte) in b.iter().enumerate() {
                        // SAFETY: Validated checked offset within UC MMIO mapping.
                        unsafe {
                            core::ptr::write_volatile(base_ptr.add(byte_offset + i), byte);
                        }
                    }
                }
            }
            3 => {
                let b = pixel.to_le_bytes();
                for (i, &byte) in b.iter().enumerate().take(3) {
                    // SAFETY: Validated checked offset within UC MMIO mapping.
                    unsafe {
                        core::ptr::write_volatile(base_ptr.add(byte_offset + i), byte);
                    }
                }
            }
            2 => {
                let b = (pixel as u16).to_le_bytes();
                for (i, &byte) in b.iter().enumerate() {
                    // SAFETY: Validated checked offset within UC MMIO mapping.
                    unsafe {
                        core::ptr::write_volatile(base_ptr.add(byte_offset + i), byte);
                    }
                }
            }
            _ => return Err(ConsoleError::InvalidGeometry),
        }
        Ok(())
    }

    fn fill_span(
        &mut self,
        byte_offset: usize,
        count: usize,
        pixel: u32,
        bpp_bytes: u8,
    ) -> Result<(), ConsoleError> {
        if !self.is_accessible() {
            return Err(ConsoleError::SurfaceInvalidated);
        }
        if bpp_bytes == 4 && (byte_offset & 3) == 0 && (self.virt_base & 3) == 0 {
            let span_bytes = count
                .checked_mul(4)
                .ok_or(ConsoleError::ArithmeticOverflow)?;
            let end = byte_offset
                .checked_add(span_bytes)
                .ok_or(ConsoleError::ArithmeticOverflow)?;
            if end > self.total_bytes {
                return Err(ConsoleError::OutOfBounds);
            }
            let ptr = (self.virt_base + byte_offset) as *mut u32;
            let mut i = 0usize;
            while i < count {
                // SAFETY: `attach_mapped` guarantees `[virt_base, virt_base + total_bytes)` is
                // mapped RW, supervisor-only, NX, and Strong Uncacheable (`UC`); `end <=
                // total_bytes` and 4-byte alignment were checked above.
                unsafe {
                    core::ptr::write_volatile(ptr.add(i), pixel);
                }
                i += 1;
            }
            return Ok(());
        }
        let stride = bpp_bytes as usize;
        for i in 0..count {
            let off = i
                .checked_mul(stride)
                .and_then(|d| byte_offset.checked_add(d))
                .ok_or(ConsoleError::ArithmeticOverflow)?;
            self.write_pixel_bytes(off, pixel, bpp_bytes)?;
        }
        Ok(())
    }
}

/// Independent backend lifecycle state machine (`WP-15 §12.2`).
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendLifecycle {
    Unavailable = BACKEND_STATE_UNAVAILABLE,
    Initializing = BACKEND_STATE_INITIALIZING,
    Ready = BACKEND_STATE_READY,
    Degraded = BACKEND_STATE_DEGRADED,
    Failed = BACKEND_STATE_FAILED,
}

impl BackendLifecycle {
    /// Strict transition validation: `Failed` may NEVER transition directly to `Ready`.
    pub const fn can_transition_to(self, next: Self) -> bool {
        match (self, next) {
            (Self::Unavailable, Self::Initializing | Self::Unavailable) => true,
            (
                Self::Initializing,
                Self::Ready | Self::Degraded | Self::Failed | Self::Unavailable,
            ) => true,
            (Self::Ready, Self::Degraded | Self::Failed | Self::Unavailable) => true,
            (Self::Degraded, Self::Ready | Self::Failed | Self::Unavailable) => true,
            // Failed MUST re-enter Initializing before returning to Ready.
            (Self::Failed, Self::Initializing | Self::Unavailable | Self::Failed) => true,
            _ => false,
        }
    }
}

#[derive(Clone, Copy)]
struct GopRecord {
    len: u16,
    color: u8,
    consumed: u16,
    bytes: [u8; CONSOLE_RECORD_MAX],
}

impl GopRecord {
    const fn empty() -> Self {
        Self {
            len: 0,
            color: TextColor::Default as u8,
            consumed: 0,
            bytes: [0u8; CONSOLE_RECORD_MAX],
        }
    }
}

/// Independent GOP console output backend with bounded FIFO queue and renderer.
pub struct GopBackend<S: FramebufferSurface> {
    state: BackendLifecycle,
    degraded_mask: u32,
    queue_full_drops: u32,
    error_count: u32,
    queue: [GopRecord; GOP_TX_QUEUE_CAP],
    head: usize,
    tail: usize,
    len: usize,
    surface: S,
    renderer: GopTextRenderer,
    validated: Option<ValidatedFramebuffer>,
}

impl<S: FramebufferSurface> GopBackend<S> {
    /// Constructs an `Unavailable` GOP backend suitable for static `.bss` storage.
    pub const fn new(surface: S) -> Self {
        Self {
            state: BackendLifecycle::Unavailable,
            degraded_mask: DEGRADED_NONE,
            queue_full_drops: 0,
            error_count: 0,
            queue: [const { GopRecord::empty() }; GOP_TX_QUEUE_CAP],
            head: 0,
            tail: 0,
            len: 0,
            surface,
            renderer: GopTextRenderer::new(),
            validated: None,
        }
    }

    pub const fn state(&self) -> BackendLifecycle {
        self.state
    }

    pub const fn degraded_mask(&self) -> u32 {
        self.degraded_mask
    }

    pub const fn queue_full_drops(&self) -> u32 {
        self.queue_full_drops
    }

    pub const fn error_count(&self) -> u32 {
        self.error_count
    }

    #[cfg(test)]
    pub fn set_counters_for_test(&mut self, drops: u32, errs: u32) {
        self.queue_full_drops = drops;
        self.error_count = errs;
    }

    pub const fn queued_len(&self) -> usize {
        self.len
    }

    pub const fn validated(&self) -> Option<&ValidatedFramebuffer> {
        self.validated.as_ref()
    }

    pub const fn cols(&self) -> u16 {
        self.renderer.cols() as u16
    }

    pub const fn rows(&self) -> u16 {
        self.renderer.rows() as u16
    }

    pub const fn bpp(&self) -> u16 {
        self.renderer.pixel_format().bpp
    }

    pub const fn width(&self) -> u32 {
        self.renderer.width() as u32
    }

    pub const fn height(&self) -> u32 {
        self.renderer.height() as u32
    }

    pub fn surface_mut(&mut self) -> &mut S {
        &mut self.surface
    }

    pub fn renderer(&self) -> &GopTextRenderer {
        &self.renderer
    }

    /// Strict lifecycle transition helper (`Failed -> Ready` directly is rejected).
    pub fn transition_state(&mut self, next: BackendLifecycle) -> Result<(), ConsoleError> {
        if !self.state.can_transition_to(next) {
            return Err(ConsoleError::InvalidTransition);
        }
        self.state = next;
        Ok(())
    }

    /// Initializes the GOP backend via `Initializing -> Ready` (or `Failed`/`Unavailable`).
    pub fn initialize(
        &mut self,
        validated: ValidatedFramebuffer,
        surface: S,
    ) -> Result<(), ConsoleError> {
        self.transition_state(BackendLifecycle::Initializing)?;
        self.surface = surface;
        if !self.surface.is_accessible() {
            let _ = self.transition_state(BackendLifecycle::Failed);
            self.error_count = self.error_count.saturating_add(1);
            return Err(ConsoleError::SurfaceInvalidated);
        }
        if let Err(e) = self.renderer.configure(
            validated.width as usize,
            validated.height as usize,
            validated.pitch as usize,
            validated.pixel_format,
        ) {
            let _ = self.transition_state(BackendLifecycle::Failed);
            self.error_count = self.error_count.saturating_add(1);
            return Err(e);
        }
        if let Err(e) = self.renderer.clear(&mut self.surface) {
            let _ = self.transition_state(BackendLifecycle::Failed);
            self.error_count = self.error_count.saturating_add(1);
            return Err(e);
        }
        self.validated = Some(validated);
        self.degraded_mask = DEGRADED_NONE;
        self.head = 0;
        self.tail = 0;
        self.len = 0;
        self.transition_state(BackendLifecycle::Ready)
    }

    /// Owner-controlled recovery from `Failed` -> `Initializing` -> `Ready`.
    /// Requires the surface to be accessible and renderer prerequisites valid.
    pub fn recover_owner_controlled(&mut self) -> Result<(), ConsoleError> {
        if self.state == BackendLifecycle::Ready {
            return Ok(());
        }
        if self.state == BackendLifecycle::Degraded {
            if !self.surface.is_accessible() || !self.renderer.is_configured() {
                let _ = self.transition_state(BackendLifecycle::Failed);
                return Err(ConsoleError::SurfaceInvalidated);
            }
            self.degraded_mask = DEGRADED_NONE;
            return self.transition_state(BackendLifecycle::Ready);
        }
        let Some(validated) = self.validated else {
            return Err(ConsoleError::Unavailable);
        };
        self.transition_state(BackendLifecycle::Initializing)?;
        if !self.surface.is_accessible() {
            let _ = self.transition_state(BackendLifecycle::Failed);
            self.error_count = self.error_count.saturating_add(1);
            return Err(ConsoleError::SurfaceInvalidated);
        }
        if let Err(e) = self.renderer.configure(
            validated.width as usize,
            validated.height as usize,
            validated.pitch as usize,
            validated.pixel_format,
        ) {
            let _ = self.transition_state(BackendLifecycle::Failed);
            self.error_count = self.error_count.saturating_add(1);
            return Err(e);
        }
        if let Err(e) = self.renderer.redraw(&mut self.surface) {
            let _ = self.transition_state(BackendLifecycle::Failed);
            self.error_count = self.error_count.saturating_add(1);
            return Err(e);
        }
        self.degraded_mask = DEGRADED_NONE;
        self.transition_state(BackendLifecycle::Ready)
    }

    /// Marks GOP `Failed` without affecting any other backend.
    pub fn mark_failed(&mut self) {
        if self.state.can_transition_to(BackendLifecycle::Failed) {
            self.state = BackendLifecycle::Failed;
        }
        self.error_count = self.error_count.saturating_add(1);
    }

    /// Enqueues a bounded UTF-8 text record in FIFO order; never overwrites or blocks.
    pub fn enqueue(&mut self, bytes: &[u8], color: TextColor) -> Result<(), ConsoleError> {
        if matches!(
            self.state,
            BackendLifecycle::Unavailable | BackendLifecycle::Initializing
        ) {
            return Err(ConsoleError::Unavailable);
        }
        if self.state == BackendLifecycle::Failed {
            return Err(ConsoleError::BackendFailed);
        }
        if bytes.is_empty() || bytes.len() > CONSOLE_RECORD_MAX {
            return Err(ConsoleError::InvalidLength);
        }
        core::str::from_utf8(bytes).map_err(|_| ConsoleError::InvalidUtf8)?;
        if self.len >= GOP_TX_QUEUE_CAP {
            self.queue_full_drops = self.queue_full_drops.saturating_add(1);
            self.degraded_mask |= DEGRADED_QUEUE_OVERFLOW;
            return Err(ConsoleError::QueueFull);
        }
        let mut rec = GopRecord::empty();
        rec.bytes[..bytes.len()].copy_from_slice(bytes);
        rec.len = bytes.len() as u16;
        rec.color = color as u8;
        self.queue[self.tail] = rec;
        self.tail = (self.tail + 1) % GOP_TX_QUEUE_CAP;
        self.len += 1;
        Ok(())
    }

    /// Processes up to `GOP_RENDER_BUDGET_CHARS_PER_STEP` characters in FIFO order.
    pub fn step(&mut self) -> Result<usize, ConsoleError> {
        if !matches!(
            self.state,
            BackendLifecycle::Ready | BackendLifecycle::Degraded
        ) {
            return Ok(0);
        }
        if crate::sync::in_hard_irq() || crate::sync::in_nmi_or_fatal() {
            return Err(ConsoleError::ForbiddenInIrqOrNmi);
        }
        let mut remaining = GOP_RENDER_BUDGET_CHARS_PER_STEP;
        let mut total_chars = 0usize;
        while self.len > 0 && remaining > 0 {
            let rec = self.queue[self.head];
            let slice = &rec.bytes[..rec.len as usize];
            let text = match core::str::from_utf8(slice) {
                Ok(s) => s,
                Err(_) => {
                    self.head = (self.head + 1) % GOP_TX_QUEUE_CAP;
                    self.len -= 1;
                    self.error_count = self.error_count.saturating_add(1);
                    continue;
                }
            };
            let start_byte = rec.consumed as usize;
            let rem_str = text.get(start_byte..).unwrap_or("");
            if rem_str.is_empty() {
                self.head = (self.head + 1) % GOP_TX_QUEUE_CAP;
                self.len -= 1;
                continue;
            }
            match self.renderer.write_bytes_bounded(
                &mut self.surface,
                rem_str.as_bytes(),
                TextColor::from_u8(rec.color),
                remaining,
            ) {
                Ok(consumed_chars) => {
                    let consumed_bytes = rem_str
                        .char_indices()
                        .nth(consumed_chars)
                        .map(|(idx, _)| idx)
                        .unwrap_or(rem_str.len());
                    total_chars += consumed_chars;
                    remaining = remaining.saturating_sub(consumed_chars);
                    let new_consumed = start_byte + consumed_bytes;
                    if new_consumed >= rec.len as usize {
                        self.head = (self.head + 1) % GOP_TX_QUEUE_CAP;
                        self.len -= 1;
                    } else {
                        self.queue[self.head].consumed = new_consumed as u16;
                    }
                }
                Err(e) => {
                    self.mark_failed();
                    return Err(e);
                }
            }
        }
        Ok(total_chars)
    }

    pub fn clear_now(&mut self) -> Result<(), ConsoleError> {
        if !matches!(
            self.state,
            BackendLifecycle::Ready | BackendLifecycle::Degraded
        ) {
            return Err(ConsoleError::Unavailable);
        }
        if let Err(e) = self.renderer.clear(&mut self.surface) {
            self.mark_failed();
            return Err(e);
        }
        Ok(())
    }

    pub fn redraw_now(&mut self) -> Result<(), ConsoleError> {
        if !matches!(
            self.state,
            BackendLifecycle::Ready | BackendLifecycle::Degraded
        ) {
            return Err(ConsoleError::Unavailable);
        }
        if let Err(e) = self.renderer.redraw(&mut self.surface) {
            self.mark_failed();
            return Err(e);
        }
        Ok(())
    }
}
