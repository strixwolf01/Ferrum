// SPDX-License-Identifier: GPL-2.0-or-later

//! Host tests for WP-04 Physical Memory Manager (`AC-03`: `MEM-001`, `MEM-007`, `MEM-008`, `MEM-009`).

extern crate std;
use std::boxed::Box;
use std::vec::Vec;

use crate::boot::{
    BootContract, BootError, BootloaderInfo, BoundedBytes, CapacityKind, KernelImageInfo,
    MAX_RAW_MEMORY_MAP_ENTRIES, MemoryClass, NormalizedMemoryMap, PhysAddrWidth, PhysRange,
    RawMemoryRegion, ReservationKind, ReservationOverlay, normalize_memory_map_into,
};
use crate::pmm::{
    FRAME_SIZE, MAX_ALLOCATED_EXTENTS, MAX_FREE_EXTENTS, PmmAllocator, PmmError, PmmSlot,
    ReclaimOutcome, ReclamationEvidence,
};

fn build_test_contract(
    raw: &[RawMemoryRegion],
    overlays: &[ReservationOverlay],
) -> Box<BootContract> {
    let width = PhysAddrWidth::new(36).unwrap();
    let mut uninit = Box::<BootContract>::new_uninit();
    // SAFETY: `uninit.as_mut_ptr()` is valid and aligned for `BootContract`.
    unsafe {
        BootContract::init_empty_at(uninit.as_mut_ptr());
    }
    // SAFETY: `init_empty_at` initializes every field of `BootContract`.
    let mut contract = unsafe { uninit.assume_init() };
    contract.phys_addr_width = width;
    contract.bootloader = BootloaderInfo {
        name: BoundedBytes::try_from_slice(b"test-boot", CapacityKind::BootloaderName).unwrap(),
        version: BoundedBytes::try_from_slice(b"1.0", CapacityKind::BootloaderVersion).unwrap(),
        protocol_revision: 3,
    };
    contract.kernel_image = KernelImageInfo {
        phys_range: PhysRange::from_base_len(0x20_0000, 0x10_000, width).unwrap(),
        virtual_base: 0xFFFF_FFFF_8000_0000,
    };
    let mut diags = contract.diagnostics;
    normalize_memory_map_into(raw, overlays, width, &mut diags, &mut contract.memory_map).unwrap();
    contract.diagnostics = diags;
    contract
}

#[test]
fn pmm_mem001_admission_excludes_non_usable_gaps_and_partial_frames() {
    let w = PhysAddrWidth::new(36).unwrap();
    let raw = [
        // Unaligned Usable [0x1000..0x6500): inward aligns to [0x1000..0x6000) = 5 frames.
        RawMemoryRegion {
            range: PhysRange::new(0x1000, 0x6500, w).unwrap(),
            class: MemoryClass::Usable,
        },
        // Sub-page Usable [0x8200..0x8E00): inward aligns to empty -> 0 frames.
        RawMemoryRegion {
            range: PhysRange::new(0x8200, 0x8E00, w).unwrap(),
            class: MemoryClass::Usable,
        },
        // Reclaimable, Reserved, Device, Unknown must be excluded.
        RawMemoryRegion {
            range: PhysRange::new(0x10_000, 0x20_000, w).unwrap(),
            class: MemoryClass::BootloaderReclaimable,
        },
        RawMemoryRegion {
            range: PhysRange::new(0x20_000, 0x30_000, w).unwrap(),
            class: MemoryClass::FirmwareReclaimable,
        },
        RawMemoryRegion {
            range: PhysRange::new(0x30_000, 0x40_000, w).unwrap(),
            class: MemoryClass::Reserved,
        },
        RawMemoryRegion {
            range: PhysRange::new(0x40_000, 0x50_000, w).unwrap(),
            class: MemoryClass::Device,
        },
        RawMemoryRegion {
            range: PhysRange::new(0x50_000, 0x60_000, w).unwrap(),
            class: MemoryClass::Unknown,
        },
        // Second disjoint usable range [0x100_000..0x110_000): 16 frames.
        RawMemoryRegion {
            range: PhysRange::new(0x100_000, 0x110_000, w).unwrap(),
            class: MemoryClass::Usable,
        },
    ];
    let overlays = [ReservationOverlay {
        range: PhysRange::new(0x102_000, 0x104_000, w).unwrap(),
        kind: ReservationKind::KernelImage,
    }];
    let contract = build_test_contract(&raw, &overlays);
    let mut pmm = Box::new(PmmAllocator::uninit());
    let stats = pmm.init_from_boot_contract(&contract).unwrap();

    // 5 frames from first + (16 - 2 reserved kernel frames) = 19 frames.
    assert_eq!(stats.total_admitted_frames, 19);
    assert_eq!(stats.free_frames, 19);
    assert_eq!(stats.allocated_frames, 0);
    assert!(pmm.verify_accounting().is_ok());

    // Verify no allocation overlaps reserved kernel range [0x102_000..0x104_000).
    let mut handles = Vec::new();
    while let Ok(h) = pmm.allocate_frames(1, 1) {
        assert!(
            h.range().end() <= 0x102_000 || h.range().start() >= 0x104_000,
            "allocated inside reserved kernel overlay: {:?}",
            h.range()
        );
        handles.push(h);
    }
    assert_eq!(handles.len(), 19);
    assert_eq!(pmm.stats().free_frames, 0);
    assert_eq!(pmm.stats().allocated_frames, 19);
}

