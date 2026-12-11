//! Frame hold (`nc-encoder` `hold.rs`) on synthetic repeat patterns, through
//! the engine, for every codec: which inputs are held and which never are.
//!
//! - Exact repeats in 2:1, 3:2 (two new frames, then a repeat) and 4:1
//!   patterns: every repeat after the first is held (the first is coded:
//!   only a recurring repeat is held).
//! - Near repeats: a repeat carrying the coding noise of a re-encoded
//!   camera clip (a few samples changed by a few levels, as the UCF CCTV
//!   repeats measured in `hold.rs` "Near repeats") is held as an exact one
//!   is; a change of every sample by more than the coder represents is not,
//!   and the bound moves with the quantizer step.
//! - Real changes are never held, however small their area: a blinking
//!   cursor, one clock digit, a chroma-only step, one changed row, a small
//!   patch, fine stripes inverting phase, a U column moving within its
//!   cell, a U line moving across a word boundary, scrolling text, and a slow fade, which accumulates against the
//!   picture shown until it is coded.
//! - Holds take no place: at fixed QP an input with near repeats codes as
//!   the input without them, and holds keep working across key frames and
//!   under temporal layers.

#![allow(
    clippy::disallowed_methods,
    reason = "synthetic test inputs and checks: never an encoder decision"
)]
use nc_common::{Picture, PlaneIndex};
use nc_encoder::{
    Codec, CodecBackend, EncodedFrame, Encoder, EncoderConfig, FrameRate, FrameType,
    ParamOverrides, RateControlConfig, StreamSignal, TimingSignal,
};

const WIDTH: usize = 128;
const HEIGHT: usize = 64;
/// Capture interval of the inputs (30 fps).
const FRAME_US: i64 = 33_333;
/// Distinct source frames of a pattern.
const SOURCES: usize = 12;

/// A quantizer of `codec`: `coarse` at the low-rate end where the benchmark's
/// camera clips are coded (an H.264 step about 100), else a fine one (about
/// 8).
fn quantizer(codec: Codec, coarse: bool) -> u32 {
    match (codec, coarse) {
        (Codec::Av1 | Codec::Vp9 | Codec::Av2, true) => 230,
        (Codec::Av1 | Codec::Vp9 | Codec::Av2, false) => 40,
        (_, true) => 44,
        (_, false) => 22,
    }
}

/// A quantizer of `codec` fine enough to keep one-sample detail (H.264 QP
/// 12, the review's fixture).
fn finest(codec: Codec) -> u32 {
    match codec {
        Codec::Av1 | Codec::Vp9 | Codec::Av2 => 16,
        _ => 12,
    }
}

/// The quantizer the pattern tests code at: the codecs' usual test level.
fn usual(codec: Codec) -> u32 {
    match codec {
        Codec::Av1 | Codec::Vp9 | Codec::Av2 => 140,
        Codec::Vvc => 34,
        _ => 30,
    }
}

/// A fixed-QP encoder of `codec` at `quantizer`, with `params` and `layers`
/// temporal layers, keys every `intra_period` frames.
fn encoder<B: CodecBackend>(
    codec: Codec,
    quantizer: u32,
    (intra_period, layers): (u32, u8),
    params: ParamOverrides,
) -> Encoder<B> {
    Encoder::<B>::new(EncoderConfig {
        codec,
        width: WIDTH,
        height: HEIGHT,
        frame_rate: FrameRate { num: 30, den: 1 },
        quantizer,
        intra_period,
        block_log2: match codec {
            Codec::Av2 => 3,
            Codec::Vvc => 5,
            _ => 4,
        },
        key_qp_offset: None,
        temporal_layers: layers,
        signal: StreamSignal {
            timing: TimingSignal::Variable,
            ..StreamSignal::default()
        },
        params,
    })
    .unwrap()
}

