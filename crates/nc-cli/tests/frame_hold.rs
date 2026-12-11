//! Frame hold (`nc-encoder` `hold.rs`): repeated input frames are not coded
//! and take no place in the stream, so at fixed QP an input with every frame
//! repeated codes byte for byte as the input without the repeats, given the
//! same capture times. The first repeat is coded (only a recurring repeat is
//! held), so both inputs give the first frame twice. Under CBR rate control
//! spreads each held interval's bits over the next frames, where the input
//! without repeats gives the whole interval to one frame, so the streams
//! differ: there every later repeat is held and both spend the same within
//! `CBR_RATE_SPREAD`. Every codec, with the codec defaults (H.264: adaptive
//! layers) and without refinement: both refinements code a held repeat on
//! purpose (`hold.refine_octaves` after a much coarser frame, `hold.refine_fullness`
//! with spare budget) and have their own checks below.
//!
//! Spare-budget refinement (`hold.refine_fullness`): a scene that stops
//! moving is refined by coding repeats while the budget allows, then held;
//! without it every later repeat is held at the quality the motion left.
//!
//! Repeat frames (`hold.code_skip`): a held frame is coded instead as a
//! copy of the frame before it, so every input gives a unit, and each such
//! unit reconstructs exactly the picture before it. Under `--frame-drop`
//! and buffer pressure rate control may drop such a repeat instead: the
//! picture shown stays.
#![allow(
    clippy::disallowed_methods,
    reason = "synthetic test inputs and checks: never an encoder decision"
)]
use nc_common::{Picture, PlaneIndex, RawFrame};
use nc_encoder::{
    Codec, CodecBackend, Encoder, EncoderConfig, FrameRate, ParamOverrides, RateControlConfig,
    StreamSignal, TimingSignal,
};

const WIDTH: usize = 128;
const HEIGHT: usize = 64;
/// Distinct source frames.
const FRAMES: usize = 48;
/// Capture interval of the repeated input (a 15 fps source sent at 30 fps):
/// source frame `i`'s copies are captured from `2 i` intervals on.
const FRAME_US: i64 = 33_333;
const TARGET_BPS: u64 = 60_000;
/// Largest relative difference of the CBR streams' sizes. The first key's
/// overshoot is repaid over the following frames, and a held input moves when
/// that repayment lands, so 48 frames end with part of it still in flight.
/// With an uncapped first key (HEVC's Default since 37bfaef4d: 2768 bytes
/// against 2253 capped) the spread is 0.052 (0.012 capped); identical
/// per-frame coding is checked without rate control above.
const CBR_RATE_SPREAD: f64 = 0.08;

/// Source frame `index`: a fixed texture on the left, a texture moving 2
/// samples per frame on the right.
fn frame(index: usize) -> Picture {
    let mut picture = Picture::new(WIDTH, HEIGHT, 0).unwrap();
    for plane in PlaneIndex::ALL {
        let mut view = picture.plane_mut(plane).view_mut();
        let half = view.width() / 2;
        for y in 0..view.height() {
            for (x, v) in view.row_mut(y).iter_mut().enumerate() {
                let moved = if x < half { x } else { x + 2 * index };
                *v = (100.
                    + 60. * (moved as f64 * 0.3 + y as f64 * 0.2).sin()
                    + ((moved * 37 + y * 91) % 23) as f64) as u8;
            }
        }
    }
    picture
}

