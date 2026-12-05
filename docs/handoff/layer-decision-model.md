# Learned temporal-layer decision (work/layer-model, 2026-12-04)

Owner's design (2026-12-04): "fit a learned model to the temporal layers decision: record for
each GOP the RD gain/loss of 2 layers vs 1, then fit a small model." This replaces the hand
gate cascade in `structure.rs` (`AdaptiveRule`) if it wins; work/layer-gates-2 stopped with a
negative (no single statistic separates the clips where layering hurts from those where it
helps).

## Tools and data

- **Capture build (084586f00):** `nanocodec encode --structure-log FILE` (per frame: the
  adaptive rule's running averages, inheritance loss, quantizer trend, the frame's raw motion
  signal; `crates/nc-cli/src/structure_log.rs`, `TemporalStructure::trace`) and
  `layers.debug_force_{layers,from,frames}` (force the pattern of mini-GOPs starting in a frame
  span: switch experiments; measurement only). Default streams unchanged.
- **Arms (`tools/dev/layer_truth.py`, ARMS):** F forced flat (`layers.adaptive_min_quantizer=1`,
  `layers.adaptive_min_still=1`: no mini-GOP passes the rule; byte-identical to the adaptive
  stream where that stays flat), L forced L1T3 (every gate off), A adaptive as shipped (main
  06a99aa47, the repaired noisy-still gate), Aold (main before it, b382b6332), N null (F with
  `stream.encoder_info=1`: a tiny SEI perturbation, 610 of 684 streams change).
- **Encodes and scores:** `tools/dev/pool_ab.py run` (whole graded pool, 171 clips, 150 frames,
  benchmark CBR conditions, ladder 300/500/800/1200 kbps at 720p30 scaled; build box encodes,
  this PC's GPU standard scorer; every frame's bytes, PSNR-Y/U/V, VMAF v1, MS-SSIM in the score
  records). Logs and instructions: `layer_truth.py count` (this PC, 8 workers off the timing
  CCD, `perf stat -e instructions:u`; the build box cannot count: perf_event_paranoid 4). The
  logged streams are checked byte-identical to the scored ones (stream SHA-256).
- **Dataset:** `/mldata/nanocodec-datasets/layer-decision-rd-20261204/` (README there).
- **Trap (pool_ab):** a run name reused after deleting the run locally picks up the box's
  stale run directory (its encodes.jsonl) and scores the OLD streams: the first FA run scored
  F twice. Use a fresh name, or delete the box's copy too.

## Label

`tools/dev/layer_fit.py` module doc. Window = mini-GOP (frames 4w..4w+3, decision at the T0
frame 4w). Per window, L's contribution to the rung's linearised rate-equivalent gain over F:
g_w = 100 [mean over PSNR-YUV, VMAF v1, MS-SSIM(dB) of sum (Q_L - Q_F) / (N s_m) - sum (B_L -
B_F) / B_F,total], s_m the clip's local RD slope from F's ladder; cpu_w the instruction
difference share; cost c_w = -g_w + k cpu_w with k = 0.3486 (H.264 veryfast front slope), the
inclusion gate's units (negative: layering that window moves the front forward).

Validation (H.264 veryfast):
- summed g over all windows vs pool_ab's BD-J of L against F, 170 clips: Pearson 0.989, sign
  agreement 0.982 (means +2.86 linearised / +4.11 BD-J).
- MIXED policy: A's own per-window decisions applied to the open-loop labels against A's real
  BD-J (FA run): Pearson 0.955, sign agreement 0.883 on the 103 clips A changes; the open-loop
  sum over-states the real gain (-1.84 vs -1.02 % quality): about 55 % of an open-loop
  quality gain is realised (switching cost and carry-over not modelled). Switch experiments
  (`layers.debug_force_*`) not yet run.
- labels correlate across rungs of one clip (Pearson 0.53-0.71 between rungs): content
  signal, not chaos. Null (F vs N): per-window oracle -1.0 % quality, 32-frame -0.4 %.

## Bounds, H.264 veryfast (170-171 clips; score = dJ + k dCPU against always flat, %)

Real whole-clip encodes:

| policy | dJ | dCPU | score [95 % CI] |
|---|---|---|---|
| always flat | 0 | 0 | 0 |
| always L1T3 | +4.11 | -7.77 | +1.40 [-0.67, +3.35] |
| A, main 06a99aa47 (repaired gate) | -1.02 | -2.87 | -2.02 [-3.18, -0.93] |
| Aold, main b382b6332 | -0.60 [-1.54, +0.35] | not counted | |
| oracle per clip {F, L} | | | -4.15 |
| oracle per clip {F, L, A} | | | -4.24 |

