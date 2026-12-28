//! The `extern "C"` functions declared in `include/nanocodec.h`.
//!
//! Each function checks its pointers, turns caller memory into borrowed
//! Rust views and calls [`Session`]; nothing here decides anything. Panics
//! never cross the ABI: they are caught and reported as
//! [`NcStatus::Internal`].

#![allow(
    unsafe_code,
    reason = "the C ABI: raw pointers from the caller (CLAUDE.md allows unsafe in nc-capi)"
)]

use std::ffi::{CStr, c_char};
use std::panic::{AssertUnwindSafe, catch_unwind};

use nc_common::outcome::{FrameOutcome, FreezeReason};
use nc_common::{NV12_CHROMA_BYTES, PlaneIndex, PlaneView, RawFrame, chroma_len};
use nc_encoder::{
    Codec, FrameRate, FrameType, LayerFrameMetadata, MAX_PACKET_LOSS_RATE, MAX_TEMPORAL_LAYERS,
    ParamOverrides, StreamSignal,
};

use crate::receiver::{Receiver, Shown};
use crate::session::{
    Session, SessionConfig, SessionError, colour_info, default_quantizer, timing_signal,
};

/// `nc_status`: the result of every call.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NcStatus {
    /// Success.
    Ok = 0,
    /// A null pointer, unknown enum value or invalid number.
    InvalidArgument = -1,
    /// The engine rejected the configuration.
    Config = -2,
    /// The frame does not match the configured size or layout.
    Frame = -3,
    /// Invalid rate-control settings.
    RateControl = -4,
    /// An internal error (a caught panic); the encoder must be destroyed.
    Internal = -5,
    /// A malformed RTP packet, or a unit its payload format cannot carry.
    Rtp = -6,
}

impl From<SessionError> for NcStatus {
    fn from(e: SessionError) -> Self {
        match e {
            SessionError::Config(_) => Self::Config,
            SessionError::RateControl(_) => Self::RateControl,
            SessionError::Frame => Self::Frame,
        }
    }
}

/// `NcEncoderConfig::temporal_layers` value for the codec's own temporal
/// structure (no layer count asked for).
const OWN_STRUCTURE: u32 = 0;

/// `nc_codec`.
pub const NC_CODEC_H264: u32 = 0;
/// `nc_codec`.
pub const NC_CODEC_HEVC: u32 = 1;
/// `nc_codec`.
pub const NC_CODEC_AV1: u32 = 2;
/// `nc_codec`.
pub const NC_CODEC_VP9: u32 = 3;
/// `nc_pixel_format`: Y, Cb, Cr planes.
pub const NC_FORMAT_I420: u32 = 0;
/// `nc_pixel_format`: Y, Cr, Cb planes.
pub const NC_FORMAT_YV12: u32 = 1;
/// `nc_pixel_format`: Y plane, interleaved Cb/Cr plane.
pub const NC_FORMAT_NV12: u32 = 2;

/// `nc_param`: one heuristic parameter override (`nanocodec params`).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct NcParam {
    /// NUL-terminated name, e.g. `"scene.detect"`.
    pub name: *const c_char,
    /// Value.
    pub value: f32,
}

/// `nc_encoder_config`.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct NcEncoderConfig {
    /// `nc_codec`.
    pub codec: u32,
    /// Visible width (even).
    pub width: u32,
    /// Visible height (even).
    pub height: u32,
    /// Nominal frame rate numerator.
    pub fps_num: u32,
    /// Nominal frame rate denominator.
    pub fps_den: u32,
    /// Fixed quantizer, or the rate controller's seed (QP; AV1 qindex).
    pub quantizer: u32,
    /// Frames between key frames.
    pub intra_period: u32,
    /// Temporal layers: 0 = the codec's own structure (the default; H.264
    /// codes gated L1T3), 1 = flat, 2 = fixed L1T2, 3 = fixed L1T3.
    pub temporal_layers: u32,
    /// Frames per intra-refresh sweep; 0 = periodic key frames.
    pub intra_refresh_period: u32,
    /// Frames between long-term reference marks; 0 = none (AV1 so far).
    pub ltr_interval: u32,
    /// Target bitrate in kbps; 0 = fixed quantizer.
    pub target_kbps: u32,
    /// Peak bitrate in kbps; 0 = twice the target.
    pub peak_kbps: u32,
    /// Rate-control buffer in ms; 0 = default (1000).
    pub buffer_ms: u32,
    /// Non-zero: drop frames rather than overflow the buffer.
    pub frame_drop: u8,
    /// Non-zero: never pass one buffer (re-code at 1.0 buffers, a hard VBV).
    pub strict_buffer: u8,
    /// Colour primaries, transfer, matrix code points (ISO/IEC 23091-2);
    /// all zero = unsignalled.
    pub colour: [u8; 3],
    /// Non-zero: full-range samples.
    pub full_range: u8,
    /// Header timing: 0 nominal, 1 constant, 2 variable frame rate.
    pub timing: u8,
    /// Non-zero: AV1 film grain synthesis; other codecs reject it
    /// (`NC_ERROR_CONFIG`).
    pub film_grain: u8,
    /// Film grain strength relative to the measured source noise; 0 = the
    /// default.
    pub film_grain_strength: f32,
    /// Non-zero: the still-camera noise handling over the preset
    /// (`nc_encoder::still_camera_params`); `params` still win.
    pub still_camera: u8,
    /// Psychovisual RD strength (`psy.rd_strength`, 0-8); 0 = off, the
    /// default. It wins over a `psy.rd_strength` entry in `params`.
    pub psy_rd: f32,
}

/// `nc_frame`: one borrowed input frame.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct NcFrame {
    /// `nc_pixel_format`.
    pub format: u32,
    /// Plane pointers in the format's order (NV12: two).
    pub planes: [*const u8; 3],
    /// Bytes between rows of each plane.
    pub strides: [usize; 3],
    /// Capture time in microseconds, used when `has_timestamp` is non-zero.
    pub timestamp_us: i64,
    /// Non-zero: `timestamp_us` is valid.
    pub has_timestamp: u8,
}

/// `nc_packet`: one coded frame, borrowed from the encoder until its next call.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct NcPacket {
    /// Bitstream bytes (Annex-B access unit or AV1 temporal unit); null
    /// when `size` is 0.
    pub data: *const u8,
    /// Byte count; 0 for a dropped frame.
    pub size: usize,
    /// Coded-frame index.
    pub index: u64,
    /// Capture time in microseconds.
    pub timestamp_us: i64,
    /// Non-zero for a key (IDR) frame.
    pub keyframe: u8,
    /// Temporal layer (0 = base).
    pub temporal_layer: u8,
    /// Non-zero: no frame to send (rate control dropped it, or it would not
    /// have changed the picture and the decoder keeps showing the last one).
    pub dropped: u8,
    /// Frame quantizer.
    pub quantizer: u32,
}

/// `nc_layer_frame`: one spatial-layer picture entry in the latest packet.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NcLayerFrame {
    /// Spatial layer (`0` = base `S0`, `1` = `S1`, `2` = `S2`).
    pub spatial_id: u8,
    /// Temporal layer (`0..=2`).
    pub temporal_layer: u8,
    /// Non-zero when droppable without breaking its spatial layer's reference chain.
    pub droppable: u8,
    /// Non-zero when this layer picture predicts from `spatial_id - 1` in this packet.
    pub inter_layer_ref: u8,
    /// Bit `i` is `1` when operating point `i` includes this layer picture.
    pub operating_point_mask: u32,
    /// Visible width of this layer picture.
    pub width: u32,
    /// Visible height of this layer picture.
    pub height: u32,
    /// Start offset in `nc_packet.data`.
    pub byte_offset: usize,
    /// Byte length of this layer frame.
    pub byte_len: usize,
    /// Layer frame quantizer.
    pub quantizer: u32,
}

/// `nc_decode_outcome`: decoded; the picture is new.
pub const NC_DECODED: u32 = 0;
/// `nc_decode_outcome`: frozen, a reference is missing (an earlier frame
/// was lost or refused).
pub const NC_FROZEN_MISSING_REFERENCE: u32 = 1;
/// `nc_decode_outcome`: frozen, no key frame decoded yet.
pub const NC_FROZEN_MISSING_KEY: u32 = 2;
/// `nc_decode_outcome`: frozen, the packet is malformed or truncated.
pub const NC_FROZEN_CORRUPT: u32 = 3;
/// Frozen: beyond the limits of `nc_decoder_set_limits`.
pub const NC_FROZEN_LIMIT: u32 = 4;

/// `nc_decode_result`: one packet's outcome.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct NcDecodeResult {
    /// `nc_decode_outcome`.
    pub outcome: u32,
    /// When frozen: the coded-frame index to pass to
    /// `nc_encoder_report_loss` (the missing reference if the caller's
    /// dependency list named it, else the refused frame itself).
    pub report_index: u64,
}

impl From<FrameOutcome> for NcDecodeResult {
    fn from(outcome: FrameOutcome) -> Self {
        match outcome {
            FrameOutcome::Decoded => Self::default(),
            FrameOutcome::Frozen { reason, report } => Self {
                outcome: match reason {
                    FreezeReason::MissingReference => NC_FROZEN_MISSING_REFERENCE,
                    FreezeReason::MissingKey => NC_FROZEN_MISSING_KEY,
                    FreezeReason::Corrupt => NC_FROZEN_CORRUPT,
                    FreezeReason::LimitExceeded => NC_FROZEN_LIMIT,
                },
                report_index: report.unwrap_or_default(),
            },
        }
    }
}

