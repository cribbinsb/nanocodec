//! End-to-end CLI runs: decoding, rate control, film grain and the usage
//! pages' examples.
//!
//! One test binary for the crate (`autotests = false`, one `[[test]]` in
//! Cargo.toml): a binary per file spent most of the test build linking.
//! `tools/ci/check_test_modules.py` fails if a `tests/*.rs` file is not a
//! module here, since Cargo would otherwise skip it silently.
mod av2_foreign;
mod backend_contract;
mod compute_weight;
mod constant_controller;
mod decode_cli;
mod docs_examples;
mod film_grain_cli;
mod first_key_size;
mod frame_hold;
mod grey_chroma_cli;
mod hold_patterns;
mod input_format_cli;
mod input_not_read_after_call;
mod intra_refresh_cli;
mod kept_leaf;
mod key_qp_offset_cli;
mod keyframe_cli;
mod keys_on_time;
mod label_dump_cli;
mod layered_camera_motion;
mod moving_camera_cli;
mod option_effect_cli;
mod preset_overlays;
mod rate_control_cli;
mod rate_controller_block_syntax;
mod rate_controller_blocks;
mod rate_controller_cell_sse;
mod rate_controller_cli;
mod rate_controller_coded_shares;
mod rate_controller_default_propagation;
mod rate_controller_default_resize;
mod rate_controller_default_reuse;
mod rate_controller_drop;
mod rate_controller_ids;
mod rate_controller_intent;
mod rate_controller_kept_leaves;
mod rate_controller_key_period;
mod rate_controller_learned;
mod rate_controller_log;
mod rate_controller_mse;
mod rate_controller_noise_skip;
mod rate_controller_receiver_reports;
mod rate_controller_reconfigure;
mod rate_controller_resolution;
mod rate_controller_spatial;
mod rate_controller_stats;
mod rate_controller_steering;
mod rate_controller_structure;
mod raw_input;
mod recode_identity;
mod refined_fast_path;
mod restoration_cli;
mod retained_samples;
mod reuse_term_off;
mod scene_change;
mod scratch;
mod second_reference_layers;
mod spatial_role_tools;
mod spatial_structure_choice;
mod sse_log_cli;
mod static_chroma_veto;
mod static_colour_change;
mod static_recovery;
mod stdio_cli;
mod structure_explore;
mod structure_force_prefix;
mod temporal_layers_cli;
mod unread_disposable;
