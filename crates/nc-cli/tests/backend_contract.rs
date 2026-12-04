//! The `CodecBackend` contract on every backend (owner, 2026-12-04: "no more
//! missing hooks"; docs/analysis/codec-hook-inventory-2026-12-04.md).
//!
//! - A setting that needs a tool family the backend does not provide
//!   ([`nc_encoder::Support::Unsupported`]) is refused when the encoder is
//!   built, with the codec, the family, the setting and the reason, so no
//!   family hook's backstop (`unreachable_hook`) can be reached through it;
//!   a provided family's setting is accepted.
//! - Coding with the second reference and the syntax stress test (random
//!   decisions: shapes, compound and pair choices wherever the codec has
//!   them) reaches no backstop: the engine's gates follow the capability
//!   constants.
//! - A backend that takes λ headroom (`SUPPORTS_LAMBDA_HEADROOM`) codes an
//!   inter frame planned past its largest quantizer in fewer bytes than at
//!   that quantizer: the planned step reaches its decisions and levels.
//!   Every backend takes it.
//! - A backend whose planner can split a superblock prices its cheapest
//!   inter leaf for the planner (`planner_leaf_bits` above 0).
use nc_common::{Picture, PlaneIndex, Source};
use nc_encoder::{
    Block, BlockDecision, Codec, CodecBackend, ConfigError, Encoder, EncoderConfig, FramePlan,
    FrameRate, FrameType, Mv, ParamOverrides, PredictionMode, StreamSignal, Support,
};

const SIDE: usize = 64;
const FRAMES: usize = 6;
/// A non-zero seed for the syntax stress test.
const RANDOM_SEED: f32 = 7.;

/// A textured picture moving `index` samples right.
fn frame(index: usize) -> Picture {
    let mut picture = Picture::new(SIDE, SIDE, 0).unwrap();
    for plane in PlaneIndex::ALL {
        let mut view = picture.plane_mut(plane).view_mut();
        for y in 0..view.height() {
            for (x, v) in view.row_mut(y).iter_mut().enumerate() {
                let x = x + index;
                *v = if plane == PlaneIndex::Y {
                    (40 + (x * 5 + y * 3) % 150) as u8
                } else {
                    (100 + (x + 2 * y) % 50) as u8
                };
            }
        }
    }
    picture
}

fn config(codec: Codec, params: ParamOverrides) -> EncoderConfig {
    EncoderConfig {
        codec,
        width: SIDE,
        height: SIDE,
        frame_rate: FrameRate { num: 30, den: 1 },
        quantizer: match codec {
            Codec::Av1 | Codec::Vp9 | Codec::Av2 => 120,
            _ => 30,
        },
        intra_period: 60,
        temporal_layers: 1,
        block_log2: match codec {
            Codec::Av2 => 3,
            Codec::Vvc => 5,
            _ => 4,
        },
        key_qp_offset: None,
        signal: StreamSignal::default(),
        params,
    }
}

fn refuses_what_it_lacks<B: CodecBackend>(codec: Codec) {
    for need in nc_encoder::capability_needs::<B>() {
        let mut params = ParamOverrides::default();
        params.set(need.setting, need.on_from);
        let built = Encoder::<B>::new(config(codec, params));
        match need.support {
            Support::Provided => assert!(built.is_ok(), "{codec:?} {}", need.setting),
            Support::Unsupported(reason) => assert!(
                matches!(
                    built,
                    Err(ConfigError::UnsupportedHook { codec: c, capability, setting, reason: r })
                        if c == codec && capability == need.capability
                            && setting == need.setting && r == reason
                ),
                "{codec:?} {} must be refused",
                need.setting
            ),
        }
    }
}

fn codes_without_reaching_a_backstop<B: CodecBackend>(codec: Codec) {
    let mut params = ParamOverrides::default();
    params.set("refs.second", 1.);
    params.set("debug.random_decisions", RANDOM_SEED);
    let mut encoder = Encoder::<B>::new(config(codec, params)).unwrap();
    for index in 0..FRAMES {
        let unit = encoder.encode(&frame(index)).data;
        assert_ne!(unit.len(), 0, "{codec:?} frame {index}");
    }
}

/// The largest native quantizer (`encoder/construct.rs` `max_quantizer`).
fn max_quantizer(codec: Codec) -> u32 {
    match codec {
        Codec::Av1 | Codec::Vp9 | Codec::Av2 => 255,
        Codec::Vvc => 63,
        _ => 51,
    }
}

/// The ramps' amplitude about mid-grey.
const RAMP_AMPLITUDE: u8 = 100;
/// The fine texture's step: the ramps' amplitude over this, per unit.
const FINE_SHARE: i32 = 3;

/// Planned three octaves of step past the largest quantizer: λ x 2^6.
const HEADROOM_LAMBDA_SCALE: f32 = 64.;

