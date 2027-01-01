// SPDX-License-Identifier: GPL-2.0-or-later

//! Comprehensive host unit, boundary, fault-injection, authorization, lifecycle,
//! and isolation tests for WP-15 Ferrum Native Console (`FNC-V-01`–`FNC-V-09`).

extern crate std;
use core::cell::Cell;
use std::boxed::Box;
use std::collections::{BTreeMap, VecDeque};
use std::sync::Mutex;
use std::vec;
use std::vec::Vec;

use ferrum_abi::as_bytes;
use ferrum_abi::console::{
    BACKEND_ID_GOP, BACKEND_ID_SERIAL, BACKEND_STATE_DEGRADED, BACKEND_STATE_FAILED,
    BACKEND_STATE_UNAVAILABLE, CONSOLE_DETAIL_CROSS_DOMAIN, CONSOLE_DETAIL_TEST_GATED,
    CONSOLE_OP_CONTROL, CONSOLE_OP_POWER, CONSOLE_OP_QUERY, CONSOLE_OP_READ, CONSOLE_OP_SELF_TEST,
    CONSOLE_OP_SYS_INSPECT, CONSOLE_OP_WRITE, CONSOLE_PROTO_VERSION_1, CONSOLE_REQ_FLAG_ASYNC_PREF,
    CONSOLE_REQ_FLAG_NONE, CONSOLE_RESP_FLAG_PARTIAL, CTRL_CAP_RECOVER, CTRL_CAP_VIEW,
    CTRL_OP_CLEAR, CTRL_OP_QUERY_RESULT, CTRL_OP_RECOVER, CTRL_OP_REDRAW, CTRL_STATE_COMPLETED,
    CTRL_STATE_QUEUED, ConsoleControlPayload, ConsoleControlReq, ConsoleQueryPayload,
    ConsoleWriteOutcomePayload, FANOUT_ALL_ACCEPTED, FANOUT_NONE_ACCEPTED, FANOUT_PARTIAL,
    INSPECT_ABOUT, POWER_OP_POWEROFF, POWER_OP_RESTART, READ_STATUS_DATA, READ_STATUS_NO_DATA,
    READ_STATUS_UNAVAILABLE, SELF_TEST_CONSOLE_ISOLATION, SELF_TEST_LIST, SHELL_RESULT_DENIED,
    SHELL_RESULT_FAILED, SHELL_RESULT_INVALID_INPUT, SHELL_RESULT_SUCCESS,
    SHELL_RESULT_UNAVAILABLE, SysAboutSnap, SysClockSnap, SysCpuSnap, SysInspectSnap, SysRamSnap,
    SysTasksSnap, SysThreadsSnap, TARGET_ALL, TARGET_GOP, TARGET_NONE, TARGET_SERIAL,
    WRITE_OUTCOME_ACCEPTED, WRITE_OUTCOME_FAILED, WRITE_OUTCOME_QUEUE_FULL,
    WRITE_OUTCOME_UNAVAILABLE, WRITE_REASON_ALL_UNAVAILABLE, WRITE_REASON_NO_TARGET,
    decode_console_response_for_request, encode_console_request,
};
use ferrum_abi::from_bytes;
use ferrum_abi::syscall::MAX_ABI_INLINE_PAYLOAD;

use crate::boot::{
    BootContract, BootFeatures, BootModuleList, BootloaderInfo, BoundedBytes, BoundedDiagnostics,
    CapacityKind, ConsumerId, ContractVersion, FramebufferInfo, KernelImageInfo, MemoryClass,
    OwnerClass, OwnershipInventory, OwnershipRecord, PhysAddrWidth, PhysRange, RawMemoryRegion,
    ReservationKind, ReservationOverlay, ResourceKind as BootResourceKind, normalize_memory_map,
};
use crate::cap::{
    CapScope, RIGHT_CONTROL, RIGHT_QUERY, RIGHT_READ, RIGHT_USE, RIGHT_WRITE, ResourceIdentity,
    ResourceRights, RevocationAuthority, TransferCoordinator,
};
use crate::diag::buffer::{DIAG_BUFFER, EVENT_STAGE, LEVEL_INFO, NMI_EMERGENCY};
use crate::diag::serial::{COM1_PORT, SerialPortIo};
use crate::domain::{DomainKind, DomainManager};
use crate::ipc::{EndpointAuth, IpcManager, IpcMessage};
use crate::pmm::PmmAllocator;
use crate::proc::ProcessManager;
use crate::sched::Scheduler;
use crate::sync::{enter_hard_irq, enter_nmi};
use crate::syscall::{
    ABI_OK, DomainRecvRecoveryTable, ERR_USER_COPY_FAULT, IPC_RECV_FLAG_RETRY_PENDING,
    SYS_IPC_RECV, SyscallCaller, SyscallManagers, UserCompletionTable, dispatch_syscall,
    pack_cap_token, pack_handle_token,
};
use crate::thread::{KernelStackDescriptor, ThreadAddressSpace, ThreadManager, ThreadPriority};
use crate::vmm::{
    HardwareTlb, KERNEL_MMIO_FB_VA, KERNEL_MMIO_LAPIC_VA, KernelLayoutInfo, PTE_CACHE_DISABLE,
    PTE_NO_EXECUTE, PTE_PRESENT, PTE_USER, PTE_WRITE_THROUGH, PageTable, PageTableEntry,
    PhysPageAccessor, PlatformMmioRegion, VirtRange, VmmError, VmmManager,
};

use super::gop::{
    BackendLifecycle, FramebufferLifetime, FramebufferLifetimeState, FramebufferValidationError,
    GOP_RENDER_BUDGET_CHARS_PER_STEP, GOP_TX_QUEUE_CAP, validate_and_reconcile_framebuffer,
    validate_framebuffer_descriptor,
};
use super::renderer::{GopTextRenderer, PixelFormat, TextColor, encode_rgb_pixel};
use super::serial::{SERIAL_RX_RING_CAP, SERIAL_TX_BUDGET_BYTES_PER_STEP, SERIAL_TX_QUEUE_CAP};
use super::service::{
    SystemInspectProvider, console_resource_identity, dispatch_console_request,
    power_resource_identity, self_test_resource_identity, sys_diag_resource_identity,
};
use super::{ConsoleCore, ConsoleError, FramebufferSurface};

struct MockSerial {
    present: bool,
    loopback_ok: bool,
    tx_stuck: bool,
    loopback_on: Cell<bool>,
    rx_fifo: Mutex<VecDeque<u8>>,
    tx_out: Mutex<Vec<u8>>,
}

impl MockSerial {
    fn new(present: bool, loopback_ok: bool, tx_stuck: bool) -> Self {
        Self {
            present,
            loopback_ok,
            tx_stuck,
            loopback_on: Cell::new(false),
            rx_fifo: Mutex::new(VecDeque::new()),
            tx_out: Mutex::new(Vec::new()),
        }
    }
}

impl SerialPortIo for MockSerial {
    fn read_u8(&self, port: u16) -> u8 {
        if !self.present {
            return 0xFF;
        }
        match port - COM1_PORT {
            0 => self.rx_fifo.lock().unwrap().pop_front().unwrap_or(0),
            5 => {
                let tx_empty = if self.tx_stuck { 0x00 } else { 0x20 };
                let rx_ready = if self.rx_fifo.lock().unwrap().is_empty() {
                    0x00
                } else {
                    0x01
                };
                tx_empty | rx_ready
            }
            _ => 0,
        }
    }

    fn write_u8(&self, port: u16, val: u8) {
        if !self.present {
            return;
        }
        match port - COM1_PORT {
            0 => {
                if self.loopback_on.get() {
                    if self.loopback_ok {
                        self.rx_fifo.lock().unwrap().push_back(val);
                    }
                } else {
                    self.tx_out.lock().unwrap().push(val);
                }
            }
            2 => {
                if (val & 0x02) != 0 {
                    self.rx_fifo.lock().unwrap().clear();
                }
            }
            4 => self.loopback_on.set((val & 0x10) != 0),
            _ => {}
        }
    }
}

struct MockFbSurface {
    bytes: Vec<u8>,
    accessible: bool,
    fail_writes: bool,
    writes: usize,
}

impl MockFbSurface {
    fn new(size: usize) -> Self {
        Self {
            bytes: vec![0u8; size],
            accessible: true,
            fail_writes: false,
            writes: 0,
        }
    }

    fn empty_uninit() -> Self {
        Self {
            bytes: Vec::new(),
            accessible: false,
            fail_writes: false,
            writes: 0,
        }
    }
}

impl FramebufferSurface for MockFbSurface {
    fn total_bytes(&self) -> usize {
        self.bytes.len()
    }

    fn is_accessible(&self) -> bool {
        self.accessible
    }

    fn write_pixel_bytes(
        &mut self,
        byte_offset: usize,
        pixel: u32,
        bpp_bytes: u8,
    ) -> Result<(), ConsoleError> {
        if !self.accessible {
            return Err(ConsoleError::SurfaceInvalidated);
        }
        if self.fail_writes {
            return Err(ConsoleError::BackendFailed);
        }
        let end = byte_offset
            .checked_add(bpp_bytes as usize)
            .ok_or(ConsoleError::ArithmeticOverflow)?;
        if end > self.bytes.len() {
            return Err(ConsoleError::OutOfBounds);
        }
        let b = pixel.to_le_bytes();
        self.bytes[byte_offset..end].copy_from_slice(&b[..bpp_bytes as usize]);
        self.writes += 1;
        Ok(())
    }
}

