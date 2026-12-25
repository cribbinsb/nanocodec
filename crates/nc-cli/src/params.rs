//! Parameter overrides from the command line: presets, parameter files and
//! single `--param name=value` settings, applied in that order (later
//! settings win).
//!
//! A parameter file is a TOML subset: one `name = value` per line, `#`
//! comments, blank lines. Presets are the codec-independent speed ladder
//! (`ultrafast`, `veryfast`, `faster`, `fast`, `medium` = the codec's Default), built in
//! by `nc_encoder::preset_params` (`presets.rs`); with `--scalability` they
//! take the codec's layered file where it has one. Tuned presets are written
//! by `eval/nceval/tune.py`.

use std::fmt::Write as _;
use std::path::Path;

use nc_av1::Av1Backend;
use nc_encoder::{
    Codec, CodecBackend, InterLayerMode, ParamOverrides, ScalabilityMode, Speed, engine_specs,
    preset_params, requested_temporal_layers, speeds,
};
use nc_h264::H264Backend;
use nc_hevc::HevcBackend;

/// The inter-layer prediction mode parameter a `--scalability` name sets.
const INTER_LAYER_PARAM: &str = "spatial.inter_layer";

/// Build the overrides of a `codec` encode from `args`: `--preset NAME`
/// (`medium` when absent; with `--scalability`, the rung's file for that many
/// spatial layers), then `named` (the named settings such as
/// `--still-camera`, `nc_encoder::still_camera_params`), then the explicit
/// temporal layer count `temporal_layers` (`--temporal-layers` or
/// `--scalability`'s T, `nc_encoder::requested_temporal_layers`; `None`
/// keeps the preset's own structure), `--params FILE`, `--scalability`'s
/// spatial settings, and any number of `--param name=value`, later settings
/// winning.
pub fn overrides_from_args_with_scalability(
    args: &[String],
    codec: Codec,
    named: &ParamOverrides,
    scalability: Option<ScalabilityMode>,
    temporal_layers: Option<u8>,
) -> Result<ParamOverrides, String> {
    let preset = flag_value(args, "--preset").unwrap_or_else(|| Speed::Medium.name().to_owned());
    let spatial_layers = scalability.map_or(1, ScalabilityMode::spatial_layers);
    let mut overrides =
        preset_params(codec, spatial_layers, &preset).map_err(|e| format!("--preset: {e}"))?;
    overrides = overrides.overlaid_with(named);
    if let Some(count) = temporal_layers {
        overrides = overrides.overlaid_with(&requested_temporal_layers(count));
    }
    if let Some(path) = flag_value(args, "--params") {
        let text = crate::stdio::read_text(Path::new(&path))?;
        apply_file_text(&mut overrides, &text, &path)?;
    }
    if let Some(mode) = scalability {
        if mode.spatial_layers() >= 2 {
            overrides.set("spatial.layers", f32::from(mode.spatial_layers()));
            // A `_KEY` mode selects K-SVC; a full-SVC mode name undoes a
            // preset's K-SVC but keeps independent layers (`inter_layer = 0`).
            let inter_layer = overrides
                .get(INTER_LAYER_PARAM)
                .map(InterLayerMode::from_param);
            if mode.is_key_mode() {
                overrides.set(INTER_LAYER_PARAM, InterLayerMode::KeyOnly.param_value());
            } else if inter_layer == Some(InterLayerMode::KeyOnly) {
                overrides.set(INTER_LAYER_PARAM, InterLayerMode::On.param_value());
            }
        } else if overrides.contains("spatial.layers") {
            overrides.set("spatial.layers", 1.0);
        }
    }
    for (i, arg) in args.iter().enumerate() {
        if arg == "--param" {
            let setting = args.get(i + 1).ok_or("missing value after --param")?;
            apply_setting(&mut overrides, setting, "--param")?;
        }
    }
    Ok(overrides)
}

#[cfg(test)]
pub fn overrides_from_args(args: &[String], codec: Codec) -> Result<ParamOverrides, String> {
    overrides_from_args_with_scalability(args, codec, &ParamOverrides::default(), None, None)
}

