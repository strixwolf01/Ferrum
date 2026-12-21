// SPDX-License-Identifier: GPL-2.0-or-later

//! Bounded, versioned WP-11 diagnostic service IPC protocol (`v1`).
//!
//! Designed to fit strictly inside the WP-09 inline payload limit (`128` bytes).
//! Zero dependency on `ferrum-kernel` internals (`ABI-001`).

use crate::MAX_ABI_INLINE_PAYLOAD;

pub const DIAG_PROTO_MAGIC: u32 = 0x4644_4947; // "FDIG"
pub const DIAG_PROTO_VERSION_1: u16 = 1;

pub const DIAG_MSG_KIND_REQUEST: u16 = 1;
pub const DIAG_MSG_KIND_RESPONSE: u16 = 2;

pub const DIAG_OP_PING: u16 = 1;
pub const DIAG_OP_WRITE: u16 = 2;
pub const DIAG_OP_PROBE_DENIED: u16 = 3;
pub const DIAG_OP_SHUTDOWN: u16 = 4;

pub const DIAG_REQ_FLAG_NONE: u16 = 0;
/// Exercises the Kernel authorization denial path using a forged non-zero Capability token.
pub const DIAG_REQ_FLAG_USE_FORGED_CAP: u16 = 1 << 0;
pub const DIAG_REQ_SUPPORTED_FLAGS: u16 = DIAG_REQ_FLAG_USE_FORGED_CAP;

pub const DIAG_RESP_FLAG_NONE: u16 = 0;
/// Set when the requested diagnostic side effect committed in the Kernel,
/// even if a subsequent step (such as response delivery) fails.
pub const DIAG_RESP_FLAG_EFFECT_COMMITTED: u16 = 1 << 0;
pub const DIAG_RESP_SUPPORTED_FLAGS: u16 = DIAG_RESP_FLAG_EFFECT_COMMITTED;

pub const DIAG_STATUS_OK: u32 = 0;
pub const DIAG_STATUS_MALFORMED: u32 = 1;
pub const DIAG_STATUS_UNSUPPORTED: u32 = 2;
pub const DIAG_STATUS_DENIED: u32 = 3;
pub const DIAG_STATUS_OP_FAILED: u32 = 4;
pub const DIAG_STATUS_PEER_LOST: u32 = 5;

pub const DIAG_REQ_HEADER_LEN: usize = core::mem::size_of::<DiagRequestHeader>();
pub const DIAG_MAX_REQ_PAYLOAD: usize = MAX_ABI_INLINE_PAYLOAD - DIAG_REQ_HEADER_LEN;
pub const DIAG_RESP_HEADER_LEN: usize = core::mem::size_of::<DiagResponseHeader>();
pub const DIAG_MAX_RESP_PAYLOAD: usize = MAX_ABI_INLINE_PAYLOAD - DIAG_RESP_HEADER_LEN;

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiagRequestHeader {
    pub magic: u32,
    pub version: u16,
    pub msg_kind: u16,
    pub op: u16,
    pub flags: u16,
    pub request_id: u32,
    pub payload_len: u32,
}

const _: () = assert!(core::mem::size_of::<DiagRequestHeader>() == 20);
const _: () = assert!(core::mem::align_of::<DiagRequestHeader>() == 4);
const _: () = assert!(core::mem::offset_of!(DiagRequestHeader, version) == 4);
const _: () = assert!(core::mem::offset_of!(DiagRequestHeader, msg_kind) == 6);
const _: () = assert!(core::mem::offset_of!(DiagRequestHeader, op) == 8);
const _: () = assert!(core::mem::offset_of!(DiagRequestHeader, flags) == 10);
const _: () = assert!(core::mem::offset_of!(DiagRequestHeader, request_id) == 12);
const _: () = assert!(core::mem::offset_of!(DiagRequestHeader, payload_len) == 16);

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiagResponseHeader {
    pub magic: u32,
    pub version: u16,
    pub msg_kind: u16,
    pub op: u16,
    pub flags: u16,
    pub request_id: u32,
    pub status: u32,
    pub detail_code: u32,
}

const _: () = assert!(core::mem::size_of::<DiagResponseHeader>() == 24);
const _: () = assert!(core::mem::align_of::<DiagResponseHeader>() == 4);
const _: () = assert!(core::mem::offset_of!(DiagResponseHeader, version) == 4);
const _: () = assert!(core::mem::offset_of!(DiagResponseHeader, msg_kind) == 6);
const _: () = assert!(core::mem::offset_of!(DiagResponseHeader, op) == 8);
const _: () = assert!(core::mem::offset_of!(DiagResponseHeader, flags) == 10);
const _: () = assert!(core::mem::offset_of!(DiagResponseHeader, request_id) == 12);
const _: () = assert!(core::mem::offset_of!(DiagResponseHeader, status) == 16);
const _: () = assert!(core::mem::offset_of!(DiagResponseHeader, detail_code) == 20);

