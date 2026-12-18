// SPDX-License-Identifier: GPL-2.0-or-later

//! Bounded, no-heap Physical Memory Manager (`AC-03`: `MEM-001`, `MEM-007`, `MEM-008`, `MEM-009`).

use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicU8, AtomicU32, Ordering};

use crate::boot::{BootContract, MemoryClass, PhysAddrWidth, PhysRange};

pub const FRAME_SIZE: u64 = 4096;
pub const MAX_FREE_EXTENTS: usize = 1024;
pub const MAX_ALLOCATED_EXTENTS: usize = 1024;

static NEXT_ALLOCATOR_ID: AtomicU32 = AtomicU32::new(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PmmError {
    NotInitialized,
    AlreadyInitialized,
    ReentrantOrBusy,
    AllocatorIdExhausted,
    InvalidBootContract,
    ZeroFrameCount,
    InvalidAlignment,
    ArithmeticOverflow,
    PhysAddressOutOfRange,
    MetadataExhausted,
    FragmentedOrExhausted,
    ForeignAllocator,
    InvalidHandle,
    StaleHandle,
    SlotRetired,
    ExtentAlreadyPublished,
    ExtentPinned,
    ExtentQuarantined,
    PinOverflow,
    NotPinned,
    AccountingInconsistency,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtentSlotState {
    Empty,
    Allocated { published: bool, pins: u32 },
    Quarantined,
    Retired,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FreeExtent {
    pub(crate) start_frame: u64,
    pub(crate) frame_count: u64,
}

impl FreeExtent {
    const fn empty() -> Self {
        Self {
            start_frame: 0,
            frame_count: 0,
        }
    }

    pub(crate) const fn end_frame(self) -> Option<u64> {
        self.start_frame.checked_add(self.frame_count)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ExtentSlot {
    state: ExtentSlotState,
    generation: u32,
    start_frame: u64,
    frame_count: u64,
}

impl ExtentSlot {
    const fn empty() -> Self {
        Self {
            state: ExtentSlotState::Empty,
            generation: 1,
            start_frame: 0,
            frame_count: 0,
        }
    }
}

/// Move-only typed frame-extent handle with allocator identity and generation.
/// Intentionally does NOT implement `Copy`, `Clone`, or `Drop` (`MEM-001`, `MEM-007`).
#[derive(Debug, PartialEq, Eq)]
pub struct FrameExtentHandle {
    allocator_id: u32,
    slot_idx: u16,
    generation: u32,
    range: PhysRange,
    frame_count: u64,
    align_bytes: u64,
}

impl FrameExtentHandle {
    pub const fn range(&self) -> PhysRange {
        self.range
    }

    pub const fn start_phys(&self) -> u64 {
        self.range.start()
    }

    pub const fn frame_count(&self) -> u64 {
        self.frame_count
    }

    pub const fn align_bytes(&self) -> u64 {
        self.align_bytes
    }

    pub const fn generation(&self) -> u32 {
        self.generation
    }

    pub const fn allocator_id(&self) -> u32 {
        self.allocator_id
    }

    pub const fn slot_idx(&self) -> u16 {
        self.slot_idx
    }
}

/// Explicit AC-03 reclamation preconditions required before returning frames to `Free`.
///
/// Proof fields are private so ordinary external consumers cannot fabricate complete
/// reclamation evidence. In WP-04, only [`Self::uncertain`] is publicly constructible;
/// complete evidence constructors are restricted to test builds (`#[cfg(test)]`) until
/// WP-05+ trusted VMM, TLB invalidation, and DMA/IOMMU subsystems provide them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReclamationEvidence {
    unmapped: bool,
    tlb_invalidated: bool,
    pins_released: bool,
    dma_quiescent: bool,
}

impl ReclamationEvidence {
    /// Returns uncertain/incomplete reclamation evidence, which safely quarantines
    /// the extent under `MEM-008` instead of releasing frames prematurely.
    pub const fn uncertain() -> Self {
        Self {
            unmapped: false,
            tlb_invalidated: false,
            pins_released: false,
            dma_quiescent: false,
        }
    }

    /// Test-only constructor representing proven-complete VMM/TLB/pin/DMA evidence.
    #[cfg(test)]
    pub(crate) const fn proven_complete_for_tests() -> Self {
        Self {
            unmapped: true,
            tlb_invalidated: true,
            pins_released: true,
            dma_quiescent: true,
        }
    }

    /// Crate-internal trusted constructor for VMM teardown (`WP-05`, `MEM-007`).
    ///
    /// Caller (`vmm`) must only set flags to `true` after:
    /// 1. Mapping admission is closed and PTEs are removed (`unmapped`),
    /// 2. Local TLB invalidation (`invlpg` or CR3 flush) completed (`tlb_invalidated`),
    /// 3. Mapping references/pins are released (`pins_released`),
    /// 4. No untrusted DMA authority has been granted (`dma_quiescent`).
    pub(crate) const fn from_trusted_vmm_teardown(
        unmapped: bool,
        tlb_invalidated: bool,
        pins_released: bool,
        dma_quiescent: bool,
    ) -> Self {
        Self {
            unmapped,
            tlb_invalidated,
            pins_released,
            dma_quiescent,
        }
    }

    pub const fn is_complete(self) -> bool {
        self.unmapped && self.tlb_invalidated && self.pins_released && self.dma_quiescent
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReclaimOutcome {
    Freed,
    Quarantined,
}

/// Result of `reclaim_or_quarantine_preserving`: every non-`Freed` outcome
/// returns the unresolved `FrameExtentHandle` so callers cannot drop it.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum PreservedReclaim {
    Freed,
    Quarantined(FrameExtentHandle),
    Failed(PmmError, FrameExtentHandle),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PmmStats {
    pub total_admitted_frames: u64,
    pub free_frames: u64,
    pub allocated_frames: u64,
    pub quarantined_frames: u64,
    pub free_extent_count: usize,
    pub active_extent_count: usize,
}

const fn align_up_u64(val: u64, align: u64) -> Option<u64> {
    if !align.is_power_of_two() {
        return None;
    }
    let mask = align - 1;
    match val.checked_add(mask) {
        Some(v) => Some(v & !mask),
        None => None,
    }
}

const fn align_down_u64(val: u64, align: u64) -> Option<u64> {
    if !align.is_power_of_two() {
        return None;
    }
    Some(val & !(align - 1))
}

/// Fixed-capacity Physical Memory Manager.
pub struct PmmAllocator {
    allocator_id: u32,
    initialized: bool,
    invariant_broken: bool,
    phys_addr_width: PhysAddrWidth,
    free_extents: [FreeExtent; MAX_FREE_EXTENTS],
    free_len: usize,
    slots: [ExtentSlot; MAX_ALLOCATED_EXTENTS],
    total_admitted_frames: u64,
    free_frames: u64,
    allocated_frames: u64,
    quarantined_frames: u64,
}

impl PmmAllocator {
    /// Creates an uninitialized allocator in constant/static storage.
    pub const fn uninit() -> Self {
        Self {
            allocator_id: 0,
            initialized: false,
            invariant_broken: false,
            phys_addr_width: match PhysAddrWidth::new(36) {
                Ok(w) => w,
                Err(_) => panic!("valid baseline width"),
            },
            free_extents: [FreeExtent::empty(); MAX_FREE_EXTENTS],
            free_len: 0,
            slots: [ExtentSlot::empty(); MAX_ALLOCATED_EXTENTS],
            total_admitted_frames: 0,
            free_frames: 0,
            allocated_frames: 0,
            quarantined_frames: 0,
        }
    }

    /// Initializes `self` in place from a validated immutable [`BootContract`].
    pub fn init_from_boot_contract(
        &mut self,
        contract: &BootContract,
    ) -> Result<PmmStats, PmmError> {
        self.init_from_boot_contract_with_id_counter(contract, &NEXT_ALLOCATOR_ID)
    }

    pub(crate) fn init_from_boot_contract_with_id_counter(
        &mut self,
        contract: &BootContract,
        id_counter: &AtomicU32,
    ) -> Result<PmmStats, PmmError> {
        if self.initialized {
            return Err(PmmError::AlreadyInitialized);
        }
        if contract.validate().is_err() {
            return Err(PmmError::InvalidBootContract);
        }
        let alloc_id = alloc_monotonic_id(id_counter)?;

        self.invariant_broken = false;
        self.free_len = 0;
        self.total_admitted_frames = 0;
        self.free_frames = 0;
        self.allocated_frames = 0;
        self.quarantined_frames = 0;
        self.phys_addr_width = contract.phys_addr_width;

        let width_limit = contract.phys_addr_width.exclusive_limit();
        for idx in 0..contract.memory_map.len() {
            let Some(region) = contract.memory_map.get(idx) else {
                continue;
            };
            if !region.class.is_pmm_candidate() || region.class != MemoryClass::Usable {
                continue;
            }
            if region.overlay_mask != 0 {
                continue;
            }
            let raw_start = region.range.start();
            let raw_end = region.range.end();
            if raw_end > width_limit || raw_start >= raw_end {
                self.reset_uninit();
                return Err(PmmError::InvalidBootContract);
            }

            let Some(aligned_start) = align_up_u64(raw_start, FRAME_SIZE) else {
                self.reset_uninit();
                return Err(PmmError::ArithmeticOverflow);
            };
            let Some(aligned_end) = align_down_u64(raw_end, FRAME_SIZE) else {
                self.reset_uninit();
                return Err(PmmError::ArithmeticOverflow);
            };
            if aligned_start >= aligned_end {
                // Sub-page or partial frame only: never expose partial frames.
                continue;
            }

            let start_frame = aligned_start / FRAME_SIZE;
            let frame_count = (aligned_end - aligned_start) / FRAME_SIZE;
            if let Err(e) = self.insert_free_extent(start_frame, frame_count) {
                self.reset_uninit();
                return Err(e);
            }
            let Some(new_total) = self.total_admitted_frames.checked_add(frame_count) else {
                self.reset_uninit();
                return Err(PmmError::ArithmeticOverflow);
            };
            self.total_admitted_frames = new_total;
            self.free_frames = new_total;
        }

        self.allocator_id = alloc_id;
        self.initialized = true;
        Ok(self.stats())
    }

    fn reset_uninit(&mut self) {
        self.initialized = false;
        self.invariant_broken = false;
        self.free_len = 0;
        self.total_admitted_frames = 0;
        self.free_frames = 0;
        self.allocated_frames = 0;
        self.quarantined_frames = 0;
    }

    pub fn stats(&self) -> PmmStats {
        let mut active = 0usize;
        for slot in &self.slots {
            if matches!(
                slot.state,
                ExtentSlotState::Allocated { .. } | ExtentSlotState::Quarantined
            ) {
                active += 1;
            }
        }
        PmmStats {
            total_admitted_frames: self.total_admitted_frames,
            free_frames: self.free_frames,
            allocated_frames: self.allocated_frames,
            quarantined_frames: self.quarantined_frames,
            free_extent_count: self.free_len,
            active_extent_count: active,
        }
    }

    pub fn verify_accounting(&self) -> Result<(), PmmError> {
        if self.invariant_broken {
            return Err(PmmError::AccountingInconsistency);
        }
        if self.free_len > MAX_FREE_EXTENTS {
            return Err(PmmError::AccountingInconsistency);
        }
        let sum = self
            .free_frames
            .checked_add(self.allocated_frames)
            .and_then(|v| v.checked_add(self.quarantined_frames))
            .ok_or(PmmError::ArithmeticOverflow)?;
        if sum != self.total_admitted_frames {
            return Err(PmmError::AccountingInconsistency);
        }
        let mut free_sum = 0u64;
        for i in 0..self.free_len {
            let ext = self.free_extents[i];
            if ext.frame_count == 0 {
                return Err(PmmError::AccountingInconsistency);
            }
            let end = ext.end_frame().ok_or(PmmError::ArithmeticOverflow)?;
            if i + 1 < self.free_len && end >= self.free_extents[i + 1].start_frame {
                return Err(PmmError::AccountingInconsistency);
            }
            free_sum = free_sum
                .checked_add(ext.frame_count)
                .ok_or(PmmError::ArithmeticOverflow)?;
        }
        if free_sum != self.free_frames {
            return Err(PmmError::AccountingInconsistency);
        }

        let free_slice = &self.free_extents[..self.free_len];
        let mut alloc_sum = 0u64;
        let mut quar_sum = 0u64;
        for slot in &self.slots {
            let is_quar = match slot.state {
                ExtentSlotState::Allocated { .. } => false,
                ExtentSlotState::Quarantined => true,
                ExtentSlotState::Empty | ExtentSlotState::Retired => continue,
            };
            if slot.frame_count == 0 {
                return Err(PmmError::AccountingInconsistency);
            }
            let s_end = slot
                .start_frame
                .checked_add(slot.frame_count)
                .ok_or(PmmError::ArithmeticOverflow)?;
            if is_quar {
                quar_sum = quar_sum
                    .checked_add(slot.frame_count)
                    .ok_or(PmmError::ArithmeticOverflow)?;
            } else {
                alloc_sum = alloc_sum
                    .checked_add(slot.frame_count)
                    .ok_or(PmmError::ArithmeticOverflow)?;
            }
            let pos = free_slice.partition_point(|ext| ext.start_frame < s_end);
            if pos > 0 {
                let cand_end = free_slice[pos - 1]
                    .end_frame()
                    .ok_or(PmmError::ArithmeticOverflow)?;
                if cand_end > slot.start_frame {
                    return Err(PmmError::AccountingInconsistency);
                }
            }
        }
        if alloc_sum != self.allocated_frames || quar_sum != self.quarantined_frames {
            return Err(PmmError::AccountingInconsistency);
        }
        Ok(())
    }

    /// Allocates `frame_count` contiguous 4 KiB frames aligned to `align_frames` frames.
    pub fn allocate_frames(
        &mut self,
        frame_count: u64,
        align_frames: u64,
    ) -> Result<FrameExtentHandle, PmmError> {
        if !self.initialized {
            return Err(PmmError::NotInitialized);
        }
        if self.invariant_broken {
            return Err(PmmError::AccountingInconsistency);
        }
        if let Err(e) = self.verify_accounting() {
            self.invariant_broken = true;
            return Err(e);
        }
        if frame_count == 0 {
            return Err(PmmError::ZeroFrameCount);
        }
        if align_frames == 0 || !align_frames.is_power_of_two() {
            return Err(PmmError::InvalidAlignment);
        }
        let align_bytes = align_frames
            .checked_mul(FRAME_SIZE)
            .ok_or(PmmError::ArithmeticOverflow)?;
        let size_bytes = frame_count
            .checked_mul(FRAME_SIZE)
            .ok_or(PmmError::ArithmeticOverflow)?;

        let slot_idx = self
            .slots
            .iter()
            .position(|s| matches!(s.state, ExtentSlotState::Empty))
            .ok_or(PmmError::MetadataExhausted)?;

        let mut fit_found = false;
        let mut metadata_blocked = false;
        let mut chosen_idx = 0usize;
        let mut chosen_start = 0u64;

        for i in 0..self.free_len {
            let ext = self.free_extents[i];
            let Some(ext_end) = ext.end_frame() else {
                return Err(PmmError::ArithmeticOverflow);
            };
            let Some(aligned_start) = align_up_u64(ext.start_frame, align_frames) else {
                continue;
            };
            let Some(alloc_end) = aligned_start.checked_add(frame_count) else {
                continue;
            };
            if alloc_end > ext_end {
                continue;
            }
            let prefix = aligned_start - ext.start_frame;
            let suffix = ext_end - alloc_end;
            if prefix > 0 && suffix > 0 && self.free_len >= MAX_FREE_EXTENTS {
                metadata_blocked = true;
                continue;
            }
            fit_found = true;
            chosen_idx = i;
            chosen_start = aligned_start;
            break;
        }

        if !fit_found {
            return Err(if metadata_blocked {
                PmmError::MetadataExhausted
            } else {
                PmmError::FragmentedOrExhausted
            });
        }

        let start_bytes = chosen_start
            .checked_mul(FRAME_SIZE)
            .ok_or(PmmError::ArithmeticOverflow)?;
        if (start_bytes & (align_bytes - 1)) != 0 {
            return Err(PmmError::InvalidAlignment);
        }
        let range = PhysRange::from_base_len(start_bytes, size_bytes, self.phys_addr_width)
            .map_err(|_| PmmError::PhysAddressOutOfRange)?;

        // Commit split to free_extents.
        let ext = self.free_extents[chosen_idx];
        let ext_end = ext.start_frame + ext.frame_count;
        let alloc_end = chosen_start + frame_count;
        let prefix = chosen_start - ext.start_frame;
        let suffix = ext_end - alloc_end;

        match (prefix > 0, suffix > 0) {
            (false, false) => {
                for j in chosen_idx..self.free_len - 1 {
                    self.free_extents[j] = self.free_extents[j + 1];
                }
                self.free_len -= 1;
                self.free_extents[self.free_len] = FreeExtent::empty();
            }
            (true, false) => {
                self.free_extents[chosen_idx].frame_count = prefix;
            }
            (false, true) => {
                self.free_extents[chosen_idx] = FreeExtent {
                    start_frame: alloc_end,
                    frame_count: suffix,
                };
            }
            (true, true) => {
                self.free_extents[chosen_idx].frame_count = prefix;
                for j in (chosen_idx + 1..self.free_len).rev() {
                    self.free_extents[j + 1] = self.free_extents[j];
                }
                self.free_extents[chosen_idx + 1] = FreeExtent {
                    start_frame: alloc_end,
                    frame_count: suffix,
                };
                self.free_len += 1;
            }
        }

        let slot_gen = self.slots[slot_idx].generation;
        self.slots[slot_idx] = ExtentSlot {
            state: ExtentSlotState::Allocated {
                published: false,
                pins: 0,
            },
            generation: slot_gen,
            start_frame: chosen_start,
            frame_count,
        };
        self.free_frames -= frame_count;
        self.allocated_frames += frame_count;
        self.verify_accounting()?;

        Ok(FrameExtentHandle {
            allocator_id: self.allocator_id,
            slot_idx: slot_idx as u16,
            generation: slot_gen,
            range,
            frame_count,
            align_bytes,
        })
    }

    /// Marks an allocated extent as published to an external consumer.
    pub fn mark_published(&mut self, handle: &FrameExtentHandle) -> Result<(), PmmError> {
        let idx = self.validate_handle(handle)?;
        match &mut self.slots[idx].state {
            ExtentSlotState::Allocated { published, .. } => {
                *published = true;
                Ok(())
            }
            ExtentSlotState::Quarantined => Err(PmmError::ExtentQuarantined),
            ExtentSlotState::Retired => Err(PmmError::SlotRetired),
            ExtentSlotState::Empty => Err(PmmError::StaleHandle),
        }
    }

    /// Increments the pin count on an allocated extent.
    pub fn pin(&mut self, handle: &FrameExtentHandle) -> Result<u32, PmmError> {
        let idx = self.validate_handle(handle)?;
        match &mut self.slots[idx].state {
            ExtentSlotState::Allocated { pins, .. } => {
                let next = pins.checked_add(1).ok_or(PmmError::PinOverflow)?;
                *pins = next;
                Ok(next)
            }
            ExtentSlotState::Quarantined => Err(PmmError::ExtentQuarantined),
            ExtentSlotState::Retired => Err(PmmError::SlotRetired),
            ExtentSlotState::Empty => Err(PmmError::StaleHandle),
        }
    }

    /// Decrements the pin count on an allocated extent.
    pub fn unpin(&mut self, handle: &FrameExtentHandle) -> Result<u32, PmmError> {
        let idx = self.validate_handle(handle)?;
        self.unpin_slot_idx(idx)
    }

    pub(crate) fn pin_count(&self, handle: &FrameExtentHandle) -> Result<u32, PmmError> {
        let idx = self.validate_handle(handle)?;
        match self.slots[idx].state {
            ExtentSlotState::Allocated { pins, .. } => Ok(pins),
            ExtentSlotState::Quarantined => Err(PmmError::ExtentQuarantined),
            ExtentSlotState::Retired => Err(PmmError::SlotRetired),
            ExtentSlotState::Empty => Err(PmmError::StaleHandle),
        }
    }

    pub(crate) fn unpin_by_identity(
        &mut self,
        allocator_id: u32,
        slot_idx: u16,
        generation: u32,
    ) -> Result<u32, PmmError> {
        if !self.initialized {
            return Err(PmmError::NotInitialized);
        }
        if self.invariant_broken {
            return Err(PmmError::AccountingInconsistency);
        }
        if let Err(e) = self.verify_accounting() {
            self.invariant_broken = true;
            return Err(e);
        }
        if allocator_id != self.allocator_id {
            return Err(PmmError::ForeignAllocator);
        }
        let idx = slot_idx as usize;
        if idx >= MAX_ALLOCATED_EXTENTS {
            return Err(PmmError::InvalidHandle);
        }
        let slot = self.slots[idx];
        if matches!(slot.state, ExtentSlotState::Retired) {
            return Err(PmmError::SlotRetired);
        }
        if matches!(slot.state, ExtentSlotState::Empty) || slot.generation != generation {
            return Err(PmmError::StaleHandle);
        }
        self.unpin_slot_idx(idx)
    }

    fn unpin_slot_idx(&mut self, idx: usize) -> Result<u32, PmmError> {
        match &mut self.slots[idx].state {
            ExtentSlotState::Allocated { pins, .. } => {
                if *pins == 0 {
                    return Err(PmmError::NotPinned);
                }
                *pins -= 1;
                Ok(*pins)
            }
            ExtentSlotState::Quarantined => Err(PmmError::ExtentQuarantined),
            ExtentSlotState::Retired => Err(PmmError::SlotRetired),
            ExtentSlotState::Empty => Err(PmmError::StaleHandle),
        }
    }

    /// Rolls back an allocation ONLY if it has never been published and has zero pins.
    pub fn rollback_unpublished(&mut self, handle: FrameExtentHandle) -> Result<(), PmmError> {
        let idx = self.validate_handle(&handle)?;
        match self.slots[idx].state {
            ExtentSlotState::Allocated { published, pins } => {
                if published {
                    return Err(PmmError::ExtentAlreadyPublished);
                }
                if pins > 0 {
                    return Err(PmmError::ExtentPinned);
                }
            }
            ExtentSlotState::Quarantined => return Err(PmmError::ExtentQuarantined),
            ExtentSlotState::Retired => return Err(PmmError::SlotRetired),
            ExtentSlotState::Empty => return Err(PmmError::StaleHandle),
        }

        let start_frame = self.slots[idx].start_frame;
        let frame_count = self.slots[idx].frame_count;
        self.insert_free_extent(start_frame, frame_count)?;
        self.free_frames += frame_count;
        self.allocated_frames -= frame_count;
        self.retire_or_advance_slot(idx);
        self.verify_accounting()?;
        Ok(())
    }

    /// Reclaims `handle` to `Free` ONLY if full `ReclamationEvidence` is proven
    /// and `pins == 0`; otherwise quarantines the extent (`MEM-007`, `MEM-008`).
    pub fn reclaim_or_quarantine(
        &mut self,
        handle: FrameExtentHandle,
        evidence: ReclamationEvidence,
    ) -> Result<ReclaimOutcome, PmmError> {
        match self.reclaim_or_quarantine_preserving(handle, evidence) {
            PreservedReclaim::Freed => Ok(ReclaimOutcome::Freed),
            PreservedReclaim::Quarantined(_) => Ok(ReclaimOutcome::Quarantined),
            PreservedReclaim::Failed(e, _) => Err(e),
        }
    }

    /// Preserving variant for VMM teardown: returns the unresolved
    /// `FrameExtentHandle` for every non-`Freed` outcome (`Quarantined` or
    /// `Failed`) so callers cannot accidentally drop ownership.
    pub(crate) fn reclaim_or_quarantine_preserving(
        &mut self,
        handle: FrameExtentHandle,
        evidence: ReclamationEvidence,
    ) -> PreservedReclaim {
        let idx = match self.validate_handle(&handle) {
            Ok(i) => i,
            Err(e) => return PreservedReclaim::Failed(e, handle),
        };
        let pins = match self.slots[idx].state {
            ExtentSlotState::Allocated { pins, .. } => pins,
            ExtentSlotState::Quarantined => {
                return PreservedReclaim::Failed(PmmError::ExtentQuarantined, handle);
            }
            ExtentSlotState::Retired => {
                return PreservedReclaim::Failed(PmmError::SlotRetired, handle);
            }
            ExtentSlotState::Empty => {
                return PreservedReclaim::Failed(PmmError::StaleHandle, handle);
            }
        };

        let start_frame = self.slots[idx].start_frame;
        let frame_count = self.slots[idx].frame_count;
        if let Err(e) = self.verify_accounting() {
            self.invariant_broken = true;
            return PreservedReclaim::Failed(e, handle);
        }
        let Some(new_allocated) = self.allocated_frames.checked_sub(frame_count) else {
            self.invariant_broken = true;
            return PreservedReclaim::Failed(PmmError::AccountingInconsistency, handle);
        };

        if evidence.is_complete() && pins == 0 {
            let Some(new_free) = self.free_frames.checked_add(frame_count) else {
                self.invariant_broken = true;
                return PreservedReclaim::Failed(PmmError::ArithmeticOverflow, handle);
            };
            match self.insert_free_extent(start_frame, frame_count) {
                Ok(()) => {
                    self.free_frames = new_free;
                    self.allocated_frames = new_allocated;
                    self.retire_or_advance_slot(idx);
                    PreservedReclaim::Freed
                }
                Err(PmmError::MetadataExhausted) => {
                    // Genuine metadata-capacity failure (free list untouched): safe quarantine fallback.
                    let Some(new_quarantined) = self.quarantined_frames.checked_add(frame_count)
                    else {
                        self.invariant_broken = true;
                        return PreservedReclaim::Failed(PmmError::ArithmeticOverflow, handle);
                    };
                    self.slots[idx].state = ExtentSlotState::Quarantined;
                    self.allocated_frames = new_allocated;
                    self.quarantined_frames = new_quarantined;
                    if let Err(e) = self.verify_accounting() {
                        self.invariant_broken = true;
                        return PreservedReclaim::Failed(e, handle);
                    }
                    PreservedReclaim::Quarantined(handle)
                }
                Err(e) => {
                    // Unexpected insertion error (e.g., overlap/arithmetic): fail closed and
                    // prevent any further allocation from an inconsistent PMM.
                    self.invariant_broken = true;
                    PreservedReclaim::Failed(e, handle)
                }
            }
        } else {
            let Some(new_quarantined) = self.quarantined_frames.checked_add(frame_count) else {
                self.invariant_broken = true;
                return PreservedReclaim::Failed(PmmError::ArithmeticOverflow, handle);
            };
            self.slots[idx].state = ExtentSlotState::Quarantined;
            self.allocated_frames = new_allocated;
            self.quarantined_frames = new_quarantined;
            if let Err(e) = self.verify_accounting() {
                self.invariant_broken = true;
                return PreservedReclaim::Failed(e, handle);
            }
            PreservedReclaim::Quarantined(handle)
        }
    }

    /// Explicitly quarantines an extent so it never re-enters `Free` (`MEM-008`).
    pub fn quarantine(&mut self, handle: FrameExtentHandle) -> Result<(), PmmError> {
        let idx = self.validate_handle(&handle)?;
        match self.slots[idx].state {
            ExtentSlotState::Allocated { .. } => {}
            ExtentSlotState::Quarantined => return Err(PmmError::ExtentQuarantined),
            ExtentSlotState::Retired => return Err(PmmError::SlotRetired),
            ExtentSlotState::Empty => return Err(PmmError::StaleHandle),
        }
        let frame_count = self.slots[idx].frame_count;
        self.slots[idx].state = ExtentSlotState::Quarantined;
        self.allocated_frames -= frame_count;
        self.quarantined_frames += frame_count;
        self.verify_accounting()?;
        Ok(())
    }

    pub fn slot_state(&self, handle: &FrameExtentHandle) -> Result<ExtentSlotState, PmmError> {
        let idx = self.validate_handle(handle)?;
        Ok(self.slots[idx].state)
    }

    fn validate_handle(&self, handle: &FrameExtentHandle) -> Result<usize, PmmError> {
        if !self.initialized {
            return Err(PmmError::NotInitialized);
        }
        if handle.allocator_id != self.allocator_id {
            return Err(PmmError::ForeignAllocator);
        }
        let idx = handle.slot_idx as usize;
        if idx >= MAX_ALLOCATED_EXTENTS {
            return Err(PmmError::InvalidHandle);
        }
        let slot = self.slots[idx];
        if matches!(slot.state, ExtentSlotState::Retired) {
            return Err(PmmError::SlotRetired);
        }
        if matches!(slot.state, ExtentSlotState::Empty) || slot.generation != handle.generation {
            return Err(PmmError::StaleHandle);
        }
        if slot.start_frame * FRAME_SIZE != handle.range.start()
            || slot.frame_count != handle.frame_count
        {
            return Err(PmmError::InvalidHandle);
        }
        Ok(idx)
    }

    fn retire_or_advance_slot(&mut self, idx: usize) {
        let slot_gen = self.slots[idx].generation;
        if let Some(next_gen) = slot_gen.checked_add(1) {
            self.slots[idx] = ExtentSlot {
                state: ExtentSlotState::Empty,
                generation: next_gen,
                start_frame: 0,
                frame_count: 0,
            };
        } else {
            self.slots[idx].state = ExtentSlotState::Retired;
            self.slots[idx].start_frame = 0;
            self.slots[idx].frame_count = 0;
        }
    }

    fn insert_free_extent(&mut self, start_frame: u64, frame_count: u64) -> Result<(), PmmError> {
        if frame_count == 0 {
            return Err(PmmError::ZeroFrameCount);
        }
        let end_frame = start_frame
            .checked_add(frame_count)
            .ok_or(PmmError::ArithmeticOverflow)?;

        let mut pos = 0usize;
        while pos < self.free_len && self.free_extents[pos].start_frame < start_frame {
            pos += 1;
        }

        let left_adj = if pos > 0 {
            let prev = self.free_extents[pos - 1];
            let prev_end = prev.end_frame().ok_or(PmmError::ArithmeticOverflow)?;
            if prev_end > start_frame {
                return Err(PmmError::AccountingInconsistency);
            }
            prev_end == start_frame
        } else {
            false
        };

        let right_adj = if pos < self.free_len {
            let next = self.free_extents[pos];
            if end_frame > next.start_frame {
                return Err(PmmError::AccountingInconsistency);
            }
            end_frame == next.start_frame
        } else {
            false
        };

        match (left_adj, right_adj) {
            (true, true) => {
                let total = self.free_extents[pos - 1]
                    .frame_count
                    .checked_add(frame_count)
                    .and_then(|v| v.checked_add(self.free_extents[pos].frame_count))
                    .ok_or(PmmError::ArithmeticOverflow)?;
                self.free_extents[pos - 1].frame_count = total;
                for j in pos..self.free_len - 1 {
                    self.free_extents[j] = self.free_extents[j + 1];
                }
                self.free_len -= 1;
                self.free_extents[self.free_len] = FreeExtent::empty();
            }
            (true, false) => {
                self.free_extents[pos - 1].frame_count = self.free_extents[pos - 1]
                    .frame_count
                    .checked_add(frame_count)
                    .ok_or(PmmError::ArithmeticOverflow)?;
            }
            (false, true) => {
                self.free_extents[pos].start_frame = start_frame;
                self.free_extents[pos].frame_count = self.free_extents[pos]
                    .frame_count
                    .checked_add(frame_count)
                    .ok_or(PmmError::ArithmeticOverflow)?;
            }
            (false, false) => {
                if self.free_len >= MAX_FREE_EXTENTS {
                    return Err(PmmError::MetadataExhausted);
                }
                for j in (pos..self.free_len).rev() {
                    self.free_extents[j + 1] = self.free_extents[j];
                }
                self.free_extents[pos] = FreeExtent {
                    start_frame,
                    frame_count,
                };
                self.free_len += 1;
            }
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn force_slot_max_generation(&mut self, slot_idx: usize) {
        self.slots[slot_idx].generation = u32::MAX;
    }

    #[cfg(test)]
    pub(crate) fn force_quarantine_slot_for_test(&mut self, slot_idx: usize) {
        if let ExtentSlotState::Allocated { .. } = self.slots[slot_idx].state {
            let frames = self.slots[slot_idx].frame_count;
            self.slots[slot_idx].state = ExtentSlotState::Quarantined;
            self.allocated_frames -= frames;
            self.quarantined_frames += frames;
        }
    }

    #[cfg(test)]
    pub(crate) fn pin_slot_for_test(&mut self, slot_idx: usize) {
        if let ExtentSlotState::Allocated { pins, .. } = &mut self.slots[slot_idx].state {
            *pins += 1;
        }
    }

    #[cfg(test)]
    pub(crate) fn corrupt_free_frames_for_test(&mut self, delta: u64) {
        self.free_frames = self.free_frames.saturating_add(delta);
    }

    #[cfg(test)]
    pub(crate) fn inject_overlapping_free_extent_for_test(
        &mut self,
        start_frame: u64,
        frame_count: u64,
    ) {
        // Inject a duplicate/overlapping extent while keeping `free_frames` matching
        // `free_sum` and `total_admitted_frames` balanced so ONLY the slot-overlap check catches it.
        if self.free_len < MAX_FREE_EXTENTS {
            let pos =
                self.free_extents[..self.free_len].partition_point(|e| e.start_frame < start_frame);
            for j in (pos..self.free_len).rev() {
                self.free_extents[j + 1] = self.free_extents[j];
            }
            self.free_extents[pos] = FreeExtent {
                start_frame,
                frame_count,
            };
            self.free_len += 1;
            self.free_frames += frame_count;
            self.total_admitted_frames += frame_count;
        }
    }

    #[cfg(test)]
    pub(crate) fn slot_is_retired(&self, slot_idx: usize) -> bool {
        matches!(self.slots[slot_idx].state, ExtentSlotState::Retired)
    }

    #[cfg(test)]
    pub(crate) fn free_extents_snapshot(&self) -> (&[FreeExtent], usize) {
        (&self.free_extents[..self.free_len], self.free_len)
    }
}

const PMM_UNINIT: u8 = 0;
const PMM_INITING: u8 = 1;
const PMM_READY: u8 = 2;
const PMM_BUSY: u8 = 3;

fn alloc_monotonic_id(counter: &AtomicU32) -> Result<u32, PmmError> {
    for _ in 0..16 {
        let cur = counter.load(Ordering::Acquire);
        if cur == 0 || cur == u32::MAX {
            return Err(PmmError::AllocatorIdExhausted);
        }
        if counter
            .compare_exchange(cur, cur + 1, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            return Ok(cur);
        }
    }
    Err(PmmError::AllocatorIdExhausted)
}

struct PmmAccessGuard<'a> {
    state: &'a AtomicU8,
    #[cfg(all(target_arch = "x86_64", target_os = "none"))]
    was_if: bool,
}

impl Drop for PmmAccessGuard<'_> {
    fn drop(&mut self) {
        self.state.store(PMM_READY, Ordering::Release);
        #[cfg(all(target_arch = "x86_64", target_os = "none"))]
        crate::irq::restore_interrupts(self.was_if);
    }
}

/// Static single-core Kernel PMM publication slot (`KERNEL_PMM`).
pub struct PmmSlot {
    state: AtomicU8,
    inner: UnsafeCell<PmmAllocator>,
}

// SAFETY: Exclusive mutable access to `inner` is enforced at runtime by atomic
// `PMM_READY -> PMM_BUSY -> PMM_READY` CAS transitions (rejecting reentrant or
// concurrent access with `Err(PmmError::ReentrantOrBusy)`), plus local IRQ disable
// on freestanding x86_64 (`MEM-009`: hard IRQs never access PMM).
unsafe impl Sync for PmmSlot {}

impl PmmSlot {
    pub const fn new() -> Self {
        Self {
            state: AtomicU8::new(PMM_UNINIT),
            inner: UnsafeCell::new(PmmAllocator::uninit()),
        }
    }

    /// Initializes `KERNEL_PMM` in place from `contract` without placing the
    /// allocator on the Entry Stack.
    pub fn init_from_contract(&self, contract: &BootContract) -> Result<PmmStats, PmmError> {
        if self
            .state
            .compare_exchange(PMM_UNINIT, PMM_INITING, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Err(PmmError::AlreadyInitialized);
        }
        // SAFETY: `state == PMM_INITING` grants exclusive initialization access.
        let res = unsafe { (*self.inner.get()).init_from_boot_contract(contract) };
        match res {
            Ok(stats) => {
                self.state.store(PMM_READY, Ordering::Release);
                Ok(stats)
            }
            Err(e) => {
                self.state.store(PMM_UNINIT, Ordering::Release);
                Err(e)
            }
        }
    }

    pub fn is_ready(&self) -> bool {
        let s = self.state.load(Ordering::Acquire);
        s == PMM_READY || s == PMM_BUSY
    }

    /// Executes `f` with exclusive mutable access to the initialized allocator.
    /// Rejects uninitialized, reentrant, or concurrent calls without spinning.
    pub fn with_allocator<R>(&self, f: impl FnOnce(&mut PmmAllocator) -> R) -> Result<R, PmmError> {
        #[cfg(all(target_arch = "x86_64", target_os = "none"))]
        let was_if = crate::irq::save_and_disable_interrupts();

        match self
            .state
            .compare_exchange(PMM_READY, PMM_BUSY, Ordering::AcqRel, Ordering::Acquire)
        {
            Ok(_) => {
                let _guard = PmmAccessGuard {
                    state: &self.state,
                    #[cfg(all(target_arch = "x86_64", target_os = "none"))]
                    was_if,
                };
                // SAFETY: `PMM_READY -> PMM_BUSY` succeeded exclusively; `_guard` restores
                // `PMM_READY` and `IF` even on panic.
                Ok(f(unsafe { &mut *self.inner.get() }))
            }
            Err(PMM_BUSY) => {
                #[cfg(all(target_arch = "x86_64", target_os = "none"))]
                crate::irq::restore_interrupts(was_if);
                Err(PmmError::ReentrantOrBusy)
            }
            Err(_) => {
                #[cfg(all(target_arch = "x86_64", target_os = "none"))]
                crate::irq::restore_interrupts(was_if);
                Err(PmmError::NotInitialized)
            }
        }
    }
}

impl Default for PmmSlot {
    fn default() -> Self {
        Self::new()
    }
}

pub static KERNEL_PMM: PmmSlot = PmmSlot::new();