/// The coded units of the source frames, each given twice (`repeated`, and
/// always the first) or once at [`FRAME_US`] intervals, and how many inputs
/// were held.
fn encode<B: CodecBackend>(codec: Codec, cbr: bool, repeated: bool) -> (Vec<Vec<u8>>, usize) {
    let mut params = ParamOverrides::default();
    // The range's top: no last frame is that much coarser, so no repeat refines it.
    params.set("hold.refine_octaves", 8.0);
    params.set("hold.refine_fullness", 0.0);
    let quantizer = match codec {
        Codec::Av1 | Codec::Vp9 | Codec::Av2 => 140,
        Codec::Vvc => 34,
        _ => 30,
    };
    let mut encoder = Encoder::<B>::new(EncoderConfig {
        codec,
        width: WIDTH,
        height: HEIGHT,
        frame_rate: FrameRate { num: 30, den: 1 },
        quantizer,
        intra_period: 1000,
        block_log2: match codec {
            Codec::Av2 => 3,
            Codec::Vvc => 5,
            _ => 4,
        },
        key_qp_offset: None,
        temporal_layers: 1,
        signal: StreamSignal {
            timing: TimingSignal::Variable,
            ..StreamSignal::default()
        },
        params,
    })
    .unwrap();
    if cbr {
        encoder
            .set_rate_control(RateControlConfig::new(TARGET_BPS))
            .unwrap();
    }
    let (mut units, mut held) = (Vec::new(), 0);
    for index in 0..FRAMES {
        let source = frame(index);
        let copies = if repeated || index == 0 { 2 } else { 1 };
        for copy in 0..copies {
            let time = (2 * index + copy) as i64 * FRAME_US;
            let coded = encoder.encode_at(&source, time);
            if coded.metadata.held {
                assert_eq!(coded.data, Vec::<u8>::new());
                held += 1;
            } else {
                units.push(coded.data);
            }
        }
    }
    (units, held)
}

fn check<B: CodecBackend>(codec: Codec) {
    for cbr in [false, true] {
        let (once, none) = encode::<B>(codec, cbr, false);
        let (twice, held) = encode::<B>(codec, cbr, true);
        assert_eq!((none, held), (0, FRAMES - 1), "{codec:?} cbr {cbr}");
        if cbr {
            let bytes = |units: &[Vec<u8>]| units.iter().map(Vec::len).sum::<usize>() as f64;
            let spread = (bytes(&twice) / bytes(&once) - 1.).abs();
            assert!(
                spread < CBR_RATE_SPREAD,
                "{codec:?}: sizes differ by {spread:.3} (once {}, twice {})",
                bytes(&once),
                bytes(&twice)
            );
        } else {
            assert!(once == twice, "{codec:?}: streams differ");
        }
    }
}

#[test]
fn h264_repeats_code_as_their_absence() {
    check::<nc_h264::H264Backend>(Codec::H264);
}

#[test]
fn hevc_repeats_code_as_their_absence() {
    check::<nc_hevc::HevcBackend>(Codec::Hevc);
}

#[test]
fn vvc_repeats_code_as_their_absence() {
    check::<nc_vvc::VvcBackend>(Codec::Vvc);
}

#[test]
fn av1_repeats_code_as_their_absence() {
    check::<nc_av1::Av1Backend>(Codec::Av1);
}

#[test]
fn vp9_repeats_code_as_their_absence() {
    check::<nc_vp9::Vp9Backend>(Codec::Vp9);
}

#[test]
fn av2_repeats_code_as_their_absence() {
    check::<nc_av2::Av2Backend>(Codec::Av2);
}

/// Inputs whose luma block statistics never change but whose samples do:
/// each row alternates four samples of 220 and four of 32, swapped every
/// frame (`alternating` true), a permutation within every 8x8 block that
/// keeps its sum and spread; or the same picture repeated (false).
fn permuted_input(index: usize, alternating: bool) -> Picture {
    let mut picture = Picture::new(WIDTH, WIDTH, 0).unwrap();
    let swap = alternating && index % 2 == 1;
    for plane in PlaneIndex::ALL {
        let mut view = picture.plane_mut(plane).view_mut();
        for y in 0..view.height() {
            for (x, v) in view.row_mut(y).iter_mut().enumerate() {
                *v = match plane {
                    PlaneIndex::Y if (x / 4 % 2 == 0) != swap => 220,
                    PlaneIndex::Y => 32,
                    _ => 128,
                };
            }
        }
    }
    picture
}