/// Decoded, validated diagnostic service request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecodedDiagRequest<'a> {
    pub header: DiagRequestHeader,
    pub payload: &'a [u8],
}

/// Classification of request decoding failures (maps cleanly to structured response status).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiagDecodeError {
    Malformed { request_id: u32, op: u16 },
    Unsupported { request_id: u32, op: u16 },
}

impl DiagDecodeError {
    pub const fn status(self) -> u32 {
        match self {
            Self::Malformed { .. } => DIAG_STATUS_MALFORMED,
            Self::Unsupported { .. } => DIAG_STATUS_UNSUPPORTED,
        }
    }

    pub const fn request_id(self) -> u32 {
        match self {
            Self::Malformed { request_id, .. } | Self::Unsupported { request_id, .. } => request_id,
        }
    }

    pub const fn op(self) -> u16 {
        match self {
            Self::Malformed { op, .. } | Self::Unsupported { op, .. } => op,
        }
    }
}

/// Encodes a request header and payload into a bounded output buffer.
pub fn encode_request(
    op: u16,
    flags: u16,
    request_id: u32,
    payload: &[u8],
    out: &mut [u8; MAX_ABI_INLINE_PAYLOAD],
) -> Option<usize> {
    if payload.len() > DIAG_MAX_REQ_PAYLOAD {
        return None;
    }
    let header = DiagRequestHeader {
        magic: DIAG_PROTO_MAGIC,
        version: DIAG_PROTO_VERSION_1,
        msg_kind: DIAG_MSG_KIND_REQUEST,
        op,
        flags,
        request_id,
        payload_len: payload.len() as u32,
    };
    let hdr_bytes = request_header_to_bytes(&header);
    out[..DIAG_REQ_HEADER_LEN].copy_from_slice(&hdr_bytes);
    if !payload.is_empty() {
        out[DIAG_REQ_HEADER_LEN..DIAG_REQ_HEADER_LEN + payload.len()].copy_from_slice(payload);
    }
    Some(DIAG_REQ_HEADER_LEN + payload.len())
}

/// Validates and decodes an incoming request frame from a bounded byte slice.
pub fn decode_request(bytes: &[u8]) -> Result<DecodedDiagRequest<'_>, DiagDecodeError> {
    if bytes.len() < DIAG_REQ_HEADER_LEN || bytes.len() > MAX_ABI_INLINE_PAYLOAD {
        return Err(DiagDecodeError::Malformed {
            request_id: 0,
            op: 0,
        });
    }
    let header = request_header_from_bytes(bytes);
    if header.magic != DIAG_PROTO_MAGIC || header.msg_kind != DIAG_MSG_KIND_REQUEST {
        return Err(DiagDecodeError::Malformed {
            request_id: header.request_id,
            op: header.op,
        });
    }
    if header.version != DIAG_PROTO_VERSION_1 {
        return Err(DiagDecodeError::Unsupported {
            request_id: header.request_id,
            op: header.op,
        });
    }
    if (header.flags & !DIAG_REQ_SUPPORTED_FLAGS) != 0 {
        return Err(DiagDecodeError::Unsupported {
            request_id: header.request_id,
            op: header.op,
        });
    }
    if !matches!(
        header.op,
        DIAG_OP_PING | DIAG_OP_WRITE | DIAG_OP_PROBE_DENIED | DIAG_OP_SHUTDOWN
    ) {
        return Err(DiagDecodeError::Unsupported {
            request_id: header.request_id,
            op: header.op,
        });
    }
    let payload_len = header.payload_len as usize;
    if payload_len > DIAG_MAX_REQ_PAYLOAD || DIAG_REQ_HEADER_LEN + payload_len != bytes.len() {
        return Err(DiagDecodeError::Malformed {
            request_id: header.request_id,
            op: header.op,
        });
    }
    if matches!(header.op, DIAG_OP_WRITE | DIAG_OP_PROBE_DENIED) && payload_len == 0 {
        return Err(DiagDecodeError::Malformed {
            request_id: header.request_id,
            op: header.op,
        });
    }
    Ok(DecodedDiagRequest {
        header,
        payload: &bytes[DIAG_REQ_HEADER_LEN..DIAG_REQ_HEADER_LEN + payload_len],
    })
}

