# HEVC Faster: the speed point below HEVC Fast (HEVC Faster agent, 2026-11-11)

Goal (owner): own the BD-vs-speed Pareto front against SVT-AV1 M13
(`--rtc`). Chart reference (anchor x264 medium, BD-J on the PSNR-YUV /
VMAF v1 / MS-SSIM score): SVT M13 -33.2%, Jetson 79.2 fps, x86 170.6 fps;
HEVC Fast -43.3%, 70.3 / 142.7 fps. Stretch target: >= 85 / >= 185 fps at
BD-J <= -36%.

Worktree `~/nanocodec-data/worktrees/hevc-faster`, data
`~/nanocodec-data/work/hevc-faster/` (host and Jetson).

## Tools (data dir)

- `scr.sh TAG ANCHOR_PARAMS CAND_PARAMS`: J_real screen, same binary (`BIN`)
  both sides, explicit parameter files (`fast.params` = presets/hevc/fast.toml,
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
  AV1 Faster's, HEVC), under `jetson-timed.sh`; host `ship.sh NAME [REV]`.
- `lg.sh` / `longgop.py`: one key, CBR, per-third PSNR (as AV1 Faster's).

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

J_real k 0 vs HEVC Fast (7 clips above), Jetson `jcbr.py` (CBR 600, chart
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

Free of speed (< 0.5%): `hevc.still_skip` (since removed), `decision.static_zero_vector`,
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

**Temporal layers.** Gated L1T3 (H.264 Faster's gate): J +0.2, Jetson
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
| **B2r = HEVC Faster** | B2 + inter rounding 85 | **+10.4** | +18.4 / +16.5 / +12.9 | **-12.8%** | **-16.3%** |
| B2r + half-sample only | | +12.7 | +21.7 / +24.7 / +15.1 | -13.6% | -17.0% |
| B2 + early merge 0.06 | | +16.9 | | -14.4% | |
| B2 + early merge 0.06 + half only | | +19.7 | | -15.3% | |

Past about -10% time each further 1% costs about 1% J_real or more; the
early-merge and half-sample levers that would reach -15% cost 1.5-3x that.

## HEVC Faster = B2r

- J_real vs HEVC Fast: adopt clips +10.4% (PSNR-YUV +11.7, VMAF v1 +15.7,
  MS-SSIM +6.1, worst-1% PSNR-Y +6.6); held-out (15 clips of
  `broad_independent_v1`, every class) +10.2% (PSNR-YUV +11.3, VMAF v1 +13.7,
  MS-SSIM +6.4, worst-1% PSNR-Y +6.2; bodycam +11.2, crowd +9.0, drone
  +10.2, lowlight +10.5, pan +8.9, static +13.2): no overfit.
- Long GOP (900 f, one key, CBR 600, PSNR-YUV per third, vs HEVC Fast):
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

## Round 2 (hevc-faster2 agent, 2026-11-11 evening)

Goal: a robust margin over M13 on the Jetson (>= 85 fps) at BD-J <= -36%.
Worktree `~/nanocodec-data/worktrees/hevc-faster2`, data
`~/nanocodec-data/work/hevc-faster2/` (host and Jetson; `scr.sh` now runs
the pool levels, `runq.sh` queues them, `jcbr.py` / `prof.sh` as above).

Exact (landed, byte-identical): the low-frequency forward's exact column
pass computes only the kept outputs (9b5bb36a), and a single-level block
skips the isolated-ones shave (a4fd7d66). Together Jetson -1.7%
(13.11 -> 12.89 ms), x86 instructions -0.9%. Storing only the kept row
outputs too gained nothing on the Jetson and cost +1.9% x86 instructions.

Levers vs round 1 (pool L1 draw of 2026-11-11, 24 clips, J_real k 0 /
Jetson CPU, CBR 600 chart clips):

| lever | J_real | Jetson |
|---|---|---|
| `nonbase.hevc.pre_transform_zero_scale` 4 | -0.3 | -1.9% |
| `analysis.window_exit_sad_per_pixel` 2 | +0.6 | -0.7% |
| `hevc.max_transform_log2` 4 | +3.9 (bodycam +7.3, pan +6.8) | -4.9% |
| `nonbase.analysis.window_half_width` 1 | +1.5 | -1.4% |
| `decision.subpel_half_only` 1 | +1.8 | -0.6% |
| `planner.inter_min_log2` 5 | +2.7 (crowd +7.6, drone +7.7) | -3.3% |
| `nonbase.hevc.early_merge_lambdas` 0.1 | +3.6 | -2.8% |
| HME trio + window exit 2 + non-base window 1 | +5.2 | -3.7% |
| `nonbase.analysis.hme_from_seed` 1 + non-base window 1 | +8.6 (bodycam +23.6) | -4.2% |
| `hevc.partial_forward` 2 | | +3.3% (slower) |
| `nonbase.decision.subpel_half_only` 1 | | +0.3% |
| `analysis.mixed_motion` 0 | | -0.1% |

**Round 2 bundle** (adopted): `hevc.max_transform_log2` 4 +
`nonbase.hevc.pre_transform_zero_scale` 4: J_real +3.9% (L1), Jetson
-7.0%, x86 instructions -3.5%; long GOP constant loss, no drift.

**L1-L3 pool screen of the bundle** (2026-11-11 draw): quality J_real
+3.8% (L2+L3 pooled, n 127: PSNR-YUV +4.7, VMAF v1 +3.9, MS-SSIM +1.8,
worst-1% PSNR-Y +1.2; bodycam +7.8, pan +6.7, crowd +0.8, lowlight +1.2,
static +0.8); with the CPU change folded in (k 0.6, dCPU -5.8% = Jetson and
x86 weighted 2:1) J +0.22% [-0.60, +1.14], AMBIGUOUS: a move along the
speed-quality line, which is the Faster preset's job. Expected chart point:
BD-J about -36.5..-37%, Jetson ~87 fps.

### x86 against M13 (round 2)

Per-stage x86 instructions per frame (callgrind, 150 f, CBR 600; Faster at
dd3fcdba / M13 at the chart QP; `stagecmp.py`, now with `--auto=no`, which
had double-counted inlined source lines):

| stage | lowlight | crowd | bodycam |
|---|---|---|---|
| loop filters | 4.4 / 2.5 | 5.8 / 4.5 | 7.8 / 8.6 |
| entropy coding | 2.9 / 2.6 | 2.6 / 2.6 | 3.4 / 2.6 |
| pre-analysis | 2.7 / 0.9 | 2.7 / 0.9 | 2.5 / 0.9 |
| HME + full-pel ME | 2.0 / 1.4 | 3.7 / 2.2 | 7.8 / 4.1 |
| planner | 2.4 / 4.4 | 3.8 / 7.0 | 4.7 / 8.1 |
| forward transform + quant | 4.0 / 5.7 | 5.1 / 7.3 | 9.9 / 11.3 |
| MC / prediction | 3.6 / 1.7 | 3.5 / 3.5 | 3.8 / 3.3 |
| block / frame control | 7.1 / 0.2 | 7.9 / 0.4 | 8.7 / 0.4 |
| total | 36.9 / 26.4 | 45.0 / 39.7 | 60.6 / 51.6 |

The gap is per-block glue (`code_residual`, views and range checks,
`Grid::available`), pre-analysis and motion search. Landed, exact: deblocking
sample access checked once per edge (-1.8%; the per-sample index and slice
checks cost more than the filter) and prediction copies through
`nc_dsp::copy_square` (-1.4%). Tried, not landed: AVX2 16-bit packed staged
rows (-0.5% instructions, wall time within noise) and the fused
`Dsp::reconstruct_i32` in place of HEVC's reconstruct (+0.2%).
x86 wall (reserved cores, best of 5, 150 f CBR 600): round 1 145.2 fps,
round 1 + exact 149.8, + bundle 159.6 (M12 154, M13 171 on the chart).

## Round 3: x86 against M13 (hevc-faster-x86 agent, 2026-11-11 night)

Worktree `~/nanocodec-data/worktrees/hevc-faster-x86`, data
`~/nanocodec-data/work/hevc-faster-x86/` (`plan.py` chart argv, `cgp.sh`
callgrind of the chart's fixed-QP command, `sweep.sh` / `sum.py` lever
sweeps, `paired2.py` side-by-side wall time on CPUs 14/15 incl. against
M13, `pairlev.sh` lever wall times, `fnlines.py` per-line self cost inside
one function, `scr.sh` / `runq.sh` pool screens).

**Side by side against M13** (chart fixed-QP commands, PGO build, 12
rounds, B/A CPU time): HEVC Faster 1.073 (lowlight 1.16, crowd 1.04,
bodycam 1.02). The x86 gap is mostly lowlight. Reaching 175 fps on the
chart needs B/A <= 0.977, i.e. -9% time.

**Exact (landed, byte-identical streams)**: left/above neighbours without
z-scan addresses (split, skip and intra-mode contexts; -0.9% instructions)
and the SAD-bound zero path returning before any transform set-up (-1.7%).
Together -2.6% callgrind instructions, but paired wall time 0.997 (within
noise): on the loaded PC glue instructions are nearly free.

**Why instructions do not move wall time**: cachegrind (crowd, 40 f) shows
1.1% I1 misses (20 M per 1.8 G instructions) and 5.3% branch mispredicts.
`hevc_forward16_bounded` (16 KB of straight-line code, ~2,800
instructions per call, all executed once) has 15% of all I1 misses,
`hevc_idct16_bounded` (10 KB) 9%, `code_residual` (21 KB inlined) 8%,
`choose_inter_mode` 8%. A compact 16-point transform (HM-style
`pmaddwd` on 16-bit rows, looped) is the lead for x86 wall time; it must
reproduce the staged rows and the proven-zero bounds exactly.

**Levers on round 2** (L1 quick, 24 clips, J_real k 0; x86 callgrind
instructions; paired wall time vs head, 10 rounds):

| lever | J_real | x86 instr | x86 wall |
|---|---|---|---|
| `nonbase.hevc.sao_luma` 0 | +0.4 | -1.7% | -0.9% |
| `analysis.window_half_width` 2 | +0.6 | -1.3% | |
| `nonbase.hevc.early_merge_lambdas` 0.06 | +1.1 (ladder) | -2.2% | -0.8% |
| `hevc.partial_forward` 2 | +0.8 | -1.5% | +1.0% (slower) |
| `analysis` HME trio | +2.3 | -1.5% | |
| `nonbase.planner.inter_min_log2` 5 | +2.2 | -2.7% | -1.4% |
| `planner.inter_min_log2` 5 | +2.8 | -3.9% | -2.2% |
| `nonbase.hevc.early_merge_lambdas` 0.1 | +3.0 (ladder) | -3.9% | -1.4% |
| `nonbase.decision.codec_subpel_seed_lambdas` 1 | +3.0 | -1.1% | |
| `hevc.pre_transform_zero_scale` 4 | +3.4 | -1.3% | |
| `nonbase.hevc.deblock_inter` 0 | +4.7 | -3.9% | -1.0% |

Bundle (non-base SAO off + window 2 + non-base early merge 0.06): J_real
+1.85%, wall vs M13 1.064 (-0.9%): not adopted. Lever wall gains are about
a third of their instruction gains, so the 1.5-point BD budget buys only
~1-2% of x86 time. Closing the x86 gap needs the I-cache work above or a
cheaper lowlight residual path, not more preset levers.

## Round 4: compact forward, I-cache check (hevc-x86-r4 agent, 2026-11-11 night)

Data `~/nanocodec-data/work/hevc-x86-r4/` (`paired2.py`, `cgc.sh` cachegrind,
`cgcall.sh` callgrind with cache simulation, `fdiff.py` per-frame function
diff, `fnlines.py`).

**Landed, exact (byte-identical, Faster / Fast / Default):** the AVX2 16/32-point
bounded forward runs its staged rows on sixteen 16-bit lanes
(`txfm::avx2_forward`, as NEON and SIMD128 already did) and its exact lines
as `vpmaddwd` matrix rows in one out-of-line loop (`codec_txfm::avx2_paired`;
`Line` is now generic over the lane type so an ISA can supply its own).
16x16 forward 2766 -> 1796 instructions per call (crowd), whole encode
-0.8% instructions; paired wall time vs head 0.993 (14 rounds; noise ±3%).

**The I-cache lead does not hold.** Cachegrind total I1 misses did not move
(crowd 40 f: 20.06 M -> 20.28 M; the forward's own misses stayed ~105 per
call although it executes a third fewer instructions), and SVT M13 has
*more* I1 misses than HEVC Faster on lowlight (16.1 M vs 12.2 M, 40 f).
A paired (full matrix) 16-point inverse was tried and dropped: +55%
instructions against the bounded butterflies, misses unchanged.

**Lowlight is instructions, in P frames.** 1 frame: HEVC Faster 275 M,
M13 310 M instructions (the key frame is not the gap); P frames 27.1 vs
20.8 M per frame (1.30x, the wall ratio was 1.16x). The extra is spread
thin: `code_residual` glue 2.1 M/frame, `code_picture` 1.6, CABAC residual
writing 1.2, forward 1.0, pre-analysis 0.9, 8-tap MC 0.8 + 0.4, memcpy 0.8
(of which input read 0.2, border extension 0.16), SAO stats + apply 1.3,
variance 0.7. No single cause; the next lever is fewer coded residual
blocks / transform calls on noisy dark content, not code size.

## Round 5: x86 is memory bound (hevc-x86-r5 agent, 2026-11-12)

Data `~/nanocodec-data/work/hevc-x86-r5/` (`pcsamp.c` / `pcsamp.so`: an
LD_PRELOAD wall-clock PC sampler, 10 kHz, with top-of-stack return
addresses, since `perf` is blocked (paranoid 4); `samp.sh` runs it on CPU 14
under `host-timed.sh`, `pcsym.py` symbolises (also libc); `cgll.sh`
cachegrind with a 4 MiB last-level cache; `cgcall4.sh` + `cgcallers.py`
callgrind callers of a function by cache event; `paired2.py` now accepts
`ENV=VALUE:binary` and `CLIPS=`; `same.sh` byte-compares chart streams of
two binaries; `rus.py` user/sys time).

**Why HEVC Faster ran no faster than Fast on the x86 chart.** On the loaded
PC (and in every side-by-side run) the encoder is memory bound: two jobs
on the reserved cores run at ~1.8x the time each takes alone. Cachegrind
with a 4 MiB last level (a contended L3 share), 30 f: last-level misses
Faster lowlight 6.21 M / Fast 6.21 M / M13 5.33 M (1.17x, the lowlight wall
ratio); crowd 6.81 / 7.11 / 6.33 M (1.075x). Faster saves instructions, not
memory traffic, so paired Faster/Fast was only 0.929 (sequential runs on an
idle core show 0.80-0.88). Also: the chart's `bd-vs-speed-timing-x86.json`
in chart5 lists Fast bodycam at 6.59 ms against Faster 9.22 ms, but the same
chart binary and plan measured here give Fast 9.5 / Faster 8.2 ms, so that
Fast entry looks stale (another build or session) and should be re-timed.

**Landed, exact (4c77b2ee; reverted 2026-11-17, ffb012fdc: ordinary stores re-measured faster on Zen 3, -0.3..-0.6 %, and Zen 5, -3..-4 %):** border extension through non-temporal stores
on x86 (`nc_dsp::border_store`, `Plane::extend_borders_with`; source,
pyramid and reference pool). The borders were ~1.9 MB of stores per 720p
frame (source luma border 196) and a third of the last-level write misses.
Paired PGO vs head (10 rounds): lowlight 0.916, crowd 0.943, bodycam
0.961, geomean **0.940**. **Against M13 after it: 1.022** (lowlight 1.101,
crowd 0.991, bodycam 0.977; the same session's head measured 1.073).

**Landed, exact, after it** (paired PGO vs the previous head, 14 rounds):
the picture level store as `i16` with a 32-bit index (df5149a9; lowlight
0.951, crowd 0.978, bodycam 0.955, geomean **0.961**), and the recorded
CUs' transform units in a per-picture store instead of inline in every
slice-data item (7bd1fc01; geomean **0.989**, every clip below 1). **Against
M13 at 7bd1fc01: 0.942 and 0.939** (two 14-round runs; lowlight 1.03,
crowd 0.87, bodycam 0.92), on a less loaded PC (load ~15) than the 1.022
run (~35): the ratio depends on the load, since M13 has less memory traffic.

Jetson (`jpair.py`, core 3, CBR 600, preset HEVC Faster, 5 rounds), round 5
as a whole (325d7de1 vs 7bd1fc01; aarch64 border stores stay ordinary, so
this is the level and unit stores): lowlight 0.990, crowd 0.980, bodycam
0.996, geomean **0.989**, streams identical. Non-temporal border stores on
the A78 (`stnp`) are untried.

Per-function last-level traffic of a P frame (callgrind, 4 MiB LL, lowlight,
frames 3-32; `cgself.py`, memcpy/memset charged to callers), lines per
frame, ours / M13: total 190 k / 166 k. Ours: planner variance reads 24 k
(source + recon reference), input copy 21.6 k, reconstruction first writes
(`place_prediction`) 21.5 k, pre-analysis' even-row SADs (`sad_quads_8x8_row`)
21.3 k, border stores 32.7 k (now streamed), grid 8.7 k, downscale 4.5 k.
M13: input and picture copies 66.5 k, variance 19.5 k, padding 15.7 k,
ME SADs 8.2 k. Correction to a first reading: `sad_quads_8x8_row` is
pre-analysis (the first read of the previous source this frame), not the
motion search, whose SAD kernels miss little (~1 k lines each): the two do
not stream the same frames twice, so fusing them would gain little.
Cachegrind also models the non-temporal border stores as cached, so its
misses of the source right after ingest overstate the real ones. The grid
`Cell` (24 B) needs 32-bit CU and TU ids only for deblocking's edge tests.

Tried, not landed: `stnp` border stores on the Jetson (NEON, checkasm
passes): paired 0.999 (lowlight 1.002, crowd 0.992, bodycam 1.003; the idle
Jetson is not bandwidth bound), so aarch64 keeps ordinary stores.

Tried, not landed: reading input frames with vectored reads straight into
the picture (25,000 8 KiB `read` calls per 150 frames became ~300): paired
1.000. Reading the input costs ~0.15-0.19 s of system time per 150 frames
(page-cache copy at ~1 GB/s on the loaded PC); SVT's app maps its input
(0.06 s) but then copies it in user time, so this is not a gap.

Where time goes now (lowlight, PC samples): kernel read of the input 17%,
libc memcpy 5% (input copy, level store, SAO), CU glue (`encode_inter_cu`,
`code_residual`, `place_prediction`) 12%, CABAC syntax 5%, border stores
~5% (bandwidth), planner variance / ME SADs ~10% (first reads of source
and reference). Remaining memory ideas, each ~1%: level store as i16
(written and re-read per coded block, ~11 k lines/frame), a smaller grid
`Cell` (24 B, reset each frame). The larger one is structural: our passes
(pre-analysis, motion search, planner, coding) each stream the source and
reference luma, ~14 k more last-level read misses per frame than M13.

## Round 8: border extension and level store (hevc-faster-r8 agent, 2026-11-12)

> **Historical, removed 2026-12-03.** This section predates the one-path bundle and names what it deleted: source analysis and its switch (`analysis.recon_reference`, `ReferenceSource`, the kept source frames), row sampling (`analysis.frame_sample_rows`), even-row statistics (`analysis.preanalysis_rows`), the non-mean pyramid levels (`analysis.pyramid_downsample`), the search's own zero-vector SADs (`analysis.zero_sads_from_pre` is now the only behaviour) and the two-path scene fit. Every codec and preset now analyses against the reconstruction, whole frame, on 2x2-mean levels (docs/handoff/static-detect.md, "One path: built").

Data `~/nanocodec-data/work/hevc-faster-r8/` (`tri.py ROUNDS HEAD CAND`: the
chart's fixed-QP commands of two HEVC Faster builds and SVT M13 back to back
on one timing CPU per clip, rotated order, median per-round ratios cand/head,
head/M13, cand/M13, as `anchor_chart_timing.py time-host` pairs them;
`CAND_ARGS=` adds parameters to the candidate; `cgi.sh` callgrind
instructions of the three clips; `irself.py` per-function self instructions;
the round-5 tools as before). Noise of `tri.py`: about ±2-3% per clip at 15-25
rounds (A/A geomean 1.016), so single small changes are judged on
instructions and checked in bundles.

**Landed, exact (streams identical for HEVC, H.264, AV1, VP9, VVC presets):**

- Level store narrowing by truncation (a7ba18ca): the checked `i16` conversion
  of every stored level (every coefficient of every coded block) was ~3% of
  P-frame instructions. Instructions lowlight -3.4%, crowd -4.1%, bodycam
  -3.2%; lowlight paired 0.967.
- Deblocking edge strengths written only between units, `qPL` only where bS
  is nonzero (79d6164b): -0.2..-0.4% instructions. (A walk over the CU and
  TU edges instead of every cell was slower: 16x16 TUs make most cell edges
  TU edges.)
- Analyzer frame copies keep a one-SB luma border (64, was FINE_LIMIT + SB =
  196); full-pel candidates reaching past it are measured on a gathered 64x64
  block with clamped coordinates (4a8f4e33). Skipping the source border
  extension altogether measured -4.3% x86 (25 rounds); the border writes per
  frame (4 MiB LL cachegrind, lowlight) fell from 32.7 k to 15.8 k lines.
- Quarter pyramid level border 48 (its search reach plus a block, was 104;
  cb43262f) and half level border 32 with HME level-1 windows past it
  gathered (7e433db2).
- The three border changes together vs the two store changes (profiling
  builds, 25 rounds): lowlight 0.974, crowd 0.969, bodycam 0.950, geomean
  0.964. Jetson (`jpair.py`, 5 rounds): 1.003 (the idle A78 is not
  bandwidth bound).

**Round as a whole, PGO 91ad0e87 vs PGO 7e433db2 (`tri.py`, 25 rounds, load
~39):** lowlight 0.936, crowd 0.949, bodycam 0.928, geomean **0.938**.
Same-round time vs M13: lowlight 1.024, crowd 0.875, bodycam 0.875,
geomean **0.922** (head before the round: 0.986). The chart's own
`anchor_chart_timing.py time-host` (11 rounds, PGO 7e433db2): **0.936x M13's
time** (lowlight 1.032, crowd 0.896, bodycam 0.888), 0.326x x264 medium's.
The 0.92 goal is not robustly met; lowlight is the clip still behind M13.

**Measured, not a gap:** the input read. Our process spends 0.10-0.22 s of
system time per 150 frames in `read` (~20% of PC samples on lowlight) vs
M13's 0.04-0.06 s, but M13 maps its input and copies it in user time: a
throwaway mmap build moved 0.11 s from system to user time and was 1.003
paired. **Also measured:** even-row pre-analysis with a decimated half level
(`analysis.preanalysis_rows` 1, `analysis.pyramid_downsample` 2, H.264 Faster's
levers) on HEVC Faster: x86 0.989 (within noise), for the preset tuner.

Where lowlight still goes (4 MiB LL, last-level lines per P frame): planner
variance 23.7 k (first read of the reference), input 21.6 k, reconstruction
first writes 21.5 k, pre-analysis' previous-source SADs 19.3 k, border stores
15.8 k (recon pool 7 k). Instructions per P frame ~25 M vs M13 ~21 M, spread
thin (`code_residual` glue ~2.2 M, deblocking glue ~1.0 M, per-8x8 frame
passes: pre-analysis, noise, still, reuse, AQ ~2.5 M together).

## Next steps

- x86 is the tight side (M13 runs 1.4-1.9x fewer instructions than Fast).
  The cheap stages of M13 in the table above are the targets: candidate
  MC (exact predictions of every ranked candidate), the full-pel search,
  pre-analysis, and the block control glue.
- Gated layers with cheap disposable frames would pay on crowd and pan if
  the gate kept low-light content flat.
