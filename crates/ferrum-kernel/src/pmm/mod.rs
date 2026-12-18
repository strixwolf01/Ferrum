// SPDX-License-Identifier: GPL-2.0-or-later

//! Physical Memory Manager (`WP-04`, `AC-03`).
//!
//! Tracks physical 4 KiB frame extents, generational handles, and checked
//! physical frame accounting without heap allocation or virtual-mapping policy.

pub mod allocator;
#[cfg(test)]
mod tests;

pub(crate) use allocator::PreservedReclaim;
pub use allocator::{
    ExtentSlotState, FRAME_SIZE, FrameExtentHandle, KERNEL_PMM, MAX_ALLOCATED_EXTENTS,
    MAX_FREE_EXTENTS, PmmAllocator, PmmError, PmmSlot, PmmStats, ReclaimOutcome,
    ReclamationEvidence,
};