/// Encodes a structured response header into a bounded output buffer.
pub fn encode_response(
    op: u16,
    flags: u16,
    request_id: u32,
    status: u32,
    detail_code: u32,
    out: &mut [u8; MAX_ABI_INLINE_PAYLOAD],
) -> usize {
    let header = DiagResponseHeader {
        magic: DIAG_PROTO_MAGIC,
        version: DIAG_PROTO_VERSION_1,
        msg_kind: DIAG_MSG_KIND_RESPONSE,
        op,
        flags,
        request_id,
        status,
        detail_code,
    };
    let hdr_bytes = response_header_to_bytes(&header);
    out[..DIAG_RESP_HEADER_LEN].copy_from_slice(&hdr_bytes);
    DIAG_RESP_HEADER_LEN
}

pub const fn is_supported_op(op: u16) -> bool {
    matches!(
        op,
        DIAG_OP_PING | DIAG_OP_WRITE | DIAG_OP_PROBE_DENIED | DIAG_OP_SHUTDOWN
    )
}

pub const fn is_supported_status(status: u32) -> bool {
    status <= DIAG_STATUS_PEER_LOST
}

/// Validates and decodes an incoming response frame.
pub fn decode_response(bytes: &[u8]) -> Option<DiagResponseHeader> {
    if bytes.len() != DIAG_RESP_HEADER_LEN {
        return None;
    }
    let header = response_header_from_bytes(bytes);
    if header.magic != DIAG_PROTO_MAGIC
        || header.version != DIAG_PROTO_VERSION_1
        || header.msg_kind != DIAG_MSG_KIND_RESPONSE
        || (header.flags & !DIAG_RESP_SUPPORTED_FLAGS) != 0
        || !is_supported_status(header.status)
    {
        return None;
    }
    let valid_op = is_supported_op(header.op)
        || (header.op == 0
            && matches!(
                header.status,
                DIAG_STATUS_MALFORMED | DIAG_STATUS_UNSUPPORTED
            ));
    if !valid_op {
        return None;
    }
    Some(header)
}

/// Decodes a response and verifies its operation and request ID match the request.
pub fn decode_response_for_request(
    bytes: &[u8],
    expected_op: u16,
    expected_request_id: u32,
) -> Option<DiagResponseHeader> {
    let header = decode_response(bytes)?;
    if header.op != expected_op || header.request_id != expected_request_id {
        return None;
    }
    Some(header)
}

fn request_header_to_bytes(h: &DiagRequestHeader) -> [u8; DIAG_REQ_HEADER_LEN] {
    let mut b = [0u8; DIAG_REQ_HEADER_LEN];
    b[0..4].copy_from_slice(&h.magic.to_le_bytes());
    b[4..6].copy_from_slice(&h.version.to_le_bytes());
    b[6..8].copy_from_slice(&h.msg_kind.to_le_bytes());
    b[8..10].copy_from_slice(&h.op.to_le_bytes());
    b[10..12].copy_from_slice(&h.flags.to_le_bytes());
    b[12..16].copy_from_slice(&h.request_id.to_le_bytes());
    b[16..20].copy_from_slice(&h.payload_len.to_le_bytes());
    b
}

fn request_header_from_bytes(b: &[u8]) -> DiagRequestHeader {
    DiagRequestHeader {
        magic: u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
        version: u16::from_le_bytes([b[4], b[5]]),
        msg_kind: u16::from_le_bytes([b[6], b[7]]),
        op: u16::from_le_bytes([b[8], b[9]]),
        flags: u16::from_le_bytes([b[10], b[11]]),
        request_id: u32::from_le_bytes([b[12], b[13], b[14], b[15]]),
        payload_len: u32::from_le_bytes([b[16], b[17], b[18], b[19]]),
    }
}

fn response_header_to_bytes(h: &DiagResponseHeader) -> [u8; DIAG_RESP_HEADER_LEN] {
    let mut b = [0u8; DIAG_RESP_HEADER_LEN];
    b[0..4].copy_from_slice(&h.magic.to_le_bytes());
    b[4..6].copy_from_slice(&h.version.to_le_bytes());
    b[6..8].copy_from_slice(&h.msg_kind.to_le_bytes());
    b[8..10].copy_from_slice(&h.op.to_le_bytes());
    b[10..12].copy_from_slice(&h.flags.to_le_bytes());
    b[12..16].copy_from_slice(&h.request_id.to_le_bytes());
    b[16..20].copy_from_slice(&h.status.to_le_bytes());
    b[20..24].copy_from_slice(&h.detail_code.to_le_bytes());
    b
}