#[test]
fn pmm_alignment_fragmentation_and_invalid_requests() {
    let w = PhysAddrWidth::new(36).unwrap();
    let contract = build_test_contract(
        &[RawMemoryRegion {
            range: PhysRange::new(0x10_000, 0x20_000, w).unwrap(), // 16 frames
            class: MemoryClass::Usable,
        }],
        &[],
    );
    let mut pmm = Box::new(PmmAllocator::uninit());
    pmm.init_from_boot_contract(&contract).unwrap();

    assert_eq!(pmm.allocate_frames(0, 1), Err(PmmError::ZeroFrameCount));
    assert_eq!(pmm.allocate_frames(1, 0), Err(PmmError::InvalidAlignment));
    assert_eq!(pmm.allocate_frames(1, 3), Err(PmmError::InvalidAlignment));
    assert_eq!(
        pmm.allocate_frames(u64::MAX, 1),
        Err(PmmError::ArithmeticOverflow)
    );

    // 4-frame alignment (16 KiB = 0x4000) -> 0x10_000..0x14_000..0x18_000..
    let h1 = pmm.allocate_frames(1, 1).unwrap();
    assert_eq!(h1.start_phys(), 0x10_000);
    let h2 = pmm.allocate_frames(4, 4).unwrap();
    assert_eq!(h2.start_phys(), 0x14_000);
    assert_eq!(h2.align_bytes(), 4 * FRAME_SIZE);

    // Remaining: [0x11_000..0x14_000) (3 frames) and [0x18_000..0x20_000) (8 frames).
    // Request 9 contiguous frames -> fragmentation failure, accounting unchanged.
    assert_eq!(
        pmm.allocate_frames(9, 1),
        Err(PmmError::FragmentedOrExhausted)
    );
    assert_eq!(pmm.stats().allocated_frames, 5);
    assert_eq!(pmm.stats().free_frames, 11);
}

