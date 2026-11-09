//! Browser bindings for independent nanocodec encoders and subset decoders.
//! The UI transfers RGBA frames to workers; compressed bytes alone cross the
//! encoder/decoder boundary. No reconstruction-buffer shortcut is used.

#![forbid(unsafe_code)]

mod pixels;

use nc_common::{Picture, RawFrame, ShownPicture};
use nc_encoder::{
    Codec, EncodedFrame, Encoder, EncoderConfig, FrameRate, FrameType, ParamOverrides,
    RateControlConfig, RateControlError, RateControlStats,
};
use wasm_bindgen::prelude::*;

/// Leaf block size of the browser encoders: 16x16.
const BLOCK_LOG2: u8 = 4;
/// The AV2 backend accepts only 8x8 leaves (`docs/handoff/vp9-av2.md`).
const AV2_BLOCK_LOG2: u8 = 3;

#[derive(Debug)]
enum EncoderKind {
    H264(Box<Encoder<nc_h264::H264Backend>>),
    Hevc(Box<Encoder<nc_hevc::HevcBackend>>),
    Av1(Box<Encoder<nc_av1::Av1Backend>>),
    Vp9(Box<Encoder<nc_vp9::Vp9Backend>>),
    Av2(Box<Encoder<nc_av2::Av2Backend>>),
}

impl EncoderKind {
    fn set_rate_control(&mut self, config: RateControlConfig) -> Result<(), RateControlError> {
        match self {
            Self::H264(e) => e.set_rate_control(config),
            Self::Hevc(e) => e.set_rate_control(config),
            Self::Av1(e) => e.set_rate_control(config),
            Self::Vp9(e) => e.set_rate_control(config),
            Self::Av2(e) => e.set_rate_control(config),
        }
    }

    fn request_keyframe(&mut self) {
        match self {
            Self::H264(e) => e.request_keyframe(),
            Self::Hevc(e) => e.request_keyframe(),
            Self::Av1(e) => e.request_keyframe(),
            Self::Vp9(e) => e.request_keyframe(),
            Self::Av2(e) => e.request_keyframe(),
        }
    }

    fn disable_rate_control(&mut self) {
        match self {
            Self::H264(e) => e.disable_rate_control(),
            Self::Hevc(e) => e.disable_rate_control(),
            Self::Av1(e) => e.disable_rate_control(),
            Self::Vp9(e) => e.disable_rate_control(),
            Self::Av2(e) => e.disable_rate_control(),
        }
    }

    fn rate_control_stats(&self) -> Option<RateControlStats> {
        match self {
            Self::H264(e) => e.rate_control_stats(),
            Self::Hevc(e) => e.rate_control_stats(),
            Self::Av1(e) => e.rate_control_stats(),
            Self::Vp9(e) => e.rate_control_stats(),
            Self::Av2(e) => e.rate_control_stats(),
        }
    }

    fn wants_look_ahead(&self) -> bool {
        match self {
            Self::H264(e) => e.wants_look_ahead(),
            Self::Hevc(e) => e.wants_look_ahead(),
            Self::Av1(e) => e.wants_look_ahead(),
            Self::Vp9(e) => e.wants_look_ahead(),
            Self::Av2(e) => e.wants_look_ahead(),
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
        }
    }

    fn encode(&mut self, source: &Picture) -> EncodedFrame {
        match self {
            Self::H264(e) => e.encode(source),
            Self::Hevc(e) => e.encode(source),
            Self::Av1(e) => e.encode(source),
            Self::Vp9(e) => e.encode(source),
            Self::Av2(e) => e.encode(source),
        }
    }
}

/// One browser encoder. A separate decoder instance consumes only its packets.
#[wasm_bindgen]
#[derive(Debug)]
pub struct BrowserEncoder {
    inner: EncoderKind,
    source: Picture,
    /// Input conversion kernels.
    dsp: nc_dsp::Dsp,
    key: bool,
    quantizer: u32,
}

