"""The re-fit runner's registry: the datasets and the fit targets (`nceval.refit`; the
inventory's build order, docs/analysis/offline-refit-inventory-2026-12-03.md section 3.4).

Implemented: the analysis zero-vector gates and window reach against the MV oracle
(`refit_mv`), and the skip test's accept limits against the H.264 skip records
(`refit_skip`, refused by its own validation). Declared stubs (no model yet; `needs` says what
each still requires): layer propagation's forecast, the scene-level structure limits, lambda
and mode-cost calibration, the partition planner's cost model.
"""

from __future__ import annotations

from . import datasets, refit, refit_forced_skip, refit_mv, refit_skip
from .refit import Dataset, Model, Target, Validation

#: What makes the analysis records stale: the analysis, its parameters, and the H.264 coding
#: that produced the reconstructions the oracle searched.
ANALYSIS_INPUTS = ("crates/nc-analysis/src", "crates/nc-encoder/src/params/analysis.rs",
                   "crates/nc-h264/src")
#: What makes the skip records stale: the engine's decision path and H.264's coding.
SKIP_INPUTS = ("crates/nc-encoder/src", "crates/nc-h264/src", "crates/nc-analysis/src")
#: Clips of the graded dev pool the whole-pool captures cover.
POOL_CLIPS = 162

DATASETS = [
    Dataset("mv-oracle", datasets.MV_ORACLE, "a5377117b", ANALYSIS_INPUTS,
            "python3 tools/dev/mv_range.py record --binary target/gate/nanocodec --out DIR "
            "(build box), then mv_range.py oracle DIR (the PC's GPU)",
            "1 build-box min + about 90 GPU min", ("oracle/*.oracle.npz", POOL_CLIPS)),
    Dataset("mv-oracle-h264-veryfast", datasets.ROOT / "mv-oracle-h264-veryfast-2026-12-03",
            "a5377117b", ANALYSIS_INPUTS,
            "mv_range.py record --preset veryfast, then oracle (as mv-oracle)",
            "1 build-box min + about 90 GPU min", ("oracle/*.oracle.npz", POOL_CLIPS)),
    Dataset("mv-oracle-h264-slow", datasets.ROOT / "mv-oracle-h264-slow-2026-12-03",
            "a5377117b", ANALYSIS_INPUTS,
            "mv_range.py record --preset slow, then oracle (as mv-oracle)",
            "1 build-box min + about 90 GPU min", ("oracle/*.oracle.npz", POOL_CLIPS)),
    Dataset("skip-records-h264", datasets.SKIP_RECORDS_H264, "a5377117b", SKIP_INPUTS,
            "python3 tools/dev/fit_gate.py record --decision static --codec h264 --preset "
            "veryfast,medium --layers shipped --rung 300,800 --frames 30 --sample 1 --param "
            "decision.early_skip=0 --param decision.static_skip=0 --out DIR (build box)",
            "about 3 build-box min", ("test-off/*.npz", 4 * POOL_CLIPS)),
    Dataset("forced-skip-h264", datasets.FORCED_SKIP_H264, "01e72a1c2", SKIP_INPUTS,
            "python3 tools/dev/forced_skip.py run --codec h264 --preset veryfast --base-param "
            "persist.reuse=1 --masks 4 --name NAME, then collect NAME --out DIR",
            "about 50 build-box min (memory-bound records) and about 40 GPU min",
            ("encodes/h264-veryfast-*.npz", 4 * POOL_CLIPS)),
    Dataset("propagation-dump", datasets.ROOT / "propagation-dump",
            "unknown", ("crates/nc-encoder/src/layer_propagation.rs",
                        "crates/nc-encoder/src/reuse.rs", "crates/nc-analysis/src"),
            "D8 (inventory 3.1): being built by another agent (R2); not in the repo yet",
            "about 3 build-box min per codec-rung"),
    Dataset("structure-labels", datasets.ROOT / "structure-labels",
            "unknown", ("crates/nc-encoder/src", "crates/nc-analysis/src"),
            "D6: each pool clip window coded flat and layered (L1T3) at each codec's medium "
            "and fast end, scored; plus --rate-log of the shipped encode",
            "about 10 build-box min per codec + GPU scoring"),
    Dataset("slope-records", datasets.ROOT / "slope-records",
            "unknown", ("crates/nc-encoder/src", "crates/nc-h264/src", "crates/nc-hevc/src",
                        "crates/nc-av1/src", "crates/nc-vp9/src", "crates/nc-av2/src",
                        "crates/nc-vvc/src"),
            "D5: per frame bits and per-plane SSE at QP-1, QP, QP+1 (--qp-replay of the CBR "
            "plan), each codec's medium, rungs 300 and 800, 150 frames, scored once",
            "about 5 build-box min + 10 GPU min"),
    Dataset("node-records", datasets.ROOT / "node-records",
            "unknown", ("crates/nc-encoder/src", "crates/nc-analysis/src"),
            "D4: --label-dump node and leaf tables with the RD split search on, each codec's "
            "medium and slowest, 2 rungs, 30 frames, with the planner's estimates beside the "
            "coded costs",
            "about 3 build-box min per codec-rung"),
]

