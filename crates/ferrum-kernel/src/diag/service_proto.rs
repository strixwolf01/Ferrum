// SPDX-License-Identifier: GPL-2.0-or-later

//! Kernel-side re-exports for the bounded, versioned WP-11 diagnostic IPC protocol (`v1`),
//! defined once in `ferrum_abi::diag`.

pub use ferrum_abi::diag::{
    DIAG_MAX_REQ_PAYLOAD, DIAG_MAX_RESP_PAYLOAD, DIAG_MSG_KIND_REQUEST, DIAG_MSG_KIND_RESPONSE,
    DIAG_OP_PING, DIAG_OP_PROBE_DENIED, DIAG_OP_SHUTDOWN, DIAG_OP_WRITE, DIAG_PROTO_MAGIC,
    DIAG_PROTO_VERSION_1, DIAG_REQ_FLAG_NONE, DIAG_REQ_FLAG_USE_FORGED_CAP, DIAG_REQ_HEADER_LEN,
    DIAG_REQ_SUPPORTED_FLAGS, DIAG_RESP_FLAG_EFFECT_COMMITTED, DIAG_RESP_FLAG_NONE,
    DIAG_RESP_HEADER_LEN, DIAG_RESP_SUPPORTED_FLAGS, DIAG_STATUS_DENIED, DIAG_STATUS_MALFORMED,
    DIAG_STATUS_OK, DIAG_STATUS_OP_FAILED, DIAG_STATUS_PEER_LOST, DIAG_STATUS_UNSUPPORTED,
    DiagRequestHeader, DiagResponseHeader, decode_response as decode_diag_response,
    decode_response_for_request as decode_diag_response_for_request,
    encode_request_with_version as encode_diag_request, is_supported_op as is_supported_diag_op,
    is_supported_status as is_supported_diag_status,
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::syscall::MAX_ABI_INLINE_PAYLOAD;

    #[test]
    fn wp11_diag_protocol_encoding_and_rejection() {
        let mut buf = [0u8; MAX_ABI_INLINE_PAYLOAD];
        let n = encode_diag_request(
            DIAG_PROTO_VERSION_1,
            DIAG_OP_WRITE,
            DIAG_REQ_FLAG_USE_FORGED_CAP,
            101,
            b"diag-msg",
            &mut buf,
        )
        .unwrap();
        assert_eq!(n, DIAG_REQ_HEADER_LEN + 8);
        assert_eq!(
            u16::from_le_bytes([buf[10], buf[11]]),
            DIAG_REQ_FLAG_USE_FORGED_CAP
        );
        assert!(
            encode_diag_request(
                DIAG_PROTO_VERSION_1,
                DIAG_OP_WRITE,
                DIAG_REQ_FLAG_NONE,
                102,
                &[0u8; DIAG_MAX_REQ_PAYLOAD + 1],
                &mut buf,
            )
            .is_none()
        );

        let mut resp = [0u8; DIAG_RESP_HEADER_LEN];
        resp[0..4].copy_from_slice(&DIAG_PROTO_MAGIC.to_le_bytes());
        resp[4..6].copy_from_slice(&DIAG_PROTO_VERSION_1.to_le_bytes());
        resp[6..8].copy_from_slice(&DIAG_MSG_KIND_RESPONSE.to_le_bytes());
        resp[8..10].copy_from_slice(&DIAG_OP_WRITE.to_le_bytes());
        resp[10..12].copy_from_slice(&DIAG_RESP_FLAG_EFFECT_COMMITTED.to_le_bytes());
        resp[12..16].copy_from_slice(&101u32.to_le_bytes());
        resp[16..20].copy_from_slice(&DIAG_STATUS_OK.to_le_bytes());
        resp[20..24].copy_from_slice(&8u32.to_le_bytes());
        let decoded = decode_diag_response_for_request(&resp, DIAG_OP_WRITE, 101).unwrap();
        assert_eq!(decoded.request_id, 101);
        assert_eq!(decoded.status, DIAG_STATUS_OK);
        assert_eq!(decoded.flags, DIAG_RESP_FLAG_EFFECT_COMMITTED);
        assert_eq!(decoded.detail_code, 8);

        // Bad magic, wrong version, wrong kind, unknown flag, unsupported status,
        // unsupported op, zero op with OK, mismatched op/request_id, truncated length rejected.
        let mut bad = resp;
        bad[0] ^= 0xFF;
        assert!(decode_diag_response(&bad).is_none());
        let mut bad_ver = resp;
        bad_ver[4..6].copy_from_slice(&2u16.to_le_bytes());
        assert!(decode_diag_response(&bad_ver).is_none());
        let mut bad_kind = resp;
        bad_kind[6..8].copy_from_slice(&DIAG_MSG_KIND_REQUEST.to_le_bytes());
        assert!(decode_diag_response(&bad_kind).is_none());
        let mut bad_flag = resp;
        bad_flag[10..12].copy_from_slice(&0x0002u16.to_le_bytes());
        assert!(decode_diag_response(&bad_flag).is_none());
        let mut bad_status = resp;
        bad_status[16..20].copy_from_slice(&99u32.to_le_bytes());
        assert!(decode_diag_response(&bad_status).is_none());
        let mut bad_op = resp;
        bad_op[8..10].copy_from_slice(&77u16.to_le_bytes());
        assert!(decode_diag_response(&bad_op).is_none());
        let mut zero_op_ok = resp;
        zero_op_ok[8..10].copy_from_slice(&0u16.to_le_bytes());
        assert!(decode_diag_response(&zero_op_ok).is_none());
        assert!(decode_diag_response_for_request(&resp, DIAG_OP_PING, 101).is_none());
        assert!(decode_diag_response_for_request(&resp, DIAG_OP_WRITE, 202).is_none());
        assert!(decode_diag_response(&resp[..DIAG_RESP_HEADER_LEN - 1]).is_none());
    }
}
