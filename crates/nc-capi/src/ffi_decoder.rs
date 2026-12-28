//! The `extern "C"` decoder functions beyond decoding itself, declared in
//! `include/nanocodec.h`: the limits a decoder keeps to. Each checks its
//! pointers and calls [`crate::receiver`]; nothing here decides anything.
//! Panics are caught ([`guarded`]).

#![allow(
    unsafe_code,
    reason = "the C ABI: raw pointers from the caller (CLAUDE.md allows unsafe in nc-capi)"
)]

use nc_decoder::DecodeLimits;

use crate::ffi::{NcDecoder, NcStatus, guarded, latched};

/// `nc_decode_limits`; 0 in a field: the codec's own bound.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct NcDecodeLimits {
    /// Most luma samples of a coded picture.
    pub picture_samples: u64,
    /// Most bytes for pictures and per-block state.
    pub memory: u64,
    /// Most earlier frames held while one is decoded.
    pub kept_frames: u32,
}

impl From<NcDecodeLimits> for DecodeLimits {
    fn from(limits: NcDecodeLimits) -> Self {
        Self {
            picture_samples: (limits.picture_samples != 0).then_some(limits.picture_samples),
            memory: (limits.memory != 0).then_some(limits.memory),
            kept_frames: (limits.kept_frames != 0).then_some(limits.kept_frames as usize),
        }
    }
}

/// Keep to `*limits` from the next packet on.
///
/// # Safety
///
/// `decoder` and `limits` must be null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nc_decoder_set_limits(
    decoder: *mut NcDecoder,
    limits: *const NcDecodeLimits,
) -> NcStatus {
    guarded(|| {
        // SAFETY: the caller guarantees both are null or valid.
        let (Some(decoder), Some(limits)) = (unsafe { (decoder.as_mut(), limits.as_ref()) }) else {
            return NcStatus::InvalidArgument;
        };
        latched(
            decoder,
            |d| &mut d.failed,
            |d| {
                d.receiver.set_limits((*limits).into());
                NcStatus::Ok
            },
        )
    })
}
