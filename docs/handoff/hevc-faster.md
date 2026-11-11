# HEVC Faster: the speed point below HEVC Fast (hevc-faster agent, 2026-11-11)

Goal (owner): own the BD-vs-speed Pareto front against SVT-AV1 M13
(`--rtc`). Chart reference (anchor x264 medium, BD-J on the PSNR-YUV /
VMAF v1 / MS-SSIM score): SVT M13 -33.2%, Jetson 79.2 fps, x86 170.6 fps;
HEVC Fast -43.3%, 70.3 / 142.7 fps. Stretch target: >= 85 / >= 185 fps at
BD-J <= -36%.

Worktree `~/nanocodec-data/worktrees/hevc-faster`, data
`~/nanocodec-data/work/hevc-faster/` (host and Jetson).

## Tools (data dir)

- `scr.sh TAG ANCHOR_PARAMS CAND_PARAMS`: J_real screen, same binary (`BIN`)
  both sides, explicit parameter files (`fast.params` = presets/hevc-fast.toml,
  `p/*.params` = Fast + lever), k 0, `--no-staged --all-stages` (no early
  stop, so every lever gets the same 7 clips: proxy-6 +
  lowlight_bdd_00c497ae, 150 f); `CLIPS=$(cat heldout.txt)` runs the 15
  held-out clips of `broad_independent_v1` (every class, 720p). `jsum.py`
  summarises (class-balanced J = (Q_full + Q_low) / 2).
- `cgsweep.sh BIN LEVERS`: x86 callgrind, 150 f CBR 600 on the chart's
  three clips, lines `name: --param ...`; `cgsum.py fast TAG...` gives the
  geomean instruction change. `stagecmp.py A B`: per-stage instructions per
  frame of two callgrind tags (also SVT-AV1).