/// A textured picture (it varies along both axes, as camera content does)
/// with a band of `BAND_ROWS` rows brighter than the rest, moved
/// `BAND_ROWS` rows down each input (wrapping): every input changes a few
/// rows only, on marked and unmarked block rows alike
/// (`nc_analysis::row_marks`). (On a texture that is the same on every
/// row, a band moving inside one 8-line block row keeps every block's sum
/// and spread, and the row marks see it only where that block row is a
/// marked one. Content constant down a block is the pathological case the
/// repeat test accepts.)
fn banded_input(index: usize) -> Picture {
    const BAND_ROWS: usize = 4;
    const BRIGHTER: u8 = 16;
    let mut picture = Picture::new(WIDTH, WIDTH, 0).unwrap();
    let top = index * BAND_ROWS % (WIDTH - BAND_ROWS);
    for plane in PlaneIndex::ALL {
        let mut view = picture.plane_mut(plane).view_mut();
        for y in 0..view.height() {
            for (x, v) in view.row_mut(y).iter_mut().enumerate() {
                *v = match plane {
                    PlaneIndex::Y => {
                        let texture = (32 + (x * 7 + y * 13) % 160) as u8;
                        let band = (top..top + BAND_ROWS).contains(&y);
                        texture + if band { BRIGHTER } else { 0 }
                    }
                    _ => 128,
                };
            }
        }
    }
    picture
}

/// Inputs held of 16 `input(index)`s at fixed QP with `layers` temporal
/// layers, matching against the reconstruction or the source, handed over as
/// pictures or (`raw`) as caller frames read in place (`encode_raw_at`, whose
/// analysis reads the frame by fetch rather than from its own copy).
fn held_of<B: CodecBackend>(
    codec: Codec,
    layers: u8,
    input: impl Fn(usize) -> Picture,
    raw: bool,
) -> usize {
    const INPUTS: usize = 16;
    let mut params = ParamOverrides::default();
    params.set("layers.count", f32::from(layers));
    params.set("layers.adaptive", 0.0);
    let mut encoder = Encoder::<B>::new(EncoderConfig {
        codec,
        width: WIDTH,
        height: WIDTH,
        frame_rate: FrameRate { num: 30, den: 1 },
        quantizer: if codec == Codec::Av1 { 96 } else { 30 },
        intra_period: 1000,
        block_log2: 4,
        key_qp_offset: None,
        temporal_layers: layers,
        signal: StreamSignal {
            timing: TimingSignal::Variable,
            ..StreamSignal::default()
        },
        params,
    })
    .unwrap();
    (0..INPUTS)
        .filter(|&index| {
            let time = index as i64 * FRAME_US;
            let input = input(index);
            let frame = if raw {
                encoder
                    .encode_raw_at(&RawFrame::from_picture(&input), time)
                    .unwrap()
            } else {
                encoder.encode_at(&input, time)
            };
            frame.metadata.held
        })
        .count()
}

/// A picture whose samples change while every block's statistics stay
/// equal is never held, flat or layered (AV1 Medium held 14 of 16 such
/// inputs, review 2026-12-02); the same picture repeated is held from its
/// second repeat on in each case.
#[test]
fn permuted_blocks_are_not_held_and_repeats_still_are() {
    // 16 identical inputs: the first is coded, the first repeat too (only a
    // recurring repeat is held), every later one held.
    const HELD_REPEATS: usize = 14;
    let alternating = |index| permuted_input(index, true);
    let repeated = |index| permuted_input(index, false);
    for raw in [false, true] {
        for setup in [1, 2, 3] {
            assert_eq!(
                held_of::<nc_av1::Av1Backend>(Codec::Av1, setup, alternating, raw),
                0,
                "AV1 {setup:?} raw {raw}"
            );
            assert_eq!(
                held_of::<nc_av1::Av1Backend>(Codec::Av1, setup, repeated, raw),
                HELD_REPEATS,
                "AV1 {setup:?} raw {raw} repeats"
            );
        }
        for setup in [1, 2] {
            assert_eq!(
                held_of::<nc_h264::H264Backend>(Codec::H264, setup, alternating, raw),
                0,
                "H.264 {setup:?} raw {raw}"
            );
            assert_eq!(
                held_of::<nc_h264::H264Backend>(Codec::H264, setup, repeated, raw),
                HELD_REPEATS,
                "H.264 {setup:?} raw {raw} repeats"
            );
        }
    }
}