POOL_AB_VALIDATION = ("the model's per-clip predicted change against one pool_ab run "
                      "(tools/dev/pool_ab.py) of the same change: none run yet")

ZERO_GATES = Target(
    name="analysis-zero-gates",
    summary="the three zero-vector gates of the analysis motion search",
    parameters=(refit_mv.STATIC, refit_mv.ONE, refit_mv.HME),
    datasets=("mv-oracle", "skip-records-h264"),
    ground_truth="the exhaustive whole-sample oracle's best vector per 16x16 block",
    objective="RD cost (SAD + SAD lambda x vector bits, H.264's cost model) over the oracle's, "
              "% per clip, against positions searched per superblock",
    form="three thresholds on the superblock's gated zero SAD, in the code's order; one "
         "position tied to static (the oracle cannot tell them apart)",
    uniform="one engine value: the analysis is shared, so no codec reason exists; rungs that "
            "judge a worst cell (zero_gate_cell) read another statistic and are not covered",
    monotone="faster rungs need gates at least as open; only H.264 medium's oracle is "
             "complete, so the ladder is not fitted (veryfast and slow oracles: see list)",
    validation=Validation(POOL_AB_VALIDATION),
    model=Model(load=refit_mv.load, fit=refit_mv.fit_gates, evaluate=refit_mv.evaluate_gates,
                shipped=refit_mv.SHIPPED_GATES, objective="% RD cost over the oracle",
                cost="positions / SB", emit=refit_mv.emit_gates, minutes=2),
)

WINDOW = Target(
    name="analysis-window",
    summary="the full-pel window's reach around the hierarchical search's result",
    parameters=("analysis.window_half_width", "analysis.window_half_height",
                "analysis.hme_range_x", "analysis.hme_range_y"),
    datasets=("mv-oracle", "skip-records-h264"),
    ground_truth="the oracle's best SAD within radius r of today's vector",
    objective="as analysis-zero-gates, against the positions a wider refinement adds",
    form="one refinement radius around today's result (report only)",
    uniform="one engine value (shared analysis)",
    monotone="radius non-increasing towards faster rungs",
    validation=Validation(POOL_AB_VALIDATION),
    model=Model(load=refit_mv.load, fit=refit_mv.fit_window, evaluate=refit_mv.evaluate_window,
                shipped=refit_mv.SHIPPED_WINDOW, objective="% RD cost over the oracle",
                cost="added positions / SB", emit=refit_mv.emit_window, minutes=2),
)

SKIP = Target(
    name="skip-accept",
    summary="the skip test's accept limits (H.264)",
    parameters=("decision.early_skip", "decision.static_skip",
                "decision.static_skip_chroma_scale", refit_skip.THRESHOLD,
                "static_test.rs:GATE_ACCEPT_BOUNDS"),
    datasets=("skip-records-h264",),
    ground_truth="the full path's coding of the same macroblock with the test off",
    objective="first-order BD offset (records' error and bits, a skip's error carried until "
              "the block is next coded) against macroblocks newly skipped",
    form="the owner's form (skip_model 'new'); one dead-zone multiple swept",
    uniform="one engine form; per-codec D1 captures still to make",
    monotone="accept limits non-decreasing towards faster rungs",
    validation=Validation("per clip, the model's predicted change of switching the test on "
                          "against the measured change of the same encodes (encode-totals "
                          "pool-on vs the test-off records), Pearson r without the dark clip",
                          measure=refit_skip.validate),
    model=Model(load=refit_skip.load, fit=refit_skip.fit, evaluate=refit_skip.evaluate,
                shipped=refit_skip.SHIPPED, objective="model dJ %",
                cost="% MBs newly skipped", emit=refit_skip.emit, minutes=3),
)

