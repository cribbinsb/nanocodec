//! Browser bindings for independent nanocodec encoders and subset decoders.
//! The UI transfers captured frames (YUV planes, or RGBA) to workers, which
//! convert them per view (`source`); compressed bytes alone cross the
//! encoder/decoder boundary. No reconstruction-buffer shortcut is used.
//! [`RtpSender`] packetizes an encoder's units for RTP and [`RtpReceiver`]
//! turns received RTP packets into the decoders' units; the encoder takes
//! the receiver's loss feedback (`report_lost_frame`, `acknowledge_frame`).

#![forbid(unsafe_code)]

#[cfg(feature = "analysis")]
mod error_map;
mod options;
mod pixels;
mod rtp;
mod source;
#[cfg(test)]
mod vvc_corpus_tests;

pub use rtp::{RtpLayerFilter, RtpReceiver, RtpSender};
pub use source::SourceFrame;

use nc_common::decode::DecodeError;
use nc_common::outcome::{FrameOutcome, ReceivedFrames};
#[cfg(feature = "analysis")]
use nc_common::stream_stats::{self, StreamStats};
use nc_common::{
    BitDepths, ChromaFormat, ColourDescription, ColourInfo, Picture, PlaneIndex, RawFrame,
    ShownFrame, ShownPicture,
};
use nc_dsp::DisplayMatrix;
use nc_dsp::display::display_scale_plane;
use nc_encoder::{
    Codec, CodecBackend, ConfigError, EncodedFrame, Encoder, EncoderConfig, FrameRate, FrameType,
    ParamOverrides, RateControlConfig, RateControlError, RateControlStats,
};
use nc_rtp::{LayerFrame, LayerStructure};
use std::collections::VecDeque;
use wasm_bindgen::prelude::*;

/// Layer frames whose temporal unit and spatial layer the encoder
/// remembers for loss feedback (`BrowserEncoder::report_lost_frame`): a
/// report older than this is older than any repair the encoder could
/// still make (feedback arrives within a round trip, a few frames).
const FEEDBACK_HISTORY: usize = 256;

/// The bits of a frame number on the wire (the Dependency Descriptor's
/// `frame_number`): loss feedback names frames by these.
const WIRE_FRAME_NUMBER_BITS: u32 = 16;

/// Frame number `number` as the wire carries it.
pub(crate) fn wire_frame_number(number: u64) -> u16 {
    u16::try_from(number & ((1 << WIRE_FRAME_NUMBER_BITS) - 1)).expect("masked to 16 bits")
}

/// Largest packet the browser decoder accepts.
const MAX_PACKET_BYTES: usize = 16 * 1024 * 1024;
/// Leaf block size of the browser encoders: 16x16.
const BLOCK_LOG2: u8 = 4;
/// The AV2 backend accepts only 8x8 leaves (`docs/handoff/vp9-av2.md`).
const AV2_BLOCK_LOG2: u8 = 3;
/// VVC's fixed-partition leaf size, 32x32, as the CLI's default; its
/// planners choose leaves up to the CTU size (`vvc.ctu_size`).
const VVC_BLOCK_LOG2: u8 = 5;

/// The leaf block size the CLI uses by default for `codec`, so browser and
/// native encodes of the same input match.
fn block_log2(codec: Codec) -> u8 {
    match codec {
        Codec::Av2 => AV2_BLOCK_LOG2,
        Codec::Vvc => VVC_BLOCK_LOG2,
        Codec::H264 | Codec::Hevc | Codec::Av1 | Codec::Vp9 => BLOCK_LOG2,
    }
}

#[derive(Debug)]
enum EncoderKind {
    H264(Box<Encoder<nc_h264::H264Backend>>),
    Hevc(Box<Encoder<nc_hevc::HevcBackend>>),
    Av1(Box<Encoder<nc_av1::Av1Backend>>),
    Vp9(Box<Encoder<nc_vp9::Vp9Backend>>),
    Av2(Box<Encoder<nc_av2::Av2Backend>>),
    Vvc(Box<Encoder<nc_vvc::VvcBackend>>),
}

impl EncoderKind {
    fn set_rate_control(&mut self, config: RateControlConfig) -> Result<(), RateControlError> {
        match self {
            Self::H264(e) => e.set_rate_control(config),
            Self::Hevc(e) => e.set_rate_control(config),
            Self::Av1(e) => e.set_rate_control(config),
            Self::Vp9(e) => e.set_rate_control(config),
            Self::Av2(e) => e.set_rate_control(config),
            Self::Vvc(e) => e.set_rate_control(config),
        }
    }

    fn request_keyframe(&mut self) {
        match self {
            Self::H264(e) => e.request_keyframe(),
            Self::Hevc(e) => e.request_keyframe(),
            Self::Av1(e) => e.request_keyframe(),
            Self::Vp9(e) => e.request_keyframe(),
            Self::Av2(e) => e.request_keyframe(),
            Self::Vvc(e) => e.request_keyframe(),
        }
    }

    fn set_packet_loss_rate(&mut self, loss_rate: f32) {
        match self {
            Self::H264(e) => e.set_packet_loss_rate(loss_rate),
            Self::Hevc(e) => e.set_packet_loss_rate(loss_rate),
            Self::Av1(e) => e.set_packet_loss_rate(loss_rate),
            Self::Vp9(e) => e.set_packet_loss_rate(loss_rate),
            Self::Av2(e) => e.set_packet_loss_rate(loss_rate),
            Self::Vvc(e) => e.set_packet_loss_rate(loss_rate),
        }
    }

    fn disable_rate_control(&mut self) {
        match self {
            Self::H264(e) => e.disable_rate_control(),
            Self::Hevc(e) => e.disable_rate_control(),
            Self::Av1(e) => e.disable_rate_control(),
            Self::Vp9(e) => e.disable_rate_control(),
            Self::Av2(e) => e.disable_rate_control(),
            Self::Vvc(e) => e.disable_rate_control(),
        }
    }

    fn rate_control_stats(&self) -> Option<RateControlStats> {
        match self {
            Self::H264(e) => e.rate_control_stats(),
            Self::Hevc(e) => e.rate_control_stats(),
            Self::Av1(e) => e.rate_control_stats(),
            Self::Vp9(e) => e.rate_control_stats(),
            Self::Av2(e) => e.rate_control_stats(),
            Self::Vvc(e) => e.rate_control_stats(),
        }
    }

    fn wants_look_ahead(&self) -> bool {
        match self {
            Self::H264(e) => e.wants_look_ahead(),
            Self::Hevc(e) => e.wants_look_ahead(),
            Self::Av1(e) => e.wants_look_ahead(),
            Self::Vp9(e) => e.wants_look_ahead(),
            Self::Av2(e) => e.wants_look_ahead(),
            Self::Vvc(e) => e.wants_look_ahead(),
        }
    }

    fn look_ahead(&mut self, next: &Picture) -> Result<(), nc_common::Error> {
        let frame = RawFrame::from_picture(next);
        match self {
            Self::H264(e) => e.look_ahead(&frame),
            Self::Hevc(e) => e.look_ahead(&frame),
            Self::Av1(e) => e.look_ahead(&frame),
            Self::Vp9(e) => e.look_ahead(&frame),
            Self::Av2(e) => e.look_ahead(&frame),
            Self::Vvc(e) => e.look_ahead(&frame),
        }
    }

    /// The receiver is missing layer picture `spatial_id` of temporal unit
    /// `tu_index` (on a single-layer stream: frame `tu_index`).
    fn report_layer_loss(&mut self, tu_index: u64, spatial_id: u8) {
        match self {
            Self::H264(e) => e.report_layer_loss(tu_index, spatial_id),
            Self::Hevc(e) => e.report_layer_loss(tu_index, spatial_id),
            Self::Av1(e) => e.report_layer_loss(tu_index, spatial_id),
            Self::Vp9(e) => e.report_layer_loss(tu_index, spatial_id),
            Self::Av2(e) => e.report_layer_loss(tu_index, spatial_id),
            Self::Vvc(e) => e.report_layer_loss(tu_index, spatial_id),
        }
    }

    /// The receiver decoded layer picture `spatial_id` of temporal unit `tu_index`.
    fn acknowledge_layer(&mut self, tu_index: u64, spatial_id: u8) {
        match self {
            Self::H264(e) => e.acknowledge_layer(tu_index, spatial_id),
            Self::Hevc(e) => e.acknowledge_layer(tu_index, spatial_id),
            Self::Av1(e) => e.acknowledge_layer(tu_index, spatial_id),
            Self::Vp9(e) => e.acknowledge_layer(tu_index, spatial_id),
            Self::Av2(e) => e.acknowledge_layer(tu_index, spatial_id),
            Self::Vvc(e) => e.acknowledge_layer(tu_index, spatial_id),
        }
    }

    /// The stream's RTP layer structure (`nc_encoder::rtp_layer_structure`).
    fn rtp_layer_structure(&self) -> LayerStructure {
        match self {
            Self::H264(e) => nc_encoder::rtp_layer_structure(e.as_ref()),
            Self::Hevc(e) => nc_encoder::rtp_layer_structure(e.as_ref()),
            Self::Av1(e) => nc_encoder::rtp_layer_structure(e.as_ref()),
            Self::Vp9(e) => nc_encoder::rtp_layer_structure(e.as_ref()),
            Self::Av2(e) => nc_encoder::rtp_layer_structure(e.as_ref()),
            Self::Vvc(e) => nc_encoder::rtp_layer_structure(e.as_ref()),
        }
    }

    /// Encode `source`, one nominal frame interval after the previous frame
    /// (`timestamp_us` None) or captured at `timestamp_us`: rate control then
    /// budgets it for the real time since the previous frame (`Encoder::encode_at`).
    fn encode(&mut self, source: &Picture, timestamp_us: Option<i64>) -> EncodedFrame {
        match (self, timestamp_us) {
            (Self::H264(e), None) => e.encode(source),
            (Self::H264(e), Some(t)) => e.encode_at(source, t),
            (Self::Hevc(e), None) => e.encode(source),
            (Self::Hevc(e), Some(t)) => e.encode_at(source, t),
            (Self::Av1(e), None) => e.encode(source),
            (Self::Av1(e), Some(t)) => e.encode_at(source, t),
            (Self::Vp9(e), None) => e.encode(source),
            (Self::Vp9(e), Some(t)) => e.encode_at(source, t),
            (Self::Av2(e), None) => e.encode(source),
            (Self::Av2(e), Some(t)) => e.encode_at(source, t),
            (Self::Vvc(e), None) => e.encode(source),
            (Self::Vvc(e), Some(t)) => e.encode_at(source, t),
        }
    }
}

