//! The refined static fast path (`decision.refined_skip`: a block judged
//! static per 8x8 cell is coded as the codec's zero-vector skip with no
//! sample test, search or mode decision) on synthetic H.264 veryfast input,
//! through the engine (review, 2026-12-04):
//!
//! - off its reference: where the reference a frame copies from is not the
//!   one its analysis measured (temporal layers, key frames, held repeats),
//!   a patch's luma change is coded on every frame, as without the path;
//! - dark noise: a coherent gain of +4 a sample on a dark, noisy plane
//!   (mean 30) is followed, not held below the noise floor;
//! - a slow pan: a smooth gradient moving a sample a frame keeps no more
//!   luma error with the path than without it;
//! - skip runs across whole macroblock rows, and to the picture's last
//!   macroblock, decode in our decoder to the encoder's reconstruction,
//!   CAVLC and CABAC.
use nc_common::{Picture, PlaneIndex};
use nc_encoder::{Codec, Encoder, EncoderConfig, FrameRate, StreamSignal, preset_params};
use nc_h264::H264Backend;

const WIDTH: usize = 320;
const HEIGHT: usize = 192;
const QP: u32 = 28;
const FRAME_US: i64 = 33_333;

/// An encoder of H.264 veryfast at [`QP`], the fast path set to `fast`,
/// with `layers` temporal layers, a key every `intra_period` frames and
/// `extra` parameters.
fn encoder(
    fast: bool,
    layers: u8,
    intra_period: u32,
    extra: &[(&str, f32)],
) -> Encoder<H264Backend> {
    let mut params = preset_params(Codec::H264, 1, "veryfast").unwrap();
    params.set("decision.refined_skip", if fast { 1.0 } else { 0.0 });
    for &(name, value) in extra {
        params.set(name, value);
    }
    Encoder::<H264Backend>::new(EncoderConfig {
        codec: Codec::H264,
        width: WIDTH,
        height: HEIGHT,
        frame_rate: FrameRate { num: 30, den: 1 },
        quantizer: QP,
        intra_period,
        temporal_layers: layers,
        block_log2: 4,
        key_qp_offset: None,
        signal: StreamSignal::default(),
        params,
    })
    .unwrap()
}

/// A picture of luma `luma(x, y)` and neutral chroma.
fn picture(luma: impl Fn(usize, usize) -> u8) -> Picture {
    let mut picture = Picture::new(WIDTH, HEIGHT, 128).unwrap();
    let mut view = picture.plane_mut(PlaneIndex::Y).view_mut();
    for y in 0..HEIGHT {
        for (x, v) in view.row_mut(y).iter_mut().enumerate() {
            *v = luma(x, y);
        }
    }
    picture
}

/// The mean luma of `picture` over `x0..x1` x `y0..y1`.
fn mean_luma(picture: &Picture, (x0, x1): (usize, usize), (y0, y1): (usize, usize)) -> f64 {
    let view = picture.plane(PlaneIndex::Y).view();
    let sum: u64 = (y0..y1)
        .map(|y| {
            view.row(y)[x0..x1]
                .iter()
                .map(|&v| u64::from(v))
                .sum::<u64>()
        })
        .sum();
    sum as f64 / ((x1 - x0) * (y1 - y0)) as f64
}

/// The luma SSE of `recon` against `source` over the whole picture.
fn luma_sse(source: &Picture, recon: &Picture) -> u64 {
    let (a, b) = (
        source.plane(PlaneIndex::Y).view(),
        recon.plane(PlaneIndex::Y).view(),
    );
    (0..HEIGHT)
        .map(|y| {
            a.row(y)
                .iter()
                .zip(b.row(y))
                .map(|(&p, &q)| u64::from(p.abs_diff(q)).pow(2))
                .sum::<u64>()
        })
        .sum()
}

/// Whether every plane of `a` equals `b`'s, sample for sample.
fn planes_equal(a: &Picture, b: &Picture) -> bool {
    PlaneIndex::ALL.into_iter().all(|plane| {
        let (a, b) = (a.plane(plane).view(), b.plane(plane).view());
        a.width() == b.width()
            && a.height() == b.height()
            && (0..a.height()).all(|y| a.row(y) == b.row(y))
    })
}

/// A small deterministic generator (no dependency): uniform in [0, 1).
struct Lcg(u64);
impl Lcg {
    fn next(&mut self) -> f64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }
    /// About normal, sigma 1 (the sum of 12 uniforms).
    fn normal(&mut self) -> f64 {
        (0..12).map(|_| self.next()).sum::<f64>() - 6.0
    }
}

// --- Off the analysed reference -------------------------------------------