/// `nc_picture`: the decoder's picture on screen, borrowed until the next
/// call on the decoder. 8-bit 4:2:0, planes Y, Cb, Cr.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct NcPicture {
    /// Plane pointers.
    pub planes: [*const u8; 3],
    /// Bytes between rows of each plane.
    pub strides: [usize; 3],
    /// Luma width.
    pub width: u32,
    /// Luma height.
    pub height: u32,
    /// The `index` its packet was decoded with.
    pub index: u64,
}

impl NcPicture {
    /// No picture.
    const NONE: Self = Self {
        planes: [std::ptr::null(); 3],
        strides: [0; 3],
        width: 0,
        height: 0,
        index: 0,
    };

    /// `shown`, borrowed by the caller.
    fn lent(shown: &Shown) -> Self {
        let view = |plane| shown.picture.plane(plane).view();
        Self {
            planes: PlaneIndex::ALL.map(|plane| view(plane).data().as_ptr()),
            strides: PlaneIndex::ALL.map(|plane| view(plane).stride()),
            // Every codec's picture size fits 16 bits or is far below 32.
            width: shown.picture.width() as u32,
            height: shown.picture.height() as u32,
            index: shown.index,
        }
    }
}

/// `nc_decoder`: opaque to C.
#[derive(Debug)]
pub struct NcDecoder {
    pub(crate) receiver: Receiver,
    /// A call panicked: the state may be half updated ([`latched`]).
    pub(crate) failed: bool,
}

/// `nc_encoder`: opaque to C.
#[derive(Debug)]
pub struct NcEncoder {
    pub(crate) session: Session,
    layers: Vec<NcLayerFrame>,
    references: Vec<u64>,
    /// A call panicked: the state may be half updated ([`latched`]).
    failed: bool,
}

impl NcEncoder {
    /// The session's packet for the caller, with what its sidecar calls return.
    fn lend_packet(&mut self) -> NcPacket {
        let unit = self.session.packet();
        let shows = &unit.shows;
        self.references.clone_from(&unit.references);
        self.layers = unit.layers.iter().map(NcLayerFrame::from).collect();
        let empty = unit.data.is_empty();
        NcPacket {
            data: if empty {
                std::ptr::null()
            } else {
                unit.data.as_ptr()
            },
            size: unit.data.len(),
            index: shows.index,
            timestamp_us: shows.timestamp_us,
            keyframe: u8::from(shows.frame_type == FrameType::Key && !empty),
            temporal_layer: shows.temporal_layer,
            dropped: u8::from(shows.dropped || shows.held),
            quantizer: shows.quantizer,
        }
    }
}

impl From<&LayerFrameMetadata> for NcLayerFrame {
    fn from(l: &LayerFrameMetadata) -> Self {
        Self {
            spatial_id: l.spatial_id,
            temporal_layer: l.temporal_layer,
            droppable: u8::from(l.droppable),
            inter_layer_ref: u8::from(l.inter_layer_ref),
            operating_point_mask: l.operating_point_mask,
            width: l.width as u32,
            height: l.height as u32,
            byte_offset: l.byte_offset,
            byte_len: l.byte_len,
            quantizer: l.quantizer,
        }
    }
}

/// Run `body`, turning a panic into [`NcStatus::Internal`].
pub(crate) fn guarded(body: impl FnOnce() -> NcStatus) -> NcStatus {
    catch_unwind(AssertUnwindSafe(body)).unwrap_or(NcStatus::Internal)
}

/// Run `body` on an object unless an earlier call on it panicked, and
/// remember a panic in this one: its state may be half updated, so every
/// later call returns [`NcStatus::Internal`] until the caller destroys it.
pub(crate) fn latched<T>(
    object: &mut T,
    failed: impl Fn(&mut T) -> &mut bool,
    body: impl FnOnce(&mut T) -> NcStatus,
) -> NcStatus {
    if *failed(object) {
        return NcStatus::Internal;
    }
    catch_unwind(AssertUnwindSafe(|| body(object))).unwrap_or_else(|_| {
        *failed(object) = true;
        NcStatus::Internal
    })
}

/// A deliberate panic inside [`guarded`]: `tools/ci/capi_check.sh` calls it
/// from C to check that a panic comes back as [`NcStatus::Internal`] in the
/// `capi` profile instead of aborting. Only with the `panic-probe` feature.
#[cfg(feature = "panic-probe")]
#[unsafe(no_mangle)]
pub extern "C" fn nc_debug_panic() -> NcStatus {
    guarded(|| panic!("nc_debug_panic: deliberate panic for the C API check"))
}

/// Run `body` on the session of `encoder`, [`guarded`]; no encoder (a
/// null pointer) is [`NcStatus::InvalidArgument`].
fn with_session(
    encoder: Option<&mut NcEncoder>,
    body: impl FnOnce(&mut Session) -> NcStatus,
) -> NcStatus {
    match encoder {
        Some(encoder) => latched(encoder, |e| &mut e.failed, |e| body(&mut e.session)),
        None => NcStatus::InvalidArgument,
    }
}

/// The status of a session call that returns nothing on success.
fn status_of(result: Result<(), SessionError>) -> NcStatus {
    result.map_or_else(NcStatus::from, |()| NcStatus::Ok)
}

/// Fill `config` with defaults for `codec`: 30 fps, the CLI's starting
/// quantizer, a key frame every 300 frames, fixed quantizer.
///
/// # Safety
///
/// `config` must be null or point to writable memory for one config.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nc_encoder_config_default(
    config: *mut NcEncoderConfig,
    code: u32,
    width: u32,
    height: u32,
) -> NcStatus {
    guarded(|| {
        let Some(codec) = codec_from(code) else {
            return NcStatus::InvalidArgument;
        };
        // SAFETY: the caller guarantees `config` is null or valid for writes.
        let Some(config) = (unsafe { config.as_mut() }) else {
            return NcStatus::InvalidArgument;
        };
        let defaults = SessionConfig::new(codec, 0, 0);
        *config = NcEncoderConfig {
            codec: code,
            width,
            height,
            fps_num: defaults.frame_rate.num,
            fps_den: defaults.frame_rate.den,
            quantizer: default_quantizer(codec),
            intra_period: defaults.intra_period,
            temporal_layers: defaults.temporal_layers.map_or(OWN_STRUCTURE, u32::from),
            intra_refresh_period: 0,
            ltr_interval: 0,
            target_kbps: 0,
            peak_kbps: 0,
            buffer_ms: 0,
            frame_drop: 0,
            strict_buffer: 0,
            colour: [0; 3],
            full_range: 0,
            timing: 0,
            film_grain: 0,
            film_grain_strength: 0.0,
            still_camera: 0,
            psy_rd: 0.0,
        };
        NcStatus::Ok
    })
}

/// Create an encoder; `params` (`param_count` entries, may be null when 0)
/// override heuristic parameters. On success `*out` owns the encoder;
/// release it with [`nc_encoder_destroy`].
///
/// # Safety
///
/// `config` and `out` must be valid; `params` must point to `param_count`
/// entries whose names are NUL-terminated strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nc_encoder_create(
    config: *const NcEncoderConfig,
    params: *const NcParam,
    param_count: usize,
    out: *mut *mut NcEncoder,
) -> NcStatus {
    guarded(|| {
        // SAFETY: the caller guarantees both are null or valid.
        let (Some(config), Some(out)) = (unsafe { config.as_ref() }, unsafe { out.as_mut() })
        else {
            return NcStatus::InvalidArgument;
        };
        // SAFETY: the caller guarantees `param_count` entries at a non-null `params`.
        let Some(params) = (unsafe { slice(params, param_count) }) else {
            return NcStatus::InvalidArgument;
        };
        let Some(session_config) = session_config(config, params) else {
            return NcStatus::InvalidArgument;
        };
        match Session::new(&session_config) {
            Ok(session) => {
                *out = Box::into_raw(Box::new(NcEncoder {
                    session,
                    layers: Vec::new(),
                    references: Vec::new(),
                    failed: false,
                }));
                NcStatus::Ok
            }
            Err(e) => e.into(),
        }
    })
}

/// Create a decoder for `codec` (`nc_codec`); release it with
/// [`nc_decoder_destroy`].
///
/// # Safety
///
/// `out` must be valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nc_decoder_create(codec: u32, out: *mut *mut NcDecoder) -> NcStatus {
    guarded(|| {
        // SAFETY: the caller guarantees `out` is null or valid.
        let Some(out) = (unsafe { out.as_mut() }) else {
            return NcStatus::InvalidArgument;
        };
        let Some(receiver) = codec_from(codec).and_then(Receiver::new) else {
            return NcStatus::InvalidArgument;
        };
        *out = Box::into_raw(Box::new(NcDecoder {
            receiver,
            failed: false,
        }));
        NcStatus::Ok
    })
}