#[test]
fn pmm_mem007_mem008_identity_generations_rollback_and_quarantine() {
    let w = PhysAddrWidth::new(36).unwrap();
    let contract = build_test_contract(
        &[RawMemoryRegion {
            range: PhysRange::new(0x10_000, 0x18_000, w).unwrap(),
            class: MemoryClass::Usable,
        }],
        &[],
    );
    let mut pmm1 = Box::new(PmmAllocator::uninit());
    let mut pmm2 = Box::new(PmmAllocator::uninit());
    pmm1.init_from_boot_contract(&contract).unwrap();
    pmm2.init_from_boot_contract(&contract).unwrap();

    let h1 = pmm1.allocate_frames(2, 1).unwrap();
    assert_eq!(pmm2.mark_published(&h1), Err(PmmError::ForeignAllocator));

    // Unpublished rollback succeeds.
    assert!(pmm1.rollback_unpublished(h1).is_ok());
    assert_eq!(pmm1.stats().free_frames, 8);

    // Published extent cannot be rolled back as unpublished.
    let h2 = pmm1.allocate_frames(2, 1).unwrap();
    assert!(pmm1.mark_published(&h2).is_ok());
    assert!(pmm1.pin(&h2).is_ok());
    // Incomplete evidence -> quarantined (MEM-008), never returned to free!
    assert_eq!(
        pmm1.reclaim_or_quarantine(h2, ReclamationEvidence::uncertain()),
        Ok(ReclaimOutcome::Quarantined)
    );
    assert_eq!(pmm1.stats().quarantined_frames, 2);
    assert_eq!(pmm1.stats().free_frames, 6);

    // Published extent without pins + proven complete evidence -> Freed + coalesced.
    let h3 = pmm1.allocate_frames(2, 1).unwrap();
    assert!(pmm1.mark_published(&h3).is_ok());
    assert_eq!(
        pmm1.reclaim_or_quarantine(h3, ReclamationEvidence::proven_complete_for_tests()),
        Ok(ReclaimOutcome::Freed)
    );
    assert_eq!(pmm1.stats().free_frames, 6);

    // Generation wrap retires the slot permanently.
    // Force an empty slot (slot 3) to u32::MAX, allocate into it, and reclaim.
    let h4_pre = pmm1.allocate_frames(1, 1).unwrap();
    let idx = h4_pre.slot_idx() as usize;
    pmm1.rollback_unpublished(h4_pre).unwrap();
    pmm1.force_slot_max_generation(idx);
    let h4 = pmm1.allocate_frames(1, 1).unwrap();
    assert_eq!(h4.slot_idx() as usize, idx);
    assert_eq!(
        pmm1.reclaim_or_quarantine(h4, ReclamationEvidence::proven_complete_for_tests()),
        Ok(ReclaimOutcome::Freed)
    );
    assert!(pmm1.slot_is_retired(idx));
}

#[test]
fn pmm_metadata_exhaustion_and_property_invariants() {
    let w = PhysAddrWidth::new(36).unwrap();
    // Verify MAX_RAW_MEMORY_MAP_ENTRIES saturation cleanly (256 disjoint usable regions succeed,
    // 257 fails closed with CapacityOverflow(RawMemoryMap)), and MAX_ALLOCATED_EXTENTS exhaustion
    // returns MetadataExhausted.
    let mut raw = Vec::new();
    for i in 0..MAX_RAW_MEMORY_MAP_ENTRIES {
        let base = 0x100_000 + (i as u64) * 0x2000;
        raw.push(RawMemoryRegion {
            range: PhysRange::from_base_len(base, FRAME_SIZE, w).unwrap(),
            class: MemoryClass::Usable,
        });
    }
    let full_contract = build_test_contract(&raw, &[]);
    let mut pmm_full = Box::new(PmmAllocator::uninit());
    pmm_full.init_from_boot_contract(&full_contract).unwrap();
    assert!(pmm_full.verify_accounting().is_ok());

    raw.push(RawMemoryRegion {
        range: PhysRange::from_base_len(
            0x100_000 + (MAX_RAW_MEMORY_MAP_ENTRIES as u64) * 0x2000,
            FRAME_SIZE,
            w,
        )
        .unwrap(),
        class: MemoryClass::Usable,
    });
    let mut ovf_diags = full_contract.diagnostics;
    let mut ovf_map = NormalizedMemoryMap::new();
    assert_eq!(
        normalize_memory_map_into(&raw, &[], w, &mut ovf_diags, &mut ovf_map),
        Err(BootError::CapacityOverflow(CapacityKind::RawMemoryMap))
    );

    let single = [RawMemoryRegion {
        range: PhysRange::from_base_len(
            0x100_000,
            (MAX_ALLOCATED_EXTENTS as u64 + 10) * FRAME_SIZE,
            w,
        )
        .unwrap(),
        class: MemoryClass::Usable,
    }];
    let contract = build_test_contract(&single, &[]);
    let mut pmm = Box::new(PmmAllocator::uninit());
    pmm.init_from_boot_contract(&contract).unwrap();

    let mut handles = Vec::new();
    for _ in 0..MAX_ALLOCATED_EXTENTS {
        handles.push(pmm.allocate_frames(1, 1).unwrap());
    }
    assert_eq!(pmm.allocate_frames(1, 1), Err(PmmError::MetadataExhausted));

    // Verify all allocated extents are disjoint, aligned, and accounting reconciles.
    for pair in handles.windows(2) {
        assert!(pair[0].range().end() <= pair[1].range().start());
        assert_eq!(pair[0].start_phys() % FRAME_SIZE, 0);
    }
    assert!(pmm.verify_accounting().is_ok());

    // Roll back every other handle and verify free extents remain sorted & coalesced.
    let mut kept = Vec::new();
    for (idx, h) in handles.into_iter().enumerate() {
        if idx % 2 == 0 {
            pmm.rollback_unpublished(h).unwrap();
        } else {
            kept.push(h);
        }
    }
    let (exts, len) = pmm.free_extents_snapshot();
    assert!(len > 1);
    for i in 0..len - 1 {
        assert!(exts[i].end_frame().unwrap() < exts[i + 1].start_frame);
    }
    assert!(pmm.verify_accounting().is_ok());

    // PmmSlot initializes in place safely.
    let slot = Box::new(PmmSlot::new());
    assert!(!slot.is_ready());
    let stats = slot.init_from_contract(&contract).unwrap();
    assert!(slot.is_ready());
    assert_eq!(
        stats.total_admitted_frames,
        MAX_ALLOCATED_EXTENTS as u64 + 10
    );
    assert_eq!(
        slot.init_from_contract(&contract),
        Err(PmmError::AlreadyInitialized)
    );
    let _ = kept;
}

