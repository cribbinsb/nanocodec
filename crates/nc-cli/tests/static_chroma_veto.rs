//! The static skip's chroma veto (`nc-encoder` `static_test.rs`, "The
//! chroma veto" in docs/handoff/static-detect.md): on still luma, a colour
//! change must never freeze. Every codec, at the rung its static skip is
//! tuned on, with the static test on (`decision.static_skip` 1) and every
//! input coded (no frame holds, which have their own chroma gate): a
//! chroma-only step, a slow chroma ramp, a chroma-only pan and a chroma
//! flicker that cancels within each 8x8 cell each reach the reconstruction
//! within a stated number of frames.
#![allow(
    clippy::disallowed_methods,
    reason = "synthetic test inputs and checks: never an encoder decision"
)]
use nc_common::{Picture, PlaneIndex, RawFrame};
use nc_encoder::{Codec, CodecBackend, Encoder, EncoderConfig, FrameRate, StreamSignal};

const WIDTH: usize = 128;
const HEIGHT: usize = 64;
const FRAME_US: i64 = 33_333;
/// Inputs before any chroma change: the still picture settles, so the
/// static skip is what codes the frames that follow.
const SETTLE: usize = 8;
/// Inputs after the settling ones.
const CHANGING: usize = 36;
/// The chroma level everything starts from.
const BASE: u8 = 128;

/// A chroma pattern: `U` at `(x, y)` of input `index` (chroma samples).
type Chroma = fn(usize, usize, usize) -> u8;

/// Input `index`: a still, smooth luma and `chroma` on `U` (`V` flat).
fn input(index: usize, chroma: Chroma) -> Picture {
    let mut picture = Picture::new(WIDTH, HEIGHT, 0).unwrap();
    for plane in PlaneIndex::ALL {
        let mut view = picture.plane_mut(plane).view_mut();
        for y in 0..view.height() {
            for (x, v) in view.row_mut(y).iter_mut().enumerate() {
                *v = match plane {
                    PlaneIndex::Y => {
                        (110. + 40. * (x as f64 * 0.11).sin() * (y as f64 * 0.07).cos()) as u8
                    }
                    PlaneIndex::U => chroma(index, x, y),
                    PlaneIndex::V => BASE,
                };
            }
        }
    }
    picture
}

/// The mean absolute difference of the `U` planes of `a` and `b`.
fn u_error(a: &Picture, b: &Picture) -> f64 {
    plane_error(a, b, PlaneIndex::U)
}

/// The mean absolute difference of `plane` of `a` and `b`.
fn plane_error(a: &Picture, b: &Picture, plane: PlaneIndex) -> f64 {
    let (a, b) = (a.plane(plane).view(), b.plane(plane).view());
    let sum: u64 = (0..a.height())
        .flat_map(|y| a.row(y)[..a.width()].iter().zip(&b.row(y)[..b.width()]))
        .map(|(&p, &q)| u64::from(p.abs_diff(q)))
        .sum();
    sum as f64 / (a.width() * a.height()) as f64
}

/// The `U` error of each changing input's reconstruction against it.
fn errors<B: CodecBackend>(codec: Codec, speed: &str, chroma: Chroma) -> Vec<f64> {
    let mut encoder = encoder::<B>(codec, speed, (WIDTH, HEIGHT));
    let mut errors = Vec::new();
    for index in 0..SETTLE + CHANGING {
        let picture = input(index, chroma);
        encoder.encode_at(&picture, index as i64 * FRAME_US);
        if index >= SETTLE {
            errors.push(u_error(encoder.reconstruction(), &picture));
        }
    }
    errors
}

/// An encoder of `codec` at rung `speed` with the static test on, coding
/// every input, of `width x height` pictures.
fn encoder<B: CodecBackend>(
    codec: Codec,
    speed: &str,
    (width, height): (usize, usize),
) -> Encoder<B> {
    let mut params = nc_encoder::preset_params(codec, 1, speed).unwrap();
    params.set("decision.static_skip", 1.0);
    Encoder::<B>::new(EncoderConfig {
        codec,
        width,
        height,
        frame_rate: FrameRate { num: 30, den: 1 },
        quantizer: match codec {
            Codec::Av1 | Codec::Vp9 | Codec::Av2 => 140,
            Codec::Vvc => 34,
            _ => 30,
        },
        intra_period: 1000,
        block_log2: 4,
        key_qp_offset: None,
        temporal_layers: 1,
        signal: StreamSignal::default(),
        params: params.coding_every_frame(),
    })
    .unwrap()
}

/// A picture whose units do not fill it (the last column and row of 16x16
/// units are partial), for the NV12 test.
const PARTIAL: (usize, usize) = (120, 56);
/// The NV12 test's steps: `U` up on the right, `V` down on the bottom
/// (chroma samples from these on), so a plane read at the other's place or
/// a partial unit read wrongly shows.
const U_FROM_X: usize = 40;
const V_FROM_Y: usize = 20;
const NV12_STEP: u8 = 10;
/// Inputs the NV12 steps may take to reach the reconstruction, and the
/// largest mean absolute error of either plane from then on.
const NV12_FRAMES: usize = 2;
const NV12_ERROR: f64 = 1.5;