/// Destroy a decoder (null is ignored).
///
/// # Safety
///
/// `decoder` must come from [`nc_decoder_create`] and not be used again.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nc_decoder_destroy(decoder: *mut NcDecoder) {
    if !decoder.is_null() {
        // SAFETY: created by `Box::into_raw` in `nc_decoder_create`, and the
        // caller hands back ownership.
        drop(unsafe { Box::from_raw(decoder) });
    }
}

/// Select the scalable operating point (`0..=31` on AV1, e.g. `0..=8` in `L3T3`;
/// `0..=2` on VP9).
///
/// # Safety
///
/// `decoder` must be null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nc_decoder_set_operating_point(
    decoder: *mut NcDecoder,
    operating_point: u8,
) -> NcStatus {
    guarded(|| {
        // SAFETY: the caller guarantees `decoder` is null or valid.
        let Some(decoder) = (unsafe { decoder.as_mut() }) else {
            return NcStatus::InvalidArgument;
        };
        latched(
            decoder,
            |d| &mut d.failed,
            |d| match d.receiver.set_operating_point(operating_point) {
                Ok(()) => NcStatus::Ok,
                Err(_) => NcStatus::InvalidArgument,
            },
        )
    })
}

/// Decode coded frame `index` (`nc_packet.index`) of `size` bytes into
/// `*result`. `references` (`reference_count` entries, may be null when 0)
/// is the transport's dependency signal when the caller has it. A frozen
/// outcome is not an error (`NC_OK`): the picture stays the last good one.
///
/// # Safety
///
/// `decoder` and `result` must be valid; `data` must cover `size` bytes and
/// `references` `reference_count` entries.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nc_decoder_decode(
    decoder: *mut NcDecoder,
    data: *const u8,
    size: usize,
    index: u64,
    references: *const u64,
    reference_count: usize,
    result: *mut NcDecodeResult,
) -> NcStatus {
    // SAFETY: the caller's guarantees are those of `decode`.
    unsafe {
        decode(
            decoder,
            (data, size),
            (index, true),
            (references, reference_count),
            result,
        )
    }
}

/// [`nc_decoder_decode`] for a packet needed only for later ones: its picture is
/// never ready, and only the work that later pictures depend on is done.
///
/// # Safety
///
/// As [`nc_decoder_decode`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nc_decoder_decode_unshown(
    decoder: *mut NcDecoder,
    data: *const u8,
    size: usize,
    index: u64,
    references: *const u64,
    reference_count: usize,
    result: *mut NcDecodeResult,
) -> NcStatus {
    // SAFETY: the caller's guarantees are those of `decode`.
    unsafe {
        decode(
            decoder,
            (data, size),
            (index, false),
            (references, reference_count),
            result,
        )
    }
}

/// Decode a packet with its index and whether its picture is shown.
///
/// # Safety
///
/// `decoder` and `result` must be null or valid; `data` and `references` must
/// cover their counts.
unsafe fn decode(
    decoder: *mut NcDecoder,
    (data, size): (*const u8, usize),
    picture: (u64, bool),
    (references, reference_count): (*const u64, usize),
    result: *mut NcDecodeResult,
) -> NcStatus {
    guarded(|| {
        // SAFETY: the caller guarantees both are null or valid.
        let (Some(decoder), Some(result)) =
            (unsafe { decoder.as_mut() }, unsafe { result.as_mut() })
        else {
            return NcStatus::InvalidArgument;
        };
        // SAFETY: the caller guarantees each array covers its count.
        let (Some(packet), Some(references)) = (unsafe { slice(data, size) }, unsafe {
            slice(references, reference_count)
        }) else {
            return NcStatus::InvalidArgument;
        };
        latched(
            decoder,
            |d| &mut d.failed,
            |d| {
                *result = d.receiver.decode(packet, picture, references).into();
                NcStatus::Ok
            },
        )
    })
}

/// The picture on screen (the newest one shown), borrowed until the next
/// call on `decoder`; `NC_ERROR_FRAME` before the first decoded picture.
///
/// # Safety
///
/// `decoder` and `picture` must be valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nc_decoder_picture(
    decoder: *const NcDecoder,
    picture: *mut NcPicture,
) -> NcStatus {
    guarded(|| {
        // SAFETY: the caller guarantees both are null or valid.
        let (Some(decoder), Some(out)) = (unsafe { decoder.as_ref() }, unsafe { picture.as_mut() })
        else {
            return NcStatus::InvalidArgument;
        };
        let Some(shown) = decoder.receiver.picture() else {
            return NcStatus::Frame;
        };
        *out = NcPicture::lent(shown);
        NcStatus::Ok
    })
}

/// The next picture in display order that the last [`nc_decoder_decode`] or
/// [`nc_decoder_release`] made ready, borrowed until the next call on `decoder`;
/// `width` 0 when there is none.
///
/// # Safety
///
/// `decoder` and `picture` must be null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nc_decoder_next_picture(
    decoder: *mut NcDecoder,
    picture: *mut NcPicture,
) -> NcStatus {
    guarded(|| {
        // SAFETY: the caller guarantees both are null or valid.
        let (Some(decoder), Some(out)) = (unsafe { decoder.as_mut() }, unsafe { picture.as_mut() })
        else {
            return NcStatus::InvalidArgument;
        };
        latched(
            decoder,
            |d| &mut d.failed,
            |d| {
                let next = d.receiver.next_picture();
                *out = next.map_or(NcPicture::NONE, NcPicture::lent);
                NcStatus::Ok
            },
        )
    })
}

/// Make the pictures that wait for one shown before them ready for
/// [`nc_decoder_next_picture`]: the stream has ended, or they are due by the
/// caller's clock and the missing one was lost. One that arrives after all is not
/// shown.
///
/// # Safety
///
/// `decoder` must be null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nc_decoder_release(decoder: *mut NcDecoder) -> NcStatus {
    guarded(|| {
        // SAFETY: the caller guarantees `decoder` is null or valid.
        let Some(decoder) = (unsafe { decoder.as_mut() }) else {
            return NcStatus::InvalidArgument;
        };
        latched(
            decoder,
            |d| &mut d.failed,
            |d| {
                d.receiver.release();
                NcStatus::Ok
            },
        )
    })
}

/// Spatial layer id (`0..=2`) of the picture currently on screen (`NC_ERROR_FRAME`
/// before the first decoded picture; `0` on single-layer streams).
///
/// # Safety
///
/// `decoder` and `spatial_id` must be null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nc_decoder_spatial_id(
    decoder: *const NcDecoder,
    spatial_id: *mut u8,
) -> NcStatus {
    guarded(|| {
        // SAFETY: the caller guarantees both pointers are null or valid.
        let (Some(decoder), Some(out)) =
            (unsafe { decoder.as_ref() }, unsafe { spatial_id.as_mut() })
        else {
            return NcStatus::InvalidArgument;
        };
        if decoder.receiver.picture().is_none() {
            return NcStatus::Frame;
        }
        *out = decoder.receiver.spatial_id();
        NcStatus::Ok
    })
}

/// `count` elements at `data` (null allowed when `count` is 0). `None` for a
/// null `data` with elements, or a `count` no allocation can hold (more than
/// `isize::MAX` bytes, `std::slice::from_raw_parts`'s precondition): a C
/// caller passing `(size_t)-1` gets an error, not undefined behaviour.
///
/// # Safety
///
/// A non-null `data` must cover `count` elements.
pub(crate) unsafe fn slice<'a, T>(data: *const T, count: usize) -> Option<&'a [T]> {
    if count == 0 {
        return Some(&[]);
    }
    if data.is_null() || !fits_allocation::<T>(count) {
        return None;
    }
    // SAFETY: non-null, at most `isize::MAX` bytes (checked above) and
    // covering `count` elements (caller guarantee).
    Some(unsafe { std::slice::from_raw_parts(data, count) })
}

/// As [`slice`], to write.
///
/// # Safety
///
/// A non-null `data` must cover `count` bytes that nothing else reads or writes
/// while the slice lives.
pub(crate) unsafe fn slice_mut<'a>(data: *mut u8, count: usize) -> Option<&'a mut [u8]> {
    if count == 0 {
        return Some(&mut []);
    }
    if data.is_null() || !fits_allocation::<u8>(count) {
        return None;
    }
    // SAFETY: non-null, at most `isize::MAX` bytes (checked above) and
    // covering `count` bytes for this slice alone (caller guarantee).
    Some(unsafe { std::slice::from_raw_parts_mut(data, count) })
}

/// Whether `count` elements of `T` fit in one allocation (`isize::MAX` bytes).
fn fits_allocation<T>(count: usize) -> bool {
    count
        .checked_mul(std::mem::size_of::<T>())
        .is_some_and(|bytes| isize::try_from(bytes).is_ok())
}

/// Destroy an encoder (null is ignored).
///
/// # Safety
///
/// `encoder` must come from [`nc_encoder_create`] and not be used again.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nc_encoder_destroy(encoder: *mut NcEncoder) {
    if !encoder.is_null() {
        // SAFETY: created by `Box::into_raw` in `nc_encoder_create`, and the
        // caller hands back ownership.
        drop(unsafe { Box::from_raw(encoder) });
    }
}