struct MockPhysMem {
    pages: BTreeMap<u64, Box<PageTable>>,
}

impl MockPhysMem {
    fn new() -> Self {
        Self {
            pages: BTreeMap::new(),
        }
    }
}

impl PhysPageAccessor for MockPhysMem {
    unsafe fn page_ref(&self, phys_addr: u64) -> Result<&PageTable, VmmError> {
        self.pages
            .get(&phys_addr)
            .map(|b| b.as_ref())
            .ok_or(VmmError::HardwareAccessFailed)
    }

    unsafe fn page_mut(&mut self, phys_addr: u64) -> Result<&mut PageTable, VmmError> {
        Ok(self
            .pages
            .entry(phys_addr)
            .or_insert_with(|| {
                Box::new(PageTable {
                    entries: [PageTableEntry::EMPTY; 512],
                })
            })
            .as_mut())
    }
}

struct MockTlb {
    cr3: Cell<u64>,
}

impl HardwareTlb for MockTlb {
    fn read_cr3(&self) -> u64 {
        self.cr3.get()
    }
    fn write_cr3(&self, phys_root: u64) {
        self.cr3.set(phys_root);
    }
    fn invlpg(&self, _vaddr: u64) {}
}

struct DummyInspector;
impl SystemInspectProvider for DummyInspector {
    fn about_snap(&self, test_mode: bool) -> SysAboutSnap {
        SysAboutSnap {
            abi_version: 1,
            boot_contract_major: 1,
            boot_contract_minor: 0,
            phys_addr_bits: 40,
            test_mode: u8::from(test_mode),
            framebuffer_present: 1,
            irq_controller: 1,
            boot_features: 0,
            bootloader_name_len: 0,
            bootloader_ver_len: 0,
            reserved: [0; 6],
            bootloader_name: [0; 16],
            bootloader_ver: [0; 8],
        }
    }
    fn inspect_snap(&self) -> SysInspectSnap {
        SysInspectSnap {
            init_stage: 6,
            irq_controller: 1,
            diag_ordinary_len: 0,
            diag_overflowed: 0,
            diag_fatal_present: 0,
            nmi_recorded: 0,
            fb_validated: 1,
            active_channels: 0,
            reserved: 0,
            total_admitted_frames: 100,
            free_frames: 90,
            uptime_ns: 1,
        }
    }
    fn cpu_snap(&self) -> SysCpuSnap {
        SysCpuSnap {
            fpu_ready: 1,
            save_mode: 1,
            dispatch_tier: 1,
            needs_amd_clear: 0,
            has_avx_ready: 0,
            has_avx2_ready: 0,
            nx_enabled: 1,
            wp_enabled: 1,
            xsave_area_size: 512,
            phys_addr_bits: 40,
            enabled_xcr0: 0,
            tsc_hz: 0,
            invariant_tsc: 0,
            reserved: [0; 7],
        }
    }
    fn ram_snap(&self) -> SysRamSnap {
        SysRamSnap {
            total_admitted_frames: 100,
            free_frames: 90,
            allocated_frames: 10,
            quarantined_frames: 0,
            free_extent_count: 1,
            active_extent_count: 1,
            kernel_pt_frames: 4,
            active_address_spaces: 0,
            fb_reserved_pages: 2,
            fb_bytes: 64 * 32 * 4,
        }
    }
    fn threads_snap(&self) -> SysThreadsSnap {
        SysThreadsSnap {
            ready: 0,
            running: 0,
            blocked: 0,
            exited: 0,
            sched_active: 1,
            reserved: 0,
            context_switches: 0,
            timer_preemptions: 0,
            idle_entries: 0,
        }
    }
    fn tasks_snap(&self) -> SysTasksSnap {
        SysTasksSnap {
            proc_ready: 0,
            proc_exiting: 0,
            proc_exited: 0,
            proc_quarantined: 0,
            dom_active_user: 0,
            dom_active_kernel: 0,
            dom_closing: 0,
            dom_quarantined: 0,
            active_channels: 0,
            reserved: 0,
        }
    }
    fn clock_snap(&self) -> SysClockSnap {
        SysClockSnap {
            uptime_ns: 10,
            ticks: 1,
            ns_per_tick: 10,
            irq_controller: 1,
            invariant_tsc: 0,
            reserved: 0,
        }
    }
    fn check_pmm_fb_exclusion(&self) -> (bool, u64, u64) {
        (true, 2, 0x2000)
    }
    fn check_clock_monotonic(&self) -> (bool, u64, u64) {
        (true, 10, 20)
    }
    fn check_fpu_ready(&self) -> (bool, u64, u64) {
        (true, 1, 512)
    }
}

fn valid_fb(
    base: u64,
    w: u64,
    h: u64,
    pitch: u64,
    bpp: u16,
    width: PhysAddrWidth,
) -> FramebufferInfo {
    let bytes = h.checked_mul(pitch).unwrap();
    let (rs, rsh, gs, gsh, bs, bsh) = if bpp == 16 {
        (5, 11, 6, 5, 5, 0)
    } else {
        (8, 16, 8, 8, 8, 0)
    };
    FramebufferInfo {
        phys_range: PhysRange::from_base_len(base, bytes, width).unwrap(),
        width: w,
        height: h,
        pitch,
        bpp,
        memory_model: 1,
        red_mask_size: rs,
        red_mask_shift: rsh,
        green_mask_size: gs,
        green_mask_shift: gsh,
        blue_mask_size: bs,
        blue_mask_shift: bsh,
    }
}

fn build_contract_with_fb(fb: Option<FramebufferInfo>, overlap_usable: bool) -> BootContract {
    let width = PhysAddrWidth::new(40).unwrap();
    let k_range = PhysRange::from_base_len(0x20_0000, 0x1_0000, width).unwrap();
    let ram = PhysRange::from_base_len(0x100_0000, 0x80_0000, width).unwrap();
    let mut raw = vec![RawMemoryRegion {
        range: ram,
        class: MemoryClass::Usable,
    }];
    let mut overlays = vec![ReservationOverlay {
        range: k_range,
        kind: ReservationKind::KernelImage,
    }];
    if let Some(f) = fb {
        let env_start = f.phys_range.start() & !0xFFF;
        let env_end = (f.phys_range.end() + 0xFFF) & !0xFFF;
        let env = PhysRange::new(env_start, env_end, width).unwrap();
        if overlap_usable {
            raw.push(RawMemoryRegion {
                range: env,
                class: MemoryClass::Usable,
            });
        } else {
            raw.push(RawMemoryRegion {
                range: env,
                class: MemoryClass::Device,
            });
        }
        overlays.push(ReservationOverlay {
            range: env,
            kind: ReservationKind::FramebufferMmio,
        });
    }
    let mut diag = BoundedDiagnostics::new();
    let map = normalize_memory_map(&raw, &overlays, width, &mut diag).unwrap();
    let mut ownership = OwnershipInventory::new();
    ownership
        .push(
            OwnershipRecord::new(
                BootResourceKind::KernelImage,
                Some(k_range),
                OwnerClass::KernelPermanent,
                ConsumerId::KernelInit as u32,
                false,
            )
            .unwrap(),
        )
        .unwrap();
    BootContract {
        version: ContractVersion::CURRENT,
        phys_addr_width: width,
        features: if fb.is_some() {
            BootFeatures::FRAMEBUFFER.union(BootFeatures::HHDM)
        } else {
            BootFeatures::HHDM
        },
        bootloader: BootloaderInfo {
            name: BoundedBytes::try_from_slice(b"fixture-boot", CapacityKind::BootloaderName)
                .unwrap(),
            version: BoundedBytes::try_from_slice(b"1.0", CapacityKind::BootloaderVersion).unwrap(),
            protocol_revision: 1,
        },
        hhdm_offset: Some(0xFFFF_8000_0000_0000),
        kernel_image: KernelImageInfo {
            phys_range: k_range,
            virtual_base: 0xFFFF_FFFF_8000_0000,
        },
        memory_map: map,
        modules: BootModuleList::new(),
        framebuffer: fb,
        firmware: None,
        cmdline: None,
        ownership,
        diagnostics: diag,
    }
}