/// An encoder for the module: it reports no rate-control plan trace
/// (`Encoder::set_rate_trace`), so the spatial hint is measured only where
/// rate control reads it.
fn untraced<B: CodecBackend>(config: EncoderConfig) -> Result<Box<Encoder<B>>, ConfigError> {
    let mut encoder = Box::new(Encoder::new(config)?);
    encoder.set_rate_trace(false);
    Ok(encoder)
}

/// One browser encoder. A separate decoder instance consumes only its packets.
#[wasm_bindgen]
#[derive(Debug)]
pub struct BrowserEncoder {
    inner: EncoderKind,
    /// Visible size of every input.
    width: usize,
    height: usize,
    /// The colour the stream signals, which every input must have.
    matrix: DisplayMatrix,
    key: bool,
    temporal_layer: u8,
    quantizer: u32,
    /// The last input repeated the picture (`hold.rs`) or was dropped:
    /// nothing was coded, and the decoder keeps showing its last frame.
    repeat: bool,
    /// The last coded frame's layer pictures, for `RtpSender`.
    rtp_frames: Vec<LayerFrame>,
    /// `(frame number, temporal unit, spatial id)` of recent layer
    /// pictures, for loss feedback by frame number.
    sent_frames: VecDeque<(u64, u64, u8)>,
}

fn js_error(error: impl std::fmt::Display) -> JsValue {
    JsValue::from_str(&error.to_string())
}

/// The spatial layer count parameter a layered preset file sets.
const SPATIAL_LAYERS_PARAM: &str = "spatial.layers";

/// The encoder's parameters: the preset (a rung of the speed ladder, for
/// `spatial_layers` spatial layers, `nc_encoder::preset_params`, the CLI's
/// `--preset` files), then the still-camera noise handling
/// when `still_camera` is set (`nc_encoder::still_camera_params`), then the
/// free-form `overrides` (`options::parse_overrides`), then film grain
/// synthesis (AV1 only) at its default strength when `film_grain` is set,
/// then the psychovisual RD strength `psy_rd` when set
/// (`nc_encoder::SessionSwitches`, as the CLI's `--psy-rd`). An asked-for
/// layer count `temporal_layers` (`nc_encoder::requested_temporal_layers`)
/// lies over the still-camera settings and under `overrides`, as the CLI
/// lays `--temporal-layers` under `--param`.
fn encoder_params(
    codec: Codec,
    preset_name: &str,
    spatial_layers: u8,
    overrides: &str,
    film_grain: bool,
    still_camera: bool,
    psy_rd: Option<f32>,
    temporal_layers: Option<u8>,
) -> Result<ParamOverrides, String> {
    let overrides = options::parse_overrides(codec, overrides).map_err(|errors| {
        errors
            .iter()
            .map(|e| format!("parameter line {}: {}", e.line, e.message))
            .collect::<Vec<_>>()
            .join("; ")
    })?;
    let mut params =
        nc_encoder::preset_params(codec, spatial_layers, preset_name).map_err(|e| e.to_string())?;
    // The demo has no `--scalability` path: its layers come from the rung's
    // layered file alone.
    if spatial_layers > 1 && params.get(SPATIAL_LAYERS_PARAM) != Some(f32::from(spatial_layers)) {
        return Err(format!(
            "No {spatial_layers}-layer {preset_name} preset for this codec"
        ));
    }
    if still_camera {
        params = params.overlaid_with(&nc_encoder::still_camera_params());
    }
    if let Some(count) = temporal_layers {
        params = params.overlaid_with(&nc_encoder::requested_temporal_layers(count));
    }
    let mut params = params.overlaid_with(&overrides);
    if film_grain {
        nc_av1::enable_film_grain(codec, None, &mut params).map_err(|e| e.to_string())?;
    }
    nc_encoder::SessionSwitches {
        psy_rd,
        ..Default::default()
    }
    .apply(&mut params);
    Ok(params)
}

#[wasm_bindgen]
impl BrowserEncoder {
    /// Create a fixed-quantizer encoder. Dimensions and buffering are bounded.
    /// `preset_name` is a rung of the speed ladder: "medium" (the codec's
    /// Default), "slow", "slower", "fast", "faster" (every codec), "veryslow"
    /// (HEVC and VVC) or "veryfast" (H.264, AV1 and VP9) ([`nc_encoder::speeds`]
    /// lists a codec's rungs); `spatial_layers` (optional, default 1) picks the
    /// rung's file for two or three spatial layers (AV1 and VP9, at "medium"
    /// and "fast");
    /// `overrides` (optional) holds `name=value` lines applied over the
    /// preset ([`check_parameters`] reports bad ones); `film_grain` (AV1 only)
    /// turns on film grain synthesis, which the decoder applies to its
    /// output. `colour` (optional, [`SourceFrame`] names, default `bt601`)
    /// is the matrix and range of the input, which the stream signals
    /// (AV2, whose subset has no colour syntax, signals nothing).
    /// `still_camera` (optional, default off) adds the still-camera noise
    /// handling over the preset, under `overrides`: it lowers the bitrate on
    /// still noisy scenes, is off in every preset, and on AV1 may run a long
    /// still stream slightly over target (`still_camera.rs` in nc-encoder).
    /// `psy_rd` (optional, default off) is the psychovisual RD strength
    /// (`psy.rd_strength`, 0-8, over `overrides`; `psy_rd.rs` in
    /// nc-encoder): mode decision keeps the source's texture energy, at a
    /// cost in PSNR/VMAF/MS-SSIM.
    /// `temporal_layers` (optional) asks for exactly that many temporal
    /// layers on every frame (1 flat, 2 L1T2, 3 L1T3), as the CLI's
    /// `--temporal-layers`; absent, the preset's own structure applies.
    /// # Errors
    /// Rejects invalid codecs, presets, overrides, configurations, film
    /// grain outside AV1, unknown colours, a negative or non-finite `psy_rd`,
    /// or dimensions outside 64x64 to 1920x1080.
    #[wasm_bindgen(constructor)]
    pub fn new(
        codec: &str,
        width: usize,
        height: usize,
        qp: u32,
        fps: u32,
        key_interval: u32,
        preset_name: &str,
        overrides: Option<String>,
        film_grain: bool,
        colour: Option<String>,
        still_camera: Option<bool>,
        spatial_layers: Option<u8>,
        psy_rd: Option<f32>,
        temporal_layers: Option<u8>,
    ) -> Result<Self, JsValue> {
        if width > 1920 || height > 1080 || width < 64 || height < 64 {
            return Err(js_error("Use dimensions between 64x64 and 1920x1080"));
        }
        if fps == 0 || fps > 60 || key_interval == 0 || key_interval > fps.saturating_mul(30) {
            return Err(js_error("Invalid frame rate or keyframe interval"));
        }
        // As the C API: 0 is off, a negative or non-finite strength an error.
        if psy_rd.is_some_and(|strength| !strength.is_finite() || strength < 0.0) {
            return Err(js_error("psy_rd must be a finite strength of 0 or more"));
        }
        if temporal_layers
            .is_some_and(|count| !(1..=nc_encoder::MAX_TEMPORAL_LAYERS).contains(&count))
        {
            return Err(js_error("temporal_layers must be 1, 2 or 3"));
        }
        let codec = options::parse_codec(codec).ok_or_else(|| js_error("Unknown codec"))?;
        let colour = colour.unwrap_or_else(|| "bt601".to_owned());
        let matrix = source::parse_matrix(&colour).ok_or_else(|| js_error("Unsupported colour"))?;
        let overrides = overrides.unwrap_or_default();
        let config = EncoderConfig {
            codec,
            width,
            height,
            frame_rate: FrameRate { num: fps, den: 1 },
            quantizer: qp,
            intra_period: key_interval,
            block_log2: block_log2(codec),
            key_qp_offset: None,
            // Not asked for: the engine's flat setting under the preset's own
            // structure, as the CLI without --temporal-layers.
            temporal_layers: temporal_layers.unwrap_or(1),
            signal: nc_encoder::StreamSignal {
                colour: signalled_colour(codec, matrix),
                ..Default::default()
            },
            params: encoder_params(
                codec,
                preset_name,
                spatial_layers.unwrap_or(1),
                &overrides,
                film_grain,
                still_camera.unwrap_or(false),
                psy_rd.filter(|&strength| strength > 0.0),
                temporal_layers,
            )
            .map_err(js_error)?,
        };
        let inner = match codec {
            Codec::H264 => EncoderKind::H264(untraced(config).map_err(js_error)?),
            Codec::Hevc => EncoderKind::Hevc(untraced(config).map_err(js_error)?),
            Codec::Av1 => EncoderKind::Av1(untraced(config).map_err(js_error)?),
            Codec::Vp9 => EncoderKind::Vp9(untraced(config).map_err(js_error)?),
            Codec::Av2 => EncoderKind::Av2(untraced(config).map_err(js_error)?),
            Codec::Vvc => EncoderKind::Vvc(untraced(config).map_err(js_error)?),
        };
        Ok(Self {
            inner,
            width,
            height,
            matrix,
            key: false,
            temporal_layer: 0,
            quantizer: qp,
            repeat: false,
            rtp_frames: Vec::new(),
            sent_frames: VecDeque::with_capacity(FEEDBACK_HISTORY),
        })
    }

    /// Encode one source frame as an access unit / AV1 temporal unit:
    /// empty when the input repeated the picture ([`BrowserEncoder::repeat`]).
    /// # Errors
    /// Rejects a frame of another size or colour than the configuration's.
    pub fn encode(&mut self, source: &SourceFrame) -> Result<Vec<u8>, JsValue> {
        self.encode_timed(source, None)
    }

    /// [`BrowserEncoder::encode`] for a frame captured at `timestamp_us`
    /// (microseconds, any origin): a live source whose frames may be skipped.
    /// Rate control budgets the frame for the time since the previous one, so
    /// the bitrate holds in real time.
    /// # Errors
    /// As [`BrowserEncoder::encode`].
    pub fn encode_at(
        &mut self,
        source: &SourceFrame,
        timestamp_us: f64,
    ) -> Result<Vec<u8>, JsValue> {
        // Microsecond capture times are integers well inside f64's exact range.
        #[allow(clippy::cast_possible_truncation, reason = "integral microseconds")]
        self.encode_timed(source, Some(timestamp_us.round() as i64))
    }

