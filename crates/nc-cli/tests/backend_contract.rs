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
use nc_common::{Picture, PlaneIndex};
use nc_encoder::{
    Codec, CodecBackend, ConfigError, Encoder, EncoderConfig, FrameRate, ParamOverrides,
    StreamSignal, Support,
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

fn check<B: CodecBackend>(codec: Codec) {
    refuses_what_it_lacks::<B>(codec);
    codes_without_reaching_a_backstop::<B>(codec);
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