- Jetson (`~/nanocodec-data/work/hevc-faster/`): `jcbr.py BIN CONFIGS` (as
  av1-faster's, HEVC), under `jetson-timed.sh`; host `ship.sh NAME [REV]`.
- `lg.sh` / `longgop.py`: one key, CBR, per-third PSNR (as av1-faster's).

## Where HEVC Fast spends its time, against SVT M13 (x86 callgrind)

Self instructions per frame (M), 150 f; HEVC Fast CBR 600, M13 at the
chart's fixed QP (`stagecmp.py fast m13`). Totals: lowlight 50.5 / 26.4,
crowd 54.3 / 39.7, bodycam 74.2 / 51.6 (M13 runs 1.4-1.9x fewer
instructions, but only 1.19x less x86 time on the chart).

| stage | lowlight Fast / M13 | crowd | bodycam |
|---|---|---|---|
| loop filters | 4.6 / 2.5 | 5.5 / 4.5 | 7.8 / 8.6 |
| entropy coding | 2.9 / 2.6 | 2.4 / 2.6 | 3.1 / 2.6 |
| pre-analysis | 2.6 / 0.9 | 2.6 / 0.9 | 2.3 / 0.9 |
| HME + full-pel ME | 2.0 / 1.4 | 3.7 / 2.2 | 7.8 / 4.1 |
| planner + variance kernels | 7.1 / 4.4 | 6.6 / 7.0 | 9.4 / 8.1 |
| inter mode decision | 2.2 / 1.4 | 3.1 / 2.3 | 3.9 / 1.9 |
| forward transform + quant | 7.3 / 5.7 | 6.8 / 7.3 | 11.5 / 11.3 |
| MC / prediction | 4.8 / 1.7 | 5.7 / 3.5 | 7.5 / 3.3 |
| block / frame control (SVT inlines it) | 9.2 / 0.2 | 9.4 / 0.4 | 10.6 / 0.4 |

The largest gaps are motion compensation of ranked candidates (exact 8-tap
predictions), motion search and pre-analysis; the transform stage is
already at M13's level.

## Single levers on HEVC Fast

J_real k 0 vs hevc-fast (7 clips above), Jetson `jcbr.py` (CBR 600, chart
clips, 3 rounds) and x86 callgrind instructions (geomean of the 3 clips).

| lever | J_real | crowd / pan / lowlight | Jetson | x86 |
|---|---|---|---|---|
| `hevc.sao_chroma` 0 | 0.0 | +0.2 / 0.0 / +0.2 | -1.0% | -1.6% |
| `hevc.partial_forward` 1 (new) | +0.1 | 0.0 / -0.4 / +0.1 | -0.2% | -3.2% |
| `hevc.partial_forward` 2 | -0.1 (PSNR +4.3, MS-SSIM -3.5) | | +1.9% | +2.5% |
| `decision.max_cheap_vectors` 2 | +0.3 | +0.9 / +0.7 / +0.2 | -0.9% | -0.9% |
| `decision.subpel_quarter_needs_half_move` 1 | +0.4 | +1.0 / +1.5 / +0.8 | -2.0..-2.5% | -3.6% |
| `hevc.inter_rounding` 85 | -0.5 | -0.6 / -1.9 / +0.2 | +0.4% | +1.0% |
| `hevc.key_intra_coarse` 1 | +0.7 | +0.5 / 0.0 / -0.2 | -0.4% | -0.9% |
| `decision.exact_rank_margin` 0.9 | +1.2 | +1.4 / +3.3 / +0.8 | -1.2% | -1.3% |
| `planner.depth_removal_qp_scale` 4 | +1.2 | +4.1 / +0.7 / +2.4 | -1.0% | -1.0% |
| `hevc.pre_transform_zero_scale` 3 | +2.2 | +2.4 / +6.4 / +2.6 | -2.3% | -2.4% |
| `decision.subpel_half_only` 1 | +2.9 | +5.3 / +9.0 / +2.8 | -3.9% | -5.2% |
| `analysis` HME trio (x 8, level 1 off, skip 8) | +3.7 | +1.3 / +1.4 / +8.1 | -1.4% | -1.2% |
| `analysis.window` 2x0 | +4.2 | +8.0 / +4.3 / +6.4 | -2.5% | -1.7% |
| `decision.codec_subpel_seed_lambdas` 0.3 / 1 | +4.7 / +13.2 | +9.8 / +4.6 / +5.2 | -6.5 / -8.7% | -8.3 / -10.8% |
| `hevc.max_transform_log2` 4 | +5.3 | bodycam +11.5 | -4.2% | -2.9% |
| `planner.inter_min_log2` 5 | +5.8 | +8.6 / +5.3 / +9.0 | -3.9% | -5.2% |
| `decision.codec_subpel_seed_lambdas_large` 1 | +6.5 | +14.4 / +8.7 / +8.1 | -5.7% | -6.6% |
| `hevc.column_zero_scale` 2 | +7.7 | +5.4 / +11.6 / +6.5 | -3.3% | -2.6% |
| `hevc.deblock_inter` 0 | +8.4 | bodycam +14.0 | -1.9% | -4.9% |
| `hevc.early_merge_lambdas` 0.1 / 0.2 (Fast 0.03) | +10.3 / +26.4 | bodycam +14.4 / +37.5 | -6.0 / -12.0% | -8.5% / |
| `hevc.exact_ranking` 0 (bilinear ranking; tried, removed) | -0.2 | | +1.9% | +2.1% |

Free of speed (< 0.5%): `hevc.still_skip`, `decision.static_zero_vector`,
`decision.distortion_row_step` 2, `decision.intra_gate_variance` 64,
`decision.intra_frame_skip_me_dist`, `planner.lambda_scale` 3,
`analysis.mixed_motion` 0, `analysis.hme_level1_max_variance` 1000;
`hevc.fast_forward32_columns` 1 and `hevc.tu16_chroma_concentration` 0 are
slower. Bilinear ranking (`hevc.exact_ranking` 0, built for this survey)
costs nothing in quality but is slower on both machines: the coded
prediction is computed anyway, so it was dropped again.

**Partial forward** (`hevc.partial_forward`, `HevcForwardMode::
low_frequencies`, landed off): the 32x32 inter forward computes only its
low 16x16 coefficients, and the proven-zero bound covers only those. It
dropped the reuse term's refinement of a starved key (static_recovery:
static half 32.2 vs 40.5 dB), so block-QP refinements keep every
frequency, as `av1.partial_forward` does.

**Temporal layers.** Gated L1T3 (h264-faster's gate): J +0.2, Jetson
-1.4% (crowd only), lowlight +8.0%. Fixed L1T3 with cheap disposable frames:
J +10.6, bodycam +49.7%. On the bundle, gated layers with cheap disposable
frames (`nonbase.hevc.*`, made per-frame for this: deblocking, SAO,
pre-transform zero bound, early merge, intra search) gave J -0.8 and Jetson
-1.9%, but lowlight +21.6% (vs +12.9%) and worst-1% PSNR-Y +12.5% (vs
+6.6%): not used. **Base/non-base cadence** (`nonbase.*` on the 3 of 4
non-base frames of the QP cadence): seed gate 1 there cost +6.0 for -6.2%,
worse than the global seed gate 0.3 (+4.7 for -6.5%).

## Bundles

| bundle | levers | J_real | crowd / pan / lowlight | Jetson | x86 instr |
|---|---|---|---|---|---|
| B1 | chroma SAO off, cheap 2, partial forward 2, coarse key intra, rank 0.9, depth 4, pre-tx 3, seed 0.3 | +11.0 | +19.6 / +18.4 / +13.2 | -10.5% | |
| B2 | B1 with partial forward 1 + quarter-needs-half | +12.1 | +20.9 / +19.9 / +12.9 | -12.6% | -16.6% |
| **B2r = hevc-faster** | B2 + inter rounding 85 | **+10.4** | +18.4 / +16.5 / +12.9 | **-12.8%** | **-16.3%** |
| B2r + half-sample only | | +12.7 | +21.7 / +24.7 / +15.1 | -13.6% | -17.0% |
| B2 + early merge 0.06 | | +16.9 | | -14.4% | |
| B2 + early merge 0.06 + half only | | +19.7 | | -15.3% | |

Past about -10% time each further 1% costs about 1% J_real or more; the
early-merge and half-sample levers that would reach -15% cost 1.5-3x that.

## hevc-faster = B2r

- J_real vs hevc-fast: adopt clips +10.4% (PSNR-YUV +11.7, VMAF v1 +15.7,
  MS-SSIM +6.1, worst-1% PSNR-Y +6.6); held-out (15 clips of
  `broad_independent_v1`, every class) +10.2% (PSNR-YUV +11.3, VMAF v1 +13.7,
  MS-SSIM +6.4, worst-1% PSNR-Y +6.2; bodycam +11.2, crowd +9.0, drone
  +10.2, lowlight +10.5, pan +8.9, static +13.2): no overfit.
- Long GOP (900 f, one key, CBR 600, PSNR-YUV per third, vs hevc-fast):
  long_crowd_mot20_02 -0.70 / -0.74 / -0.76 dB, long_pan_bdd_00c12bd0 -0.52
  / -0.51 / -0.61: a constant loss, no drift.
- Static recovery: passes (`hevc_presets_recover` runs it).
- Jetson (`jcbr.py`, CBR 600, chart clips): 13.27 vs 15.20 ms, -12.7%.
- Expected chart point (from the screens: BD-J of Fast x 1.104, Fast's fps
  over the CBR time change): about -37% BD-J, ~80 fps Jetson, ~170 fps x86.
  Measured on the chart (refresh at 545ce34f): **BD-J -38.8%, Jetson 81.2 fps,
  x86 160.0 fps** (M13 -33.2% / 79.2 / 170.6; HEVC Faster vs M13 BD-J
  -10.6%). Jetson lowlight / crowd / bodycam 10.30 / 11.57 / 15.70 ms
  (Fast 12.01 / 13.49 / 17.76); x86 5.56 / 6.53 / 6.72 ms (Fast 5.86 /
  6.88 / 8.54): x86 lowlight and crowd gained only 5% against the -16%
  callgrind predicted, so x86 wall time stays 6% short of M13.

## Next steps

- x86 is the tight side (M13 runs 1.4-1.9x fewer instructions than Fast).
  The cheap stages of M13 in the table above are the targets: candidate
  MC (exact predictions of every ranked candidate), the full-pel search,
  pre-analysis, and the block control glue.
- Gated layers with cheap disposable frames would pay on crowd and pan if
  the gate kept low-light content flat.