    fn encode_timed(
        &mut self,
        source: &SourceFrame,
        timestamp_us: Option<i64>,
    ) -> Result<Vec<u8>, JsValue> {
        let picture = self.input(source)?;
        let frame = self.inner.encode(picture, timestamp_us);
        self.repeat = frame.metadata.held || frame.metadata.dropped;
        self.key = frame.metadata.frame_type == FrameType::Key && !self.repeat;
        self.temporal_layer = frame.metadata.temporal_layer;
        if !self.repeat {
            self.quantizer = frame.metadata.quantizer;
        }
        self.rtp_frames = nc_encoder::rtp_layer_frames(&frame);
        for layer in &self.rtp_frames {
            if self.sent_frames.len() == FEEDBACK_HISTORY {
                self.sent_frames.pop_front();
            }
            self.sent_frames.push_back((
                layer.frame_number,
                frame.metadata.index,
                layer.spatial_id,
            ));
        }
        Ok(frame.data)
    }

    /// Whether the encoder wants the second frame before the first
    /// (`look_ahead`): only before the first frame, under rate control, for
    /// codecs whose rate model sizes the first key from start-up camera
    /// motion. The caller then holds frame 0 back one frame.
    #[must_use]
    #[wasm_bindgen(getter)]
    pub fn wants_look_ahead(&self) -> bool {
        self.inner.wants_look_ahead()
    }

    /// Hand over the second source frame before encoding the first; both
    /// are still encoded in order afterwards.
    /// # Errors
    /// Rejects a frame of another size or colour than the configuration's.
    pub fn look_ahead(&mut self, source: &SourceFrame) -> Result<(), JsValue> {
        let picture = self.input(source)?;
        self.inner.look_ahead(picture).map_err(js_error)
    }

    /// The colour (`SourceFrame` names) the encoder expects and signals.
    #[must_use]
    #[wasm_bindgen(getter)]
    pub fn colour(&self) -> String {
        source::matrix_name(self.matrix).to_owned()
    }

    /// Enable or update realtime bitrate control without restarting references.
    /// # Errors
    /// Rejects invalid targets, peak rates or buffer durations.
    pub fn set_rate_control(
        &mut self,
        target_kbps: u32,
        peak_kbps: u32,
        buffer_ms: u32,
    ) -> Result<(), JsValue> {
        let mut config = RateControlConfig::new(u64::from(target_kbps) * 1000);
        config.peak_bps = Some(u64::from(peak_kbps) * 1000);
        config.buffer_ms = buffer_ms;
        self.inner.set_rate_control(config).map_err(js_error)
    }

    /// Request a keyframe on the next input, preserving rate-control history.
    pub fn request_keyframe(&mut self) {
        self.inner.request_keyframe();
    }

    /// Supply an explicit transport packet-loss rate hint (`0.0..=0.5`) for
    /// loss-aware CBR (`rate.loss_aware=1`).
    pub fn set_packet_loss_rate(&mut self, loss_rate: f32) {
        self.inner.set_packet_loss_rate(loss_rate);
    }

    /// Return to the fixed quantizer supplied at construction.
    pub fn disable_rate_control(&mut self) {
        self.inner.disable_rate_control();
    }

    /// Quantizer reported for the latest frame, in the codec's native scale.
    #[must_use]
    #[wasm_bindgen(getter)]
    pub fn quantizer(&self) -> u32 {
        self.quantizer
    }

    /// Fraction of the configured bitrate buffer currently occupied.
    #[must_use]
    #[wasm_bindgen(getter)]
    pub fn buffer_fullness(&self) -> f64 {
        self.inner
            .rate_control_stats()
            .map_or(0.0, |stats| stats.buffer_fullness)
    }

    /// Number of frames that exceeded the modeled bitrate buffer capacity.
    #[must_use]
    #[wasm_bindgen(getter)]
    pub fn buffer_overflows(&self) -> u32 {
        self.inner.rate_control_stats().map_or(0, |stats| {
            u32::try_from(stats.buffer_overflows).unwrap_or(u32::MAX)
        })
    }

    /// Whether the last input coded nothing (its packet is empty): it
    /// repeated the picture (frame hold) or rate control dropped it. Send
    /// nothing; the decoder keeps showing its last frame, which is the
    /// picture for this input.
    #[must_use]
    #[wasm_bindgen(getter)]
    pub fn repeat(&self) -> bool {
        self.repeat
    }

    /// Whether the last encoded packet is a key frame.
    #[must_use]
    #[wasm_bindgen(getter)]
    pub fn key(&self) -> bool {
        self.key
    }

    /// Temporal layer (`0..=2`) of the last encoded packet (`0` on flat streams).
    #[must_use]
    #[wasm_bindgen(getter)]
    pub fn temporal_layer(&self) -> u8 {
        self.temporal_layer
    }

    /// Loss feedback: the receiver is missing layer picture `frame_number`
    /// (the 16-bit number `RtpReceiver` reports, `RtpReceiver::lost_frames`,
    /// matched against the encoder's recent frames). The
    /// next frame repairs it from the acknowledged long-term reference, or
    /// is a key frame (a lost enhancement layer: an enhancement repair);
    /// a lost top-temporal-layer picture needs nothing
    /// (`Encoder::report_loss`, `Encoder::report_layer_loss`).
    /// # Errors
    /// Rejects numbers that are not non-negative integers.
    pub fn report_lost_frame(&mut self, frame_number: f64) -> Result<(), JsValue> {
        if let Some((tu, spatial_id)) = self.sent_frame(frame_index(frame_number)?) {
            self.inner.report_layer_loss(tu, spatial_id);
        }
        Ok(())
    }

    /// Loss feedback: the receiver decoded layer picture `frame_number`,
    /// which acknowledges a long-term reference marked on it
    /// (`Encoder::acknowledge_layer`).
    /// # Errors
    /// Rejects numbers that are not non-negative integers.
    pub fn acknowledge_frame(&mut self, frame_number: f64) -> Result<(), JsValue> {
        if let Some((tu, spatial_id)) = self.sent_frame(frame_index(frame_number)?) {
            self.inner.acknowledge_layer(tu, spatial_id);
        }
        Ok(())
    }
}

impl BrowserEncoder {
    /// The temporal unit and spatial id of recent layer picture
    /// `frame_number` (as the wire carries it: `wire_frame_number`).
    fn sent_frame(&self, frame_number: u64) -> Option<(u64, u8)> {
        self.sent_frames
            .iter()
            .rev()
            .find(|&&(number, _, _)| u64::from(wire_frame_number(number)) == frame_number)
            .map(|&(_, tu, spatial_id)| (tu, spatial_id))
    }

    /// The stream's layer structure and the last coded frame's layer
    /// pictures (empty when nothing was coded), for `RtpSender`.
    pub(crate) fn rtp_layers(&self) -> (LayerStructure, &[LayerFrame]) {
        (self.inner.rtp_layer_structure(), &self.rtp_frames)
    }

    /// `source`'s picture, if it matches the configuration.
    fn input<'a>(&self, source: &'a SourceFrame) -> Result<&'a Picture, JsValue> {
        let picture = source.picture();
        if (picture.width(), picture.height()) != (self.width, self.height) {
            return Err(js_error(
                "Source frame size does not match the configuration",
            ));
        }
        if source.matrix() != self.matrix {
            return Err(js_error(
                "Source frame colour does not match the configuration",
            ));
        }
        Ok(picture)
    }
}

/// What a stream of `codec` signals for input of `matrix`: its matrix
/// (with the matching primaries and transfer) and range. AV2's subset has
/// no colour syntax and signals nothing.
fn signalled_colour(codec: Codec, matrix: DisplayMatrix) -> ColourInfo {
    if codec == Codec::Av2 {
        return ColourInfo::default();
    }
    let (description, full_range) = match matrix {
        DisplayMatrix::Bt601Limited => (ColourDescription::BT601_525, false),
        DisplayMatrix::Bt709Limited => (ColourDescription::BT709, false),
        DisplayMatrix::Bt601Full => (ColourDescription::BT601_525, true),
        DisplayMatrix::Bt709Full => (ColourDescription::BT709, true),
    };
    ColourInfo {
        description: Some(description),
        full_range,
    }
}

#[derive(Debug)]
enum DecoderKind {
    H264(Box<nc_h264::Decoder>),
    Hevc(Box<nc_hevc::Decoder>),
    Av1(Box<nc_av1::Decoder>),
    Vp9(Box<nc_vp9::stream::Decoder>),
    Av2(Box<nc_av2::Decoder>),
    Vvc(Box<nc_vvc::Decoder>),
}

/// An independent subset decoder; no encoder instance or reconstruction is needed.
#[wasm_bindgen]
#[derive(Debug)]
pub struct BrowserDecoder {
    /// Every decoder shows its latest frame in place (`shown`) until its
    /// next decode: no output copy.
    inner: DecoderKind,
    /// Display kernels for the RGBA conversion.
    dsp: nc_dsp::Dsp,
    /// The latest frame as RGBA or packed I420 (whichever the display asked
    /// for last), reused across frames so the display path allocates nothing
    /// per frame.
    display: Vec<u8>,
    /// Reused eight-bit display samples for a deep frame only. Native deep
    /// reference pictures stay in their decoder and are never modified.
    deep_display: Option<Picture>,
    /// Whether the current display is the downshifted deep picture.
    display_is_deep: bool,
    /// The source frame `psnr` converts and compares against, reused
    /// across frames (no border: it is never predicted from).
    reference: Option<Picture>,
    /// Stream-size upscaled copy of a smaller decoded frame (spatial base
    /// layer or adaptive resolution), reused across frames when `psnr`
    /// scores against a full-resolution RGBA source.
    scaled_decoded: Option<Picture>,
    /// Frames decoded, for the transport's dependency signal (`decode_frame`).
    frames: ReceivedFrames,
    /// Whether the most recent `decode` / `decode_frame` call produced a shown
    /// picture (`false` when the selected operating point dropped the packet).
    last_shown: bool,
    /// The stream size the sender announced (`set_stream_size`), a floor
    /// under what the stream itself says: over RTP a VP9 spatial stream's
    /// layer frames arrive one by one, and a base frame can be decoded before
    /// any full-size one says how large the stream is.
    announced_size: Option<(usize, usize)>,
    /// The latest picture's analysis records, packed for the page
    /// (`analysis_frame`), reused across frames.
    #[cfg(feature = "analysis")]
    analysis: Vec<i16>,
    /// The latest PSNR map's squared error per block (`error_map`), reused
    /// across frames.
    #[cfg(feature = "analysis")]
    error_sums: Vec<u32>,
    /// The latest frame's luma at the scored size (`scored_luma`), reused.
    #[cfg(feature = "analysis")]
    scored_luma: Vec<u8>,
}

/// One packet's outcome (`nc_common::outcome::FrameOutcome`): decoded, or
/// frozen. On a frozen packet the page keeps showing the picture it shows
/// (the decoder may no longer hold it) and sends a loss report naming
/// `report_index`.
#[wasm_bindgen]
#[derive(Debug, Clone, Copy)]
pub struct DecodeOutcome(FrameOutcome);

