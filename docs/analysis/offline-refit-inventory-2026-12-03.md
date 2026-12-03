# Offline re-fit: the tuning surface, its ground truths and the re-optimise procedure (2026-12-03)

Owner, 2026-12-03: "anything like this we can 'optimize' with stats captured from a 'huge set' is
WAY better than the current approach which seems to be mainly randomly changing with a 'guess' and
then an incredibly slow and expensive check. In an ideal world we would have a set of stuff we can
cheaply 're-optimize' offline when we make significant changes".

This note inventories every tuned value, says which ones have an observable ground truth, which
captures would cover them, and proposes the one procedure that re-fits them after a significant
change. It is a plan: no code and no measurement was made for it. Facts are from the code and docs
of main abf1a59fe and branch `work/skip-analysis` (914530d5c); where a value's origin is not written
down it says "unknown".

## 0. Summary

**The surface.** 846 registered parameters (`nanocodec params`): 475 engine, 371 codec-local. 41
are not tuning (debug, syntax, product modes). 187 are dormant (default 0 and no preset sets them:
off switches and unused linear-shift and network terms).

> **Update 2026-12-03 (dormant clean-up, `docs/handoff/uniform-settings.md` "Dormant
> parameters").** Nine of the 187 rows were not dormant: `h264.intra8x8_rd_candidates`,
> `hevc.inter_intra_dc_only` (role-prefixed preset values), `decision.noise_skip`,
> `rate.skip_budget`, `planner.noise_split` (the still-camera set), `h264.deblock_alpha_offset`,
> `h264.deblock_beta_offset`, `h264.trellis_i8x8` and `av2.dc_rounding_delta_q7` (`key.` values
> in `DEFAULT_PARAMS`); their rows below are corrected. Of the other 178, 57 were deleted (with 4
> companion parameters: 61 registered parameters in all; their rows are struck through below);
> 121 stay dormant, each with its reason in that handoff. The class tables and counts in this
> section are as of abf1a59fe and were not recomputed. On top of these are 258 unregistered float
constants in nc-encoder and nc-analysis (67 units or mathematics) and the codecs' own lambda bases.

| class | registered (live / dormant) | engine | codec-local | unregistered constants (rule-assigned) |
|---|--:|--:|--:|--:|
| A: forecast or classifier with an observable ground truth | 323 (231 / 92) | 217 | 106 | 60 |
| B: speed/quality trade; ranks offline once per-candidate outcomes are captured | 314 (268 / 46) | 91 | 223 | 19 |
| C: closed loop; needs real encodes per value | 168 (136 / 32) | 129 | 39 | 112 |
| N: not tuning surface | 41 (24 / 17) | 38 | 3 | 67 |

So **about three quarters of the registered surface (637 of 805 tuning parameters) is A or B**, and
of the live surface 499 of 635. Most C parameters are rate control, structure and cadence (67 of the
104 `rate.*` keys, all of `structure.*`, `resolution.*`, the spatial rate shares) plus the
codecs' syntax-level quantizer offsets and loop-filter strengths.

How the current values were arrived at (from comments, docs and the ledger): 388 parameters were
touched by the 2026-11-11..13 Optuna studies (`nceval.tune`, fixed TRAIN-style clip sets that the
project later found it had overfit to; e.g. `decision.lambda_scale` H.264 0.6625,
`planner.lambda_scale` HEVC 2.58125, `av2.lambda_per_step_squared` 0.125 are their outputs); 192
carry a screen figure, 39 say "fitted"; 48 are a reference encoder's value; **229 live tuning parameters
say nothing about their origin ("unknown")**, 71 of them class A.

**Top ten class-A items by expected value** (reasons in section 2):

1. Layer propagation's forecast: `layers.propagation_memory`, `layers.propagation_gate`,
   `NOISE_QUANTILE`, `GATE_MEMORY`, `MIN_INTRA_PER_SAMPLE` and the `LUMA_SAD_PER_LEVEL_SAD` = 4 read
   (and then `layers.propagation` strength, C), against the realised reuse: stale three times today.
2. Lambda calibration: the codec bases (H.264 0.85, HEVC/VVC 0.57, AV1/AV2 0.135, VP9 0.09) times
   `decision.lambda_scale`, `planner.lambda_scale`, `quant.trellis_lambda_scale` and the per-tool
   scales, against the measured slope of the benchmark's J over rate (today: undervalued 2-3x in one
   case).
3. The scene-level structure limits: `layers.adaptive_max_*` (compensable 0.40, camera 2 / 16,
   static 0.68, noise residual 1.3, noisy-still compensable 0.03), `rate.cadence_max_*`, the static
   rule's `16 clamp(3.0 x 1.128 sigma_L, 1, 10)`, against which structure actually wins per window.
4. The analysis zero-vector gates and search windows: `analysis.static_sad_per_pixel`,
   `one_position_sad_per_pixel`, `skip_hme_sad_per_pixel`, `zero_gate_cell`, `window_half_*`,
   `hme_range_*`, `quadrant_min_sad_per_pixel`, `window_exit_*`, against the MV oracle (exists).
5. The skip test and the static test: `decision.early_skip`, `decision.static_skip`(+ chroma scale),
   `static_test::GATE_ACCEPT_BOUNDS`, `decision.noise_skip` and its constants, against the full
   path's coding of the same block (H.264 records exist).
6. The partition planner's cost model: `planner.lambda_scale`, `split_rate_factor`, `bias_*`,
   `dc_bits`, `leaf_bits`, `distortion_cap_per_lambda`, `intra_bias`, `rect_bias`, and the fitted
   `planner.split_selector` coefficients, against the coded cost of leaf vs split.
7. Mode-cost estimates against the bits actually spent: `decision.new_rate_scale`,
   `intra_direction_bits`, `quant.rd_trim_interior_*bits`, `vp9.residual_bits_per_level`,
   `av1.intra_rate_scale`, `av1.transform_rd_rate_scale`, `av2.coeff_trim_rate_scale`.
8. Rate-control's predictions: the first-key size model (`rate.first_key_*` model terms,
   `first_key_model.rs`, `bpp_curve.rs`), `rate.recode_first_exponent`, `rate.in_frame_exponent`,
   `rate.in_frame_history`, `rate.level_hint_weight`, `rate.scene_hint_ratio`, against
   `predicted_bits` vs bytes already in `--rate-log`.
9. The mode-decision trial gates: intra gate (`decision.intra_gate_*`), sub-sample seed and skip
   gates (`codec_subpel_seed_lambdas`, `skip_no_refine_lambdas` and their shift terms),
   `exact_rank_margin`, `final_*` margins, `refs.second_*_margin`: fit_gate's per-trial form.
10. Noise and stillness: the noise estimate (`noise.rs` constants), `still.min_run`, `still.guard`,
    `scene.cut_ratio`, `scene.history_ratio`, against what is later coded as unchanged / a cut.

**Build order** (section 3.4): (1) the shared re-fit runner and the pool split on top of fit_gate
and pool_ab; (2) propagation forecast vs realised reuse; (3) scene/structure limits vs structure
labels; (4) zero-vector gates and windows vs the MV oracle; (5) lambda vs measured slope with the
mode-cost estimates; then the skip test (records exist), the planner cost model and the trial gates.

## 1. Classes and how the rows were made

