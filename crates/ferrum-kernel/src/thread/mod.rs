// SPDX-License-Identifier: GPL-2.0-or-later

//! Bounded Thread Manager (`WP-08`, `AC-02 §4, §6`).
//!
//! Enforces the explicit Thread lifecycle:
//! `Allocated -> Initialized -> Ready -> Running <-> Blocked -> Exiting -> Exited`
//! with generation-protected [`ThreadId`], explicit Domain/Address-Space binding,
//! validated 16-byte aligned Kernel stacks, separate exit/join/reclamation
//! lifetimes, and zero arbitrary creator-authority inheritance.

use crate::arch::x86_64::context::{
    KernelThreadEntry, SavedKernelContext, init_kernel_thread_stack,
};
use crate::arch::x86_64::fpu::FpuStateHandle;
use crate::domain::{DomainManager, DomainState, ManagedDomainId};
use crate::pmm::FrameExtentHandle;
use crate::sync::{IrqLock, LockRank, SyncError, WaitOutcome, WaitToken};
use crate::vmm::AddressSpacePin;

pub const MAX_THREADS: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThreadId {
    pub(crate) slot_idx: u16,
    pub(crate) generation: u32,
}

impl ThreadId {
    pub const fn slot_idx(self) -> u16 {
        self.slot_idx
    }

    pub const fn generation(self) -> u32 {
        self.generation
    }