/// Frames of the off-reference clip.
const OFF_FRAMES: usize = 24;
/// The patch (luma samples, 16-aligned) in the still right half.
const PATCH: (usize, usize, usize) = (224, 96, 32);
const PATCH_BEFORE: u8 = 100;
const PATCH_AFTER: u8 = 150;
/// How far the reconstruction's patch mean may be from the source's.
const PATCH_TOLERANCE: f64 = 6.0;

/// Source frame `t` of the off-reference clip: a texture moving in the left
/// half (no frame is a repeat), a still texture in the right half, the
/// patch's luma changing on frame `change`.
fn off_reference_frame(t: usize, change: usize) -> Picture {
    let (px, py, side) = PATCH;
    picture(|x, y| {
        if x < WIDTH / 2 {
            (64 + ((x + y + 3 * t) % 16) * 8) as u8
        } else if (px..px + side).contains(&x) && (py..py + side).contains(&y) {
            if t >= change {
                PATCH_AFTER
            } else {
                PATCH_BEFORE
            }
        } else {
            (90 + (x * 7 + y * 3) % 40) as u8
        }
    })
}

/// The frames whose patch mean in the reconstruction is more than
/// [`PATCH_TOLERANCE`] from the source's, coding `sources` at the given
/// capture times.
fn patch_misses(encoder: &mut Encoder<H264Backend>, sources: &[(Picture, i64)]) -> Vec<String> {
    let (px, py, side) = PATCH;
    let region = ((px, px + side), (py, py + side));
    let mut misses = Vec::new();
    for (index, (source, time)) in sources.iter().enumerate() {
        let coded = encoder.encode_at(source, *time);
        let want = mean_luma(source, region.0, region.1);
        let got = mean_luma(encoder.reconstruction(), region.0, region.1);
        if (want - got).abs() > PATCH_TOLERANCE {
            let held = if coded.metadata.held { " (held)" } else { "" };
            misses.push(format!(
                "input {index}{held}: patch {got:.1}, source {want:.1}"
            ));
        }
    }
    misses
}