/// A deterministic hash of a sample position and a seed.
fn hash(x: usize, y: usize, seed: usize) -> usize {
    let mut h = (x as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ (y as u64).wrapping_mul(0xC2B2_AE3D_27D4_EB4F)
        ^ (seed as u64).wrapping_mul(0x1656_67B1_9E37_79F9);
    h ^= h >> 29;
    h = h.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    (h ^ (h >> 32)) as usize
}

/// Source frame `index`: a fixed texture on the left, a texture moving 2
/// samples per frame on the right, mid-grey chroma with a gentle gradient.
fn source(index: usize) -> Picture {
    let mut picture = Picture::new(WIDTH, HEIGHT, 0).unwrap();
    for plane in PlaneIndex::ALL {
        let mut view = picture.plane_mut(plane).view_mut();
        let half = view.width() / 2;
        for y in 0..view.height() {
            for (x, v) in view.row_mut(y).iter_mut().enumerate() {
                let moved = if x < half { x } else { x + 2 * index };
                *v = match plane {
                    PlaneIndex::Y => {
                        (100.
                            + 60. * (moved as f64 * 0.3 + y as f64 * 0.2).sin()
                            + (hash(moved, y, 0) % 23) as f64) as u8
                    }
                    _ => (120 + (moved + y) % 16) as u8,
                };
            }
        }
    }
    picture
}

/// `picture` with the coding noise of a re-encoded camera repeat: one luma
/// sample in ten moved by 2 levels and one chroma sample in twenty by 1
/// (the UCF CCTV repeats change a median 4 levels at most, on 2-15 % of
/// the blocks; `hold.rs` "Near repeats"), seeded by `seed`.
fn with_noise(picture: &Picture, seed: usize) -> Picture {
    let mut noisy = picture.clone();
    for plane in PlaneIndex::ALL {
        let (share, step) = if plane == PlaneIndex::Y {
            (10, 2)
        } else {
            (20, 1)
        };
        let mut view = noisy.plane_mut(plane).view_mut();
        for y in 0..view.height() {
            for (x, v) in view.row_mut(y).iter_mut().enumerate() {
                let h = hash(x, y, seed * 3 + plane as usize + 1);
                if h.is_multiple_of(share) {
                    *v = if (h / share).is_multiple_of(2) {
                        v.saturating_add(step)
                    } else {
                        v.saturating_sub(step)
                    };
                }
            }
        }
    }
    noisy
}

/// `picture` with every sample of `plane` in the rectangle `x0..x1`,
/// `y0..y1` set by `set`.
fn edited(
    picture: &Picture,
    plane: PlaneIndex,
    (x0, x1, y0, y1): (usize, usize, usize, usize),
    set: impl Fn(u8, usize, usize) -> u8,
) -> Picture {
    let mut out = picture.clone();
    let mut view = out.plane_mut(plane).view_mut();
    for y in y0..y1 {
        for x in x0..x1 {
            let row = view.row_mut(y);
            row[x] = set(row[x], x, y);
        }
    }
    out
}

/// The coded results of `inputs`, captured one interval apart.
fn encode_all<B: CodecBackend>(encoder: &mut Encoder<B>, inputs: &[Picture]) -> Vec<EncodedFrame> {
    inputs
        .iter()
        .enumerate()
        .map(|(i, input)| encoder.encode_at(input, i as i64 * FRAME_US))
        .collect()
}

/// Whether each input was held (nothing sent, or a repeat frame).
fn held(frames: &[EncodedFrame]) -> Vec<bool> {
    frames
        .iter()
        .map(|f| f.metadata.held || f.metadata.repeat)
        .collect()
}

/// The inputs of a pattern over [`SOURCES`] source frames: each source
/// frame given `copies(index)` times, the copies after the first made by
/// `repeat` (the source itself for exact repeats). Returns the inputs and
/// which of them are repeats.
fn pattern(
    copies: impl Fn(usize) -> usize,
    repeat: impl Fn(&Picture, usize) -> Picture,
) -> (Vec<Picture>, Vec<bool>) {
    let (mut inputs, mut repeats) = (Vec::new(), Vec::new());
    for index in 0..SOURCES {
        let picture = source(index);
        for copy in 0..copies(index) {
            inputs.push(if copy == 0 {
                picture.clone()
            } else {
                repeat(&picture, inputs.len())
            });
            repeats.push(copy > 0);
        }
    }
    (inputs, repeats)
}

/// A named pattern: the copies given of source frame `index`.
type Pattern = (&'static str, fn(usize) -> usize);

/// The three patterns: 2:1, 3:2 (frame, frame-and-repeat) and 4:1.
fn patterns() -> [Pattern; 3] {
    [
        ("2:1", |_| 2),
        ("3:2", |index| 1 + index % 2),
        ("4:1", |_| 4),
    ]
}

/// Every repeat of every pattern but the first is held, exact or near, and
/// nothing else is; with `hold.code_skip` every one of them is a repeat
/// frame instead.
fn check_patterns<B: CodecBackend>(codec: Codec) {
    let exact = |picture: &Picture, _| picture.clone();
    let near = |picture: &Picture, seed| with_noise(picture, seed);
    for (name, copies) in patterns() {
        for (kind, repeat) in [
            ("exact", &exact as &dyn Fn(&Picture, usize) -> Picture),
            ("near", &near),
        ] {
            let (inputs, repeats) = pattern(copies, repeat);
            for code_skip in [0., 1.] {
                let mut params = ParamOverrides::default();
                params.set("hold.code_skip", code_skip);
                // A repeat frame is coded only where its reference is the
                // frame before it; adaptive layers put some 3:2 repeats on
                // a layer-1 place (`hold.rs` "Repeat frames"), so the
                // repeat frames are checked on a flat chain.
                params.set("layers.adaptive", 0.0);
                params.set("layers.count", 1.0);
                let mut enc = encoder::<B>(codec, usual(codec), (1000, 1), params);
                let frames = encode_all(&mut enc, &inputs);
                let first = repeats.iter().position(|&r| r).unwrap();
                let expected: Vec<bool> = repeats
                    .iter()
                    .enumerate()
                    .map(|(i, &r)| r && i != first)
                    .collect();
                assert_eq!(
                    held(&frames),
                    expected,
                    "{codec:?} {name} {kind} code_skip {code_skip}"
                );
            }
        }
    }
}

#[test]
fn h264_holds_every_recurring_repeat() {
    check_patterns::<nc_h264::H264Backend>(Codec::H264);
}

#[test]
fn hevc_holds_every_recurring_repeat() {
    check_patterns::<nc_hevc::HevcBackend>(Codec::Hevc);
}

#[test]
fn vvc_holds_every_recurring_repeat() {
    check_patterns::<nc_vvc::VvcBackend>(Codec::Vvc);
}

#[test]
fn av1_holds_every_recurring_repeat() {
    check_patterns::<nc_av1::Av1Backend>(Codec::Av1);
}

#[test]
fn vp9_holds_every_recurring_repeat() {
    check_patterns::<nc_vp9::Vp9Backend>(Codec::Vp9);
}

#[test]
fn av2_holds_every_recurring_repeat() {
    check_patterns::<nc_av2::Av2Backend>(Codec::Av2);
}

/// Inputs alternating `a` and `b` after `a` twice (so `b`'s copies after
/// the first and every `a` after the first two are repeats once each has
/// been coded), and which inputs are `b`.
fn alternating(a: &Picture, b: &Picture) -> (Vec<Picture>, Vec<bool>) {
    // a a a | b b | a a | b b | a a: every switch must be coded.
    let order = [
        false, false, false, true, true, false, false, true, true, false, false,
    ];
    let inputs = order
        .iter()
        .map(|&is_b| if is_b { b.clone() } else { a.clone() })
        .collect();
    (inputs, order.to_vec())
}

/// Each input where the picture switches between `a` and `b` is coded.
fn switches_are_coded<B: CodecBackend>(
    codec: Codec,
    quantizer: u32,
    a: &Picture,
    b: &Picture,
    what: &str,
) {
    switches_are_coded_in::<B>(codec, (quantizer, Layers::Flat), a, b, what);
}

/// The layering of a stream: flat, temporal layers or spatial layers.
#[derive(Debug, Clone, Copy)]
enum Layers {
    Flat,
    Temporal(u8),
    Spatial(u8),
}

/// [`switches_are_coded`] in a stream with `layers`.
fn switches_are_coded_in<B: CodecBackend>(
    codec: Codec,
    (quantizer, layers): (u32, Layers),
    a: &Picture,
    b: &Picture,
    what: &str,
) {
    let (inputs, is_b) = alternating(a, b);
    let mut params = ParamOverrides::default();
    let temporal = match layers {
        Layers::Flat => 1,
        Layers::Temporal(count) => {
            params.set("layers.count", f32::from(count));
            params.set("layers.adaptive", 0.0);
            count
        }
        Layers::Spatial(count) => {
            params.set("spatial.layers", f32::from(count));
            1
        }
    };
    let what = format!("{what} {layers:?}");
    let mut enc = encoder::<B>(codec, quantizer, (1000, temporal), params);
    let frames = held(&encode_all(&mut enc, &inputs));
    for i in 1..inputs.len() {
        if is_b[i] != is_b[i - 1] {
            assert!(
                !frames[i],
                "{codec:?} {what}: input {i}, a change, was held"
            );
        }
    }
    // The repeats after a coded switch are held: the change was seen, not
    // every frame refused.
    assert!(frames.iter().any(|&h| h), "{codec:?} {what}: nothing held");
}

/// A still textured picture (the left half of source 0 repeated).
fn still() -> Picture {
    source(0)
}

/// Real changes of a few samples are never held, at the coarse quantizer
/// where the near bound is widest: a blinking 1x12 cursor, one 6x9 clock
/// digit redrawn, one luma row up by 64, a 6x2 patch down by 30, a
/// chroma-only step (U 128 -> 190 with the luma fixed).
fn check_real_changes<B: CodecBackend>(codec: Codec) {
    let base = still();
    let coarse = quantizer(codec, true);
    let cursor = edited(&base, PlaneIndex::Y, (41, 42, 20, 32), |_, _, _| 250);
    switches_are_coded::<B>(codec, coarse, &base, &cursor, "cursor");
    let digit = edited(&base, PlaneIndex::Y, (90, 96, 30, 39), |v, x, y| {
        if (x + y).is_multiple_of(3) { 20 } else { v }
    });
    switches_are_coded::<B>(codec, coarse, &base, &digit, "digit");
    let row = edited(&base, PlaneIndex::Y, (0, WIDTH, 33, 34), |v, _, _| {
        v.saturating_add(64)
    });
    switches_are_coded::<B>(codec, coarse, &base, &row, "row");
    // An object edge moving in a CCTV picture (UCF Shooting053 input 8): a
    // 6x2 patch darker by 30, a half-level block mean change of 3.75, held
    // under the former veto of 4.
    let patch = edited(&base, PlaneIndex::Y, (20, 26, 12, 14), |v, _, _| {
        v.saturating_sub(30)
    });
    switches_are_coded::<B>(codec, coarse, &base, &patch, "6x2 patch");
    let colour = edited(
        &base,
        PlaneIndex::U,
        (0, WIDTH / 2, 0, HEIGHT / 2),
        |_, _, _| 190,
    );
    switches_are_coded::<B>(codec, coarse, &base, &colour, "chroma step");
}

#[test]
fn h264_never_holds_a_real_change() {
    check_real_changes::<nc_h264::H264Backend>(Codec::H264);
}

#[test]
fn hevc_never_holds_a_real_change() {
    check_real_changes::<nc_hevc::HevcBackend>(Codec::Hevc);
}

#[test]
fn vvc_never_holds_a_real_change() {
    check_real_changes::<nc_vvc::VvcBackend>(Codec::Vvc);
}

#[test]
fn av1_never_holds_a_real_change() {
    check_real_changes::<nc_av1::Av1Backend>(Codec::Av1);
}

#[test]
fn vp9_never_holds_a_real_change() {
    check_real_changes::<nc_vp9::Vp9Backend>(Codec::Vp9);
}

#[test]
fn av2_never_holds_a_real_change() {
    check_real_changes::<nc_av2::Av2Backend>(Codec::Av2);
}

/// Changes that keep every 2x2 mean, or every chroma cell's mean, are
/// never held at a fine quantizer, which represents them (review
/// 2026-12-05: both were shown frozen at H.264 QP 12, and the stripes again
/// under H.264 L1T3 and AV1 L2T1 in its second round): a 16x16 patch of
/// one-sample stripes inverting phase, a U column moving within its 8x8
/// cell, a dotted line on grey moved down a row, and a U line on grey
/// moved across a word boundary, flat and in `layers`.
fn check_fine_detail<B: CodecBackend>(codec: Codec) {
    check_fine_detail_in::<B>(codec, Layers::Flat);
}

fn check_fine_detail_in<B: CodecBackend>(codec: Codec, layers: Layers) {
    let base = still();
    let fine = (finest(codec), layers);
    let stripes = |phase: usize| {
        edited(&base, PlaneIndex::Y, (32, 48, 16, 32), move |_, x, _| {
            if (x + phase).is_multiple_of(2) {
                40
            } else {
                200
            }
        })
    };
    switches_are_coded_in::<B>(codec, fine, &stripes(0), &stripes(1), "stripe phase");
    let column = |at: usize| {
        edited(&base, PlaneIndex::U, (8, 16, 8, 16), move |v, x, _| {
            if x == at { 220 } else { v }
        })
    };
    switches_are_coded_in::<B>(codec, fine, &column(9), &column(13), "U column moved");
    // A black dotted line on flat grey moved down one row (review
    // 2026-12-05, round 3: every changed sample flips the top bit of a
    // word, and an even number of such flips cancelled in the marks).
    let grey = edited(&base, PlaneIndex::Y, (0, WIDTH, 0, HEIGHT), |_, _, _| 128);
    let dotted = |first: usize| {
        edited(&grey, PlaneIndex::Y, (39, 40, 16, 48), move |v, _, y| {
            if y % 2 == first { 0 } else { v }
        })
    };
    switches_are_coded_in::<B>(codec, fine, &dotted(0), &dotted(1), "dotted line moved");
    // A black U line on grey moved four samples, from the last sample of
    // one 8-sample word into the next (review 2026-12-05, round 4: the two
    // top-bit changes cancelled in each row's mark step, so the luma and
    // chroma marks matched and the line was frozen).
    let grey = [PlaneIndex::U, PlaneIndex::V]
        .into_iter()
        .fold(grey, |p, plane| {
            edited(&p, plane, (0, WIDTH / 2, 0, HEIGHT / 2), |_, _, _| 128)
        });
    let u_line = |at: usize| {
        edited(
            &grey,
            PlaneIndex::U,
            (at, at + 1, 0, HEIGHT / 2),
            |_, _, _| 0,
        )
    };
    switches_are_coded_in::<B>(codec, fine, &u_line(7), &u_line(11), "U line moved");
}

#[test]
fn layered_streams_never_hold_fine_detail_moving() {
    for count in [2, 3] {
        check_fine_detail_in::<nc_h264::H264Backend>(Codec::H264, Layers::Temporal(count));
        check_fine_detail_in::<nc_av1::Av1Backend>(Codec::Av1, Layers::Temporal(count));
    }
    check_fine_detail_in::<nc_av1::Av1Backend>(Codec::Av1, Layers::Spatial(2));
}

#[test]
fn h264_never_holds_fine_detail_moving() {
    check_fine_detail::<nc_h264::H264Backend>(Codec::H264);
}

#[test]
fn hevc_never_holds_fine_detail_moving() {
    check_fine_detail::<nc_hevc::HevcBackend>(Codec::Hevc);
}

#[test]
fn vvc_never_holds_fine_detail_moving() {
    check_fine_detail::<nc_vvc::VvcBackend>(Codec::Vvc);
}

#[test]
fn av1_never_holds_fine_detail_moving() {
    check_fine_detail::<nc_av1::Av1Backend>(Codec::Av1);
}

#[test]
fn vp9_never_holds_fine_detail_moving() {
    check_fine_detail::<nc_vp9::Vp9Backend>(Codec::Vp9);
}

#[test]
fn av2_never_holds_fine_detail_moving() {
    check_fine_detail::<nc_av2::Av2Backend>(Codec::Av2);
}

/// A text line (one-sample strokes) scrolling one sample per source frame,
/// each frame given twice: every new position is coded and every repeat
/// after the first held, at the usual quantizer.
fn check_scrolling_text<B: CodecBackend>(codec: Codec) {
    let base = still();
    let text = |shift: usize| {
        edited(&base, PlaneIndex::Y, (0, WIDTH, 40, 48), move |_, x, y| {
            if hash(x + shift, y, 7).is_multiple_of(3) {
                230
            } else {
                30
            }
        })
    };
    let (inputs, repeats) = pattern(|_| 2, |p, _| p.clone());
    let inputs: Vec<Picture> = inputs
        .iter()
        .zip(&repeats)
        .scan(0, |shift, (_, &repeat)| {
            *shift += usize::from(!repeat);
            Some(text(*shift))
        })
        .collect();
    let mut enc = encoder::<B>(codec, usual(codec), (1000, 1), ParamOverrides::default());
    let frames = held(&encode_all(&mut enc, &inputs));
    let first = repeats.iter().position(|&r| r).unwrap();
    let expected: Vec<bool> = repeats
        .iter()
        .enumerate()
        .map(|(i, &r)| r && i != first)
        .collect();
    assert_eq!(frames, expected, "{codec:?}");
}

#[test]
fn h264_scrolling_text_is_coded() {
    check_scrolling_text::<nc_h264::H264Backend>(Codec::H264);
}

#[test]
fn av1_scrolling_text_is_coded() {
    check_scrolling_text::<nc_av1::Av1Backend>(Codec::Av1);
}

/// A uniform change of every luma sample by 2 levels (a half-level block
/// mean change of 2) is held at a coarse quantizer, whose bound is the
/// veto of 3, and coded at a fine one (an eighth of a step of about 8).
fn check_bound_follows_step<B: CodecBackend>(codec: Codec) {
    let base = still();
    let brighter = edited(&base, PlaneIndex::Y, (0, WIDTH, 0, HEIGHT), |v, _, _| v + 2);
    for (coarse, expect_held) in [(true, true), (false, false)] {
        let (inputs, is_b) = alternating(&base, &brighter);
        let mut enc = encoder::<B>(
            codec,
            quantizer(codec, coarse),
            (1000, 1),
            ParamOverrides::default(),
        );
        let frames = held(&encode_all(&mut enc, &inputs));
        // The first switch to the brighter picture (input 3) follows two
        // repeats: it is held only where the bound admits it.
        assert_eq!(
            frames[3], expect_held,
            "{codec:?} coarse {coarse}: {is_b:?} {frames:?}"
        );
    }
}

#[test]
fn h264_near_bound_follows_the_step() {
    check_bound_follows_step::<nc_h264::H264Backend>(Codec::H264);
}

#[test]
fn hevc_near_bound_follows_the_step() {
    check_bound_follows_step::<nc_hevc::HevcBackend>(Codec::Hevc);
}

#[test]
fn av1_near_bound_follows_the_step() {
    check_bound_follows_step::<nc_av1::Av1Backend>(Codec::Av1);
}

/// A slow fade (every luma sample up by 1 level per input on a still
/// picture) is compared with the picture shown, not the previous input:
/// at the coarse quantizer (bound 3) each held input is at most 3 levels
/// from the last coded one, so the fade is coded at least every 3 inputs
/// after its first.
fn check_slow_fade<B: CodecBackend>(codec: Codec) {
    const INPUTS: usize = 24;
    const BOUND: usize = 3;
    let base = still();
    let inputs: Vec<Picture> = (0..INPUTS)
        .map(|i| {
            edited(&base, PlaneIndex::Y, (0, WIDTH, 0, HEIGHT), |v, _, _| {
                v + i as u8
            })
        })
        .collect();
    let mut enc = encoder::<B>(
        codec,
        quantizer(codec, true),
        (1000, 1),
        ParamOverrides::default(),
    );
    let frames = held(&encode_all(&mut enc, &inputs));
    let mut last_coded = 0;
    for (i, &h) in frames.iter().enumerate() {
        if h {
            assert!(
                i - last_coded <= BOUND,
                "{codec:?}: input {i} held {} from the shown",
                i - last_coded
            );
        } else {
            last_coded = i;
        }
    }
    assert!(frames.iter().any(|&h| h), "{codec:?}: no fade step held");
}

#[test]
fn h264_a_slow_fade_is_released() {
    check_slow_fade::<nc_h264::H264Backend>(Codec::H264);
}

#[test]
fn av1_a_slow_fade_is_released() {
    check_slow_fade::<nc_av1::Av1Backend>(Codec::Av1);
}

/// At fixed QP an input with near repeats codes byte for byte as the input
/// without them (the first repeat, coded, kept in both): a held near
/// repeat changes no state but time.
fn check_invisible<B: CodecBackend>(codec: Codec) {
    let (with, repeats) = pattern(|_| 2, with_noise);
    let first = repeats.iter().position(|&r| r).unwrap();
    let without: Vec<Picture> = with
        .iter()
        .zip(&repeats)
        .enumerate()
        .filter(|&(i, (_, &r))| !r || i == first)
        .map(|(_, (p, _))| p.clone())
        .collect();
    let units = |inputs: &[Picture]| {
        let mut enc = encoder::<B>(codec, usual(codec), (1000, 1), ParamOverrides::default());
        let frames = encode_all(&mut enc, inputs);
        frames
            .into_iter()
            .filter(|f| !f.metadata.held)
            .map(|f| (f.data, f.metadata.quantizer))
            .collect::<Vec<_>>()
    };
    assert!(units(&with) == units(&without), "{codec:?}: streams differ");
}

#[test]
fn h264_near_repeats_code_as_their_absence() {
    check_invisible::<nc_h264::H264Backend>(Codec::H264);
}

#[test]
fn hevc_near_repeats_code_as_their_absence() {
    check_invisible::<nc_hevc::HevcBackend>(Codec::Hevc);
}

#[test]
fn vvc_near_repeats_code_as_their_absence() {
    check_invisible::<nc_vvc::VvcBackend>(Codec::Vvc);
}

#[test]
fn av1_near_repeats_code_as_their_absence() {
    check_invisible::<nc_av1::Av1Backend>(Codec::Av1);
}

#[test]
fn vp9_near_repeats_code_as_their_absence() {
    check_invisible::<nc_vp9::Vp9Backend>(Codec::Vp9);
}

#[test]
fn av2_near_repeats_code_as_their_absence() {
    check_invisible::<nc_av2::Av2Backend>(Codec::Av2);
}

/// Near repeats in a 2:1 pattern are held across key frames (keys every 6
/// coded frames, so holds fall before and after keys) and under two
/// temporal layers (held inputs take no layer place: the coded frames keep
/// the layer pattern), with nothing sent or as repeat frames.
fn check_structure<B: CodecBackend>(codec: Codec) {
    const KEY_PERIOD: u32 = 6;
    let (inputs, repeats) = pattern(|_| 2, with_noise);
    let first = repeats.iter().position(|&r| r).unwrap();
    for layers in [1, 2] {
        let mut params = ParamOverrides::default();
        params.set("layers.count", f32::from(layers));
        params.set("layers.adaptive", 0.0);
        let mut enc = encoder::<B>(codec, usual(codec), (KEY_PERIOD, layers), params);
        let frames = encode_all(&mut enc, &inputs);
        let flags = held(&frames);
        let keys = frames
            .iter()
            .filter(|f| !f.metadata.held && f.metadata.frame_type == FrameType::Key)
            .count();
        assert!(keys >= 3, "{codec:?} layers {layers}: {keys} keys");
        // A frame predicted from an older one (a layered structure's) is
        // compared exactly or not at all, so under layers only some near
        // repeats are held; flat, all.
        let held_count = flags.iter().filter(|&&h| h).count();
        let recurring = repeats.iter().filter(|&&r| r).count() - 1;
        if layers == 1 {
            let expected: Vec<bool> = repeats
                .iter()
                .enumerate()
                .map(|(i, &r)| r && i != first)
                .collect();
            assert_eq!(flags, expected, "{codec:?} flat");
        } else {
            assert!(
                held_count <= recurring,
                "{codec:?} layers: {held_count} held"
            );
        }
        // Nothing but a repeat is held.
        for (i, &h) in flags.iter().enumerate() {
            assert!(
                !h || repeats[i],
                "{codec:?} layers {layers}: input {i} held"
            );
        }
    }
}

#[test]
fn h264_holds_across_keys_and_layers() {
    check_structure::<nc_h264::H264Backend>(Codec::H264);
}

#[test]
fn hevc_holds_across_keys_and_layers() {
    check_structure::<nc_hevc::HevcBackend>(Codec::Hevc);
}

#[test]
fn av1_holds_across_keys_and_layers() {
    check_structure::<nc_av1::Av1Backend>(Codec::Av1);
}

/// Under a fixed temporal ladder a repeat frame keeps its place in the
/// reference pattern, so the T0 frames after it keep the cadence's base
/// boost (review 2026-12-05, round 6: after one T2 repeat at input 5 of
/// L1T3, cadence period 4, every later T0 was planned one QP coarser than
/// the level instead of finer, until the next key).
#[test]
fn a_repeat_keeps_the_base_boost_of_later_t0_frames() {
    // Input 2 repeats input 1 (it counts for recurrence), input 5 repeats
    // input 4 and is held as a T2 repeat frame.
    let inputs: Vec<Picture> = (0..24)
        .map(|i| source(if i == 2 || i == 5 { i - 1 } else { i }))
        .collect();
    let mut params = ParamOverrides::default();
    for (name, value) in [
        ("hold.code_skip", 1.),
        ("layers.count", 3.),
        ("layers.adaptive", 0.),
        ("rate.cadence_period", 4.),
        ("rate.cadence_startup_period", 0.),
        ("rate.cadence_static_scaling", 0.),
        ("rate.prekey_quiet", 0.),
    ] {
        params.set(name, value);
    }
    let codec = Codec::H264;
    let mut enc = encoder::<nc_h264::H264Backend>(codec, usual(codec), (1000, 3), params);
    enc.set_rate_control(RateControlConfig::new(200_000))
        .unwrap();
    let mut checked = 0;
    for (i, input) in inputs.iter().enumerate() {
        let frame = enc.encode(input);
        let level = planned(&enc, "level_q");
        assert_eq!(frame.metadata.repeat, i == 5, "input {i}: repeat frame");
        if i > 5 && frame.metadata.temporal_layer == 0 {
            assert!(
                f64::from(frame.metadata.quantizer) < level,
                "input {i}: T0 at QP {} against level {level}: no base boost",
                frame.metadata.quantizer,
            );
            checked += 1;
        }
    }
    assert!(checked >= 4, "{checked} T0 frames after the repeat");
}

/// A textured picture moved `shift` samples left, its luma raised by
/// `lift`, with a 4-sample U bar at column `bar` (a moving scene).
fn moving(shift: usize, lift: u8, bar: usize) -> Picture {
    let mut picture = Picture::new(WIDTH, HEIGHT, 0).unwrap();
    for plane in PlaneIndex::ALL {
        let mut view = picture.plane_mut(plane).view_mut();
        for y in 0..view.height() {
            for (x, v) in view.row_mut(y).iter_mut().enumerate() {
                let moved = x + shift;
                *v = match plane {
                    PlaneIndex::Y => {
                        (90. + 50. * (moved as f64 * 0.3 + y as f64 * 0.2).sin()
                            + (hash(moved, y, 1) % 23) as f64) as u8
                            + lift
                    }
                    PlaneIndex::U if (bar..bar + 4).contains(&x) => 200,
                    _ => 128,
                };
            }
        }
    }
    picture
}

/// A rate-controlled flat H.264 encoder with the QP cadence at period 4 and
/// full strength, frames held as repeat frames, keys every `intra_period`.
fn cadence_encoder(intra_period: u32, kbps: u64) -> Encoder<nc_h264::H264Backend> {
    let mut params = ParamOverrides::default();
    for (name, value) in [
        ("hold.code_skip", 1.),
        ("layers.count", 1.),
        ("layers.adaptive", 0.),
        ("rate.cadence_period", 4.),
        ("rate.cadence_startup_period", 0.),
        ("rate.cadence_static_scaling", 0.),
        ("rate.prekey_quiet", 0.),
    ] {
        params.set(name, value);
    }
    let codec = Codec::H264;
    let mut enc = encoder::<nc_h264::H264Backend>(codec, usual(codec), (intra_period, 1), params);
    enc.set_rate_control(RateControlConfig::new(kbps * 1000))
        .unwrap();
    enc
}

/// Each input's planned cadence offset (negative: a base boost).
fn cadence_offsets<B: CodecBackend>(enc: &mut Encoder<B>, inputs: &[Picture]) -> Vec<f64> {
    inputs
        .iter()
        .map(|input| {
            enc.encode(input);
            planned(enc, "cadence_offset")
        })
        .collect()
}

/// The rate controller's planned `name` (`level_q`, `cadence_offset`) of the
/// last picture, from the default controller's state
/// (`Encoder::rate_controller_state`).
fn planned<B: CodecBackend>(enc: &Encoder<B>, name: &str) -> f64 {
    enc.rate_controller_state()
        .into_iter()
        .find_map(|(state, value)| (state == name).then_some(value))
        .expect("the default controller reports its plan")
}

/// A real change that passes frame hold's luma screen on every frame (a
/// gradual brightness change with a moving chroma bar) still gets its base
/// boosts: a near repeat inside motion passes a base place on at most once
/// (review 2026-12-05, round 9: 74 coded frames without a boost, 18 with
/// hold off).
#[test]
fn a_gradual_change_keeps_its_base_boosts() {
    let inputs: Vec<Picture> = (0..100)
        .map(|i| {
            let lift = (2 * (i % 40).min(40 - i % 40)) as u8;
            moving(0, lift, (8 + i) % (WIDTH / 2 - 4))
        })
        .collect();
    let offsets = cadence_offsets(&mut cadence_encoder(1000, 25), &inputs);
    let boosts = offsets[26..].iter().filter(|&&o| o < 0.).count();
    assert!(
        boosts >= 10,
        "{boosts} base boosts in frames 26-99: {offsets:?}"
    );
}

/// A duplicate input on a periodic key does not shift the new GOP's
/// cadence: the key restarts it, and its first base place (4 frames on)
/// keeps the boost (review 2026-12-05, round 9: the next frame took it).
#[test]
fn a_duplicate_on_a_periodic_key_keeps_the_cadence() {
    let inputs: Vec<Picture> = (0..32)
        .map(|i| moving(3 * if i == 16 { 15 } else { i }, 0, 8))
        .collect();
    let offsets = cadence_offsets(&mut cadence_encoder(16, 120), &inputs);
    assert!(
        offsets[20] < 0.,
        "frame 20, the first base place: {offsets:?}"
    );
    assert!(offsets[21] >= 0., "frame 21: {offsets:?}");
}

/// A repeat frame on a leaf place takes its place: the cadence's base places
/// stay where it put them (`ho_vcd2_fac675`, AV1 Faster, 2026-12-06: one repeat
/// on a leaf place shifted every later base by a frame, off the frames the
/// source refreshes, PSNR-YUV +17.6 % at one rate). On a base place it
/// passes the place on to the next frame.
#[test]
fn a_repeat_off_a_base_place_keeps_the_cadence() {
    // Inputs 2 and 5 repeat their predecessors (2 counts for recurrence; 5,
    // a leaf place at period 4, is held as a repeat frame).
    let leaf: Vec<Picture> = (0..16)
        .map(|i| moving(3 * if i == 2 || i == 5 { i - 1 } else { i }, 0, 8))
        .collect();
    let offsets = cadence_offsets(&mut cadence_encoder(1000, 120), &leaf);
    for base in [8, 12] {
        assert!(offsets[base] < 0., "base place {base}: {offsets:?}");
    }
    // Inputs 2 and 4 repeat: 4, a base place, passes it on to input 5.
    let on_base: Vec<Picture> = (0..16)
        .map(|i| moving(3 * if i == 2 || i == 4 { i - 1 } else { i }, 0, 8))
        .collect();
    let offsets = cadence_offsets(&mut cadence_encoder(1000, 120), &on_base);
    assert!(offsets[5] < 0. && offsets[9] < 0., "{offsets:?}");
}