/// `nanocodec params [--codec C]`: every parameter with its default, range
/// and doc. With a codec, a default is the value that codec actually encodes
/// with: its backend's `DEFAULT_PARAMS` layered over the engine defaults.
pub fn listing(codec: Option<&str>) -> Result<String, String> {
    let (codec_defaults, codec): (&[(&str, f32)], _) = match codec {
        None => (&[], None),
        Some("av1") => (Av1Backend::DEFAULT_PARAMS, Some(Codec::Av1)),
        Some("hevc") => (HevcBackend::DEFAULT_PARAMS, Some(Codec::Hevc)),
        Some("vvc" | "h266") => (nc_vvc::VvcBackend::DEFAULT_PARAMS, Some(Codec::Vvc)),
        Some("h264") => (H264Backend::DEFAULT_PARAMS, Some(Codec::H264)),
        Some("vp9") => (nc_vp9::Vp9Backend::DEFAULT_PARAMS, Some(Codec::Vp9)),
        Some("av2") => (nc_av2::Av2Backend::DEFAULT_PARAMS, Some(Codec::Av2)),
        Some(other) => return Err(format!("unknown codec '{other}'")),
    };
    let mut out = String::from("# name  default  [min, max]  what raising it trades\n");
    let backends = [
        Av1Backend::PARAM_SPECS,
        HevcBackend::PARAM_SPECS,
        H264Backend::PARAM_SPECS,
        nc_vp9::Vp9Backend::PARAM_SPECS,
        nc_av2::Av2Backend::PARAM_SPECS,
        nc_vvc::VvcBackend::PARAM_SPECS,
    ];
    let groups = engine_specs()
        .into_iter()
        .chain(backends.into_iter().flatten().copied());
    for spec in groups.flatten() {
        let default = codec_defaults
            .iter()
            .find(|(name, _)| *name == spec.name)
            .map_or(spec.default, |&(_, value)| value);
        let _ = writeln!(
            out,
            "{}  {}  [{}, {}]  {}",
            spec.name, default, spec.min, spec.max, spec.doc
        );
    }
    let _ = writeln!(
        out,
        "# nonbase.<name> = value: <name> on non-base inter frames only (engine decision.*, planner.*, analysis.*, and per-frame codec groups such as av1.*)"
    );
    let _ = writeln!(
        out,
        "# presets: {} (medium = the codec's Default)",
        codec
            .map_or(Speed::LADDER.to_vec(), speeds)
            .iter()
            .map(|s| s.name())
            .collect::<Vec<_>>()
            .join(", ")
    );
    Ok(out)
}

pub(crate) fn flag_value(args: &[String], flag: &str) -> Option<String> {
    let i = args.iter().position(|a| a == flag)?;
    args.get(i + 1).cloned()
}

fn apply_file_text(overrides: &mut ParamOverrides, text: &str, origin: &str) -> Result<(), String> {
    for (n, line) in text.lines().enumerate() {
        let line = line.split('#').next().unwrap_or("").trim();
        if !line.is_empty() {
            apply_setting(overrides, line, &format!("{origin}:{}", n + 1))?;
        }
    }
    Ok(())
}