#[test]
fn pmm_slot_prevents_reentrant_and_concurrent_mutable_access() {
    use core::sync::atomic::AtomicBool;
    use std::sync::{Arc, Barrier};
    use std::thread;

    let w = PhysAddrWidth::new(36).unwrap();
    let contract = build_test_contract(
        &[RawMemoryRegion {
            range: PhysRange::new(0x100_000, 0x110_000, w).unwrap(),
            class: MemoryClass::Usable,
        }],
        &[],
    );
    let slot = Arc::new(Box::new(PmmSlot::new()));
    assert_eq!(slot.with_allocator(|_| ()), Err(PmmError::NotInitialized));

    slot.init_from_contract(&contract).unwrap();

    // Recursive/reentrant call inside with_allocator must fail cleanly with ReentrantOrBusy.
    let inner_res = slot
        .with_allocator(|_outer| slot.with_allocator(|_inner| ()))
        .unwrap();
    assert_eq!(inner_res, Err(PmmError::ReentrantOrBusy));

    // Slot remains usable after reentrant rejection.
    assert!(slot.with_allocator(|pmm| pmm.stats().free_frames).unwrap() == 16);

    // Concurrent thread trying to enter while held must fail cleanly without spinning.
    let entered = Arc::new(Barrier::new(2));
    let release = Arc::new(Barrier::new(2));
    let saw_busy = Arc::new(AtomicBool::new(false));

    let s2 = Arc::clone(&slot);
    let e2 = Arc::clone(&entered);
    let r2 = Arc::clone(&release);
    let busy2 = Arc::clone(&saw_busy);
    let t = thread::spawn(move || {
        e2.wait();
        if matches!(s2.with_allocator(|_| ()), Err(PmmError::ReentrantOrBusy)) {
            busy2.store(true, core::sync::atomic::Ordering::Release);
        }
        r2.wait();
    });

    slot.with_allocator(|_pmm| {
        entered.wait();
        release.wait();
    })
    .unwrap();
    t.join().unwrap();
    assert!(saw_busy.load(core::sync::atomic::Ordering::Acquire));
}

