//! Every shipped preset's role settings can act (external audit 2026-12-11,
//! finding 2.1: no dead preset lines).
//!
//! A `light.<name>` setting comes with light superblocks: the rung's
//! `effort.regular_fraction` or `effort.key_regular_fraction` is below 1
//! (`effort_class.rs`), else nothing reads it.
//!
//! Non-base settings apply to disposable frames only (`frame_role.rs`): a
//! flat rung has none until the caller asks for temporal layers
//! (`--temporal-layers`, `--scalability L1T2`), which every rung offers, so
//! a flat rung's `nonbase.*` lines are reachable and are not checked against
//! its own structure.

use nc_encoder::{Codec, CodecBackend, ParamOverrides, ParamSpec, engine_specs, preset_params};

const LIGHT: &str = "light.";

/// The value of `name` a stream of `resolved` settings takes: its own, else
/// the registered default.
fn value_of(resolved: &ParamOverrides, specs: &[&[ParamSpec]], name: &str) -> f32 {
    resolved.get(name).unwrap_or_else(|| {
        specs
            .iter()
            .flat_map(|group| group.iter())
            .find(|spec| spec.name == name)
            .unwrap_or_else(|| panic!("{name} is not registered"))
            .default
    })
}

/// Whether the rung of `codec` for `spatial_layers` named `rung` carries
/// `light.*` settings without light superblocks.
fn idle_light<B: CodecBackend>(codec: Codec, spatial_layers: u8, rung: &str) -> bool {
    let Ok(preset) = preset_params(codec, spatial_layers, rung) else {
        return false;
    };
    let specs = [engine_specs(), B::PARAM_SPECS.to_vec()].concat();
    let resolved = preset.layered_over(B::DEFAULT_PARAMS);
    let (light, _) = resolved.split_prefix(LIGHT);
    light.names().next().is_some()
        && value_of(&resolved, &specs, "effort.regular_fraction") >= 1.
        && value_of(&resolved, &specs, "effort.key_regular_fraction") >= 1.
}

fn check<B: CodecBackend>(codec: Codec) {
    let idle: Vec<String> = nc_encoder::speeds(codec)
        .into_iter()
        .flat_map(|speed| (1..=3).map(move |layers| (speed, layers)))
        .filter(|&(speed, layers)| idle_light::<B>(codec, layers, speed.name()))
        .map(|(speed, layers)| format!("{codec:?} S{layers} {}", speed.name()))
        .collect();
    assert!(
        idle.is_empty(),
        "light.* settings without light superblocks: {idle:?}"
    );
}

#[test]
fn h264_light_settings_have_light_superblocks() {
    check::<nc_h264::H264Backend>(Codec::H264);
}

#[test]
fn hevc_light_settings_have_light_superblocks() {
    check::<nc_hevc::HevcBackend>(Codec::Hevc);
}

#[test]
fn vvc_light_settings_have_light_superblocks() {
    check::<nc_vvc::VvcBackend>(Codec::Vvc);
}

#[test]
fn av1_light_settings_have_light_superblocks() {
    check::<nc_av1::Av1Backend>(Codec::Av1);
}

#[test]
fn vp9_light_settings_have_light_superblocks() {
    check::<nc_vp9::Vp9Backend>(Codec::Vp9);
}

#[test]
fn av2_light_settings_have_light_superblocks() {
    check::<nc_av2::Av2Backend>(Codec::Av2);
}
