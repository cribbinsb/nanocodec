//! The reuse term of block AQ (`persist.reuse`) stays off on every shipped
//! configuration (docs/handoff/rate-control.md "Reuse term off"): each
//! codec's every rung, single-layer and layered, resolves the term and its
//! two companions to 0 in the encoder itself (its `--dump-params` report,
//! `Encoder::settings_report`), under rate control and under the fixed-QP
//! profile (whose `fixed_qp.` preset lines and the backend's
//! `FIXED_QP_PARAMS` apply only there). The repository check
//! `tools/ci/check_reuse_off.py` guards the files; this test the values the
//! encoder runs with.
use nc_encoder::{
    Codec, CodecBackend, Encoder, EncoderConfig, FrameRate, ParamOverrides, StreamSignal,
    preset_params, speeds,
};

/// The reuse settings an encoder of `B` resolves from `params`, the fixed-QP
/// profile on with `fixed_qp`.
fn resolved<B: CodecBackend>(codec: Codec, params: &ParamOverrides, fixed_qp: bool) -> [f32; 3] {
    let mut params = params.clone();
    if fixed_qp {
        params.set("rate.fixed_qp_profile", 1.);
    }
    let encoder = Encoder::<B>::new(EncoderConfig {
        codec,
        width: 256,
        height: 192,
        frame_rate: FrameRate { num: 30, den: 1 },
        quantizer: match codec {
            Codec::Av1 | Codec::Vp9 | Codec::Av2 => 120,
            _ => 30,
        },
        intra_period: 60,
        temporal_layers: 1,
        block_log2: 4,
        key_qp_offset: None,
        signal: StreamSignal::default(),
        params,
    })
    .unwrap();
    let report = encoder.settings_report();
    [
        "persist.reuse",
        "persist.reuse_keys",
        "persist.reuse_level_price",
    ]
    .map(|name| {
        report
            .lines()
            .find_map(|line| line.strip_prefix(name)?.strip_prefix(" = "))
            .and_then(|value| value.split(' ').next()?.parse().ok())
            .unwrap_or_else(|| panic!("{codec:?}: {name} not in the report"))
    })
}

/// Every rung of `codec` at one to three spatial layers (a layered rung
/// takes the codec's layered file where it has one), both rate profiles.
fn resolves_off<B: CodecBackend>(codec: Codec) {
    for layers in 1..=3 {
        for speed in speeds(codec) {
            let preset = preset_params(codec, layers, speed.name()).unwrap();
            for fixed_qp in [false, true] {
                assert_eq!(
                    resolved::<B>(codec, &preset, fixed_qp),
                    [0.; 3],
                    "{codec:?} {layers} layer(s) {} fixed QP {fixed_qp}",
                    speed.name()
                );
            }
        }
    }
}

#[test]
fn every_backend_and_rung_resolves_the_reuse_term_off() {
    resolves_off::<nc_h264::H264Backend>(Codec::H264);
    resolves_off::<nc_hevc::HevcBackend>(Codec::Hevc);
    resolves_off::<nc_vvc::VvcBackend>(Codec::Vvc);
    resolves_off::<nc_av1::Av1Backend>(Codec::Av1);
    resolves_off::<nc_vp9::Vp9Backend>(Codec::Vp9);
    resolves_off::<nc_av2::Av2Backend>(Codec::Av2);
}

/// The negative control: a `fixed_qp.` preset line turns the term on under
/// the fixed-QP profile only, and this test's resolution sees it.
#[test]
fn a_fixed_qp_preset_line_is_seen_under_its_profile() {
    let mut preset = preset_params(Codec::Hevc, 1, "slow").unwrap();
    preset.set("fixed_qp.persist.reuse", 1.);
    assert_eq!(
        resolved::<nc_hevc::HevcBackend>(Codec::Hevc, &preset, false)[0],
        0.
    );
    assert_eq!(
        resolved::<nc_hevc::HevcBackend>(Codec::Hevc, &preset, true)[0],
        1.
    );
}
