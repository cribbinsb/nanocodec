//! End-to-end CLI runs: decoding, rate control, film grain and the usage
//! pages' examples.
//!
//! One test binary for the crate (`autotests = false`, one `[[test]]` in
//! Cargo.toml): a binary per file spent most of the test build linking.
//! `tools/ci/check_test_modules.py` fails if a `tests/*.rs` file is not a
//! module here, since Cargo would otherwise skip it silently.
mod av2_foreign;
mod backend_contract;
mod decode_cli;
mod docs_examples;
mod film_grain_cli;
mod frame_hold;
mod grey_chroma_cli;
mod input_format_cli;
mod input_not_read_after_call;
mod intra_refresh_cli;
mod kept_leaf;
mod key_qp_offset_cli;
mod keyframe_cli;
mod label_dump_cli;
mod moving_camera_cli;
mod option_effect_cli;
mod rate_control_cli;
mod raw_input;
mod recode_identity;
mod refined_fast_path;
mod restoration_cli;
mod retained_samples;
mod scene_change;
mod sse_log_cli;
mod static_chroma_veto;
mod static_colour_change;
mod static_recovery;
mod stdio_cli;
mod temporal_layers_cli;
