# Uniform settings — handoff

Last updated 2026-12-03 (uniform agent). Owner order: one value across codecs and presets by
default; a deviation needs a measured reason; a cross-codec difference with no syntax reason is a
defect. Source lists: [the readers audit](../analysis/analysis-readers-2026-12-02.md) section
4(c) items 3-11 and [the full review](../analysis/full-review-2026-12-02.md) section 5 and item
1.11. Every figure below is in the ideas ledger (`python3 -m nceval.levers ideas search uniform`).

How the figures read. "Loop" is the instruction fast loop (`nceval.quick --local --fast-loop`,
the 12 DEV clips, CPU = instructions): a ranking, never an adoption. "Screen" is the local
adoption screen (`nceval.quick --local`, the day's draw, 62 or 63 clips, timed on the PC);
`--unify` screens pass with the upper bound at most +0.30. Score = dJ + k·dCPU at the rung's
front slope, with the interval the tool prints.

## Enforced since 2026-12-04

`tools/ci/check_uniform_settings.py` (land.sh, check.sh) refuses a shared parameter that differs
between codecs at a rung, or non-monotonically along a ladder, unless its pin carries a
`Codec reason:` or `Measured:` comment (on the pin's line or the comment lines directly above),
or the difference is on the shrink-only allowlist `tools/ci/uniform_settings_allowlist.txt`.
It also counts codec identity (`Codec::Av1` ...) in nc-encoder/nc-analysis. The full table:
[settings-matrix.md](../analysis/settings-matrix.md) (`python3 tools/dev/settings_table.py`);
the order of work: [the worklist](../analysis/uniform-settings-worklist-2026-12-04.md).

## What landed

> Historical (before the one-path bundle, 81c79b7a3, 2026-12-03): names removed options.

| Commit | Change | Evidence |
|---|---|---|
| 6855878cc, fc94d29c8 | 257 preset pins that equalled the value the rung inherits are gone | exact: preset_identity 387/387 each; 29/29 with two temporal layers |
| 4fa5417a9 | Engine defaults `structure.inherited_depth` 1 and `rate.key_still_boost` 6; H.264 keeps depth 0 and HEVC boost 4 in `DEFAULT_PARAMS` | exact: 387/387 |
| e3e58ee8b | VP9 fast takes the key rate set (`rate.period_ceiling` 1, `rate.prekey_quiet` 1, `rate.key_still_boost` 6) | screen dJ -0.41 %, dCPU +1.57 %, score -0.14 [-0.42, +0.12] (`--unify`) |
| 3d523ca7d | AV2 fast inherits `rate.still_level_damping` 0.5 and key still boost 6 | screen dJ -0.27 %, dCPU -0.23 %, score -0.32 [-0.66, -0.02] |
| 6680e3665 | HEVC faster runs `quant.rd_trim` and `quant.rd_trim_block` | screen dJ -1.47 %, dCPU +1.54 %, score -1.00 [-1.36, -0.66]; the CPU check disagreed in sign, the bound holds under either reading (-0.48) |
| ae6d389cf | AV1 veryfast inherits the key-period ceiling and key still boost 6 | screen dJ -0.49 %, dCPU +0.05 %, score -0.47 [-0.99, +0.04] (`--unify`) |
| dc1cde9ea | VVC faster runs `analysis.zero_sads_from_pre`, as every codec's fastest rung | screen dJ -0.04 %, dCPU +0.10 %, score -0.03 [-0.17, +0.11] (`--unify`) |
| fe75a4c25 | `planner.split_selector` is an engine default 1; on at VP9 veryfast to slow and VVC faster to slower | screens: VP9 veryfast -0.64 [-0.93, -0.37], faster -1.44 [-1.96, -0.99], fast -1.83 [-2.40, -1.37]; VVC fast -0.27 [-0.56, +0.01], faster -0.00 [-0.23, +0.24] |
| 861fd718c | The "pinned before ..." comments carry their figures | comments only |

## The rule each lever ended with

| Lever | Rule now | Measured reason for what differs |
|---|---|---|
| `structure.inherited_depth` | engine 1; off at H.264, the AV1 and VP9 fast rungs, AV2 faster | H.264 screen medium +0.06 [-0.17, +0.28], slower +0.16 [-0.05, +0.43] (fails); AV1 fast loop +0.34, veryfast +0.00; VP9 fast loop -0.06, veryfast +0.13; AV2 faster loop -0.08, screen no verdict |
| `planner.fine_floor_*` (the 8x8 gate) | from medium: HEVC to slower, AV1 and AV2 to slower, VVC to slow; VP9 slow only; never H.264 | H.264: streams unchanged at +1.54 % instructions; VP9 medium screen 11-30 +0.43 / +0.40; VVC slower loop +1.16 (dJ +2.21 %): the rung codes 8x8 ungated |
| `rate.key_still_boost` | engine 6; HEVC 4; off at VP9 veryfast | HEVC: 6 trips its key pulse guard (11-15); VP9 veryfast key rate set screen +0.27 [-0.10, +0.60] |
| `rate.still_level_damping` | engine 0.5; 0 at HEVC, VP9 and AV1 veryfast | VP9 loop medium +0.67, slower +0.22, veryfast -0.20; AV1 veryfast loop +0.98; HEVC 11-19 pulse guard |
| `rate.period_ceiling`, `rate.prekey_quiet` | engine 1; off at VP9 veryfast | as the key rate set above |
| `persist.reuse_level_price` | VP9 medium to slower only | HEVC medium loop +0.01, AV1 medium -0.05 (neutral); VP9 medium without it +0.19 |
| `persist.reuse` | off at H.264 and AV1 veryfast and VP9 veryfast and faster (11-30); on elsewhere | HEVC faster screen stage 1 dJ +1.45 %, dCPU -3.65 %, +0.42; AV2 faster loop +0.51; VVC faster +1.01 |
| `structure.unified` | codec rows (not an engine default: `encoder/construct.rs` reads the caller's own value, 88 of 387 streams change); off at H.264, AV1 but medium, VP9 veryfast, faster and slow, AV2 faster, and each slowest rung (the second reference on every frame instead) | AV1 fast loop +0.51; H.264 medium +0.49; VP9 faster screen -0.01 [-0.55, +0.49]; AV2 faster: streams unchanged |
| `planner.rd_split_context` | on at each codec's first RD-search rung only | HEVC slower loop +0.75 (dJ +2.61 %, instructions -19.25 %); AV1 slower +0.29. Not inert with the search off: AV1 medium +0.02, HEVC medium -0.04 |
| `planner.split_selector` | engine 1; pinned 0 at HEVC slower and veryslow and the slowest rung of AV1, VP9, AV2, VVC | not yet screened there: see "Deferred" |
| `effort.regular_fraction` | 1 but HEVC fast 0.174, AV1 veryfast and faster 0, AV2 faster 0, VP9 fast 0 | HEVC fast without the overlay: loop +1.33 (instructions +9.10 %). VP9 fast: see "In the queue" |
| `quant.rd_trim` (+ `_block`) | on where the trellis is off at AV1, VP9, VVC and HEVC faster | HEVC fast screen stage 1 +0.34; H.264 veryfast loop +0.26 (instructions +3.50 %); AV2 faster -0.09 (its own coefficient trim) |
| `analysis.zero_gate_cell` | per codec: no common fast-end value | 32 in place of 64: H.264 veryfast +0.21, faster +0.37; HEVC faster +0.38, fast +0.41; AV1 veryfast +1.57. 64 at VP9 veryfast +0.93 (dJ +2.17 %), at HEVC medium +0.38. HEVC slow 0: +0.29 |
| pre-transform skip (AV1, AV2) | AV1 every frame to slow; AV2 non-base frames at faster and fast | AV2 with AV1's rule: loop +0.62 to +1.62 at every rung. AV1 with AV2's rule: see "In the queue" |

## Screened on 2026-12-03 after this file was first written

| Arm | Screen (63 clips, draw 2026-12-03) | Outcome |
|---|---|---|
| VP9 fast `effort.regular_fraction` 1 with `quant.rd_trim_block` 1 | dJ -2.92 %, dCPU +9.43 %, score -1.29 [-2.13, -0.76]; CPU check time +4.67 % against instructions +6.71 %; worse reading per clip: upper bound -0.53 | landed eb8f662d6 (the light overlay is gone at VP9 fast; the rung is about 9 % slower, 1.57x medium's speed) |
| AV1 `av1.pre_tx_skip` 0 at medium | dJ -1.37 %, dCPU +5.79 %, score -0.56 [-1.01, -0.22] | landed 3729739e7: default off, medium and slow |
| AV1 fast `av1.pre_tx_skip` 0 with `nonbase.av1.pre_tx_skip` 1 | dJ -0.60 %, dCPU +1.20 %, score -0.41 [-0.59, -0.23] | landed 3729739e7 |
| AV1 veryfast `chroma.feedback_disposable` 0 with `av1.cdef_candidate_per_layer` 1 (from the disposable-frames agent) | dJ +0.34 %, dCPU -2.53 %, score -1.12 [-1.53, -0.70]; one flagged clip on a flat curve | landed 1c676e634 |
| HEVC faster `layers.count` 2, `layers.adaptive` 0 (from the disposable-frames agent) | dJ +1.14 %, dCPU -5.67 %, score -0.60 [-1.63, +0.34], upper bound +0.37; CPU check gap 2.13; pool_dancers +18.6 %, a dark videocall clip +11.6 %; 32 of 63 clips worse than +1 % | not landed (coordinator decides) |

HEVC faster `planner.split_selector` 1: screen dJ +0.04 %, dCPU +0.00 %, score +0.04
[-0.14, +0.22] (`--unify`, upper bound +0.20): the pin is gone; HEVC now pins the selector off
only at slower and veryslow.

Still open from this group: AV1 veryfast and faster with the non-base pre-transform rule (loop
-0.32 at faster, +0.11 at veryfast; they pin the old every-frame rule).

## To redo on the single analysis path

Since 81c79b7a3 (2026-12-03) every codec and preset analyses on the reconstruction, whole frame,
on 2x2-mean levels; there is no other analysis path. Every `analysis.*` figure in this file was
measured before that and is void for adoption. Nothing below was landed; redo each on the
single path.

| Arm | Old-path figure |
|---|---|
| VP9 veryfast `analysis.zero_gate_cell` 32 | screen dJ +0.23 %, dCPU -1.49 %, score -0.39 [-0.57, -0.20] (`--unify`, passed); loop -0.56 |
| VP9 veryfast 64 | loop dJ +2.17 %, instructions -3.00 %, score +0.93; with even-row pre-analysis off (an option since removed): +0.87; worst clips two videocall (+9.61 %, +6.08 %) and one lowlight (+5.76 %) |
| VP9 faster and fast 32 in place of 64 | loop +0.13 and -0.14 (the screen was started and cancelled: no figure) |
| VVC faster 64 / 32 | loop -0.11 / -0.17 |
| 32 in place of 64 at H.264 veryfast, faster | loop +0.21, +0.37 |
| 32 in place of 64 at HEVC faster, fast; 32 at slow | loop +0.38, +0.41; +0.13 |
| HEVC medium 64; HEVC slow 0 | loop +0.38 (dJ +0.63 %); +0.29 |
| AV1 veryfast 32 in place of 64; AV1 medium 32 | loop +1.57 (instructions +2.44 %); -0.00 |
| VP9 medium 32; AV2 medium 32; VVC fast 32 | loop -0.14; -0.19; -0.29 |

## Deferred (not run; the fast-loop figures are the only evidence)

| Arm | Fast loop | Why deferred |
|---|---|---|
| `planner.split_selector` 1 at AV1 slower | dJ +0.08 %, instructions -2.64 %, score -0.13 [-0.49, +0.26] | a slowest-rung screen is 45 to 60 min on two timing cores; run it `--stage1-only` first |
| the same at VP9 slower | dJ -0.21 %, instructions -5.95 %, score -0.71 [-1.14, -0.32] | as above |
| the same at AV2 slower | dJ -0.03 %, instructions -5.28 %, score -0.32 [-0.74, +0.20] | as above |
| the same at HEVC slower | dJ +0.15 %, instructions -1.33 %, score +0.02 [-0.20, +0.25] | as above |
| the same at HEVC veryslow | dJ +0.12 %, instructions -5.51 %, score -0.68 [-1.28, -0.09] | as above |
| the same at VVC veryslow | dJ -0.14 %, instructions -3.60 %, score -0.44 [-0.86, -0.06] | as above |
| `structure.inherited_depth` 1 at VP9 fast | dJ -0.06 %, score -0.06 [-0.55, +0.43] (veryfast +0.13) | low value: neutral in the loop |
| `structure.inherited_depth` 1 at AV2 faster | dJ -0.08 %, score -0.08 [-0.35, +0.12]; screen stage 1 dJ +0.00 %, time +2.18 % against instructions 0.00 %: no verdict | needs one re-run on a quiet machine |

If the six selector screens pass, the pins and the `slowest`-rung exception go and
`planner.split_selector` has no pin anywhere but the layered files.

## Left as found, with the reason

- The HEVC `analysis.zero_gate_cell` ladder (64 64 0 64 0 0) and VVC's (0 everywhere) stay
  checkerboards with figures: every uniform alternative tried lost or was neutral in the loop.
- `rate.cadence_startup_period` 8 stays pinned at the AV1, VP9 and AV2 fast rungs although it
  equals the engine default: those codecs' fixed-QP profile sets 0 beneath the preset.
- About 75 pins equal to their inherited value remain on purpose: fixed-QP-profile names,
  `layers.*`, `resolution.adaptive`, and the levers other agents were changing
  (`decision.static_skip`, `decision.static_zero_vector`, the intra gate, the sub-pel search).
  The count was taken before 81c79b7a3, which removed every pin of the analysis-path
  parameters it deleted; it has not been re-counted.
- `av1.pre_tx_luma_dominant` 1 and `av1.pre_tx_texture_scale` 8 equal AV2's at every rung but are
  two registered codec parameters: making them one engine parameter is a rename across both
  backends (sharing work, not done here).
- A defect seen and not fixed: with `planner.fine_floor_*` set, H.264 spends +1.54 %
  instructions for unchanged streams.

## Dormant parameters (clean-up, 2026-12-03)

Owner: "delete them if they seem to have no forward value". Source list: the 187 dormant rows
of [the re-fit inventory](../analysis/offline-refit-inventory-2026-12-03.md) appendix A, each
checked against every codec's `DEFAULT_PARAMS` (role prefixes included), every preset file
(`key.` / `light.` / `nonbase.` folded), `eval/preset_candidates`, the still-camera set, tests,
tune spaces, the ideas ledger by exact name, `refit_targets.py` and the analysis+skip design
(`work/analysis-design`). Each deletion is exact (identical streams): one commit per area.

**Not dormant after all** (inventory rows corrected): `h264.intra8x8_rd_candidates`
(`key.` 3 on slow, 5 on slower), `hevc.inter_intra_dc_only` (`light.` 1 on hevc fast),
`decision.noise_skip`, `rate.skip_budget` and `planner.noise_split` (the still-camera set),
`h264.deblock_alpha_offset`, `h264.deblock_beta_offset`, `h264.trellis_i8x8` (K1's `key.`
values) and `av2.dc_rounding_delta_q7` (`key.` 8 in AV2's `DEFAULT_PARAMS`).

### Deleted: 61 registered parameters (57 dormant, 4 companions that only qualified them)

| Area | Parameters | Code removed | Ledger |
|---|---|---|---|
| filter effort, final stage | `filter.deblock_skip_proxy`, `filter.cdef_reuse_proxy` (+ `filter.cdef_max_reuse`), `decision.final_price_min_lambdas` | the proxy test, CDEF-reuse counter, `Classifier::frame_proxy` | rejected: CBR L1 +3.01 %, +8.2 |
| planner | `planner.rd_split_{deepen,merge}_shift_*` (11), `rd_split_merge_skipped`, `key_rd_merge_margin`, `intra_flat_stop`, `fine_floor_static` | `ContextShift`, node features, the leaf tally and its trial bookkeeping | never screened alone; held at +14 % CPU; flat stop VAL +0.2 % worse |
| key interval | `effort.key_regular_fraction_ln_interval`, `planner.key_rd_margin_ln_interval`, `rate.key_boost_ln_interval`, `rate.key_level_finer_ln_interval` | `key_search_params`, `key_effort_params`, `KeyIntervalTerms` | tuner rows only |
| rate control | `rate.first_key_full_motion`, `_fixed_camera`, `first_key_refine_cap_ref`, `key_repay_still_seconds` (+ `_full`), `startup_temporal_ref` | first-key ease-in, `first_key_cut_qp`, the still repay blend and first-key re-plan, the frame-1 temporal scale | held +0.06; rejected 12-02 (+0.17/+0.10); removed in the 11-29 wide re-check |
| quantiser, references, filter usage | `quant.rd_trim_chroma`, `quant.rd_trim_csf`, `refs.second_hold_engage`, `filter.usage_off_runs` | AV1's inter chroma trim, the trim's CSF tilt, the hold's engage state, the off-run condition | held L1 -0.15 [-0.58,+0.22]; VP9 +0.64; superseded (audit) |
| H.264 | `split_refine_mv16`, `inter_intra_dc_only`, `subpel_skip_lambda`, `skip_pred_sad`, `trellis_i16x16`, `deblock_beta_offset_qp_from` | `skip_pred.rs`, DC-only intra path, neighbour SAD table | rejected (+4.9 % CPU for 0.0; +0.34 %; +0.19 %); superseded (audit) |
| HEVC, VVC | `hevc.deblock_beta_offset`, `hevc.deblock_tc_offset`, `vvc.deblock_beta_offset`, `vvc.deblock_tc_offset`, `hevc.inter_intra_smooth`, `hevc.inter_tu_split_min_cost` | smooth P intra and its scratch, the TU detail gate | rejected (+0.31 % J; +0.03 at k 0.6); tuner only |
| VP9 | `high_precision_qindex`, `filter_sharpness`, `chroma_delta_q_coarse` (+ `_start`, `_end`) | the gates (1/8 vectors stay for random decisions) | rejected +1.4 / +1.7 %; superseded (audit) |
| AV1 | `coeff_rate_linear`, `key_linear_rate_eob_share`, `inter_tx_split_concentration`, `keyframe_mode_tx_type`, `loop_filter_sharpness`, `cdef_local_strong_variance_min` | `cdef::picture_variance`, `CoeffCdfs::linear_bits`, `error_concentrated` | rejected (+1.04 % J; V1 +1.85..+2.37); held J +0.3; superseded (audit) |
| AV2 | `estimate_adaptation`, `large_tx_rounding_delta_q7`, `deblock_delta`, `intra_layouts_per_candidate`, `key_plan_chroma` | `EstimateModels::Adapting`, `DeblockParams::with_delta` | rejected; +0.5 % at +21 %; superseded (audit) |

Tune spaces that held only these were deleted (`context-shift*`, `spsa-pilot-hevc-slow*`);
the others lost their lines. Dated analysis docs keep their mentions as history; the handoffs
carry a "Removed 2026-12-03" note.

### Kept dormant, with the reason

| Reason | Parameters |
|---|---|
| Not tuning: product, debug, conformance (17) | `av1.frame_ids`, `debug.*` (4), `grain.enable`, `grain.chroma`, `h264.cavlc`, `hold.code_skip`, `ltr.interval`, `rate.constant_qp`, `rate.fixed_qp_key_ln_interval`, `rate.fixed_qp_profile`, `rate.loss_aware`, `rate.loss_rate`, `refresh.period`, `scene.detect` (deprecated 2026-12-04, no effect) |
| Product options and decoder coverage | `rate.first_key_lookahead`, `rate.first_key_lookahead_off` (benchmark conditions), `rate.key_hold_still` (owner: a buffer option), `psy.rd_strength` (`--psy-rd`), `rate.aq_strength`, `av1.segment_qp`, `av1.cdef_uv_search_primary` (delta-QP / segment / chroma-CDEF syntax in the decoder tests), `planner.key_shape_ratio` (landing conformance) |
| Owner keep list (12-02) | VVC tools: `affine`, `cclm`, `mts`, `mts_predicted`, `mtt`, `intra_mtt`, `lfnst`, `mip`, `dep_quant`, `dep_quant_decide`, `isp_inter`, `sao_band`, `shape_inherited_modes`, `split_inherited_modes`, `trial_full_intra`; `av1.local_warp*` (3); `av2.ccso`, `av2.cfl`, `av2.interp_switchable`; `decision.bi_pair*` (3) and `hevc.b_slice_min_share`; `decision.psy_strength`; `planner.flip_tree`, `planner.flip_direction`; the learned terms `planner.rd_split_stop_net_*` (9) (`analysis.zero_gate_net_*` (9): no longer on this list, owner decision 2026-12-04; deleted by the source-history removal, step 2: weight 0 on every preset, it read the delayed source's scene grid); the linear stop `planner.rd_split_stop_*` (11) |
| In flight | `analysis.hme_level1_max_variance`, `analysis.window_exit_sad_per_pixel` (`motion.rs`; the analysis+skip design removes them); `layers.propagation_gate`, `layers.adaptive_min_quantizer`, `layers.adaptive_min_still`; `planner.leaf_bits`, `planner.fine_floor_residual`, `planner.inter_floor_motion_gate` (re-fit); `planner.rd_split_deepen_residual` (read by `labels.rs`), `planner.rd_split_margin` (`partition_plan.rs`, NN dataset); `rate.first_key_model` (owner) |
| Being re-validated on whole-pool encodes | `planner.key_rd_leaf_first`, `decision.intra_gate_lambdas`, `planner.rd_split_tail_satd`, `vvc.pairwise_merge_sure_ratio`, `h264.trellis_intra_final`, `av2.tcq_prune_bits` |
| Unsure (20; listed for the owner) | `decision.analysis_zero_prune`, `decision.noise_skip_still_translation`, `effort.key_regular_proxy`, `planner.key_rd_shape_min_cost`, `planner.split_selector_d_*` (10), `rate.quality_floor_cadence` (`rate.noise_floor_scale` deleted 2026-12-04, owner decision: source-history removal step 2), `rate.window_seconds`, `rate.window_keys`, `vvc.key_qp_offset_delta`, `vvc.chroma_rd_candidates`, `vvc.isp_residual_gate` |
| Later pass (code in a file other agents were editing) | `refs.second_hold_min_share`: its usage count is saved and restored by the label dump (`rd_split/label_dump.rs`); the RD search's `merge_margin` field, now always `margin`, is set by the same file |