/// Inputs that change only in a band a few rows tall are never held,
/// wherever the band lies against the marked rows the repeat test reads.
#[test]
fn a_few_changed_rows_are_never_held() {
    for raw in [false, true] {
        for setup in [1, 2, 3] {
            assert_eq!(
                held_of::<nc_av1::Av1Backend>(Codec::Av1, setup, banded_input, raw),
                0,
                "AV1 {setup:?} raw {raw}"
            );
        }
        for setup in [1, 2] {
            assert_eq!(
                held_of::<nc_h264::H264Backend>(Codec::H264, setup, banded_input, raw),
                0,
                "H.264 {setup:?} raw {raw}"
            );
        }
    }
}

fn luma_psnr(source: &Picture, recon: &Picture) -> f64 {
    let (a, b) = (
        source.plane(PlaneIndex::Y).view(),
        recon.plane(PlaneIndex::Y).view(),
    );
    let mut sse = 0.0;
    for y in 0..a.height() {
        for (p, q) in a.row(y).iter().zip(b.row(y)) {
            sse += (f64::from(*p) - f64::from(*q)).powi(2);
        }
    }
    let mse = (sse / (a.width() * a.height()) as f64).max(1e-10);
    10.0 * (255.0 * 255.0 / mse).log10()
}

/// Motion for [`MOVING_FRAMES`] frames, then the last frame repeated for
/// [`STILL_FRAMES`]: the coded repeats, the luma PSNR when the motion stops
/// and at the end, and the bits.
fn still_after_motion<B: CodecBackend>(codec: Codec, refine: bool) -> (usize, f64, f64, u64) {
    const MOVING_FRAMES: usize = 12;
    const STILL_FRAMES: usize = 90;
    let mut params = ParamOverrides::default();
    params.set("hold.refine_fullness", if refine { 0.5 } else { 0.0 });
    let mut encoder = Encoder::<B>::new(EncoderConfig {
        codec,
        width: WIDTH,
        height: HEIGHT,
        frame_rate: FrameRate { num: 30, den: 1 },
        quantizer: 30,
        intra_period: 1000,
        block_log2: match codec {
            Codec::Av2 => 3,
            Codec::Vvc => 5,
            _ => 4,
        },
        key_qp_offset: None,
        temporal_layers: 1,
        signal: StreamSignal {
            timing: TimingSignal::Variable,
            ..StreamSignal::default()
        },
        params,
    })
    .unwrap();
    encoder
        .set_rate_control(RateControlConfig::new(TARGET_BPS))
        .unwrap();
    let (mut coded_repeats, mut bits, mut stopped) = (0, 0u64, 0.0);
    let last = frame(MOVING_FRAMES - 1);
    for index in 0..MOVING_FRAMES + STILL_FRAMES {
        let source = if index < MOVING_FRAMES {
            frame(index)
        } else {
            last.clone()
        };
        let coded = encoder.encode_at(&source, index as i64 * FRAME_US);
        bits += 8 * coded.data.len() as u64;
        if index == MOVING_FRAMES - 1 {
            stopped = luma_psnr(&last, encoder.reconstruction());
        }
        // The first repeat is always coded (a repeat counts when another recurs).
        if index > MOVING_FRAMES && !coded.metadata.held {
            coded_repeats += 1;
        }
    }
    (
        coded_repeats,
        stopped,
        luma_psnr(&last, encoder.reconstruction()),
        bits,
    )
}