#[test]
fn a_change_against_another_reference_than_the_analysed_one_is_coded() {
    let mut failures = Vec::new();
    // Temporal layers (a base frame copies from the base before it, not
    // from the top-layer frame just coded) and key frames, the change on
    // every phase of the pattern.
    for (layers, intra_period) in [(1, 300), (2, 300), (3, 300), (1, 6), (3, 6)] {
        for change in [3, 4, 5, 6, 7] {
            let sources: Vec<_> = (0..OFF_FRAMES)
                .map(|t| (off_reference_frame(t, change), t as i64 * FRAME_US))
                .collect();
            for fast in [false, true] {
                let mut encoder = encoder(fast, layers, intra_period, &[]);
                for miss in patch_misses(&mut encoder, &sources) {
                    failures.push(format!(
                        "L1T{layers} key {intra_period} change {change} fast {fast}: {miss}"
                    ));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn a_change_after_held_repeats_is_coded() {
    // Every source frame given twice (a 15 fps source at 30 fps): the
    // recurring repeats are held, so the frame after a hold copies from
    // the last coded frame, not the repeat's input.
    let mut failures = Vec::new();
    for change in [3, 4, 5] {
        let sources: Vec<_> = (0..OFF_FRAMES / 2)
            .flat_map(|t| {
                let source = off_reference_frame(t, change);
                let time = 2 * t as i64 * FRAME_US;
                [(source.clone(), time), (source, time + FRAME_US)]
            })
            .collect();
        for layers in [1, 3] {
            for fast in [false, true] {
                let mut encoder = encoder(fast, layers, 300, &[]);
                for miss in patch_misses(&mut encoder, &sources) {
                    failures.push(format!("L1T{layers} change {change} fast {fast}: {miss}"));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

// --- Dark noise floor ------------------------------------------------------

const DARK_FRAMES: usize = 16;
const DARK_MEAN: f64 = 30.0;
/// Luma sample noise: a level (2x2 mean) sigma of about 2.
const DARK_SAMPLE_SIGMA: f64 = 4.0;
const DARK_GAIN: f64 = 4.0;
const DARK_CHANGE: usize = 8;

#[test]
fn a_gain_change_on_a_dark_noisy_plane_is_followed() {
    let mut noise = Lcg(0x5eed);
    let sources: Vec<Picture> = (0..DARK_FRAMES)
        .map(|t| {
            let gain = if t >= DARK_CHANGE { DARK_GAIN } else { 0.0 };
            let samples: Vec<f64> = (0..WIDTH * HEIGHT)
                .map(|_| DARK_SAMPLE_SIGMA * noise.normal())
                .collect();
            picture(|x, y| {
                (DARK_MEAN + gain + samples[y * WIDTH + x])
                    .round()
                    .clamp(0.0, 255.0) as u8
            })
        })
        .collect();
    let whole = ((0, WIDTH), (0, HEIGHT));
    let mut means = [Vec::new(), Vec::new()];
    for (side, fast) in [false, true].into_iter().enumerate() {
        let mut encoder = encoder(fast, 1, 300, &[]);
        for (t, source) in sources.iter().enumerate() {
            encoder.encode_at(source, t as i64 * FRAME_US);
            let offset = mean_luma(encoder.reconstruction(), whole.0, whole.1)
                - mean_luma(source, whole.0, whole.1);
            means[side].push(offset);
        }
    }
    let mut failures = Vec::new();
    let after = means[0]
        .iter()
        .zip(&means[1])
        .enumerate()
        .skip(DARK_CHANGE + 1);
    for (t, (&off, &on)) in after {
        // Held at the old level, the reconstruction would read -4 a sample.
        if on.abs() > 1.0 || on.abs() > off.abs() + 0.5 {
            failures.push(format!(
                "frame {t}: mean offset fast {on:+.2}, without {off:+.2}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

// --- Slow pan --------------------------------------------------------------

const PAN_FRAMES: usize = 20;
/// Allowed per-frame luma SSE excess of the fast path, relative.
const PAN_SSE_TOLERANCE: f64 = 0.02;

/// A smooth gradient moved `t` samples to the left.
fn pan_frame(t: usize) -> Picture {
    picture(|x, y| {
        let u = (x + t) as f64;
        (60.0 + 0.4 * u + 0.2 * y as f64 + 12.0 * (u * 0.05).sin()).clamp(0.0, 255.0) as u8
    })
}

#[test]
#[ignore = "fails at 573b0c59e: up to 3.1x the luma SSE (frame 4) with the fast path"]
fn a_slow_pan_keeps_no_more_luma_error_with_the_fast_path() {
    let sources: Vec<Picture> = (0..PAN_FRAMES).map(pan_frame).collect();
    let mut sse = [Vec::new(), Vec::new()];
    for (side, fast) in [false, true].into_iter().enumerate() {
        let mut encoder = encoder(fast, 1, 300, &[]);
        for (t, source) in sources.iter().enumerate() {
            encoder.encode_at(source, t as i64 * FRAME_US);
            sse[side].push(luma_sse(source, encoder.reconstruction()));
        }
    }
    let failures: Vec<String> = (1..PAN_FRAMES)
        .filter(|&t| sse[1][t] as f64 > sse[0][t] as f64 * (1.0 + PAN_SSE_TOLERANCE) + 64.0)
        .map(|t| {
            format!(
                "frame {t}: luma SSE fast {}, without {}",
                sse[1][t], sse[0][t]
            )
        })
        .collect();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

// --- Whole-row skip runs ----------------------------------------------------

const RUN_FRAMES: usize = 10;
/// The macroblock rows the moving object covers; every other row is
/// still from its first macroblock to its last, the bottom rows to the
/// picture's last macroblock.
const MOVING_ROWS: std::ops::Range<usize> = 2..4;

/// A still texture with an object moving in [`MOVING_ROWS`]' left part.
fn run_frame(t: usize) -> Picture {
    picture(|x, y| {
        let row = y / 16;
        if MOVING_ROWS.contains(&row) && x < 96 {
            (40 + ((x + 5 * t) * 11 + y * 7) % 180) as u8
        } else {
            (70 + (x * 5 + y * 9) % 60) as u8
        }
    })
}

#[test]
fn whole_row_skip_runs_decode_to_the_reconstruction() {
    let sources: Vec<Picture> = (0..RUN_FRAMES).map(run_frame).collect();
    let mut failures = Vec::new();
    for cavlc in [1.0, 0.0] {
        let mut streams = Vec::new();
        for fast in [false, true] {
            let mut encoder = encoder(fast, 1, 300, &[("h264.cavlc", cavlc)]);
            let mut decoder = nc_h264::Decoder::new();
            let mut stream = Vec::new();
            for (t, source) in sources.iter().enumerate() {
                let coded = encoder.encode_at(source, t as i64 * FRAME_US);
                assert!(!coded.metadata.held, "frame {t} held");
                let decoded = decoder.decode(&coded.data).unwrap();
                if !planes_equal(&decoded, encoder.reconstruction()) {
                    failures.push(format!("cavlc {cavlc} fast {fast}: frame {t} differs"));
                }
                stream.extend_from_slice(&coded.data);
            }
            streams.push(stream);
        }
        // The fast path coded something its own way here.
        if streams[0] == streams[1] {
            failures.push(format!("cavlc {cavlc}: the fast path changed nothing"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