    pub const fn from_raw(slot_idx: u16, generation: u32) -> Self {
        Self {
            slot_idx,
            generation,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ThreadSummary {
    pub ready: u32,
    pub running: u32,
    pub blocked: u32,
    pub exited: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcessRef {
    pub slot_idx: u16,
    pub generation: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreadState {
    Empty,
    Allocated,
    Initialized,
    Ready,
    Running,
    Blocked,
    Exiting,
    Exited,
    Retired,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum ThreadPriority {
    High = 0,
    Normal = 1,
    Low = 2,
}

/// Move-only Thread Address Space binding: either Kernel-only or a real
/// VMM execution pin (`AddressSpacePin`) that blocks `AddressSpace::destroy`
/// until the Thread is safely reclaimed.
#[derive(Debug, PartialEq, Eq)]
pub enum ThreadAddressSpace {
    KernelOnly,
    User(AddressSpacePin),
}

/// Returned by `initialize_thread` / `initialize_user_thread` on failure so the
/// caller never loses ownership of `KernelStackDescriptor`, `ThreadAddressSpace`,
/// or `FpuStateHandle`.
#[derive(Debug)]
pub struct ThreadInitError {
    pub error: ThreadError,
    pub stack: KernelStackDescriptor,
    pub address_space: ThreadAddressSpace,
    pub fpu_state: Option<FpuStateHandle>,
}

/// Move-only Kernel stack descriptor. Never reclaimed while the Thread can still execute.
#[derive(Debug)]
pub struct KernelStackDescriptor {
    pub bottom: usize,
    pub top: usize,
    pub backing: Option<FrameExtentHandle>,
}

#[derive(Debug)]
pub struct ReclaimedThreadResources {
    pub stack: Option<KernelStackDescriptor>,
    pub address_space: ThreadAddressSpace,
    pub fpu_state: Option<FpuStateHandle>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WaitBinding {
    pub queue_addr: usize,
    pub token: WaitToken,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreadError {
    InvalidThread,
    StaleThread,
    CapacityExceeded,
    InvalidStateTransition { from: ThreadState, to: ThreadState },
    InvalidStackOrContext,
    MissingOrInvalidFpuState,
    DomainNotActive,
    IncompatibleDomainKind,
    ProcessNotReady,
    AlreadyAttached,
    NotExited,
    AlreadyJoined,
    AlreadyEnqueued,
    Sync(SyncError),
}

impl From<SyncError> for ThreadError {
    fn from(value: SyncError) -> Self {
        Self::Sync(value)
    }
}

pub(crate) struct ThreadSlot {
    pub(crate) state: ThreadState,
    pub(crate) generation: u32,
    pub(crate) process: Option<ProcessRef>,
    pub(crate) domain: ManagedDomainId,
    pub(crate) attached_to_process: bool,
    pub(crate) address_space: ThreadAddressSpace,
    pub(crate) base_priority: ThreadPriority,
    pub(crate) effective_priority: ThreadPriority,
    pub(crate) wait_ticks: u32,
    pub(crate) enqueued: bool,
    pub(crate) wait_binding: Option<WaitBinding>,
    pub(crate) last_wait_outcome: Option<WaitOutcome>,
    pub(crate) exit_code: Option<i32>,
    pub(crate) joined: bool,
    pub(crate) stack: Option<KernelStackDescriptor>,
    pub(crate) fpu_state: Option<FpuStateHandle>,
    pub(crate) ctx: SavedKernelContext,
    pub(crate) ticks_run: u64,
    pub(crate) switches_in: u64,
}

impl ThreadSlot {
    const fn empty() -> Self {
        Self {
            state: ThreadState::Empty,
            generation: 1,
            process: None,
            domain: ManagedDomainId {
                slot_idx: 0,
                generation: 0,
            },
            attached_to_process: false,
            address_space: ThreadAddressSpace::KernelOnly,
            base_priority: ThreadPriority::Normal,
            effective_priority: ThreadPriority::Normal,
            wait_ticks: 0,
            enqueued: false,
            wait_binding: None,
            last_wait_outcome: None,
            exit_code: None,
            joined: false,
            stack: None,
            fpu_state: None,
            ctx: SavedKernelContext::zero(),
            ticks_run: 0,
            switches_in: 0,
        }
    }
}

pub struct ThreadManager {
    slots: IrqLock<[ThreadSlot; MAX_THREADS]>,
}

impl ThreadManager {
    pub const fn new() -> Self {
        Self {
            slots: IrqLock::new(
                LockRank::THREAD,
                [const { ThreadSlot::empty() }; MAX_THREADS],
            ),
        }
    }

    pub(crate) fn with_slots<R>(
        &self,
        f: impl FnOnce(&mut [ThreadSlot; MAX_THREADS]) -> R,
    ) -> Result<R, ThreadError> {
        let mut guard = self.slots.try_lock()?;
        Ok(f(&mut guard))
    }

    pub(crate) fn validate_slot(
        slots: &[ThreadSlot; MAX_THREADS],
        id: ThreadId,
    ) -> Result<usize, ThreadError> {
        let idx = id.slot_idx as usize;
        if idx >= MAX_THREADS {
            return Err(ThreadError::InvalidThread);
        }
        let slot = &slots[idx];
        match slot.state {
            ThreadState::Empty => {
                if slot.generation != id.generation {
                    Err(ThreadError::StaleThread)
                } else {
                    Err(ThreadError::InvalidThread)
                }
            }
            ThreadState::Retired => Err(ThreadError::StaleThread),
            _ if slot.generation != id.generation => Err(ThreadError::StaleThread),
            _ => Ok(idx),
        }
    }

    /// Step 1 of Thread startup: allocates an `Allocated` Thread bound to `domain`
    /// without making it runnable or inheriting creator authority.
    ///
    /// Enforces domain-kind compatibility:
    /// - `process.is_none()` (Kernel worker) requires `DomainKind::KernelWorker`.
    /// - `process == Some(p)` requires `DomainKind::User` owned by `p`.
    pub fn allocate_thread(
        &self,
        domains: &DomainManager,
        domain: ManagedDomainId,
        process: Option<ProcessRef>,
        priority: ThreadPriority,
    ) -> Result<ThreadId, ThreadError> {
        let state = domains
            .domain_state(domain)
            .map_err(|_| ThreadError::DomainNotActive)?;
        if state != DomainState::Active {
            return Err(ThreadError::DomainNotActive);
        }
        let kind = domains
            .domain_kind(domain)
            .map_err(|_| ThreadError::DomainNotActive)?;
        match process {
            None => {
                if kind != crate::domain::DomainKind::KernelWorker {
                    return Err(ThreadError::IncompatibleDomainKind);
                }
            }
            Some(proc_ref) => {
                if kind != crate::domain::DomainKind::User {
                    return Err(ThreadError::IncompatibleDomainKind);
                }
                if domains.owner_process(domain).ok().flatten() != Some(proc_ref) {
                    return Err(ThreadError::IncompatibleDomainKind);
                }
            }
        }
        self.with_slots(|slots| {
            let Some(idx) = slots.iter().position(|s| s.state == ThreadState::Empty) else {
                return Err(ThreadError::CapacityExceeded);
            };
            let generation = slots[idx].generation;
            slots[idx] = ThreadSlot {
                state: ThreadState::Allocated,
                generation,
                process,
                domain,
                attached_to_process: false,
                address_space: ThreadAddressSpace::KernelOnly,
                base_priority: priority,
                effective_priority: priority,
                wait_ticks: 0,
                enqueued: false,
                wait_binding: None,
                last_wait_outcome: None,
                exit_code: None,
                joined: false,
                stack: None,
                fpu_state: None,
                ctx: SavedKernelContext::zero(),
                ticks_run: 0,
                switches_in: 0,
            };
            Ok(ThreadId {
                slot_idx: idx as u16,
                generation,
            })
        })?
    }

    /// Step 2 of Thread startup: validates stack, constructs initial x86_64 frame,
    /// binds `address_space` (`AddressSpacePin` for User threads), and transitions
    /// `Allocated -> Initialized` (still not runnable).
    ///
    /// On failure, returns the unconsumed `KernelStackDescriptor` and `ThreadAddressSpace`
    /// inside [`ThreadInitError`] so no `AddressSpacePin` or stack backing is leaked.
    // Allocation-free `no_std`: `ThreadInitError` preserves move-only handles inline (no `Box`).
    #[allow(clippy::result_large_err)]
    pub fn initialize_thread(
        &self,
        id: ThreadId,
        stack: KernelStackDescriptor,
        trampoline: unsafe extern "C" fn() -> !,
        entry: KernelThreadEntry,
        arg: usize,
        address_space: ThreadAddressSpace,
    ) -> Result<(), ThreadInitError> {
        let Some(ctx) = init_kernel_thread_stack(
            stack.bottom,
            stack.top,
            trampoline,
            entry as usize,
            arg,
            id.slot_idx as usize,
            id.generation as usize,
        ) else {
            return Err(ThreadInitError {
                error: ThreadError::InvalidStackOrContext,
                stack,
                address_space,
                fpu_state: None,
            });
        };

        let mut stack_opt = Some(stack);
        let mut as_opt = Some(address_space);
        let lock_res = self.with_slots(|slots| {
            let idx = Self::validate_slot(slots, id)?;
            if slots[idx].state != ThreadState::Allocated {
                return Err(ThreadError::InvalidStateTransition {
                    from: slots[idx].state,
                    to: ThreadState::Initialized,
                });
            }
            if matches!(as_opt, Some(ThreadAddressSpace::User(_))) && slots[idx].process.is_none() {
                return Err(ThreadError::IncompatibleDomainKind);
            }
            slots[idx].stack = stack_opt.take();
            slots[idx].ctx = ctx;
            slots[idx].address_space = as_opt.take().unwrap_or(ThreadAddressSpace::KernelOnly);
            slots[idx].state = ThreadState::Initialized;
            Ok(())
        });

        match lock_res {
            Ok(Ok(())) => Ok(()),
            Ok(Err(error)) | Err(error) => Err(ThreadInitError {
                error,
                stack: stack_opt.expect("stack preserved on error"),
                address_space: as_opt.expect("address_space preserved on error"),
                fpu_state: None,
            }),
        }
    }

    /// Initializes a User-mode Thread (`Allocated -> Initialized`) with a synthetic
    /// 144-byte `SyscallFrame` placed at the top of its Kernel stack and an owning
    /// [`FpuStateHandle`] (`D1`, `D8`).
    ///
    /// On first dispatch, `trampoline` calls `_user_thread_enter(frame_ptr)` which
    /// enters Ring 3 via `IRETQ`. The frame itself is discarded upon `IRETQ` while
    /// `TSS.rsp0` stays at `stack.top`.
    #[allow(clippy::too_many_arguments, clippy::result_large_err)]
    pub fn initialize_user_thread(
        &self,
        id: ThreadId,
        stack: KernelStackDescriptor,
        trampoline: unsafe extern "C" fn() -> !,
        user_enter: usize,
        frame: crate::syscall::entry::SyscallFrame,
        address_space: ThreadAddressSpace,
        fpu_state: Option<FpuStateHandle>,
    ) -> Result<(), ThreadInitError> {
        let frame_size = core::mem::size_of::<crate::syscall::entry::SyscallFrame>();
        let Some(frame_addr) = stack.top.checked_sub(frame_size) else {
            return Err(ThreadInitError {
                error: ThreadError::InvalidStackOrContext,
                stack,
                address_space,
                fpu_state,
            });
        };
        if !matches!(address_space, ThreadAddressSpace::User(_))
            || stack.bottom == 0
            || stack.top == 0
            || frame_addr <= stack.bottom
            || (frame_addr & 0xF) != 0
            || (stack.bottom & 0xF) != 0
            || (stack.top & 0xF) != 0
            // D1: System V AMD64 requires RSP % 16 == 8 at entry to `extern "C" fn _start`.
            || (frame.user_rsp & 0xF) != 8
        {
            return Err(ThreadInitError {
                error: ThreadError::InvalidStackOrContext,
                stack,
                address_space,
                fpu_state,
            });
        }
        // D8: Normal User Threads MUST own a valid FpuStateHandle matching the active SaveMode.
        let Some(ref fh) = fpu_state else {
            return Err(ThreadInitError {
                error: ThreadError::MissingOrInvalidFpuState,
                stack,
                address_space,
                fpu_state: None,
            });
        };
        #[cfg(all(target_arch = "x86_64", target_os = "none"))]
        let expected_mode = match crate::arch::x86_64::fpu::check_user_admission() {
            Ok(adm) => adm.save_mode,
            Err(_) => {
                return Err(ThreadInitError {
                    error: ThreadError::MissingOrInvalidFpuState,
                    stack,
                    address_space,
                    fpu_state,
                });
            }
        };
        #[cfg(not(all(target_arch = "x86_64", target_os = "none")))]
        let expected_mode = fh.save_mode();
        if fh.validate(expected_mode).is_err() {
            return Err(ThreadInitError {
                error: ThreadError::MissingOrInvalidFpuState,
                stack,
                address_space,
                fpu_state,
            });
        }
        // SAFETY: Caller guarantees `[stack.bottom, stack.top)` is valid writable Kernel stack memory.
        unsafe {
            core::ptr::write(
                frame_addr as *mut crate::syscall::entry::SyscallFrame,
                frame,
            );
        }
        // Place the initial context-switch frame BELOW the synthetic SyscallFrame so
        // `ferrum_context_switch` never overlaps `[frame_addr, stack.top)`.
        let Some(ctx) = init_kernel_thread_stack(
            stack.bottom,
            frame_addr,
            trampoline,
            user_enter,
            frame_addr,
            id.slot_idx as usize,
            id.generation as usize,
        ) else {
            return Err(ThreadInitError {
                error: ThreadError::InvalidStackOrContext,
                stack,
                address_space,
                fpu_state,
            });
        };

        let mut stack_opt = Some(stack);
        let mut as_opt = Some(address_space);
        let mut fpu_opt = fpu_state;
        let lock_res = self.with_slots(|slots| {
            let idx = Self::validate_slot(slots, id)?;
            if slots[idx].state != ThreadState::Allocated {
                return Err(ThreadError::InvalidStateTransition {
                    from: slots[idx].state,
                    to: ThreadState::Initialized,
                });
            }
            if slots[idx].process.is_none() {
                return Err(ThreadError::IncompatibleDomainKind);
            }
            slots[idx].stack = stack_opt.take();
            slots[idx].fpu_state = fpu_opt.take();
            slots[idx].ctx = ctx;
            slots[idx].address_space = as_opt.take().unwrap_or(ThreadAddressSpace::KernelOnly);
            slots[idx].state = ThreadState::Initialized;
            Ok(())
        });

        match lock_res {
            Ok(Ok(())) => Ok(()),
            Ok(Err(error)) | Err(error) => Err(ThreadInitError {
                error,
                stack: stack_opt.expect("stack preserved on error"),
                address_space: as_opt.expect("address_space preserved on error"),
                fpu_state: fpu_opt,
            }),
        }
    }

    /// Returns the Kernel stack top and optional User `CR3` root physical address
    /// for a valid Thread slot (used by Scheduler switch preparation).
    pub fn switch_target_info(&self, id: ThreadId) -> Result<(u64, Option<u64>), ThreadError> {
        self.with_slots(|slots| {
            let idx = Self::validate_slot(slots, id)?;
            let kstack_top = slots[idx].stack.as_ref().map(|s| s.top as u64).unwrap_or(0);
            let cr3 = match &slots[idx].address_space {
                ThreadAddressSpace::User(pin) => Some(pin.root_phys()),
                ThreadAddressSpace::KernelOnly => None,
            };
            Ok((kstack_top, cr3))
        })?
    }

    /// Marks `Initialized -> Ready` after Process/startup commit validation.
    pub fn mark_ready(&self, id: ThreadId) -> Result<(), ThreadError> {
        self.with_slots(|slots| {
            let idx = Self::validate_slot(slots, id)?;
            if slots[idx].state != ThreadState::Initialized {
                return Err(ThreadError::InvalidStateTransition {
                    from: slots[idx].state,
                    to: ThreadState::Ready,
                });
            }
            slots[idx].state = ThreadState::Ready;
            Ok(())
        })?
    }

    pub fn thread_state(&self, id: ThreadId) -> Result<ThreadState, ThreadError> {
        self.with_slots(|slots| {
            let idx = Self::validate_slot(slots, id)?;
            Ok(slots[idx].state)
        })?
    }

    pub fn thread_stats(&self, id: ThreadId) -> Result<(u64, u64), ThreadError> {
        self.with_slots(|slots| {
            let idx = Self::validate_slot(slots, id)?;
            Ok((slots[idx].ticks_run, slots[idx].switches_in))
        })?
    }

    pub fn last_wait_outcome(&self, id: ThreadId) -> Result<Option<WaitOutcome>, ThreadError> {
        self.with_slots(|slots| {
            let idx = Self::validate_slot(slots, id)?;
            Ok(slots[idx].last_wait_outcome)
        })?
    }

    /// Returns `(domain, process, user_cr3)` for a live Thread so syscall dispatch
    /// derives caller identity directly from the currently scheduled Thread.
    pub fn thread_caller_info(
        &self,
        id: ThreadId,
    ) -> Result<(ManagedDomainId, Option<ProcessRef>, Option<u64>), ThreadError> {
        self.with_slots(|slots| {
            let idx = Self::validate_slot(slots, id)?;
            let cr3 = match &slots[idx].address_space {
                ThreadAddressSpace::User(pin) => Some(pin.root_phys()),
                ThreadAddressSpace::KernelOnly => None,
            };
            Ok((slots[idx].domain, slots[idx].process, cr3))
        })?
    }

    /// Extracts the copyable [`crate::vmm::AddressSpaceRef`] from a live User Thread's
    /// owned `AddressSpacePin` under `THREAD (55)` and releases the lock immediately
    /// so the caller can acquire `VMM (10)` in valid rank order (`VMM < THREAD`).
    ///
    /// The Thread retains sole ownership of the move-only `AddressSpacePin`.
    pub fn user_address_space_ref(
        &self,
        id: ThreadId,
    ) -> Result<Option<crate::vmm::AddressSpaceRef>, ThreadError> {
        self.with_slots(|slots| {
            let idx = Self::validate_slot(slots, id)?;
            Ok(match &slots[idx].address_space {
                ThreadAddressSpace::User(pin) => Some(pin.as_ref_descriptor()),
                ThreadAddressSpace::KernelOnly => None,
            })
        })?
    }

    /// Records `Exiting` and `exit_code` without reclaiming stack or external resources.
    pub fn request_exit(&self, id: ThreadId, exit_code: i32) -> Result<(), ThreadError> {
        self.with_slots(|slots| {
            let idx = Self::validate_slot(slots, id)?;
            match slots[idx].state {
                ThreadState::Ready
                | ThreadState::Running
                | ThreadState::Blocked
                | ThreadState::Initialized => {
                    slots[idx].state = ThreadState::Exiting;
                    slots[idx].exit_code = Some(exit_code);
                    Ok(())
                }
                from => Err(ThreadError::InvalidStateTransition {
                    from,
                    to: ThreadState::Exiting,
                }),
            }
        })?
    }

    /// Finalizes `Exiting -> Exited` once the Thread is no longer running on the CPU.
    pub fn finish_exit(&self, id: ThreadId) -> Result<(), ThreadError> {
        self.with_slots(|slots| {
            let idx = Self::validate_slot(slots, id)?;
            if slots[idx].state != ThreadState::Exiting {
                return Err(ThreadError::InvalidStateTransition {
                    from: slots[idx].state,
                    to: ThreadState::Exited,
                });
            }
            slots[idx].state = ThreadState::Exited;
            slots[idx].enqueued = false;
            Ok(())
        })?
    }

    /// Observes the terminal exit code once (`Exited` only), without bypassing
    /// external resource quiescence (`AC-02 §6`).
    pub fn join(&self, id: ThreadId) -> Result<i32, ThreadError> {
        self.with_slots(|slots| {
            let idx = Self::validate_slot(slots, id)?;
            if slots[idx].state != ThreadState::Exited {
                return Err(ThreadError::NotExited);
            }
            if slots[idx].joined {
                return Err(ThreadError::AlreadyJoined);
            }
            slots[idx].joined = true;
            Ok(slots[idx].exit_code.unwrap_or(0))
        })?
    }

    /// Reclaims a terminated (`Exited`) Thread slot and returns its move-only
    /// [`ReclaimedThreadResources`] (`KernelStackDescriptor` + `ThreadAddressSpace`)
    /// for PMM/VMM reclamation, advancing generation (or permanently retiring at `u32::MAX`).
    pub fn reclaim_exited(&self, id: ThreadId) -> Result<ReclaimedThreadResources, ThreadError> {
        self.with_slots(|slots| {
            let idx = Self::validate_slot(slots, id)?;
            if slots[idx].state != ThreadState::Exited {
                return Err(ThreadError::NotExited);
            }
            let stack = slots[idx].stack.take();
            let fpu_state = slots[idx].fpu_state.take();
            let address_space = core::mem::replace(
                &mut slots[idx].address_space,
                ThreadAddressSpace::KernelOnly,
            );
            if let Some(next_gen) = slots[idx].generation.checked_add(1) {
                slots[idx] = ThreadSlot::empty();
                slots[idx].generation = next_gen;
            } else {
                slots[idx] = ThreadSlot::empty();
                slots[idx].state = ThreadState::Retired;
                slots[idx].generation = u32::MAX;
            }
            Ok(ReclaimedThreadResources {
                stack,
                address_space,
                fpu_state,
            })
        })?
    }

    /// Reclaims an uncommitted (`Allocated` or `Initialized`) Thread slot during
    /// pre-commit Process/Thread startup rollback.
    pub fn abort_uncommitted(&self, id: ThreadId) -> Result<ReclaimedThreadResources, ThreadError> {
        self.with_slots(|slots| {
            let idx = Self::validate_slot(slots, id)?;
            if !matches!(
                slots[idx].state,
                ThreadState::Allocated | ThreadState::Initialized
            ) {
                return Err(ThreadError::InvalidStateTransition {
                    from: slots[idx].state,
                    to: ThreadState::Empty,
                });
            }
            let stack = slots[idx].stack.take();
            let fpu_state = slots[idx].fpu_state.take();
            let address_space = core::mem::replace(
                &mut slots[idx].address_space,
                ThreadAddressSpace::KernelOnly,
            );
            if let Some(next_gen) = slots[idx].generation.checked_add(1) {
                slots[idx] = ThreadSlot::empty();
                slots[idx].generation = next_gen;
            } else {
                slots[idx] = ThreadSlot::empty();
                slots[idx].state = ThreadState::Retired;
                slots[idx].generation = u32::MAX;
            }
            Ok(ReclaimedThreadResources {
                stack,
                address_space,
                fpu_state,
            })
        })?
    }

    /// Returns a bounded read-only count of Threads by lifecycle state.
    pub fn summary(&self) -> Result<ThreadSummary, ThreadError> {
        self.with_slots(|slots| {
            let mut s = ThreadSummary::default();
            for slot in slots.iter() {
                match slot.state {
                    ThreadState::Ready => s.ready = s.ready.saturating_add(1),
                    ThreadState::Running => s.running = s.running.saturating_add(1),
                    ThreadState::Blocked => s.blocked = s.blocked.saturating_add(1),
                    ThreadState::Exited => s.exited = s.exited.saturating_add(1),
                    _ => {}
                }
            }
            s
        })
    }

    #[cfg(test)]
    pub(crate) fn wait_binding_for_test(&self, id: ThreadId) -> Option<WaitBinding> {
        self.with_slots(|slots| {
            let idx = Self::validate_slot(slots, id).ok()?;
            slots[idx].wait_binding
        })
        .ok()
        .flatten()
    }

    #[cfg(test)]
    pub(crate) fn force_max_generation_for_test(&self, slot_idx: usize) {
        let _ = self.with_slots(|slots| {
            if slot_idx < MAX_THREADS && slots[slot_idx].state == ThreadState::Empty {
                slots[slot_idx].generation = u32::MAX;
            }
        });
    }
}

impl Default for ThreadManager {
    fn default() -> Self {
        Self::new()
    }
}

/// Dummy trampoline placeholder used by host-only unit tests (never executed on host).
///
/// # Safety
/// Must only be used as a function-pointer placeholder in non-executing host tests.
pub unsafe extern "C" fn host_dummy_trampoline() -> ! {
    loop {
        core::hint::spin_loop();
    }
}