/// Encode one frame into `*packet` (borrowed until the next call on this
/// encoder). A dropped or held frame gives `size` 0 and `dropped` 1. With a frame
/// of delay (`structure.delay_frames`) `size` is also 0 while the frame waits for
/// the next, and [`nc_encoder_next_packet`] has the second of two.
///
/// # Safety
///
/// `encoder`, `frame` and `packet` must be valid; each plane pointer must
/// cover its plane's rows at its stride for the configured size.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nc_encoder_encode(
    encoder: *mut NcEncoder,
    frame: *const NcFrame,
    packet: *mut NcPacket,
) -> NcStatus {
    guarded(|| {
        // SAFETY: the caller guarantees all three are null or valid.
        let (Some(encoder), Some(frame), Some(packet)) = (
            unsafe { encoder.as_mut() },
            unsafe { frame.as_ref() },
            unsafe { packet.as_mut() },
        ) else {
            return NcStatus::InvalidArgument;
        };
        latched(
            encoder,
            |e| &mut e.failed,
            |encoder| {
                let (width, height) = encoder.session.size();
                // SAFETY: the caller guarantees the planes cover the frame.
                let Some(raw) = (unsafe { raw_frame(frame, width, height) }) else {
                    return NcStatus::Frame;
                };
                let timestamp = (frame.has_timestamp != 0).then_some(frame.timestamp_us);
                if let Err(e) = encoder.session.encode(&raw, timestamp) {
                    return e.into();
                }
                *packet = encoder.lend_packet();
                NcStatus::Ok
            },
        )
    })
}

/// The next packet that is ready, into `*packet` (borrowed until the next call
/// on this encoder); `size` 0 when none is. Only a stream with a frame of delay
/// (`structure.delay_frames`) ever has a second one.
///
/// # Safety
///
/// `encoder` and `packet` must be null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nc_encoder_next_packet(
    encoder: *mut NcEncoder,
    packet: *mut NcPacket,
) -> NcStatus {
    // SAFETY: the caller guarantees both are null or valid.
    unsafe {
        fetch(encoder, packet, |session| {
            session.next_packet();
        })
    }
}

/// Have `next` choose the session's packet, and lend it as `*packet`.
///
/// # Safety
///
/// `encoder` and `packet` must be null or valid.
unsafe fn fetch(
    encoder: *mut NcEncoder,
    packet: *mut NcPacket,
    next: impl FnOnce(&mut Session),
) -> NcStatus {
    guarded(|| {
        // SAFETY: the caller guarantees both are null or valid.
        let (Some(encoder), Some(packet)) =
            (unsafe { encoder.as_mut() }, unsafe { packet.as_mut() })
        else {
            return NcStatus::InvalidArgument;
        };
        latched(
            encoder,
            |e| &mut e.failed,
            |encoder| {
                next(&mut encoder.session);
                *packet = encoder.lend_packet();
                NcStatus::Ok
            },
        )
    })
}

/// Spatial-layer sidecar entries of the latest packet encoded by
/// [`nc_encoder_encode`], borrowed until the next call on `encoder`.
///
/// # Safety
///
/// `encoder`, `layers` and `count` must be valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nc_encoder_packet_layers(
    encoder: *const NcEncoder,
    layers: *mut *const NcLayerFrame,
    count: *mut usize,
) -> NcStatus {
    // SAFETY: the caller guarantees all three are null or valid.
    let (Some(encoder), Some(layers), Some(count)) = (
        unsafe { encoder.as_ref() },
        unsafe { layers.as_mut() },
        unsafe { count.as_mut() },
    ) else {
        return NcStatus::InvalidArgument;
    };
    *count = encoder.layers.len();
    *layers = if encoder.layers.is_empty() {
        std::ptr::null()
    } else {
        encoder.layers.as_ptr()
    };
    NcStatus::Ok
}

/// Coded-frame indices (`nc_packet.index`) the latest packet encoded by
/// [`nc_encoder_encode`] predicts from (none, and a null pointer, on key,
/// intra-only, dropped or held packets and after [`nc_encoder_flush`]),
/// borrowed until the next call on `encoder`.
///
/// # Safety
///
/// `encoder`, `references` and `count` must be null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nc_encoder_packet_references(
    encoder: *const NcEncoder,
    references: *mut *const u64,
    count: *mut usize,
) -> NcStatus {
    // SAFETY: the caller guarantees all three are null or valid.
    let (Some(encoder), Some(references), Some(count)) = (
        unsafe { encoder.as_ref() },
        unsafe { references.as_mut() },
        unsafe { count.as_mut() },
    ) else {
        return NcStatus::InvalidArgument;
    };
    *count = encoder.references.len();
    *references = if encoder.references.is_empty() {
        std::ptr::null()
    } else {
        encoder.references.as_ptr()
    };
    NcStatus::Ok
}

/// Set `*wants` to 1 if the encoder wants the second frame before the
/// first ([`nc_encoder_look_ahead`]), else 0. Only before the first frame,
/// under rate control, for codecs that size the first key from start-up
/// camera motion.
///
/// # Safety
///
/// `encoder` and `wants` must be valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nc_encoder_wants_look_ahead(
    encoder: *const NcEncoder,
    wants: *mut u8,
) -> NcStatus {
    // SAFETY: the caller guarantees both are null or valid.
    let (Some(encoder), Some(wants)) = (unsafe { encoder.as_ref() }, unsafe { wants.as_mut() })
    else {
        return NcStatus::InvalidArgument;
    };
    guarded(|| {
        *wants = u8::from(encoder.session.wants_look_ahead());
        NcStatus::Ok
    })
}

/// Before the first frame: hand over the second frame, which the caller
/// still encodes in turn with [`nc_encoder_encode`]. The encoder copies it.
///
/// # Safety
///
/// `encoder` and `next` must be valid; each plane pointer must cover its
/// plane's rows at its stride for the configured size.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nc_encoder_look_ahead(
    encoder: *mut NcEncoder,
    next: *const NcFrame,
) -> NcStatus {
    guarded(|| {
        // SAFETY: the caller guarantees both are null or valid.
        let (Some(encoder), Some(next)) = (unsafe { encoder.as_mut() }, unsafe { next.as_ref() })
        else {
            return NcStatus::InvalidArgument;
        };
        latched(
            encoder,
            |e| &mut e.failed,
            |encoder| {
                let (width, height) = encoder.session.size();
                // SAFETY: the caller guarantees the planes cover the frame.
                let Some(raw) = (unsafe { raw_frame(next, width, height) }) else {
                    return NcStatus::Frame;
                };
                status_of(encoder.session.look_ahead(&raw))
            },
        )
    })
}

/// End of stream: the next packet still to be sent, into `*packet`; call until
/// its `size` is 0. Without a frame of delay the encoder holds no frames (the
/// start-up lookahead only reads one ahead of time) and the first call gives none.
/// A following [`crate::ffi_rtp::nc_rtp_sender_packetize`] sends this packet: after
/// an empty one nothing (the last frame is not sent twice).
///
/// # Safety
///
/// `encoder` and `packet` must be null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nc_encoder_flush(
    encoder: *mut NcEncoder,
    packet: *mut NcPacket,
) -> NcStatus {
    // SAFETY: the caller guarantees both are null or valid.
    unsafe {
        fetch(encoder, packet, |session| {
            session.flush();
        })
    }
}

/// Code the first frame given after this call as a key frame.
///
/// # Safety
///
/// `encoder` must be valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nc_encoder_request_keyframe(encoder: *mut NcEncoder) -> NcStatus {
    // SAFETY: the caller guarantees `encoder` is null or valid.
    with_session(unsafe { encoder.as_mut() }, |session| {
        session.request_keyframe();
        NcStatus::Ok
    })
}

/// Receiver feedback: coded frame `index` (`nc_packet.index`) was decoded.
///
/// # Safety
///
/// `encoder` must be valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nc_encoder_acknowledge(encoder: *mut NcEncoder, index: u64) -> NcStatus {
    // SAFETY: the caller guarantees `encoder` is null or valid.
    with_session(unsafe { encoder.as_mut() }, |session| {
        session.acknowledge(index);
        NcStatus::Ok
    })
}

/// Receiver feedback: coded frame `index` was lost. The next frame predicts
/// from the acknowledged long-term reference, or is a key frame.
///
/// # Safety
///
/// `encoder` must be valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nc_encoder_report_loss(encoder: *mut NcEncoder, index: u64) -> NcStatus {
    // SAFETY: the caller guarantees `encoder` is null or valid.
    with_session(unsafe { encoder.as_mut() }, |session| {
        session.report_loss(index);
        NcStatus::Ok
    })
}

/// Receiver feedback: spatial layer `spatial_id` (`0..=2`) of temporal unit
/// `index` (`nc_packet.index`) was decoded.
///
/// # Safety
///
/// `encoder` must be valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nc_encoder_acknowledge_layer(
    encoder: *mut NcEncoder,
    index: u64,
    spatial_id: u8,
) -> NcStatus {
    // SAFETY: the caller guarantees `encoder` is null or valid.
    with_session(unsafe { encoder.as_mut() }, |session| {
        if usize::from(spatial_id) >= nc_encoder::MAX_SPATIAL_LAYERS {
            return NcStatus::InvalidArgument;
        }
        session.acknowledge_layer(index, spatial_id);
        NcStatus::Ok
    })
}

