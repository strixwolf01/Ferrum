// SPDX-License-Identifier: GPL-2.0-or-later

//! Bounded, versioned WP-11 diagnostic service IPC protocol (`v1`),
//! re-exported from `ferrum-abi`.

pub use ferrum_abi::diag::{
    DIAG_MAX_REQ_PAYLOAD, DIAG_MAX_RESP_PAYLOAD, DIAG_MSG_KIND_REQUEST, DIAG_MSG_KIND_RESPONSE,
    DIAG_OP_PING, DIAG_OP_PROBE_DENIED, DIAG_OP_SHUTDOWN, DIAG_OP_WRITE, DIAG_PROTO_MAGIC,
    DIAG_PROTO_VERSION_1, DIAG_REQ_FLAG_NONE, DIAG_REQ_FLAG_USE_FORGED_CAP, DIAG_REQ_HEADER_LEN,
    DIAG_REQ_SUPPORTED_FLAGS, DIAG_RESP_FLAG_EFFECT_COMMITTED, DIAG_RESP_FLAG_NONE,
    DIAG_RESP_HEADER_LEN, DIAG_RESP_SUPPORTED_FLAGS, DIAG_STATUS_DENIED, DIAG_STATUS_MALFORMED,
    DIAG_STATUS_OK, DIAG_STATUS_OP_FAILED, DIAG_STATUS_PEER_LOST, DIAG_STATUS_UNSUPPORTED,
    DecodedDiagRequest, DiagDecodeError, DiagRequestHeader, DiagResponseHeader, decode_request,
    decode_response, decode_response_for_request, encode_request, encode_request_with_version,
    encode_response, is_supported_op, is_supported_status,
};