#[test]
fn fnc_v01_descriptor_validation_and_checked_arithmetic() {
    let w = PhysAddrWidth::new(40).unwrap();

    // Valid 32bpp, 24bpp, 16bpp modes (including padded pitch).
    assert!(
        validate_framebuffer_descriptor(&valid_fb(0x0200_0000, 64, 32, 64 * 4, 32, w), w).is_ok()
    );
    assert!(
        validate_framebuffer_descriptor(&valid_fb(0x0200_0000, 64, 32, 64 * 3 + 8, 24, w), w)
            .is_ok()
    );
    assert!(
        validate_framebuffer_descriptor(&valid_fb(0x0200_0000, 64, 32, 64 * 2, 16, w), w).is_ok()
    );

    // Null base and misaligned base.
    let mut null_fb = valid_fb(0x0200_0000, 64, 32, 256, 32, w);
    null_fb.phys_range = PhysRange::from_base_len(0, 32 * 256, w).unwrap();
    assert_eq!(
        validate_framebuffer_descriptor(&null_fb, w),
        Err(FramebufferValidationError::NullBase)
    );
    let mut mis_fb = valid_fb(0x0200_0000, 64, 32, 256, 32, w);
    mis_fb.phys_range = PhysRange::from_base_len(0x0200_0004, 32 * 256, w).unwrap();
    assert_eq!(
        validate_framebuffer_descriptor(&mis_fb, w),
        Err(FramebufferValidationError::MisalignedBase)
    );

    // Zero/oversized dimensions, unsupported model/bpp, invalid & overlapping masks.
    let mut zero_dim = valid_fb(0x0200_0000, 64, 32, 256, 32, w);
    zero_dim.width = 0;
    assert_eq!(
        validate_framebuffer_descriptor(&zero_dim, w),
        Err(FramebufferValidationError::ZeroDimension)
    );
    let mut bad_dim = valid_fb(0x0200_0000, 64, 32, 256, 32, w);
    bad_dim.width = 4;
    assert_eq!(
        validate_framebuffer_descriptor(&bad_dim, w),
        Err(FramebufferValidationError::DimensionOutOfBounds)
    );
    let mut bad_model = valid_fb(0x0200_0000, 64, 32, 256, 32, w);
    bad_model.memory_model = 0;
    assert_eq!(
        validate_framebuffer_descriptor(&bad_model, w),
        Err(FramebufferValidationError::UnsupportedMemoryModel)
    );
    let mut bad_bpp = valid_fb(0x0200_0000, 64, 32, 256, 32, w);
    bad_bpp.bpp = 8;
    assert_eq!(
        validate_framebuffer_descriptor(&bad_bpp, w),
        Err(FramebufferValidationError::UnsupportedBpp)
    );
    let mut ov_mask = valid_fb(0x0200_0000, 64, 32, 256, 32, w);
    ov_mask.green_mask_shift = 15;
    assert_eq!(
        validate_framebuffer_descriptor(&ov_mask, w),
        Err(FramebufferValidationError::OverlappingColorMasks)
    );
    let mut oob_mask = valid_fb(0x0200_0000, 64, 32, 256, 32, w);
    oob_mask.red_mask_shift = 28;
    assert_eq!(
        validate_framebuffer_descriptor(&oob_mask, w),
        Err(FramebufferValidationError::InvalidColorMask)
    );

    // Undersized pitch & height*pitch arithmetic overflow.
    let mut small_pitch = valid_fb(0x0200_0000, 64, 32, 256, 32, w);
    small_pitch.pitch = 64 * 4 - 4;
    assert_eq!(
        validate_framebuffer_descriptor(&small_pitch, w),
        Err(FramebufferValidationError::UndersizedPitch)
    );
    let mut ovf_mul = valid_fb(0x0200_0000, 64, 32, 256, 32, w);
    ovf_mul.height = 100;
    ovf_mul.pitch = u64::MAX / 2;
    assert_eq!(
        validate_framebuffer_descriptor(&ovf_mul, w),
        Err(FramebufferValidationError::ArithmeticOverflow)
    );
    let mut range_small = valid_fb(0x0200_0000, 64, 32, 256, 32, w);
    range_small.phys_range = PhysRange::from_base_len(0x0200_0000, 32 * 256 - 1, w).unwrap();
    assert_eq!(
        validate_framebuffer_descriptor(&range_small, w),
        Err(FramebufferValidationError::RangeTooSmall)
    );
}

#[test]
fn fnc_v02_memmap_precedence_and_pmm_exclusion_under_pressure() {
    let w = PhysAddrWidth::new(40).unwrap();
    // Even if nominal Usable RAM overlaps the framebuffer, Device overlay wins and
    // PMM must NEVER allocate any frame inside the framebuffer envelope.
    let fb = valid_fb(0x0120_0000, 800, 600, 800 * 4, 32, w);
    let contract = build_contract_with_fb(Some(fb), true);
    let val = validate_and_reconcile_framebuffer(&contract).unwrap();
    assert!(val.mapped_phys_end > val.phys_base + val.total_bytes); // Trailing partial page rounded up.

    let mut pmm = PmmAllocator::uninit();
    pmm.init_from_boot_contract(&contract).unwrap();
    assert!(pmm.range_is_excluded_from_free(val.mapped_phys_start, val.mapped_phys_end));

    // Exhaustive PMM allocation pressure must never return a frame overlapping FB.
    let mut held = Vec::new();
    while let Ok(ext) = pmm.allocate_frames(1, 1) {
        let s = ext.range().start();
        let e = ext.range().end();
        assert!(
            !(s < val.mapped_phys_end && val.mapped_phys_start < e),
            "PMM allocated frame overlapping framebuffer!"
        );
        held.push(ext);
    }
    assert!(!held.is_empty());

    // Overlap with Kernel image must be rejected.
    let k_fb = valid_fb(0x20_0000, 64, 32, 256, 32, w);
    let bad_c = build_contract_with_fb(Some(k_fb), false);
    assert_eq!(
        validate_and_reconcile_framebuffer(&bad_c),
        Err(FramebufferValidationError::KernelImageOverlap)
    );

    // Uncovered framebuffer (missing Device/Reserved region) must be rejected.
    let mut uncovered = build_contract_with_fb(None, false);
    uncovered.framebuffer = Some(valid_fb(0x0900_0000, 64, 32, 256, 32, w));
    assert_eq!(
        validate_and_reconcile_framebuffer(&uncovered),
        Err(FramebufferValidationError::UncoveredByDeviceOrReserved)
    );
}

#[test]
fn fnc_v03_vmm_uc_attributes_alias_rejection_and_lifetime() {
    let w = PhysAddrWidth::new(40).unwrap();
    let fb = valid_fb(0x0200_0000, 64, 32, 64 * 4, 32, w);
    let contract = build_contract_with_fb(Some(fb), false);
    let val = validate_and_reconcile_framebuffer(&contract).unwrap();

    let mut pmm = PmmAllocator::uninit();
    pmm.init_from_boot_contract(&contract).unwrap();
    let mut mem = MockPhysMem::new();
    let tlb = MockTlb { cr3: Cell::new(0) };
    let mut vmm = VmmManager::uninit();
    let layout = KernelLayoutInfo {
        text: VirtRange::from_base_pages(0xFFFF_FFFF_8000_0000, 1).unwrap(),
        rodata: VirtRange::from_base_pages(0xFFFF_FFFF_8000_1000, 1).unwrap(),
        data: VirtRange::from_base_pages(0xFFFF_FFFF_8000_2000, 1).unwrap(),
        kernel_phys_base: contract.kernel_image.phys_range.start(),
        kernel_virt_base: contract.kernel_image.virtual_base,
        hhdm_offset: contract.hhdm_offset.unwrap(),
    };
    let fb_mmio = [PlatformMmioRegion {
        virt_base: KERNEL_MMIO_FB_VA,
        phys_base: val.mapped_phys_start,
        page_count: val.mapped_page_count,
    }];
    let stats = vmm
        .init_kernel_space_with_mmio(
            &mut pmm, &mut mem, &tlb, &contract, layout, true, true, &fb_mmio,
        )
        .unwrap();
    let pte = vmm
        .translate_software(&mem, stats.kernel_root_phys, KERNEL_MMIO_FB_VA)
        .unwrap();
    assert_ne!(pte.raw() & PTE_PRESENT, 0);
    assert_ne!(pte.raw() & PTE_WRITE_THROUGH, 0);
    assert_ne!(pte.raw() & PTE_CACHE_DISABLE, 0);
    assert_ne!(pte.raw() & PTE_NO_EXECUTE, 0);
    assert_eq!(pte.raw() & PTE_USER, 0);

    // Reject duplicate physical alias inside static MMIO batch.
    let mut vmm2 = VmmManager::uninit();
    let dup_mmio = [
        PlatformMmioRegion {
            virt_base: KERNEL_MMIO_FB_VA,
            phys_base: val.mapped_phys_start,
            page_count: 1,
        },
        PlatformMmioRegion {
            virt_base: KERNEL_MMIO_LAPIC_VA,
            phys_base: val.mapped_phys_start,
            page_count: 1,
        },
    ];
    assert_eq!(
        vmm2.init_kernel_space_with_mmio(
            &mut pmm, &mut mem, &tlb, &contract, layout, true, true, &dup_mmio
        ),
        Err(VmmError::InvalidRange)
    );

    // Lifetime state machine preserves PMM reservation until both quiesced AND ownership ended.
    let mut lt = FramebufferLifetime::new();
    lt.mark_reserved().unwrap();
    lt.mark_mapped().unwrap();
    lt.activate().unwrap();
    assert!(lt.is_accessible());
    assert!(lt.is_pmm_reserved());
    lt.invalidate();
    assert!(!lt.is_accessible());
    assert!(lt.is_pmm_reserved());
    assert!(lt.mark_quiesced(false).is_err());
    lt.mark_quiesced(true).unwrap();
    assert!(lt.is_pmm_reserved());
    assert!(lt.try_release(false).is_err());
    assert!(lt.is_pmm_reserved());
    lt.try_release(true).unwrap();
    assert!(!lt.is_pmm_reserved());
    assert_eq!(lt.state(), FramebufferLifetimeState::Released);
}