/// Receiver feedback: spatial layer `spatial_id` (`0..=2`) of temporal unit
/// `index` (`nc_packet.index`) was lost.
///
/// # Safety
///
/// `encoder` must be valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nc_encoder_report_layer_loss(
    encoder: *mut NcEncoder,
    index: u64,
    spatial_id: u8,
) -> NcStatus {
    // SAFETY: the caller guarantees `encoder` is null or valid.
    with_session(unsafe { encoder.as_mut() }, |session| {
        if usize::from(spatial_id) >= nc_encoder::MAX_SPATIAL_LAYERS {
            return NcStatus::InvalidArgument;
        }
        session.report_layer_loss(index, spatial_id);
        NcStatus::Ok
    })
}

/// Change the target bitrate (and peak; 0 = twice the target) from the
/// next frame on, without restarting; also switches a fixed-quantizer
/// encoder to rate control.
///
/// # Safety
///
/// `encoder` must be valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nc_encoder_set_bitrate(
    encoder: *mut NcEncoder,
    target_kbps: u32,
    peak_kbps: u32,
) -> NcStatus {
    // SAFETY: the caller guarantees `encoder` is null or valid.
    with_session(unsafe { encoder.as_mut() }, |session| {
        status_of(session.set_bitrate(target_kbps, peak_kbps))
    })
}

/// Change the target bitrate, peak (0 = twice the target) and buffer
/// (`buffer_ms`, 0 = unchanged) from the next frame on, without restarting;
/// also switches a fixed-quantizer encoder to rate control.
///
/// # Safety
///
/// `encoder` must be valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nc_encoder_set_rate(
    encoder: *mut NcEncoder,
    target_kbps: u32,
    peak_kbps: u32,
    buffer_ms: u32,
) -> NcStatus {
    // SAFETY: the caller guarantees `encoder` is null or valid.
    with_session(unsafe { encoder.as_mut() }, |session| {
        status_of(session.set_rate(target_kbps, peak_kbps, buffer_ms))
    })
}

/// Hold the quality of `quantizer` from the next frame on, at most `max_kbps`
/// over any `window_ms`; `nc_encoder_set_rate` returns to a target rate.
///
/// # Safety
///
/// `encoder` must be valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nc_encoder_set_quality(
    encoder: *mut NcEncoder,
    quantizer: u32,
    max_kbps: u32,
    window_ms: u32,
) -> NcStatus {
    // SAFETY: the caller guarantees `encoder` is null or valid.
    with_session(unsafe { encoder.as_mut() }, |session| {
        status_of(session.set_quality(quantizer, max_kbps, window_ms))
    })
}

/// The quality-for-compute exchange rate of the encoder's per-section
/// choices: per cent of quality one per cent of instructions is worth.
/// Higher asks for cheaper sections (a CPU-bound caller); 0 or less returns
/// to the preset's own (its rung's front slope). Taken from the next section
/// on; no effect at a fixed quantizer. NaN, infinity and values over 100 are
/// refused with an error status and change nothing.
///
/// # Safety
///
/// `encoder` must be valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nc_encoder_set_compute_weight(
    encoder: *mut NcEncoder,
    weight: f64,
) -> NcStatus {
    // SAFETY: the caller guarantees `encoder` is null or valid.
    with_session(unsafe { encoder.as_mut() }, |session| {
        // 0 or less is the reset to the preset's own; anything else, NaN
        // included, goes to the encoder's check of the live settings.
        let weight = if weight <= 0. { None } else { Some(weight) };
        status_of(session.set_compute_weight(weight))
    })
}

/// The transport's packet loss rate (`0.0..=0.5`), a hint for loss-aware
/// CBR (`rate.loss_aware=1`), taken from the next frame on; ignored when
/// loss-aware CBR is off.
///
/// # Safety
///
/// `encoder` must be valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nc_encoder_set_packet_loss_rate(
    encoder: *mut NcEncoder,
    loss_rate: f32,
) -> NcStatus {
    if !(0.0..=MAX_PACKET_LOSS_RATE).contains(&loss_rate) {
        return NcStatus::InvalidArgument;
    }
    // SAFETY: the caller guarantees `encoder` is null or valid.
    with_session(unsafe { encoder.as_mut() }, |session| {
        session.set_packet_loss_rate(loss_rate);
        NcStatus::Ok
    })
}

/// Restart the upper layers' entropy-context chain every `sections`
/// four-frame sections from the key, from the next frame on (0 turns it
/// off): a receiver reporting loss shortens it, so a lost top-layer
/// picture spoils fewer of the ones after it. The chain restarts at once.
/// Ignored where the stream keeps no chain (one temporal layer, spatial
/// layers, a codec other than AV1).
///
/// # Safety
///
/// `encoder` must be valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nc_encoder_set_context_chain_period(
    encoder: *mut NcEncoder,
    sections: u32,
) -> NcStatus {
    // SAFETY: the caller guarantees `encoder` is null or valid.
    with_session(unsafe { encoder.as_mut() }, |session| {
        session.set_context_chain_period(sections);
        NcStatus::Ok
    })
}

/// Code frames from the next one on at `width` x `height` (visible size):
/// a key frame with new parameter sets or sequence header; frames passed to
/// `nc_encoder_encode` must then have the new size.
///
/// # Safety
///
/// `encoder` must be valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nc_encoder_set_resolution(
    encoder: *mut NcEncoder,
    width: u32,
    height: u32,
) -> NcStatus {
    // SAFETY: the caller guarantees `encoder` is null or valid.
    with_session(unsafe { encoder.as_mut() }, |session| {
        status_of(session.set_resolution(width as usize, height as usize))
    })
}

/// Enable (`period` ≥ 2 frames per sweep), change or disable (0) intra
/// refresh from the next frame on.
///
/// # Safety
///
/// `encoder` must be valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nc_encoder_set_intra_refresh(
    encoder: *mut NcEncoder,
    period: u32,
) -> NcStatus {
    // SAFETY: the caller guarantees `encoder` is null or valid.
    with_session(unsafe { encoder.as_mut() }, |session| {
        status_of(session.set_intra_refresh(period))
    })
}

/// Scheduled key frames are `frames` (at least 1) apart from now on, counted from
/// the last key frame: a new interval already passed makes the next frame the
/// key, otherwise the call causes none. Refused while intra refresh is on.
///
/// # Safety
///
/// `encoder` must be valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nc_encoder_set_key_interval(
    encoder: *mut NcEncoder,
    frames: u32,
) -> NcStatus {
    // SAFETY: the caller guarantees `encoder` is null or valid.
    with_session(unsafe { encoder.as_mut() }, |session| {
        status_of(session.set_key_interval(frames))
    })
}

/// Untimed frames from the next one on are `den / num` seconds apart (a
/// camera changing its rate without timestamps; timestamped frames follow
/// their own times).
///
/// # Safety
///
/// `encoder` must be valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nc_encoder_set_frame_rate(
    encoder: *mut NcEncoder,
    num: u32,
    den: u32,
) -> NcStatus {
    // SAFETY: the caller guarantees `encoder` is null or valid.
    with_session(unsafe { encoder.as_mut() }, |session| {
        status_of(session.set_frame_rate(num, den))
    })
}

pub(crate) fn codec_from(code: u32) -> Option<Codec> {
    match code {
        NC_CODEC_H264 => Some(Codec::H264),
        NC_CODEC_HEVC => Some(Codec::Hevc),
        NC_CODEC_AV1 => Some(Codec::Av1),
        NC_CODEC_VP9 => Some(Codec::Vp9),
        _ => None,
    }
}

/// The session configuration of a C config, or `None` if a field is invalid.
fn session_config(config: &NcEncoderConfig, params: &[NcParam]) -> Option<SessionConfig> {
    let codec = codec_from(config.codec)?;
    let mut overrides = ParamOverrides::default();
    for param in params {
        if param.name.is_null() {
            return None;
        }
        // SAFETY: non-null, and the caller guarantees a NUL-terminated string.
        let name = unsafe { CStr::from_ptr(param.name) }.to_str().ok()?;
        overrides.set(name, param.value);
    }
    Some(SessionConfig {
        codec,
        width: usize::try_from(config.width).ok()?,
        height: usize::try_from(config.height).ok()?,
        frame_rate: FrameRate {
            num: config.fps_num,
            den: config.fps_den,
        },
        quantizer: config.quantizer,
        intra_period: config.intra_period,
        temporal_layers: match config.temporal_layers {
            OWN_STRUCTURE => None,
            count => Some(
                u8::try_from(count)
                    .ok()
                    .filter(|n| (1..=MAX_TEMPORAL_LAYERS).contains(n))?,
            ),
        },
        intra_refresh_period: config.intra_refresh_period,
        ltr_interval: config.ltr_interval,
        target_kbps: config.target_kbps,
        peak_kbps: config.peak_kbps,
        buffer_ms: config.buffer_ms,
        frame_drop: config.frame_drop != 0,
        strict_buffer: config.strict_buffer != 0,
        signal: StreamSignal {
            colour: colour_info(config.colour, config.full_range != 0),
            timing: timing_signal(config.timing)?,
        },
        film_grain: config.film_grain != 0,
        film_grain_strength: optional_strength(config.film_grain_strength).ok()?,
        still_camera: config.still_camera != 0,
        psy_rd: optional_strength(config.psy_rd).ok()?,
        params: overrides,
    })
}

/// A negative or non-finite `nc_encoder_config` strength.
struct InvalidStrength;

