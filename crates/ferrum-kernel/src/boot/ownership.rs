// SPDX-License-Identifier: GPL-2.0-or-later

//! Boot-resource ownership inventory and region-specific release eligibility.
//!
//! Ownership is tracked independently of physical memory-map classification.
//! No global "free all boot memory" operation exists.

use super::contract::{BootError, CapacityKind, PhysRange};

/// Maximum ownership records retained in the Boot Contract inventory.
///
/// Sized to match [`super::contract::MAX_NORMALIZED_REGIONS`] so that
/// post-normalization ownership reconciliation cannot be exhausted by valid
/// split memory-map segments plus modules and fixed boot resources.
pub const MAX_OWNERSHIP_RECORDS: usize = 1024;

/// Kind of boot-time resource tracked by the ownership inventory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResourceKind {
    KernelImage,
    BootModule,
    BootloaderData,
    MemoryMapBuffer,
    FirmwareTable,
    Framebuffer,
    BootContract,
    UnknownResource,
}

/// Lifetime/ownership class of a boot resource.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnerClass {
    KernelPermanent,
    BootloaderReclaimable,
    FirmwareRetained,
    DeviceOwned,
    Uncertain,
}

/// Bitmask identifier for a subsystem consuming a boot resource.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum ConsumerId {
    KernelInit = 1 << 0,
    PmmInit = 1 << 1,
    PlatformAcpi = 1 << 2,
    EarlyConsole = 1 << 3,
    ModuleLoader = 1 << 4,
    BootContractReader = 1 << 5,
}

/// Ownership and release-eligibility record for a single boot resource.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OwnershipRecord {
    pub kind: ResourceKind,
    pub range: Option<PhysRange>,
    pub owner: OwnerClass,
    pub pending_consumers: u32,
    pub copied_to_kernel: bool,
    pub release_eligible: bool,
}

impl OwnershipRecord {
    /// Creates a new record, computing initial release eligibility conservatively.
    pub const fn new(
        kind: ResourceKind,
        range: Option<PhysRange>,
        owner: OwnerClass,
        pending_consumers: u32,
        copied_to_kernel: bool,
    ) -> Result<Self, BootError> {
        if matches!(owner, OwnerClass::BootloaderReclaimable) && range.is_none() {
            return Err(BootError::OwnershipInconsistent);
        }
        let release_eligible = matches!(owner, OwnerClass::BootloaderReclaimable)
            && range.is_some()
            && pending_consumers == 0;
        Ok(Self {
            kind,
            range,
            owner,
            pending_consumers,
            copied_to_kernel,
            release_eligible,
        })
    }

    /// Marks `consumer` as finished for this specific resource.
    ///
    /// Only [`OwnerClass::BootloaderReclaimable`] resources with a validated
    /// physical range can become release-eligible, and only once all pending
    /// consumers have finished.
    pub fn mark_consumer_done(&mut self, consumer: ConsumerId) {
        self.pending_consumers &= !(consumer as u32);
        if matches!(self.owner, OwnerClass::BootloaderReclaimable)
            && self.range.is_some()
            && self.pending_consumers == 0
        {
            self.release_eligible = true;
        }
    }

    /// Verifies record consistency.
    pub const fn validate(&self) -> Result<(), BootError> {
        if self.release_eligible {
            if !matches!(self.owner, OwnerClass::BootloaderReclaimable) {
                return Err(BootError::OwnershipInconsistent);
            }
            if self.range.is_none() || self.pending_consumers != 0 {
                return Err(BootError::OwnershipInconsistent);
            }
        }
        if matches!(self.owner, OwnerClass::BootloaderReclaimable) && self.range.is_none() {
            return Err(BootError::OwnershipInconsistent);
        }
        Ok(())
    }
}

/// Fixed-capacity inventory of boot-time resource ownership.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnershipInventory {
    records: [Option<OwnershipRecord>; MAX_OWNERSHIP_RECORDS],
    len: usize,
}

impl OwnershipInventory {
    pub const fn new() -> Self {
        Self {
            records: [None; MAX_OWNERSHIP_RECORDS],
            len: 0,
        }
    }

    /// Initializes an uninitialized `OwnershipInventory` slot in place without
    /// staging a full-size value on the stack.
    ///
    /// # Safety
    /// `ptr` must be valid for writes and properly aligned for `Self`.
    pub(crate) unsafe fn init_empty_at(ptr: *mut Self) {
        // SAFETY: Caller guarantees `ptr` is valid and aligned for `Self`.
        unsafe {
            let records_ptr =
                core::ptr::addr_of_mut!((*ptr).records).cast::<Option<OwnershipRecord>>();
            for i in 0..MAX_OWNERSHIP_RECORDS {
                records_ptr.add(i).write(None);
            }
            core::ptr::addr_of_mut!((*ptr).len).write(0);
        }
    }

    pub fn push(&mut self, record: OwnershipRecord) -> Result<usize, BootError> {
        record.validate()?;
        if self.len >= MAX_OWNERSHIP_RECORDS {
            return Err(BootError::CapacityOverflow(CapacityKind::OwnershipRecords));
        }
        let idx = self.len;
        self.records[idx] = Some(record);
        self.len += 1;
        Ok(idx)
    }

    pub const fn len(&self) -> usize {
        self.len
    }

    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn get(&self, idx: usize) -> Option<&OwnershipRecord> {
        if idx < self.len {
            self.records[idx].as_ref()
        } else {
            None
        }
    }

    pub fn get_mut(&mut self, idx: usize) -> Option<&mut OwnershipRecord> {
        if idx < self.len {
            self.records[idx].as_mut()
        } else {
            None
        }
    }

    /// Marks `consumer` finished for the single resource at `idx`.
    pub fn mark_consumer_done(
        &mut self,
        idx: usize,
        consumer: ConsumerId,
    ) -> Result<bool, BootError> {
        let rec = self.get_mut(idx).ok_or(BootError::OwnershipInconsistent)?;
        rec.mark_consumer_done(consumer);
        Ok(rec.release_eligible)
    }

    /// Validates every record in the inventory.
    pub fn validate(&self) -> Result<(), BootError> {
        for i in 0..self.len {
            let rec = self.get(i).ok_or(BootError::OwnershipInconsistent)?;
            rec.validate()?;
        }
        Ok(())
    }
}

impl Default for OwnershipInventory {
    fn default() -> Self {
        Self::new()
    }
}
