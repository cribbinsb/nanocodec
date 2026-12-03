//! The encoder's own account of what it keeps between frames
//! (`Encoder::retained_samples`) is exactly its reconstructions, downscaled
//! levels of the input and, where pictures are coded smaller than the
//! stream, a resampled input: each category equals its formula
//! (`retained/model.rs`, sizes from real planes of the same geometry), the
//! category of full-resolution input is 0, and no buffer derived from the
//! input has the stream's size except the adaptive-resolution probe's
//! displayed plane (AV1; flagged in its own category until it is removed).
//!
//! The account covers the engine and the analysis; a codec backend's own
//! buffers are outside it (docs/handoff/zero-copy-input.md, "Proof").
//!
//! 1280x720 planar frames, read in place: flat and L1T3 at the rungs most
//! used, AV1 with a source scaler (`set_coded_resolution`, a Lanczos ratio
//! and the exact half) and with two spatial layers, and the start-up
//! look-ahead held.

#[path = "retained/model.rs"]
mod model;

use model::{Category, State};
use nc_common::{Plane, RawFrame, chroma_len};
use nc_encoder::{
    Codec, CodecBackend, Encoder, EncoderConfig, FrameRate, RetainedSamples, StreamSignal,
};

const WIDTH: usize = 1280;
const HEIGHT: usize = 720;
/// Frames coded before the account is read (and, with a scaler, before
/// and after the coded size changes): a key and inter frames, so every
/// buffer allocated on first use exists.
const FRAMES: usize = 3;
/// A coded size the Lanczos resampler makes (3/4), and the exact half the
/// 2x2 mean makes.
const THREE_QUARTERS: (usize, usize) = (960, 540);
const HALF: (usize, usize) = (640, 360);

/// One encoder and the state its account is read in.
#[derive(Debug, Clone, Copy)]
struct Case {
    codec: Codec,
    speed: &'static str,
    temporal_layers: u8,
    spatial_layers: u8,
    state: State,
}

impl Case {
    const fn flat(codec: Codec, speed: &'static str) -> Self {
        Self {
            codec,
            speed,
            temporal_layers: 1,
            spatial_layers: 1,
            state: State {
                look_ahead_held: false,
                coded_resolution: None,
            },
        }
    }

    fn label(&self) -> String {
        format!(
            "{:?} {} L{}T{}{}{}",
            self.codec,
            self.speed,
            self.spatial_layers,
            self.temporal_layers,
            match self.state.coded_resolution {
                Some((width, height)) => format!(" coded {width}x{height}"),
                None => String::new(),
            },
            if self.state.look_ahead_held {
                " look-ahead held"
            } else {
                ""
            }
        )
    }

    fn config(&self) -> EncoderConfig {
        let mut params =
            nc_encoder::preset_params(self.codec, self.spatial_layers, self.speed).unwrap();
        if self.temporal_layers > 1 {
            // The fixed pattern, so every layer is coded in a short run.
            params.set("layers.adaptive", 0.0);
        }
        if self.spatial_layers > 1 {
            params.set("spatial.layers", f32::from(self.spatial_layers));
        }
        if self.state.look_ahead_held {
            // The engine default, set here so no preset turns it off.
            params.set("rate.fixed_qp_moving_key", 6.0);
        }
        EncoderConfig {
            codec: self.codec,
            width: WIDTH,
            height: HEIGHT,
            frame_rate: FrameRate { num: 30, den: 1 },
            quantizer: match self.codec {
                Codec::Av1 => 140,
                _ => 30,
            },
            intra_period: 1000,
            block_log2: 4,
            key_qp_offset: None,
            temporal_layers: self.temporal_layers,
            signal: StreamSignal::default(),
            params,
        }
    }
}