SKIP_FORCED = Target(
    name="skip-cost-forced",
    summary="the skip test's quality side from forced skips (H.264)",
    parameters=(refit_forced_skip.PARAMETER,),
    datasets=("forced-skip-h264",),
    ground_truth="the closed-loop BD-J of random separated blocks forced to the skip, per "
                 "clip and arm, regressed on the blocks' properties",
    objective="the test's new accepts priced by the measured marginal cost (cross-fitted)",
    form="additive cost per property level (forced_skip_fit MODELS 'main')",
    uniform="one engine form; other codecs need their own capture",
    monotone="accept limits non-decreasing towards faster rungs",
    validation=Validation("per clip, the cross-fitted prediction of switching the test on "
                          "against the dataset's real test-on arm, Pearson r without the dark "
                          "clip", measure=refit_forced_skip.validate),
    model=Model(load=refit_forced_skip.load, fit=refit_forced_skip.fit,
                evaluate=refit_forced_skip.evaluate, shipped=refit_forced_skip.SHIPPED,
                objective="predicted dJ %", cost="% MBs newly skipped",
                emit=refit_forced_skip.emit, minutes=1),
)

PROPAGATION = Target(
    name="propagation-forecast",
    summary="layer propagation's forecast of each base cell's reuse",
    parameters=("layers.propagation_memory", "layers.propagation_gate",
                "layer_propagation.rs:NOISE_QUANTILE", "layer_propagation.rs:GATE_MEMORY",
                "layer_propagation.rs:MIN_INTRA_PER_SAMPLE",
                "layer_propagation.rs:MIN_WARP_WEIGHT"),
    datasets=("propagation-dump",),
    ground_truth="the realised reuse of each T0 8x8 cell by the frames of the next period",
    objective="squared error of forecast against realised reuse, weighted by the J at stake "
              "(area x lambda x the cell's coded cost)",
    form="the module's own forecast with its constants as the free terms",
    uniform="one engine value; per-codec only with a check-half gain and a syntax reason",
    monotone="n/a (no rung switch); propagation strength stays class C (2-3 pool_ab values)",
    validation=Validation(POOL_AB_VALIDATION),
    needs="the D8 dump (`propagation-dump`, being made by another agent: not under "
          "/mldata/nanocodec-datasets yet). Schema it needs, one row per T0 8x8 cell per base "
          "frame, at the propagation rungs (HEVC slow, AV1 faster/slow, AV2 and VVC medium), "
          "150 frames: clip, codec, preset, rung, frame, x, y; the forecast's inputs (intra "
          "estimate, level SAD, cell vector, the frame's noise floor at NOISE_QUANTILE "
          "(layer_propagation.rs:82, 370), warp weight, the gate's history, "
          "layer_propagation.rs:169-170, 253); the forecast propagated amount; and the realised "
          "reuse: the measured propagation one period later and the share of the cell the "
          "next period's coded leaves predict from it (coded vectors and modes), with the "
          "cell's coded bits and error for the J weight. Plus per encode the stream bits and "
          "per-frame SSE (as the skip records) so a pool_ab can validate it.",
)

STRUCTURE = Target(
    name="structure-limits",
    summary="the scene-level structure limits (adaptive layering, cadence gate, static rule)",
    parameters=("layers.adaptive_max_camera_motion", "layers.adaptive_max_compensable",
                "layers.adaptive_max_static", "layers.adaptive_max_noise_residual",
                "layers.adaptive_noise_compensable", "layers.adaptive_max_camera_jitter",
                "layers.adaptive_max_repeat_share", "rate.cadence_max_camera_motion",
                "rate.cadence_max_compensable"),
    datasets=("structure-labels",),
    ground_truth="which structure (flat or layered) wins per clip window, scored",
    objective="J-weighted log-loss of the rule's choice against the winning structure",
    form="one threshold per scene statistic (one rule), the 2026-11-11 form",
    uniform="one engine value unless a codec's labels move it beyond the check-half interval",
    monotone="layering enabled from the fast end to one rung",
    validation=Validation(POOL_AB_VALIDATION),
    needs="D6 labels on today's pool: every pool clip window coded flat and L1T3 at each "
          "codec's medium and fast end, both key shares on long clips, scored per window; "
          "with the shipped encode's --rate-log (camera, compensable, static, residual sigma)",
)