#[wasm_bindgen]
impl DecodeOutcome {
    /// Whether a new picture was decoded.
    #[must_use]
    #[wasm_bindgen(getter)]
    pub fn decoded(&self) -> bool {
        self.0 == FrameOutcome::Decoded
    }

    /// Why the picture froze: `missing-reference` (an earlier frame was
    /// lost or refused), `missing-key` (no key frame yet) or `corrupt`
    /// (malformed or truncated packet); empty when decoded.
    #[must_use]
    #[wasm_bindgen(getter)]
    pub fn reason(&self) -> String {
        match self.0 {
            FrameOutcome::Decoded => String::new(),
            FrameOutcome::Frozen { reason, .. } => reason.name().to_owned(),
        }
    }

    /// The coded-frame index to report lost (the missing reference when
    /// the dependency list named it, else this frame), or -1 when decoded.
    #[must_use]
    #[wasm_bindgen(getter)]
    pub fn report_index(&self) -> f64 {
        match self.0 {
            FrameOutcome::Frozen {
                report: Some(index),
                ..
            } => index as f64,
            _ => -1.0,
        }
    }
}

/// Bytes of a packed `width` x `height` I420 frame.
fn packed_i420_len(width: usize, height: usize) -> usize {
    width * height + 2 * width.div_ceil(2) * height.div_ceil(2)
}

/// A frame index from JS (a non-negative integer below 2^53).
fn frame_index(value: f64) -> Result<u64, JsValue> {
    const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;
    if value.fract() == 0.0 && (0.0..=MAX_SAFE_INTEGER).contains(&value) {
        Ok(value as u64)
    } else {
        Err(js_error("Frame indices are non-negative integers"))
    }
}

#[wasm_bindgen]
impl BrowserDecoder {
    /// Create a decoder for per-frame Annex-B (H.264, HEVC, VVC), raw OBU
    /// (AV1, AV2) or VP9 frame packets.
    /// # Errors
    /// Rejects codec names other than h264, hevc, av1, vp9, av2 and vvc.
    #[wasm_bindgen(constructor)]
    pub fn new(codec: &str) -> Result<Self, JsValue> {
        let inner = match codec {
            "h264" => DecoderKind::H264(Box::default()),
            "hevc" => DecoderKind::Hevc(Box::default()),
            "av1" => DecoderKind::Av1(Box::default()),
            "vp9" => DecoderKind::Vp9(Box::default()),
            "av2" => DecoderKind::Av2(Box::default()),
            "vvc" => DecoderKind::Vvc(Box::default()),
            _ => return Err(js_error("Unknown codec")),
        };
        Ok(Self {
            inner,
            dsp: nc_dsp::Dsp::new(),
            display: Vec::new(),
            deep_display: None,
            display_is_deep: false,
            reference: None,
            scaled_decoded: None,
            frames: ReceivedFrames::default(),
            last_shown: false,
            announced_size: None,
            #[cfg(feature = "analysis")]
            analysis: Vec::new(),
            #[cfg(feature = "analysis")]
            error_sums: Vec::new(),
            #[cfg(feature = "analysis")]
            scored_luma: Vec::new(),
        })
    }

    #[cfg(feature = "analysis")]
    /// Switch coding-tool analysis on (from the next decoded picture) or
    /// off; returns whether this codec's decoder supports it (every
    /// codec). Only in the analysis build of the module; every
    /// picture's block records are then kept for `analysis_frame`.
    pub fn set_analysis(&mut self, on: bool) -> bool {
        let stats = || on.then(StreamStats::records_only);
        match &mut self.inner {
            DecoderKind::H264(d) => match stats() {
                Some(s) => d.collect_stats(s),
                None => drop(d.take_stats()),
            },
            DecoderKind::Hevc(d) => match stats() {
                Some(s) => d.collect_stats(s),
                None => drop(d.take_stats()),
            },
            DecoderKind::Av1(d) => match stats() {
                Some(s) => d.collect_stats(s),
                None => drop(d.take_stats()),
            },
            DecoderKind::Vp9(d) => match stats() {
                Some(s) => d.collect_stats(s),
                None => drop(d.take_stats()),
            },
            DecoderKind::Vvc(d) => match stats() {
                Some(s) => d.collect_stats(s),
                None => drop(d.take_stats()),
            },
            DecoderKind::Av2(d) => match stats() {
                Some(s) => d.collect_stats(s),
                None => drop(d.take_stats()),
            },
        }
        if !on {
            self.analysis = Vec::new();
        }
        true
    }

    #[cfg(feature = "analysis")]
    /// Pack the latest decoded picture's analysis records
    /// (`nc_common::stream_stats::pack_records`: `analysis_halfwords` `i16`
    /// values per record) into a reused buffer and return its byte offset
    /// in WASM memory, read as for `rgba_frame`; `analysis_length` is the
    /// number of `i16` values. Without analysis the buffer is empty.
    pub fn analysis_frame(&mut self) -> usize {
        let stats = match &self.inner {
            DecoderKind::H264(d) => d.stats(),
            DecoderKind::Hevc(d) => d.stats(),
            DecoderKind::Av1(d) => d.stats(),
            DecoderKind::Vp9(d) => d.stats(),
            DecoderKind::Vvc(d) => d.stats(),
            DecoderKind::Av2(d) => d.stats(),
        };
        match stats {
            Some(s) => stream_stats::pack_records(s.records(), &mut self.analysis),
            None => self.analysis.clear(),
        }
        self.analysis.as_ptr() as usize
    }

    #[cfg(feature = "analysis")]
    /// The number of `i16` values `analysis_frame` packed.
    #[must_use]
    #[wasm_bindgen(getter)]
    pub fn analysis_length(&self) -> usize {
        self.analysis.len()
    }

    #[cfg(feature = "analysis")]
    /// `i16` values per packed analysis record.
    #[must_use]
    #[wasm_bindgen(getter)]
    pub fn analysis_halfwords(&self) -> usize {
        stream_stats::PACKED_HALFWORDS
    }

    #[cfg(feature = "analysis")]
    /// The squared error of the latest decoded frame against the source frame
    /// the last `psnr` call scored it against, per block of the PSNR map's
    /// fixed grid (`error_map::block_sse`: luma blocks row by row, then Cb,
    /// then Cr), at the size `psnr` compared (`error_map_width` x
    /// `error_map_height`: a smaller spatial layer is upscaled to the stream
    /// size, as there). Returns the byte offset of the `u32` sums in WASM
    /// memory, read as for `rgba_frame`; `error_map_length` is their count.
    /// Only in the analysis build of the module.
    /// # Errors
    /// Rejects calls made before `psnr` has scored a decoded frame.
    pub fn error_map(&mut self) -> Result<usize, JsValue> {
        let mut sums = std::mem::take(&mut self.error_sums);
        let reference = self
            .reference
            .as_ref()
            .ok_or_else(|| js_error("No source frame scored yet"))?;
        let size = (reference.width(), reference.height());
        let shown = self.shown().ok_or_else(|| js_error("No decoded frame"))?;
        let decoded = if (shown.width(), shown.height()) == size {
            shown
        } else {
            self.scaled_decoded
                .as_ref()
                .filter(|p| (p.width(), p.height()) == size)
                .map(ShownPicture::whole)
                .ok_or_else(|| js_error("No scored frame of the source's size"))?
        };
        error_map::block_sse(&self.dsp, reference, decoded, &mut sums);
        self.error_sums = sums;
        Ok(self.error_sums.as_ptr() as usize)
    }

    #[cfg(feature = "analysis")]
    /// The number of `u32` sums `error_map` wrote.
    #[must_use]
    #[wasm_bindgen(getter)]
    pub fn error_map_length(&self) -> usize {
        self.error_sums.len()
    }

    #[cfg(feature = "analysis")]
    /// Width of the picture `error_map` measured (the source's).
    #[must_use]
    #[wasm_bindgen(getter)]
    pub fn error_map_width(&self) -> usize {
        self.reference.as_ref().map_or(0, Picture::width)
    }

    #[cfg(feature = "analysis")]
    /// Height of the picture `error_map` measured (the source's).
    #[must_use]
    #[wasm_bindgen(getter)]
    pub fn error_map_height(&self) -> usize {
        self.reference.as_ref().map_or(0, Picture::height)
    }

    #[cfg(feature = "analysis")]
    /// Copy the luma of the latest decoded frame at the size the last `psnr`
    /// call compared (a smaller spatial layer upscaled, as there) into a
    /// reused buffer and return its byte offset in WASM memory
    /// (`error_map_width * error_map_height` bytes, read as for
    /// `rgba_frame`): the distorted plane `ms_ssim_luma` scores in the
    /// metrics worker. Only in the analysis build.
    /// # Errors
    /// Rejects calls made before `psnr` has scored a decoded frame.
    pub fn scored_luma(&mut self) -> Result<usize, JsValue> {
        let mut luma = std::mem::take(&mut self.scored_luma);
        let reference = self
            .reference
            .as_ref()
            .ok_or_else(|| js_error("No source frame scored yet"))?;
        let size = (reference.width(), reference.height());
        let shown = self.shown().ok_or_else(|| js_error("No decoded frame"))?;
        let decoded = if (shown.width(), shown.height()) == size {
            shown
        } else {
            self.scaled_decoded
                .as_ref()
                .filter(|p| (p.width(), p.height()) == size)
                .map(ShownPicture::whole)
                .ok_or_else(|| js_error("No scored frame of the source's size"))?
        };
        luma.clear();
        decoded
            .plane(PlaneIndex::Y)
            .rows()
            .for_each(|row| luma.extend_from_slice(row));
        self.scored_luma = luma;
        Ok(self.scored_luma.as_ptr() as usize)
    }

    /// Announce the stream's full size (the sender's configured picture
    /// size), so a smaller layer decoded first is scored and shown against
    /// it (`stream_width`, `psnr`) as it is once a full-size frame came.
    pub fn set_stream_size(&mut self, width: usize, height: usize) {
        self.announced_size = Some((width, height));
    }

    /// Select the operating point (`0..=31` on AV1, `0..=2` on VP9; default `0`)
    /// before or between packets.
    /// # Errors
    /// Rejects non-zero operating points on codecs other than AV1 and VP9, and
    /// out-of-range operating points.
    pub fn set_operating_point(&mut self, op: u8) -> Result<(), JsValue> {
        if op > nc_av1::MAX_OPERATING_POINT {
            return Err(js_error("Operating point must be in 0..=31"));
        }
        match &mut self.inner {
            DecoderKind::Av1(d) => d.set_operating_point(op).map_err(js_error),
            DecoderKind::Vp9(d) => d.set_operating_point(op).map_err(js_error),
            _ if op == 0 => Ok(()),
            _ => Err(js_error(
                "Operating points are supported on AV1 and VP9 only",
            )),
        }
    }