#[test]
fn pmm_allocator_id_exhaustion_fails_closed_without_wrap() {
    use core::sync::atomic::AtomicU32;

    let w = PhysAddrWidth::new(36).unwrap();
    let contract = build_test_contract(
        &[RawMemoryRegion {
            range: PhysRange::new(0x100_000, 0x110_000, w).unwrap(),
            class: MemoryClass::Usable,
        }],
        &[],
    );

    let counter = AtomicU32::new(u32::MAX - 1);
    let mut pmm1 = Box::new(PmmAllocator::uninit());
    assert!(
        pmm1.init_from_boot_contract_with_id_counter(&contract, &counter)
            .is_ok()
    );

    // Next initialization sees u32::MAX and must fail closed instead of wrapping to 0/1.
    let mut pmm2 = Box::new(PmmAllocator::uninit());
    assert_eq!(
        pmm2.init_from_boot_contract_with_id_counter(&contract, &counter),
        Err(PmmError::AllocatorIdExhausted)
    );
    assert_eq!(
        counter.load(core::sync::atomic::Ordering::Acquire),
        u32::MAX
    );
}

#[test]
fn pmm_free_extent_middle_split_metadata_exhaustion() {
    let w = PhysAddrWidth::new(36).unwrap();
    // Single usable region starting at frame 0x101 (4k + 1) with 4 * 1025 frames.
    // Every `allocate_frames(1, 4)` splits `[4k+1, ...)` into:
    //   - prefix `[4k+1, 4k+4)` (3 frames; `align_up(4k+1, 4) = 4k+4`, so later `align=4` skips it)
    //   - suffix `[4k+5, ...)` (`4k+1`, at least 4 frames)
    // After 1023 allocations (1023 slots < 1024 = MAX_ALLOCATED_EXTENTS),
    // `free_len == 1024 == MAX_FREE_EXTENTS` and slot 1023 is still Empty.
    let raw = [RawMemoryRegion {
        range: PhysRange::from_base_len(0x101 * FRAME_SIZE, 4 * 1025 * FRAME_SIZE, w).unwrap(),
        class: MemoryClass::Usable,
    }];
    let contract = build_test_contract(&raw, &[]);
    let mut pmm = Box::new(PmmAllocator::uninit());
    let stats = pmm.init_from_boot_contract(&contract).unwrap();
    assert_eq!(stats.free_extent_count, 1);

    let mut handles = Vec::new();
    for _ in 0..(MAX_FREE_EXTENTS - 1) {
        handles.push(pmm.allocate_frames(1, 4).unwrap());
    }
    assert_eq!(pmm.stats().free_extent_count, MAX_FREE_EXTENTS);
    let before = pmm.stats();

    // `allocate_frames(1, 4)` requires a middle split on the remaining `[4k+1, ...)` suffix,
    // which would exceed MAX_FREE_EXTENTS -> must fail with MetadataExhausted and zero mutation.
    assert_eq!(pmm.allocate_frames(1, 4), Err(PmmError::MetadataExhausted));
    assert_eq!(pmm.stats(), before);
    assert!(pmm.verify_accounting().is_ok());

    // `allocate_frames(1, 1)` needs no extra free-extent entry (`prefix == 0`) and still succeeds.
    let h_ok = pmm.allocate_frames(1, 1).unwrap();
    assert_eq!(pmm.stats().allocated_frames, before.allocated_frames + 1);
    assert_eq!(pmm.stats().free_extent_count, MAX_FREE_EXTENTS);
    assert!(pmm.verify_accounting().is_ok());
    handles.push(h_ok);
    let _ = handles;
}