fn js_error(error: impl std::fmt::Display) -> JsValue {
    JsValue::from_str(&error.to_string())
}

fn preset(codec: Codec, fast: bool) -> Result<ParamOverrides, String> {
    let mut params = ParamOverrides::default();
    if !fast {
        return Ok(params);
    }
    let text = match codec {
        Codec::H264 => include_str!("../../../presets/candidates/h264-joint-fast.toml"),
        Codec::Hevc => include_str!("../../../presets/hevc-fast.toml"),
        Codec::Av1 => include_str!("../../../presets/av1-fast.toml"),
        Codec::Vp9 => include_str!("../../../presets/vp9-fast.toml"),
        Codec::Av2 => "",
        Codec::Vvc => {
            return Err("experimental VVC is available through the native CLI only".into());
        }
    };
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let (name, value) = line.split_once('=').ok_or("invalid embedded preset")?;
        params.set(
            name.trim(),
            value.trim().parse::<f32>().map_err(|e| e.to_string())?,
        );
    }
    Ok(params)
}

#[wasm_bindgen]
impl BrowserEncoder {
    /// Create a fixed-quantizer encoder. Dimensions and buffering are bounded.
    /// # Errors
    /// Rejects invalid codecs, configurations, or dimensions above1080p.
    #[wasm_bindgen(constructor)]
    pub fn new(
        codec: &str,
        width: usize,
        height: usize,
        qp: u32,
        fps: u32,
        key_interval: u32,
        fast: bool,
    ) -> Result<Self, JsValue> {
        if width > 1920 || height > 1080 || width < 64 || height < 64 {
            return Err(js_error("Use dimensions between64x64 and1920x1080"));
        }
        if fps == 0 || fps > 60 || key_interval == 0 || key_interval > fps.saturating_mul(30) {
            return Err(js_error("Invalid frame rate or keyframe interval"));
        }
        let codec = match codec {
            "h264" => Codec::H264,
            "hevc" => Codec::Hevc,
            "av1" => Codec::Av1,
            "vp9" => Codec::Vp9,
            "av2" => Codec::Av2,
            _ => return Err(js_error("Unknown codec")),
        };
        let config = EncoderConfig {
            codec,
            width,
            height,
            frame_rate: FrameRate { num: fps, den: 1 },
            quantizer: qp,
            intra_period: key_interval,
            block_log2: if codec == Codec::Av2 {
                AV2_BLOCK_LOG2
            } else {
                BLOCK_LOG2
            },
            key_qp_offset: None,
            temporal_layers: 1,
            signal: nc_encoder::StreamSignal::default(),
            params: preset(codec, fast).map_err(js_error)?,
        };
        let inner = match codec {
            Codec::Vvc => {
                return Err(js_error(
                    "experimental VVC is available through the native CLI only",
                ));
            }
            Codec::H264 => EncoderKind::H264(Box::new(Encoder::new(config).map_err(js_error)?)),
            Codec::Hevc => EncoderKind::Hevc(Box::new(Encoder::new(config).map_err(js_error)?)),
            Codec::Av1 => EncoderKind::Av1(Box::new(Encoder::new(config).map_err(js_error)?)),
            Codec::Vp9 => EncoderKind::Vp9(Box::new(Encoder::new(config).map_err(js_error)?)),
            Codec::Av2 => EncoderKind::Av2(Box::new(Encoder::new(config).map_err(js_error)?)),
        };
        Ok(Self {
            inner,
            source: Picture::new(width, height, 64).map_err(js_error)?,
            dsp: nc_dsp::Dsp::new(),
            key: false,
            quantizer: qp,
        })
    }