    /// The `spatial_id` (`0..=3`) of the latest shown AV1 or VP9 frame (`0` on
    /// single-layer streams and other codecs).
    #[must_use]
    #[wasm_bindgen(getter)]
    pub fn spatial_id(&self) -> u8 {
        match &self.inner {
            DecoderKind::Av1(d) => d.shown_spatial_id().unwrap_or(0),
            DecoderKind::Vp9(d) => d.shown_spatial_id().unwrap_or(0),
            _ => 0,
        }
    }

    /// Sequence-header or stream maximum frame dimensions on AV1 and VP9, or
    /// the current frame dimensions on other codecs.
    fn stream_dimensions(&self) -> (usize, usize) {
        let (width, height) = self.coded_stream_dimensions();
        self.announced_size
            .map_or((width, height), |(w, h)| (width.max(w), height.max(h)))
    }

    /// The stream size the stream itself gives (see `stream_dimensions`).
    fn coded_stream_dimensions(&self) -> (usize, usize) {
        match &self.inner {
            DecoderKind::Av1(d) => d
                .max_frame_size()
                .unwrap_or_else(|| (self.width(), self.height())),
            DecoderKind::Vp9(d) => d
                .max_frame_size()
                .unwrap_or_else(|| (self.width(), self.height())),
            _ => (self.width(), self.height()),
        }
    }

    /// Maximum visible width of the stream (`max_frame_width` on AV1, or the
    /// current frame width on other codecs).
    #[must_use]
    #[wasm_bindgen(getter)]
    pub fn stream_width(&self) -> usize {
        self.stream_dimensions().0
    }

    /// Maximum visible height of the stream (`max_frame_height` on AV1, or the
    /// current frame height on other codecs).
    #[must_use]
    #[wasm_bindgen(getter)]
    pub fn stream_height(&self) -> usize {
        self.stream_dimensions().1
    }

    /// Decode one packet; the picture becomes the latest decoded frame.
    /// # Errors
    /// Every packet that does not decode, with its freeze reason
    /// (`missing-reference: ...`, `missing-key: ...`, `corrupt: ...`); a
    /// player uses `decode_frame` instead.
    pub fn decode(&mut self, packet: &[u8]) -> Result<(), JsValue> {
        let result = self.decode_packet(packet);
        match FrameOutcome::of(&result, None) {
            FrameOutcome::Decoded => Ok(()),
            FrameOutcome::Frozen { reason, .. } => Err(js_error(format!(
                "{}: {}",
                reason.name(),
                result.err().map(|e| e.to_string()).unwrap_or_default()
            ))),
        }
    }

    /// Decode coded frame `index` and report its outcome, never throwing
    /// for stream problems. `references` is the transport's dependency
    /// signal (the frames it predicts from; over RTP, the AV1 dependency
    /// descriptor), which RTP receivers should pass; else empty: H.264 and
    /// HEVC streams, and AV1 streams with frame ids (`av1.frame_ids`, or a
    /// long-term reference), then reveal a missing reference themselves; VP9
    /// and AV2 streams cannot (`docs/handoff/loss-resilience.md`).
    /// # Errors
    /// Rejects indices that are not non-negative integers.
    pub fn decode_frame(
        &mut self,
        packet: &[u8],
        index: f64,
        references: &[f64],
    ) -> Result<DecodeOutcome, JsValue> {
        let index = frame_index(index)?;
        let references = references
            .iter()
            .map(|&r| frame_index(r))
            .collect::<Result<Vec<u64>, JsValue>>()?;
        let mut frames = std::mem::take(&mut self.frames);
        let (outcome, _) = frames.receive(index, &references, || self.decode_packet(packet));
        self.frames = frames;
        Ok(DecodeOutcome(outcome))
    }

    /// Whether the latest [`Self::decode`] or [`Self::decode_frame`] call
    /// produced a new shown picture (`false` when the selected operating point
    /// dropped all frames in the packet, retaining the previous shown picture).
    #[must_use]
    #[wasm_bindgen(getter)]
    pub fn frame_shown(&self) -> bool {
        self.last_shown
    }

    /// Show the next picture the decoder has output but not shown yet
    /// (H.264, HEVC and VVC show in output order, so one packet of a
    /// stream that reorders can output several pictures, and
    /// [`Self::finish`] outputs the last ones); `false` when there is none,
    /// as for the other codecs, which show one picture per packet.
    /// # Errors
    /// A deep picture without an even 4:2:0 window.
    pub fn next_frame(&mut self) -> Result<bool, JsValue> {
        let shown = match &mut self.inner {
            DecoderKind::H264(d) => d.next_shown(),
            DecoderKind::Hevc(d) => d.next_shown(),
            DecoderKind::Vvc(d) => d.next_shown(),
            DecoderKind::Av1(_) | DecoderKind::Vp9(_) | DecoderKind::Av2(_) => false,
        };
        self.present(Ok(shown)).map_err(|e| js_error(e.to_string()))
    }

    /// The end of the stream: pictures still held for output order are
    /// output, for [`Self::next_frame`] to show.
    /// # Errors
    /// As [`Self::decode`] for the last picture.
    pub fn finish(&mut self) -> Result<(), JsValue> {
        let result = match &mut self.inner {
            DecoderKind::H264(d) => {
                d.flush();
                Ok(())
            }
            DecoderKind::Hevc(d) => d.flush(),
            DecoderKind::Vvc(d) => d.flush(),
            DecoderKind::Av1(_) | DecoderKind::Vp9(_) | DecoderKind::Av2(_) => Ok(()),
        };
        result.map_err(|e| js_error(e.to_string()))
    }

    /// One packet through this codec's decoder.
    fn decode_packet(&mut self, packet: &[u8]) -> Result<(), DecodeError> {
        if packet.len() > MAX_PACKET_BYTES {
            self.last_shown = false;
            return Err(DecodeError::Unsupported(
                "packet exceeds the 16 MiB browser limit",
            ));
        }
        let shown = match &mut self.inner {
            DecoderKind::H264(d) => d
                .decode_shown_any_depth(packet)
                .map(|()| d.shown().is_some() || d.shown_high().is_some()),
            DecoderKind::Hevc(d) => d
                .decode_shown_any_depth(packet)
                .map(|()| d.shown().is_some() || d.shown_high().is_some()),
            DecoderKind::Av1(d) => d.decode_any_depth(packet),
            DecoderKind::Vp9(d) => d.decode_and_show_any_depth(packet),
            DecoderKind::Av2(d) => d.decode_unit(packet).map(|()| d.next_output()),
            DecoderKind::Vvc(d) => d
                .decode_shown_any_depth(packet)
                .map(|()| d.shown().is_some() || d.shown_high().is_some()),
        };
        self.present(shown).map(|_| ())
    }

    /// Make the decoder's shown picture (when `shown` says there is a new
    /// one) the display's, downshifting a deep one; returns whether it did.
    fn present(&mut self, shown: Result<bool, DecodeError>) -> Result<bool, DecodeError> {
        self.last_shown = false;
        if !matches!(shown, Ok(true)) {
            return shown;
        }
        let deep = match &self.inner {
            DecoderKind::H264(d) => d.is_high_depth(),
            DecoderKind::Hevc(d) => d.is_high_depth(),
            DecoderKind::Av1(d) => d.is_high_depth(),
            DecoderKind::Vp9(d) => d.is_high_depth(),
            DecoderKind::Av2(_) => false,
            DecoderKind::Vvc(d) => d.is_high_depth(),
        };
        // Until a deep picture is downshifted below, the display is not the
        // deep one: a rejected deep window must not leave a stale display.
        self.display_is_deep = false;
        if deep {
            // A rejected display window/allocation must not advertise a frame.
            let (picture, depths) = Self::native_high_shown(&self.inner).ok_or(
                DecodeError::Unsupported("deep browser output needs an even 4:2:0 window"),
            )?;
            let size = (picture.width(), picture.height());
            if self
                .deep_display
                .as_ref()
                .is_none_or(|p| (p.width(), p.height()) != size)
            {
                self.deep_display = Some(
                    Picture::new(size.0, size.1, 0)
                        .map_err(|_| DecodeError::Unsupported("browser display dimensions"))?,
                );
            }
            pixels::downshift(
                picture,
                depths,
                self.deep_display.as_mut().expect("allocated display"),
            );
        }
        self.display_is_deep = deep;
        // A picture the page cannot show (not 4:2:0) counts as none shown.
        self.last_shown = self.shown().is_some();
        Ok(self.last_shown)
    }

