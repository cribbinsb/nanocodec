//! The recode contract in every codec: coding every frame twice
//! (`debug.recode_identity`: a throw-away first coding at the other end of
//! the quantizer range, then the real one) leaves the stream and the
//! reconstruction unchanged. A frame re-coded for a buffer overflow
//! (`rate.recode_overflow`) goes through the same path, so any state the
//! discarded coding leaks changes real streams. (2026-11-20: the reuse
//! term kept the discarded coding's blocks; H.264 and AV1, whose backends
//! report copied blocks, changed from frame 58 / 21 of a 720p crowd clip at
//! fixed QP.) A coding stopped part-way (`debug.stop_identity`: halfway)
//! skips the rest of
//! the frame, its filters and `end_frame`; the next coding must not see it.
//! A re-code that replays the previous coding's decisions
//! (`debug.replay_identity`: at the same plan, as an overflow
//! re-code does at a coarser one) must code them exactly as the coding it replays.
//! Each holds with the early static test on (`decision.early_skip`,
//! on a still scene): a superblock it skipped before the partition plan is
//! decided again by a replay, by the same test. A re-code also changes
//! nothing under the final decision stage (`decision.final_stage`) with
//! 64x64 blocks on content the references do not hold: its intra screen of
//! a block of several transform blocks must not read the reconstruction
//! inside the block, which still holds the discarded coding (2026-12-11:
//! HEVC Slower and HEVC/VP9 with the stage on changed at a re-code; this
//! case caught VP9's, HEVC's showed on a 720p clip only; VVC has the same
//! screen, reached with `vvc.tx64` off). Each also holds across a scene cut
//! and with the RD partition search on (`planner.rd_split`), where intra
//! leaves are priced as whole CUs against inter (`decision.cu_price_*`): a
//! replay codes such a leaf inside a trial too, or HEVC's intra search is
//! another (2026-12-24: HEVC medium and slow changed at a replayed re-code;
//! VVC with `vvc.trial_full_intra`). An early merge
//! (`hevc.early_merge_lambdas`, HEVC faster) is found by the mode decision,
//! so a replay, which decides nothing, must be handed it.
#![allow(
    clippy::disallowed_methods,
    reason = "synthetic test inputs and checks: never an encoder decision"
)]
use nc_common::{Picture, PlaneIndex};
use nc_encoder::{
    Codec, CodecBackend, Encoder, EncoderConfig, FrameRate, ParamOverrides, RateControlConfig,
    StreamSignal,
};

const WIDTH: usize = 128;
const HEIGHT: usize = 64;
const FRAMES: usize = 24;
/// The CBR case's target: low enough that the static half is refined by
/// the reuse term while the moving half takes the bits.
const TARGET_BPS: u64 = 40_000;

/// Frames from here on of a [`Scene::Cut`] stream show another picture.
const CUT_FRAME: usize = FRAMES / 2;

/// The scene a test stream shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scene {
    /// [`frame`] moving.
    Moving,
    /// [`frame`] with a still camera (the early static test's case).
    Still,
    /// [`frame`] moving, then from [`CUT_FRAME`] on a right half the
    /// references do not hold, so intra blocks compete.
    Cut,
}

/// Frame `index` of `scene`.
fn scene_frame(scene: Scene, index: usize) -> Picture {
    if scene != Scene::Cut || index < CUT_FRAME {
        return frame(index, scene == Scene::Still);
    }
    let mut picture = frame(index, false);
    let mut view = picture.plane_mut(PlaneIndex::Y).view_mut();
    // A new ramp with a fine texture each frame on the right: no reference
    // holds it and intra competes with inter.
    let (slope_x, slope_y) = (
        (index % 5) as f64 * 0.6 - 1.2,
        (index % 3) as f64 * 0.8 - 0.8,
    );
    for y in 0..view.height() {
        for (x, v) in view.row_mut(y).iter_mut().enumerate().skip(WIDTH / 2) {
            let ramp = (128. + slope_x * (x - WIDTH / 2) as f64 + slope_y * y as f64) as u8;
            *v = ramp ^ (((x * 7 + y * 13 + index * 29) % 11) as u8 * 3);
        }
    }
    picture
}

/// Frame `index`: a fixed texture with a little temporal noise on the
/// left (copied, refined and re-measured by the reuse term), a texture
/// moving 3 samples per frame on the right; `still`: the right texture
/// does not move (a still camera, which the early static test needs).
fn frame(index: usize, still: bool) -> Picture {
    let mut picture = Picture::new(WIDTH, HEIGHT, 0).unwrap();
    for plane in PlaneIndex::ALL {
        let mut view = picture.plane_mut(plane).view_mut();
        for y in 0..view.height() {
            for (x, v) in view.row_mut(y).iter_mut().enumerate() {
                let noise = ((x * 31 + y * 17 + index * 101) % 7) as f64 / 3.;
                *v = if plane != PlaneIndex::Y {
                    128
                } else if x < WIDTH / 2 {
                    let (xf, yf) = (x as f64, y as f64);
                    (120. + 40. * (xf * 0.7 + yf * 0.3).sin() + 30. * (yf * 1.1).sin() + noise)
                        as u8
                } else {
                    let moved = if still { x } else { x + 3 * index };
                    (128. + 50. * (moved as f64 * 0.5).sin() + ((moved * 53 + y * 17) % 29) as f64)
                        as u8
                };
            }
        }
    }
    picture
}

