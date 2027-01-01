// SPDX-License-Identifier: GPL-2.0-or-later
#![no_std]
#![deny(unsafe_op_in_unsafe_fn)]

//! Shared `#![no_std]`, allocation-free Kernel/Userspace wire ABI (`v1`, experimental).
//!
//! Contains only items that genuinely cross the Ring 0 / Ring 3 boundary:
//! - versioned syscall numbers, error codes, flags, and wait/transfer/outcome scalars;
//! - fixed-layout `#[repr(C)]` wire structs with compile-time size/alignment/offset checks;
//! - pure bounded validators and diagnostic IPC protocol codecs.
//!
//! Does not expose Kernel internals, Handle/Capability encodings, or authority implementation.
//! Stability note: ABI `v1` remains experimental (`ABI-002`) until explicitly stabilized.

#[cfg(test)]
extern crate std;

pub mod console;
pub mod diag;
pub mod syscall;

mod private {
    pub trait Sealed {}
}

/// Marker trait for fixed-layout, zero-implicit-padding `#[repr(C)]` ABI structs
/// whose every bit pattern is valid and initialized.
///
/// # Safety
/// Implementors must be `#[repr(C)]`, `Copy`, have no uninitialized padding bytes
/// (all padding represented as explicit zero-initialized integer/byte fields), and
/// have no invalid bit patterns.
pub unsafe trait AbiPod: Copy + private::Sealed {}

/// Reinterprets an initialized [`AbiPod`] value as its exact wire byte representation.
pub fn as_bytes<T: AbiPod>(val: &T) -> &[u8] {
    // SAFETY: `T: AbiPod` guarantees no uninitialized padding bytes exist in `T`.
    unsafe {
        core::slice::from_raw_parts((val as *const T) as *const u8, core::mem::size_of::<T>())
    }
}