    /// Convert one RGBA frame and encode an independent access unit / AV1 temporal unit.
    /// # Errors
    /// Rejects input whose byte count differs from the configured dimensions.
    pub fn encode(&mut self, rgba: &[u8]) -> Result<Vec<u8>, JsValue> {
        if rgba.len() != self.source.width() * self.source.height() * 4 {
            return Err(js_error(
                "RGBA frame length does not match the configuration",
            ));
        }
        pixels::from_rgba(&self.dsp, rgba, &mut self.source);
        let frame = self.inner.encode(&self.source);
        self.key = frame.metadata.frame_type == FrameType::Key;
        self.quantizer = frame.metadata.quantizer;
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

    /// Hand over the second RGBA frame before encoding the first; both are
    /// still encoded in order afterwards.
    /// # Errors
    /// Rejects input whose byte count differs from the configured dimensions.
    pub fn look_ahead(&mut self, rgba: &[u8]) -> Result<(), JsValue> {
        if rgba.len() != self.source.width() * self.source.height() * 4 {
            return Err(js_error(
                "RGBA frame length does not match the configuration",
            ));
        }
        pixels::from_rgba(&self.dsp, rgba, &mut self.source);
        self.inner.look_ahead(&self.source).map_err(js_error)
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

    /// Whether the last encoded packet is a key frame.
    #[must_use]
    #[wasm_bindgen(getter)]
    pub fn key(&self) -> bool {
        self.key
    }
}

#[derive(Debug)]
enum DecoderKind {
    H264(Box<nc_h264::Decoder>),
    Hevc(Box<nc_hevc::Decoder>),
    Av1(Box<nc_av1::Decoder>),
    Vp9(Box<nc_vp9::stream::Decoder>),
    Av2(Box<nc_av2::Decoder>),
}

/// Make `picture` the latest frame and hand the replaced one to `recycle`
/// (the decoder's `recycle`, which reuses its buffer for a later frame).
fn show(last: &mut Option<Picture>, picture: Picture, recycle: impl FnOnce(Picture)) {
    if let Some(previous) = last.replace(picture) {
        recycle(previous);
    }
}

/// An independent subset decoder; no encoder instance or reconstruction is needed.
#[wasm_bindgen]
#[derive(Debug)]
pub struct BrowserDecoder {
    inner: DecoderKind,
    /// The latest AV1 or AV2 frame; the H.264, HEVC and VP9 decoders show
    /// theirs in place (`shown`) until their next decode.
    last: Option<Picture>,
    /// Display kernels for the RGBA conversion.
    dsp: nc_dsp::Dsp,
    /// The latest frame as RGBA, reused across frames so the display path
    /// allocates nothing per frame.
    rgba: Vec<u8>,
}

#[wasm_bindgen]
impl BrowserDecoder {
    /// Create a decoder for per-frame Annex-B or raw AV1 OBU packets.
    /// # Errors
    /// Rejects codec names other than h264, hevc, av1, vp9 and av2.
    #[wasm_bindgen(constructor)]
    pub fn new(codec: &str) -> Result<Self, JsValue> {
        let inner = match codec {
            "h264" => DecoderKind::H264(Box::default()),
            "hevc" => DecoderKind::Hevc(Box::default()),
            "av1" => DecoderKind::Av1(Box::default()),
            "vp9" => DecoderKind::Vp9(Box::default()),
            "av2" => DecoderKind::Av2(Box::default()),
            _ => return Err(js_error("Unknown codec")),
        };
        Ok(Self {
            inner,
            last: None,
            dsp: nc_dsp::Dsp::new(),
            rgba: Vec::new(),
        })
    }

    /// Decode one packet; the picture becomes the latest decoded frame.
    /// # Errors
    /// Rejects oversized packets and malformed or unsupported codec syntax.
    pub fn decode(&mut self, packet: &[u8]) -> Result<(), JsValue> {
        if packet.len() > 16 * 1024 * 1024 {
            return Err(js_error("Packet exceeds the16MiB browser limit"));
        }
        let last = &mut self.last;
        match &mut self.inner {
            // Shown in place: no output copy.
            DecoderKind::H264(d) => d.decode_shown(packet).map_err(js_error)?,
            DecoderKind::Hevc(d) => d.decode_shown(packet).map_err(js_error)?,
            DecoderKind::Vp9(d) => d.decode_shown(packet).map_err(js_error)?,
            // The decoder gets the replaced frame back to reuse its buffer.
            DecoderKind::Av1(d) => {
                show(last, d.decode(packet).map_err(js_error)?, |p| d.recycle(p));
            }
            // Borrowed: copied into the previous frame's buffer instead of
            // allocating a clone.
            DecoderKind::Av2(d) => {
                pixels::copy_into(d.decode_ref(packet).map_err(js_error)?, last);
            }
        }
        Ok(())
    }

    /// The latest decoded frame's visible samples.
    fn shown(&self) -> Option<ShownPicture<'_>> {
        match &self.inner {
            DecoderKind::H264(d) => d.shown(),
            DecoderKind::Hevc(d) => d.shown(),
            DecoderKind::Vp9(d) => d.shown(),
            DecoderKind::Av1(_) | DecoderKind::Av2(_) => {
                self.last.as_ref().map(ShownPicture::whole)
            }
        }
    }

    /// Convert the latest frame to RGBA (`width * height * 4` bytes) in a
    /// buffer this decoder reuses, and return its byte offset in the module's
    /// WASM memory. JS reads it through a view of `memory.buffer`, which is
    /// valid until the next call into the module (memory may grow); copying
    /// from it into a reused canvas buffer avoids a per-frame allocation.
    /// # Errors
    /// Rejects calls made before a frame has been decoded.
    pub fn rgba_frame(&mut self) -> Result<usize, JsValue> {
        // Taken out so the frame can be borrowed while it is filled.
        let mut rgba = std::mem::take(&mut self.rgba);
        let picture = self.shown().ok_or_else(|| js_error("No decoded frame"))?;
        rgba.resize(picture.width() * picture.height() * 4, 0);
        pixels::to_rgba(&self.dsp, picture, &mut rgba);
        self.rgba = rgba;
        Ok(self.rgba.as_ptr() as usize)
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

    /// The latest decoded I420 samples, suitable for independent conformance checks.
    /// # Errors
    /// Rejects calls made before a frame has been decoded.
    pub fn decoded_i420(&self) -> Result<Vec<u8>, JsValue> {
        let picture = self.shown().ok_or_else(|| js_error("No decoded frame"))?;
        let mut bytes = Vec::with_capacity(picture.packed_frame_len());
        for plane in nc_common::PlaneIndex::ALL {
            picture
                .plane(plane)
                .rows()
                .for_each(|row| bytes.extend_from_slice(row));
        }
        Ok(bytes)
    }
}

#[wasm_bindgen]
impl BrowserEncoder {
    /// Per-frame PSNR-YUV against the actual decoder output, using6:1:1 weighting.
    /// # Errors
    /// Requires a decoded frame with the encoder's visible dimensions.
    pub fn quality(&self, decoder: &BrowserDecoder) -> Result<f64, JsValue> {
        let decoded = decoder
            .shown()
            .ok_or_else(|| js_error("No decoded frame"))?;
        if (self.source.width(), self.source.height()) != (decoded.width(), decoded.height()) {
            return Err(js_error("Decoded frame dimensions differ from the source"));
        }
        Ok(pixels::psnr(&self.source, decoded))
    }
}

#[cfg(test)]
mod preset_tests {
    use super::*;
    use nc_av1::Av1Backend;
    use nc_encoder::CodecBackend;

    #[test]
    fn av1_fast_uses_adaptive_chroma_and_residual_rejection() {
        let fast = preset(Codec::Av1, true).unwrap();
        for (name, expected) in [
            ("av1.chroma_delta_q", -24.0),
            ("av1.chroma_noise_scale", 2.0),
            ("av1.transform_rd_skip", 2.0),
            ("av1.pre_tx_skip", 1.0),
        ] {
            let spec = Av1Backend::PARAM_SPECS
                .iter()
                .flat_map(|specs| specs.iter())
                .find(|s| s.name == name)
                .unwrap();
            assert_eq!(fast.value(spec), expected);
        }
        assert!(preset(Codec::Av1, false).unwrap().is_empty());
    }
}