#[test]
fn fnc_v04_renderer_queues_isolation_recovery_and_utf8() {
    let w = PhysAddrWidth::new(40).unwrap();
    let fb = valid_fb(0x0200_0000, 64, 32, 64 * 4, 32, w);
    let val = validate_framebuffer_descriptor(&fb, w).unwrap();

    // Renderer supports multiple pixel formats, wrapping, scrolling, UTF-8 fallback, control chars.
    let fmt16 = PixelFormat {
        bpp: 16,
        bytes_per_pixel: 2,
        red_mask_size: 5,
        red_mask_shift: 11,
        green_mask_size: 6,
        green_mask_shift: 5,
        blue_mask_size: 5,
        blue_mask_shift: 0,
    };
    assert_eq!(encode_rgb_pixel(fmt16, 255, 0, 0), 0xF800);
    let mut r = GopTextRenderer::new();
    let mut surf = MockFbSurface::new(val.total_bytes as usize);
    r.configure(64, 32, 64 * 4, val.pixel_format).unwrap();
    assert_eq!(r.cols(), 8);
    assert_eq!(r.rows(), 2);
    assert_eq!(
        r.write_bytes_bounded(&mut surf, &[0xFF, 0xFE], TextColor::Default, 16),
        Err(ConsoleError::InvalidUtf8)
    );
    r.write_bytes_bounded(
        &mut surf,
        b"A\x1bB\n123456789\n\xC3\xA9",
        TextColor::Info,
        64,
    )
    .unwrap();
    // Invalid C0 control ignored; wrapping and scroll pushed row 0 off.
    assert_eq!(r.cell_char_at(0, 0), Some('9'));
    assert_eq!(r.cell_char_at(0, 1), Some('\u{FFFD}')); // Replacement glyph for non-ASCII valid UTF-8.

    // Core queue saturation, FIFO ordering, backend isolation, and Failed -> Initializing -> Ready.
    let core = ConsoleCore::new(
        MockSerial::new(true, true, false),
        MockSerial::new(true, true, false),
        COM1_PORT,
        MockFbSurface::empty_uninit(),
    );
    assert_eq!(core.init_serial(true), (true, true));
    core.init_gop(val, MockFbSurface::new(val.total_bytes as usize))
        .unwrap();

    // Fill Serial TX queue completely; GOP must stay independent and keep accepting!
    for i in 0..SERIAL_TX_QUEUE_CAP {
        let s: &[u8] = if i == 0 { b"first" } else { b"x" };
        core.with_serial_tx(|tx| tx.enqueue(s)).unwrap().unwrap();
    }
    let out = core
        .write_fanout(TARGET_ALL, b"overflow", TextColor::Default)
        .unwrap();
    assert_eq!(out.aggregate, FANOUT_PARTIAL);
    assert_eq!(out.backend_ids[0], BACKEND_ID_SERIAL);
    assert_eq!(out.backend_outcomes[0], WRITE_OUTCOME_QUEUE_FULL);
    assert_eq!(out.backend_ids[1], BACKEND_ID_GOP);
    assert_eq!(out.backend_outcomes[1], WRITE_OUTCOME_ACCEPTED);
    assert_eq!(core.query_snapshot().unwrap().serial_tx_drops, 1);

    // FIFO preserved: first record still drains first!
    core.with_serial_tx(|tx| tx.step()).unwrap().unwrap();
    let drained = core
        .with_serial_tx(|tx| tx.uart_mut().is_available())
        .unwrap();
    assert!(drained);

    // Fill GOP queue to test GOP-only saturation.
    for _ in 0..(GOP_TX_QUEUE_CAP - 1) {
        core.with_gop(|g| g.enqueue(b"g", TextColor::Default))
            .unwrap()
            .unwrap();
    }
    let out_gop_full = core
        .write_fanout(TARGET_GOP, b"drop", TextColor::Default)
        .unwrap();
    assert_eq!(out_gop_full.aggregate, FANOUT_NONE_ACCEPTED);
    assert_eq!(out_gop_full.backend_outcomes[0], WRITE_OUTCOME_QUEUE_FULL);

    // Failed -> Ready directly MUST be rejected; owner-controlled recovery goes via Initializing.
    core.with_gop(|g| {
        g.surface_mut().fail_writes = true;
        assert!(g.redraw_now().is_err());
        assert_eq!(g.state(), BackendLifecycle::Failed);
        assert_eq!(
            g.transition_state(BackendLifecycle::Ready),
            Err(ConsoleError::InvalidTransition)
        );
        g.surface_mut().fail_writes = false;
        assert!(g.recover_owner_controlled().is_ok());
        assert_eq!(g.state(), BackendLifecycle::Ready);
    })
    .unwrap();

    // Stuck Serial TX degrades then fails without stalling GOP.
    let stuck_core = ConsoleCore::new(
        MockSerial::new(true, false, true),
        MockSerial::new(true, false, true),
        COM1_PORT,
        MockFbSurface::empty_uninit(),
    );
    assert_eq!(stuck_core.init_serial(true), (true, false));
    stuck_core
        .init_gop(val, MockFbSurface::new(val.total_bytes as usize))
        .unwrap();
    stuck_core
        .write_fanout(TARGET_SERIAL, b"t", TextColor::Default)
        .unwrap();
    let _ = stuck_core.with_serial_tx(|s| s.step());
    assert_eq!(
        stuck_core.query_snapshot().unwrap().serial_tx_state,
        BACKEND_STATE_DEGRADED
    );
    let _ = stuck_core.with_serial_tx(|s| s.step());
    let _ = stuck_core.with_serial_tx(|s| s.step());
    assert_eq!(
        stuck_core.query_snapshot().unwrap().serial_tx_state,
        BACKEND_STATE_FAILED
    );
    let gop_still_ok = stuck_core
        .write_fanout(TARGET_GOP, b"alive", TextColor::Default)
        .unwrap();
    assert_eq!(gop_still_ok.aggregate, FANOUT_ALL_ACCEPTED);

    // Serial RX ring saturation never overwrites unread bytes.
    core.with_serial_rx(|rx| {
        rx.push_bytes_no_overwrite(&[b'Z'; SERIAL_RX_RING_CAP]);
        assert_eq!(rx.push_bytes_no_overwrite(b"DROP"), 0);
        assert_eq!(rx.overflow_drops(), 4);
    })
    .unwrap();
}

