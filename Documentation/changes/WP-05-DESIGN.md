# WP-05 Design — Virtual Memory and Address Space

**Status:** ACCEPTED / CLOSED (explicitly accepted by the project owner on 2026-12-18; implementation `9ebcc55f9f07888e89c6bed73dba87d4d4643155`, CI [Run #50339473712](https://github.com/strixwolf01/Ferrum/actions/runs/50339473712); see [WP-05 log](WP-05.md)).  
**Normative baseline:** [AC-03](../architecture/docs/CONTRACTS/03-memory.md), [AC-06](../architecture/docs/CONTRACTS/06-boot-platform-scheduler.md), [FREEZE-01](../architecture/docs/CONTRACTS/FREEZE-01-kernel-core.md), [WP-04](WP-04.md).

---

## 1. Selected Page-Table Mode & Hierarchy

- **Paging mode:** Standard x86_64 **4-level paging (`PML4 -> PDPT -> PD -> PT`)** with **4 KiB** (`4096`-byte) base page granularity (`CR4.LA57 == 0`, `CR4.PCIDE == 0` enforced by `arch::x86_64::cpu`).
- **Why 4-level 4 KiB pages:** Baseline `-cpu qemu64` and `BootContract` invariants enforce 4-level paging without PCID; uniform 4 KiB granularity simplifies exact W^X segment permissions, `invlpg` single-page invalidation, and clean PMM 4 KiB frame ownership without huge-page splitting complexity.
- **Entry encoding (`PageTableEntry`):** 64-bit entries with explicit flag constants (`PRESENT`, `WRITABLE`, `USER`, `WRITE_THROUGH`, `CACHE_DISABLE`, `ACCESSED`, `DIRTY`, `HUGE_PAGE`, `GLOBAL`, `NO_EXECUTE`), reserved bits `51:phys_addr_width` and `62:52` validated zero, and huge-page bit (`1 << 7`) rejected at `PDPT`/`PD` levels for 4 KiB mappings.

---

## 2. WP-05 / WP-06 Dependency Resolution & Synchronization Boundary

The implementation plan originally listed `WP-06` before/as a dependency of `WP-05`, even though `WP-06` follows `WP-05` in the roadmap. For the single-core, no-scheduler first slice:
- `VmmSlot` (`KERNEL_VMM`) enforces exclusive access via an atomic `VMM_READY -> VMM_BUSY -> VMM_READY` CAS state machine (rejecting reentrant or concurrent calls with `Err(VmmError::ReentrantOrBusy)` without spinning) paired with local maskable interrupt save/restore (`cli`/`sti` on freestanding `x86_64`).
- Hard IRQ, NMI, and fatal exception paths **never** access or mutate `KERNEL_VMM` or `KERNEL_PMM`.
- **WP-06 integration boundary:** Before a preemptive Scheduler or concurrent Address Space mutators are introduced in WP-08, `VmmSlot` will be wrapped with WP-06's documented lock-rank preemption-disabled/IRQ-safe synchronization primitives. No SMP safety is claimed.

---

## 3. Kernel Virtual Layout & Permission Policy

Using exact page-aligned linker boundaries (`__text_start..__text_end`, `__rodata_start..__rodata_end`, `__data_start..__kernel_image_end`) and `BootContract`:
- **Kernel `.text` (`[__text_start, __text_end)`):** Read-only, executable (`PRESENT`, non-writable, `NO_EXECUTE` clear).
- **Kernel `.rodata` (`[__rodata_start, __rodata_end)`):** Read-only, non-executable (`PRESENT | NO_EXECUTE` when NX enabled).
- **Kernel `.requests` + `.data` + `.bss` (`[__data_start, __kernel_image_end)`):** Writable, non-executable (`PRESENT | WRITABLE | NO_EXECUTE`). Retains entry/IST stacks, GDT, TSS, IDT, `BOOT_CPU_LOCAL`, `DIAG_BUFFER`, `BOOT_CONTRACT`, `KERNEL_PMM`, and `KERNEL_VMM`.
- **HHDM physical access (`hhdm_offset + phys`):** Maps `MemoryClass::Usable`, `BootloaderReclaimable`, and `FirmwareReclaimable` regions from `BootContract.memory_map` (inward/outward 4 KiB-aligned within validated `PhysAddrWidth`) with **writable, non-executable** permissions (`PRESENT | WRITABLE | NO_EXECUTE`).
- **NX & CR0.WP gating:** `ensure_nx_enabled()` validates `CPUID` NX support, activates `IA32_EFER.NXE` (bit 11) via `wrmsr` + readback if supported but disabled, and enforces `CR0.WP` (bit 16) with readback verification (`CpuError::WriteProtectFailed`). `VmmManager::init_kernel_space` fails closed before switching CR3 if `nx_enabled == false` (`VmmError::NxNotSupported`) or `wp_enabled == false` (`VmmError::WriteProtectNotSupported`). Writable pages are never mapped without hardware NX enforcement, and read-only Kernel mappings (`.text`, `.rodata`) never rely on inherited bootloader `CR0.WP` state.
- **Immutability:** All upper-half mappings (`vaddr >= 0xFFFF_8000_0000_0000`) are established in the Kernel root Address Space and copied (via shared upper-half PML4 entries `256..512`) into every secondary Address Space. Ordinary `map`, `unmap`, `protect`, and `destroy` reject upper-half addresses (`VmmError::ProtectedKernelRange`). Guard pages are not claimed except where unmapped virtual gaps exist outside mapped ranges.

---

## 4. Address Space Lifecycle, Identity & Bounded Capacities

- **Identity:** `AddressSpaceHandle` (move-only, no `Copy`/`Clone`/`Drop`) carries `vmm_id: u32`, `slot_idx: u16`, `generation: u32` (retires permanently at `u32::MAX`), and `root_phys: PhysRange`.
- **Lifecycle (`AddressSpaceState`):** `Empty -> PrivateBuilding -> Published -> Closing -> Destroyed` (or `Quarantined` on uncertain teardown). Partially built Address Spaces cannot be activated (`activate` requires `Published`).
- **Bounded static capacities (no heap):**
  - `MAX_ADDRESS_SPACES = 16` slots.
  - `MAX_MAPPINGS_PER_SPACE = 64` user-half mapping records per secondary Address Space (for Kernel root, upper-half layout is validated directly from `linker.ld` + `BootContract` and immutable).
  - `MAX_PT_FRAMES_PER_SPACE = 128` page-table `FrameExtentHandle`s per secondary Address Space (`MAX_KERNEL_PT_FRAMES = 256` for the Kernel root).

---

## 5. CR3 Activation, TLB Protocol & Safe PMM Reclamation

- **TLB-003 / AC-03:** `CR4.PCIDE == 0`, user mappings never set `GLOBAL`, and `KERNEL_VMM` tracks `active_space_slot`.
- **CR3 activation:** `activate` writes the target `root_phys.start()` to `CR3` (flushing all non-global TLB entries), and `deactivate_to_kernel` restores the Kernel root CR3.
- **Active vs Inactive mutation:**
  - Active space `unmap` / `protect` executes `invlpg [vaddr]` for every modified 4 KiB page before returning.
  - Inactive space `unmap` / `protect` defers invalidation until its next ordinary CR3 load flushes non-global TLB entries.
- **Backing Reference & Pins:** `map_user_range` accepts only a validated PMM `&FrameExtentHandle` (plus `backing_offset_frames`), verifies containment, rejects supervisor-only permissions (`SupervisorPermissionInUserSpace`) and overlaps (`AlreadyMapped`), and calls `pmm.pin(backing)` so mapped extents cannot be rolled back or freed while any mapping references them.
- **Failure-Safe Transactions:** Multi-page `map_user_range`, `protect_user_range`, and `unmap_user_range` track/pre-read affected PTEs (`MAX_PAGES_PER_TX = 64`), roll back modified PTEs + `invlpg` on partial failure, or transition to `AddressSpaceState::Quarantined` (retaining PMM pins and mapping metadata) if rollback fails. In particular, `map_user_range` never releases its PMM backing pin unless every installed PTE has been verified cleared, and `unmap_user_range` transitions to `Quarantined` (retaining `pin_held == true` and blocking activation/publication/mutation/reclamation) if `pmm.unpin_by_identity` fails.
- **PMM Reclamation Integration (`MEM-007`, `MEM-008`):** `unmap_and_reclaim_backing` binds the exact `AddressSpace`, `MappingRecord`, and `FrameExtentHandle`, unmaps, unpins, and submits `ReclamationEvidence::from_trusted_vmm_teardown(true, true, true, true)` only when active TLB invalidation ran AND `pin_count == 0` (no public boolean proof bypass exists). Inactive or uncertain teardown submits `ReclamationEvidence::uncertain()` (`Quarantined`).
- **Destruction Ownership:** `destroy` rejects active spaces (`AddressSpaceActive`), unmaps/unpins remaining mappings, uses `reclaim_or_quarantine_preserving` returning `PreservedReclaim` (`Freed`, `Quarantined(handle)`, `Failed(err, handle)`) on intermediate/root page-table frames so unresolved handles are always restored into the slot for every non-`Freed` outcome (including `Quarantined`), and transitions to `Quarantined` (preventing slot reuse while preserving already-reclaimed frames and remaining unresolved handles) whenever any PMM reclamation fails or quarantines.

---

## 6. Page Fault Classification (`vmm::fault`)

`#PF` (vector 14) reads `CR2` and classifies `(error_code, cr2)` into:
- `NotPresent` (`P == 0`, canonical)
- `ProtectionViolation` (`P == 1`, including write/NX/user-bit violations)
- `ReservedBitViolation` (`RSVD == 1`)
- `NonCanonicalAccess` (non-canonical `CR2`)
- `UnsupportedKernelOrUserFault`

Because no user context or demand paging exists in WP-05, all `#PF` exceptions terminate deterministically via `ferrum_exception_fatal` with bounded diagnostics.

---

## 7. AC-03 & AC-06 Traceability & Limitations

| Invariant | Verification |
|---|---|
| **MEM-002** | `PrivateBuilding -> Published` validation before `activate` (`CR3` load). |
| **MEM-003 / TLB-004** | Upper-half `vaddr >= 0xFFFF_8000_0000_0000` rejected by `map`/`unmap`/`protect`. |
| **MEM-004** | Mapping metadata owned per-`AddressSpace` inside `VmmManager`. |
| **MEM-005** | `W^X` checked in `MapPermissions` + `PageTableEntry`; `write && execute` rejected. |
| **MEM-006 / MEM-007 / MEM-008** | `unmap` + `invlpg` / CR3 flush before `ReclamationEvidence`; uncertain paths quarantine. |
| **TLB-003** | `CR4.PCIDE == 0`, `GLOBAL == 0` on user mappings, ordinary CR3 flushes. |

**Limitations:** Single-core only; 4 KiB pages only; no demand paging, COW, Ring 3, syscall ABI, PCID, SMP shootdown, or physical DMA/IOMMU drivers.