    /// The latest decoded frame's visible samples. The page shows 4:2:0
    /// pictures only: a frame in another chroma format (a foreign stream)
    /// counts as none shown.
    fn shown(&self) -> Option<ShownPicture<'_>> {
        if self.display_is_deep {
            return self.deep_display.as_ref().map(ShownPicture::whole);
        }
        match &self.inner {
            DecoderKind::H264(d) => d.shown(),
            DecoderKind::Hevc(d) => d.shown(),
            DecoderKind::Av1(d) => d.shown(),
            DecoderKind::Vp9(d) => d.shown(),
            DecoderKind::Av2(d) => d.shown(),
            DecoderKind::Vvc(d) => d.shown(),
        }
        .filter(|shown| shown.chroma_format() == ChromaFormat::Yuv420)
    }

    /// Deep views have their own entry points: merely checking the depth of
    /// an eight-bit frame must not build/copy another set of plane views.
    fn native_high_shown(inner: &DecoderKind) -> Option<(ShownPicture<'_, u16>, BitDepths)> {
        match inner {
            DecoderKind::H264(d) => d.shown_high(),
            DecoderKind::Hevc(d) => d.shown_high(),
            DecoderKind::Av1(d) => d.shown_high(),
            DecoderKind::Vp9(d) => d.shown_high(),
            DecoderKind::Vvc(d) => d.shown_high(),
            DecoderKind::Av2(_) => None,
        }
        .filter(|(shown, _)| shown.chroma_format() == ChromaFormat::Yuv420)
    }

    fn native_shown(&self) -> Option<ShownFrame<'_>> {
        if self.display_is_deep {
            let (picture, depths) = Self::native_high_shown(&self.inner)?;
            Some(ShownFrame::High(picture, depths))
        } else {
            self.shown().map(ShownFrame::Eight)
        }
    }

    /// Bit depth of the native luma samples, or zero before the first frame.
    #[must_use]
    #[wasm_bindgen(getter)]
    pub fn bit_depth(&self) -> u32 {
        self.native_shown().map_or(0, |p| p.depths().luma.bits())
    }

    /// Native chroma sample depth, or zero before the first frame. HEVC may
    /// signal a different chroma depth from [`Self::bit_depth`].
    #[must_use]
    #[wasm_bindgen(getter)]
    pub fn chroma_bit_depth(&self) -> u32 {
        self.native_shown().map_or(0, |p| p.depths().chroma.bits())
    }

    /// Native I420 samples as u16 words, retaining every significant bit.
    /// At eight bits, words contain the original 0..255 values. For deep
    /// conformance checks use this method; display methods return eight bits.
    /// # Errors
    /// Rejects calls made before a picture has been decoded.
    pub fn decoded_i420_u16(&self) -> Result<Vec<u16>, JsValue> {
        let picture = self
            .native_shown()
            .ok_or_else(|| js_error("No decoded frame"))?;
        let mut samples = Vec::new();
        match picture {
            ShownFrame::Eight(p) => {
                for plane in PlaneIndex::ALL {
                    for row in p.plane(plane).rows() {
                        samples.extend(row.iter().copied().map(u16::from));
                    }
                }
            }
            ShownFrame::High(p, _) => {
                for plane in PlaneIndex::ALL {
                    for row in p.plane(plane).rows() {
                        samples.extend_from_slice(row);
                    }
                }
            }
        }
        Ok(samples)
    }

    /// Convert the latest frame to RGBA (`width * height * 4` bytes) with
    /// `colour` (the matrix and range of the samples, `SourceFrame` names)
    /// in a buffer this decoder reuses, and return its byte offset in the
    /// module's WASM memory. JS reads it through a view of `memory.buffer`,
    /// which is valid until the next call into the module (memory may grow);
    /// copying from it into a reused canvas buffer avoids a per-frame
    /// allocation. This is the CPU display path; `i420_frame` feeds a GPU
    /// conversion.
    /// # Errors
    /// Rejects unknown colours, and calls made before a frame has been
    /// decoded.
    pub fn rgba_frame(&mut self, colour: &str) -> Result<usize, JsValue> {
        let matrix = source::parse_matrix(colour).ok_or_else(|| js_error("Unsupported colour"))?;
        // Taken out so the frame can be borrowed while it is filled.
        let mut rgba = std::mem::take(&mut self.display);
        let picture = self.shown().ok_or_else(|| js_error("No decoded frame"))?;
        rgba.resize(picture.width() * picture.height() * 4, 0);
        pixels::to_rgba(&self.dsp, matrix, picture, &mut rgba);
        self.display = rgba;
        Ok(self.display.as_ptr() as usize)
    }

    /// Pack the latest frame's visible samples as I420 (Y, then Cb, then Cr,
    /// rows without padding: `packed_frame_len` bytes) into the reused display
    /// buffer and return its byte offset in WASM memory, read as for
    /// `rgba_frame`. A WebGL display uploads the three planes and converts
    /// them in a shader, moving 1.5 instead of 4 bytes per pixel.
    /// # Errors
    /// Rejects calls made before a frame has been decoded.
    pub fn i420_frame(&mut self) -> Result<usize, JsValue> {
        let mut packed = std::mem::take(&mut self.display);
        let picture = self.shown().ok_or_else(|| js_error("No decoded frame"))?;
        pixels::pack_i420(picture, &mut packed);
        self.display = packed;
        Ok(self.display.as_ptr() as usize)
    }

    /// PSNR-YUV of the latest decoded frame against the source frame it was
    /// coded from, packed I420 (`SourceFrame::packed`; 6:1:1 weighting).
    /// When the decoded frame is a smaller spatial layer or
    /// adaptive-resolution picture of the same stream, it is upscaled to the
    /// stream dimensions (`nc_dsp::display`) before scoring.
    /// # Errors
    /// Rejects calls made before a frame has been decoded, and a source
    /// whose byte count matches neither the decoded frame nor the stream.
    pub fn psnr(&mut self, i420: &[u8]) -> Result<f64, JsValue> {
        let (width, height) = (self.width(), self.height());
        if width == 0 {
            return Err(js_error("No decoded frame"));
        }
        let (stream_w, stream_h) = self.stream_dimensions();
        let (ref_w, ref_h) = if i420.len() == packed_i420_len(width, height) {
            (width, height)
        } else if stream_w > 0 && i420.len() == packed_i420_len(stream_w, stream_h) {
            (stream_w, stream_h)
        } else {
            return Err(js_error(
                "Source frame dimensions differ from the decoded frame",
            ));
        };
        let mut reference = match self.reference.take() {
            Some(p) if (p.width(), p.height()) == (ref_w, ref_h) => p,
            _ => Picture::new(ref_w, ref_h, 0).map_err(js_error)?,
        };
        pixels::unpack_i420(i420, &mut reference);
        let score = if (width, height) == (ref_w, ref_h) {
            let decoded = self.shown().ok_or_else(|| js_error("No decoded frame"))?;
            pixels::psnr(&self.dsp, &reference, decoded)
        } else {
            let mut scaled = match self.scaled_decoded.take() {
                Some(p) if (p.width(), p.height()) == (ref_w, ref_h) => p,
                _ => Picture::new(ref_w, ref_h, 0).map_err(js_error)?,
            };
            {
                let decoded = self.shown().ok_or_else(|| js_error("No decoded frame"))?;
                for plane in PlaneIndex::ALL {
                    display_scale_plane(
                        &decoded.plane(plane),
                        &mut scaled.plane_mut(plane).view_mut(),
                    );
                }
            }
            let score = pixels::psnr(&self.dsp, &reference, ShownPicture::whole(&scaled));
            self.scaled_decoded = Some(scaled);
            score
        };
        self.reference = Some(reference);
        Ok(score)
    }

    /// Visible width of the latest decoded frame, or zero before the first frame.
    #[must_use]
    #[wasm_bindgen(getter)]
    pub fn width(&self) -> usize {
        self.shown().map_or(0, |p| p.width())
    }

    /// Visible height of the latest decoded frame, or zero before the first frame.
    #[must_use]
    #[wasm_bindgen(getter)]
    pub fn height(&self) -> usize {
        self.shown().map_or(0, |p| p.height())
    }

    /// Latest display I420 samples. Deep pictures are truncated to eight bits;
    /// [`Self::decoded_i420_u16`] preserves the native samples for conformance.
    /// # Errors
    /// Rejects calls made before a frame has been decoded.
    pub fn decoded_i420(&self) -> Result<Vec<u8>, JsValue> {
        let picture = self.shown().ok_or_else(|| js_error("No decoded frame"))?;
        let mut bytes = Vec::new();
        pixels::pack_i420(picture, &mut bytes);
        Ok(bytes)
    }
}

#[cfg(feature = "analysis")]
/// MS-SSIM of two `width` x `height` luma planes (rows without padding), as
/// the evaluation scores it (`nc_dsp::ms_ssim`); `None` for a plane too
/// small for five scales. The demo's metrics worker calls it with a source
/// luma and `BrowserDecoder::scored_luma`. Only in the analysis build.
/// # Errors
/// Rejects planes whose length is not `width * height`.
#[wasm_bindgen]
pub fn ms_ssim_luma(
    reference: &[u8],
    distorted: &[u8],
    width: usize,
    height: usize,
) -> Result<Option<f64>, JsValue> {
    let view = |data| {
        nc_common::PlaneView::new(data, width, width, height)
            .filter(|_| data.len() == width * height)
    };
    let (Some(a), Some(b)) = (view(reference), view(distorted)) else {
        return Err(js_error("Planes must be width * height bytes"));
    };
    Ok(nc_dsp::ms_ssim::ms_ssim(&a, &b))
}

/// `codec`'s registered parameters, as a JSON array of `{name, default,
/// min, max, doc}` (defaults are the codec's own).
/// # Errors
/// Rejects unknown codec names.
#[wasm_bindgen]
pub fn parameter_registry(codec: &str) -> Result<String, JsValue> {
    let codec = options::parse_codec(codec).ok_or_else(|| js_error("Unknown codec"))?;
    Ok(options::registry_json(codec))
}

/// What the page may offer for `codec`, as JSON `{filmGrain, blockQp,
/// temporalLayers, secondReference}`.
/// # Errors
/// Rejects unknown codec names.
#[wasm_bindgen]
pub fn codec_options(codec: &str) -> Result<String, JsValue> {
    let codec = options::parse_codec(codec).ok_or_else(|| js_error("Unknown codec"))?;
    Ok(options::options_json(codec))
}

/// The bad lines of a `name=value` override list for `codec`, as a JSON
/// array of `{line, message}` (empty when every line is valid).
/// # Errors
/// Rejects unknown codec names.
#[wasm_bindgen]
pub fn check_parameters(codec: &str, text: &str) -> Result<String, JsValue> {
    let codec = options::parse_codec(codec).ok_or_else(|| js_error("Unknown codec"))?;
    Ok(match options::parse_overrides(codec, text) {
        Ok(_) => "[]".to_owned(),
        Err(errors) => options::errors_json(&errors),
    })
}

#[cfg(test)]
mod preset_tests {
    use super::*;
    use nc_av1::Av1Backend;
    use nc_encoder::CodecBackend;

    /// `params` as a non-base frame codes with them (`nonbase.<name>` on
    /// top): AV1 Fast runs the pre-transform skip on those frames only
    /// (`presets/av1/fast.toml`, 2026-12-03).
    fn on_non_base_frames(params: &ParamOverrides) -> ParamOverrides {
        let (nonbase, rest) = params.split_prefix("nonbase.");
        rest.overlaid_with(&nonbase)
    }

    #[test]
    fn av1_fast_uses_adaptive_chroma_and_residual_rejection() {
        let fast = nc_encoder::preset_params(Codec::Av1, 1, "fast").unwrap();
        let fast = on_non_base_frames(&fast);
        for (name, expected) in [("av1.transform_rd_skip", 2.0), ("av1.pre_tx_skip", 1.0)] {
            let spec = Av1Backend::PARAM_SPECS
                .iter()
                .flat_map(|specs| specs.iter())
                .find(|s| s.name == name)
                .unwrap();
            assert_eq!(fast.value(spec), expected);
        }
        // Medium is the codec's Default: its preset sets only the rung's front slope
        // and the learned structure choice's codec and speed inputs.
        let medium = encoder_params(Codec::Av1, "medium", 1, "", false, false, None, None).unwrap();
        assert_eq!(
            medium.names().collect::<Vec<_>>(),
            [
                "rate.compute_weight",
                "rate.preset_codec",
                "rate.preset_speed"
            ]
        );
    }

