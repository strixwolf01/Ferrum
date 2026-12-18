// SPDX-License-Identifier: GPL-2.0-or-later

//! Pure physical memory-map normalization and reservation overlay logic.
//!
//! Operates solely on validated [`PhysRange`] values with no heap allocation
//! and no privileged instructions, making it directly host-testable.

use super::contract::{
    BootDiagnostic, BootError, BoundedDiagnostics, CapacityKind, MAX_NORMALIZED_REGIONS,
    MAX_RAW_MEMORY_MAP_ENTRIES, MAX_RESERVATION_RECORDS, PhysAddrWidth, PhysRange,
};

/// Conservative normalized memory classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryClass {
    Usable,
    BootloaderReclaimable,
    FirmwareReclaimable,
    Reserved,
    Device,
    Unusable,
    Unknown,
}

impl MemoryClass {
    /// Returns `true` only if this class may be considered for future PMM admission.
    pub const fn is_pmm_candidate(self) -> bool {
        matches!(self, Self::Usable)
    }

    const fn restrictiveness_rank(self) -> u8 {
        match self {
            Self::Usable => 0,
            Self::BootloaderReclaimable | Self::FirmwareReclaimable => 1,
            Self::Unknown => 2,
            Self::Device => 3,
            Self::Reserved => 4,
            Self::Unusable => 5,
        }
    }
}

/// Raw memory-map entry normalized from a boot protocol source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RawMemoryRegion {
    pub range: PhysRange,
    pub class: MemoryClass,
}

/// Reason for an explicit reservation overlay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ReservationKind {
    KernelImage = 1 << 0,
    BootModule = 1 << 1,
    BootloaderResponse = 1 << 2,
    MemoryMapStorage = 1 << 3,
    FirmwareReference = 1 << 4,
    FramebufferMmio = 1 << 5,
    BootContractStorage = 1 << 6,
    UncertainOwnership = 1 << 7,
}

impl ReservationKind {
    pub const fn target_class(self) -> MemoryClass {
        match self {
            Self::FramebufferMmio => MemoryClass::Device,
            _ => MemoryClass::Reserved,
        }
    }
}

/// Explicit reservation overlay applied on top of raw memory-map claims.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReservationOverlay {
    pub range: PhysRange,
    pub kind: ReservationKind,
}

/// Normalized, non-overlapping half-open physical memory region.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NormalizedMemoryRegion {
    pub range: PhysRange,
    pub class: MemoryClass,
    /// Bitmask of [`ReservationKind`] overlays covering this region.
    pub overlay_mask: u8,
}

/// Fixed-capacity sorted, non-overlapping normalized memory map.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormalizedMemoryMap {
    regions: [Option<NormalizedMemoryRegion>; MAX_NORMALIZED_REGIONS],
    len: usize,
}

impl NormalizedMemoryMap {
    pub const fn new() -> Self {
        Self {
            regions: [None; MAX_NORMALIZED_REGIONS],
            len: 0,
        }
    }

    /// Initializes an uninitialized `NormalizedMemoryMap` slot in place without
    /// staging a full-size value on the stack.
    ///
    /// # Safety
    /// `ptr` must be valid for writes and properly aligned for `Self`.
    pub(crate) unsafe fn init_empty_at(ptr: *mut Self) {
        // SAFETY: Caller guarantees `ptr` is valid and aligned for `Self`.
        unsafe {
            let regions_ptr =
                core::ptr::addr_of_mut!((*ptr).regions).cast::<Option<NormalizedMemoryRegion>>();
            for i in 0..MAX_NORMALIZED_REGIONS {
                regions_ptr.add(i).write(None);
            }
            core::ptr::addr_of_mut!((*ptr).len).write(0);
        }
    }

    pub fn clear(&mut self) {
        for r in &mut self.regions[..self.len] {
            *r = None;
        }
        self.len = 0;
    }

    pub fn push(&mut self, region: NormalizedMemoryRegion) -> Result<(), BootError> {
        if self.len >= MAX_NORMALIZED_REGIONS {
            return Err(BootError::CapacityOverflow(CapacityKind::NormalizedRegions));
        }
        self.regions[self.len] = Some(region);
        self.len += 1;
        Ok(())
    }

    pub const fn len(&self) -> usize {
        self.len
    }

    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn get(&self, idx: usize) -> Option<&NormalizedMemoryRegion> {
        if idx < self.len {
            self.regions[idx].as_ref()
        } else {
            None
        }
    }

    /// Verifies sortedness, non-overlap, and physical-address-width bounds.
    pub fn validate(&self, width: PhysAddrWidth) -> Result<(), BootError> {
        let mut prev_end = 0u64;
        for i in 0..self.len {
            let r = self
                .get(i)
                .ok_or(BootError::MalformedResponse("memory map slot"))?;
            PhysRange::new(r.range.start(), r.range.end(), width)?;
            if i > 0 && r.range.start() < prev_end {
                return Err(BootError::InvalidRange);
            }
            prev_end = r.range.end();
        }
        Ok(())
    }
}

impl Default for NormalizedMemoryMap {
    fn default() -> Self {
        Self::new()
    }
}

