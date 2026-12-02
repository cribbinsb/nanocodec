# Parameter purge, 2026-12-02

Owner request: remove leftover modes behind parameters that nothing ships, and list the
odd one-codec / one-preset exceptions for a decision. Worktree clean-up of the same day:
`docs/handoff/parked-branches-2026-12-02.md`.

## Method

- Every registered parameter (945: `nanocodec params`, engine groups and every codec's
  table) was resolved per shipped preset: the codec's `DEFAULT_PARAMS` (`params --codec`,
  medium), each `presets/<codec>/*.toml` over it (role prefixes `light.` / `nonbase.` /
  `key.` folded onto their parameter), and the still-camera set.
- 579 are never moved from their registered default by any of these. Of them, 222 have a
  0 ("off") default and are not in today's in-flight list (`decision.intra_*`,
  `decision.skip_run_disposable_scale`, `decision.static_skip_*`, `analysis.recon_*`,
  `analysis.{quadrant,block16}_min_sad_per_pixel`, `layers.*`, `vvc.dep_quant*`,
  `persist.*`; `debug.*` tools left out).
- Each was matched against the ideas ledger by its exact name. A parameter qualifies for
  deletion only when every idea naming it is `rejected` (none held, partial, unclear,
  remediate or adopted): 48 do.
- Each deletion is exact: `preset_identity.py` 387/387 streams identical against the base
  build (2731bd7a), plus clippy `-D warnings` and the crates' unit tests on the build box.

## Deleted

| Parameter(s) | Code removed | Ledger (rejected) | Commit |
|---|---|---|---|
| `decision.codec_subpel_seed_lambdas_large` | large-block seed gate (`seed_gate_threshold`, `LARGE_BLOCK_AREA`), its threshold-control scaling | `av1/hevc-faster-lever-seed-gate-1-large-block-seed-gate` (+4.1..+6.5 % J) | 0c2df5826 |
| `planner.depth_removal_sad_per_step` | SVT absolute depth removal (`predicted_well_at_32`, `ME_DIST_32X32`) | `absolute-depth-removal-by-sad-per-step` (+11.4 Weighted) | 0c2df5826 |
| `planner.rd_split_shape_gate` | inter-frame motion gate on RD-search shapes | `vvc-mtt-under-the-rd-partition-search` | 0c2df5826 |
| `planner.rd_split_context_period` | the context gate's refresh rotation, the depth context's frame counter | `rd-partition-search-context-gate-on-the-slow-presets` | 0c2df5826 |
| `rate.in_frame_windback`, `rate.in_frame_keys` | in-frame wind-back (armed node trials around superblocks, `Verdict::WindBack`, the re-coding branch in `picture_coding.rs`), key-frame watching | `in-frame-rate-control-early-re-code-proactive-steering-superblock-wind-back` (train FAIL, L3 +0.17 %) | e368a0f4c |
| `av2.intra_zero_exit` | early stop of AV2's intra RD trials | `av2-intra-zero-exit` (J -0.1 % ambiguous, VMAF v1 +1.7 %) | 3544a5015 |
| `av1.keyframe_tx_type_ranked` | partial ranking of key luma transform types | `cheaper-fast-rung-key-bundle-...` | 258b236e7 |

Total: 18 files, +48 / -307 lines (net -259); 7 parameters.

## Deleted, round 2

Same method and checks: each commit built and checked alone on the build box against its base
c81ed0551 (`preset_identity.py --strip-metadata`, 387/387 streams identical each), the rebased
stack's top again 387/387 against 156581408; clippy `-D warnings` (x86 and the aarch64 DSP
crates) and the touched crates' unit tests. Ledger: one `adopted` idea per commit (`exact`,
reason "streams identical"), naming every parameter removed.

