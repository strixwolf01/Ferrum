// SPDX-License-Identifier: GPL-2.0-or-later

//! Bounded, versioned IPC message framing (`AC-04 §3`, `IPC-001`).

use crate::cap::{CapToken, HandleToken};

/// First-slice Ferrum IPC protocol identifier (`"FIPC"`).
pub const IPC_PROTOCOL_ID: u32 = 0x4649_5043;

/// Current supported IPC framing version.
pub const IPC_PROTOCOL_VERSION: u16 = 1;

/// Maximum inline payload size in bytes (`WP-09` first-slice default).
pub const MAX_INLINE_PAYLOAD: usize = 128;

/// Message carries an explicit Capability transfer (`WP-09` at most 1 per message).
pub const IPC_FLAG_HAS_CAP: u16 = 1 << 0;

/// Message carries an explicit monotonic deadline.
pub const IPC_FLAG_HAS_DEADLINE: u16 = 1 << 1;

/// Bitmask of all supported framing flags; unknown flags are rejected (`AC-04 §3`).
pub const IPC_SUPPORTED_FLAGS: u16 = IPC_FLAG_HAS_CAP | IPC_FLAG_HAS_DEADLINE;

/// Framing validation errors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameError {
    UnsupportedProtocol,
    UnsupportedVersion,
    UnknownFlags,
    PayloadTooLarge,
    LengthMismatch,
}

/// Bounded, versioned IPC message header (`AC-04 §3`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C)]
pub struct IpcMessageHeader {
    pub protocol_id: u32,
    pub version: u16,
    pub msg_type: u16,
    pub flags: u16,
    pub declared_len: u16,
    pub correlation_id: u64,
}

impl IpcMessageHeader {
    pub const fn new(msg_type: u16, flags: u16, declared_len: u16, correlation_id: u64) -> Self {
        Self {
            protocol_id: IPC_PROTOCOL_ID,
            version: IPC_PROTOCOL_VERSION,
            msg_type,
            flags,
            declared_len,
            correlation_id,
        }
    }
}

/// Copy-based bounded inline IPC message (`MAX_INLINE_PAYLOAD = 128`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IpcMessage {
    pub header: IpcMessageHeader,
    pub payload: [u8; MAX_INLINE_PAYLOAD],
    pub actual_len: usize,
}

impl IpcMessage {
    pub const fn empty() -> Self {
        Self {
            header: IpcMessageHeader::new(0, 0, 0, 0),
            payload: [0u8; MAX_INLINE_PAYLOAD],
            actual_len: 0,
        }
    }

    /// Constructs a bounded inline message from `payload_slice` and validates framing.
    pub fn from_slice(
        msg_type: u16,
        flags: u16,
        correlation_id: u64,
        payload_slice: &[u8],
    ) -> Result<Self, FrameError> {
        if payload_slice.len() > MAX_INLINE_PAYLOAD {
            return Err(FrameError::PayloadTooLarge);
        }
        let mut msg = Self::empty();
        msg.header =
            IpcMessageHeader::new(msg_type, flags, payload_slice.len() as u16, correlation_id);
        msg.payload[..payload_slice.len()].copy_from_slice(payload_slice);
        msg.actual_len = payload_slice.len();
        msg.validate()?;
        Ok(msg)
    }

    /// Validates protocol ID, version, flags, declared length, and actual payload length.
    pub const fn validate(&self) -> Result<(), FrameError> {
        if self.header.protocol_id != IPC_PROTOCOL_ID {
            return Err(FrameError::UnsupportedProtocol);
        }
        if self.header.version != IPC_PROTOCOL_VERSION {
            return Err(FrameError::UnsupportedVersion);
        }
        if (self.header.flags & !IPC_SUPPORTED_FLAGS) != 0 {
            return Err(FrameError::UnknownFlags);
        }
        if (self.header.declared_len as usize) > MAX_INLINE_PAYLOAD
            || self.actual_len > MAX_INLINE_PAYLOAD
        {
            return Err(FrameError::PayloadTooLarge);
        }
        if self.actual_len != self.header.declared_len as usize {
            return Err(FrameError::LengthMismatch);
        }
        Ok(())
    }

    pub fn payload_bytes(&self) -> &[u8] {
        &self.payload[..self.actual_len]
    }
}

/// Receiver-local Capability delivered with a message (`AUTH-001` compliant:
/// carries receiver-local `HandleToken` and `CapToken`, never sender's raw Handle).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TransferredCapability {
    pub handle: HandleToken,
    pub cap: CapToken,
}

/// Message delivered to a receiver Endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeliveredMessage {
    pub header: IpcMessageHeader,
    pub payload: [u8; MAX_INLINE_PAYLOAD],
    pub payload_len: usize,
    pub accepted_seq: u64,
    pub transferred_cap: Option<TransferredCapability>,
}

impl DeliveredMessage {
    pub fn payload_bytes(&self) -> &[u8] {
        &self.payload[..self.payload_len]
    }
}