fn combine_classes(a: MemoryClass, b: MemoryClass, conflict: &mut bool) -> MemoryClass {
    if a == b {
        return a;
    }
    *conflict = true;
    // Different reclaimable classes cannot both win; fall back to Reserved.
    if matches!(
        (a, b),
        (
            MemoryClass::BootloaderReclaimable,
            MemoryClass::FirmwareReclaimable
        ) | (
            MemoryClass::FirmwareReclaimable,
            MemoryClass::BootloaderReclaimable
        )
    ) {
        return MemoryClass::Reserved;
    }
    if a.restrictiveness_rank() >= b.restrictiveness_rank() {
        a
    } else {
        b
    }
}

fn sort_u64(slice: &mut [u64]) {
    for i in 1..slice.len() {
        let key = slice[i];
        let mut j = i;
        while j > 0 && slice[j - 1] > key {
            slice[j] = slice[j - 1];
            j -= 1;
        }
        slice[j] = key;
    }
}

/// Normalizes `raw` entries and applies `overlays` in place into `out`.
///
/// Gaps between described ranges are omitted and never inferred as usable RAM.
pub fn normalize_memory_map_into(
    raw: &[RawMemoryRegion],
    overlays: &[ReservationOverlay],
    width: PhysAddrWidth,
    diagnostics: &mut BoundedDiagnostics,
    out: &mut NormalizedMemoryMap,
) -> Result<(), BootError> {
    out.clear();
    if raw.len() > MAX_RAW_MEMORY_MAP_ENTRIES {
        return Err(BootError::CapacityOverflow(CapacityKind::RawMemoryMap));
    }
    if overlays.len() > MAX_RESERVATION_RECORDS {
        return Err(BootError::CapacityOverflow(
            CapacityKind::ReservationRecords,
        ));
    }

    const MAX_BOUNDARIES: usize = (MAX_RAW_MEMORY_MAP_ENTRIES + MAX_RESERVATION_RECORDS) * 2;
    let mut boundaries = [0u64; MAX_BOUNDARIES];
    let mut b_len = 0usize;

    for entry in raw {
        PhysRange::new(entry.range.start(), entry.range.end(), width)?;
        boundaries[b_len] = entry.range.start();
        boundaries[b_len + 1] = entry.range.end();
        b_len += 2;
    }
    for overlay in overlays {
        PhysRange::new(overlay.range.start(), overlay.range.end(), width)?;
        boundaries[b_len] = overlay.range.start();
        boundaries[b_len + 1] = overlay.range.end();
        b_len += 2;
    }

    if b_len == 0 {
        return Ok(());
    }

    sort_u64(&mut boundaries[..b_len]);

    // Deduplicate sorted boundary points in-place.
    let mut unique_len = 1usize;
    for i in 1..b_len {
        if boundaries[i] != boundaries[unique_len - 1] {
            boundaries[unique_len] = boundaries[i];
            unique_len += 1;
        }
    }

    let mut saw_conflict = false;

    for i in 0..unique_len.saturating_sub(1) {
        let seg_start = boundaries[i];
        let seg_end = boundaries[i + 1];
        if seg_start >= seg_end {
            continue;
        }
        let seg = PhysRange::new(seg_start, seg_end, width)?;

        let mut class: Option<MemoryClass> = None;
        for entry in raw {
            if entry.range.overlaps(seg) {
                class = Some(match class {
                    None => entry.class,
                    Some(prev) => combine_classes(prev, entry.class, &mut saw_conflict),
                });
            }
        }

        let mut overlay_mask = 0u8;
        for overlay in overlays {
            if overlay.range.overlaps(seg) {
                overlay_mask |= overlay.kind as u8;
                let ov_class = overlay.kind.target_class();
                class = Some(match class {
                    None => ov_class,
                    Some(prev) => combine_classes(prev, ov_class, &mut saw_conflict),
                });
            }
        }

        let Some(final_class) = class else {
            // Gap: never infer RAM.
            continue;
        };

        // Merge only with an immediately adjacent region of identical class and overlay provenance.
        if let Some(last_idx) = out.len().checked_sub(1)
            && let Some(last) = out.regions[last_idx].as_mut()
            && last.range.end() == seg_start
            && last.class == final_class
            && last.overlay_mask == overlay_mask
        {
            last.range = PhysRange::new(last.range.start(), seg_end, width)?;
            continue;
        }

        out.push(NormalizedMemoryRegion {
            range: seg,
            class: final_class,
            overlay_mask,
        })?;
    }

    if saw_conflict {
        diagnostics.push(BootDiagnostic::MemoryMapConflictNormalized);
    }

    Ok(())
}

/// Normalizes `raw` entries and applies `overlays` into sorted, non-overlapping regions.
///
/// Gaps between described ranges are omitted and never inferred as usable RAM.
pub fn normalize_memory_map(
    raw: &[RawMemoryRegion],
    overlays: &[ReservationOverlay],
    width: PhysAddrWidth,
    diagnostics: &mut BoundedDiagnostics,
) -> Result<NormalizedMemoryMap, BootError> {
    let mut out = NormalizedMemoryMap::new();
    normalize_memory_map_into(raw, overlays, width, diagnostics, &mut out)?;
    Ok(out)
}