    #[test]
    fn film_grain_is_av1_only() {
        let fast = nc_encoder::preset_params(Codec::Av1, 1, "fast").unwrap();
        let grain = encoder_params(Codec::Av1, "fast", 1, "", true, false, None, None).unwrap();
        let enable = nc_av1::Av1Backend::PARAM_SPECS
            .iter()
            .flat_map(|specs| specs.iter())
            .find(|s| s.name == "grain.enable")
            .unwrap();
        assert_eq!(fast.value(enable), 0.0);
        assert_eq!(grain.value(enable), 1.0);
        for codec in [Codec::H264, Codec::Hevc, Codec::Vvc, Codec::Vp9, Codec::Av2] {
            assert!(encoder_params(codec, "medium", 1, "", true, false, None, None).is_err());
        }
    }

    #[test]
    fn overrides_apply_over_the_preset() {
        let spec = |name| {
            nc_av1::Av1Backend::PARAM_SPECS
                .iter()
                .flat_map(|specs| specs.iter())
                .find(|s| s.name == name)
                .unwrap()
        };
        let params = encoder_params(
            Codec::Av1,
            "fast",
            1,
            "av1.pre_tx_skip_score = 60",
            false,
            false,
            None,
            None,
        )
        .unwrap();
        assert_eq!(params.value(spec("av1.pre_tx_skip_score")), 60.0);
        assert_eq!(
            on_non_base_frames(&params).value(spec("av1.pre_tx_skip")),
            1.0,
            "the rest of Fast stays"
        );
        let error = encoder_params(
            Codec::Av1,
            "medium",
            1,
            "\nav1.nope=1",
            false,
            false,
            None,
            None,
        )
        .unwrap_err();
        assert!(
            error.starts_with("parameter line 2: unknown parameter"),
            "{error}"
        );
    }

    #[test]
    fn psy_rd_lies_over_the_overrides() {
        let on = encoder_params(
            Codec::Hevc,
            "medium",
            1,
            "psy.rd_strength = 3",
            false,
            false,
            Some(1.5),
            None,
        )
        .unwrap();
        assert_eq!(on.get("psy.rd_strength"), Some(1.5));
        let off = encoder_params(Codec::Hevc, "medium", 1, "", false, false, None, None).unwrap();
        assert_eq!(off.get("psy.rd_strength"), None);
    }

    #[test]
    fn still_camera_lies_over_the_preset_under_overrides() {
        let on = encoder_params(
            Codec::Av1,
            "fast",
            1,
            "decision.noise_skip = 2",
            false,
            true,
            None,
            None,
        )
        .unwrap();
        let expected = nc_encoder::still_camera_params();
        assert_eq!(
            on.get("planner.noise_split"),
            expected.get("planner.noise_split")
        );
        assert_eq!(on.get("rate.skip_budget"), expected.get("rate.skip_budget"));
        assert_eq!(on.get("decision.noise_skip"), Some(2.0));
        let off = encoder_params(Codec::Av1, "fast", 1, "", false, false, None, None).unwrap();
        assert_eq!(
            off,
            nc_encoder::preset_params(Codec::Av1, 1, "fast").unwrap()
        );
    }

    #[test]
    fn layers_come_from_the_rung_s_layered_file() {
        let layers = |codec, preset, layers| {
            encoder_params(codec, preset, layers, "", false, false, None, None)
                .map(|p| p.get(SPATIAL_LAYERS_PARAM))
        };
        assert_eq!(layers(Codec::Av1, "fast", 3), Ok(Some(3.0)));
        assert_eq!(layers(Codec::Vp9, "medium", 2), Ok(Some(2.0)));
        assert!(layers(Codec::Av1, "faster", 2).is_err());
        assert!(layers(Codec::H264, "medium", 2).is_err());
        assert!(encoder_params(Codec::H264, "veryfast", 1, "", false, false, None, None).is_ok());
        assert!(encoder_params(Codec::Hevc, "veryfast", 1, "", false, false, None, None).is_err());
    }
}

#[cfg(test)]
mod input_tests {
    use super::*;

    /// (temporal layers, every parameter) an encoder resolved.
    fn resolved<B: CodecBackend>(encoder: &Encoder<B>) -> (u8, Vec<(String, f32)>) {
        let config = encoder.config();
        let params = config
            .params
            .names()
            .map(|n| (n.to_owned(), config.params.get(n).unwrap()));
        (config.temporal_layers, params.collect())
    }

    /// The page's layer choice resolves to the configuration the CLI builds for
    /// `--preset P [--temporal-layers N]` (nc-cli `params.rs`: the preset, then
    /// `requested_temporal_layers` over it; `EncoderConfig::temporal_layers` the
    /// count, 1 without one), so the same choice codes the same stream; without a
    /// choice it is the CLI without the option (and the C API's 0).
    #[test]
    fn a_layer_choice_resolves_as_the_cli_option() {
        for (name, codec, preset) in [
            ("h264", Codec::H264, "medium"),
            ("av1", Codec::Av1, "veryfast"),
        ] {
            for request in [None, Some(1), Some(2), Some(3)] {
                let web = BrowserEncoder::new(
                    name, 64, 64, 30, 30, 300, preset, None, false, None, None, None, None, request,
                )
                .unwrap();
                let mut params = nc_encoder::preset_params(codec, 1, preset).unwrap();
                if let Some(count) = request {
                    params = params.overlaid_with(&nc_encoder::requested_temporal_layers(count));
                }
                let cli = EncoderConfig {
                    codec,
                    width: 64,
                    height: 64,
                    frame_rate: FrameRate { num: 30, den: 1 },
                    quantizer: 30,
                    intra_period: 300,
                    block_log2: block_log2(codec),
                    key_qp_offset: None,
                    temporal_layers: request.unwrap_or(1),
                    signal: nc_encoder::StreamSignal::default(),
                    params,
                };
                let (web_side, cli_side) = match (&web.inner, codec) {
                    (EncoderKind::H264(encoder), Codec::H264) => (
                        resolved(encoder),
                        resolved(&Encoder::<nc_h264::H264Backend>::new(cli).unwrap()),
                    ),
                    (EncoderKind::Av1(encoder), Codec::Av1) => (
                        resolved(encoder),
                        resolved(&Encoder::<nc_av1::Av1Backend>::new(cli).unwrap()),
                    ),
                    _ => unreachable!("the codecs above"),
                };
                assert_eq!(web_side, cli_side, "{name} {preset} {request:?}");
            }
        }
    }

    /// `rgba` as a source frame (BT.601, the RGBA path) and its packed I420.
    fn source_of(width: usize, height: usize, rgba: &[u8]) -> (SourceFrame, Vec<u8>) {
        let mut source = SourceFrame::new(width, height).unwrap();
        source.from_rgba(rgba).unwrap();
        let mut packed = Vec::new();
        pixels::pack_i420(ShownPicture::whole(source.picture()), &mut packed);
        (source, packed)
    }

    #[test]
    fn an_announced_stream_size_is_a_floor_under_the_streams_own() {
        let mut decoder = BrowserDecoder::new("vp9").unwrap();
        assert_eq!(decoder.stream_dimensions(), (0, 0));
        decoder.set_stream_size(640, 360);
        assert_eq!(
            (decoder.stream_width(), decoder.stream_height()),
            (640, 360)
        );
    }

    #[test]
    fn visible_input_matches_extended_borders_for_every_codec() {
        let (width, height) = (128, 72);
        for (codec, qp) in [
            ("h264", 32),
            ("hevc", 32),
            ("vvc", 32),
            ("av1", 140),
            ("vp9", 140),
            ("av2", 140),
        ] {
            let make = || {
                BrowserEncoder::new(
                    codec, width, height, qp, 30, 300, "fast", None, false, None, None, None, None,
                    None,
                )
                .unwrap()
            };
            let (mut visible, mut extended) = (make(), make());
            let mut padded = Picture::new(width, height, 64).unwrap();
            for frame in 0..3 {
                let rgba: Vec<u8> = (0..4 * width * height)
                    .map(|i| (i * 17 + i / 37 + frame * 53) as u8)
                    .collect();
                let (source, _) = source_of(width, height, &rgba);
                pixels::from_rgba(&nc_dsp::Dsp::new(), &rgba, &mut padded);
                padded.extend_borders();
                assert_eq!(
                    visible.encode(&source).unwrap(),
                    extended.inner.encode(&padded, None).data,
                    "{codec} frame {frame}"
                );
            }
        }
    }