/// How a test stream is coded.
#[derive(Debug, Clone, Copy)]
enum Mode {
    /// A fixed mid-range quantizer: the throw-away coding is the coarsest.
    Fixed,
    /// The coarsest quantizer: the throw-away coding is the finest, as the
    /// discarded coding of an overflow re-code is finer than the kept one.
    Coarsest,
    /// Rate control (the default controller).
    Cbr,
}

/// The ways of coding every frame twice that must change nothing.
const IDENTITY_MODES: [&str; 3] = [
    "debug.recode_identity",
    "debug.stop_identity",
    "debug.replay_identity",
];

/// The early skip test's threshold (dead zones) in the cases that run it:
/// wide enough to take the noisy static half.
const EARLY_SCALE: f32 = 2.;

/// How a test stream is set up beyond its [`Mode`].
#[derive(Debug, Clone, Copy)]
struct Setup {
    scene: Scene,
    /// The largest block, log2; `None` for the test's own per codec.
    block_log2: Option<u8>,
    /// Parameters set on top of the Default preset's.
    params: &'static [(&'static str, f32)],
}

/// The early static test's setup: on, on a still scene.
const EARLY: Setup = Setup {
    scene: Scene::Still,
    block_log2: None,
    params: &[("decision.early_skip", EARLY_SCALE)],
};
/// The plain setup.
const PLAIN: Setup = Setup {
    scene: Scene::Moving,
    block_log2: None,
    params: &[],
};
/// Intra leaves competing across a scene cut.
const CUT: Setup = Setup {
    scene: Scene::Cut,
    block_log2: None,
    params: &[],
};
/// HEVC's early merge on (its faster preset), at a limit that takes blocks
/// of the moving scene whose residual would be coded in every [`Mode`].
const HEVC_EARLY_MERGE: Setup = Setup {
    scene: Scene::Moving,
    block_log2: None,
    params: &[("hevc.early_merge_lambdas", 1.)],
};
/// The RD partition search on, with 64x64 blocks across a scene cut.
const RD_SPLIT: Setup = Setup {
    scene: Scene::Cut,
    block_log2: Some(6),
    params: &[("planner.rd_split", 1.)],
};
/// [`RD_SPLIT`] in VVC with the key pictures' intra search inside pricing
/// trials, as HEVC's default has it (off in every VVC preset), and the
/// coarse one outside them however much of the picture is intra: else the
/// scene cut's pictures are intra-dense, search in full everywhere, and a
/// replay outside a trial shows nothing.
const VVC_FULL_INTRA_TRIALS: Setup = Setup {
    params: &[
        ("planner.rd_split", 1.),
        ("decision.cu_price_intra_lambdas", 1.),
        ("vvc.trial_full_intra", 1.),
        ("vvc.coarse_intra_dense_share", 1.),
    ],
    ..RD_SPLIT
};
/// The final decision stage on, with 64x64 blocks across a scene cut.
const FINAL_STAGE: Setup = Setup {
    scene: Scene::Cut,
    block_log2: Some(6),
    params: &[("decision.final_stage", 1.)],
};
/// [`FINAL_STAGE`] in VVC with 32-sample transforms (`vvc.tx64` off), so
/// a 64x64 CU is screened in several units (the shipped VVC rungs code it
/// as one 64-sample unit).
const VVC_FINAL_STAGE: Setup = Setup {
    params: &[("decision.final_stage", 1.), ("vvc.tx64", 0.)],
    ..FINAL_STAGE
};

/// The stream and reconstructions of `codec`'s Default coded in `mode`
/// under `setup`, every frame once or, under an `identity` mode, twice.
fn coded<B: CodecBackend>(
    codec: Codec,
    (mode, setup): (Mode, Setup),
    identity: Option<&str>,
) -> (Vec<u8>, Vec<Picture>) {
    let quantizer = match (mode, codec) {
        (Mode::Coarsest, Codec::Av1 | Codec::Vp9 | Codec::Av2) => 255,
        (Mode::Coarsest, Codec::Vvc) => 63,
        (Mode::Coarsest, _) => 51,
        (_, Codec::Av1 | Codec::Vp9 | Codec::Av2) => 140,
        _ => 32,
    };
    let block_log2 = setup.block_log2.unwrap_or(match codec {
        Codec::Av2 => 3,
        Codec::Vvc => 5,
        _ => 4,
    });
    let mut params = ParamOverrides::default();
    if let Some(name) = identity {
        params.set(name, 1.);
    }
    for &(name, value) in setup.params {
        params.set(name, value);
    }
    let mut encoder = Encoder::<B>::new(EncoderConfig {
        codec,
        width: WIDTH,
        height: HEIGHT,
        frame_rate: FrameRate { num: 15, den: 1 },
        quantizer,
        intra_period: 1000,
        block_log2,
        key_qp_offset: None,
        temporal_layers: 1,
        signal: StreamSignal::default(),
        params,
    })
    .unwrap();
    if matches!(mode, Mode::Cbr) {
        encoder
            .set_rate_control(RateControlConfig::new(TARGET_BPS))
            .unwrap();
    }
    let mut stream = Vec::new();
    let mut recons = Vec::new();
    for index in 0..FRAMES {
        stream.extend(encoder.encode(&scene_frame(setup.scene, index)).data);
        recons.push(encoder.reconstruction().clone());
    }
    (stream, recons)
}