fn response_header_from_bytes(b: &[u8]) -> DiagResponseHeader {
    DiagResponseHeader {
        magic: u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
        version: u16::from_le_bytes([b[4], b[5]]),
        msg_kind: u16::from_le_bytes([b[6], b[7]]),
        op: u16::from_le_bytes([b[8], b[9]]),
        flags: u16::from_le_bytes([b[10], b[11]]),
        request_id: u32::from_le_bytes([b[12], b[13], b[14], b[15]]),
        status: u32::from_le_bytes([b[16], b[17], b[18], b[19]]),
        detail_code: u32::from_le_bytes([b[20], b[21], b[22], b[23]]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_response_roundtrip_and_rejection() {
        let mut buf = [0u8; MAX_ABI_INLINE_PAYLOAD];
        let n = encode_request(DIAG_OP_WRITE, DIAG_REQ_FLAG_NONE, 42, b"hello", &mut buf).unwrap();
        let dec = decode_request(&buf[..n]).unwrap();
        assert_eq!(dec.header.op, DIAG_OP_WRITE);
        assert_eq!(dec.header.request_id, 42);
        assert_eq!(dec.payload, b"hello");

        // Bad magic
        let mut bad = buf;
        bad[0] ^= 0xFF;
        assert_eq!(
            decode_request(&bad[..n]).unwrap_err().status(),
            DIAG_STATUS_MALFORMED
        );

        // Wrong version
        let mut bad_ver = buf;
        bad_ver[4..6].copy_from_slice(&99u16.to_le_bytes());
        assert_eq!(
            decode_request(&bad_ver[..n]).unwrap_err().status(),
            DIAG_STATUS_UNSUPPORTED
        );

        // Unsupported flag
        let mut bad_flag = buf;
        bad_flag[10..12].copy_from_slice(&0x8000u16.to_le_bytes());
        assert_eq!(
            decode_request(&bad_flag[..n]).unwrap_err().status(),
            DIAG_STATUS_UNSUPPORTED
        );

        // Unsupported op
        let mut bad_op = buf;
        bad_op[8..10].copy_from_slice(&77u16.to_le_bytes());
        assert_eq!(
            decode_request(&bad_op[..n]).unwrap_err().status(),
            DIAG_STATUS_UNSUPPORTED
        );

        // Truncated payload
        assert_eq!(
            decode_request(&buf[..n - 1]).unwrap_err().status(),
            DIAG_STATUS_MALFORMED
        );

        // Empty write payload rejected
        let n_empty = encode_request(DIAG_OP_WRITE, DIAG_REQ_FLAG_NONE, 7, b"", &mut buf).unwrap();
        assert_eq!(
            decode_request(&buf[..n_empty]).unwrap_err().status(),
            DIAG_STATUS_MALFORMED
        );

        // Response roundtrip
        let rn = encode_response(
            DIAG_OP_WRITE,
            DIAG_RESP_FLAG_EFFECT_COMMITTED,
            42,
            DIAG_STATUS_OK,
            5,
            &mut buf,
        );
        let resp = decode_response_for_request(&buf[..rn], DIAG_OP_WRITE, 42).unwrap();
        assert_eq!(resp.status, DIAG_STATUS_OK);
        assert_eq!(resp.flags, DIAG_RESP_FLAG_EFFECT_COMMITTED);
        assert_eq!(resp.detail_code, 5);
        assert_eq!(resp.request_id, 42);

        // Negative response checks: unknown flag, unsupported status, unsupported op,
        // mismatched op, mismatched request_id, truncated frame.
        let mut bad_rflag = buf;
        bad_rflag[10..12].copy_from_slice(&0x0002u16.to_le_bytes());
        assert!(decode_response(&bad_rflag[..rn]).is_none());

        let mut bad_status = buf;
        bad_status[16..20].copy_from_slice(&99u32.to_le_bytes());
        assert!(decode_response(&bad_status[..rn]).is_none());

        let mut bad_rop = buf;
        bad_rop[8..10].copy_from_slice(&77u16.to_le_bytes());
        assert!(decode_response(&bad_rop[..rn]).is_none());

        let mut zero_op_ok = buf;
        zero_op_ok[8..10].copy_from_slice(&0u16.to_le_bytes());
        assert!(decode_response(&zero_op_ok[..rn]).is_none());

        assert!(decode_response_for_request(&buf[..rn], DIAG_OP_PING, 42).is_none());
        assert!(decode_response_for_request(&buf[..rn], DIAG_OP_WRITE, 99).is_none());
        assert!(decode_response(&buf[..rn - 1]).is_none());

        // `op == 0` permitted only for MALFORMED / UNSUPPORTED error responses.
        let rn_err = encode_response(
            0,
            DIAG_RESP_FLAG_NONE,
            1,
            DIAG_STATUS_UNSUPPORTED,
            0,
            &mut buf,
        );
        assert!(decode_response(&buf[..rn_err]).is_some());
    }
}
