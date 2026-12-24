//! Rectangular CUs (`vvc.mtt`) through the shared engine at VVC's own
//! defaults: every engine path a leaf reaches (the early skip test,
//! `decision.early_skip`, among them) takes a rectangle, and the stream
//! decodes to the encoder's reconstruction.
//!
//! A unit test so the pre-land checks (`tools/dev/land.sh`: the touched
//! crates' library tests, debug assertions on) run it: 2026-12-04, VVC's
//! `decision.early_skip` default (db4e7fe14) sent rectangles into the
//! early test's square-only sizing, and only the integration round trips
//! (`tests/roundtrip.rs`), which landing does not run, found it.
use crate::sub_layer_tests::{take_outputs, yuv};
use crate::{Decoder, VvcBackend};
use nc_common::decode::annex_b_units;
use nc_common::{Picture, PlaneIndex, RawFrame};
use nc_encoder::{
    Codec, Encoder, EncoderConfig, FrameRate, ParamOverrides, StreamSignal, TemporalPattern,
};

/// A partial CTU on each edge (the CTU is 32).
const WIDTH: usize = 66;
const HEIGHT: usize = 34;
const FRAMES: usize = 4;
/// Inputs of a stream with a frame of delay: several pairs.
const DELAYED_FRAMES: usize = 13;

/// Texture whose upper half of each 32-row band shears right by 3 samples
/// a frame and lower half stands still: horizontal motion boundaries that
/// binary and ternary splits follow, beside still areas the skip test
/// takes.
pub(crate) fn shearing(frame: usize) -> Picture {
    let mut picture = Picture::new(WIDTH, HEIGHT, 0).unwrap();
    for plane in PlaneIndex::ALL {
        let mut view = picture.plane_mut(plane).view_mut();
        for y in 0..view.height() {
            let shift = if y % 32 < 16 { frame * 3 } else { 0 };
            for (x, v) in view.row_mut(y).iter_mut().enumerate() {
                let u = x + shift;
                *v = ((u * 23 + y * 17 + plane as usize * 47) ^ (u * y / 7)) as u8;
            }
        }
    }
    picture
}

fn same(a: &Picture, b: &Picture) -> bool {
    PlaneIndex::ALL.iter().all(|&p| {
        let (a, b) = (a.plane(p).view(), b.plane(p).view());
        (0..a.height()).all(|y| a.row(y) == b.row(y))
    })
}

/// A stream with `vvc.mtt` at `mtt`, searched for shapes by coded cost, and `params` over it.
pub(crate) fn config(mtt: f32, params: &[(&str, f32)]) -> EncoderConfig {
    let mut overrides = ParamOverrides::default();
    overrides.set("vvc.mtt", mtt);
    overrides.set("planner.inter_min_log2", 3.);
    overrides.set("planner.rd_split", 1.);
    for &(name, value) in params {
        overrides.set(name, value);
    }
    EncoderConfig {
        codec: Codec::Vvc,
        width: WIDTH,
        height: HEIGHT,
        frame_rate: FrameRate { num: 30, den: 1 },
        quantizer: 32,
        intra_period: 8,
        temporal_layers: 1,
        block_log2: 5,
        key_qp_offset: None,
        signal: StreamSignal::default(),
        params: overrides,
    }
}

/// `vvc.mtt`: binary splits, then binary and ternary.
const MTT_MODES: [f32; 2] = [1., 2.];

#[test]
fn rectangular_cus_code_through_every_engine_path() {
    for mtt in MTT_MODES {
        let mut encoder = Encoder::<VvcBackend>::new(config(mtt, &[])).unwrap();
        let mut decoder = Decoder::new();
        for frame in 0..FRAMES {
            let packet = encoder.encode(&shearing(frame));
            let decoded = decoder.decode(&packet.data).unwrap();
            assert!(
                same(&decoded, encoder.reconstruction()),
                "mtt {mtt} frame {frame}"
            );
        }
    }
}

/// A rectangle between two anchors may merge a pair of vectors, whose averaged
/// samples the engine hands over (`cache_pair_luma`): width by height of them.
#[test]
fn rectangular_cus_average_both_sides() {
    for (mtt, pattern) in MTT_MODES
        .into_iter()
        .flat_map(|mtt| [TemporalPattern::Pairs, TemporalPattern::LayeredPairs].map(|p| (mtt, p)))
    {
        let params = [
            ("structure.delay_frames", 1.),
            ("structure.pattern", f32::from(pattern.code())),
        ];
        let mut encoder = Encoder::<VvcBackend>::new_delayed(config(mtt, &params)).unwrap();
        let mut coded = Vec::new();
        for input in 0..DELAYED_FRAMES {
            let picture = shearing(input);
            let first = encoder.encode_delayed(&RawFrame::from_picture(&picture), None);
            coded.extend(
                first
                    .unwrap()
                    .map(|f| (f, encoder.reconstruction().clone())),
            );
            let waited = encoder.encode_waiting();
            coded.extend(waited.map(|f| (f, encoder.reconstruction().clone())));
        }
        let last = encoder.finish_delayed();
        coded.extend(last.map(|f| (f, encoder.reconstruction().clone())));

        let mut decoder = Decoder::new();
        let mut shown = Vec::new();
        for (frame, _) in &coded {
            for unit in annex_b_units(&frame.data).unwrap() {
                let picture = decoder.push_nal(unit).unwrap();
                shown.extend(picture.map(|picture| yuv(&picture)));
                take_outputs(&mut decoder, &mut shown);
            }
        }
        decoder.flush().unwrap();
        take_outputs(&mut decoder, &mut shown);
        coded.sort_by_key(|(frame, _)| frame.metadata.input);
        assert_eq!(shown.len(), DELAYED_FRAMES, "mtt {mtt} {pattern:?}");
        for (decoded, (frame, recon)) in shown.iter().zip(&coded) {
            let input = frame.metadata.input;
            assert!(
                *decoded == yuv(recon),
                "mtt {mtt} {pattern:?} input {input}"
            );
        }
    }
}
