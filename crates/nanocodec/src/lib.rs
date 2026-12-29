//! nanocodec: low-latency (no lookahead, or one frame of delay with B-frames)
//! video encoders and matching decoders for H.264, HEVC, VVC, AV1, VP9 and AV2, built on one
//! shared engine.
//!
//! This crate is the front door of the workspace. It contains no codec
//! logic: it re-exports the shared engine ([`encoder`], with [`Encoder`] and
//! its configuration at the root), the picture types ([`common`]), the decoder
//! of any codec's streams ([`decoder`], with [`Decoder`] at the root) and one
//! module per codec, each behind a cargo feature of the same name (`h264`,
//! `hevc`, `vvc`, `av1`, `vp9`, `av2`; all on by default). A codec module
//! holds that codec's [`CodecBackend`], which [`Encoder`] drives (the one
//! encode path of every codec), and its decoder. The feature `mux` (on by
//! default) adds MP4, Matroska and `WebM` writing.
//!
//! The encoders' streams are standard-conformant: 8-bit 4:2:0, forward
//! prediction only, one slice or tile per frame. The decoders also decode
//! other encoders' streams of the main profiles, but none decodes every
//! valid stream yet (e.g. 16-bit VVC, AV1 large-scale tiles, AV2 4:2:2 and
//! 4:4:4); the suites passed and every gap are listed in the FAQ
//! (`docs/FAQ.md#conformance`).
//!
//! # Example
//!
//! Encode a few frames of a moving gradient as H.264 under rate control and
//! decode each access unit:
//!
#![cfg_attr(feature = "h264", doc = "```")]
#![cfg_attr(not(feature = "h264"), doc = "```ignore")]
//! use nanocodec::h264::{Decoder, H264Backend};
//! use nanocodec::{
//!     Codec, Encoder, EncoderConfig, FrameRate, ParamOverrides, PlaneIndex, RateControlConfig,
//!     RawFrame, StreamSignal,
//! };
//!
//! const WIDTH: usize = 64;
//! const HEIGHT: usize = 48;
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let config = EncoderConfig {
//!     codec: Codec::H264,
//!     width: WIDTH,
//!     height: HEIGHT,
//!     frame_rate: FrameRate { num: 30, den: 1 },
//!     quantizer: 32, // the starting QP; rate control chooses from there
//!     intra_period: 300,
//!     block_log2: 4, // 16x16 leaf blocks
//!     key_qp_offset: None,
//!     temporal_layers: 1,
//!     signal: StreamSignal::default(),
//!     params: ParamOverrides::default(), // the codec's Default preset
//! };
//! let mut encoder = Encoder::<H264Backend>::new(config)?;
//! encoder.set_rate_control(RateControlConfig::new(100_000))?;
//! let mut decoder = Decoder::new();
//!
//! let mut decoded = 0;
//! for index in 0..5 {
//!     // A packed I420 frame: a diagonal gradient that moves two pixels a frame.
//!     let mut source = vec![128u8; WIDTH * HEIGHT * 3 / 2];
//!     for (i, sample) in source[..WIDTH * HEIGHT].iter_mut().enumerate() {
//!         *sample = (16 + (i % WIDTH + i / WIDTH + 2 * index) % 220) as u8;
//!     }
//!     let frame = encoder.encode_raw(&RawFrame::packed_i420(&source, WIDTH, HEIGHT)?)?;
//!     if frame.data.is_empty() {
//!         continue; // dropped or held by rate control: nothing to send
//!     }
//!     let picture = decoder.decode(&frame.data)?;
//!     assert!(picture.plane(PlaneIndex::Y).view().row(0).len() >= WIDTH);
//!     decoded += 1;
//! }
//! assert!(decoded > 0);
//! # Ok(())
//! # }
//! ```
//!
//! # Recordings
//!
//! For video that is stored and read at any moment, `ltr.anchor_interval` makes key frames
//! rare and keeps every picture quick to reach (quicker with `ltr.anchor_levels` 2); `mux::Clip` names the packets a still or a
//! clip needs. The example `stored_clip` records, takes a still and cuts a clip; the guide
//! is `docs/stored-video.md`.
//!
//! [`preset_params`] gives the parameters of a named speed preset
//! (`ultrafast` to `veryslow`) to put in [`EncoderConfig::params`].
#![forbid(unsafe_code)]

/// Picture buffers, borrowed raw frames, bit writing and errors
/// (`nanocodec-common`).
pub use nc_common as common;
/// One decoder over every codec's: packets with their times in, pictures in
/// display order out, from a codec and optionally a container's configuration
/// record (`nanocodec-decoder`). [`Decoder`] is its type; each codec module has
/// that codec's own decoder. [`PacketParser`] tells from a packet's headers
/// whether decoding can begin there, whether it can be dropped, and its size;
/// [`RegionScaler`] gives a region of a picture at any size, as I420 or RGB;
/// [`stream_facts`] tells from a configuration record what the pictures are.
pub use nc_decoder as decoder;
/// The shared encoder engine: configuration, presets, rate control and the
/// [`CodecBackend`] trait (`nanocodec-encoder`).
pub use nc_encoder as encoder;
/// MP4 (whole or in fragments), Matroska and `WebM` files of the streams, and
/// their configuration records (`nanocodec-mux`).
#[cfg(feature = "mux")]
pub use nc_mux as mux;
/// RTP payload formats for the streams: packetizers, depacketizers, the
/// AV1 Dependency Descriptor and capture files (`nanocodec-rtp`); the
/// encoder's layer description is `encoder::rtp_layer_frames`.
pub use nc_rtp as rtp;

pub use nc_common::{Picture, PlaneIndex, RawFrame};
pub use nc_decoder::{Decoder, PacketParser, RegionScaler, stream_facts};
pub use nc_encoder::{
    Codec, CodecBackend, EncodedFrame, Encoder, EncoderConfig, FrameRate, FrameType,
    ParamOverrides, RateControlConfig, Speed, StreamSignal, preset_params,
};

/// AV1: `Av1Backend` and the decoder (`nanocodec-av1`).
#[cfg(feature = "av1")]
pub use nc_av1 as av1;
/// AV2: `Av2Backend` and the decoder (`nanocodec-av2`).
#[cfg(feature = "av2")]
pub use nc_av2 as av2;
/// H.264: `H264Backend` and the decoder (`nanocodec-h264`).
#[cfg(feature = "h264")]
pub use nc_h264 as h264;
/// HEVC: `HevcBackend` and the decoder (`nanocodec-hevc`).
#[cfg(feature = "hevc")]
pub use nc_hevc as hevc;
/// VP9: `Vp9Backend` and the decoder (`nanocodec-vp9`).
#[cfg(feature = "vp9")]
pub use nc_vp9 as vp9;
/// H.266/VVC: `VvcBackend` and the decoder (`nanocodec-vvc`).
#[cfg(feature = "vvc")]
pub use nc_vvc as vvc;
