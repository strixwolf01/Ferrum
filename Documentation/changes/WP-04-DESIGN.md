# WP-04 Design — Physical Memory Manager (PMM)

**Status:** Implemented for review (`dev`); awaiting independent review and owner acceptance.  
**Normative baseline:** [AC-03](../architecture/docs/CONTRACTS/03-memory.md), [AC-06](../architecture/docs/CONTRACTS/06-boot-platform-scheduler.md), [FREEZE-01](../architecture/docs/CONTRACTS/FREEZE-01-kernel-core.md), [WP-01](WP-01.md).

---

## 1. PMM Responsibility Boundary

Under AC-03:
- **PMM owns:** physical frame-extent allocation, contiguous aligned extent splitting/coalescing, generational extent identity, and checked physical frame accounting (`total_admitted = free + allocated + quarantined`).
- **PMM does NOT own:** Virtual Memory Management (VMM), Address Spaces, page-table state, TLB/IOMMU invalidation execution, DMA engines, or resource lifecycle policy (`MEM-001`).

---

## 2. Memory Admission Rules

PMM initializes from the validated, immutable `BootContract`:
1. Only regions with `region.class == MemoryClass::Usable && region.overlay_mask == 0` are admitted.
2. `Reserved`, `Device`, `Unusable`, `Unknown`, `BootloaderReclaimable`, and `FirmwareReclaimable` regions are **excluded**.
3. Memory-map gaps are never inferred as RAM.
4. Kernel image, boot contract, bootloader responses, modules, firmware references, framebuffer, and uncertain-ownership overlays remain excluded.
5. Candidate ranges are aligned **inward** to 4 KiB (`FRAME_SIZE = 4096`) boundaries (`align_up_4k(start)`, `align_down_4k(end)`). Sub-page remnants are discarded so partial frames are never exposed.
6. All physical ranges remain bounded by the validated `PhysAddrWidth` from `BootContract`.

---

## 3. Frame Granularity & Allocator Data Structure

- **Granularity:** `4096` bytes (`4 KiB`, `FRAME_SIZE`), matching x86_64 4-level paging base frames.
- **Data Structure:** Fixed-capacity sorted free-extent table (`MAX_FREE_EXTENTS = 1024` entries of `{ start_frame: u64, frame_count: u64 }`, `16,384` bytes) + fixed-capacity generational slot table (`MAX_ALLOCATED_EXTENTS = 1024` entries, `32,768` bytes) stored in Kernel-owned static `.data` (`KERNEL_PMM`: exact ELF symbol size `49,208` bytes / `0xC038`, `~48.05 KiB`, because `ExtentSlot::empty()` initializes `generation = 1`).
- **Rationale:**
  - **No heap required:** Zero bootstrap allocation from the uninitialized PMM.
  - **Constant/bounded metadata:** A bitmap for 52-bit physical addresses (`128 GiB`) is infeasible without dynamic mapping; sorted extent lists represent arbitrarily sparse high physical addresses in fixed `49,208`-byte static storage.
  - **Deterministic complexity:** Allocation is bounded `O(MAX_FREE_EXTENTS)` first-fit with exact inward alignment and adjacent coalescing on free/rollback.
  - **Fragmentation behavior:** Contiguous aligned requests that cannot be satisfied by any single free extent fail cleanly with `PmmError::FragmentedOrExhausted` without mutating state.
  - **Metadata exhaustion:** Before performing a middle-split (which increases `free_len` by 1), PMM checks `free_len < MAX_FREE_EXTENTS`; if full, it skips or fails with `PmmError::MetadataExhausted` with zero partial mutation.

---

## 4. Typed Frame Extents & Stale-Reference Protection

- `FrameExtentHandle` is a **non-`Copy`, non-`Clone`, non-`Drop`** move-only linear token containing:
  - `allocator_id: u32` (unique per `PmmAllocator` instance; rejects foreign handles).
  - `slot_idx: u16`
  - `generation: u32`
  - `range: PhysRange`
  - `frame_count: u64`
  - `align_bytes: u64`