/// An `nc_encoder_config` strength (`film_grain_strength`, `psy_rd`): 0
/// leaves it unset (`None`: the default, off for `psy_rd`), a positive
/// value is a strength (the engine checks its range).
fn optional_strength(strength: f32) -> Result<Option<f32>, InvalidStrength> {
    if strength == 0.0 {
        Ok(None)
    } else if strength.is_finite() && strength > 0.0 {
        Ok(Some(strength))
    } else {
        Err(InvalidStrength)
    }
}

/// A plane of `width` x `height` samples at `stride`, borrowed from C.
///
/// # Safety
///
/// `data` must be null or cover `(height - 1) * stride + width` bytes.
pub(crate) unsafe fn plane<'a>(
    data: *const u8,
    stride: usize,
    width: usize,
    height: usize,
) -> Option<PlaneView<'a>> {
    if data.is_null() || stride < width {
        return None;
    }
    // SAFETY: non-null and covering the plane's bytes (caller guarantee).
    let bytes = unsafe { slice(data, plane_bytes(stride, width, height)?) }?;
    PlaneView::new(bytes, stride, width, height)
}

/// Bytes from the first to the last sample of a plane; `None` for one without
/// rows or longer than memory.
pub(crate) fn plane_bytes(stride: usize, width: usize, height: usize) -> Option<usize> {
    stride
        .checked_mul(height.checked_sub(1)?)?
        .checked_add(width)
}

/// The borrowed frame `frame` describes, for a `width` x `height` encoder.
///
/// # Safety
///
/// The frame's plane pointers must cover their planes (see [`plane`]).
unsafe fn raw_frame<'a>(frame: &NcFrame, width: usize, height: usize) -> Option<RawFrame<'a>> {
    let (cw, ch) = (chroma_len(width), chroma_len(height));
    let [p0, p1, p2] = frame.planes;
    let [s0, s1, s2] = frame.strides;
    let first_chroma_width = match frame.format {
        NC_FORMAT_NV12 => NV12_CHROMA_BYTES * cw,
        NC_FORMAT_I420 | NC_FORMAT_YV12 => cw,
        _ => return None,
    };
    // SAFETY: the caller guarantees the luma plane covers its rows.
    let y = unsafe { plane(p0, s0, width, height) }?;
    // SAFETY: the caller guarantees the first chroma plane covers its rows.
    let first = unsafe { plane(p1, s1, first_chroma_width, ch) }?;
    if frame.format == NC_FORMAT_NV12 {
        return Some(RawFrame::nv12(y, first));
    }
    // SAFETY: the caller guarantees the second chroma plane covers its rows.
    let second = unsafe { plane(p2, s2, cw, ch) }?;
    Some(if frame.format == NC_FORMAT_I420 {
        RawFrame::i420(y, first, second)
    } else {
        RawFrame::yv12(y, first, second)
    })
}

#[cfg(test)]
mod input_poison_tests;

#[cfg(test)]
mod tests {
    use super::*;

    /// Test builds always unwind; `tools/ci/capi_check.sh` checks the same
    /// through C in the `capi` profile.
    #[test]
    fn a_panic_inside_the_guard_is_an_internal_error() {
        assert_eq!(guarded(|| panic!("deliberate")), NcStatus::Internal);
    }

    /// After a panic the object's state is unknown: later calls fail
    /// without running.
    #[test]
    fn a_panic_latches_its_object() {
        let mut object = (false, 0);
        let mut call =
            |body: fn(&mut (bool, i32)) -> NcStatus| latched(&mut object, |o| &mut o.0, body);
        let count = |o: &mut (bool, i32)| {
            o.1 += 1;
            NcStatus::Ok
        };
        assert_eq!(call(count), NcStatus::Ok);
        assert_eq!(call(|_| panic!("deliberate")), NcStatus::Internal);
        assert_eq!(call(count), NcStatus::Internal);
        assert_eq!(object, (true, 1));
    }

    /// The default config asks for no layer count (the codec's own
    /// structure); 1..3 ask for exactly that many layers; more is invalid.
    #[test]
    fn temporal_layers_field_maps_to_a_request() {
        let mut cfg = std::mem::MaybeUninit::<NcEncoderConfig>::uninit();
        // SAFETY: `cfg` is writable memory for one config.
        let status = unsafe { nc_encoder_config_default(cfg.as_mut_ptr(), NC_CODEC_H264, 64, 48) };
        assert_eq!(status, NcStatus::Ok);
        // SAFETY: `nc_encoder_config_default` returned Ok, so it wrote the config.
        let mut cfg = unsafe { cfg.assume_init() };
        assert_eq!(cfg.temporal_layers, OWN_STRUCTURE);
        assert_eq!(session_config(&cfg, &[]).unwrap().temporal_layers, None);
        for count in 1..=3u8 {
            cfg.temporal_layers = u32::from(count);
            assert_eq!(
                session_config(&cfg, &[]).unwrap().temporal_layers,
                Some(count)
            );
        }
        cfg.temporal_layers = 4;
        assert!(session_config(&cfg, &[]).is_none());
    }

    /// Lengths no allocation can hold are refused before any slice is built;
    /// empty buffers may be null.
    #[test]
    fn slices_refuse_lengths_past_isize_max() {
        let byte = 0u8;
        let word = 0u64;
        // SAFETY: every call either refuses its arguments or covers `byte` / `word`.
        unsafe {
            assert!(slice(&raw const byte, usize::MAX).is_none());
            assert!(slice(&raw const word, usize::MAX / 8 + 1).is_none());
            assert_eq!(slice(&raw const byte, 1), Some(&[0u8][..]));
            assert_eq!(slice::<u8>(std::ptr::null(), 0), Some(&[][..]));
            assert!(slice::<u8>(std::ptr::null(), 1).is_none());
            assert!(plane(&raw const byte, isize::MAX as usize, 1, 2).is_none());
        }
    }

    /// One packet through `nc_decoder_decode`.
    fn decode(
        decoder: *mut NcDecoder,
        data: &[u8],
        index: u64,
        references: &[u64],
    ) -> NcDecodeResult {
        let mut result = NcDecodeResult::default();
        // SAFETY: valid decoder, slices and result.
        let status = unsafe {
            nc_decoder_decode(
                decoder,
                data.as_ptr(),
                data.len(),
                index,
                references.as_ptr(),
                references.len(),
                &raw mut result,
            )
        };
        assert_eq!(status, NcStatus::Ok);
        result
    }

    /// Through the C ABI, for every codec: a dropped key, a dropped frame
    /// (refused from the stream alone, and named by the dependency list),
    /// a truncated frame and garbage, each with its outcome and the frame to
    /// report; the picture stays the last decoded one while frozen.
    #[test]
    fn decoder_outcomes_cross_the_abi() {
        let (w, h) = (64, 48);
        for code in [NC_CODEC_H264, NC_CODEC_HEVC, NC_CODEC_AV1] {
            let codec = codec_from(code).unwrap();
            let mut config = SessionConfig::new(codec, w, h);
            // A flat chain: frame 3 predicts from frame 2.
            config.temporal_layers = Some(1);
            if codec == Codec::Av1 {
                // AV1 detects a loss in band only with frame ids.
                config.params.set(nc_av1::FRAME_IDS_PARAM, 1.0);
            }
            let mut session = Session::new(&config).unwrap();
            let packets: Vec<Vec<u8>> = (0..6u8)
                .map(|n| {
                    // A moving texture: inter frames predict from the last.
                    let frame: Vec<u8> = (0..w * h * 3 / 2)
                        .map(|i| ((i % w + 2 * usize::from(n)) * 7 + (i / w) * 13) as u8)
                        .collect();
                    let raw = RawFrame::packed_i420(&frame, w, h).unwrap();
                    session.encode(&raw, None).unwrap().data.clone()
                })
                .collect();
            let mut decoder = std::ptr::null_mut();
            // SAFETY: valid out pointer.
            let status = unsafe { nc_decoder_create(code, &raw mut decoder) };
            assert_eq!(status, NcStatus::Ok);
            let mut picture = NcPicture::NONE;
            // SAFETY: valid decoder and picture.
            let status = unsafe { nc_decoder_picture(decoder, &raw mut picture) };
            assert_eq!(status, NcStatus::Frame, "{codec:?}: no picture yet");
            let r = decode(decoder, &packets[1], 1, &[]);
            assert_eq!(
                (r.outcome, r.report_index),
                (NC_FROZEN_MISSING_KEY, 1),
                "{codec:?}"
            );
            assert_eq!(decode(decoder, &packets[0], 0, &[]).outcome, NC_DECODED);
            assert_eq!(decode(decoder, &packets[1], 1, &[0]).outcome, NC_DECODED);
            // Frame 2 is lost.
            let r = decode(decoder, &packets[3], 3, &[]);
            assert_eq!(
                (r.outcome, r.report_index),
                (NC_FROZEN_MISSING_REFERENCE, 3),
                "{codec:?}"
            );
            let r = decode(decoder, &packets[3], 3, &[2]);
            assert_eq!(
                (r.outcome, r.report_index),
                (NC_FROZEN_MISSING_REFERENCE, 2)
            );
            let truncated = &packets[4][..packets[4].len() / 2];
            let r = decode(decoder, truncated, 4, &[]);
            assert_ne!(r.outcome, NC_DECODED, "{codec:?} truncated");
            let r = decode(decoder, &[0x5a; 97], 5, &[]);
            assert_ne!(r.outcome, NC_DECODED, "{codec:?} garbage");
            // SAFETY: valid decoder and picture.
            let status = unsafe { nc_decoder_picture(decoder, &raw mut picture) };
            assert_eq!(
                (status, picture.width, picture.height),
                (NcStatus::Ok, 64, 48)
            );
            // SAFETY: created above, not used again.
            unsafe { nc_decoder_destroy(decoder) };
        }
    }