/// The NV12 test's input `index` and its packed NV12 form.
fn nv12_input(index: usize) -> (Picture, Vec<u8>) {
    let (width, height) = PARTIAL;
    let mut picture = Picture::new(width, height, 0).unwrap();
    let on = index >= SETTLE;
    for plane in PlaneIndex::ALL {
        let mut view = picture.plane_mut(plane).view_mut();
        for y in 0..view.height() {
            for (x, v) in view.row_mut(y).iter_mut().enumerate() {
                *v = match plane {
                    PlaneIndex::Y => (100 + (x * 3 + y * 5) % 40) as u8,
                    PlaneIndex::U if on && x >= U_FROM_X => BASE + NV12_STEP,
                    PlaneIndex::V if on && y >= V_FROM_Y => BASE - NV12_STEP,
                    _ => BASE,
                };
            }
        }
    }
    let mut packed = Vec::new();
    let luma = picture.plane(PlaneIndex::Y).view();
    for y in 0..luma.height() {
        packed.extend_from_slice(&luma.row(y)[..luma.width()]);
    }
    let (u, v) = (
        picture.plane(PlaneIndex::U).view(),
        picture.plane(PlaneIndex::V).view(),
    );
    for y in 0..u.height() {
        for (cb, cr) in u.row(y)[..u.width()].iter().zip(&v.row(y)[..v.width()]) {
            packed.extend_from_slice(&[*cb, *cr]);
        }
    }
    (picture, packed)
}

/// A distinct `U` and `V` step handed over as NV12 on a picture of partial
/// units reaches both planes of the reconstruction.
fn check_nv12<B: CodecBackend>(codec: Codec, speed: &str) {
    let mut encoder = encoder::<B>(codec, speed, PARTIAL);
    let (width, height) = PARTIAL;
    for index in 0..SETTLE + CHANGING {
        let (picture, packed) = nv12_input(index);
        let frame = RawFrame::packed_nv12(&packed, width, height).unwrap();
        encoder
            .encode_raw_at(&frame, index as i64 * FRAME_US)
            .unwrap();
        if since(index) >= NV12_FRAMES {
            for plane in [PlaneIndex::U, PlaneIndex::V] {
                let error = plane_error(encoder.reconstruction(), &picture, plane);
                assert!(
                    error <= NV12_ERROR,
                    "{codec:?} {speed} NV12 {plane:?} input {index}: {error:.2}"
                );
            }
        }
    }
}

/// Frames since the first change: 0 on the first changed input.
fn since(index: usize) -> usize {
    index.saturating_sub(SETTLE)
}

/// A step of [`STEP`] on all of `U` from the first changing input.
const STEP: u8 = 12;
fn step(index: usize, _: usize, _: usize) -> u8 {
    if index >= SETTLE { BASE + STEP } else { BASE }
}

/// One level up every [`RAMP_PERIOD`] inputs.
const RAMP_PERIOD: usize = 3;
fn ramp(index: usize, _: usize, _: usize) -> u8 {
    BASE + (since(index) / RAMP_PERIOD) as u8
}

/// A chroma wave moving one chroma sample an input (luma still).
fn pan(index: usize, x: usize, y: usize) -> u8 {
    let phase = (x + since(index)) as f64 * 0.35 + y as f64 * 0.05;
    (f64::from(BASE) + 14. * phase.sin()) as u8
}

/// [`FLICKER`] up on the left half and down on the right half of every 8x8
/// chroma cell (a sum of zero in each), on for [`FLICKER_PERIOD`] inputs,
/// off for as many.
const FLICKER: u8 = 8;
const FLICKER_PERIOD: usize = 4;
fn flicker(index: usize, x: usize, _: usize) -> u8 {
    let on = index >= SETTLE && (since(index) / FLICKER_PERIOD).is_multiple_of(2);
    match (on, x % 8 < 4) {
        (false, _) => BASE,
        (true, true) => BASE + FLICKER,
        (true, false) => BASE - FLICKER,
    }
}

/// Every pattern.
const ALL: [&str; 4] = ["step", "ramp", "pan", "flicker"];

/// The furthest a slow ramp or a pan of chroma may lag, mean absolute `U`
/// error in levels, in every codec: the test is for colour that freezes,
/// and following a change at the chroma step's own accuracy is not that.
/// Raised from 3.0 (a round number) with `chroma.policy` 2 in H.264, HEVC
/// and VVC (2026-12-22), which codes chroma up to 2/3 octave coarser where
/// its error is near luma's or above it, as on this still luma. Worst
/// ramp / pan before -> after: H.264 veryfast 2 / 2.7 -> 4.0 / 4.0 (its other
/// rungs 1 / 2.7 -> 2 / 3.8..4.0), HEVC medium 1 / 1.4 -> 2 / 2.1, VVC faster
/// 2 / 1.7 -> 3 / 2.7; AV1, VP9 and AV2 unchanged. Over 120 changing inputs
/// H.264's error stays level at every rung, and it settles within 5 inputs
/// of the change stopping.
///
/// It still catches the freezes it was written for (AV2 medium's pan 5.1
/// and AV2 faster's ramp 5 levels behind), and no longer AV2 fast's pan
/// lag of 3.9.
const LAG_BOUND: f64 = 4.5;