fn check_refinement<B: CodecBackend>(codec: Codec) {
    let (held_repeats, _, held_end, _) = still_after_motion::<B>(codec, false);
    let (coded, stopped, refined_end, bits) = still_after_motion::<B>(codec, true);
    // Without refinement a repeat is coded only to refine a much coarser
    // last frame (`hold.refine_octaves`).
    assert!(
        coded > held_repeats,
        "{codec:?}: refinement coded {coded} repeats, without it {held_repeats}"
    );
    assert!(
        refined_end > held_end + 1.0 && refined_end > stopped + 1.0,
        "{codec:?}: refined to {refined_end:.2} dB, held {held_end:.2}, at the stop {stopped:.2}"
    );
    // Under the CBR ceiling over the whole run (a key's loan is repaid within it).
    let seconds = 102.0 * FRAME_US as f64 / 1e6;
    assert!(
        bits as f64 <= TARGET_BPS as f64 * seconds * (1.0 + CBR_RATE_SPREAD),
        "{codec:?}: {bits} bits over {seconds:.2} s"
    );
}

#[test]
fn h264_refines_a_still_scene_while_its_repeats_would_be_held() {
    check_refinement::<nc_h264::H264Backend>(Codec::H264);
}

#[test]
fn hevc_refines_a_still_scene_while_its_repeats_would_be_held() {
    check_refinement::<nc_hevc::HevcBackend>(Codec::Hevc);
}

#[test]
fn av1_refines_a_still_scene_while_its_repeats_would_be_held() {
    check_refinement::<nc_av1::Av1Backend>(Codec::Av1);
}

/// Largest repeat frame of the test picture (a few bits a block plus the
/// frame header).
const MAX_REPEAT_BYTES: usize = 64;

/// Every source frame given twice with `hold.code_skip` (and `extra`
/// settings): each input codes a unit, and every unit hold would have left
/// out reconstructs the picture before it exactly, at fixed QP and under CBR.
fn check_repeat_frames<B: CodecBackend>(codec: Codec, extra: &[(&str, f32)]) {
    for cbr in [false, true] {
        let mut params = ParamOverrides::default();
        params.set("hold.code_skip", 1.0);
        for &(name, value) in extra {
            params.set(name, value);
        }
        let mut encoder = Encoder::<B>::new(EncoderConfig {
            codec,
            width: WIDTH,
            height: HEIGHT,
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
            signal: StreamSignal {
                timing: TimingSignal::Variable,
                ..StreamSignal::default()
            },
            params,
        })
        .unwrap();
        if cbr {
            encoder
                .set_rate_control(RateControlConfig::new(TARGET_BPS))
                .unwrap();
        }
        for index in 0..FRAMES {
            let source = frame(index);
            for copy in 0..2 {
                let before = encoder.reconstruction().clone();
                let time = (2 * index + copy) as i64 * FRAME_US;
                let coded = encoder.encode_at(&source, time);
                assert!(!coded.metadata.held && !coded.data.is_empty());
                // The first repeat is coded as usual (an isolated repeat is
                // not held); every later one is a repeat frame.
                if copy == 1 && index > 0 {
                    let bytes = coded.data.len();
                    assert!(
                        bytes <= MAX_REPEAT_BYTES,
                        "{codec:?} cbr {cbr}: repeat of frame {index} takes {bytes} bytes"
                    );
                    assert!(
                        planes_equal(&before, encoder.reconstruction()),
                        "{codec:?} cbr {cbr}: repeat of frame {index} is not a copy"
                    );
                }
            }
        }
    }
}

/// Whether two pictures' visible samples are equal in every plane.
fn planes_equal(a: &Picture, b: &Picture) -> bool {
    PlaneIndex::ALL.into_iter().all(|plane| {
        let (a, b) = (a.plane(plane).view(), b.plane(plane).view());
        (0..a.height()).all(|y| a.row(y) == b.row(y))
    })
}

#[test]
fn h264_repeat_frames_copy_the_picture_before() {
    check_repeat_frames::<nc_h264::H264Backend>(Codec::H264, &[]);
}

#[test]
fn hevc_repeat_frames_copy_the_picture_before() {
    check_repeat_frames::<nc_hevc::HevcBackend>(Codec::Hevc, &[]);
}

#[test]
fn vvc_repeat_frames_copy_the_picture_before() {
    check_repeat_frames::<nc_vvc::VvcBackend>(Codec::Vvc, &[]);
}