#[test]
fn pmm_reclaim_preserving_accounting_failure_is_transactional() {
    use super::allocator::PreservedReclaim;

    let w = PhysAddrWidth::new(36).unwrap();
    let raw = [RawMemoryRegion {
        range: PhysRange::from_base_len(0x200 * FRAME_SIZE, 8 * FRAME_SIZE, w).unwrap(),
        class: MemoryClass::Usable,
    }];
    let contract = build_test_contract(&raw, &[]);
    let mut pmm = Box::new(PmmAllocator::uninit());
    pmm.init_from_boot_contract(&contract).unwrap();

    // Normal `Freed` outcome retires the allocation identity and preserves valid accounting.
    let h_ok = pmm.allocate_frames(1, 1).unwrap();
    let h_ok_slot = h_ok.slot_idx() as usize;
    assert_eq!(
        pmm.reclaim_or_quarantine_preserving(
            h_ok,
            ReclamationEvidence::proven_complete_for_tests()
        ),
        PreservedReclaim::Freed
    );
    assert!(pmm.verify_accounting().is_ok());
    assert_eq!(pmm.stats().allocated_frames, 0);
    assert!(!pmm.slot_is_retired(h_ok_slot));

    let h1 = pmm.allocate_frames(1, 1).unwrap();
    let h2 = pmm.allocate_frames(1, 1).unwrap();
    let h1_start_frame = h1.range().start() / FRAME_SIZE;
    let h2_start_frame = h2.range().start() / FRAME_SIZE;

    // Corrupt PMM accounting before reclamation: both complete and uncertain paths MUST fail
    // closed, preserve the unresolved handle, and never insert the extent into `free_extents`.
    pmm.corrupt_free_frames_for_test(1);

    let res1 =
        pmm.reclaim_or_quarantine_preserving(h1, ReclamationEvidence::proven_complete_for_tests());
    let h1_back = match res1 {
        PreservedReclaim::Failed(PmmError::AccountingInconsistency, h) => h,
        other => panic!("expected AccountingInconsistency, got {other:?}"),
    };
    assert_eq!(pmm.pin_count(&h1_back), Ok(0));
    let (free_exts, free_len) = pmm.free_extents_snapshot();
    for ext in &free_exts[..free_len] {
        let ext_end = ext.end_frame().unwrap();
        assert!(
            h1_start_frame < ext.start_frame || h1_start_frame >= ext_end,
            "unresolved extent must not appear in free list"
        );
    }

    let res2 = pmm.reclaim_or_quarantine_preserving(h2, ReclamationEvidence::uncertain());
    let h2_back = match res2 {
        PreservedReclaim::Failed(PmmError::AccountingInconsistency, h) => h,
        other => panic!("expected AccountingInconsistency on quarantine path, got {other:?}"),
    };
    assert_eq!(pmm.pin_count(&h2_back), Ok(0));
    let (free_exts2, free_len2) = pmm.free_extents_snapshot();
    for ext in &free_exts2[..free_len2] {
        let ext_end = ext.end_frame().unwrap();
        assert!(
            h2_start_frame < ext.start_frame || h2_start_frame >= ext_end,
            "unresolved extent must not appear in free list"
        );
    }

    // Drain all remaining allocatable frames and verify neither unresolved extent can be allocated.
    let mut drained = Vec::new();
    while let Ok(h) = pmm.allocate_frames(1, 1) {
        assert_ne!(h.range(), h1_back.range());
        assert_ne!(h.range(), h2_back.range());
        drained.push(h);
    }
    let _ = (h1_back, h2_back, drained);
}