| Parameter(s) | Code removed | Ledger (rejected) | Commit |
|---|---|---|---|
| `vvc.chroma_qp_offset_coarse` (+ `_start`, `_end`) | chroma QP offset ramp (`ChromaQpTable::hevc_ramped`) | `h-264-hevc-vvc-chroma-qp-offset-quanti...` | a6570f99f |
| `vvc.rd_proxy_margin`, `vvc.inter_rd_candidates` | key-search RD proxy margin, P-intra ranked RD count (0 unless the shared intra-stage cut is on) | `vvc-key-rd-proxy-margin-...`, `vvc-rd-candidates-key-4-p-3-bundle` | a6570f99f |
| `vvc.shape_rd_candidates` | RD proxy cut of inherited shape modes | `vvenc-fast-rules-for-vvc-key-shape-tri...` | a6570f99f |
| `vvc.inter_intra_estimated_only` | DC-only P intra where the estimate did not choose intra, its test | `vvc-p-frame-intra-cuts` | a6570f99f |
| `vvc.early_merge_lambdas` | VVC's `prefer_cached_inter` override (HEVC's shipped lever stays) | `vvc-early-merge-lambdas` | a6570f99f |
| `h264.chroma_qp_offset_coarse`, `hevc.chroma_qp_offset_coarse` (+ `_start`, `_end` each) | both ramps, then `nc_encoder::ChromaRamp` (no user left) | `h-264-hevc-vvc-chroma-qp-offset-quanti...` | e2100c9d4 |
| `hevc.key_qp_offset_delta` | the always-0 delta on HEVC's key QP offset (VVC's adopted twin stays) | `key-qp-offset-tweaks-hevc-...` | e2100c9d4 |
| `h264.trellis_i4x4` | Intra_4x4 trellis (`Intra4x4Rdo::quantize`, its buffers, the deferred 4x4 re-code) | `h-264-intra-trellis-i4x4-and-i16x16` | e2100c9d4 |
| `hevc.fast_forward32_columns` | `HevcForwardStaging::RowsAndColumns`: staged 32-point column kernel (scalar, NEON; AVX2, AVX-512 and simd128 ran the shared driver), checkasm entries | `hevc-fast-forward32-columns` | 2622d497f |
| `vp9.skip_filter_off` | filter-off skip segment (`SKIP_SEGMENT`, `MAX_FILTER_DELTA`) | `vp9-skip-filter-off-segment` | 2d281f89c |
| `vp9.chroma_weight_adapt` | VP9's own adaptive chroma weight | `vp9-chroma-tuning-on-top-of-gap-offset` | 2d281f89c |
| `av2.cfl_trial_gate` | CfL trial's gain-over-bits gate | `av2-chroma-from-luma-encoder-search-sh...` | 6ef8b06c6 |
| `av2.dc_delta_q` | P-frame DC quantizer delta (decoder parsing stays) | `av2-dc-quantizer-delta-on-every-frame` | 6ef8b06c6 |
| `av2.inter_tx_types`, `av2.inter_tx_min_nonzero` | inter transform-type search (`InterTxSearch`, `refine_inter_types`, `tx_rd_cost`) | `av2-inter-transform-types-search` and 3 more | 6ef8b06c6 |
| `av2.trial_distortion` | estimated trial distortion (`TrialDistortion`, transform-domain estimates, `tcq::error_change`) | `av2-trial-distortion-1`, `-from-transform-co...` | 6ef8b06c6 |
| `rate.level_step_overshoot` (+ `_max_still`, `_max_compensable`) | CBR fade lift of the step limit, its guards, the compensable state | `worst-clip-fade-level-step-lift` | a59958302 |
| `rate.fixed_qp_moving_cadence` | scene-scaled fixed-QP cadence under camera motion | `fixed-qp-cadence-scaled-by-the-still-s...` | a59958302 |
| `structure.depth_model` | 8-feature Ridge cadence-depth chooser, its features, `PreAnalysis.mean_luma` | `learned-per-window-structure-chooser-o...` | a59958302 |
| `quant.trellis_key_states` | key-frame trellis beam width (`key_max_states`, `states_for`) | `key-only-trellis-states`, `key-trellis-states-on-hevc-vp9-h-264` | a59958302 |
| `effort.regular_proxy` | absolute proxy threshold for regular inter superblocks (`effort.key_regular_proxy` stays) | `av1-light-pipeline-joint-tune-on-fast-...` | a59958302 |
| `adapt.cdef` (+ `_target`) | adaptive CDEF interval (`Tool::Cdef`, `Actuator::Interval`, `CodecBackend::filter_search_evidence`, AV1's flip evidence) | `av1-adaptive-cdef-search-interval` | a59958302 |
| `av1.restoration_unit_size` | fixed restoration unit size (the search tries every size, as at 0) | `cheaper-fast-rung-key-bundle-restorati...` | a59958302 |

Total: 111 files, +611 / -2648 lines (net -2037); 34 registered parameters (24 named
plus 10 companions that only qualified them). Not deleted: `av2.cfl`, the only source of the
CfL streams `cfl_streams_decode_on_the_subset_path` decodes. `av1.still_skip` /
`hevc.still_skip` were already gone. The superblock re-open path left from the wind-back
went separately (fbb2e18d0, exact).

## Qualified but not deleted (for a decision)

All rows rejected in the ledger, off everywhere; kept for the reason given.

| Parameter(s) | Why it stays |
|---|---|
| `decision.inter_intra_stage_keep`, `_band` | shares `intra_stage.rs` with `decision.intra_stage_*`, in flight today |
| `planner.rd_split_stop_net_*`, `analysis.zero_gate_net_*` | learned-guidance networks: `gate_net` input recording feeds the NN label dataset; owner's learned-search priority |
| `planner.flip_tree`, `planner.flip_direction` | learned flip-guide trees (`flip_trees.rs`), same family; owner call |
| `planner.key_shape_ratio`, `vvc.cclm`, `vvc.mts` | exercised by `landing_conformance.py` / VVC conformance tests: the only streams carrying that syntax |
| `av1.cdef_uv_search_primary` | AV1 decoder tests use it to code chroma CDEF strengths |
| `h264.cavlc` | the CAVLC entropy mode (Constrained Baseline interoperability), a capability rather than a heuristic; `stress_matrix.py` codes it |
| `rate.min_refinement_gain` | the measure behind the owner's CBR quality ceiling; its `luma_mse` path is shared with code adopted today |
| `av2.cfl` | AV2 decoder test `cfl_streams_decode_on_the_subset_path`: the only CfL streams |

The other 174 off-by-default parameters have a held, partial, unclear, remediate or
adopted idea, or no ledger row at all; under the rule they stay until an idea is decided.

## Exceptions: one codec or one preset differs, with no measured reason

Not changed. "No measured reason" means the comment beside the value gives no measured
figure for it (a comment for a neighbouring value does not count).

### One codec's DEFAULT_PARAMS against the other five

| Parameter | Odd codec: value | Others | Note |
|---|---|---|---|
| `planner.split_selector` | H.264: 0 (engine default) | 1 (set by each of the other codecs) | H.264 sets nothing; the other five each set 1, so by the uniform-settings rule 1 should be the engine default with H.264 pinning 0 for a stated reason |
| `planner.split_selector_scale` | H.264: 1 | 0.5 | as above |
| `structure.unified` | H.264: 0 | 1 | as above (H.264 runs gated temporal layers, `layers.count 3`; not stated as the reason) |
| `structure.inherited_depth` | H.264: 0 | 1 | as above |
| `rate.first_key_boost_scale` | AV2: 3.0 | 2.5 | sits under a `quant.trellis_key` measurement; no figure for 3.0 against 2.5 |
| `decision.intra_test_dc` | AV1: 0 | 1 | the comment block above measures a different change |
| `planner.depth_removal_qp_scale` | AV2: 1.0 | 2.0 | stated as "half SVT's scale" with no measurement |
| `rate.key_still_boost` | HEVC: 4 | 6 | comment explains the mechanism; no figure for 4 against 6 |

Values with a measured comment (for the record, not exceptions): H.264
`rank_dc_weight`, `subpel_walk`, `nonbase_disposable_only`, `cadence_scale`,
`intra_split_key_scale`, the layer gate (`layers.*`), the zero-shortcut-free motion
search (`analysis.static/one_position/skip_hme_sad_per_pixel`); HEVC `cu_price_intra_lambdas`,
`key_rd_split` / `key_rd_margin`, `key_aq_qp`, `split_rate_factor`; VP9
`nonbase_min_quantizer`, `persist.reuse_level_price`, `spatial.enhancement_intra_gate`;
AV2 `quant.trellis_key_lambda_scale` (key bundle screen, medium -0.20); AV1 `chroma.policy`, `resolution.adaptive`, `gate.interp_search_max_gain` (switchable
filters), `analysis.recon_*` (in flight).

### One preset against the rest of its codec

104 parameters differ at exactly one middle rung of a ladder; 58 of these have no measured
comment beside the value. All but one are one pattern:

| Codec | Rung | Parameters | Note |
|---|---|---|---|
| H.264 | medium | the 19 fitted linear shifts (`decision.skip_no_refine_shift_*`, `decision.subpel_seed_shift_*`, `analysis.window_exit_shift_*`, `analysis.zero_gate_shift_*`) | measured at medium (g3-h264-medium: final check J -1.13 %); every other rung pins 0 "(not screened)": a medium-only checkerboard by omission |
| HEVC | medium | the same 19 | measured at medium (J -0.34..-0.40 %); the other five rungs pin 0 "(not screened)" |
| VVC | medium | the same 19, **with HEVC's fitted values copied exactly** | no VVC fit; other rungs pin 0 |
| VP9 | fast | `effort.regular_fraction` = 0 (faster and slower rungs 1) | no comment beside it in `presets/vp9/fast.toml` |

The other 46 middle-rung outliers carry a measured comment in their preset file.
