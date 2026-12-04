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

## Not done yet

- switch experiments (carry-over truth) on ~30 clips; H.264 medium and AV1 veryfast arms;
  stationary support and texture-motion features (layer-gates-2's leads) are not in the
  structure log yet (only the moving share); the closed loop (export, `layers.adaptive_model`).