#[test]
fn pmm_reclaim_metadata_exhausted_quarantines_safely_and_remains_unallocatable() {
    use super::allocator::PreservedReclaim;

    let w = PhysAddrWidth::new(36).unwrap();
    // Region 0 (`[0x100, 0x103)`) provides 3 contiguous frames (`h_left`, `h_mid`, `h_right`)
    // so `h_mid` is isolated from all free extents. Regions 1..=3 are 1-frame `4k+1` extents
    // skipped by `allocate_frames(1, 4)`, and Region 4 (`4 * 1025` frames) provides 1020 splits
    // without exhausting -> `free_len == 4 + 1020 = MAX_FREE_EXTENTS` (1024) using 1023 slots.
    let raw = [
        RawMemoryRegion {
            range: PhysRange::from_base_len(0x100 * FRAME_SIZE, 3 * FRAME_SIZE, w).unwrap(),
            class: MemoryClass::Usable,
        },
        RawMemoryRegion {
            range: PhysRange::from_base_len(0x201 * FRAME_SIZE, 4 * 1025 * FRAME_SIZE, w).unwrap(),
            class: MemoryClass::Usable,
        },
        RawMemoryRegion {
            range: PhysRange::from_base_len(0x4001 * FRAME_SIZE, FRAME_SIZE, w).unwrap(),
            class: MemoryClass::Usable,
        },
        RawMemoryRegion {
            range: PhysRange::from_base_len(0x4005 * FRAME_SIZE, FRAME_SIZE, w).unwrap(),
            class: MemoryClass::Usable,
        },
        RawMemoryRegion {
            range: PhysRange::from_base_len(0x4009 * FRAME_SIZE, FRAME_SIZE, w).unwrap(),
            class: MemoryClass::Usable,
        },
    ];
    let contract = build_test_contract(&raw, &[]);
    let mut pmm = Box::new(PmmAllocator::uninit());
    pmm.init_from_boot_contract(&contract).unwrap();

    let h_left = pmm.allocate_frames(1, 1).unwrap();
    let h_mid = pmm.allocate_frames(1, 1).unwrap();
    let h_right = pmm.allocate_frames(1, 1).unwrap();
    let mut handles = Vec::new();
    for _ in 0..(MAX_FREE_EXTENTS - 4) {
        handles.push(pmm.allocate_frames(1, 4).unwrap());
    }
    assert_eq!(pmm.stats().free_extent_count, MAX_FREE_EXTENTS);

    // `h_mid` is surrounded by `h_left` and `h_right` (not adjacent to any free extent),
    // so reclaiming it requires inserting a new free extent into an already-full table -> `MetadataExhausted`.
    let h_mid_range = h_mid.range();
    let res = pmm
        .reclaim_or_quarantine_preserving(h_mid, ReclamationEvidence::proven_complete_for_tests());
    let h_mid_back = match res {
        PreservedReclaim::Quarantined(h) => h,
        other => panic!("expected MetadataExhausted quarantine fallback, got {other:?}"),
    };
    assert_eq!(h_mid_back.range(), h_mid_range);
    assert!(pmm.verify_accounting().is_ok());

    // Quarantined extent is absent from free extents and cannot be allocated again.
    let (free_exts, free_len) = pmm.free_extents_snapshot();
    let h_mid_frame = h_mid_range.start() / FRAME_SIZE;
    for ext in &free_exts[..free_len] {
        let ext_end = ext.end_frame().unwrap();
        assert!(h_mid_frame < ext.start_frame || h_mid_frame >= ext_end);
    }
    let extra = pmm.allocate_frames(1, 1).unwrap();
    assert_ne!(extra.range(), h_mid_range);
    let _ = (h_left, h_right, handles, h_mid_back, extra);
}

#[test]
fn pmm_sibling_subsystem_can_implement_resource_effect_commit() {
    use crate::cap::{ResourceEffectCommit, ResourceIdentity, sealed::KernelSubsystemSealed};

    struct PmmSubsystemAuditEffect(u64);
    impl KernelSubsystemSealed for PmmSubsystemAuditEffect {}
    impl ResourceEffectCommit for PmmSubsystemAuditEffect {
        type Output = u64;
        fn execute_bounded(&mut self, resource: &ResourceIdentity) -> u64 {
            self.0 = resource.id;
            resource.id
        }
    }

    let mut eff = PmmSubsystemAuditEffect(0);
    let res = ResourceIdentity::new(crate::cap::ResourceKind::MemoryObject, 99, 1);
    assert_eq!(eff.execute_bounded(&res), 99);
    assert_eq!(eff.0, 99);
}

/// The loader rollback recorder must preserve the allocation handle when PMM
/// returns Failed, not merely test the allocator's lower-level result.
#[test]
fn loader_reclaim_failed_record_retains_frame_extent_handle() {
    use crate::loader::process_loader::{
        CleanupFailures, MAX_UNRESOLVED_EXTENTS, UnresolvedExtent, record_reclaim_result,
    };

    let w = PhysAddrWidth::new(36).unwrap();
    let raw = [RawMemoryRegion {
        range: PhysRange::from_base_len(0x400 * FRAME_SIZE, 16 * FRAME_SIZE, w).unwrap(),
        class: MemoryClass::Usable,
    }];
    let contract = build_test_contract(&raw, &[]);
    let mut pmm = Box::new(PmmAllocator::uninit());
    pmm.init_from_boot_contract(&contract).unwrap();

    let extent = pmm.allocate_frames(1, 1).unwrap();
    let expected_range = extent.range();
    let expected_slot = extent.slot_idx();
    pmm.inject_overlapping_free_extent_for_test(expected_range.start() / FRAME_SIZE, 1);

    let mut cleanup = CleanupFailures::default();
    let mut unresolved = [const { None }; MAX_UNRESOLVED_EXTENTS];
    let mut count = 0usize;
    record_reclaim_result(&mut pmm, extent, &mut cleanup, &mut unresolved, &mut count);

    assert!(cleanup.reclaim_failed);
    assert!(!cleanup.extent_quarantined);
    assert_eq!(count, 1);
    let retained = match unresolved[0].take().unwrap() {
        UnresolvedExtent::ReclaimFailed {
            error: PmmError::AccountingInconsistency,
            handle,
        } => handle,
        other => panic!("expected retained ReclaimFailed handle, got {other:?}"),
    };
    assert_eq!(retained.range(), expected_range);
    assert_eq!(retained.slot_idx(), expected_slot);
    assert_eq!(pmm.pin_count(&retained), Ok(0));
    assert_eq!(
        pmm.verify_accounting(),
        Err(PmmError::AccountingInconsistency)
    );
    assert_eq!(
        pmm.allocate_frames(1, 1),
        Err(PmmError::AccountingInconsistency)
    );
    let _retained = retained;
}