#[test]
fn fnc_v05_v06_v09_ipc_auth_fanout_async_control_and_input_separation() {
    let w = PhysAddrWidth::new(40).unwrap();
    let fb = valid_fb(0x0200_0000, 64, 32, 64 * 4, 32, w);
    let val = validate_framebuffer_descriptor(&fb, w).unwrap();

    let core = ConsoleCore::new(
        MockSerial::new(true, true, false),
        MockSerial::new(true, true, false),
        COM1_PORT,
        MockFbSurface::empty_uninit(),
    );
    // Initialize TX only (no RX probe -> RX unavailable!).
    assert_eq!(core.init_serial(false), (true, false));
    core.init_gop(val, MockFbSurface::new(val.total_bytes as usize))
        .unwrap();

    let domains = DomainManager::new();
    let revocation = RevocationAuthority::new();
    let dom_a = domains.create_domain(DomainKind::User, None).unwrap();
    let dom_b = domains.create_domain(DomainKind::User, None).unwrap();
    let inspector = DummyInspector;

    let grant = |dom, res: ResourceIdentity, bits, scope| {
        let r = ResourceRights::new(res.kind, bits).unwrap();
        let (h, c) = domains.grant_root(&revocation, dom, res, r, scope).unwrap();
        (pack_handle_token(h), pack_cap_token(c), h, c)
    };
    let (q_h, q_c, _, _) = grant(
        dom_a,
        console_resource_identity(),
        RIGHT_QUERY,
        CapScope::Full,
    );
    let (w_h, w_c, w_htok, w_ctok) = grant(
        dom_a,
        console_resource_identity(),
        RIGHT_WRITE,
        CapScope::Full,
    );
    let (r_h, r_c, _, _) = grant(
        dom_a,
        console_resource_identity(),
        RIGHT_READ,
        CapScope::Full,
    );
    let (cv_h, cv_c, _, _) = grant(
        dom_a,
        console_resource_identity(),
        RIGHT_CONTROL,
        CapScope::Badge(CTRL_CAP_VIEW),
    );
    let (cr_h, cr_c, _, _) = grant(
        dom_a,
        console_resource_identity(),
        RIGHT_CONTROL,
        CapScope::Badge(CTRL_CAP_RECOVER),
    );
    let (sd_h, sd_c, _, _) = grant(
        dom_a,
        sys_diag_resource_identity(),
        RIGHT_QUERY,
        CapScope::Full,
    );
    let (st_h, st_c, _, _) = grant(
        dom_a,
        self_test_resource_identity(),
        RIGHT_USE,
        CapScope::Full,
    );
    let (pw_h, pw_c, _, _) = grant(
        dom_a,
        power_resource_identity(),
        RIGHT_CONTROL,
        CapScope::Full,
    );
    let (b_cv_h, b_cv_c, _, _) = grant(
        dom_b,
        console_resource_identity(),
        RIGHT_CONTROL,
        CapScope::Badge(CTRL_CAP_VIEW),
    );

    let call = |dom, test_mode, op, flags, req_id, h, c, target, payload: &[u8]| {
        let mut req_buf = [0u8; MAX_ABI_INLINE_PAYLOAD];
        let mut resp_buf = [0u8; MAX_ABI_INLINE_PAYLOAD];
        let n = encode_console_request(
            CONSOLE_PROTO_VERSION_1,
            op,
            flags,
            req_id,
            h,
            c,
            target,
            payload,
            &mut req_buf,
        )
        .unwrap();
        let rn = dispatch_console_request(
            &core,
            &domains,
            &revocation,
            &inspector,
            dom,
            test_mode,
            false,
            &req_buf[..n],
            &mut resp_buf,
        );
        let dec = decode_console_response_for_request(&resp_buf[..rn], op, req_id).unwrap();
        let mut p = [0u8; 96];
        p[..dec.payload.len()].copy_from_slice(dec.payload);
        (
            dec.header.result_class,
            dec.header.detail_code,
            dec.header.flags,
            p,
            dec.payload.len(),
        )
    };

    // FNC-V-09: TX works, RX unverified -> interactive_ready == 0, Read -> UNAVAILABLE.
    let (cls, _, _, pq, pl) = call(dom_a, true, CONSOLE_OP_QUERY, 0, 1, q_h, q_c, 0, &[]);
    assert_eq!(cls, SHELL_RESULT_SUCCESS);
    let qsnap: ConsoleQueryPayload = from_bytes(&pq[..pl]).unwrap();
    assert_eq!(qsnap.serial_tx_cap, 1);
    assert_eq!(qsnap.serial_rx_cap, 0);
    assert_eq!(qsnap.interactive_ready, 0);
    assert_eq!(qsnap.serial_rx_state, BACKEND_STATE_UNAVAILABLE);
    let (cls, det, _, _, _) = call(dom_a, true, CONSOLE_OP_READ, 0, 2, r_h, r_c, 0, &[]);
    assert_eq!(
        (cls, det),
        (SHELL_RESULT_UNAVAILABLE, READ_STATUS_UNAVAILABLE)
    );

    // Distinct rights enforced: Query cap cannot Write/Read/Control; Write cap cannot Read.
    assert_eq!(
        call(
            dom_a,
            true,
            CONSOLE_OP_WRITE,
            0,
            3,
            q_h,
            q_c,
            TARGET_ALL,
            b"no"
        )
        .0,
        SHELL_RESULT_DENIED
    );
    assert_eq!(
        call(dom_a, true, CONSOLE_OP_READ, 0, 4, w_h, w_c, 0, &[]).0,
        SHELL_RESULT_DENIED
    );
    assert_eq!(
        call(
            dom_a,
            true,
            CONSOLE_OP_SYS_INSPECT,
            0,
            5,
            q_h,
            q_c,
            0,
            &INSPECT_ABOUT.to_le_bytes()
        )
        .0,
        SHELL_RESULT_DENIED
    );
    assert_eq!(
        call(
            dom_a,
            true,
            CONSOLE_OP_SYS_INSPECT,
            0,
            6,
            sd_h,
            sd_c,
            0,
            &INSPECT_ABOUT.to_le_bytes()
        )
        .0,
        SHELL_RESULT_SUCCESS
    );

    // Self-test gated in production even with valid SelfTest capability.
    let (cls, det, _, _, _) = call(
        dom_a,
        false,
        CONSOLE_OP_SELF_TEST,
        0,
        7,
        st_h,
        st_c,
        0,
        &SELF_TEST_CONSOLE_ISOLATION.to_le_bytes(),
    );
    assert_eq!((cls, det), (SHELL_RESULT_DENIED, CONSOLE_DETAIL_TEST_GATED));
    assert_eq!(
        call(
            dom_a,
            true,
            CONSOLE_OP_SELF_TEST,
            0,
            8,
            st_h,
            st_c,
            0,
            &SELF_TEST_LIST.to_le_bytes(),
        )
        .0,
        SHELL_RESULT_SUCCESS
    );

    // Power without cap -> DENIED; with cap -> honest UNAVAILABLE.
    assert_eq!(
        call(
            dom_a,
            true,
            CONSOLE_OP_POWER,
            0,
            9,
            cv_h,
            cv_c,
            0,
            &POWER_OP_RESTART.to_le_bytes()
        )
        .0,
        SHELL_RESULT_DENIED
    );
    assert_eq!(
        call(
            dom_a,
            true,
            CONSOLE_OP_POWER,
            0,
            10,
            pw_h,
            pw_c,
            0,
            &POWER_OP_POWEROFF.to_le_bytes()
        )
        .0,
        SHELL_RESULT_UNAVAILABLE
    );

    // FNC-V-06: Write fan-out empty target -> UNAVAILABLE/NO_TARGET; all accepted -> SUCCESS;
    // partial -> SUCCESS + PARTIAL flag; all failed -> FAILED.
    let (cls, det, _, pw_out, pwl) = call(
        dom_a,
        true,
        CONSOLE_OP_WRITE,
        0,
        11,
        w_h,
        w_c,
        TARGET_NONE,
        b"hi",
    );
    assert_eq!(
        (cls, det),
        (SHELL_RESULT_UNAVAILABLE, WRITE_REASON_NO_TARGET as u32)
    );
    assert_eq!(
        from_bytes::<ConsoleWriteOutcomePayload>(&pw_out[..pwl])
            .unwrap()
            .aggregate,
        FANOUT_NONE_ACCEPTED
    );

    // Cross-Domain token rejected even if caller presents dom_a's valid handle/cap.
    assert_eq!(
        call(
            dom_b,
            true,
            CONSOLE_OP_WRITE,
            0,
            12,
            w_h,
            w_c,
            TARGET_SERIAL,
            b"spoof"
        )
        .0,
        SHELL_RESULT_DENIED
    );

    // Async queued Control returns Kernel request ID, executes on step, stays queryable
    // after completion (simulating lost initial copy-out), and denies cross-Domain query!
    let ctrl_view_req = ConsoleControlReq {
        control_op: CTRL_OP_CLEAR,
        reserved: 0,
        target_mask: TARGET_GOP,
        kernel_req_id: 0,
    };
    let (cls, _, _, cp, cpl) = call(
        dom_a,
        true,
        CONSOLE_OP_CONTROL,
        CONSOLE_REQ_FLAG_ASYNC_PREF,
        13,
        cv_h,
        cv_c,
        TARGET_GOP,
        as_bytes(&ctrl_view_req),
    );
    assert_eq!(cls, SHELL_RESULT_SUCCESS);
    let c_queued: ConsoleControlPayload = from_bytes(&cp[..cpl]).unwrap();
    assert_eq!(c_queued.control_state, CTRL_STATE_QUEUED);
    assert!(c_queued.kernel_req_id > 0);

    // View cap CANNOT invoke RECOVER; Recover cap CAN!
    let ctrl_rec_req = ConsoleControlReq {
        control_op: CTRL_OP_RECOVER,
        reserved: 0,
        target_mask: TARGET_GOP,
        kernel_req_id: 0,
    };
    assert_eq!(
        call(
            dom_a,
            true,
            CONSOLE_OP_CONTROL,
            CONSOLE_REQ_FLAG_NONE,
            14,
            cv_h,
            cv_c,
            TARGET_GOP,
            as_bytes(&ctrl_rec_req),
        )
        .0,
        SHELL_RESULT_DENIED
    );
    assert_eq!(
        call(
            dom_a,
            true,
            CONSOLE_OP_CONTROL,
            CONSOLE_REQ_FLAG_NONE,
            15,
            cr_h,
            cr_c,
            TARGET_GOP,
            as_bytes(&ctrl_rec_req),
        )
        .0,
        SHELL_RESULT_SUCCESS
    );

    // Complete queued clear op.
    core.step_all_bounded();

    // Cross-Domain query of dom_a's kernel_req_id MUST be DENIED.
    let q_req = ConsoleControlReq {
        control_op: CTRL_OP_QUERY_RESULT,
        reserved: 0,
        target_mask: 0,
        kernel_req_id: c_queued.kernel_req_id,
    };
    let (cls, det, _, _, _) = call(
        dom_b,
        true,
        CONSOLE_OP_CONTROL,
        0,
        16,
        b_cv_h,
        b_cv_c,
        0,
        as_bytes(&q_req),
    );
    assert_eq!(
        (cls, det),
        (SHELL_RESULT_DENIED, CONSOLE_DETAIL_CROSS_DOMAIN)
    );

    // Caller Domain queries committed result twice (recoverable after copy-out loss).
    for id in [17, 18] {
        let (cls, _, _, qr, qrl) = call(
            dom_a,
            true,
            CONSOLE_OP_CONTROL,
            0,
            id,
            cv_h,
            cv_c,
            0,
            as_bytes(&q_req),
        );
        assert_eq!(cls, SHELL_RESULT_SUCCESS);
        let done: ConsoleControlPayload = from_bytes(&qr[..qrl]).unwrap();
        assert_eq!(done.control_state, CTRL_STATE_COMPLETED);
        assert_eq!(done.kernel_req_id, c_queued.kernel_req_id);
    }

    // Revoking Write capability immediately denies further writes while Query still works.
    domains
        .authority(dom_a)
        .unwrap()
        .revoke_handle(&revocation, w_htok, w_ctok)
        .unwrap();
    assert_eq!(
        call(
            dom_a,
            true,
            CONSOLE_OP_WRITE,
            0,
            19,
            w_h,
            w_c,
            TARGET_SERIAL,
            b"revoked"
        )
        .0,
        SHELL_RESULT_DENIED
    );
    assert_eq!(
        call(dom_a, true, CONSOLE_OP_QUERY, 0, 20, q_h, q_c, 0, &[]).0,
        SHELL_RESULT_SUCCESS
    );

    // Partial & all-unavailable / all-failed Write fan-out coverage.
    let (w2_h, w2_c, _, _) = grant(
        dom_a,
        console_resource_identity(),
        RIGHT_WRITE,
        CapScope::Full,
    );
    core.with_gop(|g| g.mark_failed()).unwrap();
    let (cls, _, flags, pf, pfl) = call(
        dom_a,
        true,
        CONSOLE_OP_WRITE,
        0,
        21,
        w2_h,
        w2_c,
        TARGET_ALL,
        b"ok",
    );
    assert_eq!(cls, SHELL_RESULT_SUCCESS);
    assert_eq!(flags, CONSOLE_RESP_FLAG_PARTIAL);
    let p_out: ConsoleWriteOutcomePayload = from_bytes(&pf[..pfl]).unwrap();
    assert_eq!(p_out.aggregate, FANOUT_PARTIAL);
    assert_eq!(p_out.backend_outcomes[0], WRITE_OUTCOME_ACCEPTED);
    assert_eq!(p_out.backend_outcomes[1], WRITE_OUTCOME_FAILED);

    let (cls, _, _, ff, ffl) = call(
        dom_a,
        true,
        CONSOLE_OP_WRITE,
        0,
        22,
        w2_h,
        w2_c,
        TARGET_GOP,
        b"fail",
    );
    assert_eq!(cls, SHELL_RESULT_FAILED);
    assert_eq!(
        from_bytes::<ConsoleWriteOutcomePayload>(&ff[..ffl])
            .unwrap()
            .backend_outcomes[0],
        WRITE_OUTCOME_FAILED
    );

    // All-unavailable -> SHELL_RESULT_UNAVAILABLE + WRITE_REASON_ALL_UNAVAILABLE.
    let unavail_core = ConsoleCore::new(
        MockSerial::new(false, false, false),
        MockSerial::new(false, false, false),
        COM1_PORT,
        MockFbSurface::empty_uninit(),
    );
    let out_u = unavail_core
        .write_fanout(TARGET_ALL, b"u", TextColor::Default)
        .unwrap();
    assert_eq!(out_u.aggregate, FANOUT_NONE_ACCEPTED);
    assert_eq!(out_u.reason_code, WRITE_REASON_ALL_UNAVAILABLE);
    assert_eq!(out_u.backend_outcomes[0], WRITE_OUTCOME_UNAVAILABLE);
    assert_eq!(out_u.backend_outcomes[1], WRITE_OUTCOME_UNAVAILABLE);

    // Verified RX allows non-blocking dequeue returning data then NO_DATA.
    core.with_serial_rx(|rx| {
        assert_eq!(rx.initialize(true), Ok(true));
        rx.push_bytes_no_overwrite(b"ok");
    })
    .unwrap();
    let (cls, det, _, rb, rbl) = call(dom_a, true, CONSOLE_OP_READ, 0, 23, r_h, r_c, 0, &[]);
    assert_eq!(
        (cls, det, &rb[..rbl]),
        (SHELL_RESULT_SUCCESS, READ_STATUS_DATA, b"ok".as_slice())
    );
    let (cls, det, _, _, rbl2) = call(dom_a, true, CONSOLE_OP_READ, 0, 24, r_h, r_c, 0, &[]);
    assert_eq!(
        (cls, det, rbl2),
        (SHELL_RESULT_SUCCESS, READ_STATUS_NO_DATA, 0)
    );

    // Malformed version / length frame fails closed with INVALID_INPUT.
    let mut bad_buf = [0u8; MAX_ABI_INLINE_PAYLOAD];
    let mut resp_buf = [0u8; MAX_ABI_INLINE_PAYLOAD];
    let bn = encode_console_request(99, CONSOLE_OP_QUERY, 0, 25, q_h, q_c, 0, b"", &mut bad_buf)
        .unwrap();
    let rn = dispatch_console_request(
        &core,
        &domains,
        &revocation,
        &inspector,
        dom_a,
        true,
        false,
        &bad_buf[..bn],
        &mut resp_buf,
    );
    let bresp = decode_console_response_for_request(&resp_buf[..rn], CONSOLE_OP_QUERY, 25).unwrap();
    assert_eq!(bresp.header.result_class, SHELL_RESULT_INVALID_INPUT);

    // Suppress unused import warnings on redraw constant check.
    let _ = CTRL_OP_REDRAW;
}

