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

## Not done yet

- H.264 medium and AV1 veryfast arms;
  SAD-pattern persistence feature; the closed loop (export, `layers.adaptive_model`).