#[test]
fn pmm_reclaim_detects_free_list_overlap_with_allocated_and_quarantined_slots() {
    use super::allocator::PreservedReclaim;

    let w = PhysAddrWidth::new(36).unwrap();
    let raw = [RawMemoryRegion {
        range: PhysRange::from_base_len(0x300 * FRAME_SIZE, 16 * FRAME_SIZE, w).unwrap(),
        class: MemoryClass::Usable,
    }];
    let contract = build_test_contract(&raw, &[]);

    // Subcase A: free extent overlaps an active `Allocated` slot.
    {
        let mut pmm = Box::new(PmmAllocator::uninit());
        pmm.init_from_boot_contract(&contract).unwrap();
        let h_left = pmm.allocate_frames(1, 1).unwrap();
        let h_mid = pmm.allocate_frames(1, 1).unwrap();
        let h_right = pmm.allocate_frames(1, 1).unwrap();
        let mid_frame = h_mid.range().start() / FRAME_SIZE;

        pmm.inject_overlapping_free_extent_for_test(mid_frame, 1);
        assert_eq!(
            pmm.verify_accounting(),
            Err(PmmError::AccountingInconsistency)
        );

        // Must fail closed (`Failed`), NOT `Freed` or `Quarantined`, and preserve the unresolved handle.
        let res = pmm.reclaim_or_quarantine_preserving(
            h_mid,
            ReclamationEvidence::proven_complete_for_tests(),
        );
        let h_mid_back = match res {
            PreservedReclaim::Failed(PmmError::AccountingInconsistency, h) => h,
            other => panic!("expected AccountingInconsistency, got {other:?}"),
        };
        assert_eq!(h_mid_back.range().start() / FRAME_SIZE, mid_frame);
        // Subsequent allocations are blocked on inconsistent PMM.
        assert_eq!(
            pmm.allocate_frames(1, 1),
            Err(PmmError::AccountingInconsistency)
        );
        let _ = (h_left, h_mid_back, h_right);
    }

    // Subcase B: free extent overlaps a `Quarantined` slot.
    {
        let mut pmm = Box::new(PmmAllocator::uninit());
        pmm.init_from_boot_contract(&contract).unwrap();
        let h_left = pmm.allocate_frames(1, 1).unwrap();
        let h_mid = pmm.allocate_frames(1, 1).unwrap();
        let h_right = pmm.allocate_frames(1, 1).unwrap();
        let mid_frame = h_mid.range().start() / FRAME_SIZE;
        pmm.quarantine(h_mid).unwrap();

        pmm.inject_overlapping_free_extent_for_test(mid_frame, 1);
        assert_eq!(
            pmm.verify_accounting(),
            Err(PmmError::AccountingInconsistency)
        );

        let res = pmm.reclaim_or_quarantine_preserving(
            h_right,
            ReclamationEvidence::proven_complete_for_tests(),
        );
        let h_right_back = match res {
            PreservedReclaim::Failed(PmmError::AccountingInconsistency, h) => h,
            other => panic!("expected AccountingInconsistency, got {other:?}"),
        };
        assert_eq!(
            pmm.allocate_frames(1, 1),
            Err(PmmError::AccountingInconsistency)
        );
        let _ = (h_left, h_right_back);
    }
}