Open loop (window labels; real gains about half of these, see validation):

| policy | all | bodycam | crowd | drone | lowlight | pan | static | texture | videocall |
|---|---|---|---|---|---|---|---|---|---|
| always L1T3 | +1.14 | +11.72 | -1.07 | +9.05 | +4.75 | -3.88 | +0.35 | -0.11 | +2.39 |
| A decisions | -2.46 | -0.31 | -3.21 | 0.00 | +0.81 | -5.55 | -3.94 | +0.06 | -0.89 |
| oracle per window | -14.26 | -3.38 | -13.40 | -19.21 | -7.95 | -14.08 | -26.33 | -8.00 | -10.88 |
| oracle per 32 frames | -6.68 | | | | | | | | |
| oracle, decided on the other rungs' labels | -10.15 | | | | | | | | |

## First models (held out by source family, 5 folds, open loop)

| model | per window | per 32 frames |
|---|---|---|
| A decisions (reference) | -2.46 | -1.85 |
| GBDT, all inputs | -6.95 | -3.35 |
| GBDT, content inputs only | -3.53 | -2.96 |
| logistic, all / content | -3.53 / -2.05 | -2.57 / -2.58 |

The all-inputs window GBDT leans on rate control's state (buffer fullness, key distance, QP:
top permutation importance) to predict where an open-loop label's bits fall between the two
arms; that is not a decision effect and will not transfer to the closed loop. The content-only
models lead with the still fraction (`still`, `t_still`), the static share, bits per pixel and
the spatial hint.

## Clips named by the coordinator

Real BD-J of L / A against F, and the per-window oracle's layered share:
- layering hurts, A flat (right): roundabout_c004 +11.7 / 0, otw283 +12.7 / 0,
  lowlight_pp22_093 +8.9 / 0, static_otw_homes390 +7.7 / 0.
- water texture: pool_waterfall (+6.5 / +7.9, all three variants +6.5..+11.5) and
  midnight_sun (+4.1 / +4.3): layering HURTS on the pool's water and A layers them 97 % of the
  time (static share 0.37-0.41, moving share 0.05-0.06); ducks_take_off and toddlerfountain
  (texture, -7.5 and -5.4 with L) gain. So the history clip nohsngithiang_falls gaining with
  layers does not make water a "layer" class.