/// The bounds each pattern's reconstruction must meet: within
/// `frames` inputs of each change, the `U` error is at most `error`.
struct Bound {
    /// Inputs a change may take to reach the reconstruction.
    frames: usize,
    /// Largest mean absolute `U` error from then on.
    error: f64,
}

fn check<B: CodecBackend>(codec: Codec, speed: &str, patterns: &[&str]) {
    let cases: [(&str, Chroma, Bound); 4] = [
        // A step: in the reconstruction within 2 inputs.
        (
            "step",
            step,
            Bound {
                frames: 2,
                error: 2.0,
            },
        ),
        // A ramp: never more than the bound behind (the change accumulates
        // against the frozen reconstruction until it codes).
        (
            "ramp",
            ramp,
            Bound {
                frames: 0,
                error: LAG_BOUND,
            },
        ),
        // A pan: followed within 2 inputs, every input after.
        (
            "pan",
            pan,
            Bound {
                frames: 2,
                error: LAG_BOUND,
            },
        ),
        // A cancelling flicker: each phase shows within 2 of its inputs
        // (before the 4x4 DC test AV2 faster never coded it: error 7.6).
        (
            "flicker",
            flicker,
            Bound {
                frames: 2,
                error: 3.0,
            },
        ),
    ];
    let mut failures = Vec::new();
    for (name, chroma, bound) in cases {
        if !patterns.contains(&name) {
            continue;
        }
        let errors = errors::<B>(codec, speed, chroma);
        let phase_start = |i: usize| match name {
            "flicker" => i - i % FLICKER_PERIOD,
            _ => 0,
        };
        let worst = errors
            .iter()
            .enumerate()
            .filter(|&(i, _)| i >= phase_start(i) + bound.frames)
            .map(|(_, &e)| e)
            .fold(0., f64::max);
        eprintln!("{codec:?} {speed} {name}: worst {worst:.2} {errors:.1?}");
        if worst > bound.error {
            failures.push(format!("{name}: worst {worst:.2} > {}", bound.error));
        }
    }
    assert!(failures.is_empty(), "{codec:?} {speed}: {failures:?}");
}

#[test]
fn h264_static_skip_never_freezes_a_colour_change() {
    check::<nc_h264::H264Backend>(Codec::H264, "veryfast", &ALL);
    check_nv12::<nc_h264::H264Backend>(Codec::H264, "veryfast");
}

#[test]
fn hevc_static_skip_never_freezes_a_colour_change() {
    check::<nc_hevc::HevcBackend>(Codec::Hevc, "medium", &ALL);
    check_nv12::<nc_hevc::HevcBackend>(Codec::Hevc, "medium");
}

#[test]
fn av1_static_skip_never_freezes_a_colour_change() {
    for speed in ["ultrafast", "medium"] {
        check::<nc_av1::Av1Backend>(Codec::Av1, speed, &ALL);
        check_nv12::<nc_av1::Av1Backend>(Codec::Av1, speed);
    }
}

#[test]
fn vp9_static_skip_never_freezes_a_colour_change() {
    check::<nc_vp9::Vp9Backend>(Codec::Vp9, "veryfast", &ALL);
    check_nv12::<nc_vp9::Vp9Backend>(Codec::Vp9, "veryfast");
}

#[test]
fn av2_static_skip_never_freezes_a_colour_change() {
    for speed in ["veryfast", "faster"] {
        check::<nc_av2::Av2Backend>(Codec::Av2, speed, &["step", "flicker"]);
        check_nv12::<nc_av2::Av2Backend>(Codec::Av2, speed);
    }
}

/// AV2 at every rung follows a slow chroma ramp and a chroma pan on still
/// luma. Before 2026-12-04 faster let the ramp fall 5 levels behind and
/// froze the pan for three inputs in four (static skip on or off), and fast
/// and medium let the pan lag 3.9 / 5.1: the adaptive chroma weight fell
/// to its 0.25 bound on the chroma error the encoder itself left, and the
/// skip estimate settled blocks whose chroma DC would code.
#[test]
fn av2_never_freezes_a_chroma_ramp_or_pan() {
    for speed in [
        "veryfast", "faster", "fast", "medium", "slow", "slower", "veryslow",
    ] {
        check::<nc_av2::Av2Backend>(Codec::Av2, speed, &["ramp", "pan"]);
    }
}

#[test]
fn vvc_static_skip_never_freezes_a_colour_change() {
    check::<nc_vvc::VvcBackend>(Codec::Vvc, "faster", &ALL);
    check_nv12::<nc_vvc::VvcBackend>(Codec::Vvc, "faster");
}