- **Allocator Identity:** Each initialized `PmmAllocator` obtains a monotonic non-zero `u32` identity from `NEXT_ALLOCATOR_ID`; exhaustion at `u32::MAX` fails closed with `PmmError::AllocatorIdExhausted` without wrapping or reusing IDs.
- **Generation & Retirement:** Each `ExtentSlot` tracks `state: ExtentSlotState` (`Empty`, `Allocated { published: bool, pins: u32 }`, `Quarantined`, `Retired`) and `generation: u32` (starting at `1`). When an extent is freed, `generation` increments; if `generation == u32::MAX`, the slot transitions permanently to `ExtentSlotState::Retired` so generation wrap can never revalidate an old handle.
- **No RAII implicit free:** Dropping a `FrameExtentHandle` never implicitly frees physical frames (`MEM-007`).

---

## 5. Allocation, Accounting, Reclamation, and Quarantine

- **Accounting Invariant:** `free_frames + allocated_frames + quarantined_frames == total_admitted_frames` is checked after every mutation.
- **Supported in WP-04:**
  - `allocate_frames(count, align_frames)` (contiguous, power-of-two frame alignment, fallible).
  - `mark_published(&handle)` (marks extent as exposed to an external consumer).
  - `rollback_unpublished(handle)` (returns frames to `free_extents` **only** if `published == false && pin_count == 0`).
  - `pin(&handle)` / `unpin(&handle)` (explicit pin-count tracking).
  - `reclaim_or_quarantine(handle, ReclamationEvidence)`: proof fields (`unmapped`, `tlb_invalidated`, `pins_released`, `dma_quiescent`) are private so ordinary callers cannot fabricate complete evidence (`ReclamationEvidence::uncertain()` is the sole public non-test constructor; `proven_complete_for_tests()` is `#[cfg(test)]`-only). Only when all four proofs hold and `pins == 0` does the extent transition to `Free` and coalesce; otherwise it transitions to `ExtentSlotState::Quarantined` (`MEM-008`).
  - `quarantine(handle)`: explicit administrative quarantine.
- **Deferred to WP-05+:** Actual VMM page-table unmapping, `invlpg`/CR3 TLB invalidation, and DMA/IOMMU quiescence drivers that will supply crate-internal trusted `ReclamationEvidence` in production.

---

## 6. Initialization Order & Exclusive Access

- `InitState` extends monotonically past `InterruptsActive (7)` with `PmmReady (8)`.
- `KERNEL_PMM` (`PmmSlot`) initializes in ordinary Kernel context (`IF=0` after WP-03 timer check) directly in-place into Kernel-owned static storage (`49,208` bytes) from `published_contract()`, emitting bounded `[INFO] PmmReady` diagnostics.
- `PmmSlot::with_allocator` enforces exclusive mutable access via `PMM_READY -> PMM_BUSY -> PMM_READY` atomic CAS (returning `Err(PmmError::ReentrantOrBusy)` without spinning on reentrant/concurrent calls) and restores local `IF` on freestanding `x86_64` (`target_os = "none"`) via `Drop` guard.
- Hard IRQ paths never allocate from PMM (`MEM-009`).

---

## 7. AC-03 & AC-06 Invariant Mapping

| Invariant | Satisfaction |
|---|---|
| **MEM-001** | `FrameExtentHandle` and `PmmAllocator` track allocation/accounting separately from VMM mappings and resource ownership. |
| **MEM-007** | `rollback_unpublished` rejects published/pinned extents; `reclaim_or_quarantine` requires full `ReclamationEvidence` before returning frames to `Free`. |
| **MEM-008** | Incomplete/uncertain `ReclamationEvidence` transitions extents to `SlotState::Quarantined` (never `Free`). |
| **MEM-009** | `ferrum_irq_dispatch` and `_nmi_entry` perform zero PMM calls. |
| **BOOT-001..003** | Consumes only normalized `BootContract`; respects all reservation overlays and does not prematurely reclaim `BootloaderReclaimable`. |