- **A** (forecast or classifier with an observable ground truth): the parameter sets a threshold,
  weight or scale on a prediction of something the encoder can later observe for the same block or
  frame: future reuse, the oracle vector, whether the full path codes a skip or a zero residual, the
  bits a decision actually cost, the measured RD slope, which structure wins on a window. Fit once
  from captured statistics, no encode per candidate value. Gates on a trial whose outcome is
  recorded (fit_gate's `J lost + k x trial CPU`) are A: the ground truth is "the trial would have
  won", the objective adds the trial's priced CPU.
- **B** (pure trade, no ground truth but the front): how many candidates, how deep, which tool
  runs, how often a search repeats. Ranked offline if each candidate's outcome (J and time) is
  captured once per block (`--label-tool`, the node table, `--filter-stats`); what has to be
  captured is named per family. Frame-level filters and anything changing a reference keep a
  second-order effect the capture cannot see: confirm by one pool A/B.
- **C** (closed loop): the value changes what later frames see (rate control, the QP ladder and
  cadence, structure switches, quantizer offsets, loop-filter strength, psy weights scored by a
  global metric). Needs whole-pool real encodes per value; how few is given per family.
- **N**: debug, syntax or product modes (spatial layers, loss-aware RC, intra refresh, LTR,
  fixed-QP-only keys, film grain, `stream.encoder_info`): not tuned against the front.

Rows: Appendix A (every registered parameter: default, range, file:line, every preset or
`DEFAULT_PARAMS` value that differs from the engine default, derivation, ledger rows, class).
Appendix B (unregistered float constants). The class of each row is assigned by a stated rule per
family (section 2) and was hand-checked for the engine groups and for each codec's list; a reader
who disagrees with a row should change the rule, not the row.

## 2. The inventory by family

Each row: what it decides, who sets non-defaults (Appendix A has every value), how it was derived,
class, the ground truth and the capture (dataset ids are section 3).

### 2.1 Analysis (nc-analysis, `analysis.*`, `still.*`, scene)

| family | parameters (where) | decides | non-default settings | derived | C | ground truth / dataset |
|---|---|---|---|---|---|---|
| Zero-vector gates | `analysis.static_sad_per_pixel` 0.5, `one_position_sad_per_pixel` 0.833, `skip_hme_sad_per_pixel` 1.5 (`params/analysis.rs:66-70`; constants `nc_analysis::motion::*_SAD_PER_SAMPLE`) | which search path a superblock takes (static, one position, window at zero, hierarchical) | H.264 DEF 0 / 0 / 0, H.264 veryfast skip-HME 3.5, VP9 veryfast 7.5, VP9 slower 0 | earlier luma values (1, 4/3, 2) re-expressed at the level 2026-12-03 (X - 1/2); before that tuner rows (x166-x868) and engine-cpu callgrind | A | oracle "the zero / one position / window is enough" per block: **D2 (MV oracle, exists)**. Today's figures: static check covers 28 % of blocks at 80 % precision; neighbours-agree 49 % at 86 % |
| Zero-gate shape | `zero_gate_cell` (64 / 32 / 8 / 0), `zero_gate_shift_{bias,nonbase,lambda,noise,neighbour_mv}`, `zero_gate_net_*` (9 terms, network off) | what the gates judge (superblock average vs worst cell) and per-frame scaling | per codec checkerboard (HEVC 64 64 0 64 0 0, VVC 0) | screens on the source path, void since 81c79b7a3 (uniform-settings.md "To redo") | A | D2: the oracle's per-16x16 best within radius r for the cell choice |
| Search reach | `window_half_width` 4, `window_half_height` 1, `hme_range_x` 16, `hme_range_y` 4, `hme_level1`, `hme_level1_max_variance`, `mixed_motion`, `quadrant_min_sad_per_pixel` 3.5, `window_exit_sad_per_pixel` + 4 shifts | how far and where the full-pel and HME searches look | H.264 fast/faster 3, veryfast 2 (nonbase 1); `hme_range_x` 8 at H.264 / VP9 veryfast; quadrant 0 on fast rungs; window-exit shift terms fitted at H.264 / HEVC / VVC medium | SVT M12 defaults; engine-cpu callgrind (2026-11-09); quadrant screened 2026-12-02 | A (the two on/off flags B) | D2: `within[8,9]` = best SAD within radius 0..128 of each free candidate; radius 2 around the best free predictor is enough on 71 % of distance-1 blocks. Limit: SAD-only oracle, no bits |
| Static rule and noise | static rule `L <= 16 clamp(3.0 x 1.128 sigma_L, 1, 10)` (`static_level_limit`), `noise.rs` (7 constants: flatness, first-frame guess, smoothing), `LUMA_SIGMA_PER_LEVEL_SIGMA`, `still.min_run` 8, `still.guard` 1 | which blocks are static; the frame's noise sigma | none | static rule: 3.8 M cells, `4 L <= T` false static 14.0 % / missed 0.04 %, `6 L` 4.15 / 3.95 (design-decisions §3), not changed until the noise estimate is fixed; still.*: TRAIN classifier validation 2026-11-09 | A | static: the block is later coded as a zero-vector skip / unchanged over the next frames (D1, D3); noise: the coded residual of blocks the encoder codes as unchanged, and `residual_sigma` in the rate log |
| Scene cut | `scene.cut_ratio` 1.8, `history_ratio` 3, `min_key_interval` 8 (`params.rs:427`), `scene.rs` constants | key at a cut (detect is off in every preset) | none | unknown | A (detect N) | intra cost < inter cost of the frame, from the rate log of an encode with keys forced at candidates (D6) |
| Camera fit | `global.rs` 3 constants, `structure.rs TREND_WEIGHT` 0.1 | camera motion and its trend | none | `TREND_WEIGHT`: separated classes on TRAIN (`static_meva_hospital`) | A | camera motion vs the coded vectors' global fit (D2 records hold the camera vector per superblock) |

### 2.2 Lambda and cost models (the multipliers the decisions use)

Where lambda is set: H.264 `LAMBDA_SCALE` 0.85 (`nc-h264/src/backend.rs:345`, "the reference
encoder's", JM's `0.85 x 2^((QP-12)/3)`) with `INTRA_4X4_LAMBDA_RATIO` 2.5 (`:59`); HEVC
`LAMBDA_AT_QP12` 0.57 (`nc-hevc/src/backend.rs:127`, HM's model) times `hevc.lambda_scale`; VVC
0.57 (`nc-vvc/src/backend.rs:274`, `recon.rs:799`); AV1 `av1.lambda_per_step_squared` 0.135
(`nc-av1/src/backend.rs:429`, comment: "the old H.264-derived 0.135 ... needs separate auditing"),
AV2 0.135 (DEF 0.125, tuner), VP9 0.09 (DEF 0.1006; doc: "TRAIN screen"). Multipliers:
`decision.lambda_scale` (H.264 DEF 0.6625, VVC DEF 0.9125, fast/faster 0.8: tuner values),
`planner.lambda_scale` 2 (HEVC DEF 2.58125, faster 3.163, VP9 DEF 2.379, AV2 2.58125, VVC 4),
`decision.base_lambda_scale` (C, unset), `quant.trellis_lambda_scale` (H.264 1.3, AV1 0.8, VP9
1.139), `quant.rd_trim_lambda_scale`, `quant.trellis_key_lambda_scale`,
`h264.trellis_intra_lambda_ratio`, `vvc.{dep_quant,cclm,lfnst,mts,alf,sao_luma}_lambda_scale`,
`hevc.sao_luma_lambda_scale`, `av1.restoration_lambda_scale`, AV1 `PLANNED_LAMBDA_SCALE` 4.0
(`nc-av1/src/backend.rs:1603`), psy `LAMBDA_SCALE_MIN/MAX` 0.5 / 2 (`psy.rs:26`),
`rate.first_key_refine_lambda_scale` 0.7. Chroma: HEVC/VVC weigh chroma error by HM's
`2^((QpY-QpC)/3)` (about 2), while the PSNR-YUV third alone values it at 3.3-6.7 at the pool's
chroma gaps (rate-scaling-audit-2026-11-28 §"Offset or RD handling").

| family | decides | derived | C | ground truth / dataset |
|---|---|---|---|---|
| Codec lambda bases and `decision.lambda_scale` | the distortion/bits exchange of every mode decision | references (JM, HM) and the tuner; unknown for AV1's 0.135 | A | the measured slope dJ/dR at the operating point: per clip, frame type and rung, two `--qp-replay` codings at QP +-1 (or the neighbouring ladder rates) give d(error)/d(bits) in SSE and, scored, in J (**D5**). One agent measured the encoder's lambda undervaluing error 2-3x against that slope today in one case (coordinator's report; not yet written up) |
| Planner cost model: `planner.lambda_scale`, `split_rate_factor` 2, `bias_base` 1100, `bias_q_slope`, `bias_min/max`, `dc_bits` 4, `leaf_bits`, `distortion_cap_per_lambda`, `high_8x8_cost_variance`, `intra_bias`, `rect_bias`, `key_shape_ratio`, `intra_flat_stop` | the planned partition (leaf vs split) | tuner (bias_base x1199 rows) and screens; SVT-style ‰ biases | A | the coded cost of leaf vs split for the same node: the label dump's node table records every searched candidate's coded cost (`--label-dump`, `rd_split` on in the capture) (**D4**) |
| Split selector: `planner.split_selector` + scale + 10 `split_selector_d_*` (`split_selector.rs`, 11 constants) | per-node bias shift from residual, quadrant gain, vector distance | "fitted" offline (2026-11 split-selector fit); on everywhere but slowest / layered | A (switch B) | D4: did the split win |
| Fine floor and depth removal: `planner.fine_floor_*` (5), `inter_floor_*` (2), `depth_removal_*` (4) | whether 8x8 / 16x16 leaves are planned | fine floor fitted (logistic), depth removal tuner | A | D4 |
| Mode-cost estimates: `decision.new_rate_scale`, `intra_direction_bits` 3, `quant.rd_trim_interior_bits` / `_hf_bits`, `vp9.residual_bits_per_level`, `av1.intra_rate_scale`, `av1.transform_rd_rate_scale`, `av1.transform_rd_gain_scale`, `av2.coeff_trim_rate_scale` (+ chroma), `av1.key_linear_rate_eob_share` | the bits a candidate is assumed to cost | mostly tuner / unknown | A | estimated vs entropy-coded bits per leaf (D4: add the estimate columns where the leaf table lacks them) |
| Dead-zone rounding: `*_rounding`, `*_rounding_q7`, `inter_rounding_divisor`, `pre_transform_zero_scale`, `inter_zero_*_scale` (all codecs) | quantizer dead zones and zero-block shortcuts | references (HM, SVT) and tuner | A | the trellis' / RDOQ's level choice on the same coefficients (D4 with the trellis on in the capture) |
| Chroma weight: `chroma.gap_slope`, `gap_pivot`, `weight_adapt`, `vp9/av2.chroma_delta_gap_*`, `vp9.chroma_sse_weight`, `av2.chroma_distortion_weight` | chroma error's weight in decisions | tuner / unknown | A | the marginal J worth of chroma SSE vs luma SSE: PSNR-YUV's (4/6) MSE_Y/MSE_C per frame plus VMAF/MS-SSIM scored slopes (D5) |

### 2.3 Mode decision (`decision.*`, `quant.*`, `refs.*`, `gate.*`, codec-local gates)

| family | parameters | derived | C | ground truth / dataset |
|---|---|---|---|---|
| Skip test | `decision.early_skip` (HEVC fast, faster 1), `static_skip` (H.264 DEF 1), `static_skip_chroma_scale`, `static_zero_vector`, `static_test.rs` (`GATE_ACCEPT_BOUNDS` 2, DC gains), `av2.skip_estimate` 4, `hevc.early_merge_lambdas`, `vp9.nonrd_skip_scale` | offline replay (`fit_gate --decision static`, 5 clips x 2 rates; `eval/configs/static_test_fit.json`), screens | A | full path's coding of the same block with the test off: **D1** (H.264 whole pool exists; other codecs to capture). Known limit: the per-block replay predicts CPU (rank r 0.82-0.93) but not quality (r 0.1-0.3) because a skip's effect on later frames is not in a single-frame record; quality is confirmed by pool_ab |
| Noise skip | `decision.noise_skip` (unset), `noise_skip_chroma_ratio`, `noise_skip_still_translation`, `noise_skip.rs` (`CODABLE_STEPS_PER_SIGMA` 16, `MIN_SIGMA` 0.5, `CAP_TO_MEDIAN` 6, `MAX_STILL_CAMERA_SAMPLES` 0.5) | single-clip anecdotes in comments | A | D1 (same columns) |
| Intra trial gate | `decision.intra_gate_variance` 64 (H.264 16, HEVC 0, VP9 6.857, VVC slower 59 ...), `intra_gate_lambdas`, `intra_split_lambdas`, `intra_split_key_scale`, `intra_test_dc`, `intra_directional_dc_ratio`, `final_intra_*`, `cu_price_intra_lambdas`, `h264.intra*_gate_satd`, `vvc.coarse_intra_dense_share`, `av1.keyframe_flat_gate*`, `av2.intra_flat_gate*` | tuner (x2197) and screens; fit_gate's `intra` decision exists (2026-12-02) | A | `--label-intra-trials` prices every leaf's intra trial: **D3** |
| Sub-sample gates | `codec_subpel_seed_lambdas` (per codec values 0-0.3), `skip_no_refine_lambdas` + 4 shifts, `subpel_seed_shift_*` (6), `winner_refine_gate_scale`, `refine_cheap_min_lambdas`, `codec_fullpel_probe_min_lambdas`, `exact_rank_margin`, `subpel_*_bias` (3), `subpel_walk_max_noise_sigma`, `h264.subpel_skip_*` | tuner (x3316) | A | the refinement's outcome per leaf (did the moved vector win): D3 with the refinement forced open (label column to add) |
| Candidate counts and tools | `max_cheap_vectors`, `exact_finalists`, `winner_walk_*`, `subpel_walk`, `bi_pair*`, `final_stage`, `second_reference`, `refs.second`, `refs.second_full`, `distortion_row_step`, `quant.trellis`, `trellis_states`, `rd_trim*` switches | screens, references | B | per-superblock J and time with the alternative on (`--label-tool NAME:PARAM=VALUE`, sb/tool_cost, sb/tool_ns): **D7** |
| Transform / tool gates (codec-local) | e.g. `gate.tx_split_*`, `gate.partial_transform_min_quantizer`, `gate.interp_search_max_gain`, `av1.pre_tx_skip_energy`/`_rd`, `av1.inter_tx_split_energy`, `vvc.mts_min_levels`, `vvc.lfnst_min_levels`, `vvc.affine_*_gate`, `vvc.isp_residual_gate`, `vvc.pairwise_merge_sure_ratio`, `hevc.intra_tu_split_min_cost` | screens, tuner, unknown | A | whether the gated trial wins, per block (D7 with the gate open, or new fit_gate decisions) |
| Psy | `decision.psy_strength`, `ssim_rd_strength`, `bi_pair_psy`, `psy.rd_strength`, `quant.*_csf` | screens | C | VMAF / MS-SSIM are frame-global: whole-pool encodes per value (2-3 values, one pool_ab each) |

### 2.4 Partition search (`planner.rd_split_*`, `key_rd_*`)

- A (45 live or dormant terms): `rd_split_margin`, `_context`, `deepen/merge_context`, the 11
  `deepen/merge_shift_*`, the 20 `stop_*` terms (12 of them a stop network, off), `tt_margin`,
  `key_rd_margin`, `merge_margin`, `margin_ln_interval`, `shape_min_cost`: each gates a trial whose
  outcome the node table records (**D4**, with the RD search on and the gates open).
- B: `rd_split`, `rd_split_deeper/shallower/shapes/frame_period/skip_exit/merge_skipped/tail_satd`,
  `key_rd_split/shapes/deeper/shallower/leaf_first`, `inter_min_log2`, `intra_min_log2`,
  `rect_*` sizes, `flip_*`, `zero_out_gate`: D4 records every candidate's coded cost and time, so
  "what if depth were one less" is a replay over the recorded nodes. Note `rd_split_context`'s
  loop result (HEVC slower +0.75) is the kind a replay can reproduce before a screen.

### 2.5 Temporal structure, layers, propagation and reuse

| family | parameters | derived | C | ground truth / dataset |
|---|---|---|---|---|
| Propagation forecast | `layers.propagation_memory` 0.5, `layers.propagation_gate` (0 = no gate), `layer_propagation.rs` `NOISE_QUANTILE` 0.25 (bodycam_airport probe), `GATE_MEMORY` 0.75, `MIN_INTRA_PER_SAMPLE` 1, `MIN_WARP_WEIGHT` 0.5, intra estimate `2/pi`, `input_moments::LUMA_SAD_PER_LEVEL_SAD` 4 (owner's ruling: one constant, no re-fit) | unknown (memory, gate); single-clip probes | A | the realised reuse of each T0 cell by the frames of the next period: the module already computes the measured propagation one period late for its gate; better still the coded decisions' reuse (coded vectors and modes of the later frames). **D8, the dump in progress.** Evidence of staleness: on chad (AV1 slow) the still textured blocks read as not reused and coded coarse; on drone_c004 the zero-vector cells' SAD read x1.38 (un-reused 0.083 -> 0.111, offset 0.39 -> 0.53 QP); `4 L` feed candidate AV1 slower dJ -0.29 % |
| Propagation strength | `layers.propagation` (on at HEVC slow, veryslow; AV1 faster, slow, slower; AV2 and VVC DEF; off at VVC faster/fast/slower/veryslow, AV2 fast/faster), `_flat`, `_prekey`, `_grid` | screens | C (grid B) | once the forecast is calibrated, the offset that a calibrated forecast warrants follows the MB-tree/TPL argument (the module doc), so the strength should come out near 1 and needs two or three pool_ab values, not a search |
| Reuse term | `persist.reuse` (off at H.264 / AV1 veryfast, VP9 veryfast / faster), `reuse_keys`, `reuse_level_price`; `reuse.rs` 12 constants (`REUSE_QP_PER_OCTAVE` derived; `TOLERANCE_SIGMAS` 3, `MEASURE_PERIOD` 4, `MAX_HOLD_OFFSET` 12) | screens; constants mostly derived from quantizer theory, the tolerance and hold limit unknown | C (switches), A (forecast constants) | D8: the same realised-reuse target |
| Adaptive layering limits | `layers.adaptive_max_camera_motion` 2 (H.264 16, AV1 veryfast 64), `_max_compensable` 0.4 (H.264 1, AV1 fast rungs 1), `_max_static` 1 (H.264 and AV1 faster 0.68), `_max_noise_residual` 1.3, `_noise_compensable` 0.03, `_max_camera_jitter`, `_max_repeat_share`, `_min_still`, `_max_inheritance_loss`, `_deep_max_camera_motion`; `rate.cadence_max_camera_motion` 2, `_max_compensable` 0.4 | fitted 2026-11-11 on 44 `layergate_fit` clips (labels: J of L1T3 / L1T2 / flat per clip, LOO); re-derived on the 29 fit clips at each analysis change (0.68 -> 0.40; 0.2 -> 0.03) by keeping every clip on its side | A | which structure wins per window: labels from encoding each pool clip window flat and layered once (**D6**). Today's re-derivation kept the old labels' sides; the labels themselves date from 2026-11-11 on H.264 Faster |
| Layer ladder and cadence | `layers.cbr_base_step_ratio` 0.35, `_two` 0.5, `cbr_middle_step_ratio` 0.7, `rate.cadence_period` 4, `cadence_base_boost` 3, `cadence_leaf_penalty`, `cadence_startup_*`, `structure.*` (inherited depth curve), `decision.base_period`, `base_lambda_scale` | SVT flat IPP (period 4), tuner, unknown | C | closed loop; once D8 exists the T0 step ratio has the same TPL-style prediction as propagation (A-candidate). Until then 2-3 pool_ab values per change |

### 2.6 Rate control and key frames (`rate.*`, `hold.*`, `resolution.*`)

- A (23): the first-key model (`first_key_model`, `room_aim`, `trigger`, `bits_per_pixel`,
  `first_key_model.rs`, `bpp_curve.rs`), the re-code slope (`recode_first_exponent` 3, `recode_fill`),
  in-frame control (`in_frame_exponent`, `in_frame_history`, `in_frame_aim`), the hint model
  (`level_hint_weight`, `scene_hint_ratio`, `startup_temporal_ref`), the first-key refinement's
  weight curves (`first_key_refine_from/full/mv_*/cam_*`), the still-share curve
  (`key_repay_still_from/full`), `first_key_full_motion`. Ground truth: `predicted_bits`,
  `first_coding_bits` and `bytes` per frame are already in `--rate-log` (with `spatial_hint`,
  `temporal_hint`, `camera_motion`, `compensable`, `static_fraction`, `residual_sigma`): **D6**.
- C (67): budgets, key caps and boosts, repay horizons, debit, windows, quality floors, cadence,
  AQ strengths, skip budget, `hold.*`, `resolution.*`. These need real encodes. "How few":
  one pool_ab (162 clips at the screen window) per candidate value and per key share for key
  changes (the long-window loop's two shares), two or three values per parameter, chosen from the
  rc_oracle decomposition (`nceval.rc_oracle`) which says which part of the controller costs J.
- N (11): `rate.loss_*`, fixed-QP-only keys, `rate.constant_qp`, `fixed_qp_profile`.

### 2.7 Effort, filters, adaptation

- `effort.*`: `regular_fraction` (HEVC fast 0.174, AV1 veryfast / faster 0, AV2 faster 0) is B;
  its benefit proxy weights (`spread_weight`, `key_regular_proxy`) are A: the proxy ranks
  superblocks by expected benefit of the regular path, observable per superblock with
  `--label-tool` (D7: J and time of regular vs light per superblock).
- `filter.*`: `deblock_skip_share`, `deblock_skip_proxy`, `cdef_reuse_proxy`,
  `usage_quiet_share`, `usage_off_runs`, `usage_base` are A against `--filter-stats` (each searched
  unit's outcome by its own history and content); `cdef_max_reuse`, `usage_refresh` B. Codec filter
  searches (`av1.cdef_*`, `vvc.alf_*`, `*.sao_*`, `av1.restoration_*`) are B with the same capture;
  filter strengths (`*.deblock_*_offset`, `loop_filter_*`) are C.
- `adapt.*` (22, mostly off): online controllers whose targets are trade knobs: B. They would be
  largely replaced by offline-fitted gates; listed so they are not fitted twice.

### 2.8 Codec-local parameters

371 parameters (Appendix A). By rule: thresholds, gates, energies, ratios, biases, `_scale`,
`_bits`, `_rounding` and lambda multiples are A (106); candidate counts, tool switches, search
steps and row steps are B (223); quantizer offsets (`chroma_qp_offset`, `key_qp_offset_delta`,
`keyframe_qp_offset`, `qm_*`, `chroma_delta_q*`, `keyframe_step_permille`), loop-filter offsets
and sharpness and `superres_denom` are C (39); `cavlc`, `cdf_adaptation`, `frame_ids` N. Per
codec A / B / C: H.264 14 / 20 / 5, HEVC 13 / 27 / 3, AV1 25 / 55 / 10, VP9 13 / 18 / 7,
AV2 20 / 43 / 10, VVC 21 / 60 / 4 (all rows, dormant included). Many of the A ones are copies of
an engine family with a codec value (rounding, pre-transform zero scales, chroma gap slopes, the
lambda multiples); the uniform-settings rule says those should collapse to one engine value unless
the fit shows a codec reason, and a joint fit is where that reason would show.

## 3. Datasets, procedure and build order

### 3.1 The captures (one per group of parameters; whole graded pool)

Pool: `eval/nceval/devclips.graded_dev_pool()` (162 usable clips in 142 families, none sealed or
held out; `fit_gate.py --clips pool`). Sizes are scaled from the two whole-pool captures made today
(H.264 skip records: 648 encodes of 30 frames, 2.6 GB, about 3 min on the build box; MV oracle
records: 79 MB, 1 min, plus 1.5 h of oracle search on the PC's GPU).

| id | captures | per block / frame | codecs, rungs, frames | covers | exists | size | build-box minutes |
|---|---|---|---|---|---|---|---|
| D1 skip records | test-off coding of every inter leaf + the evidence at the skip and zero candidates | leaf | H.264 veryfast + medium, rungs 300 / 800, 30 frames: **exists** (`/mldata/nanocodec-datasets/skip-records-h264-2026-12-03`). To add: the five other codecs at their fastest rung and medium | skip test, static test, noise skip, dead-zone zero shortcuts, `av2.skip_estimate`, `hevc.early_merge_lambdas` | H.264 | ~0.65 GB per codec-rung | ~1-2 per codec-rung; ~15 for all |
| D2 MV oracle | analysis paths, HME vectors, gated SADs; exhaustive whole-sample search +-128 x +-64 per distance | 16x16 / 64x64 | H.264 medium, rung 800, 30 frames, every 4th inter frame: **exists** (`/mldata/nanocodec-datasets/mv-oracle-2026-12-03`). To add: one 64x64 codec (HEVC faster) to see the superblock unit | zero gates, windows, HME ranges, quadrant search, window exit, zero-gate cell, camera fit | yes | 1.8 GB (recon 1.6 GB) | 1 + GPU 90 min (oracle; re-run only when the reconstruction changes materially) |
| D3 trial records | every leaf's gated trials priced in full (`--label-intra-trials`; to add: sub-sample refinement and probe outcomes) | leaf | each codec at fastest, medium and slowest rung, 2 rungs, 30 frames, `--sample 0.2` | intra gate family, sub-sample gates and shifts, cheap-vector refinement, rank margins, final-stage margins, `refs.second` margins | fit_gate `intra` decision exists (12 fast-loop clips by default) | ~0.3 GB per codec-rung | ~2 per codec-rung |
| D4 node records | every searched node's candidates' coded cost, bits, time; planner estimates beside them | node / leaf | each codec at medium and slowest, RD search on, 2 rungs, 30 frames | planner cost model, split selector, fine floor, depth removal, RD-split margins and stop terms, key RD margins, mode-cost estimates, rounding (trellis on) | `--label-dump` node table exists; estimate columns partly missing | ~1 GB per codec-rung without patches (`--label-tables frame,node,leaf`) | ~3 per codec-rung |
| D5 slope records | per frame bits and per-plane SSE at QP-1, QP, QP+1 via `--qp-replay` of the CBR plan; scored once on the GPU | frame | each codec at medium, rungs 300 / 800, 150 frames | lambda bases and multipliers (decision, planner, trellis, per-tool), chroma weights | tools exist (`rc_oracle` replays, `--rate-log`, `--sse-log`, the screen scorer); no capture | ~50 MB | ~5 encode + GPU scoring ~10 |
| D6 frame records and structure labels | `--rate-log` (predicted vs spent bits, hints, camera, compensable, static, sigma) of the shipped encode; plus flat and layered (L1T3) encodes of each clip window, scored | frame / window | each codec's medium and fast end, 150 frames, both key shares on the long clips | rate model A terms, first-key model, scene cut, adaptive layering limits, cadence motion gate | the 29-clip `layergate_fit` rate logs (H.264 medium, 60 frames) and the 44-clip labels of 2026-11-11 | ~20 MB logs | ~10 per codec (two structures) + scoring |
| D7 tool records | per superblock J and time of the preset and of each alternative (`--label-tool`) | superblock | each codec at its rungs where the tool is a candidate, 30 frames | class-B tool switches, counts, depths; effort proxy weights; `--filter-stats` for filter-search gates | `--label-tool`, `--filter-stats` exist; no pool capture | ~0.1 GB per codec-rung per 4 tools | ~2-4 per codec-rung |
| D8 propagation / reuse | per T0 cell: the forecast's inputs (intra estimate, level SAD, vector, noise quantile, history, the warp weight) and the realised reuse (measured propagation one period later; and from the coded modes and vectors of the next period) | 8x8 cell per base frame | the propagation rungs (HEVC slow, AV1 faster / slow, AV2 and VVC medium), 150 frames (needs whole periods) | propagation forecast constants and memory / gate, reuse term constants, later the T0 step ratio | in progress (coordinator's brief; not in the repo yet) | ~0.2 GB per codec-rung | ~3 per codec-rung |

Every capture runs the benchmark's CBR command (`nceval.fairness`) on the rung's ladder rates
(`nceval.rate_ladder`), as fit_gate and pool_ab already do, with `--label-dump` streams unchanged
(checked by `label_dump_cli.rs`). One full re-capture of D1, D3, D4, D5, D6, D7, D8 is roughly
2-3 build-box hours of CPU spread over the box's workers, i.e. **about 30-45 minutes wall** on the
96-vCPU box plus about 30 minutes of GPU scoring; D2's GPU oracle only when the reconstruction
changes materially. Records are kept as `/mldata/nanocodec-datasets/<name>-<date>/` with a README
(the two existing datasets are the model), and only the newest of each kept.

### 3.2 The re-optimise procedure

One command per stage, each printing its plan (encodes, minutes, $) first as the launch gate
requires:

```sh
# 0. after a significant change (new analysis input, new search, new codec): what moved
python3 tools/dev/refit.py plan --base <commit-of-last-fit> --head HEAD
#    lists the families whose inputs the diff touches (by file: analysis/, decision/, planner,
#    layer_propagation.rs, rate_control...), hence the captures to redo
# 1. capture (build box; datasets under /mldata/nanocodec-datasets/<name>-<date>/)
python3 tools/dev/refit.py capture --sets D1,D2,D4,D8 --binary target/gate/nanocodec
# 2. fit every class-A and B parameter of those families against its ground truth
python3 tools/dev/refit.py fit --sets D1,D2,D4,D8 --split family --seed <date> --json fit.json
#    prints per parameter: old value, new value, objective on the FIT half and on the CHECK half,
#    calibration (forecast vs truth: bias, slope, rank r), and the predicted CPU change
# 3. one whole-pool real-encode A/B of the bundle (quality and CPU explained per class)
python3 tools/dev/pool_ab.py run --codec C --preset P --param-file fit-params.txt
# 4. adoption: the standard sized screen at the monotone-ladder rungs
python3 -m nceval.quick --local --codec C --preset P --param-file fit-params.txt
```

Objectives, per class:

- **A forecasts** (propagation, reuse, noise, scene limits): minimise the forecast error against
  the realised target (squared error of reuse; log-loss of the static / structure label), weighted
  by the J at stake (area x lambda x the block's coded cost), on one simple functional form.
- **A gates on trials** (fit_gate's form): `J lost % + k x trial CPU % x share run`, k the rung's
  front slope (`eval/configs/front_k.json`), J lost measured in the records' own bits and error, not
  in the encoder's lambda (the skip model's lesson: a lambda replay ranked residual tests wrongly).
- **A calibrations** (lambda, cost estimates, rate model): the multiplier that makes the estimate
  unbiased against the measured quantity (slope; coded bits; spent bits), reported with its spread
  by frame type, QP and content class.
- **B trades**: the replayed front over the recorded candidates, priced at k, the chosen value the
  one minimising `dJ + k dCPU` on the fit half.

Split: the pool's families hashed into halves by the run's seed (`tune_spsa.half_of`: sha256 of
`seed:family`), fit on one, report on both; the seed rotates per run, so no value is fitted twice
on the same half. TEST and adv12 are never read (devclips' `check_unsealed` already refuses them).

What exists and what is missing:

- **Exists:** `tools/dev/fit_gate.py` (record / fit for trial gates; `intra` and `static`
  decisions, per-decision entries in `DECISIONS`, the `J lost + k CPU` objective);
  `fit_gate_static.py` and `skip_model.py` (branch work/skip-analysis: whole-pool replay of the
  skip test judged in bits and error, validated against screens); `mv_range.py` and
  `mv_range_report.py` (D2); `pool_ab.py` (branch: whole-pool real-encode A/B in 3-10 min, scored
  on the PC's GPU, rank-correlated with screens); the label dump (`--label-dump`, node / leaf / sb
  tables, `--label-tool`, `--label-intra-trials`, `--label-static-trials`, `--filter-stats`,
  `--partition-record/-replay`, `--key-offsets`, `--qp-replay`, `--rate-log`, `--sse-log`,
  `--analysis-log`); `nceval.rc_oracle` (quantizer-sequence replays), `nceval.arm_oracle`
  (per-key-period arm records); `nceval.tune_spsa` (fresh-draw SPSA + SPRT on the two halves: the
  closed-loop fallback for class C); `nceval.tune` / `tune_pool` (Optuna on fixed sets: legacy,
  not to be used for fitting).
- **Missing:** (a) one runner (`refit.py`: plan, capture, fit, report) that owns the dataset list
  and the split; (b) D8's dump and its fit (forecast vs realised reuse); (c) D6's structure labels
  on the current pool (flat vs layered per window) and a fit of the limits as one rule; (d) D5's
  slope measurement and the lambda report; (e) estimate columns beside coded bits in the leaf/node
  tables (D4); (f) fit_gate decisions for the sub-sample and probe gates; (g) a staleness check:
  each fitted parameter's file records the dataset and commit it was fitted on, and `refit.py
  plan` flags families whose inputs changed since.

### 3.3 Guardrails

- **Held-out half:** fit on one family-hashed half, report the other; a fit whose check-half
  objective is worse than the old value's is not proposed. Rotation: the seed changes every run.
- **Simple forms:** a threshold, a linear term or a monotone curve per input; networks only where
  they are already registered and off, and only with a check-half gain over the linear form.
- **Uniform values:** one engine value across codecs and presets unless the fit, per codec, moves
  the value by more than its check-half confidence interval and the difference has a syntax reason
  (owner, 2026-11-30); a codec value with no such result reverts to the engine's.
- **Monotone ladder:** a fitted on/off or threshold pattern is projected onto the nearest monotone
  assignment along the rungs (`nceval.preset_monotone`) before the A/B.
- **Confirmation is real encodes:** the bundle goes through one pool_ab and the standard adoption
  screen; offline objectives rank, they never adopt (PROCEDURES "Three-stage checks": offline
  models must reproduce real screen results before they are used).
- **Never fitted this way:** class C parameters (rate control budgets, caps, cadence, structure
  switches, quantizer and filter offsets, psy weights); syntax and product modes (N); anything
  whose ground truth is the benchmark itself (the metric weights, the ladder, k); and owner-set
  designs (the skip test's form, the level as the unit, `LUMA_SAD_PER_LEVEL_SAD` = 4 by ruling):
  the fit may propose a change to these only as a report to the coordinator.

### 3.4 Build order (smallest first)

1. **Runner and split** (`refit.py` over fit_gate's record/fit, the family split, the dataset
   README writer): no new encoder code.
2. **Propagation:** finish D8, fit the forecast (memory, gate, noise quantile, the intra estimate's
   scale) against realised reuse on the five propagation rungs, then 2-3 pool_ab values of
   strength. Staleness measured three times today.
3. **Scene and structure limits:** D6 labels (flat vs layered per window, each codec's medium) and
   one fit of the adaptive-layering, cadence-gate and static-rule limits against them; replaces the
   "keep every clip on its old side" re-derivation, whose labels date from 2026-11-11.
4. **Zero-vector gates and search windows:** fit against D2 (exists), adding one 64x64-codec
   capture; this is also the evidence the owner asked for to redesign the analysis search.
5. **Lambda and mode-cost calibration:** D5 slopes and D4 estimate columns; report the lambda
   each codec and rung would need, per frame type, before changing anything (lambda moves every
   other fitted value, so it is fitted first in later runs).
6. Then the skip test across codecs (D1 for the other five), the planner cost model and split
   selector (D4), the trial gates (D3), and the B-class tools (D7).

### 3.5 Status (2026-12-03, refit-runner)

- **Step 1 done:** `tools/dev/refit.py` (list / fit / report / emit) over `nceval.refit`, the
  registry in `nceval.refit_targets`, tests `eval/tests/test_refit.py`; docs/PROCEDURES.md
  "Re-fit". The split is `tune_spsa`'s family hash. Not built yet from 3.2: `plan` (which
  families a diff touches; `list` already reports each dataset stale when a later commit
  touches its inputs) and `capture` (datasets are still made by their own tools).
- **First proof, MV oracle (seed `refit-2026-12-03`, 83 fit / 79 check clips; objective: RD
  cost over the cheapest of oracle, zero and today's vector, %, per clip; cost: positions per
  64x64, a proxy with no CPU attached):**

  | point | fit % | check % | fit pos | check pos |
  |---|--:|--:|--:|--:|
  | shipped H.264 medium (gates 0/0/0, the dataset's rung) | 6.84 | 6.48 | 38.0 | 42.4 |
  | shipped engine default 0.5 / 0.833 / 1.5 | 7.62 | 7.59 | 28.6 | 31.0 |
  | shipped H.264 veryfast gates (0.5 / 0.833 / 3.5; corrected, was read as 0 / 0 / 3.5) | 9.17 | 10.14 | 25.7 | 26.6 |
  | shipped VP9 veryfast gates (0.5 / 0.833 / 7.5) | 15.13 | 17.74 | 22.2 | 22.9 |
  | fitted, same cost as H.264 medium: 0 / 0 / 0.375 | 6.76 | 6.40 | 36.0 | 40.1 |
  | fitted, same quality: 0.25 / 0.25 / 0.5 | 6.83 | 6.51 | 34.2 | 37.8 |

  Against the front at no more positions (fit / check half): H.264 medium 6.84 -> 6.76 /
  6.48 -> 6.40; the engine default is on it (7.62 -> 7.61 / 7.59 -> 7.67); H.264 veryfast's
  true gates (0.5 / 0.833 / 3.5; the first run read them as 0 / 0 / 3.5, corrected in
  `refit_mv.SHIPPED_GATES`, gate-candidates 2026-12-03) sit off it under the pessimistic window
  bound, 9.17 -> 8.68 / 10.14 -> 9.09 at static = one position 1.75, skip-HME 2.25 (level), and
  on it under the optimistic bound (8.18 -> 8.24 on the check half): not decided; VP9 veryfast's
  15.12 -> 10.84 / 17.74 -> 10.76 (both at 3.25-3.5 luma). Those two rungs search less than
  H.264 medium (narrower window and HME), which this proxy costs at medium's search, so this
  is a lead for one pool_ab per rung, not a result. Under-determined: the optimistic window
  bound moves the fitted points (0/2 and 0.75/3 in the records' luma units), the one-position
  gate cannot be priced by a whole-sample oracle, and the gated statistic changed after the
  capture (0195463b8, the level unit), so the dataset reads stale and nothing is emitted
  without `--allow-stale`. Window reach (one-sided, report only): a refinement radius 1 around
  today's result lowers the check objective 6.48 -> 4.58 % for about 7 positions per 64x64.
  The veryfast and slow oracles were not finished (16 and 0 of 162), so no ladder fit.
- **Refused, skip test:** the model's per-clip prediction of switching the H.264 veryfast
  test on against the same encodes' measured change: Pearson r +0.47 without the dark clip
  (+0.71 with it), rank r +0.38, 162 clips (propagation `refresh`; `reuse` +0.27, `first`
  +0.27). Under `min_r` 0.7: `fit` refuses, `emit` writes nothing.
- **Stubs with their needs:** propagation forecast (D8 not under /mldata yet; schema in the
  target), structure limits (D6), lambda and mode costs (D5, D4 estimate columns), planner cost
  model (D4; with the list of planner and transform-size decisions that read analysis SADs or
  the noise sigma, the candidates for AV1 medium's +12 % CPU since the analysis inputs changed).
## Appendix A: every registered parameter

Generated from `nanocodec params` (cached build 92e929b3, the parameters of main abf1a59fe) and the preset
files and `DEFAULT_PARAMS` of that tree. *Set* lists where a value differs from the engine default
(`codec:DEF` = the codec's `DEFAULT_PARAMS`, i.e. its medium; `all:slowest` = `presets/slowest.toml`).
*How* is read from the comment above the declaration, the parameter's own doc and the comments above
its pins: `fitted`, `screened`, `loop`, `reference` (a reference encoder's value), `cpu-measured`,
`tuner xN` (N ledger rows from the 2026-11-11..13 Optuna studies, `tune-f1/f2`, and the sensitivity
runs: fixed clip sets, not adoption evidence); `unknown` where none of these is written.
*Rows* counts ledger rows (`eval/results/levers.jsonl` and the spool) that set the parameter. *C* is the
class (section 1); rows marked `.` are dormant (default 0 and no preset sets it).

| parameter | default | range | where | set | how | rows | C |
|---|--:|---|---|---|---|--:|---|
| `adapt.aggression` | 1 | [0.25, 8] | nc-encoder/src/params/coding_tools.rs:65 | - | tuner x51 | 72 | B |
| `adapt.band` | 2 | [1.1, 16] | nc-encoder/src/params/coding_tools.rs:67 | - | unknown | 0 | B |
| `adapt.depth` | 0 | [0, 1] | nc-encoder/src/params/coding_tools.rs:48 | av1:faster=1 av1:veryfast=1 av2:faster=1 | screened, tuner x41 | 79 | B |
| `adapt.depth_target` | 0.15 | [0, 1] | nc-encoder/src/params/coding_tools.rs:50 | - | tuner x13 | 13 | B |
| `adapt.hysteresis` | 1.5 | [1, 4] | nc-encoder/src/params/coding_tools.rs:71 | - | unknown | 0 | B |
| `adapt.max_scale` | 4 | [1, 64] | nc-encoder/src/params/coding_tools.rs:79 | - | unknown | 12 | B |
| `adapt.min_runs` | 64 | [1, 65536] | nc-encoder/src/params/coding_tools.rs:73 | - | unknown | 0 | B |
| `adapt.min_scale` | 0.5 | [0.0625, 1] | nc-encoder/src/params/coding_tools.rs:77 | - | unknown | 3 | B |
| `adapt.motion` | 0 | [0, 1] | nc-encoder/src/params/coding_tools.rs:52 | av1:faster=1 av2:faster=1 | screened, cpu-measured, tuner x7 | 59 | B |
| `adapt.motion_target` | 0.2 | [0, 1] | nc-encoder/src/params/coding_tools.rs:54 | - | tuner x12 | 12 | B |
| `adapt.nonbase_max_scale` | 4 | [1, 64] | nc-encoder/src/params/coding_tools.rs:81 | - | unknown | 34 | B |
| `adapt.period` | 4 | [1, 64] | nc-encoder/src/params/coding_tools.rs:75 | - | unknown | 0 | B |
| `adapt.probe` | 0 | [0, 1] | nc-encoder/src/params/coding_tools.rs:44 | av1:faster=1 av2:faster=1 | unknown | 178 | B |
| `adapt.probe_period` | 8 | [1, 256] | nc-encoder/src/params/coding_tools.rs:63 | - | tuner x49 | 52 | B |
| `adapt.probe_target` | 0.1 | [0, 1] | nc-encoder/src/params/coding_tools.rs:46 | - | unknown | 16 | B |
| `adapt.quarter` | 0 | [0, 1] | nc-encoder/src/params/coding_tools.rs:59 | av1:faster=1 av1:veryfast=1 av2:faster=1 | screened, tuner x13 | 64 | B |
| `adapt.quarter_target` | 0.02 | [0, 1] | nc-encoder/src/params/coding_tools.rs:61 | - | unknown | 43 | B |
| `adapt.rank` | 0 | [0, 1] | nc-encoder/src/params/coding_tools.rs:40 | hevc:faster=1 av1:faster=1 av2:faster=1 | tuner x3 | 185 | B |
| `adapt.rank_target` | 0.1 | [0, 1] | nc-encoder/src/params/coding_tools.rs:42 | - | unknown | 16 | B |
| `adapt.step` | 1.25 | [1, 4] | nc-encoder/src/params/coding_tools.rs:69 | - | unknown | 0 | B |
| `adapt.subpel` | 0 | [0, 1] | nc-encoder/src/params/coding_tools.rs:36 | hevc:faster=1 av1:faster=1 av2:faster=1 vvc:fast=1 vvc:faster=1 | screened, cpu-measured, tuner x82 | 271 | B |
| `adapt.subpel_target` | 0.15 | [0, 1] | nc-encoder/src/params/coding_tools.rs:38 | - | unknown | 16 | B |
| `analysis.hme_level1` | 1 | [0, 1] | nc-encoder/src/params/analysis.rs:15 | - | tuner x23 | 178 | B |
| `analysis.hme_level1_max_variance` | 0 | [0, 10000] | nc-encoder/src/params/analysis.rs:61 | - | reference | 14 | A. |
| `analysis.hme_range_x` | 16 | [1, 16] | nc-encoder/src/params/analysis.rs:57 | h264:veryfast=8 vp9:veryfast=8 | tuner x44 | 186 | A |
| `analysis.hme_range_y` | 4 | [0, 4] | nc-encoder/src/params/analysis.rs:59 | - | tuner x2 | 2 | A |
| `analysis.mixed_motion` | 1 | [0, 1] | nc-encoder/src/params/analysis.rs:17 | h264:veryfast=0 | tuner x2 | 62 | B |
| `analysis.one_position_sad_per_pixel` | 0.833333 | [0, 5.5] | nc-encoder/src/params/analysis.rs:68 | h264:DEF=0 vp9:slower=0 | tuner x868 | 1143 | A |
| `analysis.quadrant_min_sad_per_pixel` | 3.5 | [0, 63.5] | nc-encoder/src/params/analysis.rs:34 | h264:fast=0 h264:faster=0 h264:veryfast=0 hevc:fast=0 hevc:faster=0 av1:fast=0 av1:faster=0 av1:l2-fast=0 av1:l2-medium=0 av1:l3-fast=0 ... | screened, loop, cpu-measured | 29 | A |
| `analysis.skip_hme_sad_per_pixel` | 1.5 | [0, 7.5] | nc-encoder/src/params/analysis.rs:70 | h264:DEF=0 h264:veryfast=3.5 vp9:slower=0 vp9:veryfast=7.5 | screened, cpu-measured, tuner x367 | 716 | A |
| `analysis.static_sad_per_pixel` | 0.5 | [0, 3.5] | nc-encoder/src/params/analysis.rs:66 | h264:DEF=0 | screened, cpu-measured, tuner x166 | 272 | A |
| `analysis.window_exit_sad_per_pixel` | 0 | [0, 4] | nc-encoder/src/params/analysis.rs:47 | - | cpu-measured, tuner x23 | 82 | A. |
| `analysis.window_exit_shift_bias` | 0 | [-2, 2] | nc-encoder/src/params/analysis.rs:49 | h264:DEF=0.174682 hevc:DEF=-0.051831 vvc:DEF=-0.051831 | screened, cpu-measured, tuner x508 | 542 | A |
| `analysis.window_exit_shift_lambda` | 0 | [-2, 2] | nc-encoder/src/params/analysis.rs:53 | h264:DEF=-0.039995 hevc:DEF=-0.145617 vvc:DEF=-0.145617 | tuner x434 | 468 | A |
| `analysis.window_exit_shift_noise` | 0 | [-2, 2] | nc-encoder/src/params/analysis.rs:55 | h264:DEF=-0.077486 hevc:DEF=0.197149 vvc:DEF=0.197149 | tuner x458 | 492 | A |
| `analysis.window_exit_shift_nonbase` | 0 | [-2, 2] | nc-encoder/src/params/analysis.rs:51 | h264:DEF=0.271229 hevc:DEF=0.222294 vvc:DEF=0.222294 | tuner x472 | 506 | A |
| `analysis.window_half_height` | 1 | [0, 1] | nc-encoder/src/params/analysis.rs:13 | - | tuner x13 | 84 | A |
| `analysis.window_half_width` | 4 | [1, 4] | nc-encoder/src/params/analysis.rs:11 | h264:fast=3 h264:faster=3 h264:veryfast=2 nonbase: h264:fast=1 h264:faster=1 h264:slow=4 h264:slower=4 h264:veryfast=1 vp9:veryfast=1 | tuner x260 | 446 | A |
| `analysis.zero_gate_cell` | 0 | [0, 64] | nc-encoder/src/params/analysis.rs:114 | h264:faster=64 h264:veryfast=64 hevc:fast=64 hevc:faster=64 hevc:slow=64 av1:fast=32 av1:faster=32 av1:l2-fast=64 av1:l2-medium=64 av1:l3-fast=64 ... | screened, cpu-measured | 246 | A |
| `analysis.zero_gate_net_h0` | 0 | [-4, 4] | nc-encoder/src/params/analysis.rs:89 | - | tuner x55 | 64 | A. |
| `analysis.zero_gate_net_h1` | 0 | [-4, 4] | nc-encoder/src/params/analysis.rs:91 | - | tuner x55 | 67 | A. |
| `analysis.zero_gate_net_h2` | 0 | [-4, 4] | nc-encoder/src/params/analysis.rs:93 | - | tuner x56 | 68 | A. |
| `analysis.zero_gate_net_h3` | 0 | [-4, 4] | nc-encoder/src/params/analysis.rs:95 | - | tuner x52 | 61 | A. |
| `analysis.zero_gate_net_h4` | 0 | [-4, 4] | nc-encoder/src/params/analysis.rs:97 | - | tuner x53 | 62 | A. |
| `analysis.zero_gate_net_h5` | 0 | [-4, 4] | nc-encoder/src/params/analysis.rs:99 | - | tuner x57 | 66 | A. |
| `analysis.zero_gate_net_h6` | 0 | [-4, 4] | nc-encoder/src/params/analysis.rs:101 | - | tuner x56 | 68 | A. |
| `analysis.zero_gate_net_h7` | 0 | [-4, 4] | nc-encoder/src/params/analysis.rs:103 | - | tuner x55 | 64 | A. |
| `analysis.zero_gate_net_weight` | 0 | [-4, 4] | nc-encoder/src/params/analysis.rs:87 | - | fitted, tuner x56 | 65 | A. |
| `analysis.zero_gate_shift_bias` | 0 | [-1, 2] | nc-encoder/src/params/analysis.rs:72 | h264:DEF=0.124463 hevc:DEF=-0.0209617 vvc:DEF=-0.0209617 | tuner x470 | 504 | A |
| `analysis.zero_gate_shift_lambda` | 0 | [-1, 2] | nc-encoder/src/params/analysis.rs:76 | h264:DEF=0.0871525 hevc:DEF=0.23367 vvc:DEF=0.23367 | tuner x446 | 480 | A |
| `analysis.zero_gate_shift_neighbour_mv` | 0 | [-1, 2] | nc-encoder/src/params/analysis.rs:80 | h264:DEF=-0.221902 hevc:DEF=-0.061071 vvc:DEF=-0.061071 | tuner x472 | 506 | A |
| `analysis.zero_gate_shift_noise` | 0 | [-1, 2] | nc-encoder/src/params/analysis.rs:78 | h264:DEF=-0.769533 hevc:DEF=-0.521622 vvc:DEF=-0.521622 | tuner x470 | 504 | A |
| `analysis.zero_gate_shift_nonbase` | 0 | [-1, 2] | nc-encoder/src/params/analysis.rs:74 | h264:DEF=0.937521 hevc:DEF=0.749672 vvc:DEF=0.749672 | tuner x508 | 542 | A |
| `av1.cdef_candidate_per_layer` | 0 | [0, 1] | nc-av1/src/backend.rs:482 | av1:veryfast=1 | cpu-measured | 2 | B |
| `av1.cdef_key_sets` | 0 | [0, 8] | nc-av1/src/backend.rs:466 | av1:DEF=4 av1:fast=2 | fitted, screened | 49 | B |
| `av1.cdef_local_noise_full_search_sigma` | 0 | [0, 16] | nc-av1/src/backend.rs:484 | av1:l2-fast=0.5 av1:l3-fast=0.5 | unknown | 9 | A |
| `av1.cdef_local_search_period` | 1 | [1, 16] | nc-av1/src/backend.rs:468 | av1:faster=4 av1:veryfast=4 | tuner x383 | 405 | B |
| `av1.cdef_local_strong_luma` | 1 | [0, 1] | nc-av1/src/backend.rs:486 | - | tuner x1 | 7 | B |
| `av1.cdef_local_strong_model_scale` | 0 | [0, 16] | nc-av1/src/backend.rs:497 | av1:faster=3 av1:l2-fast=3 av1:l3-fast=3 av1:veryfast=3 | unknown | 15 | A |
| `av1.cdef_local_strong_primary` | 15 | [0, 15] | nc-av1/src/backend.rs:488 | - | unknown | 6 | B |
| `av1.cdef_local_strong_secondary` | 2 | [0, 3] | nc-av1/src/backend.rs:504 | - | screened, reference | 3 | B |
| ~~`av1.cdef_local_strong_variance_min`~~ (deleted 2026-12-03) | 0 | [0, 16384] | nc-av1/src/backend.rs:512 | - | unknown | 6 | A. |
| `av1.cdef_per_superblock` | 1 | [0, 1] | nc-av1/src/backend.rs:463 | - | screened, reference, cpu-measured, tuner x1 | 16 | B |
| `av1.cdef_search_row_step` | 4 | [1, 8] | nc-av1/src/backend.rs:452 | av1:DEF=1 av1:faster=8 av1:veryfast=8 | reference, tuner x72 | 104 | B |
| `av1.cdef_uv_search_primary` | 0 | [0, 15] | nc-av1/src/backend.rs:508 | - | reference | 1 | B. |
| `av1.cdf_update` | 1 | [0, 1] | nc-av1/src/backend.rs:747 | - | unknown | 8 | B |
| `av1.ceiling_tx_split` | 2 | [0, 64] | nc-av1/src/backend.rs:701 | - | tuner x36 | 51 | B |
| `av1.chroma_skip_min_error` | 1 | [0, 8] | nc-av1/src/backend.rs:674 | - | screened | 24 | B |
| `av1.chroma_skip_sad_num` | 5 | [0, 32] | nc-av1/src/backend.rs:654 | - | tuner x578 | 675 | A |
| `av1.chroma_skip_zero_scale` | 4 | [0, 64] | nc-av1/src/backend.rs:667 | av1:l2-fast=0 av1:l2-medium=0 av1:l3-fast=0 av1:l3-medium=0 | screened, cpu-measured | 48 | A |
| ~~`av1.coeff_rate_linear`~~ (deleted 2026-12-03) | 0 | [0, 1] | nc-av1/src/backend.rs:732 | - | reference | 16 | B. |
| `av1.compound` | 1 | [0, 1] | nc-av1/src/backend.rs:792 | - | unknown | 0 | B |
| `av1.delta_q_res` | 0 | [0, 3] | nc-av1/src/backend.rs:764 | av1:DEF=2 | screened | 23 | C |
| `av1.frame_ids` | 0 | [0, 1] | nc-av1/src/backend.rs:752 | - | unknown | 0 | N. |
| `av1.inter_chroma_rounding_q7` | 48 | [16, 64] | nc-av1/src/backend.rs:450 | - | tuner x46 | 49 | A |
| `av1.inter_intra_rd_candidates` | 2 | [1, 7] | nc-av1/src/backend.rs:592 | av1:slower=7 | unknown | 69 | B |
| `av1.inter_intra_search` | 0 | [0, 2] | nc-av1/src/backend.rs:590 | av1:DEF=1 av1:slower=2 | tuner x32 | 126 | B |
| `av1.inter_rounding_q7` | 48 | [16, 64] | nc-av1/src/backend.rs:448 | av1:DEF=41 av1:faster=32 av1:l2-fast=41 av1:l3-fast=41 av1:veryfast=32 | screened, cpu-measured, tuner x631 | 663 | A |
| `av1.inter_tx_split` | 1 | [0, 1] | nc-av1/src/backend.rs:698 | av1:fast=0 av1:faster=0 av1:l2-fast=0 av1:l3-fast=0 av1:veryfast=0 | reference, cpu-measured, tuner x3 | 108 | B |
| ~~`av1.inter_tx_split_concentration`~~ (deleted 2026-12-03) | 0 | [0, 4] | nc-av1/src/backend.rs:705 | - | unknown | 1 | A. |
| `av1.inter_tx_split_energy` | 0.25 | [0, 4] | nc-av1/src/backend.rs:703 | - | tuner x92 | 170 | A |
| `av1.interp_switchable` | 0 | [0, 3] | nc-av1/src/backend.rs:794 | av1:DEF=3 | screened | 3 | B |
| `av1.intra_rate_scale` | 1 | [0.25, 4] | nc-av1/src/backend.rs:588 | - | unknown | 4 | A |
| ~~`av1.key_linear_rate_eob_share`~~ (deleted 2026-12-03) | 0 | [0, 1] | nc-av1/src/backend.rs:745 | - | reference, cpu-measured | 5 | A. |
| `av1.key_rect_partitions` | 0 | [0, 1] | nc-av1/src/backend.rs:549 | av1:slower=1 | unknown | 24 | B |
| `av1.keyframe_angle_deltas` | 0 | [0, 2] | nc-av1/src/backend.rs:530 | av1:DEF=1 av1:slower=2 | unknown | 125 | B |
| `av1.keyframe_cfl` | 0 | [0, 1] | nc-av1/src/backend.rs:514 | av1:DEF=1 | unknown | 41 | B |
| `av1.keyframe_chroma_modes` | 0 | [0, 2] | nc-av1/src/backend.rs:517 | av1:DEF=2 | unknown | 50 | B |
| `av1.keyframe_directional` | 0 | [0, 1] | nc-av1/src/backend.rs:528 | av1:DEF=1 | screened, reference, cpu-measured, tuner x26 | 68 | B |
| `av1.keyframe_directions` | 8 | [1, 8] | nc-av1/src/backend.rs:537 | - | unknown | 3 | B |
| `av1.keyframe_filter_intra` | 0 | [0, 1] | nc-av1/src/backend.rs:535 | av1:DEF=1 | unknown | 33 | B |
| `av1.keyframe_flat_gate` | 0 | [0, 4096] | nc-av1/src/backend.rs:574 | av1:fast=150 av1:faster=150 av1:veryfast=150 | tuner x2 | 21 | A |
| `av1.keyframe_flat_gate_size_scale` | 1 | [1, 16] | nc-av1/src/backend.rs:581 | av1:fast=3 av1:faster=3 av1:veryfast=3 | fitted | 17 | A |
| `av1.keyframe_intra_modes` | 2 | [0, 2] | nc-av1/src/backend.rs:522 | av1:fast=0 av1:faster=0 av1:veryfast=0 | screened, reference, cpu-measured | 44 | B |
| `av1.keyframe_intra_rd_candidates` | 3 | [1, 16] | nc-av1/src/backend.rs:553 | av1:fast=1 av1:faster=1 av1:slower=8 av1:veryfast=1 | tuner x2 | 155 | B |
| ~~`av1.keyframe_mode_tx_type`~~ (deleted 2026-12-03) | 0 | [0, 1] | nc-av1/src/backend.rs:543 | - | reference | 5 | B. |
| `av1.keyframe_model_candidates` | 0 | [0, 16] | nc-av1/src/backend.rs:586 | av1:fast=7 av1:faster=7 av1:veryfast=7 | unknown | 28 | B |
| `av1.keyframe_rank_max_log2` | 6 | [3, 6] | nc-av1/src/backend.rs:568 | - | unknown | 2 | B |
| `av1.keyframe_rounding_q7` | 48 | [16, 64] | nc-av1/src/backend.rs:446 | - | unknown | 4 | A |
| `av1.keyframe_satd_modes` | 0 | [0, 4] | nc-av1/src/backend.rs:562 | av1:fast=4 av1:faster=4 av1:veryfast=4 | screened, cpu-measured, tuner x2 | 42 | B |
| `av1.keyframe_step_permille` | 240 | [100, 500] | nc-av1/src/backend.rs:444 | - | reference, tuner x44 | 49 | C |
| `av1.keyframe_tx_type_search` | 0 | [0, 1] | nc-av1/src/backend.rs:551 | av1:DEF=1 | screened | 74 | B |
| `av1.lambda_per_step_squared` | 0.135 | [0.01, 1] | nc-av1/src/backend.rs:429 | av1:l2-medium=0.1265 | reference, tuner x794 | 802 | A |
| `av1.local_warp` | 0 | [0, 1] | nc-av1/src/backend.rs:597 | - | fitted | 0 | B. |
| `av1.local_warp_gate` | 0 | [0, 4096] | nc-av1/src/backend.rs:599 | - | unknown | 0 | A. |
| `av1.local_warp_min_log2` | 3 | [3, 6] | nc-av1/src/backend.rs:601 | - | unknown | 0 | B |
| `av1.local_warp_min_shift` | 0 | [0, 64] | nc-av1/src/backend.rs:603 | - | fitted | 0 | B. |
| `av1.local_warp_rd` | 1 | [0, 1] | nc-av1/src/backend.rs:607 | - | unknown | 0 | B |
| `av1.local_warp_saving` | 1 | [0, 64] | nc-av1/src/backend.rs:605 | - | unknown | 0 | B |
| `av1.loop_filter` | 1 | [0, 1] | nc-av1/src/backend.rs:716 | av1:l2-fast=0 av1:l3-fast=0 nonbase: av1:faster=0 av1:veryfast=0 | screened, reference, tuner x87 | 131 | B |
| `av1.loop_filter_level_scale` | 1 | [0, 2] | nc-av1/src/backend.rs:718 | - | unknown | 14 | C |
| ~~`av1.loop_filter_sharpness`~~ (deleted 2026-12-03) | 0 | [0, 7] | nc-av1/src/backend.rs:720 | - | unknown | 3 | C. |
| `av1.near_count` | 3 | [0, 3] | nc-av1/src/backend.rs:722 | - | reference, tuner x113 | 209 | B |
| `av1.partial_forward` | 0 | [0, 2] | nc-av1/src/backend.rs:437 | av1:l2-fast=2 av1:l3-fast=2 av1:veryfast=2 | reference | 155 | B |
| `av1.partial_forward16_min_q` | 256 | [0, 256] | nc-av1/src/backend.rs:441 | - | tuner x2 | 3 | B |
| `av1.pre_tx_luma_dominant` | 1 | [0, 1] | nc-av1/src/backend.rs:650 | - | reference | 6 | B |
| `av1.pre_tx_skip` | 0 | [0, 1] | nc-av1/src/backend.rs:630 | av1:faster=1 av1:l2-fast=1 av1:l2-medium=1 av1:l3-fast=1 av1:l3-medium=1 av1:veryfast=1 nonbase: av1:fast=1 av1:faster=1 av1:veryfast=1 | screened, loop, reference, cpu-measured, tuner x18 | 103 | B |
| `av1.pre_tx_skip_energy` | 15 | [0, 100] | nc-av1/src/backend.rs:632 | av1:l2-fast=30 av1:l2-medium=15.18 av1:l3-fast=30 | tuner x575 | 663 | A |
| `av1.pre_tx_skip_model` | 1 | [0, 1] | nc-av1/src/backend.rs:646 | av1:l2-fast=0 av1:l3-fast=0 | reference, cpu-measured | 71 | B |
| `av1.pre_tx_skip_rd` | 50 | [0, 400] | nc-av1/src/backend.rs:636 | av1:l2-fast=100 av1:l3-fast=100 | tuner x431 | 504 | A |
| `av1.pre_tx_skip_score` | 70 | [0, 250] | nc-av1/src/backend.rs:634 | av1:l2-medium=68.79 | tuner x919 | 943 | B |
| `av1.pre_tx_texture_scale` | 8 | [1, 16] | nc-av1/src/backend.rs:648 | - | unknown | 0 | A |
| `av1.qm_chroma_max` | 15 | [0, 15] | nc-av1/src/backend.rs:691 | - | unknown | 9 | C |
| `av1.qm_chroma_min` | 15 | [0, 15] | nc-av1/src/backend.rs:689 | - | unknown | 9 | C |
| `av1.qm_max` | 15 | [0, 15] | nc-av1/src/backend.rs:687 | - | unknown | 15 | C |
| `av1.qm_min` | 15 | [0, 15] | nc-av1/src/backend.rs:685 | - | reference | 15 | C |
| `av1.residual_rd_max_mv` | 8 | [0, 64] | nc-av1/src/backend.rs:676 | - | unknown | 26 | B |
| `av1.restoration` | 0 | [0, 2] | nc-av1/src/backend.rs:777 | av1:DEF=2 | fitted, screened, cpu-measured | 72 | B |
| `av1.restoration_chroma` | 1 | [0, 1] | nc-av1/src/backend.rs:781 | - | reference | 0 | B |
| `av1.restoration_lambda_scale` | 1 | [0.25, 4] | nc-av1/src/backend.rs:787 | - | unknown | 0 | A |
| `av1.restoration_luma_taps` | 7 | [3, 7] | nc-av1/src/backend.rs:779 | av1:DEF=5 | fitted | 32 | B |
| `av1.restoration_refine` | 1 | [0, 4] | nc-av1/src/backend.rs:785 | - | reference | 0 | B |
| `av1.restoration_row_step` | 2 | [1, 8] | nc-av1/src/backend.rs:783 | - | unknown | 0 | B |
| `av1.restoration_top_layer` | 1 | [0, 1] | nc-av1/src/backend.rs:789 | - | reference | 0 | B |
| `av1.segment_qp` | 0 | [0, 1] | nc-av1/src/backend.rs:754 | - | unknown | 2 | C. |
| `av1.shave_min_zero_run` | 8 | [0, 32] | nc-av1/src/backend.rs:652 | - | unknown | 10 | B |
| `av1.skip_bias_energy` | 0.0625 | [0, 1] | nc-av1/src/backend.rs:680 | - | tuner x131 | 196 | A |
| `av1.skip_bias_pct` | 60 | [40, 100] | nc-av1/src/backend.rs:678 | av1:slower=100 | reference, tuner x75 | 153 | A |
| `av1.superres_denom` | 8 | [8, 16] | nc-av1/src/backend.rs:768 | - | unknown | 0 | C |
| `av1.transform_rd_gain_scale` | 1 | [0.25, 2] | nc-av1/src/backend.rs:615 | av1:fast=1.25 av1:faster=1.25 av1:l2-fast=1.25 av1:l3-fast=1.25 av1:veryfast=1.25 | tuner x141 | 177 | A |
| `av1.transform_rd_rate_scale` | 1 | [0, 4] | nc-av1/src/backend.rs:617 | - | tuner x422 | 423 | A |
| `av1.transform_rd_skip` | 0 | [0, 2] | nc-av1/src/backend.rs:609 | av1:fast=2 av1:faster=2 av1:l2-fast=2 av1:l3-fast=2 av1:veryfast=2 | reference, tuner x40 | 75 | B |
| `av1.transform_rd_skip_chroma` | 0 | [0, 1] | nc-av1/src/backend.rs:611 | av1:fast=1 av1:faster=1 av1:l2-fast=1 av1:l3-fast=1 av1:veryfast=1 | unknown | 34 | B |
| `av1.transform_rd_uv_max_noise_sigma` | 127.5 | [0, 127.5] | nc-av1/src/backend.rs:613 | av1:fast=0.5 av1:faster=0.5 av1:l2-fast=0.5 av1:l3-fast=0.5 av1:veryfast=0.5 | unknown | 23 | A |
| `av2.ccso` | 0 | [0, 1] | nc-av2/src/backend.rs:44 | - | screened, tuner x19 | 32 | B. |
| `av2.cdef` | 2 | [0, 2] | nc-av2/src/backend.rs:45 | av2:fast=1 av2:faster=1 | tuner x53 | 117 | B |
| `av2.cdef_check_row_period` | 4 | [1, 16] | nc-av2/src/backend.rs:46 | av2:fast=11 av2:faster=16 | screened, cpu-measured, tuner x129 | 162 | B |
| `av2.cdef_max_sets` | 4 | [1, 8] | nc-av2/src/backend.rs:47 | - | tuner x128 | 146 | B |
| `av2.cdef_search_row_period` | 8 | [1, 8] | nc-av2/src/backend.rs:48 | av2:DEF=4 nonbase: av2:DEF=8 | cpu-measured, tuner x109 | 147 | B |
| `av2.cdf_adaptation` | 1 | [0, 1] | nc-av2/src/backend.rs:32 | - | unknown | 0 | N |
| `av2.cfl` | 0 | [0, 2] | nc-av2/src/backend.rs:43 | - | fitted | 2 | B. |
| `av2.chroma_delta_gap_pivot` | 10 | [0, 30] | nc-av2/src/backend.rs:82 | - | unknown | 0 | A |
| `av2.chroma_delta_gap_slope` | 2 | [0, 4] | nc-av2/src/backend.rs:81 | - | screened | 0 | A |
| `av2.chroma_delta_q` | -16 | [-64, 63] | nc-av2/src/backend.rs:77 | - | screened, tuner x401 | 405 | C |
| `av2.chroma_delta_q_coarse` | 0 | [-32, 0] | nc-av2/src/backend.rs:78 | av2:DEF=-12 | screened, cpu-measured, tuner x415 | 439 | C |
| `av2.chroma_delta_q_coarse_end` | 180 | [1, 255] | nc-av2/src/backend.rs:80 | - | unknown | 3 | C |
| `av2.chroma_delta_q_coarse_start` | 120 | [0, 255] | nc-av2/src/backend.rs:79 | - | unknown | 3 | C |
| `av2.chroma_distortion_weight` | 1 | [0.25, 16] | nc-av2/src/backend.rs:91 | - | tuner x378 | 379 | A |
| `av2.chroma_noise_scale` | 1 | [0, 16] | nc-av2/src/backend.rs:83 | - | tuner x159 | 161 | A |
| `av2.chroma_rd_by_step` | 1 | [0, 1] | nc-av2/src/backend.rs:92 | - | screened, cpu-measured | 0 | B |
| `av2.chroma_weight_adapt` | 0.67 | [0, 4] | nc-av2/src/backend.rs:93 | - | screened, cpu-measured, tuner x375 | 377 | A |
| `av2.coeff_rate_model` | 1 | [0, 1] | nc-av2/src/backend.rs:38 | av2:slower=0 | fitted, screened, cpu-measured, tuner x12 | 123 | B |
| `av2.coeff_trim` | 3 | [0, 3] | nc-av2/src/backend.rs:53 | - | screened | 9 | B |
| `av2.coeff_trim_chroma_rate_scale` | 1 | [0, 4] | nc-av2/src/backend.rs:55 | - | tuner x12 | 12 | A |
| `av2.coeff_trim_rate_scale` | 1 | [0.25, 4] | nc-av2/src/backend.rs:54 | - | tuner x384 | 387 | A |
| `av2.cross_frame_cdf` | 1 | [0, 1] | nc-av2/src/backend.rs:101 | - | screened | 0 | B |
| `av2.dc_rounding_delta_q7` | 0 | [-32, 32] | nc-av2/src/backend.rs:52 | - | unknown | 0 | A |
| `av2.deblock` | 1 | [0, 1] | nc-av2/src/backend.rs:40 | - | unknown | 44 | B |
| `av2.deblock_chroma` | 1 | [0, 1] | nc-av2/src/backend.rs:42 | av2:fast=0 av2:faster=0 | screened, cpu-measured, tuner x46 | 73 | B |
| ~~`av2.deblock_delta`~~ (deleted 2026-12-03) | 0 | [-2, 1] | nc-av2/src/backend.rs:41 | - | unknown | 4 | B. |
| `av2.drl_ranked_entries` | 6 | [1, 6] | nc-av2/src/backend.rs:108 | - | tuner x10 | 16 | B |
| ~~`av2.estimate_adaptation`~~ (deleted 2026-12-03) | 0 | [0, 1] | nc-av2/src/backend.rs:37 | - | screened, cpu-measured | 1 | B. |
| `av2.inter_chroma_rounding_delta_q7` | 0 | [-32, 32] | nc-av2/src/backend.rs:51 | av2:DEF=22 av2:fast=18 | screened, cpu-measured, tuner x373 | 395 | A |
| `av2.inter_rounding_q7` | 32 | [16, 64] | nc-av2/src/backend.rs:50 | av2:DEF=36 av2:fast=37 | screened, tuner x517 | 538 | A |
| `av2.inter_split_min_nonzero` | 4 | [0, 16] | nc-av2/src/backend.rs:68 | av2:slower=0 nonbase: av2:faster=16 | screened, tuner x440 | 637 | B |
| `av2.interp_filter` | 1 | [0, 3] | nc-av2/src/backend.rs:57 | - | unknown | 0 | B |
| `av2.interp_switchable` | 0 | [0, 3] | nc-av2/src/backend.rs:58 | - | screened, tuner x50 | 76 | B. |
| `av2.intra_chroma_candidates` | 7 | [1, 13] | nc-av2/src/backend.rs:60 | - | screened, tuner x25 | 144 | B |
| `av2.intra_delta_search` | 2 | [0, 2] | nc-av2/src/backend.rs:59 | - | unknown | 93 | B |
| `av2.intra_flat_gate` | 0 | [0, 4096] | nc-av2/src/backend.rs:72 | av2:faster=150 | unknown | 26 | A |
| `av2.intra_flat_gate_size_scale` | 1 | [1, 16] | nc-av2/src/backend.rs:73 | av2:faster=3 | unknown | 26 | A |
| ~~`av2.intra_layouts_per_candidate`~~ (deleted 2026-12-03) | 0 | [0, 1] | nc-av2/src/backend.rs:61 | - | unknown | 8 | B. |
| `av2.intra_modes` | 3 | [0, 4] | nc-av2/src/backend.rs:63 | av2:faster=4 | screened, cpu-measured | 36 | B |
| `av2.intra_rd_candidates` | 2 | [1, 4] | nc-av2/src/backend.rs:74 | av2:faster=1 av2:slow=3 av2:slower=4 | screened, cpu-measured, tuner x57 | 187 | B |
| `av2.intra_tx_types` | 1 | [0, 1] | nc-av2/src/backend.rs:76 | - | unknown | 87 | B |
| `av2.key_dc_delta_q` | -8 | [-64, 63] | nc-av2/src/backend.rs:84 | - | screened, tuner x12 | 15 | C |
| ~~`av2.key_plan_chroma`~~ (deleted 2026-12-03) | 0 | [0, 1] | nc-av2/src/backend.rs:62 | - | unknown | 0 | B. |
| `av2.key_rounding_q7` | 56 | [16, 64] | nc-av2/src/backend.rs:49 | - | unknown | 3 | A |
| `av2.keyframe_step_permille` | 240 | [100, 1000] | nc-av2/src/backend.rs:75 | - | unknown | 12 | C |
| `av2.lambda_per_step_squared` | 0.135 | [0.01, 4] | nc-av2/src/backend.rs:39 | av2:DEF=0.125 nonbase: av2:fast=0.1322 av2:faster=0.135 | tuner x528 | 629 | A |
| ~~`av2.large_tx_rounding_delta_q7`~~ (deleted 2026-12-03) | 0 | [-32, 32] | nc-av2/src/backend.rs:56 | - | unknown | 0 | A. |
| `av2.max_drl_bits` | 1 | [1, 5] | nc-av2/src/backend.rs:100 | av2:DEF=3 av2:fast=2 av2:slower=5 | screened, tuner x150 | 215 | B |
| `av2.max_leaf_log2` | 6 | [3, 6] | nc-av2/src/backend.rs:109 | - | unknown | 0 | B |
| `av2.p_intra_chroma_candidates` | 1 | [1, 13] | nc-av2/src/backend.rs:67 | av2:slower=13 | tuner x72 | 101 | B |
| `av2.p_intra_delta_search` | 2 | [0, 2] | nc-av2/src/backend.rs:66 | - | unknown | 2 | B |
| `av2.p_intra_modes` | 0 | [0, 4] | nc-av2/src/backend.rs:64 | av2:slower=3 | screened, tuner x97 | 147 | B |
| `av2.p_intra_rd_candidates` | 1 | [1, 4] | nc-av2/src/backend.rs:65 | av2:slower=4 | screened, tuner x48 | 81 | B |
| `av2.p_intra_tx_split` | 0 | [0, 2] | nc-av2/src/backend.rs:35 | av2:slower=1 | screened, cpu-measured | 26 | B |
| `av2.p_intra_type_retry` | 0 | [0, 1] | nc-av2/src/backend.rs:36 | av2:slower=1 | unknown | 25 | B |
| `av2.p_tx_split` | 1 | [0, 2] | nc-av2/src/backend.rs:34 | nonbase: av2:faster=0 | screened, cpu-measured, tuner x45 | 185 | B |
| `av2.parity_hiding` | 0 | [0, 1] | nc-av2/src/backend.rs:103 | av2:DEF=1 nonbase: av2:fast=1 av2:faster=0 | screened, cpu-measured, tuner x9 | 131 | B |
| `av2.pre_tx_luma_dominant` | 1 | [0, 1] | nc-av2/src/backend.rs:89 | - | reference | 0 | B |
| `av2.pre_tx_skip` | 0 | [0, 1] | nc-av2/src/backend.rs:85 | nonbase: av2:fast=1 av2:faster=1 | reference, tuner x62 | 183 | B |
| `av2.pre_tx_skip_energy` | 15 | [0, 100] | nc-av2/src/backend.rs:86 | nonbase: av2:faster=100 | tuner x65 | 195 | A |
| `av2.pre_tx_skip_score` | 70 | [0, 250] | nc-av2/src/backend.rs:87 | - | tuner x157 | 157 | B |
| `av2.pre_tx_texture_scale` | 8 | [1, 16] | nc-av2/src/backend.rs:88 | - | unknown | 0 | A |
| `av2.qm_chroma_max` | 15 | [0, 15] | nc-av2/src/backend.rs:113 | - | unknown | 0 | C |
| `av2.qm_chroma_min` | 15 | [0, 15] | nc-av2/src/backend.rs:112 | - | unknown | 0 | C |
| `av2.qm_max` | 15 | [0, 15] | nc-av2/src/backend.rs:111 | - | unknown | 3 | C |
| `av2.qm_min` | 15 | [0, 15] | nc-av2/src/backend.rs:110 | - | unknown | 3 | C |
| `av2.ref_mv_bank` | 0 | [0, 1] | nc-av2/src/backend.rs:102 | av2:DEF=1 | screened, cpu-measured, tuner x61 | 121 | B |
| `av2.skip_estimate` | 4 | [0, 80] | nc-av2/src/backend.rs:90 | nonbase: av2:fast=5 av2:faster=32 | screened, cpu-measured, tuner x562 | 822 | A |
| `av2.skip_mode` | 0 | [0, 1] | nc-av2/src/backend.rs:106 | av2:slower=1 | tuner x119 | 157 | B |
| `av2.skip_mode_candidates` | 2 | [1, 6] | nc-av2/src/backend.rs:107 | av2:slower=6 | unknown | 35 | B |
| `av2.tcq` | 0 | [0, 2] | nc-av2/src/backend.rs:104 | av2:slower=2 | screened, cpu-measured, tuner x114 | 158 | B |
| `av2.tcq_prune_bits` | 0 | [0, 32] | nc-av2/src/backend.rs:105 | - | screened, cpu-measured, tuner x16 | 19 | A. |
| `av2.tx_split` | 1 | [0, 2] | nc-av2/src/backend.rs:33 | - | unknown | 94 | B |
| `av2.zero_test_texture_scale` | 1.5625 | [0, 8] | nc-av2/src/backend.rs:99 | nonbase: av2:fast=8 av2:faster=8 | screened, cpu-measured, tuner x341 | 449 | A |
| `chroma.feedback_disposable` | 1 | [0, 1] | nc-encoder/src/params/coding_tools.rs:194 | av1:veryfast=0 | screened, cpu-measured | 9 | C |
| `chroma.gap_pivot` | 10 | [0, 30] | nc-encoder/src/params/coding_tools.rs:182 | - | unknown | 0 | A |
| `chroma.gap_slope` | 0.083 | [0, 0.25] | nc-encoder/src/params/coding_tools.rs:180 | - | unknown | 0 | A |
| `chroma.octaves` | -0.67 | [-2, 1] | nc-encoder/src/params/coding_tools.rs:176 | - | unknown | 0 | C |
| `chroma.offset` | -1 | [-6, 6] | nc-encoder/src/params/coding_tools.rs:165 | - | screened | 11 | C |
| `chroma.policy` | 0 | [0, 2] | nc-encoder/src/params/coding_tools.rs:159 | av1:DEF=2 | screened | 44 | C |
| `chroma.weight_adapt` | 0.67 | [0, 4] | nc-encoder/src/params/coding_tools.rs:186 | - | unknown | 0 | A |
| `debug.random_decisions` | 0 | [0, 16777215] | nc-encoder/src/params.rs:630 | - | unknown | 0 | N. |
| `debug.recode_identity` | 0 | [0, 1] | nc-encoder/src/params.rs:632 | - | unknown | 0 | N. |
| `debug.replay_identity` | 0 | [0, 1] | nc-encoder/src/params.rs:636 | - | unknown | 0 | N. |
| `debug.stop_identity` | 0 | [0, 1] | nc-encoder/src/params.rs:634 | - | unknown | 0 | N. |
| `decision.analysis_zero_prune` | 0 | [0, 16] | nc-encoder/src/params/decision.rs:37 | - | unknown | 2 | A. |
| `decision.base_lambda_scale` | 1 | [0.5, 1] | nc-encoder/src/params/decision.rs:187 | - | unknown | 35 | C |
| `decision.base_period` | 4 | [1, 16] | nc-encoder/src/params/decision.rs:185 | - | reference | 9 | C |
| `decision.bi_pair` | 0 | [0, 1] | nc-encoder/src/params/decision.rs:17 | - | unknown | 46 | B. |
| `decision.bi_pair_psy` | 0 | [0, 4] | nc-encoder/src/params/decision.rs:21 | - | unknown | 21 | C. |
| `decision.bi_pair_rd` | 0 | [0, 1] | nc-encoder/src/params/decision.rs:19 | - | unknown | 33 | B. |
| `decision.bi_pair_steps` | 2 | [0, 8] | nc-encoder/src/params/decision.rs:23 | - | unknown | 0 | B |
| `decision.codec_fullpel_probe` | 1 | [0, 1] | nc-encoder/src/params/decision.rs:137 | h264:faster=0 h264:veryfast=0 hevc:faster=0 | screened, cpu-measured, tuner x98 | 279 | B |
| `decision.codec_fullpel_probe_min_lambdas` | 0 | [0, 64] | nc-encoder/src/params/decision.rs:139 | av1:fast=0.0094 av1:faster=0.0094 av1:l2-fast=0.0094 av1:l3-fast=0.0094 av2:faster=0.0094 | tuner x31 | 73 | A |
| `decision.codec_subpel_seed_lambdas` | 0.03 | [0, 64] | nc-encoder/src/params/decision.rs:141 | h264:DEF=0.1 h264:veryfast=0 hevc:DEF=0 hevc:faster=0.3 av1:fast=0.1 av1:faster=0.2333 av1:l2-fast=0.1 av1:l2-medium=0.04865 av1:l3-fast=0.1 ... | screened, cpu-measured, tuner x3316 | 3765 | A |
| `decision.cu_price_intra_lambdas` | 0 | [0, 4] | nc-encoder/src/params/decision.rs:129 | hevc:DEF=0.1 hevc:fast=0.0032 | screened, cpu-measured, tuner x26 | 136 | A |
| `decision.distortion_row_step` | 1 | [1, 2] | nc-encoder/src/params/decision.rs:252 | - | tuner x1 | 3 | B |
| `decision.early_skip` | 0 | [0, 4] | nc-encoder/src/params/decision.rs:242 | hevc:fast=1 hevc:faster=1 | screened, cpu-measured | 32 | A |
| `decision.exact_finalists` | 0 | [0, 4] | nc-encoder/src/params/decision.rs:145 | h264:veryfast=2 vp9:veryfast=2 | screened | 49 | B |
| `decision.exact_rank_margin` | 0 | [0, 4] | nc-encoder/src/params/decision.rs:216 | hevc:faster=1.5 av1:fast=1.1 av1:faster=1.1 av1:l2-fast=1.1 av1:l2-medium=1.188 av1:l3-fast=1.1 av1:veryfast=1.1 vvc:fast=1 vvc:faster=1 | screened, cpu-measured, tuner x3114 | 3390 | A |
| `decision.final_intra_candidate` | 1 | [0, 1] | nc-encoder/src/params/decision.rs:124 | hevc:veryslow=0 | tuner x8 | 68 | B |
| `decision.final_intra_energy_ratio` | 4 | [0, 64] | nc-encoder/src/params/decision.rs:111 | h264:slow=0 h264:slower=0 | screened | 58 | A |
| `decision.final_intra_gate_lambdas` | 0.03 | [0, 4] | nc-encoder/src/params/decision.rs:120 | - | screened | 6 | A |
| `decision.final_margin_lambdas` | 0.1 | [0, 4] | nc-encoder/src/params/decision.rs:109 | h264:DEF=0.03 vvc:DEF=0.03 vvc:slower=0.02475 | screened, tuner x189 | 394 | A |
| `decision.final_max_winner_lambdas` | 0 | [0, 64] | nc-encoder/src/params/decision.rs:115 | h264:DEF=1 vvc:DEF=1 | unknown | 141 | A |
| ~~`decision.final_price_min_lambdas`~~ (deleted 2026-12-03) | 0 | [0, 4] | nc-encoder/src/params/decision.rs:113 | - | screened | 18 | A. |
| `decision.final_skip_candidate` | 1 | [0, 1] | nc-encoder/src/params/decision.rs:122 | - | unknown | 28 | B |
| `decision.final_stage` | 0 | [0, 1] | nc-encoder/src/params/decision.rs:107 | h264:DEF=1 hevc:slower=1 hevc:veryslow=1 vvc:DEF=1 | screened, loop, cpu-measured, tuner x237 | 558 | B |
| `decision.intra_direction_bits` | 3 | [0, 64] | nc-encoder/src/params/decision.rs:77 | - | unknown | 0 | A |
| `decision.intra_directional` | 0 | [0, 1] | nc-encoder/src/params/decision.rs:73 | hevc:DEF=1 av1:DEF=1 av2:slower=1 vvc:DEF=1 | screened, cpu-measured, tuner x45 | 150 | B |
| `decision.intra_directional_dc_ratio` | 4 | [1, 16] | nc-encoder/src/params/decision.rs:75 | hevc:DEF=2 vvc:DEF=2 | unknown | 0 | A |
| `decision.intra_gate_lambdas` | 0 | [0, 4] | nc-encoder/src/params/decision.rs:39 | - | unknown | 44 | A. |
| `decision.intra_gate_variance` | 64 | [0, 1024] | nc-encoder/src/params/decision.rs:25 | h264:DEF=16 hevc:DEF=0 av1:slower=16 vp9:DEF=6.857 vp9:fast=6.857 vp9:faster=6.857 vp9:l2-fast=49.042 vp9:l3-fast=49.042 vp9:veryfast=6.857 ... | screened, cpu-measured, tuner x2197 | 2718 | A |
| `decision.intra_split_key_scale` | 1 | [0, 4] | nc-encoder/src/params/decision.rs:56 | h264:DEF=0.46 h264:veryfast=0.7 | screened, cpu-measured | 10 | B |
| `decision.intra_split_lambdas` | 0 | [0, 64] | nc-encoder/src/params/decision.rs:48 | h264:DEF=0.651 hevc:DEF=2 hevc:slower=1 | cpu-measured | 6 | A |
| `decision.intra_test_dc` | 1 | [0, 1] | nc-encoder/src/params/decision.rs:62 | av1:DEF=0 | cpu-measured, tuner x10 | 18 | B |
| `decision.lambda_scale` | 1 | [0.5, 2] | nc-encoder/src/params/decision.rs:183 | h264:DEF=0.6625 av1:l2-medium=1.006 vvc:DEF=0.9125 vvc:fast=0.8 vvc:faster=0.8 | screened, cpu-measured, tuner x2738 | 2888 | A |
| `decision.max_cheap_vectors` | 16 | [1, 16] | nc-encoder/src/params/decision.rs:207 | hevc:faster=2 vvc:fast=2 vvc:faster=2 | cpu-measured, tuner x401 | 476 | B |
| `decision.new_rate_scale` | 1 | [0, 1] | nc-encoder/src/params/decision.rs:218 | - | reference | 4 | A |
| `decision.noise_skip` | 0 | [0, 8] | nc-encoder/src/params/decision.rs:229 | - | unknown | 30 | A |
| `decision.noise_skip_chroma_ratio` | 1 | [0.25, 4] | nc-encoder/src/params/decision.rs:233 | - | unknown | 30 | A |
| `decision.noise_skip_still_translation` | 0 | [0, 1] | nc-encoder/src/params/decision.rs:231 | - | fitted | 0 | A. |
| `decision.nonbase_disposable_only` | 0 | [0, 1] | nc-encoder/src/params/decision.rs:191 | h264:DEF=1 | screened, tuner x2 | 44 | C |
| `decision.nonbase_min_quantizer` | 0 | [0, 1] | nc-encoder/src/params/decision.rs:193 | h264:faster=0.5 vp9:DEF=0.5 | screened | 51 | B |
| `decision.psy_strength` | 0 | [0, 2] | nc-encoder/src/params/decision.rs:254 | - | reference, tuner x115 | 147 | C. |
| `decision.rank_dc_weight` | 0 | [0, 1] | nc-encoder/src/params/decision.rs:71 | h264:DEF=1 | screened | 27 | A |
| `decision.refine_cheap_min_lambdas` | 0.05 | [0, 64] | nc-encoder/src/params/decision.rs:197 | h264:DEF=0 hevc:DEF=0 av1:l2-medium=0.06122 vp9:slower=0 av2:slower=0 vvc:veryslow=0 | tuner x595 | 877 | A |
| `decision.refine_cheap_vector` | 1 | [0, 1] | nc-encoder/src/params/decision.rs:195 | h264:faster=0 h264:veryfast=0 hevc:faster=0 av1:l2-fast=0 av1:l3-fast=0 av1:veryfast=0 vvc:fast=0 vvc:faster=0 | screened, cpu-measured, tuner x98 | 289 | B |
| `decision.second_reference` | 1 | [0, 1] | nc-encoder/src/params/decision.rs:12 | - | unknown | 8 | B |
| `decision.seed_refine_ratio` | 0 | [0, 4] | nc-encoder/src/params/decision.rs:199 | av1:DEF=1.1 av2:DEF=1.1 | screened, cpu-measured, tuner x40 | 178 | A |
| `decision.skip_no_refine_lambdas` | 0.25 | [0, 1] | nc-encoder/src/params/decision.rs:79 | h264:DEF=0.209951 h264:veryfast=0.105 hevc:DEF=0 vp9:fast=0 vp9:faster=0 vp9:l2-fast=0 vp9:l2-medium=0 vp9:l3-fast=0 vp9:l3-medium=0 vp9:slower=0 ... | screened, cpu-measured, tuner x250 | 604 | A |
| `decision.skip_no_refine_shift_bias` | 0 | [-0.5, 0.5] | nc-encoder/src/params/decision.rs:81 | h264:DEF=-0.0287115 hevc:DEF=0.0491521 vvc:DEF=0.0491521 | tuner x458 | 492 | A |
| `decision.skip_no_refine_shift_lambda` | 0 | [-0.5, 0.5] | nc-encoder/src/params/decision.rs:85 | h264:DEF=0.0428747 hevc:DEF=-0.0429776 vvc:DEF=-0.0429776 | tuner x446 | 480 | A |
| `decision.skip_no_refine_shift_noise` | 0 | [-0.5, 0.5] | nc-encoder/src/params/decision.rs:87 | h264:DEF=-0.0706535 hevc:DEF=0.0211403 vvc:DEF=0.0211403 | tuner x470 | 504 | A |
| `decision.skip_no_refine_shift_nonbase` | 0 | [-0.5, 0.5] | nc-encoder/src/params/decision.rs:83 | h264:DEF=-0.0527179 hevc:DEF=-0.0568535 vvc:DEF=-0.0568535 | tuner x508 | 542 | A |
| `decision.ssim_rd_strength` | 0 | [0, 2] | nc-encoder/src/params/decision.rs:256 | h264:slower=0.5 hevc:slow=0.5 hevc:slower=0.5 hevc:veryslow=0.5 av1:slow=0.5 av1:slower=0.5 vp9:slower=0.5 av2:slow=0.5 av2:slower=0.5 vvc:slow=0.5 ... | reference | 117 | C |
| `decision.static_skip` | 0 | [0, 8] | nc-encoder/src/params/decision.rs:238 | h264:DEF=1 | fitted, screened | 11 | A |
| `decision.static_skip_chroma_scale` | 1 | [0.25, 4] | nc-encoder/src/params/decision.rs:244 | h264:veryfast=1.56 | unknown | 0 | A |
| `decision.static_zero_vector` | 0 | [0, 1] | nc-encoder/src/params/decision.rs:246 | h264:veryfast=1 hevc:fast=1 vp9:faster=1 vp9:veryfast=1 | screened, cpu-measured, tuner x152 | 273 | A |
| `decision.subpel_fractional_bias` | 1 | [1, 1.5] | nc-encoder/src/params/decision.rs:181 | h264:DEF=1.1 hevc:DEF=1.1 hevc:fast=1.1 hevc:faster=1.1 av1:l2-fast=1.1 av1:l3-fast=1.1 av1:veryfast=1.1 vp9:faster=1.1 vp9:l2-fast=1.1 ... | tuner x114 | 251 | A |
| `decision.subpel_half_only` | 0 | [0, 1] | nc-encoder/src/params/decision.rs:165 | vp9:veryfast=1 nonbase: h264:DEF=1 h264:fast=1 h264:faster=1 h264:slow=0 h264:slower=0 h264:veryfast=1 | tuner x62 | 141 | B |
| `decision.subpel_move_bias` | 1 | [1, 1.5] | nc-encoder/src/params/decision.rs:177 | h264:DEF=1.20124 hevc:DEF=1.1 hevc:fast=1.1 hevc:faster=1.1 av1:l2-fast=1.1 av1:l3-fast=1.1 av1:veryfast=1.1 vp9:faster=1.1 vp9:l2-fast=1.1 ... | screened, reference, cpu-measured, tuner x662 | 801 | A |
| `decision.subpel_move_bias_nonzero` | 1 | [1, 1.5] | nc-encoder/src/params/decision.rs:179 | h264:DEF=1.06673 hevc:DEF=1.1 hevc:fast=1.1 hevc:faster=1.1 av1:l2-fast=1.1 av1:l3-fast=1.1 av1:veryfast=1.1 vp9:faster=1.1 vp9:l2-fast=1.1 ... | reference | 135 | A |
| `decision.subpel_quarter_needs_half_move` | 0 | [0, 1] | nc-encoder/src/params/decision.rs:159 | h264:fast=1 h264:faster=1 h264:veryfast=1 hevc:fast=1 hevc:faster=1 vp9:faster=1 vp9:l2-fast=1 vp9:l3-fast=1 vp9:veryfast=1 vvc:fast=1 vvc:faster=1 | screened, cpu-measured, tuner x83 | 241 | B |
| `decision.subpel_quarter_predict` | 0 | [0, 2] | nc-encoder/src/params/decision.rs:169 | hevc:fast=2 hevc:faster=2 av1:faster=2 av1:veryfast=2 vp9:fast=1 vp9:faster=1 vp9:veryfast=1 av2:faster=2 vvc:fast=1 vvc:faster=1 | screened, cpu-measured, tuner x133 | 307 | B |
| `decision.subpel_quarter_predict_strength` | 0.05 | [0, 1] | nc-encoder/src/params/decision.rs:171 | - | unknown | 0 | A |
| `decision.subpel_seed_shift_bias` | 0 | [-0.5, 0.5] | nc-encoder/src/params/decision.rs:147 | h264:DEF=0.0868404 hevc:DEF=-0.0157777 vvc:DEF=-0.0157777 | tuner x496 | 530 | A |
| `decision.subpel_seed_shift_lambda` | 0 | [-0.5, 0.5] | nc-encoder/src/params/decision.rs:151 | h264:DEF=-0.0330413 hevc:DEF=-0.028532 vvc:DEF=-0.028532 | tuner x446 | 480 | A |
| `decision.subpel_seed_shift_noise` | 0 | [-0.5, 0.5] | nc-encoder/src/params/decision.rs:153 | h264:DEF=0.0449226 hevc:DEF=0.0119113 vvc:DEF=0.0119113 | tuner x470 | 504 | A |
| `decision.subpel_seed_shift_nonbase` | 0 | [-0.5, 0.5] | nc-encoder/src/params/decision.rs:149 | h264:DEF=0.13465 hevc:DEF=0.0466947 vvc:DEF=0.0466947 | tuner x482 | 516 | A |
| `decision.subpel_seed_shift_size` | 0 | [-0.5, 0.5] | nc-encoder/src/params/decision.rs:155 | h264:DEF=-0.0143166 hevc:DEF=-0.00550283 vvc:DEF=-0.00550283 | tuner x446 | 480 | A |
| `decision.subpel_seed_shift_zero_mv` | 0 | [-0.5, 0.5] | nc-encoder/src/params/decision.rs:157 | h264:DEF=0.170256 hevc:DEF=0.0416859 vvc:DEF=0.0416859 | tuner x446 | 480 | A |
| `decision.subpel_walk` | 0 | [0, 2] | nc-encoder/src/params/decision.rs:175 | h264:DEF=1 av1:fast=2 av1:faster=2 av1:l2-fast=2 av1:l3-fast=2 av1:veryfast=2 vp9:slower=1 av2:fast=2 av2:faster=2 av2:slower=1 vvc:slower=1 ... | reference, tuner x310 | 766 | B |
| `decision.subpel_walk_max_noise_sigma` | 127.5 | [0, 127.5] | nc-encoder/src/params/decision.rs:173 | av1:fast=0.5 av1:faster=0.5 av1:l2-fast=0.5 av1:l3-fast=0.5 av1:veryfast=0.5 av2:fast=41 av2:faster=0.5 | tuner x111 | 286 | A |
| `decision.winner_refine_gate_scale` | 1 | [0.0625, 64] | nc-encoder/src/params/decision.rs:143 | - | unknown | 0 | A |
| `decision.winner_walk_keeps_skip` | 1 | [0, 1] | nc-encoder/src/params/decision.rs:100 | hevc:veryslow=0 av1:DEF=0 vp9:DEF=0 av2:DEF=0 | tuner x9 | 29 | B |
| `decision.winner_walk_min_lambdas` | 0 | [0, 4] | nc-encoder/src/params/decision.rs:98 | h264:DEF=0.25 vp9:DEF=0.25 | cpu-measured, tuner x48 | 139 | A |
| `decision.winner_walk_square` | 0 | [0, 1] | nc-encoder/src/params/decision.rs:96 | h264:slow=1 h264:slower=1 | unknown | 298 | B |
| `decision.winner_walk_steps` | 0 | [0, 3] | nc-encoder/src/params/decision.rs:94 | h264:DEF=2 h264:slow=3 h264:slower=3 hevc:slower=2 hevc:veryslow=3 av1:slower=3 vp9:DEF=3 av2:slower=3 vvc:veryslow=3 | screened, reference, cpu-measured, tuner x329 | 708 | B |
| `effort.key_regular_fraction` | 1 | [0, 1] | nc-encoder/src/params/coding_tools.rs:94 | - | tuner x240 | 308 | B |
| ~~`effort.key_regular_fraction_ln_interval`~~ (deleted 2026-12-03) | 0 | [-1, 1] | nc-encoder/src/params/coding_tools.rs:98 | - | tuner x115 | 117 | B. |
| `effort.key_regular_proxy` | 0 | [0, 16] | nc-encoder/src/params/coding_tools.rs:96 | - | unknown | 0 | A. |
| `effort.light_nonbase_only` | 0 | [0, 1] | nc-encoder/src/params/coding_tools.rs:100 | hevc:fast=1 av1:faster=1 av1:veryfast=1 av2:fast=1 av2:faster=1 | reference, tuner x97 | 399 | B |
| `effort.regular_fraction` | 1 | [0, 1] | nc-encoder/src/params/coding_tools.rs:90 | hevc:fast=0.174 av1:faster=0 av1:veryfast=0 av2:faster=0 | screened, loop, cpu-measured, tuner x516 | 861 | B |
| `effort.spread_weight` | 1 | [0, 4] | nc-encoder/src/params/coding_tools.rs:92 | - | tuner x248 | 256 | A |
| `filter.cdef_max_reuse` | 7 | [1, 64] | nc-encoder/src/params/coding_tools.rs:17 | - | unknown | 0 | B |
| ~~`filter.cdef_reuse_proxy`~~ (deleted 2026-12-03) | 0 | [0, 8] | nc-encoder/src/params/coding_tools.rs:15 | - | tuner x252 | 276 | A. |
| ~~`filter.deblock_skip_proxy`~~ (deleted 2026-12-03) | 0 | [0, 8] | nc-encoder/src/params/coding_tools.rs:13 | - | unknown | 2 | A. |
| `filter.deblock_skip_share` | 1 | [0, 1] | nc-encoder/src/params/coding_tools.rs:11 | - | reference, tuner x232 | 252 | A |
| `filter.usage_base` | 0 | [0, 1] | nc-encoder/src/params/coding_tools.rs:25 | vvc:fast=1 | screened, cpu-measured | 20 | A |
| ~~`filter.usage_off_runs`~~ (deleted 2026-12-03) | 0 | [0, 8] | nc-encoder/src/params/coding_tools.rs:21 | - | unknown | 0 | A. |
| `filter.usage_quiet_share` | 0 | [0, 1] | nc-encoder/src/params/coding_tools.rs:19 | hevc:DEF=0.75 hevc:fast=0.177 vvc:DEF=0.75 | screened, cpu-measured, tuner x77 | 120 | A |
| `filter.usage_refresh` | 8 | [1, 64] | nc-encoder/src/params/coding_tools.rs:23 | - | unknown | 0 | B |
| `gate.interp_search_max_gain` | 1 | [0, 1] | nc-encoder/src/work_gate.rs:44 | av1:DEF=0.25 | unknown | 3 | A |
| `gate.partial_transform_min_quantizer` | 0 | [0, 1.1] | nc-encoder/src/work_gate.rs:38 | av1:veryfast=0.5 | screened | 76 | A |
| `gate.tx_split_min_nonzero` | 1 | [1, 64] | nc-encoder/src/work_gate.rs:42 | - | unknown | 20 | A |
| `gate.tx_split_skip_min_quantizer` | 1.1 | [0, 1.1] | nc-encoder/src/work_gate.rs:40 | - | unknown | 23 | A |
| `grain.chroma` | 0 | [0, 1] | nc-av1/src/grain.rs:42 | - | unknown | 0 | N. |
| `grain.enable` | 0 | [0, 1] | nc-av1/src/grain.rs:26 | - | unknown | 0 | N. |
| `grain.flat_structure` | 2 | [0.25, 16] | nc-av1/src/grain.rs:32 | - | unknown | 0 | N |
| `grain.lag` | 3 | [0, 3] | nc-av1/src/grain.rs:30 | - | unknown | 0 | N |
| `grain.loss_cap` | 1 | [0, 4] | nc-av1/src/grain.rs:36 | - | unknown | 0 | N |
| `grain.max_kurtosis` | 5 | [3, 20] | nc-av1/src/grain.rs:34 | - | unknown | 0 | N |
| `grain.min_strength` | 1 | [0, 32] | nc-av1/src/grain.rs:44 | - | unknown | 0 | N |
| `grain.period` | 16 | [1, 64] | nc-av1/src/grain.rs:38 | - | unknown | 0 | N |
| `grain.smoothing` | 0.5 | [0.05, 1] | nc-av1/src/grain.rs:40 | - | unknown | 0 | N |
| `grain.strength` | 1 | [0, 4] | nc-av1/src/grain.rs:28 | - | unknown | 0 | N |
| `h264.cavlc` | 0 | [0, 1] | nc-h264/src/backend.rs:282 | - | unknown | 6 | N. |
| `h264.chroma_qp_offset` | -3 | [-12, 12] | nc-h264/src/backend.rs:157 | - | cpu-measured, tuner x540 | 565 | C |
| `h264.deblock_alpha_offset` | 0 | [-6, 6] | nc-h264/src/backend.rs:266 | - | unknown | 8 | C |
| `h264.deblock_beta_offset` | 0 | [-6, 6] | nc-h264/src/backend.rs:268 | - | unknown | 7 | C |
| ~~`h264.deblock_beta_offset_qp_from`~~ (deleted 2026-12-03) | 0 | [0, 51] | nc-h264/src/backend.rs:276 | - | unknown | 0 | C. |
| `h264.deblock_inter` | 1 | [0, 1] | nc-h264/src/backend.rs:264 | - | screened, cpu-measured, tuner x49 | 79 | B |
| `h264.eliminate_chroma_ac` | 3.91554 | [0, 10] | nc-h264/src/backend.rs:167 | - | tuner x20 | 21 | B |
| `h264.eliminate_luma_8x8` | 2.30317 | [0, 10] | nc-h264/src/backend.rs:163 | - | reference, tuner x466 | 469 | B |
| `h264.eliminate_luma_mb` | 6 | [0, 16] | nc-h264/src/backend.rs:165 | - | tuner x305 | 307 | B |
| `h264.exact_ranking` | 1 | [0, 1] | nc-h264/src/backend.rs:150 | h264:veryfast=0 | screened, reference, cpu-measured, tuner x88 | 148 | B |
| `h264.final_chroma` | 0 | [0, 1] | nc-h264/src/backend.rs:303 | h264:slow=1 h264:slower=1 | unknown | 44 | B |
| ~~`h264.inter_intra_dc_only`~~ (deleted 2026-12-03) | 0 | [0, 1] | nc-h264/src/backend.rs:119 | - | unknown | 50 | B. |
| `h264.inter_rounding_divisor` | 5.60279 | [2, 16] | nc-h264/src/backend.rs:161 | - | tuner x699 | 709 | A |
| `h264.inter_zero_chroma_scale` | 1 | [1, 4] | nc-h264/src/backend.rs:159 | - | tuner x518 | 530 | A |
| `h264.inter_zero_luma_scale` | 1 | [1, 4] | nc-h264/src/backend.rs:152 | h264:fast=1.25 h264:faster=1.25 h264:veryfast=1.25 nonbase: h264:DEF=3 h264:slow=1 h264:slower=1 | screened, tuner x826 | 966 | A |
| `h264.intra4x4_all_modes` | 0 | [0, 1] | nc-h264/src/backend.rs:201 | h264:DEF=1 | tuner x90 | 142 | B |
| `h264.intra4x4_gate_satd` | 24.3143 | [0, 64] | nc-h264/src/backend.rs:81 | - | tuner x412 | 530 | A |
| `h264.intra8x8` | 0 | [0, 2] | nc-h264/src/backend.rs:207 | h264:DEF=2 h264:veryfast=1 | screened, cpu-measured, tuner x68 | 192 | B |
| `h264.intra8x8_all_modes` | 0 | [0, 1] | nc-h264/src/backend.rs:211 | h264:slower=1 | tuner x3 | 47 | B |
| `h264.intra8x8_gate_satd` | 24.3143 | [0, 64] | nc-h264/src/backend.rs:209 | h264:DEF=9.6 | screened, cpu-measured, tuner x156 | 240 | A |
| `h264.intra8x8_rd_candidates` | 0 | [0, 9] | nc-h264/src/backend.rs:218 | - | unknown | 31 | B |
| `h264.intra_rd` | 0 | [0, 2] | nc-h264/src/backend.rs:195 | h264:DEF=2 h264:fast=1 h264:faster=1 | screened, cpu-measured, tuner x157 | 253 | A |
| `h264.intra_rd_candidates` | 9 | [1, 9] | nc-h264/src/backend.rs:197 | h264:DEF=5 | screened, cpu-measured, tuner x13 | 74 | B |
| `h264.keyframe_qp_offset` | 6 | [0, 12] | nc-h264/src/backend.rs:79 | - | tuner x273 | 291 | C |
| `h264.partition_search` | 1 | [0, 1] | nc-h264/src/backend.rs:114 | h264:veryfast=0 | screened, cpu-measured, tuner x52 | 96 | B |
| `h264.residual_rd_lambda` | 0 | [0, 4] | nc-h264/src/backend.rs:179 | h264:slower=0.315 | tuner x675 | 717 | A |
| `h264.scaling_list` | 0 | [0, 1] | nc-h264/src/backend.rs:297 | h264:DEF=1 | unknown | 56 | B |
| ~~`h264.skip_pred_sad`~~ (deleted 2026-12-03) | 0 | [0, 8] | nc-h264/src/backend.rs:174 | - | screened | 15 | A. |
| `h264.split_gate_lambda` | 0 | [0, 4] | nc-h264/src/backend.rs:90 | h264:DEF=0.8 h264:faster=1.8 | tuner x757 | 857 | A |
| `h264.split_gate_satd` | 33.3477 | [0, 96] | nc-h264/src/backend.rs:83 | h264:veryfast=96 | tuner x303 | 384 | A |
| ~~`h264.split_refine_mv16`~~ (deleted 2026-12-03) | 0 | [0, 1] | nc-h264/src/backend.rs:109 | - | cpu-measured, tuner x46 | 67 | B. |
| `h264.split_refine_steps` | 2 | [0, 2] | nc-h264/src/backend.rs:103 | h264:veryfast=1 | tuner x1 | 47 | B |
| `h264.split_uniform_qpel` | 4 | [0, 8] | nc-h264/src/backend.rs:98 | h264:DEF=0 | screened, reference, cpu-measured, tuner x204 | 268 | B |
| ~~`h264.subpel_skip_lambda`~~ (deleted 2026-12-03) | 0 | [0, 1] | nc-h264/src/backend.rs:137 | - | unknown | 19 | A. |
| `h264.subpel_skip_variance` | 24 | [0, 64] | nc-h264/src/backend.rs:121 | - | tuner x199 | 247 | A |
| `h264.transform_size_rd` | 0 | [0, 1] | nc-h264/src/backend.rs:189 | h264:slower=1 | tuner x52 | 98 | A |
| ~~`h264.trellis_i16x16`~~ (deleted 2026-12-03) | 0 | [0, 1] | nc-h264/src/backend.rs:184 | - | tuner x1 | 31 | B. |
| `h264.trellis_i8x8` | 0 | [0, 1] | nc-h264/src/backend.rs:228 | - | unknown | 22 | B |
| `h264.trellis_intra_final` | 0 | [0, 1] | nc-h264/src/backend.rs:250 | - | reference, cpu-measured | 0 | B. |
| `h264.trellis_intra_lambda_ratio` | 1 | [0.1, 2] | nc-h264/src/backend.rs:237 | - | unknown | 16 | A |
| `hevc.b_slice_min_share` | 0 | [0, 1] | nc-hevc/src/backend.rs:705 | - | cpu-measured | 27 | A. |
| `hevc.b_slice_retry` | 8 | [1, 64] | nc-hevc/src/backend.rs:707 | - | unknown | 0 | B |
| `hevc.chroma_inter_rounding` | 128 | [0, 256] | nc-hevc/src/backend.rs:653 | - | tuner x154 | 176 | A |
| `hevc.chroma_qp_offset` | -3 | [-12, 12] | nc-hevc/src/backend.rs:647 | - | tuner x548 | 584 | C |
| `hevc.coarse_inter_intra` | 1 | [0, 1] | nc-hevc/src/backend.rs:747 | hevc:slower=0 hevc:veryslow=0 | cpu-measured, tuner x67 | 126 | B |
| `hevc.column_zero_scale` | 1 | [1, 4] | nc-hevc/src/backend.rs:713 | - | tuner x653 | 655 | A |
| ~~`hevc.deblock_beta_offset`~~ (deleted 2026-12-03) | 0 | [-6, 6] | nc-hevc/src/backend.rs:692 | - | tuner x12 | 28 | C. |
| `hevc.deblock_inter` | 1 | [0, 1] | nc-hevc/src/backend.rs:709 | - | unknown | 8 | B |
| ~~`hevc.deblock_tc_offset`~~ (deleted 2026-12-03) | 0 | [-6, 6] | nc-hevc/src/backend.rs:694 | - | tuner x12 | 28 | C. |
| `hevc.early_merge_lambdas` | 0 | [0, 1] | nc-hevc/src/backend.rs:779 | hevc:faster=0.03 | tuner x673 | 729 | A |
| `hevc.fast_forward16` | 1 | [0, 1] | nc-hevc/src/backend.rs:717 | - | cpu-measured | 25 | B |
| `hevc.fast_forward32` | 1 | [0, 1] | nc-hevc/src/backend.rs:719 | - | unknown | 25 | B |
| `hevc.forward_zero_columns` | 1 | [0, 1] | nc-hevc/src/backend.rs:729 | - | cpu-measured | 1 | B |
| `hevc.inter_intra_dc_only` | 0 | [0, 1] | nc-hevc/src/backend.rs:772 | - | unknown | 57 | B |
| `hevc.inter_intra_dc_only_max_log2` | 6 | [3, 6] | nc-hevc/src/backend.rs:777 | - | unknown | 0 | B |
| ~~`hevc.inter_intra_smooth`~~ (deleted 2026-12-03) | 0 | [0, 1] | nc-hevc/src/backend.rs:768 | - | unknown | 0 | B. |
| `hevc.inter_rounding` | 128 | [0, 256] | nc-hevc/src/backend.rs:651 | hevc:DEF=109 hevc:fast=85 hevc:faster=85 | screened, reference, cpu-measured, tuner x711 | 753 | A |
| `hevc.inter_tu_split` | 1 | [0, 1] | nc-hevc/src/backend.rs:813 | hevc:faster=0 | screened, reference, cpu-measured | 43 | B |
| ~~`hevc.inter_tu_split_min_cost`~~ (deleted 2026-12-03) | 0 | [0, 64] | nc-hevc/src/backend.rs:817 | - | cpu-measured, tuner x148 | 148 | A. |
| `hevc.inter_tu_split_spread` | 2 | [1, 4] | nc-hevc/src/backend.rs:819 | - | unknown | 24 | B |
| `hevc.intra_leaf_cost` | 1 | [0, 1] | nc-hevc/src/backend.rs:795 | hevc:faster=0 | screened, tuner x48 | 74 | A |
| `hevc.intra_nxn` | 1 | [0, 1] | nc-hevc/src/backend.rs:797 | hevc:fast=0 hevc:faster=0 | cpu-measured | 38 | B |
| `hevc.intra_rd_candidates` | 1 | [1, 8] | nc-hevc/src/backend.rs:763 | hevc:slower=6 hevc:veryslow=8 | tuner x95 | 166 | B |
| `hevc.intra_rounding` | 171 | [0, 256] | nc-hevc/src/backend.rs:649 | hevc:DEF=209 | screened, reference, tuner x525 | 542 | A |
| `hevc.intra_tu_depth` | 2 | [0, 2] | nc-hevc/src/backend.rs:799 | hevc:fast=1 hevc:faster=0 | tuner x29 | 65 | B |
| `hevc.intra_tu_split_min_cost` | 1 | [0, 64] | nc-hevc/src/backend.rs:807 | hevc:veryslow=0 | cpu-measured | 40 | A |
| `hevc.intra_tu_split_spread` | 1 | [1, 4] | nc-hevc/src/backend.rs:803 | - | cpu-measured | 35 | B |
| `hevc.key_intra_coarse` | 0 | [0, 1] | nc-hevc/src/backend.rs:770 | hevc:faster=1 | unknown | 19 | B |
| `hevc.lambda_scale` | 1 | [0.25, 4] | nc-hevc/src/backend.rs:711 | - | reference, tuner x692 | 696 | A |
| `hevc.max_transform_log2` | 5 | [4, 5] | nc-hevc/src/backend.rs:637 | - | cpu-measured | 38 | B |
| `hevc.merge_candidates` | 2 | [1, 5] | nc-hevc/src/backend.rs:660 | hevc:DEF=4 nonbase: hevc:fast=4 | screened, cpu-measured, tuner x40 | 152 | B |
| `hevc.partial_forward` | 0 | [0, 2] | nc-hevc/src/backend.rs:737 | hevc:faster=1 | reference, cpu-measured | 54 | B |
| `hevc.pre_transform_zero_scale` | 2 | [1, 4] | nc-hevc/src/backend.rs:783 | nonbase: hevc:fast=3.74 hevc:faster=4 | tuner x691 | 828 | A |
| `hevc.sao_band` | 0 | [0, 1] | nc-hevc/src/backend.rs:684 | hevc:slower=1 hevc:veryslow=1 | cpu-measured, tuner x85 | 132 | B |
| `hevc.sao_chroma` | 1 | [0, 1] | nc-hevc/src/backend.rs:664 | hevc:fast=0 hevc:faster=0 | screened, cpu-measured, tuner x2 | 40 | B |
| `hevc.sao_luma` | 1 | [0, 1] | nc-hevc/src/backend.rs:662 | - | unknown | 9 | B |
| `hevc.sao_luma_lambda_scale` | 1 | [0.25, 16] | nc-hevc/src/backend.rs:690 | - | tuner x524 | 527 | A |
| `hevc.sao_search_interval` | 4 | [1, 8] | nc-hevc/src/backend.rs:688 | hevc:veryslow=1 | cpu-measured, tuner x95 | 153 | B |
| `hevc.sao_stats_row_step` | 4 | [1, 4] | nc-hevc/src/backend.rs:680 | hevc:DEF=2 hevc:veryslow=1 | fitted, screened, cpu-measured | 71 | B |
| `hevc.scaling_list` | 1 | [0, 1] | nc-hevc/src/backend.rs:676 | - | screened | 53 | B |
| `hevc.shave_gap` | 8 | [0, 16] | nc-hevc/src/backend.rs:785 | - | reference, tuner x12 | 14 | B |
| `hevc.trial_full_intra` | 1 | [0, 1] | nc-hevc/src/backend.rs:760 | - | screened, reference, cpu-measured | 6 | B |
| `hevc.tu16_chroma_concentration` | 0.5 | [0, 1] | nc-hevc/src/backend.rs:639 | hevc:DEF=0 | screened, reference, cpu-measured, tuner x678 | 725 | A |
| `hold.code_skip` | 0 | [0, 1] | nc-encoder/src/params.rs:448 | - | unknown | 6 | N. |
| `hold.enable` | 1 | [0, 1] | nc-encoder/src/params.rs:440 | - | unknown | 7 | N |
| `hold.recur_frames` | 8 | [0, 64] | nc-encoder/src/params.rs:442 | - | screened | 0 | C |
| `hold.refine_fullness` | 0.5 | [0, 1] | nc-encoder/src/params.rs:446 | - | unknown | 12 | C |
| `hold.refine_octaves` | 1 | [0, 8] | nc-encoder/src/params.rs:444 | - | unknown | 0 | C |
| `layers.adaptive` | 1 | [0, 1] | nc-encoder/src/params.rs:341 | - | unknown | 182 | C |
| `layers.adaptive_deep_max_camera_motion` | 64 | [0, 64] | nc-encoder/src/params.rs:414 | - | unknown | 1 | A |
| `layers.adaptive_enter_ratio` | 0.9 | [0.5, 1] | nc-encoder/src/params.rs:353 | - | unknown | 0 | C |
| `layers.adaptive_max_camera_jitter` | 64 | [0, 64] | nc-encoder/src/params.rs:367 | h264:DEF=2 h264:fast=2 h264:faster=2 h264:veryfast=2 av1:faster=2 av1:veryfast=8 av2:fast=2 av2:faster=8 | tuner x2 | 353 | A |
| `layers.adaptive_max_camera_motion` | 2 | [0, 64] | nc-encoder/src/params.rs:343 | h264:DEF=16 h264:fast=16 h264:faster=16 h264:veryfast=16 av1:faster=16 av1:veryfast=64 av2:fast=16 av2:faster=64 | screened, cpu-measured | 351 | A |
| `layers.adaptive_max_compensable` | 0.4 | [0, 1] | nc-encoder/src/params.rs:351 | h264:DEF=1 h264:fast=1 h264:faster=1 h264:veryfast=1 av1:faster=1 av1:veryfast=1 av2:fast=1 av2:faster=1 | unknown | 234 | A |
| `layers.adaptive_max_inheritance_loss` | 4 | [0, 4] | nc-encoder/src/params.rs:383 | - | unknown | 3 | A |
| `layers.adaptive_max_noise_residual` | 1.3 | [0, 64] | nc-encoder/src/params.rs:377 | - | fitted | 7 | A |
| `layers.adaptive_max_repeat_share` | 1 | [0, 1] | nc-encoder/src/params.rs:363 | h264:DEF=0.25 h264:fast=0.25 h264:faster=0.25 h264:veryfast=0.25 av1:faster=0.25 av2:fast=0.25 | fitted | 221 | A |
| `layers.adaptive_max_static` | 1 | [0, 1] | nc-encoder/src/params.rs:365 | h264:DEF=0.68 h264:fast=0.68 h264:faster=0.68 h264:veryfast=0.68 av1:faster=0.68 av2:fast=0.68 av2:faster=0.68 | unknown | 256 | A |
| `layers.adaptive_min_quantizer` | 0 | [0, 1] | nc-encoder/src/params.rs:416 | - | unknown | 6 | C. |
| `layers.adaptive_min_still` | 0 | [0, 1] | nc-encoder/src/params.rs:358 | - | unknown | 3 | A. |
| `layers.adaptive_noise_compensable` | 0.03 | [0, 1] | nc-encoder/src/params.rs:389 | - | unknown | 0 | A |
| `layers.base_cadence` | 1 | [0, 1] | nc-encoder/src/params.rs:336 | - | screened | 3 | C |
| `layers.base_step_ratio` | 0.4 | [0.1, 1] | nc-encoder/src/params.rs:310 | - | screened, reference | 0 | N |
| `layers.cbr_base_step_ratio` | 0.35 | [0.1, 1] | nc-encoder/src/params.rs:319 | - | unknown | 2 | C |
| `layers.cbr_base_step_ratio_two` | 0.5 | [0.1, 1] | nc-encoder/src/params.rs:325 | - | unknown | 9 | C |
| `layers.cbr_middle_step_ratio` | 0.7 | [0.1, 1] | nc-encoder/src/params.rs:327 | - | unknown | 0 | C |
| `layers.count` | 1 | [1, 3] | nc-encoder/src/params.rs:394 | h264:DEF=3 h264:fast=3 h264:faster=3 h264:veryfast=3 av1:faster=3 av1:veryfast=3 av2:fast=3 av2:faster=3 | fitted, screened, cpu-measured | 281 | C |
| `layers.middle_step_ratio` | 0.7 | [0.1, 1] | nc-encoder/src/params.rs:312 | - | unknown | 0 | N |
| `layers.propagation` | 0 | [0, 1] | nc-encoder/src/params.rs:398 | hevc:slow=1 hevc:veryslow=1 av1:faster=1 av1:slow=1 av1:slower=1 av2:DEF=1 vvc:DEF=1 | screened, cpu-measured, tuner x17 | 151 | C |
| `layers.propagation_flat` | 0 | [0, 1] | nc-encoder/src/params.rs:402 | hevc:slow=1 hevc:veryslow=1 av1:slow=1 av1:slower=1 av2:DEF=1 vvc:DEF=1 | unknown | 81 | C |
| `layers.propagation_gate` | 0 | [0, 8] | nc-encoder/src/params.rs:410 | - | unknown | 0 | A. |
| `layers.propagation_grid` | 1 | [0, 8] | nc-encoder/src/params.rs:406 | hevc:slow=3 hevc:veryslow=3 av1:faster=3 av1:slow=3 av1:slower=3 av2:DEF=3 vvc:DEF=3 | unknown | 117 | B |
| `layers.propagation_memory` | 0.5 | [0, 0.95] | nc-encoder/src/params.rs:404 | - | unknown | 0 | A |
| `layers.propagation_prekey` | 0 | [0, 1] | nc-encoder/src/params.rs:408 | hevc:slow=1 hevc:veryslow=1 av1:faster=1 av1:slow=1 av1:slower=1 av2:DEF=1 vvc:DEF=1 | unknown | 104 | C |
| `ltr.interval` | 0 | [0, 600] | nc-encoder/src/params.rs:467 | - | unknown | 0 | N. |
| `persist.reuse` | 1 | [0, 1] | nc-encoder/src/params/analysis.rs:152 | h264:veryfast=0 av1:veryfast=0 vp9:faster=0 vp9:veryfast=0 | screened, cpu-measured, tuner x32 | 57 | C |
| `persist.reuse_keys` | 2 | [0, 2] | nc-encoder/src/params/analysis.rs:165 | av1:l2-fast=1 av1:l2-medium=1 av1:l3-fast=1 av1:l3-medium=1 vp9:l2-fast=1 vp9:l2-medium=1 vp9:l3-fast=1 vp9:l3-medium=1 | screened | 135 | C |
| `persist.reuse_level_price` | 0 | [0, 1] | nc-encoder/src/params/analysis.rs:167 | vp9:DEF=1 vp9:l2-medium=1 vp9:l3-medium=1 | screened, cpu-measured, tuner x1 | 75 | C |
| `planner.bias_base` | 1100 | [800, 1400] | nc-encoder/src/params/planner.rs:22 | av1:l2-medium=1129 | tuner x1199 | 1212 | A |
| `planner.bias_max` | 1200 | [1000, 1500] | nc-encoder/src/params/planner.rs:28 | - | unknown | 2 | A |
| `planner.bias_min` | 900 | [700, 1100] | nc-encoder/src/params/planner.rs:26 | - | unknown | 2 | A |
| `planner.bias_q_slope` | 150 | [0, 400] | nc-encoder/src/params/planner.rs:24 | av1:l2-medium=155.2 | tuner x1112 | 1120 | A |
| `planner.dc_bits` | 4 | [0, 256] | nc-encoder/src/params/planner.rs:20 | - | reference | 0 | A |
| `planner.depth_removal_min_quantizer` | 0 | [0, 1] | nc-encoder/src/params/planner.rs:50 | hevc:DEF=0.86 av1:DEF=0.8 vp9:DEF=0.86 vp9:faster=0.5 vvc:DEF=0.8 | screened, tuner x452 | 639 | A |
| `planner.depth_removal_qp_scale` | 2 | [0, 8] | nc-encoder/src/params/planner.rs:48 | hevc:faster=4 av1:veryfast=8 vp9:l2-fast=1.08917 vp9:l3-fast=1.08917 av2:DEF=1 | screened, reference, cpu-measured, tuner x1659 | 1850 | A |
| `planner.depth_removal_th_16_8` | 0 | [0, 400] | nc-encoder/src/params/planner.rs:46 | hevc:faster=50 av1:l2-fast=50 av1:l3-fast=50 av1:veryfast=50 vp9:faster=50 vp9:l2-fast=50 vp9:l3-fast=50 vp9:veryfast=50 vvc:fast=50 vvc:faster=50 | tuner x860 | 1155 | A |
| `planner.depth_removal_th_32_16` | 0 | [0, 200] | nc-encoder/src/params/planner.rs:44 | hevc:faster=25 av1:l2-fast=25 av1:l3-fast=25 av1:veryfast=25 vp9:faster=25 vp9:l2-fast=44.6033 vp9:l3-fast=44.6033 vp9:veryfast=25 vvc:fast=25 ... | screened, tuner x1145 | 1458 | A |
| `planner.distortion_cap_per_lambda` | 0.125 | [0, 1] | nc-encoder/src/params/planner.rs:12 | - | tuner x460 | 472 | A |
| `planner.fine_floor_bias` | 0 | [-4, 4] | nc-encoder/src/params/planner.rs:58 | hevc:DEF=-0.05 av1:DEF=-0.05 vp9:slow=-0.05 av2:DEF=-0.05 vvc:DEF=-0.05 | screened, tuner x37 | 89 | A |
| `planner.fine_floor_camera` | 0 | [-4, 4] | nc-encoder/src/params/planner.rs:60 | hevc:DEF=-1 av1:DEF=-1 vp9:slow=-1 av2:DEF=-1 vvc:DEF=-1 | fitted, tuner x34 | 86 | A |
| `planner.fine_floor_motion_gain` | 0 | [-4, 4] | nc-encoder/src/params/planner.rs:64 | hevc:DEF=1 av1:DEF=1 vp9:slow=1 av2:DEF=1 vvc:DEF=1 | tuner x26 | 38 | A |
| `planner.fine_floor_residual` | 0 | [-4, 4] | nc-encoder/src/params/planner.rs:66 | - | tuner x26 | 26 | A. |
| ~~`planner.fine_floor_static`~~ (deleted 2026-12-03) | 0 | [-4, 4] | nc-encoder/src/params/planner.rs:62 | - | tuner x30 | 66 | A. |
| `planner.flip_direction` | 0 | [0, 2] | nc-encoder/src/params/planner.rs:157 | - | unknown | 4 | B. |
| `planner.flip_tree` | 0 | [0, 8] | nc-encoder/src/params/planner.rs:155 | - | unknown | 6 | B. |
| `planner.high_8x8_cost_variance` | 150000 | [5000, 1000000] | nc-encoder/src/params/planner.rs:35 | - | screened, reference, tuner x452 | 455 | A |
| `planner.inter_floor_motion_gate` | 0 | [0, 16] | nc-encoder/src/params/planner.rs:72 | - | screened | 64 | A. |
| `planner.inter_floor_sad_ratio` | 1 | [0, 1] | nc-encoder/src/params/planner.rs:77 | - | unknown | 54 | A |
| `planner.inter_min_log2` | 4 | [3, 5] | nc-encoder/src/params/planner.rs:54 | hevc:DEF=3 av1:DEF=3 vp9:slow=3 vp9:slower=3 av2:DEF=3 vvc:DEF=3 | screened, reference, cpu-measured, tuner x97 | 393 | B |
| `planner.intra_bias` | 1050 | [800, 1400] | nc-encoder/src/params/planner.rs:93 | - | screened, reference | 69 | A |
| ~~`planner.intra_flat_stop`~~ (deleted 2026-12-03) | 0 | [0, 16] | nc-encoder/src/params/planner.rs:101 | - | unknown | 19 | A. |
| `planner.intra_min_log2` | 3 | [3, 6] | nc-encoder/src/params/planner.rs:95 | av2:faster=4 | cpu-measured, tuner x32 | 116 | B |
| `planner.intra_plan` | 2 | [0, 2] | nc-encoder/src/params/planner.rs:82 | av1:veryfast=1 vp9:veryfast=1 | cpu-measured, tuner x26 | 125 | B |
| `planner.key_rd_deeper` | 1 | [0, 3] | nc-encoder/src/params/planner.rs:284 | hevc:slower=2 hevc:veryslow=2 vp9:slower=2 av2:slower=2 vvc:slower=2 vvc:veryslow=2 | tuner x181 | 730 | B |
| `planner.key_rd_leaf_first` | 0 | [0, 1] | nc-encoder/src/params/planner.rs:299 | - | unknown | 114 | B. |
| `planner.key_rd_margin` | 0 | [0, 4] | nc-encoder/src/params/planner.rs:291 | hevc:DEF=1.3 hevc:slow=1.2 hevc:slower=1.5 hevc:veryslow=1.5 av1:slow=1.2 av1:slower=1.2 vp9:slow=1.1 vp9:slower=1.5 av2:slow=1.2 av2:slower=1.5 ... | screened, cpu-measured, tuner x375 | 862 | A |
| ~~`planner.key_rd_margin_ln_interval`~~ (deleted 2026-12-03) | 0 | [-2, 2] | nc-encoder/src/params/planner.rs:297 | - | tuner x275 | 279 | A. |
| ~~`planner.key_rd_merge_margin`~~ (deleted 2026-12-03) | 0 | [0, 4] | nc-encoder/src/params/planner.rs:293 | - | unknown | 110 | A. |
| `planner.key_rd_shallower` | 1 | [0, 3] | nc-encoder/src/params/planner.rs:286 | hevc:slow=2 hevc:slower=2 hevc:veryslow=2 vp9:slower=2 av2:slower=2 vvc:slower=2 vvc:veryslow=2 | tuner x139 | 682 | B |
| `planner.key_rd_shape_leaves` | 1 | [0, 1] | nc-encoder/src/params/planner.rs:279 | - | unknown | 3 | B |
| `planner.key_rd_shape_min_cost` | 0 | [0, 64] | nc-encoder/src/params/planner.rs:282 | - | unknown | 0 | A. |
| `planner.key_rd_shapes` | 0 | [0, 1] | nc-encoder/src/params/planner.rs:275 | av1:slower=1 | screened | 23 | B |
| `planner.key_rd_split` | 0 | [0, 1] | nc-encoder/src/params/planner.rs:271 | hevc:DEF=1 av1:slow=1 av1:slower=1 vp9:slow=1 vp9:slower=1 av2:slow=1 av2:slower=1 vvc:slower=1 vvc:veryslow=1 | screened, cpu-measured, tuner x140 | 876 | B |
| `planner.key_shape_ratio` | 0 | [0, 2] | nc-encoder/src/params/planner.rs:99 | - | unknown | 0 | A. |
| `planner.lambda_scale` | 2 | [0.25, 8] | nc-encoder/src/params/planner.rs:8 | hevc:DEF=2.58125 hevc:faster=3.163 av1:l2-medium=2.418 vp9:DEF=2.379 vp9:faster=2.052 vp9:l2-fast=1.97221 vp9:l2-medium=3.1625 vp9:l3-fast=1.97221 ... | screened, tuner x3124 | 3381 | A |
| `planner.leaf_bits` | 0 | [0, 64] | nc-encoder/src/params/planner.rs:17 | - | tuner x72 | 72 | A. |
| `planner.noise_split` | 0 | [0, 1] | nc-encoder/src/params/planner.rs:10 | - | unknown | 3 | B |
| `planner.rd_split` | 0 | [0, 1] | nc-encoder/src/params/planner.rs:164 | hevc:slow=1 hevc:slower=1 hevc:veryslow=1 av1:slow=1 av1:slower=1 vp9:slow=1 vp9:slower=1 av2:slow=1 av2:slower=1 vvc:slow=1 vvc:slower=1 ... | screened, cpu-measured, tuner x32 | 491 | B |
| `planner.rd_split_context` | 0 | [0, 1] | nc-encoder/src/params/planner.rs:177 | hevc:slow=1 av1:slow=1 vp9:slow=1 av2:slow=1 vvc:slow=1 | tuner x189 | 540 | A |
| `planner.rd_split_deepen_context` | -1 | [-3, 3] | nc-encoder/src/params/planner.rs:179 | hevc:slower=0 vvc:slow=3 vvc:slower=-3 | tuner x317 | 402 | A |
| `planner.rd_split_deepen_residual` | 0 | [0, 4] | nc-encoder/src/params/planner.rs:185 | - | unknown | 35 | A. |
| ~~`planner.rd_split_deepen_shift_bias`~~ (deleted 2026-12-03) | 0 | [-3, 3] | nc-encoder/src/params/planner.rs:192 | - | tuner x440 | 470 | A. |
| ~~`planner.rd_split_deepen_shift_co_located`~~ (deleted 2026-12-03) | 0 | [-3, 3] | nc-encoder/src/params/planner.rs:196 | - | tuner x416 | 420 | A. |
| ~~`planner.rd_split_deepen_shift_margin`~~ (deleted 2026-12-03) | 0 | [-3, 3] | nc-encoder/src/params/planner.rs:200 | - | tuner x419 | 423 | A. |
| ~~`planner.rd_split_deepen_shift_neighbours`~~ (deleted 2026-12-03) | 0 | [-3, 3] | nc-encoder/src/params/planner.rs:194 | - | tuner x415 | 419 | A. |
| ~~`planner.rd_split_deepen_shift_residual`~~ (deleted 2026-12-03) | 0 | [-3, 3] | nc-encoder/src/params/planner.rs:202 | - | tuner x411 | 415 | A. |
| ~~`planner.rd_split_deepen_shift_size`~~ (deleted 2026-12-03) | 0 | [-3, 3] | nc-encoder/src/params/planner.rs:198 | - | tuner x402 | 406 | A. |
| `planner.rd_split_deeper` | 1 | [0, 3] | nc-encoder/src/params/planner.rs:166 | - | tuner x44 | 95 | B |
| `planner.rd_split_frame_period` | 1 | [1, 16] | nc-encoder/src/params/planner.rs:183 | - | tuner x38 | 58 | B |
| `planner.rd_split_margin` | 0 | [0, 4] | nc-encoder/src/params/planner.rs:174 | - | tuner x132 | 180 | A. |
| `planner.rd_split_merge_context` | -1 | [-4, 4] | nc-encoder/src/params/planner.rs:181 | hevc:slower=0 vvc:slower=-4 | tuner x273 | 326 | A |
| ~~`planner.rd_split_merge_shift_bias`~~ (deleted 2026-12-03) | 0 | [-3, 3] | nc-encoder/src/params/planner.rs:204 | - | tuner x441 | 471 | A. |
| ~~`planner.rd_split_merge_shift_co_located`~~ (deleted 2026-12-03) | 0 | [-3, 3] | nc-encoder/src/params/planner.rs:208 | - | tuner x415 | 419 | A. |
| ~~`planner.rd_split_merge_shift_margin`~~ (deleted 2026-12-03) | 0 | [-3, 3] | nc-encoder/src/params/planner.rs:212 | - | tuner x416 | 420 | A. |
| ~~`planner.rd_split_merge_shift_neighbours`~~ (deleted 2026-12-03) | 0 | [-3, 3] | nc-encoder/src/params/planner.rs:206 | - | tuner x406 | 410 | A. |
| ~~`planner.rd_split_merge_shift_size`~~ (deleted 2026-12-03) | 0 | [-3, 3] | nc-encoder/src/params/planner.rs:210 | - | tuner x403 | 407 | A. |
| ~~`planner.rd_split_merge_skipped`~~ (deleted 2026-12-03) | 0 | [0, 1] | nc-encoder/src/params/planner.rs:187 | - | tuner x11 | 20 | B. |
| `planner.rd_split_shallower` | 1 | [0, 3] | nc-encoder/src/params/planner.rs:168 | - | tuner x30 | 94 | B |
| `planner.rd_split_shapes` | 2 | [0, 2] | nc-encoder/src/params/planner.rs:170 | - | unknown | 22 | B |
| `planner.rd_split_skip_exit` | 1 | [0, 1] | nc-encoder/src/params/planner.rs:172 | - | unknown | 0 | B |
| `planner.rd_split_stop_bias` | 0 | [-8, 8] | nc-encoder/src/params/planner.rs:217 | - | tuner x380 | 381 | A. |
| `planner.rd_split_stop_bits` | 0 | [-8, 8] | nc-encoder/src/params/planner.rs:221 | - | tuner x337 | 338 | A. |
| `planner.rd_split_stop_co_located` | 0 | [-8, 8] | nc-encoder/src/params/planner.rs:237 | - | tuner x321 | 322 | A. |
| `planner.rd_split_stop_cost` | 0 | [-8, 8] | nc-encoder/src/params/planner.rs:219 | - | tuner x338 | 339 | A. |
| `planner.rd_split_stop_distortion` | 0 | [-8, 8] | nc-encoder/src/params/planner.rs:223 | - | tuner x331 | 332 | A. |
| `planner.rd_split_stop_margin` | 0 | [-8, 8] | nc-encoder/src/params/planner.rs:233 | - | tuner x318 | 319 | A. |
| `planner.rd_split_stop_neighbours` | 0 | [-8, 8] | nc-encoder/src/params/planner.rs:235 | - | tuner x330 | 331 | A. |
| `planner.rd_split_stop_net_h0` | 0 | [-8, 8] | nc-encoder/src/params/planner.rs:247 | - | tuner x92 | 92 | A. |
| `planner.rd_split_stop_net_h1` | 0 | [-8, 8] | nc-encoder/src/params/planner.rs:249 | - | tuner x91 | 91 | A. |
| `planner.rd_split_stop_net_h2` | 0 | [-8, 8] | nc-encoder/src/params/planner.rs:251 | - | tuner x93 | 93 | A. |
| `planner.rd_split_stop_net_h3` | 0 | [-8, 8] | nc-encoder/src/params/planner.rs:253 | - | tuner x88 | 88 | A. |
| `planner.rd_split_stop_net_h4` | 0 | [-8, 8] | nc-encoder/src/params/planner.rs:255 | - | tuner x95 | 95 | A. |
| `planner.rd_split_stop_net_h5` | 0 | [-8, 8] | nc-encoder/src/params/planner.rs:257 | - | tuner x90 | 90 | A. |
| `planner.rd_split_stop_net_h6` | 0 | [-8, 8] | nc-encoder/src/params/planner.rs:259 | - | tuner x91 | 91 | A. |
| `planner.rd_split_stop_net_h7` | 0 | [-8, 8] | nc-encoder/src/params/planner.rs:261 | - | tuner x94 | 94 | A. |
| `planner.rd_split_stop_net_weight` | 0 | [-8, 8] | nc-encoder/src/params/planner.rs:245 | - | fitted, tuner x88 | 88 | A. |
| `planner.rd_split_stop_nonzero` | 0 | [-8, 8] | nc-encoder/src/params/planner.rs:227 | - | tuner x333 | 334 | A. |
| `planner.rd_split_stop_planned_split` | 0 | [-8, 8] | nc-encoder/src/params/planner.rs:229 | - | tuner x329 | 330 | A. |
| `planner.rd_split_stop_size` | 0 | [-8, 8] | nc-encoder/src/params/planner.rs:231 | - | tuner x329 | 330 | A. |
| `planner.rd_split_stop_skip` | 0 | [-8, 8] | nc-encoder/src/params/planner.rs:225 | - | tuner x326 | 327 | A. |
| `planner.rd_split_tail_satd` | 0 | [0, 1] | nc-encoder/src/params/planner.rs:265 | - | tuner x95 | 125 | B. |
| `planner.rd_split_tt_margin` | 0.05 | [0, 1] | nc-encoder/src/params/planner.rs:263 | - | unknown | 2 | A |
| `planner.rect_against_leaf` | 1 | [0, 1] | nc-encoder/src/params/planner.rs:107 | - | unknown | 0 | B |
| `planner.rect_bias` | 1000 | [800, 3000] | nc-encoder/src/params/planner.rs:109 | - | unknown | 2 | A |
| `planner.rect_min_log2` | 3 | [2, 6] | nc-encoder/src/params/planner.rs:105 | - | tuner x9 | 17 | B |
| `planner.rect_motion_gate` | 1 | [0, 16] | nc-encoder/src/params/planner.rs:111 | - | unknown | 0 | A |
| `planner.rect_rd` | 0 | [0, 1] | nc-encoder/src/params/planner.rs:159 | vvc:veryslow=1 | unknown | 92 | B |
| `planner.split_rate_factor` | 2 | [0.5, 4] | nc-encoder/src/params/planner.rs:14 | hevc:DEF=2.2625 | tuner x826 | 870 | A |
| `planner.split_selector` | 1 | [0, 1] | nc-encoder/src/params/planner.rs:127 | hevc:slower=0 hevc:veryslow=0 av1:l2-fast=0 av1:l2-medium=0 av1:l3-fast=0 av1:l3-medium=0 av1:slower=0 vp9:l2-fast=0 vp9:l2-medium=0 vp9:l3-fast=0 ... | fitted, screened, loop, cpu-measured, tuner x117 | 299 | B |
| `planner.split_selector_d_bias` | 0 | [-2, 2] | nc-encoder/src/params/planner.rs:133 | - | fitted, tuner x456 | 457 | A. |
| `planner.split_selector_d_lambda` | 0 | [-2, 2] | nc-encoder/src/params/planner.rs:151 | - | fitted, tuner x444 | 445 | A. |
| `planner.split_selector_d_mean` | 0 | [-2, 2] | nc-encoder/src/params/planner.rs:137 | - | fitted, tuner x464 | 465 | A. |
| `planner.split_selector_d_node_32` | 0 | [-2, 2] | nc-encoder/src/params/planner.rs:149 | - | fitted, tuner x444 | 445 | A. |
| `planner.split_selector_d_node_64` | 0 | [-2, 2] | nc-encoder/src/params/planner.rs:147 | - | fitted, tuner x448 | 449 | A. |
| `planner.split_selector_d_quadrant_gain` | 0 | [-2, 2] | nc-encoder/src/params/planner.rs:139 | - | fitted, tuner x456 | 457 | A. |
| `planner.split_selector_d_quadrant_imbalance` | 0 | [-2, 2] | nc-encoder/src/params/planner.rs:141 | - | fitted, tuner x464 | 465 | A. |
| `planner.split_selector_d_residual` | 0 | [-2, 2] | nc-encoder/src/params/planner.rs:135 | - | fitted, tuner x444 | 445 | A. |
| `planner.split_selector_d_search_split_gain` | 0 | [-2, 2] | nc-encoder/src/params/planner.rs:145 | - | fitted, tuner x456 | 457 | A. |
| `planner.split_selector_d_vector_distance` | 0 | [-2, 2] | nc-encoder/src/params/planner.rs:143 | - | fitted, tuner x456 | 457 | A. |
| `planner.split_selector_scale` | 1 | [0, 3] | nc-encoder/src/params/planner.rs:129 | hevc:DEF=0.5 hevc:slower=0.3465 av1:DEF=0.5 vp9:DEF=0.5 av2:DEF=0.5 vvc:DEF=0.5 vvc:slower=0.4525 | fitted, screened, cpu-measured, tuner x733 | 861 | A |
| `planner.zero_out_gate` | 0.2 | [0, 1] | nc-encoder/src/params/planner.rs:120 | - | cpu-measured | 2 | B |
| `psy.rd_strength` | 0 | [0, 8] | nc-encoder/src/psy_rd.rs:65 | - | reference | 56 | C. |
| `quant.rd_trim` | 0 | [0, 1] | nc-encoder/src/params/coding_tools.rs:134 | hevc:faster=1 av1:fast=1 av1:faster=1 av1:veryfast=1 vp9:fast=1 vp9:faster=1 vp9:veryfast=1 vvc:faster=1 | screened, cpu-measured, tuner x27 | 294 | B |
| `quant.rd_trim_block` | 0 | [0, 1] | nc-encoder/src/params/coding_tools.rs:144 | hevc:faster=1 av1:fast=1 av1:faster=1 av1:veryfast=1 vp9:fast=1 vp9:faster=1 vp9:veryfast=1 vvc:faster=1 | screened | 205 | B |
| ~~`quant.rd_trim_chroma`~~ (deleted 2026-12-03) | 0 | [0, 4] | nc-encoder/src/params/coding_tools.rs:148 | - | unknown | 4 | A. |
| ~~`quant.rd_trim_csf`~~ (deleted 2026-12-03) | 0 | [0, 2] | nc-encoder/src/params/coding_tools.rs:150 | - | unknown | 6 | C. |
| `quant.rd_trim_interior_bits` | 0 | [0, 8] | nc-encoder/src/params/coding_tools.rs:140 | vp9:veryfast=4 vvc:faster=4 | unknown | 119 | A |
| `quant.rd_trim_interior_hf_bits` | 0 | [0, 8] | nc-encoder/src/params/coding_tools.rs:142 | vp9:veryfast=8 vvc:faster=8 | unknown | 119 | A |
| `quant.rd_trim_key` | 0 | [0, 1] | nc-encoder/src/params/coding_tools.rs:146 | vp9:fast=1 | unknown | 49 | B |
| `quant.rd_trim_lambda_scale` | 1 | [0.25, 4] | nc-encoder/src/params/coding_tools.rs:136 | vp9:faster=1.5 | unknown | 100 | A |
| `quant.rd_trim_trailing` | 1 | [0, 1] | nc-encoder/src/params/coding_tools.rs:138 | - | unknown | 0 | B |
| `quant.trellis` | 1 | [0, 1] | nc-encoder/src/params/coding_tools.rs:113 | h264:faster=0 h264:veryfast=0 hevc:fast=0 hevc:faster=0 av1:fast=0 av1:faster=0 av1:l2-fast=0 av1:l3-fast=0 av1:veryfast=0 vp9:fast=0 vp9:faster=0 ... | screened, reference, cpu-measured, tuner x397 | 586 | B |
| `quant.trellis_chroma` | 0 | [0, 4] | nc-encoder/src/params/coding_tools.rs:122 | hevc:slower=0.3725 hevc:veryslow=0.25 | screened, tuner x331 | 431 | A |
| `quant.trellis_csf` | 0 | [0, 2] | nc-encoder/src/params/coding_tools.rs:130 | h264:slower=0.5 hevc:slow=0.5 hevc:slower=0.5 hevc:veryslow=0.5 av1:slow=0.5 av1:slower=0.5 vp9:slower=0.5 av2:slow=0.5 av2:slower=0.5 vvc:slow=0.5 ... | screened | 105 | C |
| `quant.trellis_key` | 1 | [0, 1] | nc-encoder/src/params/coding_tools.rs:124 | av1:fast=0 av1:faster=0 av1:l2-fast=0 av1:l2-medium=0 av1:l3-fast=0 av1:l3-medium=0 av1:veryfast=0 vp9:fast=0 vp9:faster=0 vp9:l2-fast=0 ... | screened, cpu-measured, tuner x3 | 281 | B |
| `quant.trellis_key_lambda_scale` | 1 | [0.1, 2] | nc-encoder/src/params/coding_tools.rs:126 | av2:DEF=0.8 | unknown | 34 | A |
| `quant.trellis_lambda_scale` | 1 | [0.25, 4] | nc-encoder/src/params/coding_tools.rs:115 | h264:DEF=1.3 av1:DEF=0.8 av1:l2-medium=0.6 av1:l3-medium=0.6 vp9:DEF=1.139 | screened, cpu-measured, tuner x571 | 684 | A |
| `quant.trellis_states` | 1 | [1, 16] | nc-encoder/src/params/coding_tools.rs:128 | hevc:veryslow=4 av1:slower=4 | tuner x175 | 408 | B |
| `rate.aq_max_offset` | 8 | [1, 12] | nc-encoder/src/params/rate.rs:336 | - | tuner x44 | 44 | C |
| `rate.aq_strength` | 0 | [0, 3] | nc-encoder/src/params/rate.rs:338 | - | tuner x881 | 972 | C. |
| `rate.base_mc_aq_qp` | 0 | [0, 12] | nc-encoder/src/params/rate.rs:222 | hevc:DEF=4 vp9:slow=4 vp9:slower=4 vvc:DEF=4 | screened | 100 | C |
| `rate.cadence_base_boost` | 3 | [0, 12] | nc-encoder/src/params/rate.rs:9 | - | tuner x61 | 155 | C |
| `rate.cadence_fixed_qp` | 1 | [0, 1] | nc-encoder/src/params/rate.rs:404 | - | unknown | 16 | N |
| `rate.cadence_leaf_penalty` | 1 | [0, 6] | nc-encoder/src/params/rate.rs:25 | av1:DEF=2 av2:DEF=2 | tuner x53 | 177 | C |
| `rate.cadence_max_camera_motion` | 2 | [0, 16] | nc-encoder/src/params/rate.rs:19 | - | unknown | 0 | A |
| `rate.cadence_max_compensable` | 0.4 | [0, 1] | nc-encoder/src/params/rate.rs:23 | - | unknown | 0 | A |
| `rate.cadence_motion_gate` | 1 | [0, 1] | nc-encoder/src/params/rate.rs:17 | - | unknown | 42 | C |
| `rate.cadence_period` | 4 | [1, 16] | nc-encoder/src/params/rate.rs:7 | - | screened, reference, tuner x71 | 255 | C |
| `rate.cadence_scale` | 0 | [0, 2] | nc-encoder/src/params/rate.rs:394 | h264:DEF=1.4 h264:fast=1 h264:faster=1 h264:veryfast=1 vp9:fast=1.30211 vp9:faster=1.4 vp9:l2-fast=1.30211 vp9:l3-fast=1.30211 vp9:veryfast=1.4 ... | screened, cpu-measured, tuner x2553 | 2625 | C |
| `rate.cadence_startup_base_boost` | 0 | [0, 12] | nc-encoder/src/params/rate.rs:13 | h264:DEF=4 hevc:DEF=6 hevc:fast=5 hevc:faster=5 av1:DEF=4 vp9:DEF=4 av2:DEF=5 vvc:DEF=6 | screened, reference, cpu-measured, tuner x50 | 112 | C |
| `rate.cadence_startup_frames` | 100 | [0, 3600] | nc-encoder/src/params/rate.rs:15 | - | tuner x104 | 147 | C |
| `rate.cadence_startup_period` | 8 | [0, 16] | nc-encoder/src/params/rate.rs:11 | - | unknown | 135 | C |
| `rate.cadence_static_scaling` | 1 | [0, 1] | nc-encoder/src/params/rate.rs:396 | - | unknown | 78 | C |
| `rate.constant_qp` | 0 | [0, 1] | nc-encoder/src/params/rate.rs:408 | - | reference | 0 | N. |
| `rate.debit` | 1 | [0, 1] | nc-encoder/src/params/rate.rs:247 | - | unknown | 2 | C |
| `rate.debit_credit` | 1 | [0, 2] | nc-encoder/src/params/rate.rs:251 | - | tuner x50 | 53 | C |
| `rate.debit_margin` | 0.01 | [0, 0.1] | nc-encoder/src/params/rate.rs:256 | - | unknown | 48 | C |
| `rate.first_key_bits_per_pixel` | 0 | [0, 1] | nc-encoder/src/params/rate.rs:214 | h264:fast=0.072 h264:faster=0.072 h264:veryfast=0.0738 av1:veryfast=0.03 vp9:faster=0.03 vp9:veryfast=0.03 | fitted, screened | 27 | A |
| `rate.first_key_boost_scale` | 2.5 | [1, 8] | nc-encoder/src/params/rate.rs:27 | av2:DEF=3 | tuner x85 | 87 | C |
| `rate.first_key_cold_learn_damp` | 0.7 | [0, 1] | nc-encoder/src/params/rate.rs:188 | h264:veryfast=0 av1:veryfast=0 vp9:faster=0 vp9:veryfast=0 | unknown | 70 | C |
| ~~`rate.first_key_fixed_camera`~~ (deleted 2026-12-03) | 0 | [0, 1] | nc-encoder/src/params/rate.rs:35 | - | fitted, tuner x54 | 57 | C. |
| ~~`rate.first_key_full_motion`~~ (deleted 2026-12-03) | 0 | [0, 16] | nc-encoder/src/params/rate.rs:33 | - | tuner x42 | 45 | A. |
| `rate.first_key_keep_loan` | 1 | [0, 1] | nc-encoder/src/params/rate.rs:162 | h264:veryfast=0 av1:veryfast=0 vp9:faster=0 vp9:veryfast=0 | unknown | 96 | C |
| `rate.first_key_lookahead` | 0 | [0, 2] | nc-encoder/src/params/rate.rs:29 | - | unknown | 0 | C. |
| `rate.first_key_lookahead_off` | 0 | [0, 1] | nc-encoder/src/params/rate.rs:31 | - | unknown | 0 | C. |
| `rate.first_key_model` | 0 | [0, 2] | nc-encoder/src/params/rate.rs:37 | - | unknown | 42 | A. |
| `rate.first_key_refine_cam_scale` | 2 | [0, 32] | nc-encoder/src/params/rate.rs:185 | - | unknown | 118 | A |
| `rate.first_key_refine_cam_shoulder` | 1 | [0, 16] | nc-encoder/src/params/rate.rs:182 | - | unknown | 79 | A |
| ~~`rate.first_key_refine_cap_ref`~~ (deleted 2026-12-03) | 0 | [0, 24] | nc-encoder/src/params/rate.rs:170 | - | unknown | 9 | C. |
| `rate.first_key_refine_frame` | 2 | [1, 4] | nc-encoder/src/params/rate.rs:168 | - | unknown | 79 | C |
| `rate.first_key_refine_from` | 0.5 | [0, 1] | nc-encoder/src/params/rate.rs:172 | - | unknown | 215 | A |
| `rate.first_key_refine_full` | 0.85 | [0, 1] | nc-encoder/src/params/rate.rs:174 | - | unknown | 215 | A |
| `rate.first_key_refine_inter_8x8` | 1 | [0, 1] | nc-encoder/src/params/rate.rs:191 | - | unknown | 9 | C |
| `rate.first_key_refine_lambda_scale` | 0.7 | [0, 1] | nc-encoder/src/params/rate.rs:197 | - | unknown | 9 | C |
| `rate.first_key_refine_mv_scale` | 3 | [0, 32] | nc-encoder/src/params/rate.rs:179 | - | unknown | 51 | A |
| `rate.first_key_refine_mv_shoulder` | 1 | [0, 16] | nc-encoder/src/params/rate.rs:177 | - | unknown | 79 | A |
| `rate.first_key_refine_qp` | 9 | [0, 18] | nc-encoder/src/params/rate.rs:165 | h264:veryfast=0 av1:veryfast=0 vp9:faster=0 vp9:veryfast=0 | unknown | 341 | C |
| `rate.first_key_refine_rd_split` | 1 | [0, 1] | nc-encoder/src/params/rate.rs:194 | - | unknown | 9 | C |
| `rate.first_key_room_aim` | 0.92 | [0.5, 1] | nc-encoder/src/params/rate.rs:39 | - | unknown | 0 | A |
| `rate.first_key_trigger` | 1.1 | [0.5, 2] | nc-encoder/src/params/rate.rs:41 | - | fitted | 0 | A |
| `rate.fixed_qp_key_ln_interval` | 0 | [-6, 6] | nc-encoder/src/params/rate.rs:424 | - | unknown | 0 | N. |
| `rate.fixed_qp_moving_key` | 6 | [0, 18] | nc-encoder/src/params/rate.rs:418 | h264:fast=0 h264:faster=0 h264:veryfast=0 hevc:fast=0 hevc:faster=0 av1:fast=0 av1:faster=0 av1:l2-fast=0 av1:l2-medium=0 av1:l3-fast=0 ... | fitted, screened, cpu-measured | 168 | N |
| `rate.fixed_qp_profile` | 0 | [0, 1] | nc-encoder/src/params/rate.rs:406 | - | screened, cpu-measured | 49 | N. |
| `rate.in_frame` | 0 | [0, 1] | nc-encoder/src/params/rate.rs:303 | av1:DEF=1 av2:DEF=1 | screened | 269 | C |
| `rate.in_frame_aim` | 0.9 | [0.5, 1] | nc-encoder/src/params/rate.rs:305 | - | unknown | 3 | A |
| `rate.in_frame_correct_qp` | 2 | [0, 12] | nc-encoder/src/params/rate.rs:317 | - | unknown | 0 | C |
| `rate.in_frame_exponent` | 2 | [1, 4] | nc-encoder/src/params/rate.rs:311 | - | unknown | 0 | A |
| `rate.in_frame_history` | 0.5 | [0, 1] | nc-encoder/src/params/rate.rs:313 | - | unknown | 0 | A |
| `rate.in_frame_max_qp` | 12 | [1, 24] | nc-encoder/src/params/rate.rs:307 | - | unknown | 0 | C |
| `rate.in_frame_proactive` | 0 | [0, 1] | nc-encoder/src/params/rate.rs:315 | av1:DEF=1 av2:DEF=1 | unknown | 232 | C |
| `rate.in_frame_step_qp` | 1 | [0.25, 12] | nc-encoder/src/params/rate.rs:309 | - | unknown | 0 | C |
| `rate.key_aq_qp` | 0 | [0, 12] | nc-encoder/src/params/rate.rs:229 | hevc:DEF=4 | screened | 37 | C |
| ~~`rate.key_boost_ln_interval`~~ (deleted 2026-12-03) | 0 | [-2, 2] | nc-encoder/src/params/rate.rs:135 | - | tuner x163 | 165 | C. |
| `rate.key_cap_buffer` | 1 | [0, 4] | nc-encoder/src/params/rate.rs:73 | h264:DEF=0.85 hevc:DEF=0.7 hevc:slow=0.85 hevc:slower=0.85 hevc:veryslow=0.85 av1:DEF=0.7 av1:l2-fast=0.8 av1:l2-medium=0.7 av1:l3-fast=0.8 ... | screened, tuner x51 | 485 | C |
| `rate.key_cap_buffer_first` | 0.8 | [0, 4] | nc-encoder/src/params/rate.rs:83 | vp9:fast=1 | screened | 317 | C |
| `rate.key_cap_buffer_still` | 1 | [0, 4] | nc-encoder/src/params/rate.rs:90 | av1:l2-fast=0 av1:l3-fast=0 av1:veryfast=0.8 vp9:l2-fast=0 vp9:l2-medium=0 vp9:l3-fast=0 vp9:l3-medium=0 av2:slow=0 | screened | 93 | C |
| `rate.key_cap_frames_first` | 12 | [0, 60] | nc-encoder/src/params/rate.rs:96 | h264:veryfast=0 av1:veryfast=0 vp9:faster=0 vp9:veryfast=0 | screened | 248 | C |
| `rate.key_hold_still` | 0 | [0, 4] | nc-encoder/src/params/rate.rs:430 | - | unknown | 24 | C. |
| `rate.key_level_finer` | 0 | [0, 6] | nc-encoder/src/params/rate.rs:125 | hevc:DEF=2 vp9:DEF=2 av2:DEF=2 vvc:DEF=3 | screened, cpu-measured, tuner x421 | 649 | C |
| ~~`rate.key_level_finer_ln_interval`~~ (deleted 2026-12-03) | 0 | [-4, 4] | nc-encoder/src/params/rate.rs:129 | - | tuner x298 | 305 | C. |
| `rate.key_level_mean` | 0 | [0, 1] | nc-encoder/src/params/rate.rs:107 | av1:veryfast=1 av2:faster=1 | screened, reference, cpu-measured | 241 | C |
| `rate.key_quality_match` | 1 | [0, 1] | nc-encoder/src/params/rate.rs:119 | - | unknown | 0 | C |
| `rate.key_repay_seconds` | 5 | [0.1, 60] | nc-encoder/src/params/rate.rs:148 | - | tuner x106 | 206 | C |
| `rate.key_repay_still_from` | 0.5 | [0, 1] | nc-encoder/src/params/rate.rs:157 | - | tuner x45 | 52 | A |
| `rate.key_repay_still_full` | 0.9 | [0, 1] | nc-encoder/src/params/rate.rs:159 | - | tuner x42 | 49 | A |
| ~~`rate.key_repay_still_seconds`~~ (deleted 2026-12-03) | 0 | [0, 60] | nc-encoder/src/params/rate.rs:155 | - | tuner x30 | 40 | C. |
| `rate.key_reserve` | 1 | [0, 1] | nc-encoder/src/params/rate.rs:146 | - | tuner x39 | 45 | C |
| `rate.key_still_boost` | 6 | [0, 18] | nc-encoder/src/params/rate.rs:428 | hevc:DEF=4 av1:l2-fast=0 av1:l3-fast=0 vp9:l2-fast=0 vp9:l3-fast=0 vp9:veryfast=0 | screened, tuner x25 | 326 | C |
| `rate.lambda_headroom_octaves` | 3 | [0, 4] | nc-encoder/src/params/rate.rs:274 | - | screened, reference | 0 | C |
| `rate.level_hint_weight` | 1 | [0.02, 1] | nc-encoder/src/params/rate.rs:374 | - | screened | 31 | A |
| `rate.level_step_scale` | 0.5 | [0.05, 2] | nc-encoder/src/params/rate.rs:376 | - | tuner x101 | 113 | C |
| `rate.loss_aware` | 0 | [0, 1] | nc-encoder/src/params/rate.rs:231 | - | unknown | 0 | N. |
| `rate.loss_inter_prob` | 0.1 | [0.05, 0.95] | nc-encoder/src/params/rate.rs:237 | - | unknown | 0 | N |
| `rate.loss_key_prob` | 0.2 | [0.05, 0.95] | nc-encoder/src/params/rate.rs:235 | - | unknown | 0 | N |
| `rate.loss_min_key_packets` | 4 | [1, 16] | nc-encoder/src/params/rate.rs:239 | - | unknown | 0 | N |
| `rate.loss_rate` | 0 | [0, 0.5] | nc-encoder/src/params/rate.rs:233 | - | unknown | 0 | N. |
| `rate.loss_refine_frames` | 6 | [0, 30] | nc-encoder/src/params/rate.rs:241 | - | unknown | 0 | N |
| `rate.max_quality_qp` | 10 | [0, 51] | nc-encoder/src/params/rate.rs:350 | - | unknown | 3 | C |
| `rate.noise_floor_max_qp` | 16 | [0, 51] | nc-encoder/src/params/rate.rs:360 | - | unknown | 0 | C |
| `rate.noise_floor_max_qp_starved` | 30 | [0, 51] | nc-encoder/src/params/rate.rs:362 | - | unknown | 0 | C |
| `rate.noise_floor_scale` | 0 | [0, 32] | nc-encoder/src/params/rate.rs:358 | - | unknown | 0 | C. |
| `rate.period_ceiling` | 1 | [0, 1] | nc-encoder/src/params/rate.rs:432 | av1:l2-fast=0 av1:l3-fast=0 vp9:l2-fast=0 vp9:l3-fast=0 vp9:veryfast=0 | screened, tuner x20 | 268 | C |
| `rate.period_key_saving` | 0 | [0, 1] | nc-encoder/src/params/rate.rs:438 | av1:l2-medium=1 av1:l3-medium=1 vp9:l2-medium=1 vp9:l3-medium=1 | screened | 0 | C |
| `rate.prekey_quiet` | 1 | [0, 10] | nc-encoder/src/params/rate.rs:452 | av1:l2-fast=0 av1:l3-fast=0 vp9:l2-fast=0 vp9:l3-fast=0 vp9:veryfast=0 | unknown | 187 | C |
| `rate.quality_floor_cadence` | 0 | [0, 1] | nc-encoder/src/params/rate.rs:364 | - | unknown | 0 | C. |
| `rate.recode_fill` | 0.9 | [0.5, 1] | nc-encoder/src/params/rate.rs:296 | - | tuner x48 | 60 | A |
| `rate.recode_first_exponent` | 3 | [1, 6] | nc-encoder/src/params/rate.rs:298 | - | tuner x51 | 63 | A |
| `rate.recode_max` | 2 | [1, 4] | nc-encoder/src/params/rate.rs:300 | - | tuner x17 | 29 | B |
| `rate.recode_overflow` | 1.15 | [0, 2] | nc-encoder/src/params/rate.rs:289 | - | reference, tuner x95 | 173 | C |
| `rate.recode_replay` | 1 | [0, 1] | nc-encoder/src/params/rate.rs:324 | - | screened | 22 | C |
| `rate.recode_replay_max_octaves` | 0.5 | [0, 4] | nc-encoder/src/params/rate.rs:334 | - | unknown | 6 | B |
| `rate.recode_replay_record_room` | 32 | [0, 1000] | nc-encoder/src/params/rate.rs:329 | - | cpu-measured | 6 | B |
| `rate.scene_hint_ratio` | 1.5 | [1, 10] | nc-encoder/src/params/rate.rs:276 | - | unknown | 0 | A |
| `rate.skip_budget` | 0 | [0, 1] | nc-encoder/src/params/rate.rs:352 | - | unknown | 21 | C |
| `rate.skip_budget_floor` | 0.1 | [0.02, 1] | nc-encoder/src/params/rate.rs:356 | - | unknown | 0 | C |
| `rate.skip_budget_starved` | 0.3 | [0, 1] | nc-encoder/src/params/rate.rs:354 | - | unknown | 0 | C |
| `rate.startup_lookahead` | 1 | [0, 1] | nc-encoder/src/params/rate.rs:43 | - | unknown | 24 | C |
| ~~`rate.startup_temporal_ref`~~ (deleted 2026-12-03) | 0 | [0, 1] | nc-encoder/src/params/rate.rs:216 | - | screened | 72 | A. |
| `rate.still_level_damping` | 0.5 | [0, 1] | nc-encoder/src/params/rate.rs:392 | hevc:DEF=0 av1:l2-fast=0 av1:l2-medium=0 av1:l3-fast=0 av1:l3-medium=0 av1:veryfast=0 vp9:DEF=0 | screened, loop, cpu-measured | 162 | C |
| `rate.window_keys` | 0 | [0, 1] | nc-encoder/src/params/rate.rs:262 | - | unknown | 0 | C. |
| `rate.window_seconds` | 0 | [0, 10] | nc-encoder/src/params/rate.rs:258 | - | fitted | 35 | C. |
| `rate.window_tolerance` | 0.03 | [0, 2] | nc-encoder/src/params/rate.rs:260 | - | unknown | 35 | C |
| `refresh.period` | 0 | [0, 600] | nc-encoder/src/params.rs:458 | - | unknown | 0 | N. |
| `refs.second` | 0 | [0, 2] | nc-encoder/src/params.rs:512 | hevc:slower=2 av1:slow=2 vp9:slow=2 all:slowest=2 | cpu-measured, tuner x237 | 828 | B |
| `refs.second_compound_margin` | 0.15 | [0, 4] | nc-encoder/src/params.rs:518 | - | unknown | 8 | A |
| `refs.second_full` | 0 | [0, 1] | nc-encoder/src/params.rs:516 | all:slowest=1 | tuner x48 | 510 | B |
| `refs.second_hold` | 0 | [0, 10] | nc-encoder/src/params.rs:520 | av1:slow=5 vp9:slow=5 | unknown | 62 | C |
| ~~`refs.second_hold_engage`~~ (deleted 2026-12-03) | 0 | [0, 1] | nc-encoder/src/params.rs:524 | - | unknown | 4 | C. |
| `refs.second_hold_min_share` | 0 | [0, 1] | nc-encoder/src/params.rs:528 | - | unknown | 4 | A. |
| `refs.second_hold_moving` | 0 | [0, 1] | nc-encoder/src/params.rs:526 | av1:slow=1 vp9:slow=1 | unknown | 21 | C |
| `refs.second_hold_rearm` | 0 | [0, 1] | nc-encoder/src/params.rs:522 | av1:slow=1 vp9:slow=1 | unknown | 48 | C |
| `refs.second_refine_margin` | 0.3 | [0, 4] | nc-encoder/src/params.rs:514 | - | unknown | 23 | A |
| `resolution.adaptive` | 0 | [0, 1] | nc-encoder/src/params.rs:539 | av1:DEF=1 | unknown | 0 | C |
| `resolution.down_floor_ratio` | 0.3 | [0, 2] | nc-encoder/src/params.rs:551 | - | unknown | 9 | C |
| `resolution.down_step_ratio` | 1.25 | [1, 8] | nc-encoder/src/params.rs:541 | - | unknown | 0 | C |
| `resolution.dwell_seconds` | 2 | [0, 30] | nc-encoder/src/params.rs:549 | - | unknown | 0 | C |
| `resolution.half_step_gain` | 2 | [1, 8] | nc-encoder/src/params.rs:545 | - | unknown | 0 | C |
| `resolution.up_floor_ratio` | 0.4 | [0, 2] | nc-encoder/src/params.rs:553 | - | unknown | 9 | C |
| `resolution.up_step_ratio` | 0.8 | [0.25, 1] | nc-encoder/src/params.rs:543 | - | unknown | 0 | C |
| `resolution.window_seconds` | 1 | [0.1, 10] | nc-encoder/src/params.rs:547 | - | unknown | 0 | C |
| `scene.cut_ratio` | 1.8 | [0.2, 8] | nc-encoder/src/params.rs:427 | - | unknown | 0 | A |
| `scene.detect` | 0 | [0, 1] | nc-encoder/src/params.rs:425 | - | unknown | 0 | N. |
| `scene.history_ratio` | 3 | [1, 20] | nc-encoder/src/params.rs:429 | - | unknown | 0 | A |
| `scene.min_key_interval` | 8 | [1, 300] | nc-encoder/src/params.rs:431 | - | unknown | 0 | A |
| `spatial.base_box_downscale` | 0 | [0, 1] | nc-encoder/src/params.rs:599 | av1:l2-fast=1 av1:l3-fast=1 vp9:l2-fast=1 vp9:l3-fast=1 | cpu-measured, tuner x18 | 18 | C |
| `spatial.base_rate_share` | 0.35 | [0.1, 0.8] | nc-encoder/src/params.rs:571 | av1:l2-medium=0.3213 vp9:l2-medium=0.3 | screened, tuner x145 | 151 | C |
| `spatial.base_scale` | 0.5 | [0.25, 1] | nc-encoder/src/params.rs:565 | - | unknown | 0 | N |
| `spatial.enhancement_interval` | 1 | [1, 30] | nc-encoder/src/params.rs:603 | - | unknown | 0 | C |
| `spatial.enhancement_intra_gate` | 0 | [0, 1] | nc-encoder/src/params.rs:613 | vp9:DEF=1 | screened | 0 | C |
| `spatial.inter_layer` | 1 | [0, 2] | nc-encoder/src/params.rs:591 | - | unknown | 0 | N |
| `spatial.key_base_rate_share` | 0.32 | [0.1, 0.8] | nc-encoder/src/params.rs:585 | - | screened | 0 | C |
| `spatial.key_s0_rate_share` | 0.08 | [0.05, 0.6] | nc-encoder/src/params.rs:587 | - | unknown | 0 | C |
| `spatial.key_s1_rate_share` | 0.24 | [0.1, 0.7] | nc-encoder/src/params.rs:589 | - | unknown | 0 | C |
| `spatial.layers` | 1 | [1, 3] | nc-encoder/src/params.rs:563 | av1:l2-fast=2 av1:l2-medium=2 av1:l3-fast=3 av1:l3-medium=3 vp9:l2-fast=2 vp9:l2-medium=2 vp9:l3-fast=3 vp9:l3-medium=3 | unknown | 0 | N |
| `spatial.proxy_bilinear` | 0 | [0, 1] | nc-encoder/src/params.rs:601 | av1:l2-fast=1 av1:l3-fast=1 vp9:l2-fast=1 vp9:l3-fast=1 | tuner x24 | 24 | C |
| `spatial.s0_rate_share` | 0.08 | [0.05, 0.6] | nc-encoder/src/params.rs:573 | - | unknown | 0 | C |
| `spatial.s0_scale` | 0.25 | [0.0625, 1] | nc-encoder/src/params.rs:567 | - | unknown | 0 | N |
| `spatial.s1_rate_share` | 0.26 | [0.1, 0.7] | nc-encoder/src/params.rs:575 | - | unknown | 0 | C |
| `spatial.s1_scale` | 0.5 | [0.125, 1] | nc-encoder/src/params.rs:569 | - | unknown | 0 | N |
| `still.guard` | 1 | [0, 3] | nc-encoder/src/params/analysis.rs:130 | - | unknown | 0 | A |
| `still.min_run` | 8 | [1, 32] | nc-encoder/src/params/analysis.rs:128 | - | unknown | 0 | A |
| `stream.encoder_info` | 1 | [0, 1] | nc-encoder/src/params.rs:622 | - | unknown | 3 | N |
| `structure.depth_deep_loss` | 0.1 | [0, 0.5] | nc-encoder/src/params.rs:497 | - | unknown | 0 | C |
| `structure.depth_deep_max_motion` | 1 | [0, 16] | nc-encoder/src/params.rs:501 | - | unknown | 0 | C |
| `structure.depth_deep_max_noise` | 0.75 | [0, 16] | nc-encoder/src/params.rs:503 | av1:DEF=0.375 av2:DEF=0.375 | unknown | 33 | C |
| `structure.depth_deep_min_period` | 150 | [0, 600] | nc-encoder/src/params.rs:499 | - | unknown | 0 | C |
| `structure.depth_full_loss` | 0.25 | [0, 4] | nc-encoder/src/params.rs:491 | - | unknown | 2 | C |
| `structure.depth_max` | 1 | [1, 2] | nc-encoder/src/params.rs:495 | av1:DEF=1.35 av2:DEF=1.35 | screened, cpu-measured | 50 | C |
| `structure.depth_zero_loss` | 0.75 | [0, 4] | nc-encoder/src/params.rs:493 | - | unknown | 2 | C |
| `structure.inherited_depth` | 1 | [0, 1] | nc-encoder/src/params.rs:489 | h264:DEF=0 av1:fast=0 av1:faster=0 av1:l2-fast=0 av1:l3-fast=0 av1:veryfast=0 vp9:fast=0 vp9:faster=0 vp9:l2-fast=0 vp9:l3-fast=0 vp9:veryfast=0 ... | screened, loop, cpu-measured, tuner x28 | 192 | C |
| `structure.secondary_min_depth` | 0.75 | [0, 1] | nc-encoder/src/params.rs:485 | - | unknown | 26 | C |
| `structure.unified` | 0 | [0, 1] | nc-encoder/src/params.rs:483 | hevc:DEF=1 av1:DEF=1 vp9:DEF=1 av2:DEF=1 vvc:DEF=1 | screened, loop, reference, cpu-measured, tuner x75 | 675 | C |
| `vp9.chroma_delta_gap_pivot` | 10 | [0, 30] | nc-vp9/src/backend.rs:201 | - | unknown | 0 | A |
| `vp9.chroma_delta_gap_slope` | 0 | [0, 4] | nc-vp9/src/backend.rs:199 | vp9:DEF=3 | screened | 40 | A |
| `vp9.chroma_delta_q` | -8 | [-15, 15] | nc-vp9/src/backend.rs:191 | vp9:DEF=-14 vp9:l2-fast=-6 vp9:l3-fast=-6 vp9:veryfast=-11 | tuner x425 | 503 | C |
| ~~`vp9.chroma_delta_q_coarse`~~ (deleted 2026-12-03) | 0 | [-15, 0] | nc-vp9/src/backend.rs:193 | - | unknown | 12 | C. |
| `vp9.chroma_delta_q_coarse_end` | 210 | [1, 255] | nc-vp9/src/backend.rs:197 | - | unknown | 12 | C |
| `vp9.chroma_delta_q_coarse_start` | 150 | [0, 255] | nc-vp9/src/backend.rs:195 | - | unknown | 12 | C |
| `vp9.chroma_rounding` | 2 | [0, 2] | nc-vp9/src/backend.rs:245 | - | tuner x56 | 56 | A |
| `vp9.chroma_sse_weight` | 4 | [0.5, 8] | nc-vp9/src/backend.rs:321 | - | tuner x8 | 9 | A |
| `vp9.coef_updates` | 1 | [0, 1] | nc-vp9/src/backend.rs:247 | - | unknown | 0 | B |
| `vp9.exact_ranking` | 0 | [0, 1] | nc-vp9/src/backend.rs:214 | vp9:DEF=1 | screened, cpu-measured, tuner x25 | 102 | B |
| `vp9.filter_level_scale` | 1 | [0, 2] | nc-vp9/src/backend.rs:203 | vp9:DEF=0.6274 | reference, tuner x486 | 536 | C |
| `vp9.filter_search_rt` | 0 | [0, 1] | nc-vp9/src/backend.rs:313 | vp9:faster=1 vp9:veryfast=1 | screened, reference, cpu-measured, tuner x5 | 15 | B |
| ~~`vp9.filter_sharpness`~~ (deleted 2026-12-03) | 0 | [0, 7] | nc-vp9/src/backend.rs:243 | - | tuner x14 | 14 | C. |
| ~~`vp9.high_precision_qindex`~~ (deleted 2026-12-03) | 0 | [0, 256] | nc-vp9/src/backend.rs:207 | - | reference | 16 | B. |
| `vp9.inter_intra_dc_only` | 0 | [0, 2] | nc-vp9/src/backend.rs:290 | vp9:DEF=1 vp9:l2-medium=2 vp9:l3-medium=2 nonbase: vp9:fast=1 | screened, tuner x31 | 184 | B |
| `vp9.inter_intra_tx_depth` | 3 | [0, 3] | nc-vp9/src/backend.rs:295 | vp9:faster=0 | screened, reference, cpu-measured, tuner x82 | 144 | B |
| `vp9.inter_max_tx_log2` | 5 | [3, 5] | nc-vp9/src/backend.rs:275 | vp9:faster=4 vp9:veryfast=4 | tuner x11 | 122 | B |
| `vp9.inter_rounding_divisor` | 4 | [2, 6] | nc-vp9/src/backend.rs:241 | vp9:DEF=3.783 vp9:fast=4.50101 vp9:l2-fast=4.50101 vp9:l3-fast=4.50101 | screened, reference, cpu-measured, tuner x435 | 477 | A |
| `vp9.inter_tx_depth` | 2 | [0, 3] | nc-vp9/src/backend.rs:251 | vp9:faster=1 vp9:veryfast=0 | tuner x137 | 277 | B |
| `vp9.inter_tx_split_spread` | 1 | [1, 4] | nc-vp9/src/backend.rs:257 | vp9:DEF=1.047 vp9:faster=1.5 vp9:l2-fast=1.53126 vp9:l3-fast=1.53126 vp9:veryfast=1.5 nonbase: vp9:fast=1.53126 | screened, reference, cpu-measured, tuner x401 | 584 | B |
| `vp9.interp_filter` | 3 | [0, 3] | nc-vp9/src/backend.rs:205 | - | unknown | 1 | B |
| `vp9.intra_mode_estimate` | 1 | [0, 1] | nc-vp9/src/backend.rs:221 | vp9:l2-fast=0 vp9:l3-fast=0 nonbase: vp9:fast=1 | screened, cpu-measured, tuner x23 | 107 | B |
| `vp9.intra_mode_search` | 0 | [0, 2] | nc-vp9/src/backend.rs:225 | vp9:faster=2 vp9:veryfast=2 | screened, reference, cpu-measured, tuner x134 | 167 | B |
| `vp9.intra_rd_candidates` | 1 | [1, 10] | nc-vp9/src/backend.rs:228 | vp9:DEF=3 vp9:slower=10 | screened, cpu-measured, tuner x119 | 261 | B |
| `vp9.intra_rd_trellis` | 1 | [0, 1] | nc-vp9/src/backend.rs:231 | vp9:DEF=0 | unknown | 133 | B |
| `vp9.intra_tx_depth` | 2 | [0, 3] | nc-vp9/src/backend.rs:249 | vp9:slower=3 vp9:veryfast=0 | tuner x7 | 154 | B |
| `vp9.keyframe_step_permille` | 240 | [100, 1000] | nc-vp9/src/backend.rs:189 | vp9:fast=277.4 vp9:l2-fast=277.4 vp9:l3-fast=277.4 | tuner x236 | 252 | C |
| `vp9.lambda_per_step_squared` | 0.09 | [0.01, 1] | nc-vp9/src/backend.rs:187 | vp9:DEF=0.1006 vp9:l2-fast=0.0982827 vp9:l3-fast=0.0982827 nonbase: vp9:fast=0.0982827 | screened, tuner x439 | 537 | A |
| `vp9.leaf_cost_transform_domain` | 1 | [0, 1] | nc-vp9/src/backend.rs:317 | - | unknown | 0 | A |
| `vp9.nonrd_block_test` | 0 | [0, 1] | nc-vp9/src/backend.rs:307 | vp9:faster=1 | screened, reference, cpu-measured, tuner x57 | 152 | B |
| `vp9.nonrd_skip_scale` | 0 | [0, 8] | nc-vp9/src/backend.rs:300 | vp9:faster=1 | screened, reference, cpu-measured, tuner x58 | 155 | A |
| `vp9.partial_forward` | 0 | [0, 1] | nc-vp9/src/backend.rs:267 | vp9:faster=1 vp9:l2-fast=1 vp9:l3-fast=1 vp9:veryfast=1 nonbase: vp9:fast=1 vp9:faster=1 | screened, reference, cpu-measured, tuner x113 | 163 | B |
| `vp9.pre_transform_zero_scale` | 1 | [1, 4] | nc-vp9/src/backend.rs:271 | vp9:veryfast=3 | tuner x105 | 148 | A |
| `vp9.pre_tx_skip_energy` | 0 | [0, 100] | nc-vp9/src/backend.rs:280 | vp9:veryfast=8 | screened, reference, cpu-measured | 78 | A |
| `vp9.residual_bits_per_level` | 0 | [0, 16] | nc-vp9/src/backend.rs:309 | vp9:faster=7 vp9:veryfast=3.7 | reference, tuner x130 | 237 | A |
| `vp9.residual_rd` | 1 | [0, 1] | nc-vp9/src/backend.rs:319 | - | unknown | 3 | A |
| `vp9.shave_gap` | 0 | [0, 16] | nc-vp9/src/backend.rs:262 | vp9:faster=8 vp9:l2-fast=8 vp9:l3-fast=8 vp9:veryfast=8 nonbase: vp9:fast=8 | reference, tuner x123 | 179 | B |
| `vp9.tx_search_min_levels` | 0 | [0, 16] | nc-vp9/src/backend.rs:315 | vp9:DEF=4 vp9:l2-fast=5 vp9:l3-fast=5 nonbase: vp9:fast=5 | screened, cpu-measured, tuner x257 | 434 | A |
| `vvc.affine` | 0 | [0, 2] | nc-vvc/src/backend.rs:91 | - | screened | 2 | B. |
| `vvc.affine_amvp` | 1 | [0, 1] | nc-vvc/src/backend.rs:95 | - | fitted | 0 | B |
| `vvc.affine_amvp_gate` | 0.4 | [0, 4] | nc-vvc/src/backend.rs:102 | - | fitted, tuner x60 | 60 | A |
| `vvc.affine_iterations` | 4 | [1, 8] | nc-vvc/src/backend.rs:97 | - | fitted | 0 | B |
| `vvc.affine_merge` | 1 | [0, 1] | nc-vvc/src/backend.rs:93 | - | unknown | 0 | B |
| `vvc.affine_merge_gate` | 0.1 | [0, 4] | nc-vvc/src/backend.rs:106 | - | tuner x55 | 55 | A |
| `vvc.alf` | 0 | [0, 1] | nc-vvc/src/backend.rs:108 | vvc:DEF=1 | screened, cpu-measured, tuner x75 | 96 | B |
| `vvc.alf_aps` | 1 | [0, 1] | nc-vvc/src/backend/alf_search.rs:17 | - | unknown | 0 | B |
| `vvc.alf_bank_interval` | 1 | [1, 16] | nc-vvc/src/backend/alf_search.rs:29 | vvc:DEF=4 | fitted, screened, reference, cpu-measured, tuner x149 | 161 | B |
| `vvc.alf_detail_weight` | 0 | [0, 2] | nc-vvc/src/backend/alf_search.rs:21 | vvc:DEF=0.125 | tuner x128 | 134 | B |
| `vvc.alf_exact_decision` | 1 | [0, 1] | nc-vvc/src/backend/alf_search.rs:23 | - | unknown | 0 | B |
| `vvc.alf_fixed_sets` | 1 | [0, 1] | nc-vvc/src/backend/alf_search.rs:25 | vvc:DEF=0 | unknown | 12 | B |
| `vvc.alf_lambda_scale` | 1 | [0.25, 16] | nc-vvc/src/backend/alf_search.rs:19 | - | tuner x259 | 259 | A |
| `vvc.alf_reuse_on_only` | 0 | [0, 1] | nc-vvc/src/backend/alf_search.rs:31 | vvc:DEF=1 | unknown | 0 | B |
| `vvc.alf_stats_row_step` | 2 | [1, 8] | nc-vvc/src/backend/alf_search.rs:27 | vvc:DEF=1 nonbase: vvc:DEF=4 | screened, cpu-measured, tuner x11 | 43 | B |
| `vvc.amvr_search` | 0 | [0, 2] | nc-vvc/src/backend.rs:188 | vvc:DEF=2 | screened | 3 | B |
| `vvc.amvr_search_min_mvd` | 0 | [0, 64] | nc-vvc/src/backend.rs:190 | vvc:DEF=1 | unknown | 3 | B |
| `vvc.angular_candidates` | 3 | [0, 63] | nc-vvc/src/backend.rs:39 | vvc:fast=1 vvc:faster=1 vvc:slower=5 vvc:veryslow=8 | screened, cpu-measured, tuner x423 | 510 | B |
| `vvc.angular_step` | 4 | [1, 8] | nc-vvc/src/backend.rs:40 | vvc:fast=8 vvc:faster=8 | tuner x64 | 88 | B |
| `vvc.cclm` | 0 | [0, 1] | nc-vvc/src/backend.rs:205 | - | fitted | 0 | B. |
| `vvc.cclm_lambda_scale` | 1 | [0.25, 8] | nc-vvc/src/backend.rs:211 | - | unknown | 0 | A |
| `vvc.chroma_inter_rounding` | 128 | [0, 256] | nc-vvc/src/backend.rs:62 | vvc:DEF=170 | tuner x127 | 128 | A |
| `vvc.chroma_qp_offset` | -3 | [-12, 6] | nc-vvc/src/backend.rs:155 | - | tuner x296 | 343 | C |
| `vvc.chroma_rd_candidates` | 0 | [0, 5] | nc-vvc/src/backend.rs:34 | - | reference, tuner x73 | 79 | B. |
| `vvc.chroma_search` | 1 | [0, 1] | nc-vvc/src/backend.rs:31 | vvc:fast=0 vvc:faster=0 | screened, cpu-measured | 24 | B |
| `vvc.chroma_search_inter` | 1 | [0, 1] | nc-vvc/src/backend.rs:32 | vvc:DEF=0 | tuner x40 | 84 | B |
| `vvc.coarse_inter_intra` | 1 | [0, 1] | nc-vvc/src/backend.rs:118 | vvc:veryslow=0 | screened, cpu-measured, tuner x28 | 82 | B |
| `vvc.coarse_intra_dense_share` | 0.3 | [0, 1] | nc-vvc/src/backend.rs:133 | - | tuner x8 | 8 | A |
| `vvc.coarse_rd_candidates` | 0 | [0, 10] | nc-vvc/src/backend.rs:127 | vvc:DEF=2 | cpu-measured, tuner x181 | 195 | B |
| `vvc.ctu_size` | 64 | [32, 64] | nc-vvc/src/backend.rs:227 | - | unknown | 0 | B |
| ~~`vvc.deblock_beta_offset`~~ (deleted 2026-12-03) | 0 | [-6, 6] | nc-vvc/src/backend.rs:159 | - | unknown | 4 | C. |
| ~~`vvc.deblock_tc_offset`~~ (deleted 2026-12-03) | 0 | [-6, 6] | nc-vvc/src/backend.rs:161 | - | unknown | 4 | C. |
| `vvc.dep_quant` | 0 | [0, 1] | nc-vvc/src/backend.rs:68 | - | screened, cpu-measured | 11 | B. |
| `vvc.dep_quant_chroma_scale` | 0.25 | [0, 2] | nc-vvc/src/backend.rs:72 | - | unknown | 0 | A |
| `vvc.dep_quant_decide` | 0 | [0, 1] | nc-vvc/src/backend.rs:74 | - | reference | 0 | B. |
| `vvc.dep_quant_key_scale` | 1 | [0, 2] | nc-vvc/src/backend.rs:79 | - | unknown | 4 | A |
| `vvc.dep_quant_lambda_scale` | 1 | [0.25, 2] | nc-vvc/src/backend.rs:70 | - | unknown | 0 | A |
| `vvc.fast_forward` | 0 | [0, 1] | nc-vvc/src/backend.rs:139 | vvc:DEF=1 | screened, cpu-measured, tuner x46 | 114 | B |
| `vvc.inter_angular_candidates` | 3 | [0, 63] | nc-vvc/src/backend.rs:47 | vvc:veryslow=8 | screened, cpu-measured | 45 | B |
| `vvc.inter_angular_step` | 4 | [1, 8] | nc-vvc/src/backend.rs:49 | - | unknown | 0 | B |
| `vvc.inter_intra_dc_only` | 0 | [0, 1] | nc-vvc/src/backend.rs:129 | vvc:fast=1 vvc:faster=1 | screened, cpu-measured, tuner x155 | 195 | B |
| `vvc.inter_rounding` | 128 | [0, 256] | nc-vvc/src/backend.rs:60 | vvc:DEF=95 | reference, tuner x461 | 495 | A |
| `vvc.intra_mtt` | 0 | [0, 2] | nc-vvc/src/backend.rs:168 | - | screened | 0 | B. |
| `vvc.intra_rounding` | 171 | [0, 256] | nc-vvc/src/backend.rs:58 | vvc:DEF=196 | reference, tuner x335 | 337 | A |
| `vvc.isp` | 0 | [0, 1] | nc-vvc/src/backend.rs:82 | vvc:DEF=1 | screened, cpu-measured, tuner x59 | 87 | B |
| `vvc.isp_inter` | 0 | [0, 1] | nc-vvc/src/backend.rs:84 | - | unknown | 10 | B. |
| `vvc.isp_modes` | 1 | [1, 2] | nc-vvc/src/backend.rs:86 | vvc:veryslow=2 | unknown | 45 | B |
| `vvc.isp_residual_gate` | 0 | [0, 1] | nc-vvc/src/backend.rs:88 | - | reference, tuner x29 | 41 | A. |
| `vvc.key_qp_offset_delta` | 0 | [-6, 6] | nc-vvc/src/backend.rs:153 | - | tuner x87 | 97 | C. |
| `vvc.lfnst` | 0 | [0, 1] | nc-vvc/src/backend.rs:213 | - | unknown | 0 | B. |
| `vvc.lfnst_lambda_scale` | 1 | [0.25, 8] | nc-vvc/src/backend.rs:217 | - | unknown | 0 | A |
| `vvc.lfnst_min_levels` | 2 | [1, 64] | nc-vvc/src/backend.rs:215 | - | unknown | 0 | A |
| `vvc.merge_candidates` | 2 | [1, 6] | nc-vvc/src/backend.rs:173 | vvc:DEF=6 | screened, tuner x158 | 181 | B |
| `vvc.mip` | 0 | [0, 1] | nc-vvc/src/backend.rs:207 | - | unknown | 0 | B. |
| `vvc.mip_rd_candidates` | 2 | [0, 32] | nc-vvc/src/backend.rs:209 | - | unknown | 0 | B |
| `vvc.mts` | 0 | [0, 1] | nc-vvc/src/backend.rs:195 | - | screened | 6 | B. |
| `vvc.mts_candidates` | 4 | [1, 4] | nc-vvc/src/backend.rs:225 | - | unknown | 0 | B |
| `vvc.mts_inter` | 1 | [0, 1] | nc-vvc/src/backend.rs:201 | - | unknown | 0 | B |
| `vvc.mts_intra` | 1 | [0, 1] | nc-vvc/src/backend.rs:197 | - | unknown | 0 | B |
| `vvc.mts_intra_search` | 1 | [0, 1] | nc-vvc/src/backend.rs:199 | - | unknown | 0 | B |
| `vvc.mts_lambda_scale` | 1 | [0.25, 8] | nc-vvc/src/backend.rs:219 | - | tuner x39 | 39 | A |
| `vvc.mts_max_side` | 16 | [4, 32] | nc-vvc/src/backend.rs:223 | - | unknown | 4 | B |
| `vvc.mts_min_levels` | 2 | [1, 64] | nc-vvc/src/backend.rs:203 | - | tuner x9 | 13 | A |
| `vvc.mts_predicted` | 0 | [0, 1] | nc-vvc/src/backend.rs:221 | - | unknown | 0 | B. |
| `vvc.mtt` | 0 | [0, 2] | nc-vvc/src/backend.rs:164 | - | screened | 42 | B. |
| `vvc.pairwise_merge_check` | 1 | [0, 1] | nc-vvc/src/backend.rs:186 | - | tuner x13 | 15 | B |
| `vvc.pairwise_merge_reach` | 1 | [0, 64] | nc-vvc/src/backend.rs:178 | - | cpu-measured | 0 | B |
| `vvc.pairwise_merge_sure_ratio` | 0 | [0, 1] | nc-vvc/src/backend.rs:192 | - | tuner x33 | 38 | A. |
| `vvc.pre_transform_zero_scale` | 1 | [1, 4] | nc-vvc/src/backend.rs:135 | vvc:DEF=2 | screened, tuner x423 | 513 | A |
| `vvc.rd_candidates` | 0 | [0, 16] | nc-vvc/src/backend.rs:51 | vvc:DEF=4 vvc:fast=2 vvc:faster=2 vvc:slower=10 vvc:veryslow=8 | tuner x462 | 550 | B |
| `vvc.sao_band` | 0 | [0, 1] | nc-vvc/src/backend/sao_search.rs:20 | - | unknown | 16 | B. |
| `vvc.sao_luma_lambda_scale` | 1 | [0.25, 16] | nc-vvc/src/backend/sao_search.rs:13 | vvc:DEF=2.1 vvc:fast=1.4 vvc:faster=1.4 | screened, cpu-measured, tuner x258 | 279 | A |
| `vvc.sao_search_interval` | 1 | [1, 8] | nc-vvc/src/backend/sao_search.rs:17 | vvc:DEF=4 vvc:fast=8 vvc:faster=8 | screened, cpu-measured, tuner x206 | 261 | B |
| `vvc.sao_stats_row_step` | 4 | [1, 4] | nc-vvc/src/backend/sao_search.rs:15 | vvc:DEF=2 vvc:veryslow=1 nonbase: vvc:DEF=4 vvc:veryslow=1 | screened, tuner x86 | 130 | B |
| `vvc.shape_inherited_modes` | 0 | [0, 4] | nc-vvc/src/backend.rs:54 | - | screened | 0 | B. |
| `vvc.shave_gap` | 8 | [0, 16] | nc-vvc/src/backend.rs:141 | vvc:DEF=9 | reference, tuner x190 | 191 | B |
| `vvc.split_inherited_modes` | 0 | [0, 4] | nc-vvc/src/backend.rs:56 | - | unknown | 0 | B. |
| `vvc.temporal_mvp` | 0 | [0, 1] | nc-vvc/src/backend.rs:171 | vvc:DEF=1 | screened, cpu-measured | 29 | B |
| `vvc.trellis_key_lambda_scale` | 1 | [0, 2] | nc-vvc/src/backend.rs:151 | vvc:DEF=0.5 | tuner x113 | 113 | A |
| `vvc.trellis_round_up` | 1 | [0, 1] | nc-vvc/src/backend.rs:149 | - | unknown | 0 | B |
| `vvc.trial_full_intra` | 0 | [0, 1] | nc-vvc/src/backend.rs:157 | - | unknown | 16 | B. |
| `vvc.tx64` | 0 | [0, 1] | nc-vvc/src/backend.rs:237 | vvc:DEF=1 | screened, cpu-measured | 45 | B |
| `vvc.unit_zero_rd` | 0 | [0, 4] | nc-vvc/src/backend.rs:145 | vvc:DEF=0.5 | screened, cpu-measured, tuner x109 | 158 | A |
| `vvc.unit_zero_rd_max_levels` | 1024 | [1, 1024] | nc-vvc/src/backend.rs:147 | vvc:DEF=4 | unknown | 11 | B |
| `vvc.zero_residual_texture` | 0 | [0, 8] | nc-vvc/src/backend.rs:137 | vvc:fast=1.5625 vvc:faster=1.5625 | screened, tuner x117 | 154 | B |

## Appendix B: unregistered float constants in nc-encoder and nc-analysis

258 `const` floats outside tests; 67 are units, mathematical or sentinel values (class N:
Gaussian ratios, samples per cell, PSNR peaks, step scales of the standards, 'off' sentinels; read by name,
so a few may be misread), 60 class A, 19 B, 112 C by the file they sit in (a rule, not a
line-by-line reading: the families in section 2 are the hand-checked ones). The codec crates' own
constants (H.264's 0.85 and 2.5, HEVC's and VVC's 0.57, AV1's 4.0) are in section 2.2.

| file:line | constant | value | C |
|---|---|---|---|
| nc-analysis/src/gate_net.rs:43 | `ACTIVATION_ONE` | `nc_dsp::NN_ACTIVATION_MAX as f32` | A |
| nc-analysis/src/global.rs:26 | `MIN_TEXTURE_VARIANCE` | `4.0` | A |
| nc-analysis/src/global.rs:30 | `OUTLIER_MEDIAN_FACTOR` | `2.5` | A |
| nc-analysis/src/global.rs:32 | `OUTLIER_MIN_RESIDUAL` | `2.0` | A |
| nc-analysis/src/grain.rs:49 | `MIN_BIN_BLOCKS` | `4.0` | B |
| nc-analysis/src/grain.rs:53 | `MIN_SAMPLES` | `1024.0` | N |
| nc-analysis/src/grain.rs:57 | `RIDGE` | `1e-4` | B |
| nc-analysis/src/grain.rs:67 | `NOISE_CLAMP` | `511.0` | B |
| nc-analysis/src/grain.rs:421 | `NOISELESS_VARIANCE` | `1e-3` | B |
| nc-analysis/src/grain.rs:446 | `BLURRED_NOISE_RATIO` | `0.5` | B |
| nc-analysis/src/linear_threshold.rs:47 | `LAMBDA_FLOOR` | `1e-3` | N |
| nc-analysis/src/linear_threshold.rs:49 | `LOG_LAMBDA_CENTRE` | `3.5` | C |
| nc-analysis/src/linear_threshold.rs:51 | `LOG_LAMBDA_SCALE` | `0.25` | C |
| nc-analysis/src/linear_threshold.rs:53 | `NOISE_SCALE` | `0.2` | C |
| nc-analysis/src/linear_threshold.rs:55 | `LOG2_AREA_CENTRE` | `8.0` | N |
| nc-analysis/src/linear_threshold.rs:57 | `LOG2_AREA_SCALE` | `0.25` | N |
| nc-analysis/src/motion.rs:340 | `STATIC_SAD_PER_SAMPLE` | `0.5` | A |
| nc-analysis/src/motion.rs:343 | `SKIP_HME_SAD_PER_SAMPLE` | `1.5` | A |
| nc-analysis/src/motion.rs:346 | `ONE_POSITION_SAD_PER_SAMPLE` | `5.0 / 6.0` | N |
| nc-analysis/src/noise.rs:42 | `MEAN_ABS_DIFF_PER_SIGMA` | `1.128` | A |
| nc-analysis/src/noise.rs:45 | `BLOCK_PIXELS` | `64.0` | N |
| nc-analysis/src/noise.rs:47 | `LEVEL_SAMPLES` | `crate::scene_change::LEVEL_SAMPLES as f32` | N |
| nc-analysis/src/noise.rs:54 | `LUMA_SIGMA_PER_LEVEL_SIGMA` | `2.0` | N |
| nc-analysis/src/noise.rs:57 | `FLAT_FRACTION` | `0.1` | A |
| nc-analysis/src/noise.rs:83 | `SMOOTHING` | `0.25` | A |
| nc-analysis/src/noise.rs:87 | `FIRST_FRAME_FLAT_FRACTION` | `0.1` | A |
| nc-analysis/src/preanalysis.rs:325 | `REPEAT_BLOCK_SHARE` | `0.98` | B |
| nc-analysis/src/scene_change.rs:54 | `STATIC_MIN_PER_SAMPLE` | `1.0` | A |
| nc-analysis/src/scene_change.rs:57 | `STATIC_NOISE_MARGIN` | `3.0` | A |
| nc-analysis/src/scene_change.rs:61 | `STATIC_MAX_PER_SAMPLE` | `10.0` | A |
| nc-encoder/src/aq.rs:42 | `CELL_SAMPLES` | `64.` | N |
| nc-encoder/src/aq.rs:44 | `MIN_VARIANCE` | `1.` | C |
| nc-encoder/src/aq.rs:48 | `LOG2_VARIANCE_SPAN` | `14.` | N |
| nc-encoder/src/bpp_curve.rs:13 | `STARVED_BPP` | `0.02` | A |
| nc-encoder/src/bpp_curve.rs:15 | `GENEROUS_BPP` | `0.15` | A |
| nc-encoder/src/cdef_model.rs:12 | `CDEF_MODEL_MAX_Q` | `1828.0` | A |
| nc-encoder/src/cdef_model.rs:15 | `MAX_PRIMARY` | `15.0` | A |
| nc-encoder/src/cdef_model.rs:17 | `MAX_CODED_SECONDARY` | `3.0` | A |
| nc-encoder/src/chroma_offset.rs:33 | `GAP_OFFSET_LIMIT` | `16.0` | C |
| nc-encoder/src/chroma_offset.rs:36 | `ADAPTIVE_WEIGHT_MIN` | `0.25` | C |
| nc-encoder/src/chroma_offset.rs:37 | `ADAPTIVE_WEIGHT_MAX` | `16.0` | C |
| nc-encoder/src/chroma_offset.rs:86 | `PSNR_YUV_CHROMA_GAIN` | `4.0 / 6.0` | N |
| nc-encoder/src/chroma_policy.rs:83 | `GAP_LIMIT_OCTAVES` | `2.0 / 3.0` | C |
| nc-encoder/src/chroma_policy.rs:95 | `POLICY_CTC_MAP` | `1.0` | C |
| nc-encoder/src/chroma_policy.rs:96 | `POLICY_CONSTANT` | `2.0` | C |
| nc-encoder/src/chroma_policy.rs:236 | `FOLLOW_UNTIL_Q` | `36.0` | C |
| nc-encoder/src/chroma_policy.rs:238 | `FINER_SLOPE` | `0.5` | C |
| nc-encoder/src/chroma_policy.rs:240 | `MAX_FINER_Q` | `3.0` | C |
| nc-encoder/src/chroma_policy.rs:242 | `STEP_AT_Q0` | `0.625` | C |
| nc-encoder/src/chroma_policy.rs:244 | `Q_PER_OCTAVE` | `6.0` | N |
| nc-encoder/src/csf.rs:23 | `PIVOT_LN_POSITION` | `2.0` | N |
| nc-encoder/src/csf.rs:27 | `SLOPE` | `0.25` | C |
| nc-encoder/src/csf.rs:30 | `MIN_WEIGHT` | `0.4` | C |
| nc-encoder/src/csf.rs:31 | `MAX_WEIGHT` | `2.0` | C |
| nc-encoder/src/decision/finalists.rs:115 | `EXACT_FINALIST_MARGIN` | `1.15` | B |
| nc-encoder/src/effort_class.rs:54 | `ME_8X8_SAMPLES` | `64.0` | N |
| nc-encoder/src/encoder/frame_end.rs:330 | `DEPTH_MARGIN_THRESHOLD` | `1.0` | B |
| nc-encoder/src/encoder/frame_end.rs:334 | `MOTION_WIN_SHARE` | `0.125` | B |
| nc-encoder/src/encoder/static_skip.rs:81 | `EARLY_SAD_SCALE` | `1.0` | A |
| nc-encoder/src/encoder/static_skip.rs:86 | `EARLY_REJECT_SCALE` | `3.0` | A |
| nc-encoder/src/filter_outcome.rs:41 | `QUIET_SHARE` | `0.75` | B |
| nc-encoder/src/fine_floor.rs:52 | `SAD_FLOOR` | `1.0` | N |
| nc-encoder/src/first_key_model.rs:20 | `MIN_ENERGY` | `1e-4` | A |
| nc-encoder/src/first_key_model.rs:27 | `BIN_MIN` | `0.25` | A |
| nc-encoder/src/first_key_model.rs:29 | `BINS_PER_OCTAVE` | `(NUM_BINS - 1) as f64 / 10.0` | N |
| nc-encoder/src/hold.rs:106 | `REFINE_DONE_SHARE` | `0.1` | C |
| nc-encoder/src/in_frame_rate.rs:55 | `WATCH_ARMING` | `0.5` | B |
| nc-encoder/src/inheritance.rs:45 | `PEAK_SQUARED` | `255. * 255.` | N |
| nc-encoder/src/inheritance.rs:48 | `MIN_QP_GAP` | `1.` | C |
| nc-encoder/src/inheritance.rs:53 | `AVERAGE_WEIGHT` | `0.1` | C |
| nc-encoder/src/inheritance.rs:62 | `MIN_DEPTH` | `0.25` | C |
| nc-encoder/src/input_moments.rs:26 | `LUMA_SAD_PER_LEVEL_SAD` | `4.0` | N |
| nc-encoder/src/key_interval.rs:32 | `REFERENCE_FRAMES` | `300.0` | C |
| nc-encoder/src/key_interval.rs:35 | `OPEN_GOP_SECONDS` | `10.0` | C |
| nc-encoder/src/key_qp.rs:21 | `KEY_OFFSET_REFERENCE_PERIOD` | `60.0` | C |
| nc-encoder/src/key_qp.rs:23 | `QP_PER_PERIOD_STEP` | `3.0` | C |
| nc-encoder/src/key_qp.rs:25 | `KEY_OFFSET_PERIOD_RATIO` | `5.0` | C |
| nc-encoder/src/key_qp.rs:27 | `MAX_PERIOD_ADJUSTMENT` | `3.0` | C |
| nc-encoder/src/layer_propagation.rs:67 | `CELL` | `CELL_SIDE as f32` | N |
| nc-encoder/src/layer_propagation.rs:69 | `CELL_SAMPLES` | `CELL * CELL` | N |
| nc-encoder/src/layer_propagation.rs:72 | `GAUSSIAN_ABS_PER_SQUARE` | `std::f32::consts::FRAC_2_PI` | N |
| nc-encoder/src/layer_propagation.rs:75 | `MIN_INTRA_PER_SAMPLE` | `1.` | A |
| nc-encoder/src/layer_propagation.rs:82 | `NOISE_QUANTILE` | `0.25` | A |
| nc-encoder/src/layer_propagation.rs:84 | `GATE_MEMORY` | `0.75` | A |
| nc-encoder/src/layer_propagation.rs:87 | `MIN_WARP_WEIGHT` | `0.5` | A |
| nc-encoder/src/loss_rate.rs:47 | `RTP_PAYLOAD_BYTES` | `1200.0` | C |
| nc-encoder/src/loss_rate.rs:49 | `RTP_PAYLOAD_BITS` | `RTP_PAYLOAD_BYTES * 8.0` | C |
| nc-encoder/src/loss_rate.rs:55 | `EWMA_DECAY` | `0.94` | C |
| nc-encoder/src/loss_rate.rs:58 | `MIN_RESOLVED_PACKETS` | `2.0` | C |
| nc-encoder/src/loss_rate.rs:62 | `MAX_PACKET_LOSS_RATE` | `0.5` | C |
| nc-encoder/src/loss_rate.rs:64 | `MAX_LOSS_RATE` | `MAX_PACKET_LOSS_RATE as f64` | C |
| nc-encoder/src/loss_rate.rs:67 | `KEY_CAP_MIN_LOSS` | `0.003` | C |
| nc-encoder/src/loss_rate.rs:70 | `INTER_CAP_MIN_LOSS` | `0.005` | C |
| nc-encoder/src/loss_rate.rs:79 | `MAX_REFINE_FRAMES` | `30.0` | C |
| nc-encoder/src/loss_rate.rs:83 | `KEY_CAP_MIN_UNIFORM` | `2.0` | C |
| nc-encoder/src/loss_rate.rs:87 | `INTER_CAP_MIN_UNIFORM` | `2.5` | C |
| nc-encoder/src/loss_rate.rs:91 | `INTER_CAP_EXTRA_PACKETS` | `2.0` | C |
| nc-encoder/src/loss_rate.rs:99 | `BACKOFF_SHRINK` | `0.65` | C |
| nc-encoder/src/loss_rate.rs:109 | `REINVEST_SHARE` | `0.80` | C |
| nc-encoder/src/loss_rate.rs:113 | `KEY_CAP_RECODE_SLACK` | `1.15` | C |
| nc-encoder/src/loss_rate.rs:116 | `INTER_CAP_RECODE_SLACK` | `1.20` | C |
| nc-encoder/src/loss_rate.rs:495 | `UNIFORM` | `20_000.0` | C |
| nc-encoder/src/moving_camera.rs:33 | `CAMERA_MOTION_SMOOTHING` | `0.25` | A |
| nc-encoder/src/moving_camera.rs:134 | `FULL` | `2.` | A |
| nc-encoder/src/noise_skip.rs:59 | `CELL_SAMPLES` | `(CELL * CELL) as f32` | N |
| nc-encoder/src/noise_skip.rs:61 | `CELL_LEVEL_SAMPLES` | `nc_analysis::scene_change::LEVEL_SAMPLES as f32` | N |
| nc-encoder/src/noise_skip.rs:68 | `SMOOTHING` | `0.25` | A |
| nc-encoder/src/noise_skip.rs:91 | `MAX_STILL_CAMERA_SAMPLES` | `0.5` | N |
| nc-encoder/src/noise_skip.rs:101 | `CODABLE_STEPS_PER_SIGMA` | `16.` | N |
| nc-encoder/src/noise_skip.rs:114 | `MIN_SIGMA` | `0.5` | A |
| nc-encoder/src/noise_skip.rs:119 | `CAP_TO_MEDIAN` | `6.` | A |
| nc-encoder/src/partition_plan.rs:169 | `SVT_QP_MAX` | `63.0` | B |
| nc-encoder/src/partition_plan.rs:174 | `QUANTIZER_PER_STEP_OCTAVE` | `6.0 / 51.0` | B |
| nc-encoder/src/period_ledger.rs:28 | `RESERVE_PER_FRAME` | `0.25` | C |
| nc-encoder/src/period_ledger.rs:31 | `TIME_EPSILON` | `1e-9` | N |
| nc-encoder/src/period_ledger.rs:35 | `MIN_ROOM` | `0.25` | C |
| nc-encoder/src/period_ledger.rs:41 | `STILL_FROM` | `0.8` | C |
| nc-encoder/src/period_ledger.rs:54 | `STILL_KEY_GROWTH` | `2.` | C |
| nc-encoder/src/pre_tx_skip.rs:14 | `AV1_STEP_AT_QINDEX_32` | `39.0` | A |
| nc-encoder/src/pre_tx_skip.rs:15 | `AV1_STEP_AT_QINDEX_64` | `71.0` | A |
| nc-encoder/src/pre_tx_skip.rs:16 | `AV1_STEP_AT_QINDEX_128` | `176.0` | A |
| nc-encoder/src/psy.rs:22 | `ACTIVITY_FLOOR` | `64.0` | N |
| nc-encoder/src/psy.rs:24 | `CELL_SAMPLES` | `64.0` | N |
| nc-encoder/src/psy.rs:26 | `LAMBDA_SCALE_MIN` | `0.5` | C |
| nc-encoder/src/psy.rs:27 | `LAMBDA_SCALE_MAX` | `2.0` | C |
| nc-encoder/src/psy_rd.rs:74 | `HADAMARD_TO_ORTHONORMAL` | `2.0` | C |
| nc-encoder/src/psy_rd.rs:88 | `KEY_FACTOR` | `0.3` | C |
| nc-encoder/src/qp_cadence.rs:43 | `QP_UNITS_PER_OCTAVE` | `6.` | N |
| nc-encoder/src/qp_cadence.rs:48 | `MOTION_FULL_FRACTION` | `0.75` | C |
| nc-encoder/src/quality_cap.rs:23 | `H264_STEP_AT_QP0` | `0.625` | N |
| nc-encoder/src/quality_cap.rs:25 | `DISABLED` | `0.` | N |
| nc-encoder/src/quality_cap.rs:27 | `LEVEL_SAMPLES` | `nc_analysis::scene_change::LEVEL_SAMPLES as f64` | N |
| nc-encoder/src/quality_cap.rs:30 | `MIN_STILL_FRACTION` | `0.25` | A |
| nc-encoder/src/quality_cap.rs:132 | `SIGMA_SMOOTHING` | `0.25` | A |
| nc-encoder/src/quality_cap.rs:250 | `H26X` | `RateModel::QP.sample_step_scale` | N |
| nc-encoder/src/quality_cap.rs:251 | `AC_LOOKUP` | `RateModel::AC_LOOKUP_QINDEX.sample_step_scale` | N |
| nc-encoder/src/quality_cap.rs:272 | `STARVED_BPP` | `0.001` | A |
| nc-encoder/src/rate_control.rs:146 | `STRICT_RECODE_CEILING` | `1.` | C |
| nc-encoder/src/rate_control.rs:231 | `H26X_SAMPLE_STEP_AT_QP0` | `0.625` | N |
| nc-encoder/src/rate_control.rs:234 | `AC_LOOKUP_PER_SAMPLE_STEP` | `8.` | N |
| nc-encoder/src/rate_control.rs:620 | `RESIDUAL_SIGMA_SMOOTHING` | `0.25` | C |
| nc-encoder/src/rate_control.rs:626 | `STARTUP_CAMERA_MOTION` | `1.0` | C |
| nc-encoder/src/rate_control.rs:629 | `ONE_BUFFER` | `1.0` | N |
| nc-encoder/src/rate_control.rs:632 | `MIN_BUDGET_CORRECTION` | `0.25` | C |
| nc-encoder/src/rate_control.rs:635 | `HELD_KEY_MIN_PHASE_SHARE` | `1.` | C |
| nc-encoder/src/rate_control.rs:636 | `MAX_BUDGET_CORRECTION` | `2.` | C |
| nc-encoder/src/rate_control.rs:642 | `HELD_TIME_FRAMES` | `8.` | C |
| nc-encoder/src/rate_control.rs:689 | `DEBIT_MAX_BUFFERS` | `0.25` | C |
| nc-encoder/src/rate_control.rs:693 | `STILL_AVERAGE_SECONDS` | `1.0` | C |
| nc-encoder/src/rate_control.rs:695 | `REPLAN_MIN_SECONDS` | `1e-6` | N |
| nc-encoder/src/rate_control.rs:699 | `DB_PER_STEP_OCTAVE` | `6.02` | N |
| nc-encoder/src/rate_trim.rs:35 | `LEVEL_ONE_BITS` | `2.0` | B |
| nc-encoder/src/rate_trim.rs:38 | `ZERO_BITS` | `0.3` | B |
| nc-encoder/src/rate_trim.rs:41 | `EMPTY_BITS` | `2.0` | B |
| nc-encoder/src/rate_trim.rs:44 | `LEVEL_DOUBLING_BITS` | `2.0` | B |
| nc-encoder/src/rate_window.rs:15 | `TIME_EPSILON` | `1e-9` | N |
| nc-encoder/src/rate_window.rs:87 | `FPS` | `30.` | C |
| nc-encoder/src/rate_window.rs:88 | `TARGET` | `300_000.` | C |
| nc-encoder/src/rd_split/candidates.rs:78 | `TAIL_SATD_MIN_SPENT` | `0.75` | A |
| nc-encoder/src/rd_split/gates.rs:48 | `SHIFT_MARGIN_MAX` | `2.0` | A |
| nc-encoder/src/rd_split/gates.rs:51 | `SHIFT_RESIDUAL_LEVELS` | `4.0` | A |
| nc-encoder/src/rd_split/gates.rs:116 | `STOP_UNIT_AREA` | `64.0` | A |
| nc-encoder/src/resolution.rs:52 | `EVIDENCE_WEIGHT` | `0.25` | C |
| nc-encoder/src/reuse.rs:70 | `REUSE_QP_PER_OCTAVE` | `QP_UNITS_PER_OCTAVE / 2.` | N |
| nc-encoder/src/reuse.rs:76 | `CELL_SAMPLES` | `(CELL * CELL) as f64` | N |
| nc-encoder/src/reuse.rs:78 | `CELL_LEVEL_SAMPLES` | `nc_analysis::scene_change::LEVEL_SAMPLES as f64` | N |
| nc-encoder/src/reuse.rs:81 | `UNIFORM_NOISE_PER_SQUARED_STEP` | `1. / 12.` | N |
| nc-encoder/src/reuse.rs:85 | `GAUSSIAN_SQUARE_PER_SQUARED_ABS` | `std::f64::consts::FRAC_PI_2` | N |
| nc-encoder/src/reuse.rs:92 | `SPREAD` | `1. + TOLERANCE_SIGMAS * std::f64::consts::SQRT_2 / CELL as ...` | A |
| nc-encoder/src/reuse.rs:94 | `TOLERANCE_SIGMAS` | `3.` | A |
| nc-encoder/src/reuse.rs:98 | `PREFILTER_MARGIN` | `1. - 1e-9` | N |
| nc-encoder/src/reuse.rs:101 | `PREFILTER_ROUNDING` | `1. + 1e-6` | N |
| nc-encoder/src/reuse.rs:120 | `NOISE_REALISATIONS` | `2.` | A |
| nc-encoder/src/reuse.rs:125 | `MAX_HOLD_OFFSET` | `12.` | A |
| nc-encoder/src/reuse.rs:1067 | `LEVEL` | `256. / 12.` | N |
| nc-encoder/src/scene.rs:39 | `MEAN_ABS_PER_RMS` | `0.797_884_560_8` | N |
| nc-encoder/src/scene.rs:41 | `BLOCK_SAMPLES` | `64.` | N |
| nc-encoder/src/scene.rs:43 | `LEVEL_SAMPLES` | `nc_analysis::scene_change::LEVEL_SAMPLES as f64` | N |
| nc-encoder/src/scene.rs:46 | `MIN_ACTIVITY_PER_SAMPLE` | `1.` | A |
| nc-encoder/src/scene.rs:48 | `HISTORY_WEIGHT` | `0.25` | A |
| nc-encoder/src/second_reference.rs:39 | `SECOND_WHERE_POSSIBLE` | `1.5` | B |
| nc-encoder/src/skip_budget.rs:96 | `GENEROUS` | `1.` | B |
| nc-encoder/src/spatial/rate_split.rs:10 | `MIN_BASE_RATE_SHARE` | `0.1` | C |
| nc-encoder/src/spatial/rate_split.rs:13 | `MAX_BASE_RATE_SHARE` | `0.8` | C |
| nc-encoder/src/spatial/rate_split.rs:16 | `MIN_S0_RATE_SHARE` | `0.05` | C |
| nc-encoder/src/spatial/rate_split.rs:19 | `MAX_S0_RATE_SHARE` | `0.60` | C |
| nc-encoder/src/spatial/rate_split.rs:22 | `MIN_S1_RATE_SHARE` | `0.10` | C |
| nc-encoder/src/spatial/rate_split.rs:25 | `MAX_S1_RATE_SHARE` | `0.70` | C |
| nc-encoder/src/spatial/rate_split.rs:28 | `MAX_LOWER_RATE_SHARE_SUM` | `0.90` | C |
| nc-encoder/src/spatial/rate_split.rs:31 | `DEFAULT_INITIAL_BITS_PER_PIXEL` | `0.03` | N |
| nc-encoder/src/spatial/rate_split.rs:34 | `ENHANCEMENT_KEY_BOOST_SCALE` | `0.5` | C |
| nc-encoder/src/spatial/rate_split.rs:37 | `ENHANCEMENT_KEY_COMPLEXITY_SCALE` | `0.35` | C |
| nc-encoder/src/spatial/rate_split.rs:40 | `ENHANCEMENT_BPP_SCALE` | `0.60` | C |
| nc-encoder/src/spatial/rate_split.rs:44 | `DECIMATED_BPP_EXPONENT` | `0.85` | C |
| nc-encoder/src/spatial/rate_split.rs:157 | `MIDDLE_LAYER_KEY_BOOST_SCALE` | `0.45` | C |
| nc-encoder/src/spatial/rate_split.rs:161 | `MIN_ADAPTIVE_BASE_SHARE` | `0.15` | C |
| nc-encoder/src/spatial/rate_split.rs:166 | `THREE_LAYER_S0_STATIC_FLOOR_RATIO` | `0.50` | C |
| nc-encoder/src/spatial/rate_split.rs:172 | `THREE_LAYER_S0_MOVING_FLOOR_RATIO` | `0.82` | C |
| nc-encoder/src/spatial/rate_split.rs:176 | `THREE_LAYER_S1_STATIC_FLOOR_RATIO` | `0.70` | C |
| nc-encoder/src/spatial/rate_split.rs:181 | `THREE_LAYER_S1_MOVING_FLOOR_RATIO` | `0.82` | C |
| nc-encoder/src/spatial/rate_split.rs:185 | `THREE_LAYER_LOW_RATE_RAISE_RATIO` | `0.18` | C |
| nc-encoder/src/spatial/rate_split.rs:190 | `THREE_LAYER_S0_MOVING_LEAD` | `32.0` | C |
| nc-encoder/src/spatial/rate_split.rs:193 | `THREE_LAYER_S0_STATIC_EXTRA_LEAD` | `8.0` | C |
| nc-encoder/src/spatial/rate_split.rs:197 | `THREE_LAYER_S1_MOVING_LEAD` | `20.0` | C |
| nc-encoder/src/spatial/rate_split.rs:201 | `LOW_RATE_GUARD_BPP` | `0.015` | C |
| nc-encoder/src/spatial/rate_split.rs:205 | `INITIAL_INTER_LAYER_HIT_RATE` | `0.05` | C |
| nc-encoder/src/spatial/rate_split.rs:208 | `INTER_LAYER_HIT_EMA` | `0.35` | C |
| nc-encoder/src/spatial/rate_split.rs:211 | `STATIC_SCENE_FRACTION` | `0.50` | C |
| nc-encoder/src/spatial/rate_split.rs:214 | `RELIANCE_HIT_RATE_START` | `0.06` | C |
| nc-encoder/src/spatial/rate_split.rs:217 | `RELIANCE_HIT_RATE_SPAN` | `0.10` | C |
| nc-encoder/src/spatial/rate_split.rs:220 | `STATIC_ACTIVITY_WEIGHT` | `1.4` | C |
| nc-encoder/src/spatial/rate_split.rs:223 | `MOVING_ACTIVITY_WEIGHT` | `0.35` | C |
| nc-encoder/src/spatial/rate_split.rs:226 | `MOVING_RELIANCE_WEIGHT` | `0.85` | C |
| nc-encoder/src/spatial/rate_split.rs:229 | `LOW_RATE_SHARE_RAISE` | `0.08` | C |
| nc-encoder/src/spatial/rate_split.rs:232 | `STATIC_LOW_RATE_ACTIVITY` | `0.25` | C |
| nc-encoder/src/spatial/rate_split.rs:235 | `MOVING_LOW_RATE_ACTIVITY` | `0.20` | C |
| nc-encoder/src/spatial/rate_split.rs:238 | `MIN_BASE_BUDGET_SCALE` | `0.1` | C |
| nc-encoder/src/spatial/rate_split.rs:242 | `RELIANCE_FLOOR_LIMIT` | `0.50` | C |
| nc-encoder/src/spatial/rate_split.rs:245 | `STATIC_MAX_LEAD` | `16.0` | C |
| nc-encoder/src/spatial/rate_split.rs:248 | `MOVING_BASE_LEAD` | `14.0` | C |
| nc-encoder/src/spatial/rate_split.rs:251 | `RELIANCE_LEAD` | `12.0` | C |
| nc-encoder/src/spatial/rate_split.rs:254 | `LOW_RATE_LEAD` | `6.0` | C |
| nc-encoder/src/spatial/rate_split.rs:712 | `MOVING_STARTUP_MAX_STATIC` | `0.20` | C |
| nc-encoder/src/spatial/rate_split.rs:716 | `MOVING_STARTUP_MIN_PEAK` | `1.5` | N |
| nc-encoder/src/spatial/unit_drop.rs:105 | `MIN_INTERVAL_SEC` | `1e-6` | C |
| nc-encoder/src/spatial.rs:188 | `MAX_ENHANCEMENT_INTERVAL` | `30.0` | C |
| nc-encoder/src/split_selector.rs:49 | `INTERCEPT` | `-0.186` | A |
| nc-encoder/src/split_selector.rs:51 | `RESIDUAL` | `0.476` | A |
| nc-encoder/src/split_selector.rs:53 | `MEAN` | `-0.294` | A |
| nc-encoder/src/split_selector.rs:55 | `QUADRANT_GAIN` | `0.843` | N |
| nc-encoder/src/split_selector.rs:57 | `QUADRANT_IMBALANCE` | `0.040` | A |
| nc-encoder/src/split_selector.rs:59 | `VECTOR_DISTANCE` | `-0.032` | A |
| nc-encoder/src/split_selector.rs:61 | `SEARCH_SPLIT_GAIN` | `-0.528` | N |
| nc-encoder/src/split_selector.rs:63 | `NODE_64` | `0.096` | A |
| nc-encoder/src/split_selector.rs:68 | `VARIANCE_FLOOR` | `1e-3` | N |
| nc-encoder/src/split_selector.rs:70 | `IMBALANCE_FLOOR` | `1.0` | N |
| nc-encoder/src/split_selector.rs:72 | `SAD_FLOOR` | `1.0` | N |
| nc-encoder/src/static_test.rs:149 | `DC_GAIN_4X4` | `4.0` | N |
| nc-encoder/src/static_test.rs:151 | `DC_GAIN_8X8` | `8.0` | N |
| nc-encoder/src/static_test.rs:551 | `LOW_FREQUENCY_GAIN` | `2.0` | N |
| nc-encoder/src/still_plan.rs:21 | `HOLD_FROM_STRENGTH` | `0.5` | A |
| nc-encoder/src/still_refine.rs:12 | `INTER_DB_FRAMES` | `8.` | A |
| nc-encoder/src/still_refine.rs:23 | `QUIET_SPAN_DB` | `2.` | A |
| nc-encoder/src/still_refine.rs:72 | `PEAK_SQUARED` | `255. * 255.` | N |
| nc-encoder/src/stop_inputs.rs:32 | `UNIT_AREA` | `64.0` | A |
| nc-encoder/src/stop_value.rs:38 | `ACTIVATION_ONE` | `nc_dsp::NN_ACTIVATION_MAX as f32` | A |
| nc-encoder/src/structure.rs:285 | `CAMERA_MOTION_OFF` | `64.0` | N |
| nc-encoder/src/structure.rs:288 | `CAMERA_JITTER_OFF` | `64.0` | N |
| nc-encoder/src/structure.rs:291 | `NOISE_RESIDUAL_OFF` | `64.0` | N |
| nc-encoder/src/structure.rs:295 | `INHERITANCE_LOSS_OFF` | `4.0` | N |
| nc-encoder/src/structure.rs:337 | `TREND_WEIGHT` | `0.1` | C |
| nc-encoder/src/threshold_control/tool.rs:55 | `SWITCHED` | `2.0` | C |
| nc-encoder/src/threshold_control.rs:58 | `PRESET_SCALE` | `1.0` | C |
| nc-encoder/src/timeline.rs:16 | `MIN_INTERVAL_SECONDS` | `0.001` | C |
| nc-encoder/src/timeline.rs:20 | `MAX_INTERVAL_SECONDS` | `1.0` | C |
| nc-encoder/src/trial_inputs.rs:43 | `VARIANCE_FLOOR` | `1e-3` | N |
| nc-encoder/src/zero_residual.rs:141 | `PROOF_MARGIN` | `0.9` | A |
| nc-encoder/src/zero_residual.rs:146 | `ENERGY_MARGIN` | `1e-6` | A |