/// Frame `index` as a packed I420 buffer: a texture moving 3 samples a
/// frame over a 24-sample checker.
fn frame(index: usize) -> Vec<u8> {
    let chroma = chroma_len(WIDTH) * chroma_len(HEIGHT);
    let mut buffer = vec![128u8; WIDTH * HEIGHT + 2 * chroma];
    let shift = 3 * index;
    let (rows, _) = buffer[..WIDTH * HEIGHT].as_chunks_mut::<WIDTH>();
    for (y, row) in rows.iter_mut().enumerate() {
        for (x, value) in row.iter_mut().enumerate() {
            let wave = ((x + shift) * 5 + (y + index) * 7) & 0x7f;
            let edge = if ((x + shift) / 24 + y / 24).is_multiple_of(2) {
                64
            } else {
                16
            };
            *value = (24 + edge + wave) as u8;
        }
    }
    buffer
}

fn encode<B: CodecBackend>(encoder: &mut Encoder<B>, frames: std::ops::Range<usize>) {
    for index in frames {
        let buffer = frame(index);
        let raw = RawFrame::packed_i420(&buffer, WIDTH, HEIGHT).unwrap();
        encoder.encode_raw(&raw).unwrap();
    }
}

/// The encoder's account in the case's state, and the formula's: what is
/// always held and what may be beside it.
fn accounts<B: CodecBackend>(case: &Case) -> (RetainedSamples, RetainedSamples, RetainedSamples) {
    let config = case.config();
    let probe = B::new(&config).unwrap();
    let mut encoder = Encoder::<B>::new(config).unwrap();
    if case.state.look_ahead_held {
        assert!(encoder.wants_look_ahead(), "{}", case.label());
        let next = frame(1);
        let raw = RawFrame::packed_i420(&next, WIDTH, HEIGHT).unwrap();
        encoder.look_ahead(&raw).unwrap();
    } else {
        encode(&mut encoder, 0..FRAMES);
    }
    if let Some((width, height)) = case.state.coded_resolution {
        encoder.set_coded_resolution(width, height).unwrap();
        encode(&mut encoder, FRAMES..2 * FRAMES);
    }
    let buffers = model::buffers(&encoder, &probe, case.state);
    // Nothing derived from the input is as large as a plane of the
    // stream's size, but the flagged probe plane.
    let stream_luma = Plane::<u8>::new(WIDTH, HEIGHT, 0)
        .unwrap()
        .allocated_bytes();
    for held in &buffers {
        let of_input = matches!(
            held.category,
            Category::InputLevels | Category::ResampledInput | Category::ResolutionProbe
        );
        assert!(
            !of_input || held.bytes < stream_luma,
            "{}: {} ({} bytes) is as large as the stream's luma plane",
            case.label(),
            held.what,
            held.bytes
        );
    }
    let (always, at_most) = model::account(&buffers);
    (encoder.retained_samples(), always, at_most)
}

/// The most the fetch's work buffers hold of a planar frame: one band of
/// superblock rows across the frame in each plane (720 rows are not whole
/// 64-row superblocks, so the last band read is padded in a buffer; the
/// rest of a planar frame is read in place).
fn fetch_band_bytes() -> usize {
    let band = nc_common::SOURCE_BAND;
    WIDTH * band + 2 * chroma_len(WIDTH) * chroma_len(band)
}

/// The bytes `account` has in `category`.
fn bytes_of(account: &RetainedSamples, category: Category) -> usize {
    match category {
        Category::ReferenceReconstructions => account.reference_reconstructions,
        Category::OtherReconstructions => account.other_reconstructions,
        Category::InputLevels => account.input_levels,
        Category::ResampledInput => account.resampled_input,
        Category::ResolutionProbe => account.resolution_probe,
        Category::DerivedStreamSize => account.derived_stream_size,
    }
}