- vc1k darklight: no BD-J figure (the base curve is refused by the report's rules); window
  labels say layering hurts badly (summed g -95 %), A layers it 86 %.

## Switch experiments (step 1, 2026-12-05; `tools/dev/layer_switch.py`)

Run `layer-switch-h264-vf-1` (pool_ab root): 30 pool clips (the coordinator's 10 named + a seeded
draw per class), 4 rungs, H.264 veryfast, capture build (its A stream byte-identical to main's FA3
stream). From the adaptive encoder's own state, the mini-GOPs starting in frames t..t+4n-1 are
forced flat in one stream and L1T3 in its twin (t = 24, 64, 104; n = 1 or 4 mini-GOPs); every
pair is byte-identical before t (720 of 720 checked). Label = the window label g summed over the
span, the span + M mini-GOPs, or to the end of the clip (positive: layering better; quality only,
CPU is local and comes from the open-loop label). 1,560 encodes, 2 min box + 4 min GPU.

Cheap open-loop label of the same span vs the switch label to the end of the clip (positive =
layer; darklight_1280 excluded, it dominates every mean: its forced-flat window gains 16 % in
carry-over):

| span | pearson | slope | sign agreement where abs(cheap) > 1 | per-clip pearson | realised share, policy "layer where cheap > 0" |
|---|---|---|---|---|---|
| 1 mini-GOP | +0.25 (span alone: +0.83) | +0.22 | 0.71 | +0.47 | 0.36 |
| 4 mini-GOPs | +0.35 (span alone: +0.42) | +0.43 | 0.79 | +0.64 | 0.57 |

Carry-over (switch label to the end minus the span alone), by the adaptive state at t:
- A flat, one layered mini-GOP and back: span +1.25, carry -1.14 (median -0.56), end +0.12: a
  layered excursion of one mini-GOP gives back its gain. A switching cost of about 0.5-1 point
  (a rung's whole-clip rate-equivalent %) per toggle.
- A flat, 4 layered mini-GOPs: carry -0.04 (median -0.10).
- A layered, one flat mini-GOP vs staying layered: carry -0.31 (median -0.33); 4 mini-GOPs +0.51
  (median +0.21).
- The carry is noisy (sd 3.6-3.7 per pair against means under 1).

Conclusions for training:
- Single-window labels are the wrong target: the closed-loop value of one mini-GOP is mostly
  carry-over (r 0.25). The decision unit is a run of at least 4 mini-GOPs (16 frames), where the
  cheap label keeps its sign 79 % of the time when it is large and realises about 57 % of its
  value (the earlier 55 % on A's real policy, independently).
- Train on the cheap labels summed over 4-mini-GOP blocks (25 k windows; 720 switch pairs are too
  few and too noisy to fit on), and use the switch figures as the correction: realised gain about
  0.5 x the open-loop block gain, and a hysteresis cost of about 0.5 point per toggle (the
  median single-excursion carry) when choosing the decision threshold.
- The clip-level component dominates (per-clip r 0.64 against per-pair 0.35): a slowly varying
  decision fits the truth better than a reactive one.

## Features: the search's still evidence (step 2, 2026-12-05)

`--structure-log` now also writes the full-pel search's raw evidence on the frames the
noisy-still gate samples (one in four distance-1 frames, a rotating quarter of the superblocks;
4e65f7dfa): `ev_moving` (coherently moving share), `ev_support` (stationary support),
`ev_competitive` (a non-zero winner within 8 % of the zero vector: zero loses narrowly),
`ev_isolated` (a gaining winner no neighbour corroborates: texture motion or noise matches) and
`ev_sad_gain` (the share of the textured blocks' zero-vector SAD the winners remove).
`layer_features.py` carries them forward and averages the last 4 readings (`*_avg`). Logs of
the A arm on the whole pool (684 encodes, streams identical to FA3's A by SHA-256):
`~/nanocodec-data/scratch/layer-model/logs-ev-A/A`; features
`~/nanocodec-data/scratch/layer-model/ds/features-A.parquet`. Note: main dropped the rate
log's `residual_sigma` (temporal-noise figure deleted); the feature lists no longer use it.

Truth: the clip's open-loop cost of always L1T3 against flat (171 clips, 63 where layering
helps; r 0.989 with real BD-J). Clip medians of the decision-time inputs:

- (a) the two-input rule "layer if moving > 0.05 or support > 0.17" (found on history clips by
  the gates work), applied per clip: score -1.08 (accuracy 0.60; it layers 58 of the 108 clips
  where layering hurts), against A's -2.46 open loop and the per-clip oracle -4.17. Per
  16-frame block on the running evidence: -1.13. NEGATIVE on pool truth: support > 0.17 layers
  the noisy still homes390 (support 0.54, moving 0.000) and the water clips (support 0.29). The
  cuts do not transfer from the history clips; no other pair of cuts in a grid of 12 beats -1.91.
- (b) separation: no single input has a per-clip AUC above 0.73 (support 0.726, the noisy-still
  average 0.725, competitive share 0.720, moving share 0.687, spatial hint 0.635). Held out by
  source family (5 folds, clip-level, weighted by abs(cost)): an evidence-only logistic regression
  -2.74 (accuracy 0.74), every content input -2.38; a depth-2 tree -2.83 (its first split is the
  competitive share > 0.04, then camera motion < 4.5). The water pair separates on the static
  share, not the evidence: waterfall and midnight_sun (layering hurts) 0.38-0.40, ducks and
  toddlerfountain (layering helps) 0.01-0.03, with similar evidence (support 0.27-0.44,
  competitive 0.17-0.39).
- Not built: the frame-to-frame persistence of the per-block SAD pattern. The evidence lattice
  labels a different quarter of the superblocks on each sampled frame, so persistence needs a
  per-block map kept every frame (new per-frame state and work for one log feature). It is
  deferred until the model shows a gap that this feature could close.

## Model (step 3, 2026-12-05)

Decision unit: a block of 4 mini-GOPs (step 1). Content inputs only (no QP, buffer, key
distance). Held out by source family (5 folds). "Realised" = the step-1 estimate: 0.57 x the
open-loop quality gain, the CPU term in full, +0.5 per change of decision. All against always
flat, lower is better.

H.264 veryfast (`layer_fit.py model`, `eval/learned/layer_train.py --folds`):

| policy | open loop | realised | minus A, 95 % |
|---|---|---|---|
| A (main's rule) | -2.29 | -1.15 | |
| oracle per block | -8.28 | -4.27 | |
| GBDT depth 3, 300 trees, 39 inputs, hysteresis (upper bound) | -3.31 | -1.92 | -0.76 [-1.38, -0.21] |
| GBDT depth 2, 30 trees | -3.26 | -1.74 | -0.59 [-1.12, -0.10] |
| linear (ridge) / depth 2-3 trees | | -0.8 .. -1.4 | |
| MLP 32-8, 29 inputs the structure holds, hysteresis (float) | -3.43 | -1.92 | -0.77 [-1.48, -0.15] |
| the same, int8 quantisation-aware (exported form) | | -1.88 | -0.72 [-1.39, -0.06] |

Per class (exported form minus A): videocall -3.0, texture -1.7, lowlight -1.2, crowd -0.5,
static -0.1, bodycam 0.0, drone 0.0, pan +0.4 (worse). Training the target as the realised
cost (0.57 g) instead of c did not help (-1.87). The GBDT's top inputs: the evidence moving
share, bits per pixel, the static share, the still share averaged from the key.

Other codecs (`/mldata/nanocodec-datasets/layer-decision-rd-20261204/{h264-medium,av1-veryfast}`):

| | always L1T3 (open) | A (open) | per-clip oracle (open) | network alone: realised, minus A | ONE shared network: realised, minus A |
|---|---|---|---|---|---|
| H.264 veryfast | +1.14 | -2.29 | -4.17 | -1.88, -0.72 [-1.39, -0.06] | -1.83, -0.68 [-1.16, -0.22] |
| H.264 medium | -0.06 | -2.19 | -4.05 | -1.70, -0.71 [-1.19, -0.29] | -1.73, -0.74 [-1.14, -0.38] |
| AV1 veryfast | +5.16 | +4.46 | -1.46 | -0.58, -1.50 [-2.18, -0.85] | -0.58, -1.50 [-2.14, -0.94] |

- One shared network (trained on all three, the codec not an input) matches each codec's own
  within 0.05 everywhere: the data do not say the codecs differ. That network is exported
  (`crates/nc-encoder/src/layer_model_weights.rs`).
- AV1 veryfast: main's rule loses against always flat (open loop +4.46; layering hurts on most
  pool clips: pool BD-J of L vs F +11.85 %), and the network learns to layer 21-30 % of
  blocks. Worth a separate look at why L1T3 costs so much at AV1 veryfast.

## Engine (step 4, 2026-12-05)

`layers.adaptive_model=1` (default 0): `crates/nc-encoder/src/layer_model.rs` (3f2735725 and
later). At each mini-GOP start of an adaptive, rate-controlled stream the network predicts the
cost of layering and chooses the full pattern or flat with the 0.5 hysteresis; it replaces the
gate limits (the debug force and the intra-refresh hold still win). Without rate control it
does not decide (the gates do). Inputs are read from the structure's own state (no new
measurement); the averages from the key accumulate per coded frame. The weights come from
`eval/learned/layer_train.py`, run in the dataset directory. Identity: off, streams identical
(3 pool clips, H.264 veryfast).

## Closed loop (step 4, 2026-12-05)

Judge (coordinator's steer): `tools/dev/layer_closed.py`, the whole graded pool (171 clips x 4
rungs) of M (model on) against A (main's rule), each clip's M coded by the build whose network
was trained WITHOUT the clip's source-family fold (5 builds, `layer_fold_builds.sh`,
`layer_train.py --exclude-fold K`); quality = pool_ab's BD-J, CPU = perf instructions of every
encode on the PC (counted streams checked against the scored by SHA-256), score = dJ + k dCPU,
plus each arm's layered share and structure changes per 100 mini-GOPs. About 15 min per
codec/preset, free. The 16-clip fast loops (intervals +-2..5) were dropped as the judge.
Trap: importing pool_ab puts conda's libraries first in LD_LIBRARY_PATH and the system perf
then fails ("undefined symbol XML_..."); `count` restores the caller's path.

Fast loops first (16 clips, 6bc58474d hysteresis 0.5 / 767a788a8 hysteresis 2.0): H.264
veryfast +0.22 / +0.24, H.264 medium +3.20 / -0.38, AV1 veryfast -1.45 / -1.55 (static noisy
clips toggled; otw_homes_00004 +35).

v1 (on-policy rows: features of A's and of the model's own encodes, `features-M.parquet`;
per-mini-GOP decision, hysteresis 2.0), whole pool, held out:

| | dJ | dCPU | score [95 %] | layered A / M | changes per 100 mini-GOPs A / M |
|---|---|---|---|---|---|
| H.264 veryfast | +0.61 | +0.12 | +0.66 [-0.13, +1.44] | 0.43 / 0.43 | 2.5 / 1.6 |
| H.264 medium | +2.71 | +0.83 | +2.90 [+1.57, +4.22] | 0.44 / 0.44 | 2.4 / 1.0 |
| AV1 veryfast | -3.30 | +4.44 | -0.75 [-1.64, +0.13] | 0.90 / 0.40 | 3.1 / 1.6 |

H.264 veryfast by class: static +2.65 [+1.13, +4.18] (M layers 0.52 against A's 0.19 and
changes 4.7 against 0.4 per 100), texture -0.47, pan -0.67. The open-loop labels lean towards
layering on static clips (step 1: static cheap -0.76 against real +0.02 over 4 mini-GOPs).

CPU sign: layering is cheaper (forced arms: L1T3 fewer instructions than flat on 96 % of
clips; -6.5 / -7.6 / -9.2 % for H.264 veryfast / medium / AV1 veryfast); M's higher
instructions in the fast loops came from layering less there.

v2 (9b7be5a19, slow by construction): a running mean of the predictions (weight 1/8),
hysteresis 0.5 on it, minimum dwell 4 mini-GOPs; offline 1.0-1.2 changes per 100 against A's
3.3-5.1 (`~/nanocodec-data/scratch/layer-model/slowsim2.py`); a block-16 label was no better
offline.

v2 (9b7be5a19): H.264 veryfast -0.23 [-1.06, +0.60], H.264 medium +3.59 [+2.14, +5.03]
(static +12.8), AV1 veryfast -1.80 [-2.69, -0.91].

**Bug found by the closed loop (fixed 473d03084):** the network decided before the first
observation, so it layered the key's own mini-GOP (never in its training data; the rule
requires `trend.seen`). That raises rate control's start-up quantizer (first 40 frames QP
35.7 against 34.2) and costs about 1 dB for about 100 frames: static_otw_homes432 H.264
medium 500 kbps, M = forced L1T3 with the key's mini-GOP forced layered (309,486 bytes each),
1 dB under forced L1T3 (307,568 bytes); M with the key's mini-GOP forced flat = A exactly.
Layering from the key is itself costly (a finding for rate control's start-up).

v3 (v2 + the fix; final on-policy weights 5216f3178; fold builds from the same tables):

| | dJ | dCPU | score [95 %] | layered A / M | changes per 100 A / M |
|---|---|---|---|---|---|
| H.264 veryfast (170) | -0.03 | +0.13 | +0.02 [-0.89, +0.93] | 0.43 / 0.43 | 2.5 / 1.3 |
| H.264 medium | -0.53 | +0.69 | -0.38 [-1.23, +0.47] | 0.44 / 0.44 | 2.4 / 1.1 |
| AV1 veryfast | -3.69 | +4.43 | -1.15 [-2.16, -0.13] | 0.90 / 0.37 | 3.1 / 1.2 |

By class: H.264 static still loses (veryfast +3.66, medium +2.72: M layers 0.44-0.53 against
A's 0.16-0.19) and pool_otw_homes_00168 +42..54 (layering worth -41 % there; A layers from the
first mini-GOP, M enters late through the running mean and the hysteresis); pan, lowlight,
texture and videocall gain (-1.3..-2.3). AV1: videocall -4.4, drone -5.3, lowlight -3.2,
pan +2.4.

Curve check, H.264, the 30 history clips (never fitted), cb71184eb (model on by default) paired
against 5216f3178 (the same tree, model off), candidate - main: veryfast +3.02 % [+0.73,
+5.46] (WORSE), faster -1.18, fast -0.64, medium -0.93, slow -1.26, slower +1.90, k600 families
-3.1..+3.4; none of the others significant.

Curve check, AV1 and AV2 (same pair): only the presets with an adaptive structure change
(elsewhere candidate - main is exactly 0): AV1 veryfast +1.01 [-2.22, +4.10] (k600 +3.35),
AV1 faster +0.24 (k600 -2.17), AV2 fast -0.03 (k600 -1.61), AV2 faster -2.38 [-6.80, +1.73]
(k600 -4.01): all inside noise.

Open: (1) late entry on clips where layering pays from the start (homes_00168): the running
mean starts at the first prediction and the network's early predictions (averages from the key
not yet formed) lean flat; (2) static-class bias of the open-loop labels; (3) H.264 veryfast
history clips worse.

## The network's 29 inputs (layer_train.py INPUTS = layer_model.rs `LayerModel::inputs`)

All read at a mini-GOP start from the adaptive structure's own state (no new measurement):
- history, running averages (MotionTrend, EMA weight 0.1 per observed frame, about 10
  frames): t_camera (global translation + zoom at the edge, per frame of reference distance),
  t_compensable (share of scene change MC removes; distance-1 only), t_still (still-block
  fraction), t_repeat (repeated input share), t_static (static-block share, distance-1),
  t_still_motion (noisy-still moving share, while measured), t_jitter (camera jitter);
- the last frame's raw signal: camera, compensable, still, static, still_motion;
- the search's still evidence averaged over its last 4 readings (1 frame in 4, distance-1
  frames, a rotating quarter of the superblocks, textured 8x8 blocks): ev_moving, ev_support,
  ev_competitive (non-zero winner within 8 % of zero), ev_isolated (gain without a coherent
  neighbour), ev_sad_gain (1 - sum best / sum zero SAD);