    fn encode_av1_l3t3_key_packet(w: u32, h: u32) -> Vec<u8> {
        let mut cfg = NcEncoderConfig {
            codec: 0,
            width: 0,
            height: 0,
            fps_num: 0,
            fps_den: 0,
            quantizer: 0,
            intra_period: 0,
            temporal_layers: 0,
            intra_refresh_period: 0,
            ltr_interval: 0,
            target_kbps: 0,
            peak_kbps: 0,
            buffer_ms: 0,
            frame_drop: 0,
            strict_buffer: 0,
            colour: [0; 3],
            full_range: 0,
            timing: 0,
            film_grain: 0,
            film_grain_strength: 0.0,
            still_camera: 0,
            psy_rd: 0.0,
        };
        // SAFETY: valid cfg pointer.
        let status = unsafe { nc_encoder_config_default(&raw mut cfg, NC_CODEC_AV1, w, h) };
        assert_eq!(status, NcStatus::Ok);
        cfg.temporal_layers = 3;
        let params = [
            NcParam {
                name: c"spatial.layers".as_ptr(),
                value: 3.0,
            },
            NcParam {
                name: c"layers.adaptive".as_ptr(),
                value: 0.0,
            },
            NcParam {
                name: c"hold.enable".as_ptr(),
                value: 0.0,
            },
        ];
        let mut enc = std::ptr::null_mut();
        // SAFETY: valid config, params and out pointer.
        let status = unsafe {
            nc_encoder_create(&raw const cfg, params.as_ptr(), params.len(), &raw mut enc)
        };
        assert_eq!(status, NcStatus::Ok);

        let y_plane = vec![120u8; (w * h) as usize];
        let uv_plane = vec![128u8; ((w / 2) * (h / 2)) as usize];
        let frame = NcFrame {
            format: NC_FORMAT_I420,
            planes: [y_plane.as_ptr(), uv_plane.as_ptr(), uv_plane.as_ptr()],
            strides: [w as usize, (w / 2) as usize, (w / 2) as usize],
            has_timestamp: 0,
            timestamp_us: 0,
        };
        let mut pkt = NcPacket {
            data: std::ptr::null(),
            size: 0,
            index: 0,
            timestamp_us: 0,
            keyframe: 0,
            temporal_layer: 0,
            dropped: 0,
            quantizer: 0,
        };
        // SAFETY: valid encoder, frame and packet pointers.
        let status = unsafe { nc_encoder_encode(enc, &raw const frame, &raw mut pkt) };
        assert_eq!(status, NcStatus::Ok);
        let mut layers_ptr: *const NcLayerFrame = std::ptr::null();
        let mut layer_count = 0usize;
        // SAFETY: valid encoder and output pointers.
        let status =
            unsafe { nc_encoder_packet_layers(enc, &raw mut layers_ptr, &raw mut layer_count) };
        assert_eq!(status, NcStatus::Ok);
        assert_eq!(layer_count, 3);
        // SAFETY: non-null slice of `layer_count` items borrowed from `enc`.
        let layers = unsafe { std::slice::from_raw_parts(layers_ptr, layer_count) };
        assert_eq!(layers[0].operating_point_mask, 0x1ff);
        assert_eq!(layers[1].operating_point_mask, 0x03f);
        assert_eq!(layers[2].operating_point_mask, 0x007);
        // SAFETY: slice of `pkt.size` packet bytes borrowed from `enc`.
        let data = unsafe { std::slice::from_raw_parts(pkt.data, pkt.size) }.to_vec();

        // SAFETY: valid encoder pointer.
        let ack_s2 = unsafe { nc_encoder_acknowledge_layer(enc, 0, 2) };
        assert_eq!(ack_s2, NcStatus::Ok);
        // SAFETY: valid encoder pointer.
        let loss_s3 = unsafe { nc_encoder_report_layer_loss(enc, 0, 3) };
        assert_eq!(loss_s3, NcStatus::InvalidArgument);
        // SAFETY: created above, not used again.
        unsafe { nc_encoder_destroy(enc) };
        data
    }

    #[test]
    fn av1_l3t3_operating_points_and_layer_masks_cross_the_abi() {
        let data = encode_av1_l3t3_key_packet(160, 96);
        for op in 0..9u8 {
            let mut dec = std::ptr::null_mut();
            // SAFETY: valid out pointer.
            let status = unsafe { nc_decoder_create(NC_CODEC_AV1, &raw mut dec) };
            assert_eq!(status, NcStatus::Ok);
            // SAFETY: valid decoder pointer.
            let status = unsafe { nc_decoder_set_operating_point(dec, op) };
            assert_eq!(status, NcStatus::Ok);
            assert_eq!(decode(dec, &data, 0, &[]).outcome, NC_DECODED);
            let mut pic = NcPicture::NONE;
            let mut sid = 99u8;
            // SAFETY: valid decoder and out pointers.
            let pic_status = unsafe { nc_decoder_picture(dec, &raw mut pic) };
            assert_eq!(pic_status, NcStatus::Ok);
            // SAFETY: valid decoder and out pointers.
            let sid_status = unsafe { nc_decoder_spatial_id(dec, &raw mut sid) };
            assert_eq!(sid_status, NcStatus::Ok);
            let expected_sid = 2 - op / 3;
            let expected_dim = match expected_sid {
                0 => (40, 24),
                1 => (80, 48),
                _ => (160, 96),
            };
            assert_eq!(sid, expected_sid, "op {op}");
            assert_eq!((pic.width, pic.height), expected_dim, "op {op}");
            // SAFETY: created above, not used again.
            unsafe { nc_decoder_destroy(dec) };
        }
    }

    #[test]
    fn av1_ksvc_packet_layers_signal_inter_layer_ref_only_on_key_units() {
        let (w, h) = (160u32, 96u32);
        let mut cfg = NcEncoderConfig {
            codec: 0,
            width: 0,
            height: 0,
            fps_num: 0,
            fps_den: 0,
            quantizer: 0,
            intra_period: 0,
            temporal_layers: 0,
            intra_refresh_period: 0,
            ltr_interval: 0,
            target_kbps: 0,
            peak_kbps: 0,
            buffer_ms: 0,
            frame_drop: 0,
            strict_buffer: 0,
            colour: [0; 3],
            full_range: 0,
            timing: 0,
            film_grain: 0,
            film_grain_strength: 0.0,
            still_camera: 0,
            psy_rd: 0.0,
        };
        // SAFETY: valid cfg pointer.
        let status = unsafe { nc_encoder_config_default(&raw mut cfg, NC_CODEC_AV1, w, h) };
        assert_eq!(status, NcStatus::Ok);
        cfg.temporal_layers = 2;
        let params = [
            NcParam {
                name: c"spatial.layers".as_ptr(),
                value: 3.0,
            },
            NcParam {
                name: c"spatial.inter_layer".as_ptr(),
                value: 2.0,
            },
            NcParam {
                name: c"layers.adaptive".as_ptr(),
                value: 0.0,
            },
            NcParam {
                name: c"hold.enable".as_ptr(),
                value: 0.0,
            },
        ];
        let mut enc = std::ptr::null_mut();
        // SAFETY: valid config, params and out pointer.
        let status = unsafe {
            nc_encoder_create(&raw const cfg, params.as_ptr(), params.len(), &raw mut enc)
        };
        assert_eq!(status, NcStatus::Ok);
        for idx in 0..4u8 {
            let y_plane = vec![100u8.wrapping_add(idx * 11); (w * h) as usize];
            let uv_plane = vec![128u8; ((w / 2) * (h / 2)) as usize];
            let frame = NcFrame {
                format: NC_FORMAT_I420,
                planes: [y_plane.as_ptr(), uv_plane.as_ptr(), uv_plane.as_ptr()],
                strides: [w as usize, (w / 2) as usize, (w / 2) as usize],
                has_timestamp: 0,
                timestamp_us: 0,
            };
            let mut pkt = NcPacket {
                data: std::ptr::null(),
                size: 0,
                index: 0,
                timestamp_us: 0,
                keyframe: 0,
                temporal_layer: 0,
                dropped: 0,
                quantizer: 0,
            };
            // SAFETY: valid pointers.
            let status = unsafe { nc_encoder_encode(enc, &raw const frame, &raw mut pkt) };
            assert_eq!(status, NcStatus::Ok);
            let mut layers_ptr: *const NcLayerFrame = std::ptr::null();
            let mut layer_count = 0usize;
            // SAFETY: valid pointers.
            let status =
                unsafe { nc_encoder_packet_layers(enc, &raw mut layers_ptr, &raw mut layer_count) };
            assert_eq!(status, NcStatus::Ok);
            assert_eq!(layer_count, 3);
            // SAFETY: valid slice of `layer_count` entries.
            let layers = unsafe { std::slice::from_raw_parts(layers_ptr, layer_count) };
            assert_eq!(layers[0].inter_layer_ref, 0);
            assert_eq!(layers[1].inter_layer_ref, u8::from(idx == 0));
            assert_eq!(layers[2].inter_layer_ref, u8::from(idx == 0));
        }
        // SAFETY: created above, not used again.
        unsafe { nc_encoder_destroy(enc) };
    }