    #[test]
    fn av1_and_vp9_spatial_sparse_enhancement_score_psnr_on_both_layer_sizes() {
        // 1.5x scaling (192x108 enhancement, 128x72 base) with enhancement every 6 TUs.
        let (width, height) = (192, 108);
        let overrides = "spatial.layers=2\nspatial.base_scale=0.6666667\nspatial.enhancement_interval=6\nhold.enable=0";
        for codec in ["av1", "vp9"] {
            let mut encoder = BrowserEncoder::new(
                codec,
                width,
                height,
                140,
                30,
                30,
                "fast",
                Some(overrides.to_owned()),
                false,
                None,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            let mut full_decoder = BrowserDecoder::new(codec).unwrap();
            let mut base_decoder = BrowserDecoder::new(codec).unwrap();
            base_decoder.set_operating_point(1).unwrap();

            for frame in 0..8 {
                let rgba: Vec<u8> = (0..4 * width * height)
                    .map(|i| (i * 13 + i / 29 + frame * 31) as u8)
                    .collect();
                let (source, packed) = source_of(width, height, &rgba);
                let packet = encoder.encode(&source).unwrap();
                full_decoder.decode(&packet).unwrap();
                base_decoder.decode(&packet).unwrap();

                let expected_full = matches!(frame, 0 | 6);
                if expected_full {
                    assert_eq!(
                        (full_decoder.width(), full_decoder.height()),
                        (192, 108),
                        "{codec} frame {frame}"
                    );
                    assert_eq!(full_decoder.spatial_id(), 1, "{codec} frame {frame}");
                } else {
                    assert_eq!(
                        (full_decoder.width(), full_decoder.height()),
                        (128, 72),
                        "{codec} frame {frame}"
                    );
                    assert_eq!(full_decoder.spatial_id(), 0, "{codec} frame {frame}");
                }
                assert_eq!(
                    (base_decoder.width(), base_decoder.height()),
                    (128, 72),
                    "{codec} frame {frame}"
                );
                assert_eq!(base_decoder.spatial_id(), 0, "{codec} frame {frame}");

                let worker_psnr = full_decoder.psnr(&packed).unwrap();
                assert!(
                    worker_psnr > 18.0,
                    "{codec} frame {frame} psnr {worker_psnr}"
                );
                assert!(base_decoder.psnr(&packed).unwrap() > 18.0);
            }
        }
    }

    #[test]
    fn av1_three_layer_l3t1_and_l3t3_operating_points_report_size_and_layer() {
        let (width, height) = (256, 144);
        let mut web_encoder = BrowserEncoder::new(
            "av1",
            width,
            height,
            140,
            30,
            30,
            "fast",
            Some("spatial.layers=3\nhold.enable=0".to_owned()),
            false,
            None,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        let mut l3t1_decoders: Vec<BrowserDecoder> = (0..3u8)
            .map(|op| {
                let mut d = BrowserDecoder::new("av1").unwrap();
                d.set_operating_point(op).unwrap();
                d
            })
            .collect();
        for frame in 0..4 {
            let rgba: Vec<u8> = (0..4 * width * height)
                .map(|i| (i * 11 + i / 23 + frame * 29) as u8)
                .collect();
            let (source, packed) = source_of(width, height, &rgba);
            let packet = web_encoder.encode(&source).unwrap();
            for (op, dec) in l3t1_decoders.iter_mut().enumerate() {
                dec.decode(&packet).unwrap();
                let expected_sid = 2 - op as u8;
                let expected_dim = match expected_sid {
                    0 => (64, 36),
                    1 => (128, 72),
                    _ => (256, 144),
                };
                assert_eq!(dec.spatial_id(), expected_sid, "l3t1 op {op} frame {frame}");
                assert_eq!(
                    (dec.width(), dec.height()),
                    expected_dim,
                    "l3t1 op {op} frame {frame}"
                );
                assert_eq!((dec.stream_width(), dec.stream_height()), (width, height));
                assert!(dec.psnr(&packed).unwrap() > 16.0);
            }
        }

        // Full 9-operating-point L3T3 stream decoded through BrowserDecoder.
        let mut params = nc_encoder::ParamOverrides::default().coding_every_frame();
        params.set("spatial.layers", 3.0);
        params.set("layers.adaptive", 0.0);
        let config = EncoderConfig {
            codec: Codec::Av1,
            width,
            height,
            frame_rate: FrameRate { num: 30, den: 1 },
            quantizer: 140,
            intra_period: 30,
            block_log2: 4,
            key_qp_offset: None,
            temporal_layers: 3,
            signal: nc_encoder::StreamSignal::default(),
            params,
        };
        let mut l3t3_enc = Encoder::<nc_av1::Av1Backend>::new(config).unwrap();
        let mut l3t3_decoders: Vec<BrowserDecoder> = (0..9u8)
            .map(|op| {
                let mut d = BrowserDecoder::new("av1").unwrap();
                d.set_operating_point(op).unwrap();
                d
            })
            .collect();
        let mut pic = Picture::new(width, height, 0).unwrap();
        for frame in 0..5 {
            let rgba: Vec<u8> = (0..4 * width * height)
                .map(|i| (i * 11 + i / 23 + frame * 29) as u8)
                .collect();
            pixels::from_rgba(&nc_dsp::Dsp::new(), &rgba, &mut pic);
            let pkt = l3t3_enc.encode(&pic);
            for (op, dec) in l3t3_decoders.iter_mut().enumerate() {
                dec.decode(&pkt.data).unwrap();
                let expected_sid = 2 - (op as u8) / 3;
                let expected_dim = match expected_sid {
                    0 => (64, 36),
                    1 => (128, 72),
                    _ => (256, 144),
                };
                assert_eq!(dec.spatial_id(), expected_sid, "l3t3 op {op} frame {frame}");
                assert_eq!(
                    (dec.width(), dec.height()),
                    expected_dim,
                    "l3t3 op {op} frame {frame}"
                );
                assert_eq!((dec.stream_width(), dec.stream_height()), (width, height));
            }
        }
    }

    #[test]
    fn av1_three_layer_ksvc_extracted_streams_decode_in_browser() {
        let (width, height) = (256, 144);
        let mut ksvc_encoder = BrowserEncoder::new(
            "av1",
            width,
            height,
            140,
            30,
            30,
            "medium",
            Some("spatial.inter_layer=2\nhold.enable=0".to_owned()),
            false,
            None,
            None,
            Some(3),
            None,
            None,
        )
        .unwrap();
        let mut ksvc_extractors: Vec<nc_av1::Av1StreamExtractor> = (0..3u8)
            .map(|op| nc_av1::Av1StreamExtractor::new(op).unwrap())
            .collect();
        let mut ksvc_decoders: Vec<BrowserDecoder> = (0..3)
            .map(|_| BrowserDecoder::new("av1").unwrap())
            .collect();
        for frame in 0..4 {
            let rgba: Vec<u8> = (0..4 * width * height)
                .map(|i| (i * 17 + i / 19 + frame * 37) as u8)
                .collect();
            let (source, packed) = source_of(width, height, &rgba);
            let packet = ksvc_encoder.encode(&source).unwrap();
            for op in 0..3usize {
                let (rx_bytes, _) = ksvc_extractors[op]
                    .extract_temporal_unit(&packet)
                    .unwrap()
                    .unwrap();
                let expected_sid = (2 - op) as u8;
                if frame > 0 {
                    assert_eq!(
                        nc_av1::temporal_unit_layers(&rx_bytes).unwrap(),
                        vec![(0, expected_sid)]
                    );
                }
                ksvc_decoders[op].decode(&rx_bytes).unwrap();
                assert_eq!(ksvc_decoders[op].spatial_id(), expected_sid);
                assert!(ksvc_decoders[op].psnr(&packed).unwrap() > 16.0);
            }
        }
    }

    #[test]
    fn vp9_three_layer_and_ksvc_operating_points_decode_in_browser() {
        let (width, height) = (256, 128);
        let mut ksvc_encoder = BrowserEncoder::new(
            "vp9",
            width,
            height,
            140,
            30,
            30,
            "medium",
            Some("spatial.inter_layer=2\nhold.enable=0".to_owned()),
            false,
            None,
            None,
            Some(3),
            None,
            None,
        )
        .unwrap();
        let mut op_decoders: Vec<BrowserDecoder> = (0..3u8)
            .map(|op| {
                let mut d = BrowserDecoder::new("vp9").unwrap();
                d.set_operating_point(op).unwrap();
                d
            })
            .collect();
        let mut extractors: Vec<nc_vp9::Vp9StreamExtractor> = (0..3u8)
            .map(|op| nc_vp9::Vp9StreamExtractor::new(op).unwrap())
            .collect();
        let mut ext_decoders: Vec<BrowserDecoder> = (0..3)
            .map(|_| BrowserDecoder::new("vp9").unwrap())
            .collect();
        for frame in 0..4 {
            let rgba: Vec<u8> = (0..4 * width * height)
                .map(|i| (i * 17 + i / 19 + frame * 37) as u8)
                .collect();
            let (source, packed) = source_of(width, height, &rgba);
            let packet = ksvc_encoder.encode(&source).unwrap();
            for op in 0..3usize {
                let expected_sid = (2 - op) as u8;
                let expected_dim = match expected_sid {
                    0 => (64, 32),
                    1 => (128, 64),
                    _ => (256, 128),
                };
                op_decoders[op].decode(&packet).unwrap();
                assert_eq!(op_decoders[op].spatial_id(), expected_sid);
                assert_eq!(
                    (op_decoders[op].width(), op_decoders[op].height()),
                    expected_dim
                );
                assert_eq!(
                    (
                        op_decoders[op].stream_width(),
                        op_decoders[op].stream_height()
                    ),
                    (width, height)
                );
                assert!(op_decoders[op].psnr(&packed).unwrap() > 16.0);

                let (rx_bytes, _) = extractors[op].extract_packet(&packet).unwrap().unwrap();
                ext_decoders[op].decode(&rx_bytes).unwrap();
                assert_eq!(
                    (ext_decoders[op].width(), ext_decoders[op].height()),
                    expected_dim
                );
                if op == 0 {
                    assert!(ext_decoders[op].psnr(&packed).unwrap() > 16.0);
                }
            }
        }
    }

    #[test]
    fn browser_encoder_reports_l1t3_temporal_layers() {
        let (width, height) = (128, 96);
        for (codec, qp) in [("av1", 140), ("vp9", 140)] {
            let mut encoder = BrowserEncoder::new(
                codec,
                width,
                height,
                qp,
                30,
                30,
                "medium",
                Some("layers.count=3\nlayers.adaptive=0\nhold.enable=0".to_owned()),
                false,
                None,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            let mut decoder = BrowserDecoder::new(codec).unwrap();
            let mut seen = Vec::new();
            for frame in 0..5 {
                let rgba: Vec<u8> = (0..4 * width * height)
                    .map(|i| (i * 13 + i / 17 + frame * 31) as u8)
                    .collect();
                let (source, _packed) = source_of(width, height, &rgba);
                let packet = encoder.encode(&source).unwrap();
                seen.push(encoder.temporal_layer());
                if encoder.temporal_layer() <= 1 {
                    decoder.decode(&packet).unwrap();
                }
            }
            assert_eq!(seen, vec![0, 2, 1, 2, 0]);
        }
    }

    #[test]
    fn browser_decoder_switches_svc3_operating_points_mid_stream() {
        let (width, height) = (256, 128);
        for codec in ["av1", "vp9"] {
            let mut encoder = BrowserEncoder::new(
                codec,
                width,
                height,
                160,
                30,
                900,
                "medium",
                Some("hold.enable=0".to_owned()),
                false,
                None,
                None,
                Some(3),
                None,
                None,
            )
            .unwrap();
            let mut decoder = BrowserDecoder::new(codec).unwrap();
            for frame in 0..8 {
                let rgba: Vec<u8> = (0..4 * width * height)
                    .map(|i| (i * 11 + i / 13 + frame * 29) as u8)
                    .collect();
                let (source, _) = source_of(width, height, &rgba);
                if frame == 2 {
                    decoder.set_operating_point(1).unwrap();
                } else if frame == 4 {
                    decoder.set_operating_point(2).unwrap();
                } else if frame == 6 {
                    encoder.request_keyframe();
                    decoder.set_operating_point(1).unwrap();
                } else if frame == 7 {
                    encoder.request_keyframe();
                    decoder.set_operating_point(0).unwrap();
                }
                let packet = encoder.encode(&source).unwrap();
                decoder.decode(&packet).unwrap();
                assert!(decoder.frame_shown());
                let expected = match frame {
                    0 | 1 | 7 => (256, 128),
                    2 | 3 | 6 => (128, 64),
                    _ => (64, 32),
                };
                assert_eq!((decoder.width(), decoder.height()), expected);
            }
        }
    }
}