- means from the last key over every inter frame: cum_ of t_static, t_compensable, t_still,
  t_camera and the five evidence averages;
- context: bpp (rate-control target / (w h fps)), ln(pixels), fps.
- Prediction error is distance 1 only (compensable: HME quarter-level SADs, source against
  source; static: half-level change against the reference's source; evidence: full-pel
  textured 8x8 SADs). Nothing at distance 2/4; nothing normalised by quantiser or noise.
- Excluded: QP, buffer fullness, key distance, quantizer trend, level_q, bytes trend and the
  current structure (they predict where an open-loop label's bits fell between the forced
  arms; the structure enters only through the hysteresis); inheritance_loss (mostly
  unmeasured); rate log hints, r_camera_motion, r_static_fraction (not held by the structure);
  residual_sigma (deleted on main).

## Tools and how to judge a new model version

- `tools/dev/layer_truth.py` forced arms' logs/counts (`logs` box, `count` PC with perf),
  `collect` per-frame parquet; `layer_features.py LOGS/ARM DATASET JOBS.json` decision rows
  (features-ARM.parquet; ARM = A main's rule, M model on); `layer_fit.py bounds|model` labels,
  bounds, model comparisons (realised estimate); `layer_switch.py` switch experiments;
  `eval/learned/layer_train.py` the exported network (run in
  `/mldata/nanocodec-datasets/layer-decision-rd-20261204`); `layer_closed.py` the judge;
  `layer_fold_builds.sh` the fold builds.
- A new version, end to end (about 15 min per codec/preset, free):
  1. features changed: add to `--structure-log` (structure_log.rs, StructureTrace), re-log A
     (`layer_truth.py logs RUN --arm A --out DIR/A`) and M (`--param layers.adaptive_model=1`,
     out `DIR/M`) per codec/preset (RUN = layer-truth-h264-veryfast-FA3,
     layer-truth2-h264-medium-FL, layer-truth2-av1-veryfast-FL under pool_ab's root), then
     `layer_features.py` into the dataset dir; add the input to INPUTS and
     `LayerModel::inputs` in the same order.
  2. fold tables: in the dataset dir, `layer_train.py OUT/tK h264-veryfast:h264:veryfast
     h264-medium:h264:medium av1-veryfast:av1:veryfast --features A,M --exclude-fold K` for
     K = 0..4, copy each `layer_model_weights.rs` to `FOLDS/foldK.rs`.
  3. builds: `nc-remote run --data FOLDS --fetch remote-out/X -- bash -c
     "tools/dev/layer_fold_builds.sh $HOME/<FOLDS under home> remote-out/X && cargo build -q
     --profile gate -p nanocodec-cli && cp target/gate/nanocodec remote-out/X/base"`; copy
     base and fold0..4 out of remote-out and delete it.
  4. judge: `~/nanocodec-data/scratch/layer-model/closed-run.sh TAG BINDIR h264:veryfast
     h264:medium av1:veryfast` (plan + box + GPU), then `closed-count.sh TAG:h264:veryfast
     ...` (PC instruction counts, 8 workers, then the table; it treats darklight_1280's
     missing BD-J as expected). Results: `closed-TAG-C-P.json`.
  5. the shipped table: `layer_train.py` without `--exclude-fold` (add `--folds` for the
     offline held-out record), copy into crates/nc-encoder/src/layer_model_weights.rs.
- Traps: pool_ab's root has an 11 GB cap: delete finished runs' `series/pc/streams` and
  `bin` (literal paths) or the next run is refused; a run name is never reused (pool_ab's
  stale-box trap); importing pool_ab puts conda's libraries first and breaks perf
  (`layer_closed.py count` restores the path; `layer_truth.py count` does not import it); the
  box keeps `remote-out` between jobs (`layer_truth.py logs` now clears its directory first).
- Curve check of a version: a MEASUREMENT commit with `adaptive_model` 1.0 by default (made
  with commit-tree, branch work/layer-model-on, never landed) against the same tree with it
  off as `--main`: `cd eval && python3 -m nceval.curvecheck run --commit ON --main OFF
  --codec C --baseline 2026-12-02 --all --date 2026-12-04 --name NAME --json OUT`.

## Open levers (in order)

1. The temporal-distance error input (above, "Not done yet").
2. Faster entry at the stream start: pool_otw_homes_00168 (layering worth -41 %) loses
   +42..54 because the running mean is seeded by an unformed first prediction; try a plain
   mean over the first decisions, or no dwell before the first change.
3. The static-class label bias: open-loop labels lean to layering on static clips (switch
   data: static cheap -0.76 against real +0.02 over 4 mini-GOPs); H.264 static still +2.7..3.7.
4. AV1 veryfast pan +2.37 [-0.85, +5.58] (M layers 0.55 against A's 0.97).
5. Apart from the model: AV1 veryfast's rule layers 0.90 and always flat beats it (open
   loop +4.46): a gate fix may be the quick win there.

## Not done yet

- Nothing is adoptable: v3 wins only on AV1 veryfast's pool (-1.15 [-2.16, -0.13]); H.264 is
  neutral on the pool and H.264 veryfast is worse on the history clips (+3.02). The off path
  (the gate cascade) is untouched; no deletion is planned until a version adopts.
- FIRST next step (owner, 2026-12-05): the inputs hold no prediction error at temporal
  distance 2 or 4. Every error input is distance 1 (compensable: HME quarter-level SAD ratio,
  source against source; static: half-level change; evidence SAD gain: textured 8x8,
  sampled distance-1 frames), and none is normalised by the quantiser step or noise sigma.
  Layering pays where err(d=4)/err(d=1) stays small. Plan: (a) log the base/T1 frames'
  distance-4/2 best and zero SAD next to the T2 frames' distance-1 figures (free while
  layered); (c) the growth of scene-change sums over 1/2/4 accumulated frames (free); check
  whether a flat mini-GOP of an adaptive stream still holds an older picture in a non-zero
  slot, and build (b), a sparse lattice probe at distance 2/4 (one quarter-resolution older
  picture, about 58 KB at 720p), only if (a)/(c) carry signal. Normalise the error inputs by
  quantiser step and noise. Judge each with `layer_closed.py` (held out, whole pool).
- Next levers: faster entry at the stream start (a plain mean over the first decisions instead
  of a running mean seeded by an unformed prediction); the static-class label bias; and, apart
  from the model, AV1 veryfast's rule over-layering (A layers 0.90, always flat beats it).

- H.264 medium and AV1 veryfast arms;
  SAD-pattern persistence feature; the closed loop (export, `layers.adaptive_model`).

## Feature study (owner's order 2026-12-05: wide features, model ceiling; second agent)

State (keep current; scratch `~/nanocodec-data/scratch/layer-study/`, dataset
`/mldata/nanocodec-datasets/layer-decision-rd-20261204/study/`):
- **Alignment finding:** in adaptive streams the key's mini-GOP is frames 0-1 and every layered T0
  sits at frame % 4 == 2 (all L-arm encodes). layer_fit's windows 4w..4w+3 straddle two
  mini-GOPs. `tools/dev/layer_study.py` aligns: mini-GOP m = frames 4m+2..4m+5, decided after
  frame 4m+1; blocks of 4 from m = 1.
- **QP hierarchy per structure (rate logs, 2026-12-05):** flat: 3 levels, period 4 (8 in the
  first 100 frames); adaptive L1T3: T0/T1/T2 3 levels (cbr_base_step_ratio 0.35, middle 0.7);
  adaptive L1T2: only 2 levels (both T0 positions equal; base_cadence applies only to fixed
  structures); fixed L1T2 (layers.adaptive=0, count=2): 3 levels (T0 alternates ~1.6 QP).
- **Capture:** `--frame-stats` (crates/nc-cli/src/frame_stats.rs: the label records per frame,
  compact binary, dropped at once; stream identical) and `tools/dev/layer_capture.py` (box,
  reduce to ~95 per-frame columns, delete). Arms A, F, L per codec/preset:
  `scratch/layer-study/capture.sh` (resumable: re-run until no GAPS). A (H.264 veryfast)
  streams identical to the scored FA3 A streams (480 of 480 checked).
- **Source features:** `tools/dev/layer_source_features.py` (GPU, d = 1/2/4, arm-independent):
  study/source-features.parquet (171 clips).
- **Decision rows:** `layer_study.py features` (~2700 columns: e1_ distance-1 capture, ea_ all
  frames (leak-prone), src_, st_ the current inputs, rs_ rate state, hist_); labels
  `layer_study.py labels` (any arm against F). Step 2: `eval/learned/layer_study_rank.py`
  (run with `~/nanocodec-data/venv-layer-study/bin/python`: xgboost, shap, lightgbm).
- **Option arms** (layer_truth.OPTIONS: F0/F10/F20/Fns flat cadence variants, T2/T2s L1T2,
  L3w/L3s L1T3 step ratios): `scratch/layer-study/arms.sh CODEC PRESET` (pool_ab pairs
  opt-C-P-X-Y, then PC counts).
- Trap: two box jobs of one worktree share its target: a capture lost its binary while a
  pool_ab job ran (layer_capture now codes with a private copy).
- **Step 2, H.264 veryfast (2026-12-05, study/rank-h264-veryfast.csv):** best single features
  by clip AUC: coded distance-1 small-vector shares e1_mv_bin_1/2 0.80-0.83 (old best input
  0.73; borderline leak SMD 0.25-0.34, keep distance-1 versions only), structure history 0.76
  (echoes A), still_motion m32 0.75, source d=4 best-SAD concentration 0.75, residual
  concentration 0.73, step-normalised distance-1 difference trend 0.71 (top SHAP). Family
  SHAP: coded MV 0.93, source d=1/2/4 0.83, growth 0.83, current inputs 0.73,
  brightness/rate 0.56. Darkness weak alone (best dark-region noise 0.61). Main's rule:
  109 of 171 clips never switch, videocall 6.95 changes per 100 mini-GOPs (8 clips >= 10).
- Option arms runner: `scratch/layer-study/arms3.sh CODEC PRESET` (fresh run names, one
  scoring pass at a time: concurrent pool_ab scoring raced in refcache.prune (fixed) and
  evicted references).
- **Pooled step 2 (3 codecs, study/rank-pooled.csv):** signs stable across codecs and rungs.
  The structure log's still evidence (ev_*) and still_motion exist only in flat streams
  (forced L: 0 % of frames; F: 25 %); they freeze while layered, so they are leak-prone and
  the current model's strongest inputs reveal the running structure. Without them: coded
  distance-1 small-vector share 0.80-0.82 clip AUC, source d=4 error concentration 0.78,
  residual kurtosis 0.75, growth r41/lin4 0.67, bpp/difficulty 0.63-0.64, remaining current
  inputs 0.65.
- **Option arms:** `scratch/layer-study/arms4.sh` (landing priority, resume, failed names in
  failed-runs.txt) and `options-watch.sh` -> `options.sh` (collect frames-X, labels with all
  arms, `eval/learned/layer_options_bounds.py`). First: H.264 veryfast L1T2 with base step 0.35
  is worse than 0.5 by +1.57 % BD-J.
- **Option bounds, H.264 veryfast (whole-clip c vs F, per-clip oracle):** {F, L1T3} -4.05;
  {F, T2, L} -4.42; flat QP variants -2.30; all options (F0/F10/F20/Fns/T2/T2s/L) -5.95
  (upper bound: selection over 8 noisy options). Fixed: F0 +9.52, F10 +1.30, F20 -0.22,
  Fns +1.25, L1T3 +1.38, adaptive L1T2 +2.43 (2-level QP), T2s +3.24. F20 (cadence 2.0) best
  flat variant on 43 % of clips: a preset candidate, not a model output. L3w/L3s dropped
  (owner: L1T3 being replaced by L1T2); H.264 medium / AV1 option arms stopped (medium comes
  from l1t2-pool's sweep). Labels to be regenerated on the chunk-1 build.
- Stopped here (2026-12-05 ~09:00) on the coordinator's order; agents B (switch data) and D
  (ceiling, ablations) continue from study/.