#[test]
fn fnc_v07_irq_nmi_and_panic_independence() {
    let w = PhysAddrWidth::new(40).unwrap();
    let fb = valid_fb(0x0200_0000, 64, 32, 64 * 4, 32, w);
    let val = validate_framebuffer_descriptor(&fb, w).unwrap();

    let core = ConsoleCore::new(
        MockSerial::new(false, false, false),
        MockSerial::new(false, false, false),
        COM1_PORT,
        MockFbSurface::empty_uninit(),
    );
    core.init_gop(val, MockFbSurface::new(val.total_bytes as usize))
        .unwrap();
    let dom = DomainManager::new()
        .create_domain(DomainKind::User, None)
        .unwrap();

    {
        let _irq = enter_hard_irq();
        assert_eq!(
            core.write_fanout(TARGET_ALL, b"irq", TextColor::Default),
            Err(ConsoleError::ForbiddenInIrqOrNmi)
        );
        assert_eq!(
            core.read_nonblocking(&mut [0u8; 8]),
            Err(ConsoleError::ForbiddenInIrqOrNmi)
        );
        assert_eq!(
            core.submit_control(dom, CTRL_OP_CLEAR, TARGET_GOP, 0, false, false),
            Err(ConsoleError::ForbiddenInIrqOrNmi)
        );
        // Hard IRQ cannot even acquire the task-context GOP lock.
        assert_eq!(core.with_gop(|g| g.step()), Err(ConsoleError::Busy));
    }

    // Also verify GopTextRenderer itself rejects Hard IRQ / NMI even without lock layer.
    let mut direct_r = GopTextRenderer::new();
    let mut direct_s = MockFbSurface::new(val.total_bytes as usize);
    direct_r
        .configure(64, 32, 64 * 4, val.pixel_format)
        .unwrap();
    {
        let _irq = enter_hard_irq();
        assert_eq!(
            direct_r.write_bytes_bounded(&mut direct_s, b"irq", TextColor::Default, 8),
            Err(ConsoleError::ForbiddenInIrqOrNmi)
        );
    }
    {
        let _nmi = enter_nmi();
        assert_eq!(
            direct_r.write_bytes_bounded(&mut direct_s, b"nmi", TextColor::Default, 8),
            Err(ConsoleError::ForbiddenInIrqOrNmi)
        );
    }

    {
        let _nmi = enter_nmi();
        assert_eq!(
            core.write_fanout(TARGET_GOP, b"nmi", TextColor::Default),
            Err(ConsoleError::ForbiddenInIrqOrNmi)
        );
        // Lock-free emergency NMI capture & early diag buffer remain independent of Console Core.
        assert!(NMI_EMERGENCY.record_nmi(0xDEAD_BEEF, 0xCAFE_BABE));
        assert!(NMI_EMERGENCY.committed_record().is_some());
    }

    // Even with GOP failed and Serial absent, early DIAG_BUFFER continues working.
    core.with_gop(|g| g.mark_failed()).unwrap();
    let rec = DIAG_BUFFER.record_ordinary(LEVEL_INFO, EVENT_STAGE, b"independent");
    assert!(rec.is_some());
}

unsafe extern "C" fn dummy_tramp() -> ! {
    loop {
        core::hint::spin_loop();
    }
}

fn dummy_fn(_arg: usize) -> i32 {
    0
}

#[test]
fn fnc_v01_negative_descriptor_causes_zero_surface_writes() {
    let w = PhysAddrWidth::new(40).unwrap();
    let mut bad_fb = valid_fb(0x0200_0000, 64, 32, 64 * 4, 32, w);
    bad_fb.pitch = 64 * 4 - 4;
    let contract = build_contract_with_fb(Some(bad_fb), false);

    let mut surf = MockFbSurface::new(64 * 32 * 4);
    let mut backend = super::gop::GopBackend::new(MockFbSurface::empty_uninit());
    let validated = validate_and_reconcile_framebuffer(&contract);
    assert_eq!(validated, Err(FramebufferValidationError::UndersizedPitch));
    if let Ok(v) = validated {
        let _ = backend.initialize(v, MockFbSurface::new(v.total_bytes as usize));
    }
    let mut renderer = GopTextRenderer::new();
    let _ = renderer.write_bytes_bounded(&mut surf, b"never", TextColor::Default, 8);
    assert_eq!(surf.writes, 0);
    assert_eq!(backend.state(), BackendLifecycle::Unavailable);
    assert_eq!(backend.surface_mut().writes, 0);
}