/// Copies an exact-sized byte slice into an [`AbiPod`] value.
pub fn from_bytes<T: AbiPod>(bytes: &[u8]) -> Result<T, u64> {
    if bytes.len() != core::mem::size_of::<T>() {
        return Err(syscall::ERR_INVALID_ARG);
    }
    let mut out = core::mem::MaybeUninit::<T>::uninit();
    // SAFETY: `bytes.len() == size_of::<T>()` and `T: AbiPod` accepts every bit pattern.
    unsafe {
        core::ptr::copy_nonoverlapping(bytes.as_ptr(), out.as_mut_ptr() as *mut u8, bytes.len());
        Ok(out.assume_init())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diag::{
        DIAG_MSG_KIND_REQUEST, DIAG_OP_PING, DIAG_OP_WRITE, DIAG_PROTO_MAGIC, DIAG_PROTO_VERSION_1,
        DIAG_REQ_FLAG_NONE, DIAG_REQ_HEADER_LEN, DIAG_RESP_FLAG_EFFECT_COMMITTED,
        DIAG_RESP_FLAG_NONE, DIAG_RESP_HEADER_LEN, DIAG_STATUS_MALFORMED, DIAG_STATUS_OK,
        DIAG_STATUS_UNSUPPORTED, DiagRequestHeader, DiagResponseHeader, decode_request,
        decode_response, decode_response_for_request, encode_request, encode_request_with_version,
        encode_response,
    };
    use crate::syscall::*;

    #[test]
    fn abi_pod_roundtrip_and_length_rejection() {
        let info = UserAbiInfo {
            size: 16,
            version: ABI_VERSION_1,
            features: 0x0102_0304_0506_0708,
        };
        let bytes = as_bytes(&info);
        assert_eq!(bytes.len(), 16);
        assert_eq!(from_bytes::<UserAbiInfo>(bytes), Ok(info));
        assert_eq!(
            from_bytes::<UserAbiInfo>(&bytes[..15]),
            Err(ERR_INVALID_ARG)
        );
        assert_eq!(from_bytes::<UserAbiInfo>(&[0u8; 17]), Err(ERR_INVALID_ARG));

        let req = UserIpcSendReq {
            size: 192,
            version: ABI_VERSION_1,
            flags: IPC_REQ_FLAG_HAS_DEADLINE,
            payload_len: 4,
            msg_tag: 0xCAFE,
            request_cookie: 0x55,
            deadline_ns: 999,
            cap_handle: 0,
            cap_token: 0,
            transfer_mode: IPC_TRANSFER_MODE_NONE,
            reserved: 0,
            payload: [0u8; MAX_ABI_INLINE_PAYLOAD],
        };
        let rbytes = as_bytes(&req);
        assert_eq!(rbytes.len(), 192);
        assert_eq!(from_bytes::<UserIpcSendReq>(rbytes), Ok(req));

        let dh = DiagRequestHeader {
            magic: DIAG_PROTO_MAGIC,
            version: DIAG_PROTO_VERSION_1,
            msg_kind: DIAG_MSG_KIND_REQUEST,
            op: DIAG_OP_PING,
            flags: DIAG_REQ_FLAG_NONE,
            request_id: 7,
            payload_len: 0,
        };
        assert_eq!(from_bytes::<DiagRequestHeader>(as_bytes(&dh)).unwrap(), dh);

        let rh = DiagResponseHeader {
            magic: DIAG_PROTO_MAGIC,
            version: DIAG_PROTO_VERSION_1,
            msg_kind: 2,
            op: DIAG_OP_WRITE,
            flags: DIAG_RESP_FLAG_EFFECT_COMMITTED,
            request_id: 7,
            status: DIAG_STATUS_OK,
            detail_code: 12,
        };
        assert_eq!(from_bytes::<DiagResponseHeader>(as_bytes(&rh)).unwrap(), rh);
    }

    #[test]
    fn syscall_validators_enforce_bounds_and_versions() {
        assert_eq!(MAX_DIAG_WRITE_LEN, MAX_ABI_INLINE_PAYLOAD);
        assert_eq!(WAIT_COND_READABLE, 0);
        assert_eq!(WAIT_COND_WRITABLE, 1);
        assert_eq!(WAIT_COND_COMPLETION, 2);

        let bi = UserBootInfo {
            size: 64,
            version: ABI_VERSION_1,
            abi_version: ABI_VERSION_1,
            flags: 0,
            diag_handle: 0,
            diag_cap: 0,
            ipc_ep_handle: 0,
            ipc_ep_cap: 0,
            heap_base: 0,
            reserved: 0,
        };
        assert_eq!(validate_boot_info(&bi), Ok(()));
        assert_eq!(
            validate_boot_info(&UserBootInfo { size: 63, ..bi }),
            Err(ERR_INVALID_ARG)
        );
        assert_eq!(
            validate_boot_info(&UserBootInfo {
                abi_version: 2,
                ..bi
            }),
            Err(ERR_INVALID_ARG)
        );

        let tok = UserCompletionToken {
            size: 24,
            version: ABI_VERSION_1,
            token_lo: 1,
            token_hi: 2,
        };
        assert_eq!(validate_completion_token(&tok), Ok(()));
        assert_eq!(
            validate_completion_token(&UserCompletionToken { token_lo: 0, ..tok }),
            Err(ERR_INVALID_ARG)
        );

        let req = UserIpcSendReq {
            size: 192,
            version: ABI_VERSION_1,
            flags: 0,
            payload_len: MAX_ABI_INLINE_PAYLOAD as u32,
            msg_tag: 0,
            request_cookie: 0,
            deadline_ns: 0,
            cap_handle: 0,
            cap_token: 0,
            transfer_mode: IPC_TRANSFER_MODE_DERIVE,
            reserved: 0,
            payload: [0u8; MAX_ABI_INLINE_PAYLOAD],
        };
        assert_eq!(validate_ipc_send_req(&req), Ok(()));
        assert_eq!(
            validate_ipc_send_req(&UserIpcSendReq { reserved: 1, ..req }),
            Err(ERR_INVALID_ARG)
        );
        assert_eq!(
            validate_ipc_send_req(&UserIpcSendReq {
                flags: 1 << 8,
                ..req
            }),
            Err(ERR_INVALID_ARG)
        );
        assert_eq!(
            validate_ipc_send_req(&UserIpcSendReq {
                payload_len: (MAX_ABI_INLINE_PAYLOAD + 1) as u32,
                ..req
            }),
            Err(ERR_INVALID_ARG)
        );
        assert_eq!(
            validate_ipc_send_req(&UserIpcSendReq {
                transfer_mode: 3,
                ..req
            }),
            Err(ERR_INVALID_ARG)
        );
    }

    #[test]
    fn diag_codec_roundtrip_and_rejection() {
        let mut buf = [0u8; MAX_ABI_INLINE_PAYLOAD];
        let n = encode_request(DIAG_OP_WRITE, DIAG_REQ_FLAG_NONE, 42, b"hello", &mut buf).unwrap();
        assert_eq!(n, DIAG_REQ_HEADER_LEN + 5);
        let dec = decode_request(&buf[..n]).unwrap();
        assert_eq!(dec.header.op, DIAG_OP_WRITE);
        assert_eq!(dec.header.request_id, 42);
        assert_eq!(dec.payload, b"hello");

        let nv =
            encode_request_with_version(99, DIAG_OP_PING, DIAG_REQ_FLAG_NONE, 1, b"", &mut buf)
                .unwrap();
        assert_eq!(
            decode_request(&buf[..nv]).unwrap_err().status(),
            DIAG_STATUS_UNSUPPORTED
        );

        let mut bad = buf;
        bad[0] ^= 0xFF;
        assert_eq!(
            decode_request(&bad[..nv]).unwrap_err().status(),
            DIAG_STATUS_MALFORMED
        );

        let n_empty = encode_request(DIAG_OP_WRITE, DIAG_REQ_FLAG_NONE, 7, b"", &mut buf).unwrap();
        assert_eq!(
            decode_request(&buf[..n_empty]).unwrap_err().status(),
            DIAG_STATUS_MALFORMED
        );

        let rn = encode_response(
            DIAG_OP_WRITE,
            DIAG_RESP_FLAG_EFFECT_COMMITTED,
            42,
            DIAG_STATUS_OK,
            5,
            &mut buf,
        );
        assert_eq!(rn, DIAG_RESP_HEADER_LEN);
        let resp = decode_response_for_request(&buf[..rn], DIAG_OP_WRITE, 42).unwrap();
        assert_eq!(resp.status, DIAG_STATUS_OK);
        assert_eq!(resp.detail_code, 5);
        assert!(decode_response_for_request(&buf[..rn], DIAG_OP_PING, 42).is_none());
        assert!(decode_response(&buf[..rn - 1]).is_none());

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