#[test]
fn av1_repeat_frames_copy_the_picture_before() {
    check_repeat_frames::<nc_av1::Av1Backend>(Codec::Av1, &[]);
}

#[test]
fn vp9_repeat_frames_copy_the_picture_before() {
    check_repeat_frames::<nc_vp9::Vp9Backend>(Codec::Vp9, &[]);
}

#[test]
fn av2_repeat_frames_copy_the_picture_before() {
    check_repeat_frames::<nc_av2::Av2Backend>(Codec::Av2, &[]);
}

/// The filters that change skipped blocks too stay off on a repeat frame
/// (`FilterEffort::sample_filters`): AV1 loop restoration on every frame
/// (`av1.restoration` 1), AV2 CCSO.
#[test]
fn repeat_frames_take_no_restoration_or_ccso() {
    check_repeat_frames::<nc_av1::Av1Backend>(Codec::Av1, &[("av1.restoration", 1.0)]);
    check_repeat_frames::<nc_av2::Av2Backend>(Codec::Av2, &[("av2.ccso", 1.0)]);
}

/// Inputs of the chroma-change test: the same luma throughout.
const CHROMA_INPUTS: usize = 22;
/// The input from which one chroma plane changes.
const CHROMA_CHANGE_AT: usize = 7;
/// The changed plane's value before and from [`CHROMA_CHANGE_AT`].
const CHROMA_BEFORE: u8 = 128;
const CHROMA_AFTER: u8 = 190;

/// A still textured luma with flat chroma, `plane` at [`CHROMA_AFTER`] from
/// input [`CHROMA_CHANGE_AT`] on.
fn recoloured_input(index: usize, plane: PlaneIndex) -> Picture {
    let mut picture = Picture::new(WIDTH, HEIGHT, 0).unwrap();
    for each in PlaneIndex::ALL {
        let mut view = picture.plane_mut(each).view_mut();
        for y in 0..view.height() {
            for (x, v) in view.row_mut(y).iter_mut().enumerate() {
                *v = if each == PlaneIndex::Y {
                    (32 + (x * 7 + y * 13) % 160) as u8
                } else if each == plane && index >= CHROMA_CHANGE_AT {
                    CHROMA_AFTER
                } else {
                    CHROMA_BEFORE
                };
            }
        }
    }
    picture
}

/// How an input is handed to the encoder.
#[derive(Debug, Clone, Copy)]
enum Handover {
    Picture,
    Planar,
    Nv12,
}

/// The mean of `plane`'s visible samples.
fn plane_mean(picture: &Picture, plane: PlaneIndex) -> f64 {
    let view = picture.plane(plane).view();
    let sum: u64 = (0..view.height())
        .flat_map(|y| view.row(y)[..view.width()].iter())
        .map(|&v| u64::from(v))
        .sum();
    sum as f64 / (view.width() * view.height()) as f64
}

/// The display reconstruction's mean of `plane` after the last input of
/// [`recoloured_input`], at the H.264 defaults (adaptive layers), with
/// frame hold on or off.
fn recoloured_mean(plane: PlaneIndex, handover: Handover, hold: bool) -> f64 {
    let params = if hold {
        ParamOverrides::default()
    } else {
        ParamOverrides::default().coding_every_frame()
    };
    let mut encoder = Encoder::<nc_h264::H264Backend>::new(EncoderConfig {
        codec: Codec::H264,
        width: WIDTH,
        height: HEIGHT,
        frame_rate: FrameRate { num: 30, den: 1 },
        quantizer: 30,
        intra_period: 1000,
        block_log2: 4,
        key_qp_offset: None,
        temporal_layers: 1,
        signal: StreamSignal {
            timing: TimingSignal::Variable,
            ..StreamSignal::default()
        },
        params,
    })
    .unwrap();
    for index in 0..CHROMA_INPUTS {
        let input = recoloured_input(index, plane);
        let time = index as i64 * FRAME_US;
        match handover {
            Handover::Picture => {
                encoder.encode_at(&input, time);
            }
            Handover::Planar => {
                encoder
                    .encode_raw_at(&RawFrame::from_picture(&input), time)
                    .unwrap();
            }
            Handover::Nv12 => {
                let (u, v) = (
                    input.plane(PlaneIndex::U).view(),
                    input.plane(PlaneIndex::V).view(),
                );
                let mut packed = Vec::new();
                let luma = input.plane(PlaneIndex::Y).view();
                for y in 0..luma.height() {
                    packed.extend_from_slice(&luma.row(y)[..luma.width()]);
                }
                for y in 0..u.height() {
                    for (cb, cr) in u.row(y)[..u.width()].iter().zip(&v.row(y)[..v.width()]) {
                        packed.extend_from_slice(&[*cb, *cr]);
                    }
                }
                let frame = RawFrame::packed_nv12(&packed, WIDTH, HEIGHT).unwrap();
                encoder.encode_raw_at(&frame, time).unwrap();
            }
        }
    }
    plane_mean(encoder.reconstruction(), plane)
}