LAMBDA = Target(
    name="lambda-calibration",
    summary="lambda and mode-cost calibration",
    parameters=("decision.lambda_scale", "planner.lambda_scale", "quant.trellis_lambda_scale",
                "av1.lambda_per_step_squared", "vp9.lambda_per_step_squared",
                "av2.lambda_per_step_squared", "hevc.lambda_scale", "decision.new_rate_scale",
                "decision.intra_direction_bits", "av1.intra_rate_scale",
                "av1.transform_rd_rate_scale", "av2.coeff_trim_rate_scale",
                "vp9.residual_bits_per_level"),
    datasets=("slope-records", "node-records"),
    ground_truth="the measured slope dJ/dR at the operating point; the coded bits of each "
                 "estimate",
    objective="the multiplier making lambda match the measured slope (and each estimate "
              "unbiased against coded bits), by frame type, QP and content class",
    form="one multiplier per codec base (a syntax reason), uniform tool scales",
    uniform="engine multipliers uniform; codec bases differ by their quantizer scales",
    monotone="n/a (a calibration, not a trade)",
    validation=Validation(POOL_AB_VALIDATION),
    needs="D5 slope records (QP +-1 replays, scored) and D4 estimate columns beside the coded "
          "bits in the leaf/node tables; lambda is fitted first in later runs because it "
          "moves every other fitted value",
)

#: Planner and transform-size decisions that read the analysis' SADs or the noise sigma
#: (main 83a44989e), the candidates for AV1 medium's +12 % CPU / ~2 % quality since the
#: analysis inputs changed (larger blocks and transforms chosen).
PLANNER_ANALYSIS_READERS = (
    "planner.high_8x8_cost_variance: partition_plan.rs:1158-1160 (analysis cost_variance_8x8 "
    "caps the superblock size)",
    "planner.depth_removal_min_quantizer / _qp_scale / _th_16_8 / _th_32_16: "
    "partition_plan.rs:1171-1180 and 1248-1305 (analysis me_dist at 8/16/32/64 removes depths; "
    "AV1 DEF depth_removal_min_quantizer 0.8)",
    "planner.inter_floor_motion_gate / inter_floor_sad_ratio: partition_plan.rs:701-729 "
    "(aggregated field whole vs split SAD opens the inter floor)",
    "planner.split_selector, _scale and split_selector_d_search_split_gain: "
    "partition_plan.rs:809-812, split_selector.rs:155 and 195 (search whole/split SADs; AV1 "
    "DEF scale 0.5)",
    "planner.fine_floor_residual / _motion_gain: fine_floor.rs:112-118 (analysis me_dist per "
    "superblock; AV1 DEF motion_gain 1)",
    "planner.noise_split: partition_plan.rs:591, 744 (noise map; off in every preset)",
    "av1.transform_rd_uv_max_noise_sigma: nc-av1 backend/residual.rs:347 (the frame's noise "
    "sigma gates chroma transform RD; 0.5 on AV1 fast rungs, off at medium)",
    "not an analysis reader: av1.inter_tx_split_energy (nc-av1 backend/luma_tx.rs:230 reads "
    "the prediction's SSE against lambda)",
)

PLANNER = Target(
    name="planner-cost-model",
    summary="the partition planner's cost model",
    parameters=("planner.lambda_scale", "planner.split_rate_factor", "planner.bias_base",
                "planner.bias_q_slope", "planner.bias_min", "planner.bias_max",
                "planner.dc_bits", "planner.leaf_bits", "planner.distortion_cap_per_lambda",
                "planner.intra_bias", "planner.rect_bias", "planner.high_8x8_cost_variance",
                "planner.depth_removal_qp_scale", "planner.depth_removal_th_16_8",
                "planner.depth_removal_th_32_16", "planner.split_selector_scale"),
    datasets=("node-records",),
    ground_truth="the coded cost of leaf against split for the same node",
    objective="J-weighted log-loss of the planner's leaf/split call against the coded winner, "
              "plus k x the search CPU it saves",
    form="the planner's own bias formula and selector, coefficients free",
    uniform="engine values; a codec value only with a syntax reason",
    monotone="planned depth non-increasing towards faster rungs",
    validation=Validation(POOL_AB_VALIDATION),
    needs="D4 node records with the RD split on and the planner's estimates beside the coded "
          "costs. Candidates for AV1 medium's +12 % CPU for ~2 % quality since the analysis "
          "inputs changed: " + "; ".join(PLANNER_ANALYSIS_READERS),
)

refit.register(DATASETS, [ZERO_GATES, WINDOW, SKIP, SKIP_FORCED, PROPAGATION, STRUCTURE, LAMBDA, PLANNER])