#[test]
fn fnc_v02_uncertain_ownership_overlay_disables_gop_and_stays_excluded() {
    let width = PhysAddrWidth::new(40).unwrap();
    let k_range = PhysRange::from_base_len(0x20_0000, 0x1_0000, width).unwrap();
    let ram = PhysRange::from_base_len(0x100_0000, 0x80_0000, width).unwrap();
    let fb = valid_fb(0x0200_0000, 64, 32, 64 * 4, 32, width);
    let env = PhysRange::new(0x0200_0000, 0x0200_2000, width).unwrap();

    // Raw Unknown entry -> Limine adapter adds UncertainOwnership overlay and normalizes to Reserved.
    let raw = [
        RawMemoryRegion {
            range: ram,
            class: MemoryClass::Usable,
        },
        RawMemoryRegion {
            range: env,
            class: MemoryClass::Unknown,
        },
    ];
    let overlays = [
        ReservationOverlay {
            range: k_range,
            kind: ReservationKind::KernelImage,
        },
        ReservationOverlay {
            range: env,
            kind: ReservationKind::UncertainOwnership,
        },
    ];
    let mut diag = BoundedDiagnostics::new();
    let map = normalize_memory_map(&raw, &overlays, width, &mut diag).unwrap();
    let mut ownership = OwnershipInventory::new();
    ownership
        .push(
            OwnershipRecord::new(
                BootResourceKind::KernelImage,
                Some(k_range),
                OwnerClass::KernelPermanent,
                ConsumerId::KernelInit as u32,
                false,
            )
            .unwrap(),
        )
        .unwrap();
    let contract = BootContract {
        version: ContractVersion::CURRENT,
        phys_addr_width: width,
        features: BootFeatures::FRAMEBUFFER.union(BootFeatures::HHDM),
        bootloader: BootloaderInfo {
            name: BoundedBytes::try_from_slice(b"fixture-boot", CapacityKind::BootloaderName)
                .unwrap(),
            version: BoundedBytes::try_from_slice(b"1.0", CapacityKind::BootloaderVersion).unwrap(),
            protocol_revision: 1,
        },
        hhdm_offset: Some(0xFFFF_8000_0000_0000),
        kernel_image: KernelImageInfo {
            phys_range: k_range,
            virtual_base: 0xFFFF_FFFF_8000_0000,
        },
        memory_map: map,
        modules: BootModuleList::new(),
        framebuffer: Some(fb),
        firmware: None,
        cmdline: None,
        ownership,
        diagnostics: diag,
    };

    assert_eq!(
        validate_and_reconcile_framebuffer(&contract),
        Err(FramebufferValidationError::MemoryMapConflictUnusableOrUnknown)
    );
    let mut pmm = PmmAllocator::uninit();
    pmm.init_from_boot_contract(&contract).unwrap();
    assert!(pmm.range_is_excluded_from_free(env.start(), env.end()));
}

#[test]
fn fnc_v03_gop_surface_invalidation_blocks_writes_and_preserves_reservation() {
    let w = PhysAddrWidth::new(40).unwrap();
    let fb = valid_fb(0x0200_0000, 64, 32, 64 * 4, 32, w);
    let val = validate_framebuffer_descriptor(&fb, w).unwrap();

    let mut lt = FramebufferLifetime::new();
    lt.mark_reserved().unwrap();
    lt.mark_mapped().unwrap();
    lt.activate().unwrap();

    let mut backend = super::gop::GopBackend::new(MockFbSurface::empty_uninit());
    backend
        .initialize(val, MockFbSurface::new(val.total_bytes as usize))
        .unwrap();
    backend.enqueue(b"hi", TextColor::Default).unwrap();

    // Simulate invalidation before draining queue.
    lt.invalidate();
    backend.surface_mut().accessible = false;
    let writes_before = backend.surface_mut().writes;
    assert_eq!(backend.step(), Err(ConsoleError::SurfaceInvalidated));
    assert_eq!(backend.state(), BackendLifecycle::Failed);
    assert_eq!(backend.surface_mut().writes, writes_before);
    assert!(lt.is_pmm_reserved());
    assert!(!lt.is_accessible());

    // Subsequent clear/redraw/step remain blocked without touching surface or releasing PMM.
    assert_eq!(backend.clear_now(), Err(ConsoleError::Unavailable));
    assert_eq!(backend.redraw_now(), Err(ConsoleError::Unavailable));
    assert_eq!(backend.step(), Ok(0));
    assert_eq!(backend.surface_mut().writes, writes_before);
    assert!(lt.is_pmm_reserved());
}

#[test]
fn fnc_v04_single_step_budgets_and_saturating_counters() {
    let w = PhysAddrWidth::new(40).unwrap();
    let fb = valid_fb(0x0200_0000, 64, 32, 64 * 4, 32, w);
    let val = validate_framebuffer_descriptor(&fb, w).unwrap();

    // 1. Serial TX budget: 200-byte record completes across exactly 2 steps (128B + 72B).
    let mut tx = super::serial::SerialTxBackend::new(MockSerial::new(true, true, false), COM1_PORT);
    assert_eq!(tx.initialize(), Ok(true));
    let msg200 = [b'A'; 200];
    tx.enqueue(&msg200).unwrap();
    let s1 = tx.step().unwrap();
    assert_eq!(s1, SERIAL_TX_BUDGET_BYTES_PER_STEP);
    assert_eq!(tx.queued_len(), 1);
    let s2 = tx.step().unwrap();
    assert_eq!(s2, 200 - SERIAL_TX_BUDGET_BYTES_PER_STEP);
    assert_eq!(tx.queued_len(), 0);
    assert!(tx.uart_mut().is_available());

    // 2. GOP budget: two 200-byte records (400 chars) capped at 256 chars in step 1.
    let mut gop = super::gop::GopBackend::new(MockFbSurface::empty_uninit());
    gop.initialize(val, MockFbSurface::new(val.total_bytes as usize))
        .unwrap();
    gop.enqueue(&[b'B'; 200], TextColor::Default).unwrap();
    gop.enqueue(&[b'C'; 200], TextColor::Default).unwrap();
    let c1 = gop.step().unwrap();
    assert_eq!(c1, GOP_RENDER_BUDGET_CHARS_PER_STEP);
    assert_eq!(gop.queued_len(), 1);
    let c2 = gop.step().unwrap();
    assert_eq!(c2, 400 - GOP_RENDER_BUDGET_CHARS_PER_STEP);
    assert_eq!(gop.queued_len(), 0);

    // 3. Saturating u32::MAX counters never wrap around across Serial TX, Serial RX, and GOP.
    tx.set_counters_for_test(u32::MAX, u32::MAX);
    for _ in 0..SERIAL_TX_QUEUE_CAP {
        tx.enqueue(b"q").unwrap();
    }
    assert_eq!(tx.enqueue(b"drop"), Err(ConsoleError::QueueFull));
    assert_eq!(tx.queue_full_drops(), u32::MAX);
    tx.mark_failed();
    assert_eq!(tx.error_count(), u32::MAX);

    let mut rx = super::serial::SerialRxBackend::new(MockSerial::new(true, true, false), COM1_PORT);
    assert_eq!(rx.initialize(true), Ok(true));
    rx.set_counters_for_test(u32::MAX, u32::MAX);
    rx.push_bytes_no_overwrite(&[b'R'; SERIAL_RX_RING_CAP]);
    assert_eq!(rx.push_bytes_no_overwrite(b"x"), 0);
    assert_eq!(rx.overflow_drops(), u32::MAX);
    rx.mark_failed();
    assert_eq!(rx.error_count(), u32::MAX);

    gop.set_counters_for_test(u32::MAX, u32::MAX);
    for _ in 0..GOP_TX_QUEUE_CAP {
        gop.enqueue(b"g", TextColor::Default).unwrap();
    }
    assert_eq!(
        gop.enqueue(b"drop", TextColor::Default),
        Err(ConsoleError::QueueFull)
    );
    assert_eq!(gop.queue_full_drops(), u32::MAX);
    gop.mark_failed();
    assert_eq!(gop.error_count(), u32::MAX);
}

#[test]
fn fnc_v05_bare_handle_and_forged_cap_denied() {
    let core = ConsoleCore::new(
        MockSerial::new(true, true, false),
        MockSerial::new(true, true, false),
        COM1_PORT,
        MockFbSurface::empty_uninit(),
    );
    assert_eq!(core.init_serial(true), (true, true));
    let domains = DomainManager::new();
    let revocation = RevocationAuthority::new();
    let dom = domains.create_domain(DomainKind::User, None).unwrap();
    let inspector = DummyInspector;

    // 1. Bare unprivileged Handle (no attached Capability) must be denied.
    let bare_h = domains
        .authority(dom)
        .unwrap()
        .insert_unprivileged_handle(console_resource_identity())
        .unwrap();
    let mut req_buf = [0u8; MAX_ABI_INLINE_PAYLOAD];
    let mut resp_buf = [0u8; MAX_ABI_INLINE_PAYLOAD];
    let n1 = encode_console_request(
        CONSOLE_PROTO_VERSION_1,
        CONSOLE_OP_QUERY,
        0,
        1,
        pack_handle_token(bare_h),
        0,
        0,
        &[],
        &mut req_buf,
    )
    .unwrap();
    let rn1 = dispatch_console_request(
        &core,
        &domains,
        &revocation,
        &inspector,
        dom,
        true,
        true,
        &req_buf[..n1],
        &mut resp_buf,
    );
    assert_eq!(
        decode_console_response_for_request(&resp_buf[..rn1], CONSOLE_OP_QUERY, 1)
            .unwrap()
            .header
            .result_class,
        SHELL_RESULT_DENIED
    );

    // 2. Forged Cap token (flipped LSB) must be denied.
    let rights = ResourceRights::new(console_resource_identity().kind, RIGHT_QUERY).unwrap();
    let (h, c) = domains
        .grant_root(
            &revocation,
            dom,
            console_resource_identity(),
            rights,
            CapScope::Full,
        )
        .unwrap();
    let forged_c = pack_cap_token(c) ^ 1;
    let n2 = encode_console_request(
        CONSOLE_PROTO_VERSION_1,
        CONSOLE_OP_QUERY,
        0,
        2,
        pack_handle_token(h),
        forged_c,
        0,
        &[],
        &mut req_buf,
    )
    .unwrap();
    let rn2 = dispatch_console_request(
        &core,
        &domains,
        &revocation,
        &inspector,
        dom,
        true,
        true,
        &req_buf[..n2],
        &mut resp_buf,
    );
    assert_eq!(
        decode_console_response_for_request(&resp_buf[..rn2], CONSOLE_OP_QUERY, 2)
            .unwrap()
            .header
            .result_class,
        SHELL_RESULT_DENIED
    );
}