fn apply_setting(
    overrides: &mut ParamOverrides,
    setting: &str,
    origin: &str,
) -> Result<(), String> {
    let (name, value) = setting
        .split_once('=')
        .ok_or_else(|| format!("{origin}: expected name=value, got '{setting}'"))?;
    let value: f32 = value
        .trim()
        .parse()
        .map_err(|_| format!("{origin}: bad number in '{setting}'"))?;
    overrides.set(name.trim(), value);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn codec_listing_shows_backend_defaults() {
        let line = |codec| {
            listing(codec)
                .unwrap()
                .lines()
                .find(|l| l.starts_with("decision.codec_subpel_seed_lambdas  "))
                .map(str::to_owned)
                .unwrap()
        };
        assert!(line(None).starts_with("decision.codec_subpel_seed_lambdas  0.03  "));
        assert!(line(Some("vp9")).starts_with("decision.codec_subpel_seed_lambdas  0  "));
        assert!(line(Some("vvc")).starts_with("decision.codec_subpel_seed_lambdas  0.05  "));
        assert!(listing(Some("mpeg2")).is_err());
    }

    #[test]
    fn later_settings_win_and_files_parse() {
        let mut o = ParamOverrides::default();
        apply_file_text(&mut o, "# c\nplanner.lambda_scale = 3 # x\n\n", "t").unwrap();
        let o2 =
            overrides_from_args(&args(&["--param", "planner.lambda_scale=4"]), Codec::Av1).unwrap();
        assert_ne!(o, o2);
        // Medium is the codec's Default: its preset sets only the rung's front
        // slope and the learned structure choice's codec and speed inputs.
        let medium = overrides_from_args(&args(&["--preset", "medium"]), Codec::Av1).unwrap();
        assert_eq!(
            medium.names().collect::<Vec<_>>(),
            [
                "rate.compute_weight",
                "rate.preset_codec",
                "rate.preset_speed"
            ]
        );
        // The codec-prefixed names before the ladder (2026-11-15) are gone.
        for old in ["default", "av1-fast", "nope"] {
            assert!(overrides_from_args(&args(&["--preset", old]), Codec::Av1).is_err());
        }
    }
    #[test]
    fn scalability_takes_the_layered_file_of_the_rung() {
        let layered = |mode: &str, preset: &str| {
            overrides_from_args_with_scalability(
                &args(&["--preset", preset]),
                Codec::Vp9,
                &ParamOverrides::default(),
                ScalabilityMode::parse(mode),
                ScalabilityMode::parse(mode).map(ScalabilityMode::temporal_layers),
            )
            .unwrap()
        };
        assert_eq!(layered("L3T1", "fast").get("spatial.layers"), Some(3.0));
        assert_eq!(
            layered("L2T3", "medium").get("spatial.base_rate_share"),
            Some(0.3)
        );
        assert_eq!(
            layered("L1T1", "fast"),
            overrides_from_args(&args(&["--preset", "fast"]), Codec::Vp9)
                .unwrap()
                .overlaid_with(&requested_temporal_layers(1))
        );
    }
    #[test]
    fn a_layer_request_wins_over_the_preset_and_yields_to_params() {
        let with = |extra: &[&str], count| {
            let mut list = vec!["--preset", "veryfast"];
            list.extend_from_slice(extra);
            overrides_from_args_with_scalability(
                &args(&list),
                Codec::H264,
                &ParamOverrides::default(),
                None,
                count,
            )
            .unwrap()
        };
        let preset = with(&[], None);
        assert_eq!(preset.get("layers.count"), Some(3.0));
        assert_eq!(preset.get("layers.adaptive"), Some(1.0));
        for count in 1..=3 {
            let requested = with(&[], Some(count));
            assert_eq!(requested.get("layers.count"), Some(f32::from(count)));
            assert_eq!(requested.get("layers.adaptive"), Some(0.0));
        }
        let pinned = with(&["--param", "layers.adaptive=1"], Some(2));
        assert_eq!(pinned.get("layers.count"), Some(2.0));
        assert_eq!(pinned.get("layers.adaptive"), Some(1.0));
    }
    #[test]
    fn named_settings_lie_over_the_preset_and_under_params() {
        let named = nc_encoder::still_camera_params();
        let o = overrides_from_args_with_scalability(
            &args(&["--preset", "fast", "--param", "decision.noise_skip=2"]),
            Codec::Av1,
            &named,
            None,
            None,
        )
        .unwrap();
        assert_eq!(o.get("rate.skip_budget"), named.get("rate.skip_budget"));
        assert_eq!(
            o.get("planner.noise_split"),
            named.get("planner.noise_split")
        );
        assert_eq!(o.get("decision.noise_skip"), Some(2.0));
    }
    #[test]
    fn av1_fast_preserves_frozen_controls_and_accepts_chroma_override() {
        let mut expected = ParamOverrides::default();
        apply_file_text(
            &mut expected,
            include_str!("../tests/data/av1-joint-fast.toml"),
            "historical AV1 fast",
        )
        .unwrap();
        expected.set("decision.codec_subpel_seed_lambdas", 0.1);
        expected.set("decision.codec_fullpel_probe_min_lambdas", 0.0094);
        expected.set("av1.inter_tx_split", 0.0);
        // Fast keeps the plain quantiser when the Default adopted the trellis.
        expected.set("quant.trellis", 0.0);
        // Fast keeps the plain key-frame intra set when the Default adopted
        // directions, angle deltas and filter intra.
        expected.set("av1.keyframe_directional", 0.0);
        expected.set("av1.keyframe_angle_deltas", 0.0);
        expected.set("av1.keyframe_filter_intra", 0.0);
        // Fast keeps inter-frame intra DC only when the Default adopted the
        // directional estimate and its intra search.
        expected.set("decision.intra_directional", 0.0);
        expected.set("av1.inter_intra_search", 0.0);
        // Fast's key frames rank DC, smooth, Paeth, V and H by SATD and a
        // modelled RD instead of the full search (DC-only from 2026-11-13,
        // the cheap ranking by owner decision 2026-11-19).
        expected.set("av1.keyframe_intra_modes", 0.0);
        expected.set("av1.keyframe_satd_modes", 4.0);
        expected.set("av1.keyframe_model_candidates", 7.0);
        expected.set("av1.keyframe_intra_rd_candidates", 1.0);
        expected.set("av1.keyframe_flat_gate", 150.0);
        expected.set("av1.keyframe_flat_gate_size_scale", 3.0);
        // Fast keeps its fixed-QP key when the Default adopted the coarser
        // key under camera motion (2026-11-19).
        expected.set("rate.fixed_qp_moving_key", 0.0);
        // Fast takes the Default's depth (no removal) and the full forward
        // transform since the fixed-QP re-point (2026-11-16): no
        // planner.depth_removal_* or av1.partial_forward override.
        // Fast takes the Default's CDEF settings, sub-pel move biases,
        // cheap-vector and seed refinement, pre-transform skip energy, model
        // and RD, and deblocking (light pipeline, 2026-11-16): no overrides.
        expected.remove("av1.pre_tx_skip_energy");
        expected.remove("av1.pre_tx_skip_rd");
        // The historical file's settings that are the AV1 defaults today are not pinned
        // (2026-12-03: a preset pins only what differs from what it inherits).
        for inherited in [
            "av1.pre_tx_luma_dominant",
            "av1.pre_tx_skip",
            "av1.pre_tx_skip_score",
            "av1.residual_rd_max_mv",
        ] {
            expected.remove(inherited);
        }
        // Fast keeps the key-frame CfL it was screened with when the Default adopted
        // Slow's (2026-11-16).
        expected.set("av1.keyframe_cfl", 0.0);
        // Fast takes the trellis's cheap substitute (2026-11-21,
        // docs/handoff/cheap-rdoq.md).
        expected.set("quant.rd_trim", 1.0);
        expected.set("quant.rd_trim_block", 1.0);
        // Fast keeps keys without the trellis when the Default adopted it
        // (2026-11-22); it takes the Default's finer periodic keys since keys are
        // capped at 1.0 buffers (fast-end, 2026-11-22).
        expected.set("quant.trellis_key", 0.0);
        // Fast keeps the old fixed-QP cadence period when medium, slow and
        // slower adopted period 8 (2026-11-22; not screened).
        expected.set("rate.cadence_period", 4.0);
        expected.set("rate.cadence_startup_period", 8.0);
        // Fast keeps the plain 16x16 inter floor when the Default adopted the
        // 8x8 floor with its motion-gain gate (2026-11-30).
        expected.set("planner.inter_min_log2", 4.0);
        expected.set("planner.fine_floor_bias", 0.0);
        expected.set("planner.fine_floor_motion_gain", 0.0);
        expected.set("planner.fine_floor_camera", 0.0);
        // Fast runs the pre-transform skip on non-base frames only (2026-12-03).
        expected.set("nonbase.av1.pre_tx_skip", 1.0);
        // Fast's own front slope for the learned structure choice
        // (presets/front_slopes.txt: the corrected 2026-12-09 history point).
        expected.set("rate.compute_weight", 0.1917);
        // The learned structure choice's codec and speed inputs: AV1 (2), fast (2).
        expected.set("rate.preset_codec", 2.0);
        expected.set("rate.preset_speed", 2.0);
        // The shared fast-end overlays, veryfast to fast in every codec (2026-12-09).
        for (name, value) in [
            ("effort.regular_fraction", 0.0),
            ("effort.light_nonbase_only", 1.0),
            ("light.decision.refine_cheap_vector", 0.0),
            ("light.decision.seed_refine_ratio", 0.0),
            ("light.decision.codec_fullpel_probe", 0.0),
            ("light.planner.depth_removal_min_quantizer", 0.0),
            ("nonbase.decision.subpel_half_only", 1.0),
            ("nonbase.analysis.window_half_width", 1.0),
            ("nonbase.decision.intra_gate_variance", 1024.0),
        ] {
            expected.set(name, value);
        }
        // Since the 2026-12-24 ladder Fast takes the Default's sub-pel search, motion gates,
        // transform RD, CDEF search and interpolation filters: no overrides.
        for inherited in [
            "av1.transform_rd_gain_scale",
            "av1.transform_rd_skip",
            "av1.transform_rd_skip_chroma",
            "av1.transform_rd_uv_max_noise_sigma",
            "decision.codec_fullpel_probe_min_lambdas",
            "decision.codec_subpel_seed_lambdas",
            "decision.subpel_walk",
            "decision.subpel_walk_max_noise_sigma",
        ] {
            expected.remove(inherited);
        }
        // The Default's per-quadrant motion search, stated (the other codecs' fast rungs differ).
        expected.set("analysis.quadrant_min_sad_per_pixel", 3.5);
        assert_eq!(
            overrides_from_args(&args(&["--preset", "fast"]), Codec::Av1).unwrap(),
            expected
        );
        expected.set("chroma.octaves", -0.5);
        assert_eq!(
            overrides_from_args(
                &args(&["--preset", "fast", "--param", "chroma.octaves=-0.5"]),
                Codec::Av1
            )
            .unwrap(),
            expected
        );
    }
}