/// Whether two reconstructions are equal in every visible sample.
fn same(a: &Picture, b: &Picture) -> bool {
    PlaneIndex::ALL.into_iter().all(|plane| {
        let (a, b) = (a.plane(plane).view(), b.plane(plane).view());
        (0..a.height()).all(|y| a.row(y) == b.row(y))
    })
}

fn check<B: CodecBackend>(codec: Codec) {
    check_setups::<B>(codec, &[PLAIN, EARLY, CUT], &IDENTITY_MODES);
}

/// Every [`Mode`] of each of `setups`, coded once and under each of
/// `identities`, gives the same stream and reconstructions.
fn check_setups<B: CodecBackend>(codec: Codec, setups: &[Setup], identities: &[&str]) {
    let modes = [Mode::Fixed, Mode::Coarsest, Mode::Cbr];
    for (mode, setup, &identity) in modes.into_iter().flat_map(|mode| {
        setups.iter().flat_map(move |&setup| {
            identities
                .iter()
                .map(move |identity| (mode, setup, identity))
        })
    }) {
        let (once, once_recons) = coded::<B>(codec, (mode, setup), None);
        let (twice, twice_recons) = coded::<B>(codec, (mode, setup), Some(identity));
        let first_difference = once_recons
            .iter()
            .zip(&twice_recons)
            .position(|(a, b)| !same(a, b));
        assert_eq!(
            first_difference, None,
            "{codec:?} {mode:?} {setup:?} {identity}: reconstruction differs from frame"
        );
        assert!(
            once == twice,
            "{codec:?} {mode:?} {setup:?} {identity}: streams differ"
        );
    }
}

#[test]
fn recoding_changes_nothing_in_h264() {
    check::<nc_h264::H264Backend>(Codec::H264);
}

#[test]
fn recoding_changes_nothing_in_hevc() {
    check::<nc_hevc::HevcBackend>(Codec::Hevc);
}

#[test]
fn recoding_changes_nothing_in_vvc() {
    check::<nc_vvc::VvcBackend>(Codec::Vvc);
}

#[test]
fn recoding_changes_nothing_in_av1() {
    check::<nc_av1::Av1Backend>(Codec::Av1);
}

#[test]
fn recoding_changes_nothing_in_vp9() {
    check::<nc_vp9::Vp9Backend>(Codec::Vp9);
}

#[test]
fn recoding_changes_nothing_in_av2() {
    check::<nc_av2::Av2Backend>(Codec::Av2);
}

#[test]
fn recoding_with_early_merges_changes_nothing_in_hevc() {
    check_setups::<nc_hevc::HevcBackend>(Codec::Hevc, &[HEVC_EARLY_MERGE], &IDENTITY_MODES);
}

#[test]
fn recoding_under_the_final_stage_changes_nothing_in_hevc() {
    check_setups::<nc_hevc::HevcBackend>(Codec::Hevc, &[FINAL_STAGE], &IDENTITY_MODES);
}

#[test]
fn recoding_under_the_final_stage_changes_nothing_in_vp9() {
    check_setups::<nc_vp9::Vp9Backend>(Codec::Vp9, &[FINAL_STAGE], &IDENTITY_MODES);
}

#[test]
fn recoding_under_the_final_stage_changes_nothing_in_vvc() {
    check_setups::<nc_vvc::VvcBackend>(Codec::Vvc, &[VVC_FINAL_STAGE], &IDENTITY_MODES);
}

#[test]
fn recoding_under_the_partition_search_changes_nothing_in_hevc() {
    check_setups::<nc_hevc::HevcBackend>(Codec::Hevc, &[RD_SPLIT], &IDENTITY_MODES);
}

#[test]
fn recoding_under_the_partition_search_changes_nothing_in_vvc() {
    check_setups::<nc_vvc::VvcBackend>(
        Codec::Vvc,
        &[RD_SPLIT, VVC_FULL_INTRA_TRIALS],
        &IDENTITY_MODES,
    );
}

#[test]
fn recoding_under_the_partition_search_changes_nothing_in_av1() {
    check_setups::<nc_av1::Av1Backend>(Codec::Av1, &[RD_SPLIT], &IDENTITY_MODES);
}

#[test]
fn recoding_under_the_partition_search_changes_nothing_in_vp9() {
    check_setups::<nc_vp9::Vp9Backend>(Codec::Vp9, &[RD_SPLIT], &IDENTITY_MODES);
}

#[test]
fn recoding_under_the_partition_search_changes_nothing_in_av2() {
    check_setups::<nc_av2::Av2Backend>(Codec::Av2, &[RD_SPLIT], &IDENTITY_MODES);
}