#[test]
fn fnc_v06_ac07_lost_copyout_recovery_preserves_control_result() {
    let w = PhysAddrWidth::new(40).unwrap();
    let fb = valid_fb(0x0200_0000, 64, 32, 64 * 4, 32, w);
    let val = validate_framebuffer_descriptor(&fb, w).unwrap();
    let core = ConsoleCore::new(
        MockSerial::new(true, true, false),
        MockSerial::new(true, true, false),
        COM1_PORT,
        MockFbSurface::empty_uninit(),
    );
    assert_eq!(core.init_serial(true), (true, true));
    core.init_gop(val, MockFbSurface::new(val.total_bytes as usize))
        .unwrap();

    let domains = DomainManager::new();
    let rev = RevocationAuthority::new();
    let coord = TransferCoordinator::new();
    let ipc = IpcManager::new();
    ipc.init().unwrap();
    let completions = UserCompletionTable::new();
    let recv_recovery = DomainRecvRecoveryTable::new();
    let procs = ProcessManager::new();
    let threads = ThreadManager::new();
    let sched = Scheduler::new();
    sched.init().unwrap();
    let inspector = DummyInspector;

    let pid = procs.begin_create(1501).unwrap();
    procs.initialize_process(pid).unwrap();
    let dom_user = domains.create_domain(DomainKind::User, None).unwrap();
    procs.attach_domain(&domains, pid, dom_user).unwrap();
    let t_user = threads
        .allocate_thread(
            &domains,
            dom_user,
            Some(pid.as_process_ref()),
            ThreadPriority::Normal,
        )
        .unwrap();
    let mut stack = vec![0u128; 1024];
    threads
        .initialize_thread(
            t_user,
            KernelStackDescriptor {
                bottom: stack.as_mut_ptr() as usize,
                top: (stack.as_mut_ptr() as usize) + 16384,
                backing: None,
            },
            dummy_tramp,
            dummy_fn,
            0,
            ThreadAddressSpace::KernelOnly,
        )
        .unwrap();
    procs.attach_thread(&threads, pid, t_user).unwrap();
    procs
        .commit_process(&domains, &threads, &sched, pid)
        .unwrap();

    let dom_svc = domains
        .create_domain(DomainKind::KernelWorker, None)
        .unwrap();
    let t_svc = threads
        .allocate_thread(&domains, dom_svc, None, ThreadPriority::Normal)
        .unwrap();
    let pair = ipc
        .create_channel_pair(&domains, &rev, dom_user, dom_svc)
        .unwrap();

    let cv_rights = ResourceRights::new(console_resource_identity().kind, RIGHT_CONTROL).unwrap();
    let (cv_h, cv_c) = domains
        .grant_root(
            &rev,
            dom_user,
            console_resource_identity(),
            cv_rights,
            CapScope::Badge(CTRL_CAP_VIEW),
        )
        .unwrap();

    // Queue an async Control request and run it to completion.
    let creq = ConsoleControlReq {
        control_op: CTRL_OP_CLEAR,
        reserved: 0,
        target_mask: TARGET_GOP,
        kernel_req_id: 0,
    };
    let mut req_buf = [0u8; MAX_ABI_INLINE_PAYLOAD];
    let mut resp_buf = [0u8; MAX_ABI_INLINE_PAYLOAD];
    let rn = encode_console_request(
        CONSOLE_PROTO_VERSION_1,
        CONSOLE_OP_CONTROL,
        CONSOLE_REQ_FLAG_ASYNC_PREF,
        77,
        pack_handle_token(cv_h),
        pack_cap_token(cv_c),
        TARGET_GOP,
        as_bytes(&creq),
        &mut req_buf,
    )
    .unwrap();
    let out_n = dispatch_console_request(
        &core,
        &domains,
        &rev,
        &inspector,
        dom_user,
        true,
        true,
        &req_buf[..rn],
        &mut resp_buf,
    );
    let queued: ConsoleControlPayload = from_bytes(
        decode_console_response_for_request(&resp_buf[..out_n], CONSOLE_OP_CONTROL, 77)
            .unwrap()
            .payload,
    )
    .unwrap();
    assert_eq!(queued.control_state, CTRL_STATE_QUEUED);
    core.step_all_bounded();

    // Send the committed Control response over IPC to the User Domain.
    let lease = domains.lookup_lease(dom_svc, pair.handle_b).unwrap();
    let auth = EndpointAuth {
        domain: dom_svc,
        endpoint: pair.ep_b,
        handle: pair.handle_b,
        cap: pair.cap_b,
        lease: &lease,
    };
    let msg = IpcMessage::from_slice(1, 0, 77, &resp_buf[..out_n]).unwrap();
    let _ = ipc
        .send_async_waking(&domains, &rev, &auth, t_svc, msg, None, &threads, &sched)
        .unwrap();
    let _ = domains.release_lease(&rev, dom_svc, lease);

    // First SYS_IPC_RECV fails during copy-out -> ERR_USER_COPY_FAULT, message preserved!
    let caller = SyscallCaller {
        domain: dom_user,
        thread: t_user,
        process: pid,
        peer_domain: Some(dom_svc),
    };
    let mut no_in = |_addr: u64, _dst: &mut [u8]| Ok(());
    let mut fail_out = |_addr: u64, _src: &[u8]| Err(ERR_USER_COPY_FAULT);
    let mut sink = |_b: &[u8]| {};
    let mut mgrs = SyscallManagers {
        domains: &domains,
        revocation: &rev,
        coord: &coord,
        ipc: &ipc,
        completions: &completions,
        recv_recovery: &recv_recovery,
        procs: &procs,
        threads: &threads,
        sched: &sched,
        wait_queues: &[],
        diag_sink: &mut sink,
    };
    let r_fail = dispatch_syscall(
        SYS_IPC_RECV,
        [
            pack_handle_token(pair.handle_a),
            pack_cap_token(pair.cap_a),
            0x6000,
            0,
            0,
            0,
        ],
        caller,
        &mut mgrs,
        &mut no_in,
        &mut fail_out,
    );
    assert_eq!(r_fail.err, ERR_USER_COPY_FAULT);

    // Retry with IPC_RECV_FLAG_RETRY_PENDING recovers the exact committed Control response.
    let mut rx_raw = [0u8; 192];
    let mut ok_out = |_addr: u64, src: &[u8]| {
        rx_raw[..src.len()].copy_from_slice(src);
        Ok(())
    };
    let r_retry = dispatch_syscall(
        SYS_IPC_RECV,
        [
            pack_handle_token(pair.handle_a),
            pack_cap_token(pair.cap_a),
            0x6000,
            IPC_RECV_FLAG_RETRY_PENDING,
            0,
            0,
        ],
        caller,
        &mut mgrs,
        &mut no_in,
        &mut ok_out,
    );
    assert_eq!(r_retry.err, ABI_OK);
    let recv_res: ferrum_abi::syscall::UserIpcRecvRes = from_bytes(&rx_raw).unwrap();
    let rec_dec = decode_console_response_for_request(
        &recv_res.payload[..recv_res.payload_len as usize],
        CONSOLE_OP_CONTROL,
        77,
    )
    .unwrap();
    let rec_cp: ConsoleControlPayload = from_bytes(rec_dec.payload).unwrap();
    assert_eq!(rec_cp.kernel_req_id, queued.kernel_req_id);
    assert_eq!(rec_cp.control_state, CTRL_STATE_QUEUED);

    // And Kernel ControlRequestTable still serves the completed terminal result by request ID.
    let q_req = ConsoleControlReq {
        control_op: CTRL_OP_QUERY_RESULT,
        reserved: 0,
        target_mask: 0,
        kernel_req_id: queued.kernel_req_id,
    };
    let qn = encode_console_request(
        CONSOLE_PROTO_VERSION_1,
        CONSOLE_OP_CONTROL,
        0,
        78,
        pack_handle_token(cv_h),
        pack_cap_token(cv_c),
        0,
        as_bytes(&q_req),
        &mut req_buf,
    )
    .unwrap();
    let q_out = dispatch_console_request(
        &core,
        &domains,
        &rev,
        &inspector,
        dom_user,
        true,
        true,
        &req_buf[..qn],
        &mut resp_buf,
    );
    let done: ConsoleControlPayload = from_bytes(
        decode_console_response_for_request(&resp_buf[..q_out], CONSOLE_OP_CONTROL, 78)
            .unwrap()
            .payload,
    )
    .unwrap();
    assert_eq!(done.kernel_req_id, queued.kernel_req_id);
    assert_eq!(done.control_state, CTRL_STATE_COMPLETED);
}
