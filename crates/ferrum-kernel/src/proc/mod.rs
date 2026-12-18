// SPDX-License-Identifier: GPL-2.0-or-later

//! Bounded Process Manager (`WP-08`, `AC-02 §1–§3, §7`).
//!
//! Process is the lifecycle/coordination entity (not the security boundary).
//! Staged creation has one publication/commit point (`Allocated -> Initialized -> Ready`);
//! Process execution exit (`Exited`) remains distinct from Domain/resource reclamation.

use crate::cap::RevocationAuthority;
use crate::domain::{DomainError, DomainManager, DomainState, ManagedDomainId};
use crate::sched::{SchedError, Scheduler};
use crate::sync::{LockRank, SyncError, TaskLock, WaitQueue};
use crate::thread::{
    ProcessRef, ReclaimedThreadResources, ThreadError, ThreadId, ThreadManager, ThreadState,
};

pub const MAX_PROCESSES: usize = 16;
pub const MAX_DOMAINS_PER_PROCESS: usize = 4;
pub const MAX_THREADS_PER_PROCESS: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcessId {
    pub(crate) slot_idx: u16,
    pub(crate) generation: u32,
}

impl ProcessId {
    pub const fn as_process_ref(self) -> ProcessRef {
        ProcessRef {
            slot_idx: self.slot_idx,
            generation: self.generation,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessState {
    Empty,
    Allocated,
    Initialized,
    Ready,
    Exiting,
    Exited,
    Quarantined,
    Retired,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcessExitStatus {
    pub state: ProcessState,
    pub exit_code: Option<i32>,
    pub domains_reclaimed: bool,
    pub has_quarantined_resources: bool,
}

/// Move-only rollback inventory returned by [`ProcessManager::abort_creation`]
/// so no `KernelStackDescriptor` or `FrameExtentHandle` is silently dropped.
pub struct ProcessRollbackReport {
    pub reclaimed_threads: [Option<ReclaimedThreadResources>; MAX_THREADS_PER_PROCESS],
    pub count: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessError {
    InvalidProcess,
    StaleProcess,
    CapacityExceeded,
    NotReady,
    InvalidStateTransition {
        from: ProcessState,
        to: ProcessState,
    },
    MissingDomain,
    MissingInitialThread,
    Quarantined,
    Domain(DomainError),
    Thread(ThreadError),
    Sched(SchedError),
    Sync(SyncError),
}

impl From<DomainError> for ProcessError {
    fn from(value: DomainError) -> Self {
        Self::Domain(value)
    }
}

impl From<ThreadError> for ProcessError {
    fn from(value: ThreadError) -> Self {
        Self::Thread(value)
    }
}

impl From<SchedError> for ProcessError {
    fn from(value: SchedError) -> Self {
        Self::Sched(value)
    }
}

impl From<SyncError> for ProcessError {
    fn from(value: SyncError) -> Self {
        Self::Sync(value)
    }
}

#[derive(Clone, Copy)]
struct ProcessSlot {
    state: ProcessState,
    generation: u32,
    service_tag: u64,
    domains: [Option<ManagedDomainId>; MAX_DOMAINS_PER_PROCESS],
    domain_count: usize,
    threads: [Option<ThreadId>; MAX_THREADS_PER_PROCESS],
    thread_count: usize,
    exit_code: Option<i32>,
    domains_reclaimed: bool,
    has_quarantined_resources: bool,
}

impl ProcessSlot {
    const fn empty() -> Self {
        Self {
            state: ProcessState::Empty,
            generation: 1,
            service_tag: 0,
            domains: [None; MAX_DOMAINS_PER_PROCESS],
            domain_count: 0,
            threads: [None; MAX_THREADS_PER_PROCESS],
            thread_count: 0,
            exit_code: None,
            domains_reclaimed: false,
            has_quarantined_resources: false,
        }
    }
}

pub struct ProcessManager {
    slots: TaskLock<[ProcessSlot; MAX_PROCESSES]>,
}

impl ProcessManager {
    pub const fn new() -> Self {
        Self {
            slots: TaskLock::new(
                LockRank::PROCESS,
                [const { ProcessSlot::empty() }; MAX_PROCESSES],
            ),
        }
    }

    fn validate_slot(
        slots: &[ProcessSlot; MAX_PROCESSES],
        id: ProcessId,
    ) -> Result<usize, ProcessError> {
        let idx = id.slot_idx as usize;
        if idx >= MAX_PROCESSES {
            return Err(ProcessError::InvalidProcess);
        }
        let slot = &slots[idx];
        match slot.state {
            ProcessState::Empty => {
                if slot.generation != id.generation {
                    Err(ProcessError::StaleProcess)
                } else {
                    Err(ProcessError::InvalidProcess)
                }
            }
            ProcessState::Retired => Err(ProcessError::StaleProcess),
            _ if slot.generation != id.generation => Err(ProcessError::StaleProcess),
            _ => Ok(idx),
        }
    }

    /// Stage 1: Allocates a Process slot (`Allocated`), invisible as Ready.
    pub fn begin_create(&self, service_tag: u64) -> Result<ProcessId, ProcessError> {
        let mut slots = self.slots.try_lock()?;
        let Some(idx) = slots.iter().position(|s| s.state == ProcessState::Empty) else {
            return Err(ProcessError::CapacityExceeded);
        };
        let generation = slots[idx].generation;
        slots[idx] = ProcessSlot {
            state: ProcessState::Allocated,
            generation,
            service_tag,
            domains: [None; MAX_DOMAINS_PER_PROCESS],
            domain_count: 0,
            threads: [None; MAX_THREADS_PER_PROCESS],
            thread_count: 0,
            exit_code: None,
            domains_reclaimed: false,
            has_quarantined_resources: false,
        };
        Ok(ProcessId {
            slot_idx: idx as u16,
            generation,
        })
    }

    /// Stage 2: Marks `Allocated -> Initialized` once Process metadata is configured.
    pub fn initialize_process(&self, id: ProcessId) -> Result<(), ProcessError> {
        let mut slots = self.slots.try_lock()?;
        let idx = Self::validate_slot(&slots, id)?;
        if slots[idx].state != ProcessState::Allocated {
            return Err(ProcessError::InvalidStateTransition {
                from: slots[idx].state,
                to: ProcessState::Initialized,
            });
        }
        slots[idx].state = ProcessState::Initialized;
        Ok(())
    }

    /// Stage 3: Attaches an Execution Domain to an uncommitted (`Initialized`) Process.
    /// Rejects post-publication (`Ready`) attachment and enforces single-Process ownership per Domain.
    pub fn attach_domain(
        &self,
        domains: &DomainManager,
        id: ProcessId,
        domain: ManagedDomainId,
    ) -> Result<(), ProcessError> {
        let mut slots = self.slots.try_lock()?;
        let idx = Self::validate_slot(&slots, id)?;
        if slots[idx].state != ProcessState::Initialized {
            return Err(ProcessError::InvalidStateTransition {
                from: slots[idx].state,
                to: ProcessState::Initialized,
            });
        }
        if slots[idx].domain_count >= MAX_DOMAINS_PER_PROCESS {
            return Err(ProcessError::CapacityExceeded);
        }
        if slots[idx].domains[..slots[idx].domain_count]
            .iter()
            .flatten()
            .any(|d| *d == domain)
        {
            return Err(ProcessError::Domain(DomainError::AlreadyOwned));
        }
        domains.bind_owner_process(domain, id.as_process_ref())?;
        let d_pos = slots[idx].domain_count;
        slots[idx].domains[d_pos] = Some(domain);
        slots[idx].domain_count += 1;
        Ok(())
    }

    /// Stage 4: Attaches a prepared (`Initialized`) Thread to an uncommitted Process,
    /// validating Process association, Domain compatibility, and single-Process ownership.
    pub fn attach_thread(
        &self,
        threads: &ThreadManager,
        id: ProcessId,
        thread: ThreadId,
    ) -> Result<(), ProcessError> {
        let mut slots = self.slots.try_lock()?;
        let idx = Self::validate_slot(&slots, id)?;
        if slots[idx].state != ProcessState::Initialized {
            return Err(ProcessError::InvalidStateTransition {
                from: slots[idx].state,
                to: ProcessState::Ready,
            });
        }
        if slots[idx].thread_count >= MAX_THREADS_PER_PROCESS {
            return Err(ProcessError::CapacityExceeded);
        }
        let proc_ref = id.as_process_ref();
        threads.with_slots(|t_slots| {
            let t_idx = ThreadManager::validate_slot(t_slots, thread)?;
            if t_slots[t_idx].state != ThreadState::Initialized {
                return Err(ProcessError::Thread(ThreadError::InvalidStateTransition {
                    from: t_slots[t_idx].state,
                    to: ThreadState::Ready,
                }));
            }
            if t_slots[t_idx].attached_to_process {
                return Err(ProcessError::Thread(ThreadError::AlreadyAttached));
            }
            if t_slots[t_idx].process != Some(proc_ref) {
                return Err(ProcessError::Thread(ThreadError::ProcessNotReady));
            }
            let t_dom = t_slots[t_idx].domain;
            if !slots[idx].domains[..slots[idx].domain_count]
                .iter()
                .flatten()
                .any(|d| *d == t_dom)
            {
                return Err(ProcessError::Thread(ThreadError::IncompatibleDomainKind));
            }
            t_slots[t_idx].attached_to_process = true;
            Ok(())
        })??;
        let t_pos = slots[idx].thread_count;
        slots[idx].threads[t_pos] = Some(thread);
        slots[idx].thread_count += 1;
        Ok(())
    }

    /// Stage 5 (Single Atomic Commit/Publication Point):
    /// Validates attached Domains, initial Thread, Scheduler readiness, and Run Queue
    /// capacity BEFORE publishing `ProcessState::Ready`.
    pub fn commit_process(
        &self,
        domains: &DomainManager,
        threads: &ThreadManager,
        sched: &Scheduler,
        id: ProcessId,
    ) -> Result<(), ProcessError> {
        let mut slots = self.slots.try_lock()?;
        let idx = Self::validate_slot(&slots, id)?;
        if slots[idx].state != ProcessState::Initialized {
            return Err(ProcessError::InvalidStateTransition {
                from: slots[idx].state,
                to: ProcessState::Ready,
            });
        }
        if slots[idx].domain_count == 0 {
            return Err(ProcessError::MissingDomain);
        }
        if slots[idx].thread_count == 0 {
            return Err(ProcessError::MissingInitialThread);
        }
        for d in slots[idx].domains[..slots[idx].domain_count]
            .iter()
            .flatten()
        {
            if domains.domain_state(*d)? != DomainState::Active {
                return Err(ProcessError::Domain(DomainError::AdmissionClosed));
            }
        }
        let initial_thread = slots[idx].threads[0].ok_or(ProcessError::MissingInitialThread)?;
        sched.commit_initialized_thread(threads, initial_thread)?;
        slots[idx].state = ProcessState::Ready;
        Ok(())
    }

    /// Pre-commit rollback: releases proven resources (returning any move-only
    /// [`ReclaimedThreadResources`] explicitly to the caller) and quarantines the
    /// Process slot if any cleanup is uncertain.
    pub fn abort_creation(
        &self,
        domains: &DomainManager,
        threads: &ThreadManager,
        revocation: &RevocationAuthority,
        id: ProcessId,
        inject_uncertain_cleanup: bool,
    ) -> Result<ProcessRollbackReport, ProcessError> {
        let mut slots = self.slots.try_lock()?;
        let idx = Self::validate_slot(&slots, id)?;
        if !matches!(
            slots[idx].state,
            ProcessState::Allocated | ProcessState::Initialized
        ) {
            return Err(ProcessError::InvalidStateTransition {
                from: slots[idx].state,
                to: ProcessState::Empty,
            });
        }

        let mut report = ProcessRollbackReport {
            reclaimed_threads: [const { None }; MAX_THREADS_PER_PROCESS],
            count: 0,
        };
        let mut quarantine = inject_uncertain_cleanup;
        for t in slots[idx].threads[..slots[idx].thread_count]
            .iter()
            .flatten()
        {
            match threads.abort_uncommitted(*t) {
                Ok(res) => {
                    report.reclaimed_threads[report.count] = Some(res);
                    report.count += 1;
                }
                Err(_) => quarantine = true,
            }
        }
        for d in slots[idx].domains[..slots[idx].domain_count]
            .iter()
            .flatten()
        {
            match domains.drain_and_close(revocation, *d) {
                Ok(DomainState::Closed) => {
                    if domains.retire_closed_domain(*d).is_err() {
                        quarantine = true;
                    }
                }
                _ => quarantine = true,
            }
        }

        if quarantine {
            slots[idx].state = ProcessState::Quarantined;
            slots[idx].has_quarantined_resources = true;
            return Err(ProcessError::Quarantined);
        }

        if let Some(next_gen) = slots[idx].generation.checked_add(1) {
            slots[idx] = ProcessSlot::empty();
            slots[idx].generation = next_gen;
        } else {
            slots[idx] = ProcessSlot::empty();
            slots[idx].state = ProcessState::Retired;
            slots[idx].generation = u32::MAX;
        }
        Ok(report)
    }

    /// Queries externally visible Process status (`None` / `NotReady` before commit).
    pub fn discover_ready(&self, id: ProcessId) -> Result<u64, ProcessError> {
        let slots = self.slots.try_lock()?;
        let idx = Self::validate_slot(&slots, id)?;
        if slots[idx].state != ProcessState::Ready {
            return Err(ProcessError::NotReady);
        }
        Ok(slots[idx].service_tag)
    }

    /// Coordinated Process exit (`AC-02 §7`):
    /// 1. closes Process and Domain admission (`Ready -> Exiting`),
    /// 2. terminates `Allocated|Initialized|Ready|Blocked` Threads (cancelling bound
    ///    wait registrations) and marks `Running` Threads `Exiting`,
    /// 3. keeps Process `Exiting` (and Domains undestroyed) while any Thread can still execute,
    /// 4. once all owned Threads are `Exited`, drains/closes Domains and records `Exited`
    ///    independently of external resource quiescence.
    #[allow(clippy::too_many_arguments)]
    pub fn exit_process(
        &self,
        domains: &DomainManager,
        threads: &ThreadManager,
        sched: &Scheduler,
        revocation: &RevocationAuthority,
        wait_queues: &[&WaitQueue],
        id: ProcessId,
        exit_code: i32,
    ) -> Result<ProcessExitStatus, ProcessError> {
        let mut slots = self.slots.try_lock()?;
        let idx = Self::validate_slot(&slots, id)?;
        if !matches!(
            slots[idx].state,
            ProcessState::Ready | ProcessState::Exiting | ProcessState::Exited
        ) {
            return Err(ProcessError::InvalidStateTransition {
                from: slots[idx].state,
                to: ProcessState::Exited,
            });
        }
        if slots[idx].state == ProcessState::Exited {
            return Ok(ProcessExitStatus {
                state: ProcessState::Exited,
                exit_code: slots[idx].exit_code,
                domains_reclaimed: slots[idx].domains_reclaimed,
                has_quarantined_resources: slots[idx].has_quarantined_resources,
            });
        }

        slots[idx].state = ProcessState::Exiting;
        slots[idx].exit_code = Some(exit_code);

        // Close Domain admission immediately so no new authority/operations start.
        for d in slots[idx].domains[..slots[idx].domain_count]
            .iter()
            .flatten()
        {
            let _ = domains.close_admission(*d);
        }

        let mut all_threads_exited = true;
        for t in slots[idx].threads[..slots[idx].thread_count]
            .iter()
            .flatten()
        {
            match sched.terminate_thread_with_wait_queues(threads, wait_queues, *t, exit_code) {
                Ok(ThreadState::Exited) => {}
                Ok(_) | Err(_) => {
                    all_threads_exited = false;
                }
            }
        }

        if !all_threads_exited {
            return Ok(ProcessExitStatus {
                state: ProcessState::Exiting,
                exit_code: Some(exit_code),
                domains_reclaimed: false,
                has_quarantined_resources: false,
            });
        }

        let mut all_domains_closed = true;
        let mut any_quarantined = false;
        for d in slots[idx].domains[..slots[idx].domain_count]
            .iter()
            .flatten()
        {
            match domains.drain_and_close(revocation, *d) {
                Ok(DomainState::Closed) => {}
                Err(DomainError::DrainingInProgress { .. }) => {
                    all_domains_closed = false;
                }
                Err(DomainError::IncompleteQuarantined) => {
                    all_domains_closed = false;
                    any_quarantined = true;
                }
                Err(_) => {
                    all_domains_closed = false;
                }
                Ok(_) => {}
            }
        }

        slots[idx].state = ProcessState::Exited;
        slots[idx].domains_reclaimed = all_domains_closed && !any_quarantined;
        slots[idx].has_quarantined_resources = any_quarantined;

        Ok(ProcessExitStatus {
            state: ProcessState::Exited,
            exit_code: Some(exit_code),
            domains_reclaimed: slots[idx].domains_reclaimed,
            has_quarantined_resources: any_quarantined,
        })
    }

    pub fn exit_status(&self, id: ProcessId) -> Result<ProcessExitStatus, ProcessError> {
        let slots = self.slots.try_lock()?;
        let idx = Self::validate_slot(&slots, id)?;
        Ok(ProcessExitStatus {
            state: slots[idx].state,
            exit_code: slots[idx].exit_code,
            domains_reclaimed: slots[idx].domains_reclaimed,
            has_quarantined_resources: slots[idx].has_quarantined_resources,
        })
    }
}

impl Default for ProcessManager {
    fn default() -> Self {
        Self::new()
    }
}