/// A frame whose luma repeats the last coded one but whose U or V changed
/// is coded, never held (review 2026-12-04: U 128 -> 190 at input 7 stayed
/// 128 in the display reconstruction to the end with holds on), for a
/// picture, a planar caller frame and an NV12 one.
#[test]
fn a_chroma_only_change_is_never_held() {
    let near = |mean: f64| (mean - f64::from(CHROMA_AFTER)).abs() < 8.;
    for plane in [PlaneIndex::U, PlaneIndex::V] {
        for handover in [Handover::Picture, Handover::Planar, Handover::Nv12] {
            let coded = recoloured_mean(plane, handover, false);
            assert!(near(coded), "{plane:?} {handover:?}: coded {coded:.1}");
            let held = recoloured_mean(plane, handover, true);
            assert!(near(held), "{plane:?} {handover:?}: with holds {held:.1}");
        }
    }
}

/// The tight rate of the coded-repeat drop test, bits per second: the
/// buffer cannot carry the motion at [`DROP_MAX_QP`], so inputs are dropped.
const DROP_TARGET_BPS: u64 = 20_000;
/// The coarsest H.264 QP of the coded-repeat drop test.
const DROP_MAX_QP: u32 = 30;
/// The drop test's buffer, ms.
const DROP_BUFFER_MS: u32 = 300;

/// Every source frame given twice with `hold.code_skip` and frame drop at
/// [`DROP_TARGET_BPS`]: the inputs that were coded repeats' places and
/// dropped, whose drop left the reconstruction as it was.
fn dropped_repeats_under_pressure() -> usize {
    let mut params = ParamOverrides::default();
    params.set("hold.code_skip", 1.);
    let mut encoder = Encoder::<nc_h264::H264Backend>::new(EncoderConfig {
        codec: Codec::H264,
        width: WIDTH,
        height: HEIGHT,
        frame_rate: FrameRate { num: 30, den: 1 },
        quantizer: 30,
        intra_period: 1000,
        block_log2: 4,
        key_qp_offset: None,
        temporal_layers: 1,
        signal: StreamSignal::default(),
        params,
    })
    .unwrap();
    let mut rate = RateControlConfig::new(DROP_TARGET_BPS);
    (rate.frame_drop, rate.max_quantizer) = (true, Some(DROP_MAX_QP));
    rate.buffer_ms = DROP_BUFFER_MS;
    encoder.set_rate_control(rate).unwrap();
    let mut dropped_repeats = 0;
    for index in 0..FRAMES {
        let source = frame(index);
        for copy in 0..2 {
            let before = encoder.reconstruction().clone();
            let coded = encoder.encode(&source);
            if coded.metadata.dropped && copy == 1 && index > 0 {
                dropped_repeats += 1;
                assert!(
                    planes_equal(&before, encoder.reconstruction()),
                    "dropped repeat of frame {index} moved the picture shown"
                );
            }
        }
    }
    dropped_repeats
}

#[test]
fn a_coded_repeat_under_pressure_drops_and_keeps_the_picture_shown() {
    assert!(
        dropped_repeats_under_pressure() > 0,
        "no repeat was dropped"
    );
}