    fn create_vp9_ksvc_encoder(w: u32, h: u32) -> *mut NcEncoder {
        let mut cfg = NcEncoderConfig {
            codec: 0,
            width: 0,
            height: 0,
            fps_num: 0,
            fps_den: 0,
            quantizer: 0,
            intra_period: 0,
            temporal_layers: 0,
            intra_refresh_period: 0,
            ltr_interval: 0,
            target_kbps: 0,
            peak_kbps: 0,
            buffer_ms: 0,
            frame_drop: 0,
            strict_buffer: 0,
            colour: [0; 3],
            full_range: 0,
            timing: 0,
            film_grain: 0,
            film_grain_strength: 0.0,
            still_camera: 0,
            psy_rd: 0.0,
        };
        // SAFETY: valid cfg pointer.
        let status = unsafe { nc_encoder_config_default(&raw mut cfg, NC_CODEC_VP9, w, h) };
        assert_eq!(status, NcStatus::Ok);
        cfg.temporal_layers = 2;
        let params = [
            NcParam {
                name: c"spatial.layers".as_ptr(),
                value: 3.0,
            },
            NcParam {
                name: c"spatial.inter_layer".as_ptr(),
                value: 2.0,
            },
            NcParam {
                name: c"layers.adaptive".as_ptr(),
                value: 0.0,
            },
            NcParam {
                name: c"hold.enable".as_ptr(),
                value: 0.0,
            },
        ];
        let mut enc = std::ptr::null_mut();
        // SAFETY: valid config, params and out pointer.
        let status = unsafe {
            nc_encoder_create(&raw const cfg, params.as_ptr(), params.len(), &raw mut enc)
        };
        assert_eq!(status, NcStatus::Ok);
        enc
    }

    #[test]
    fn vp9_ksvc_operating_points_and_layers_cross_the_abi() {
        let (w, h) = (160u32, 96u32);
        let enc = create_vp9_ksvc_encoder(w, h);
        let mut decs = [std::ptr::null_mut(); 3];
        for (op, slot) in decs.iter_mut().enumerate() {
            // SAFETY: valid out pointer.
            let st_create = unsafe { nc_decoder_create(NC_CODEC_VP9, slot) };
            assert_eq!(st_create, NcStatus::Ok);
            // SAFETY: valid decoder pointer created above.
            let st_op = unsafe { nc_decoder_set_operating_point(*slot, op as u8) };
            assert_eq!(st_op, NcStatus::Ok);
        }
        // SAFETY: valid decoder pointer; op 3 is out of range for VP9 (0..=2).
        let st_bad = unsafe { nc_decoder_set_operating_point(decs[0], 3) };
        assert_eq!(st_bad, NcStatus::InvalidArgument);

        for idx in 0..3u8 {
            let y_plane = vec![90u8.wrapping_add(idx * 13); (w * h) as usize];
            let uv_plane = vec![128u8; ((w / 2) * (h / 2)) as usize];
            let frame = NcFrame {
                format: NC_FORMAT_I420,
                planes: [y_plane.as_ptr(), uv_plane.as_ptr(), uv_plane.as_ptr()],
                strides: [w as usize, (w / 2) as usize, (w / 2) as usize],
                has_timestamp: 0,
                timestamp_us: 0,
            };
            let mut pkt = NcPacket {
                data: std::ptr::null(),
                size: 0,
                index: 0,
                timestamp_us: 0,
                keyframe: 0,
                temporal_layer: 0,
                dropped: 0,
                quantizer: 0,
            };
            // SAFETY: valid encoder, frame, and packet pointers.
            let st_enc = unsafe { nc_encoder_encode(enc, &raw const frame, &raw mut pkt) };
            assert_eq!(st_enc, NcStatus::Ok);
            // SAFETY: valid packet slice owned by `enc` until next encode/destroy.
            let bytes = unsafe { std::slice::from_raw_parts(pkt.data, pkt.size) };
            for (op, &dec) in decs.iter().enumerate() {
                assert_eq!(decode(dec, bytes, u64::from(idx), &[]).outcome, NC_DECODED);
                let mut pic = NcPicture::NONE;
                let mut sid = 99u8;
                // SAFETY: valid decoder and picture pointers.
                let st_pic = unsafe { nc_decoder_picture(dec, &raw mut pic) };
                assert_eq!(st_pic, NcStatus::Ok);
                // SAFETY: valid decoder and sid pointers.
                let st_sid = unsafe { nc_decoder_spatial_id(dec, &raw mut sid) };
                assert_eq!(st_sid, NcStatus::Ok);
                let expected_sid = 2 - op as u8;
                let expected_dim = match expected_sid {
                    0 => (40, 24),
                    1 => (80, 48),
                    _ => (160, 96),
                };
                assert_eq!(sid, expected_sid);
                assert_eq!((pic.width, pic.height), expected_dim);
            }
        }
        for dec in decs {
            // SAFETY: created above, not used again.
            unsafe { nc_decoder_destroy(dec) };
        }
        // SAFETY: created above, not used again.
        unsafe { nc_encoder_destroy(enc) };
    }

    #[test]
    fn l1t3_packet_references_report_dyadic_dependencies() {
        let (w, h) = (128u32, 96u32);
        let mut cfg = NcEncoderConfig {
            codec: 0,
            width: 0,
            height: 0,
            fps_num: 0,
            fps_den: 0,
            quantizer: 0,
            intra_period: 0,
            temporal_layers: 0,
            intra_refresh_period: 0,
            ltr_interval: 0,
            target_kbps: 0,
            peak_kbps: 0,
            buffer_ms: 0,
            frame_drop: 0,
            strict_buffer: 0,
            colour: [0; 3],
            full_range: 0,
            timing: 0,
            film_grain: 0,
            film_grain_strength: 0.0,
            still_camera: 0,
            psy_rd: 0.0,
        };
        for codec in [NC_CODEC_AV1, NC_CODEC_VP9] {
            // SAFETY: valid cfg pointer.
            let st_cfg = unsafe { nc_encoder_config_default(&raw mut cfg, codec, w, h) };
            assert_eq!(st_cfg, NcStatus::Ok);
            cfg.temporal_layers = 3;
            let params = [
                NcParam {
                    name: c"layers.adaptive".as_ptr(),
                    value: 0.0,
                },
                NcParam {
                    name: c"hold.enable".as_ptr(),
                    value: 0.0,
                },
            ];
            let mut enc = std::ptr::null_mut();
            // SAFETY: valid config, params and out pointer.
            let st_create = unsafe {
                nc_encoder_create(&raw const cfg, params.as_ptr(), params.len(), &raw mut enc)
            };
            assert_eq!(st_create, NcStatus::Ok);
            // Dyadic L1T3 cycle (T0, T2, T1, T2, T0): frame 0 key ([]),
            // frame 1 -> [0], frame 2 -> [0], frame 3 -> [2], frame 4 -> [0].
            let expected: &[(u8, &[u64])] = &[(0, &[]), (2, &[0]), (1, &[0]), (2, &[2]), (0, &[0])];
            for (idx, &(want_tl, want_refs)) in expected.iter().enumerate() {
                let y_plane = vec![64u8.wrapping_add(idx as u8 * 17); (w * h) as usize];
                let uv_plane = vec![128u8; ((w / 2) * (h / 2)) as usize];
                let frame = NcFrame {
                    format: NC_FORMAT_I420,
                    planes: [y_plane.as_ptr(), uv_plane.as_ptr(), uv_plane.as_ptr()],
                    strides: [w as usize, (w / 2) as usize, (w / 2) as usize],
                    has_timestamp: 0,
                    timestamp_us: 0,
                };
                let mut pkt = NcPacket {
                    data: std::ptr::null(),
                    size: 0,
                    index: 0,
                    timestamp_us: 0,
                    keyframe: 0,
                    temporal_layer: 0,
                    dropped: 0,
                    quantizer: 0,
                };
                // SAFETY: valid encoder, frame, and packet pointers.
                let st_enc = unsafe { nc_encoder_encode(enc, &raw const frame, &raw mut pkt) };
                assert_eq!(st_enc, NcStatus::Ok);
                assert_eq!(pkt.temporal_layer, want_tl);
                let mut refs_ptr = std::ptr::null();
                let mut refs_len = 99usize;
                // SAFETY: valid encoder and output pointers.
                let st_refs = unsafe {
                    nc_encoder_packet_references(enc, &raw mut refs_ptr, &raw mut refs_len)
                };
                assert_eq!(st_refs, NcStatus::Ok);
                let refs = if refs_len == 0 {
                    &[][..]
                } else {
                    // SAFETY: non-empty slice borrowed from `enc`.
                    unsafe { std::slice::from_raw_parts(refs_ptr, refs_len) }
                };
                assert_eq!(refs, want_refs);
            }
            // SAFETY: created above, not used again.
            unsafe { nc_encoder_destroy(enc) };
        }
    }
}
