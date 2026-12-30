// SPDX-License-Identifier: GPL-2.0-or-later

//! WP-04 PMM and WP-05 VMM/PF/NX/RO-write QEMU integration harnesses.

use ferrum_kernel::diag::buffer::EVENT_STAGE;
use ferrum_kernel::pmm::KERNEL_PMM;
use ferrum_kernel::runtime::{emit_fatal_and_halt, emit_info};
use ferrum_kernel::vmm::paging::X86Tlb;
use ferrum_kernel::vmm::{HhdmPageAccessor, KERNEL_VMM, VirtRange};

#[allow(unused_variables, unused_mut, unused_imports)]
pub fn run(contract: &ferrum_kernel::boot::BootContract, hhdm_offset: u64) {
    let mut hhdm_mem = HhdmPageAccessor {
        hhdm_offset,
        phys_limit: contract.phys_addr_width.exclusive_limit(),
    };
    let hw_tlb = X86Tlb;
    #[cfg(feature = "test-wp05-vmm")]
    {
        use ferrum_kernel::pmm::ReclaimOutcome;
        use ferrum_kernel::vmm::{KERNEL_HALF_BASE, MapPermissions, VmmError};

        let ok = KERNEL_VMM.with_vmm(|vmm| {
            KERNEL_PMM
                .with_allocator(|pmm| {
                    let h = vmm.create_address_space(pmm, &mut hhdm_mem).ok()?;
                    if vmm.activate(&hw_tlb, &h) != Err(VmmError::NotPublished) {
                        return None;
                    }
                    let b1 = pmm.allocate_frames(1, 1).ok()?;
                    let vr = VirtRange::from_base_pages(0x0040_0000, 1).ok()?;
                    vmm.map_user_range(
                        pmm,
                        &mut hhdm_mem,
                        &hw_tlb,
                        &h,
                        vr,
                        &b1,
                        0,
                        MapPermissions::USER_RW,
                    )
                    .ok()?;

                    // Reject upper-half mutation.
                    let kr = VirtRange::from_base_pages(KERNEL_HALF_BASE, 1).ok()?;
                    if vmm.map_user_range(
                        pmm,
                        &mut hhdm_mem,
                        &hw_tlb,
                        &h,
                        kr,
                        &b1,
                        0,
                        MapPermissions::USER_RW,
                    ) != Err(VmmError::ProtectedKernelRange)
                    {
                        return None;
                    }

                    vmm.publish(&hhdm_mem, &h).ok()?;
                    vmm.activate(&hw_tlb, &h).ok()?;

                    // Hardware translation write/read at 0x0040_0000!
                    // SAFETY: 0x0040_0000 is freshly mapped RW in active CR3.
                    unsafe {
                        let ptr = 0x0040_0000u64 as *mut u64;
                        core::ptr::write_volatile(ptr, 0x5750_3035_564D_4D21u64);
                        if core::ptr::read_volatile(ptr) != 0x5750_3035_564D_4D21u64 {
                            return None;
                        }
                    }

                    // Active protect downgrade RW -> R + invlpg.
                    vmm.protect_user_range(&mut hhdm_mem, &hw_tlb, &h, vr, MapPermissions::USER_R)
                        .ok()?;

                    // Active unmap + invlpg + VMM-bound reclaim -> safe PMM Freed.
                    if vmm
                        .unmap_and_reclaim_backing(pmm, &mut hhdm_mem, &hw_tlb, &h, vr, b1)
                        .ok()?
                        != ReclaimOutcome::Freed
                    {
                        return None;
                    }

                    // Inactive unmap -> Quarantined.
                    let b2 = pmm.allocate_frames(1, 1).ok()?;
                    let vr2 = VirtRange::from_base_pages(0x0050_0000, 1).ok()?;
                    vmm.map_user_range(
                        pmm,
                        &mut hhdm_mem,
                        &hw_tlb,
                        &h,
                        vr2,
                        &b2,
                        0,
                        MapPermissions::USER_RW,
                    )
                    .ok()?;
                    vmm.deactivate_to_kernel(&hw_tlb).ok()?;
                    if vmm
                        .unmap_and_reclaim_backing(pmm, &mut hhdm_mem, &hw_tlb, &h, vr2, b2)
                        .ok()?
                        != ReclaimOutcome::Quarantined
                    {
                        return None;
                    }

                    match vmm.destroy(pmm, &mut hhdm_mem, h) {
                        Ok(()) => Some(Ok(())),
                        Err((_error, unresolved)) => Some(Err(unresolved)),
                    }
                })
                .ok()
                .flatten()
        });
        match ok {
            Ok(Some(Ok(()))) => emit_info(b"Wp05VmmVerified"),
            Ok(Some(Err(_unresolved_handle))) => {
                emit_fatal_and_halt(EVENT_STAGE, b"wp05 vmm destroy failed")
            }
            _ => emit_fatal_and_halt(EVENT_STAGE, b"wp05 vmm runtime test failed"),
        }
    }

    #[cfg(feature = "test-wp05-pf")]
    {
        use ferrum_kernel::vmm::MapPermissions;
        let _ = KERNEL_VMM.with_vmm(|vmm| {
            KERNEL_PMM.with_allocator(|pmm| {
                let h = vmm.create_address_space(pmm, &mut hhdm_mem).ok()?;
                let b1 = pmm.allocate_frames(1, 1).ok()?;
                let vr = VirtRange::from_base_pages(0x0040_0000, 1).ok()?;
                vmm.map_user_range(
                    pmm,
                    &mut hhdm_mem,
                    &hw_tlb,
                    &h,
                    vr,
                    &b1,
                    0,
                    MapPermissions::USER_RW,
                )
                .ok()?;
                vmm.publish(&hhdm_mem, &h).ok()?;
                vmm.activate(&hw_tlb, &h).ok()?;
                let _ = vmm
                    .unmap_user_range(pmm, &mut hhdm_mem, &hw_tlb, &h, vr)
                    .ok()?;
                // Hardware access after invlpg must trigger #PF (NotPresent)!
                // SAFETY: Intentionally triggers controlled #PF after unmap + invlpg.
                unsafe {
                    let _ = core::ptr::read_volatile(0x0040_0000u64 as *const u64);
                }
                Some(())
            })
        });
        emit_fatal_and_halt(EVENT_STAGE, b"wp05 pf did not trigger");
    }

    #[cfg(feature = "test-wp05-nx")]
    {
        use ferrum_kernel::vmm::MapPermissions;
        let _ = KERNEL_VMM.with_vmm(|vmm| {
            KERNEL_PMM.with_allocator(|pmm| {
                let h = vmm.create_address_space(pmm, &mut hhdm_mem).ok()?;
                let b1 = pmm.allocate_frames(1, 1).ok()?;
                let vr = VirtRange::from_base_pages(0x0040_0000, 1).ok()?;
                vmm.map_user_range(
                    pmm,
                    &mut hhdm_mem,
                    &hw_tlb,
                    &h,
                    vr,
                    &b1,
                    0,
                    MapPermissions::USER_RW,
                )
                .ok()?;
                vmm.publish(&hhdm_mem, &h).ok()?;
                vmm.activate(&hw_tlb, &h).ok()?;
                // Write `ret` (0xC3) into RW+NX page, then attempt instruction fetch.
                // Hardware NX enforcement traps with #PF ProtectionViolation (P=1, I/D=1 -> 0x11).
                // SAFETY: Controlled NX fault verification on active CR3.
                unsafe {
                    core::ptr::write_volatile(0x0040_0000u64 as *mut u8, 0xC3);
                    let f: extern "C" fn() = core::mem::transmute(0x0040_0000usize);
                    f();
                }
                Some(())
            })
        });
        emit_fatal_and_halt(EVENT_STAGE, b"wp05 nx fault did not trigger");
    }

    #[cfg(feature = "test-wp05-ro-write")]
    {
        unsafe extern "C" {
            static __rodata_start: u8;
        }
        // Attempt supervisor-mode write to read-only Kernel `.rodata` mapping.
        // With CR0.WP enabled, hardware traps with #PF ProtectionViolation (P=1, W=1, U=0 -> 0x03).
        // SAFETY: Intentionally triggers controlled CR0.WP protection fault on `.rodata`.
        unsafe {
            let r_start = core::ptr::addr_of!(__rodata_start) as *mut u64;
            core::ptr::write_volatile(r_start, 0xDEAD_BEEF_CAFE_BABEu64);
        }
        emit_fatal_and_halt(EVENT_STAGE, b"wp05 ro write did not trigger");
    }

    #[cfg(feature = "test-wp04-pmm")]
    {
        use ferrum_kernel::boot::MemoryClass;
        use ferrum_kernel::pmm::PmmError;

        let ok = KERNEL_PMM.with_allocator(|pmm| {
            let before = pmm.stats();
            let h1 = pmm.allocate_frames(1, 1).ok()?;
            let h2 = pmm.allocate_frames(4, 4).ok()?;
            if h1.start_phys() % 4096 != 0 || h2.start_phys() % 16384 != 0 {
                return None;
            }
            if !(h1.range().end() <= h2.range().start() || h2.range().end() <= h1.range().start()) {
                return None;
            }
            // Verify allocated ranges lie inside admitted Usable regions of BootContract.
            let in_usable = |r: ferrum_kernel::boot::PhysRange| {
                (0..contract.memory_map.len()).any(|idx| {
                    contract.memory_map.get(idx).is_some_and(|reg| {
                        reg.class == MemoryClass::Usable
                            && reg.overlay_mask == 0
                            && r.start() >= reg.range.start()
                            && r.end() <= reg.range.end()
                    })
                })
            };
            if !in_usable(h1.range()) || !in_usable(h2.range()) {
                return None;
            }
            let st = pmm.stats();
            if st.allocated_frames != before.allocated_frames + 5
                || st.free_frames != before.free_frames - 5
            {
                return None;
            }
            if pmm.allocate_frames(0, 1) != Err(PmmError::ZeroFrameCount) {
                return None;
            }
            if pmm.allocate_frames(st.total_admitted_frames + 1, 1)
                != Err(PmmError::FragmentedOrExhausted)
            {
                return None;
            }
            // Controlled HHDM write/read verification on allocated frame h1 when HHDM <4GiB holds.
            if let Some(hhdm) = contract.hhdm_offset
                && h1.range().end() <= 0x1_0000_0000
                && let Some(vaddr) = hhdm.checked_add(h1.start_phys())
                && vaddr >= 0xFFFF_8000_0000_0000
            {
                let ptr = vaddr as *mut u64;
                // SAFETY: `h1` is an exclusively allocated Usable RAM frame <4GiB mapped by Limine HHDM.
                unsafe {
                    core::ptr::write_volatile(ptr, 0xF344_504D_4D5F_3034u64);
                    if core::ptr::read_volatile(ptr) != 0xF344_504D_4D5F_3034u64 {
                        return None;
                    }
                }
            }
            pmm.rollback_unpublished(h1).ok()?;
            pmm.rollback_unpublished(h2).ok()?;
            let after = pmm.stats();
            if after != before {
                return None;
            }
            Some(())
        });
        if matches!(ok, Ok(Some(()))) {
            emit_info(b"Wp04PmmVerified");
        } else {
            emit_fatal_and_halt(EVENT_STAGE, b"wp04 pmm runtime test failed");
        }
    }
}