/// A `side`-square picture of horizontal and vertical ramps of `amplitude`
/// about mid-grey with a fine texture on top: a residual whose transform
/// levels range from large to small at any codec's largest quantizer, so
/// the planned step drops some of them.
fn ramps(side: usize, amplitude: u8) -> Picture {
    let mut picture = Picture::new(side, side, 64).unwrap();
    let span = 2 * i32::from(amplitude);
    let ramp = |at: usize| (at as i32 * span) / side as i32 - i32::from(amplitude);
    for plane in PlaneIndex::ALL {
        let mut view = picture.plane_mut(plane).view_mut();
        let (width, height) = (view.width(), view.height());
        for y in 0..height {
            for (x, v) in view.row_mut(y).iter_mut().enumerate().take(width) {
                let scale = side / width;
                let fine = ((x * 7 + y * 13 + (x * y) % 11) % 5) as i32 - 2;
                let value = 128
                    + i32::midpoint(ramp(x * scale), ramp(y * scale))
                    + fine * i32::from(amplitude) / FINE_SHARE;
                *v = value.clamp(0, 255) as u8;
            }
        }
    }
    picture
}

/// Code `source`, one superblock, as one `mode` leaf at the largest
/// quantizer, planned at `lambda_scale`, into `recon`; returns the frame's
/// bytes.
fn code_frame<B: CodecBackend>(
    backend: &mut B,
    (index, codec, lambda_scale): (u64, Codec, f32),
    mode: PredictionMode,
    (source, reference): (&Picture, Option<&Picture>),
    recon: &mut Picture,
) -> usize {
    backend.begin_frame(&FramePlan {
        index,
        frame_type: if reference.is_some() {
            FrameType::Inter
        } else {
            FrameType::Key
        },
        quantizer: max_quantizer(codec),
        references: nc_encoder::FrameReferences::FLAT,
        lambda_scale,
        block_qp: false,
    });
    let log2 = backend.superblock_log2();
    let block = Block::square(0, 0, log2);
    backend.begin_superblock(0, 0);
    if log2 > backend.min_block_log2() {
        backend.write_partition(&block, false);
    }
    backend.encode_block(
        &block,
        &BlockDecision::new(mode),
        &Source::from(source),
        reference,
        recon,
    );
    let bytes = backend.end_frame().len();
    backend.commit_frame();
    bytes
}

/// The bytes of a zero-vector inter frame of ramps over a flat
/// key frame, one superblock, at the largest quantizer, planned at
/// `lambda_scale`.
fn inter_bytes<B: CodecBackend>(codec: Codec, lambda_scale: f32) -> usize {
    let probe = B::new(&config(codec, ParamOverrides::default())).unwrap();
    let side = 1usize << probe.superblock_log2();
    let mut backend = B::new(&EncoderConfig {
        width: side,
        height: side,
        ..config(codec, ParamOverrides::default())
    })
    .unwrap();
    let mut key = Picture::new(side, side, 64).unwrap();
    let flat = ramps(side, 0);
    code_frame(
        &mut backend,
        (0, codec, 1.),
        PredictionMode::IntraDc,
        (&flat, None),
        &mut key,
    );
    key.extend_borders();
    let mut recon = Picture::new(side, side, 64).unwrap();
    code_frame(
        &mut backend,
        (1, codec, lambda_scale),
        PredictionMode::Inter(Mv::ZERO),
        (&ramps(side, RAMP_AMPLITUDE), Some(&key)),
        &mut recon,
    )
}

fn headroom_reaches_the_coding<B: CodecBackend>(codec: Codec) {
    assert!(B::SUPPORTS_LAMBDA_HEADROOM, "{codec:?}");
    let coded = inter_bytes::<B>(codec, 1.);
    let planned = inter_bytes::<B>(codec, HEADROOM_LAMBDA_SCALE);
    assert!(
        planned < coded,
        "{codec:?}: {planned} bytes planned past, {coded} at the largest"
    );
}

fn prices_its_cheapest_leaf<B: CodecBackend>(codec: Codec) {
    let mut backend = B::new(&config(codec, ParamOverrides::default())).unwrap();
    let side = 1usize << backend.superblock_log2();
    let flat = ramps(side, 0);
    let mut key = Picture::new(side, side, 64).unwrap();
    code_frame(
        &mut backend,
        (0, codec, 1.),
        PredictionMode::IntraDc,
        (&flat, None),
        &mut key,
    );
    backend.begin_frame(&FramePlan {
        index: 1,
        frame_type: FrameType::Inter,
        quantizer: max_quantizer(codec) / 2,
        references: nc_encoder::FrameReferences::FLAT,
        lambda_scale: 1.,
        block_qp: false,
    });
    if backend.superblock_log2() > backend.min_block_log2() {
        assert!(backend.planner_leaf_bits() > 0.0, "{codec:?}");
    }
}

fn check<B: CodecBackend>(codec: Codec) {
    refuses_what_it_lacks::<B>(codec);
    codes_without_reaching_a_backstop::<B>(codec);
    headroom_reaches_the_coding::<B>(codec);
    prices_its_cheapest_leaf::<B>(codec);
}

#[test]
fn h264_keeps_the_backend_contract() {
    check::<nc_h264::H264Backend>(Codec::H264);
}

#[test]
fn hevc_keeps_the_backend_contract() {
    check::<nc_hevc::HevcBackend>(Codec::Hevc);
}

#[test]
fn av1_keeps_the_backend_contract() {
    check::<nc_av1::Av1Backend>(Codec::Av1);
}

#[test]
fn vp9_keeps_the_backend_contract() {
    check::<nc_vp9::Vp9Backend>(Codec::Vp9);
}

#[test]
fn vvc_keeps_the_backend_contract() {
    check::<nc_vvc::VvcBackend>(Codec::Vvc);
}

#[test]
fn av2_keeps_the_backend_contract() {
    check::<nc_av2::Av2Backend>(Codec::Av2);
}