fn check<B: CodecBackend>(case: &Case) {
    let (kept, always, at_most) = accounts::<B>(case);
    println!("{}: {kept:?} total {}", case.label(), kept.total());
    let categories: [(&str, Category); 6] = [
        (
            "reference reconstructions",
            Category::ReferenceReconstructions,
        ),
        ("other reconstructions", Category::OtherReconstructions),
        ("input levels", Category::InputLevels),
        ("resampled input", Category::ResampledInput),
        ("resolution probe", Category::ResolutionProbe),
        ("derived stream-size plane", Category::DerivedStreamSize),
    ];
    for (name, category) in categories {
        let held = bytes_of(&kept, category);
        let least = bytes_of(&always, category);
        let most = least + bytes_of(&at_most, category);
        assert!(
            (least..=most).contains(&held),
            "{}: {name}: the encoder holds {held} bytes, the formula {least} to {most}",
            case.label()
        );
    }
    assert_eq!(kept.full_resolution_input, 0, "{}", case.label());
    assert!(
        kept.fetch_buffers <= fetch_band_bytes(),
        "{}: the fetch holds {} bytes, over one band of the frame",
        case.label(),
        kept.fetch_buffers
    );
}

#[test]
fn h264_keeps_reconstructions_and_levels() {
    let flat = Case::flat(Codec::H264, "veryfast");
    for case in [
        flat,
        Case {
            temporal_layers: 3,
            ..flat
        },
        Case {
            state: State {
                look_ahead_held: true,
                ..flat.state
            },
            ..flat
        },
    ] {
        check::<nc_h264::H264Backend>(&case);
    }
}

#[test]
fn hevc_keeps_reconstructions_and_levels() {
    let flat = Case::flat(Codec::Hevc, "faster");
    for case in [
        flat,
        Case {
            temporal_layers: 3,
            ..flat
        },
    ] {
        check::<nc_hevc::HevcBackend>(&case);
    }
}

#[test]
fn av1_keeps_reconstructions_levels_and_resampled_inputs() {
    let flat = Case::flat(Codec::Av1, "medium");
    let scaled = |size| Case {
        state: State {
            coded_resolution: Some(size),
            ..flat.state
        },
        ..flat
    };
    for case in [
        flat,
        Case {
            temporal_layers: 3,
            ..flat
        },
        scaled(THREE_QUARTERS),
        scaled(HALF),
        Case {
            spatial_layers: 2,
            ..flat
        },
        Case {
            state: State {
                look_ahead_held: true,
                ..flat.state
            },
            ..flat
        },
    ] {
        check::<nc_av1::Av1Backend>(&case);
    }
}

/// The whole account of a single-layer 1280x720 stream (H.264 veryfast,
/// flat), stated: a bordered reconstruction per reference slot and one
/// being coded, a half and a quarter luma level per slot, for the next
/// refresh and for the input, and the fetch's band. Nothing else.
#[test]
fn a_single_layer_account_is_reconstructions_and_levels() {
    /// `nc-encoder` `RECON_BORDER`, and half of it for chroma.
    const RECON_BORDER: usize = 64;
    /// `nc-analysis` `pyramid.rs` `HALF_BORDER`, `QUARTER_BORDER`.
    const HALF_BORDER: usize = 32;
    const QUARTER_BORDER: usize = 48;
    let case = Case::flat(Codec::H264, "veryfast");
    let config = case.config();
    let probe = nc_h264::H264Backend::new(&config).unwrap();
    let mut encoder = Encoder::<nc_h264::H264Backend>::new(config).unwrap();
    encode(&mut encoder, 0..FRAMES);
    let slots = model::layers(&encoder, &probe, case.state)[0].slots;
    let plane = |width, height, border| {
        Plane::<u8>::new(width, height, border)
            .unwrap()
            .allocated_bytes()
    };
    let reconstruction =
        plane(WIDTH, HEIGHT, RECON_BORDER) + 2 * plane(WIDTH / 2, HEIGHT / 2, RECON_BORDER / 2);
    let levels =
        plane(WIDTH / 2, HEIGHT / 2, HALF_BORDER) + plane(WIDTH / 4, HEIGHT / 4, QUARTER_BORDER);
    let kept = encoder.retained_samples();
    assert_eq!(
        kept.total(),
        (slots + 1) * reconstruction + (slots + 2) * levels + kept.fetch_buffers
    );
    assert!(kept.fetch_buffers <= fetch_band_bytes());
}
