# AV1 Faster: the speed point below AV1 Fast (av1-faster agent, 2026-11-11)

Goal (owner): `av1-faster` at least as fast as SVT-AV1 M12 (`--rtc`) while
keeping as much as possible of our quality lead. Chart reference (frozen
build, anchor x264 medium, BD-J on the PSNR-YUV / VMAF v1 / MS-SSIM score):
AV1 Fast BD-J -45.1%, Jetson 57.7 fps, x86 117.1 fps; SVT M12 -35.7%,
70.9 fps, 154.1 fps. So about -19% time on the Jetson and -24% on x86.

Worktree `~/nanocodec-data/worktrees/av1-faster`, data
`~/nanocodec-data/work/av1-faster/` (host and Jetson).

All quality numbers here are J_real on the score of b57bd4fe (equal thirds
of PSNR-YUV, VMAF v1, MS-SSIM), with the per-metric BD beside them.

## Tools (data dir)

- `scr.sh TAG ANCHOR_PARAMS CAND_PARAMS`: J_real screen, same binary both
  sides, explicit parameter files (`fast.params` = presets/av1-fast.toml,
  `p/*.params` = Fast + lever), k 0 (dCPU combined afterwards); clips
  `CLIPS` (default R6: proxy-4 + bodycam_antare_0815 +
  lowlight_bdd_00c497ae), `FRAMES` (default 60). Logs `screens/TAG.log`.
- `lg.sh` / `longgop.py`: one key, CBR, per-third PSNR-Y / PSNR-YUV
  (6:1:1), reconstruction streamed through a FIFO.
- `cg.sh BIN TAG CLIP FPS [args]`: x86 callgrind, CBR 600, `FRAMES` frames.
- `stages.py`: self-time profile grouped into encoder stages (perf report
  or callgrind_annotate).
- Jetson (`~/nanocodec-data/work/av1-faster/`): `jcbr.py BIN CONFIGS`
  (CPU ms/frame in CBR at the chart's 600 kbps rung on its three timing
  clips, core 3, warm-up + 3 interleaved rounds, median; under
  `jetson-timed.sh`), `prof.sh` (perf record), `build.sh`; host `ship.sh
  NAME [REV]` sends and builds the worktree there.

## Where AV1 Fast spends its time (CBR 600 kbps, 720p, 150 f)

Self time grouped by stage (`stages.py`; Jetson perf cycles, x86 callgrind
instructions). The variance kernels are counted under the planner.

| stage | Jetson crowd | bodycam | static | lowlight | x86 crowd | bodycam | static |
|---|---|---|---|---|---|---|---|
| CDEF (search + filter) | 12.2 | 21.4 | 7.9 | 8.0 | 13.8 | 23.7 | 8.8 |
| transform + quant | 16.7 | 15.7 | 17.8 | 19.6 | 18.9 | 18.5 | 18.6 |
| MC / prediction / recon / copies | 14.2 | 11.9 | 14.6 | 14.6 | 10.4 | 8.5 | 10.3 |
| frame / block control | 11.5 | 8.2 | 10.0 | 11.3 | 9.9 | 7.6 | 9.9 |
| planner (partition, variance) | 9.2 | 8.7 | 9.2 | 8.8 | 12.1 | 11.0 | 12.8 |
| analysis: HME + full-pel ME | 7.3 | 11.8 | 5.4 | 4.3 | 5.4 | 8.8 | 3.8 |
| decision: inter mode | 7.2 | 5.8 | 8.1 | 8.5 | 6.9 | 4.9 | 5.4 |
| residual RD: coefficient/mode rate | 5.7 | 4.1 | 7.0 | 6.3 | 7.2 | 4.8 | 9.7 |
| entropy coding | 5.1 | 5.1 | 7.6 | 6.6 | 6.2 | 6.2 | 10.2 |
| pre-analysis / still / noise / reuse | 5.7 | 4.1 | 6.5 | 6.5 | 4.1 | 3.0 | 4.5 |

Against M12 on the chart (Jetson ms/frame, fixed QP at the rung): lowlight
15.0 vs 10.1, crowd 16.9 vs 14.2, bodycam 20.6 vs 19.6. Lowlight is most
of the gap, and there the time is residual coding (transform, quantisation,
coefficient rate) rather than CDEF or search.

## Single levers on AV1 Fast: Jetson time

`jcbr.py`, CBR 600 kbps, the chart's three timing clips, 3 rounds, change of
the mean ms/frame vs av1-fast (17.8-18.0 ms, 55.6-56.1 fps, within each
session). Rates are on target (631-638 kbps incl. the key loan) except the
fixed-L1T3 arms (+2..4%).

| lever | Jetson | lever | Jetson |
|---|---|---|---|
| `decision.codec_subpel_seed_lambdas` 1 | -5.5% | `av1.cdef_local_search_period` 4 | -2.0% |
| `av1.pre_tx_skip_energy` 100 | -4.3% | `analysis` HME trio (x 8, level 1 off, skip 8) | -1.7% |
| `analysis.window` 1x0 | -3.9% | `av1.near_count` 1 | -1.6% |
| `analysis.window` 2x0 | -3.3% | `planner.depth_removal_qp_scale` 4 | -1.4% |
| `decision.codec_subpel_seed_lambdas` 0.3 | -3.3% | `decision.max_cheap_vectors` 2 | -1.4% |
| `planner.inter_min_log2` 5 | -3.3% | `decision.codec_fullpel_probe` 0 | -1.4% |
| `av1.cdef_per_superblock` 0 | -3.0% | `nonbase.av1.cdef_local_search_period` 16 | -1.3% |
| `persist.reuse` 0 | -3.0% | `av1.skip_bias_energy` 0.25 | -1.3% |
| `av1.partial_forward` 2 | -2.3% | `av1.coeff_rate_linear` 1, `cdef_search_row_step` 8 | -0.7% each |
| `av1.pre_tx_skip_energy` 60 | -2.3% | intra skip by ME distortion 5000, row step 2 | -0.4 / -0.6% |

Free of speed (< 0.5%): `partial_forward` 1, `partial_forward16_min_q` 0,
`subpel_half_only`, `subpel_quarter_needs_half_move`, `static_zero_vector`,
`av1.still_skip`, `planner.lambda_scale` 3, `rect_min_log2` 6,
`skip_bias_pct` 50, `inter_rounding_q7` 32, `transform_rd_rate_scale` 2,
`intra_gate_variance` 256.

The profile is flat, so no single lever comes close to -19%, but the levers
add up nearly linearly. Cumulative bundles (one session, same method; fast
17.83 ms, 56.1 fps):

| bundle | adds | Jetson | fps |
|---|---|---|---|
| B1 | partial forward 2, seed gate 0.3, window 2x0, CDEF search period 4 | -10.3% | 62.5 |
| B2 | + pre-tx energy 60, inter min 32x32, HME trio | -15.9% | 66.7 |
| B3 | + seed gate 1, window 1x0, frame-level CDEF | -20.5% | 70.5 |
| B4 | + fixed L1T3 + cheap disposable frames | -25.6% | 75.4 |

(B2's HME trio was later rejected on quality; see below.)

## Layers on AV1 Fast: three arms (engine CBR ratios 0.35 / 0.7)

Gate = h264-faster's (camera motion 16, compensable 1, repeat 0.25, static
0.68, jitter 2). Cheap disposable-frame levers = the engine set
(`nonbase_disposable_only` 1, half-sample-only, window half-width 1, intra
gate 1024, HME from seed).

**Long GOP first** (900 f, one key, CBR 600, PSNR-YUV per third, delta vs
flat Fast):

| arm | long_crowd_mot20_02 | long_pan_bdd_00c12bd0 |
|---|---|---|
| flat Fast (absolute) | 36.41 / 35.56 / 36.19 | 37.74 / 33.68 / 36.26 |
| (a) gated layers | -0.07 / -0.09 / -0.08 | -0.29 / -0.25 / -0.22 |
| (b) gated layers + cheap frames | -0.11 / -0.16 / -0.13 | -0.31 / -0.60 / -0.33 |

No drift (the gap does not grow over the GOP), but layering loses on both
long clips at 600 kbps, unlike H.264.

**Screens** (R6 clips, 150 f, CBR ladder, J_real k 0 vs flat Fast; Jetson
time from `jcbr.py`):

| arm | J_real | PSNR-YUV | VMAF v1 | MS-SSIM | w1% PSNR-Y | guards | Jetson |
|---|---|---|---|---|---|---|---|
| (a) gated layers | +0.2% | +2.0% | +0.1% | +0.5% | +6.8% | worst-1% | -1.2% |
| (b) gated + cheap frames | +0.4% | +2.7% | +1.0% | -0.7% | +9.4% | worst-1% (Y, V1) | -2.0% |
| (c) cheap frames on cadence non-base frames, flat | +2.5% | +2.7% | +2.5% | +2.6% | +2.8% | bodycam class, worst-1% | -2.0% |

Per clip, (a): crowd_mot20_02 +7.7%, crowd_pp22_027 -7.1%,
lowlight_bdd_00c497ae +2.4%, pan_jaad_0117 +1.6% (worst-1% PSNR-Y +22.6%),
bodycam_antare_0815 and static_cam22 flat (gated off). The metrics disagree
in sign on layering: PSNR worse, VMAF v1 about level, MS-SSIM mixed
(pan_jaad_0117 PSNR +5.5% / VMAF -4.2%; (b) lowlight PSNR +7.2% / MS-SSIM
-7.8%).

Speed: of the chart's three timing clips the gate layers only crowd_mot17_09
(lowlight_city_night is static 0.78, bodycam_bc1 has jitter 5.8), so gated
layering is worth only 1-2% on the chart. Fixed (ungated) L1T3 is worth
-8.5% (-8.7% with the cheap frames).

**Why the H.264 gate decides badly for AV1.** The gate features of the R6
clips (from the layer-gate fit, `work/layer-gate/feat`): the AV1 losers are
crowd_mot20_02 (still fraction 0.13, distance-4/1 cost ratio 1.96),
pan_jaad_0117 (camera 6.5 px/frame, still 0.19) and lowlight_bdd_00c497ae
(camera 6.2, still 0.06); the winner crowd_pp22_027 has still 0.36 and
ratio 1.47. H.264 Fast/Faster gain on moving content because their flat
streams code the base poorly; AV1 Fast's flat stream already has the SVT
QP cadence (period 4, base boost 3), CDEF and a stronger motion search, so
the better-funded T0 returns little, while a distance-4 T0 on moving content
costs prediction. AV1 wants layering only where the scene is mostly still
but not static.

## Single levers: quality

J_real k 0 vs av1-fast, R6 clips (proxy-4 + bodycam_antare_0815 +
lowlight_bdd_00c497ae), 60 f, CBR ladder. Columns are J_real / PSNR-YUV /
VMAF v1 / MS-SSIM, then Jetson time.

| lever | J_real | PSNR-YUV | VMAF v1 | MS-SSIM | Jetson |
|---|---|---|---|---|---|
| `av1.partial_forward` 2 | -0.4 | +0.1 | -0.7 | -2.0 | -2.3% |
| `decision.exact_rank_margin` 0.9 | +0.5 | +1.0 | +0.4 | +0.3 | -1.3% |
| `av1.cdef_search_row_step` 8 | +0.5 | +0.3 | +0.7 | +0.5 | -0.7% |
| `analysis.window_exit_sad_per_pixel` 2 | +0.9 | +1.0 | +0.4 | +1.4 | -1.5% |
| `av1.pre_tx_skip_energy` 60 / 100 | +1.2 / +2.3 | +1.6 / +3.1 | +0.9 / +2.2 | +1.6 / +2.2 | -2.3 / -4.3% |
| `av1.near_count` 1 (= `max_cheap_vectors` 2, identical) | +1.2 | +0.9 | +1.3 | +1.1 | -1.6% |
| `av1.coeff_rate_linear` 1 | +0.7 | +0.7 | +0.5 | +1.0 | -0.7% |
| `decision.intra_frame_skip_me_dist` 5000 | +1.3 | +0.9 | +1.3 | +1.5 | -0.4% |
| `av1.cdef_local_search_period` 4 (= nonbase period 16) | +2.0 | +1.6 | +1.3 | +2.8 | -2.0% |
| `decision.codec_subpel_seed_lambdas` 0.3 / 1 | +2.2 / +6.5 | +3.3 / +11.7 | +2.1 / +6.8 | +1.5 / +5.6 | -3.3 / -5.5% |
| `decision.distortion_row_step` 2 | +2.2 | +2.4 | +2.0 | +2.0 | -0.6% |
| `av1.chroma_skip_sad_num` 10 | +2.3 | +4.3 | +3.8 | +0.2 | -3.2% |
| `planner.depth_removal_qp_scale` 4 | +2.4 | +2.6 | +3.3 | +2.1 | -1.4% |
| `av1.skip_bias_energy` 0.25 | +2.6 | +2.3 | +2.3 | +3.0 | -1.3% |
| `analysis.window` 2x0 / 1x0 | +3.6 / +4.9 | +4.1 / +5.8 | +4.3 / +5.4 | +3.1 / +4.8 | -3.3 / -3.9% |
| `analysis.one_position_sad_per_pixel` 3 | +3.9 | +4.0 | +3.8 | +4.8 | -1.3% |
| `decision.codec_subpel_seed_lambdas_large` 1 | +4.1 | +6.6 | +4.5 | +3.7 | -3.1% |
| `decision.codec_fullpel_probe` 0 | +4.1 | +2.8 | +3.6 | +4.1 | -1.4% |
| HME trio (x 8, level 1 off, skip 8) | +5.7 | +5.8 | +5.3 | +6.6 | -1.7% |
| `planner.inter_min_log2` 5 | +7.5 | +7.0 | +11.3 | +6.3 | -3.3% |
| `av1.cdef_per_superblock` 0 | +8.1 | +11.3 | +5.2 | +14.0 | -3.0% |
| `persist.reuse` 0 | -0.3 | -0.1 | -0.4 | -0.3 | -3.0% |

`persist.reuse` 0 is not a lever: it is the static-recovery mechanism.
`decision.subpel_half_only`, `decision.skip_no_refine_lambdas` 0.5 change
nothing on AV1 (the SVT walk search ignores them).

## Bundles (cumulative): the frontier

J_real k 0 vs av1-fast on proxy-6 + lowlight_bdd_00c497ae, 150 f; Jetson
`jcbr.py` (CBR 600, mean ms) and x86 callgrind instructions (150 f, mean of
the three chart clips).

| bundle | levers | J_real | PSNR-YUV | VMAF v1 | MS-SSIM | Jetson | x86 instr |
|---|---|---|---|---|---|---|---|
| D1 | partial forward 2, pre-tx 100, seed 0.3, near 1, CDEF rows 8 | +4.0 | +8.3 | +2.7 | +1.3 | -10.0% | -7.1% |
| E1 | D1 + rank margin 0.9, window exit 2, chroma skip 10 | +10.7 | | | | -14.1% | |
| D2 | D1 + window 2x0, CDEF period 4 | +9.6 | +14.3 | +8.4 | +7.2 | -14.5% | |
| E3 | E1 + CDEF period 4, window 2x0 | +16.0 | +25.8 | +15.9 | +10.7 | -17.7% | -16.0% |
| **F1 = av1-faster** | E3 + linear coefficient rate, depth scale 4 | +18.5 | +28.8 | +19.1 | +13.1 | -18.8% | |
| F2 | F1 + seed gate 1 on blocks >= 32 | +22.9 | +36.7 | +23.3 | +17.4 | -19.5% | |

Levers interact: bundles cost more than the sum of their parts beyond about
-10% (C2, with near 1 + cheap 2 + probe 0 + depth 4 + skip energy on top
of seed 1 / window 1x0 / 32x32 minimum, was +67%). Past D1 each further 1% of
Jetson time costs about 1.5-2% J_real. PSNR loses about twice what MS-SSIM
does, in every bundle.

## av1-faster = F1 (landed 2026-11-11)

- Static recovery: passes (`static_recovery.rs` runs Default, av1-fast,
  av1-faster) after the nc-av1 fix 92fb82d0 (see av1-fast.md); before it,
  av1-faster stayed 18 dB short after a starved key.
- Long GOP (900 f, one key, CBR 600, PSNR-YUV per third, vs av1-fast):
  long_crowd_mot20_02 -1.11 / -1.20 / -1.31 dB, long_pan_bdd_00c12bd0
  -0.98 / -0.88 / -1.23. A constant loss with at most 0.2 dB of growth.
- VAL board vs SVT M12 (11 natural VAL clips, CBR ladder, full gate,
  before the recovery fix): av1-fast J_real -20.1% (PSNR-YUV -18.4, VMAF
  v1 -25.0, MS-SSIM -15.1); av1-faster **-4.6%** (PSNR-YUV **+5.2**, VMAF
  v1 -8.3, MS-SSIM -6.4: PSNR disagrees in sign). Per class (J full / low):
  bodycam -3.6 / -7.5, crowd +3.4 / -4.9, lowlight **+20.5 / +14.5**, pan
  -9.4 / -11.2, static -23.1 / -24.3.
- Jetson, the chart's method (fixed QP at the 600 kbps rung, core 3, three
  rounds, fps = 1000 / geomean ms): av1-fast 15.44 / 17.26 / 20.36 ms
  (lowlight / crowd / bodycam), 56.9 fps; av1-faster 12.63 / 14.81 / 16.12
  ms, **69.2 fps** (+21.6%). SVT M12 at chart5: 10.06 / 14.24 / 19.56 ms,
  70.9 fps. So av1-faster is 2.4% short of M12 on the Jetson: slower on
  lowlight and crowd, faster on bodycam.
- x86, the chart's method (`time-host`, paired with x264 medium, CPUs
  3/5/7, a loaded machine), speed vs x264 medium: av1-fast 1.63x,
  av1-faster 1.88x (+15%), SVT M12 2.34x. On the chart's footing about 135
  fps vs M12's 154: still 12% short on x86.

Open: lowlight (the residual-coding share is largest there, and the
pre-transform skip, chroma skip and seed gate cost it most) and PSNR-YUV
vs M12. Next steps are in the section below.

## Next steps

- Lowlight and PSNR: find which of the av1-faster cuts costs lowlight and
  PSNR-YUV most (VAL board per lever), and whether a cheaper cut elsewhere
  buys the same time back. Target: about 10% ahead of M12 at its speed.
- x86 is 12% short of M12, the Jetson 2.4%. Preset levers alone cost about
  1.5-2% J_real per 1% of time at this point, so closing the x86 gap needs
  cheaper kernels or structural cuts (CDEF is 20-24% of bodycam time on both
  platforms; the per-superblock search filters every unit once per searched
  frame, and CBR changes the luma candidate nearly every frame, which forces
  a search whatever `cdef_local_search_period` says).

## After landing: what each av1-faster lever costs on VAL (2026-11-11)

av1-faster minus one lever vs av1-faster, VAL-proxy-5 + lowlight_bdd_00ce95b0,
150 f, J_real k 0 (negative: removing the lever helps), and Jetson time of
the removal (`jcbr.py`, chart clips):

| lever removed | J_real | PSNR-YUV | VMAF v1 | MS-SSIM | crowd / lowlight | Jetson |
|---|---|---|---|---|---|---|
| chroma skip 10 | -6.3 | -11.6 | -14.5 | +3.5 | -10.7 / -7.5 | +3.2% |
| pre-tx energy 100 | -3.3 | -2.4 | -4.7 | -1.6 | -6.4 / -4.7 | +3.1% |
| seed gate 0.3 | -3.1 | -3.1 | -4.1 | -1.3 | -7.2 / -3.6 | +2.5% |
| window 2x0 | -2.9 | -2.1 | -3.6 | -2.0 | -3.5 / -4.7 | +1.9% |
| CDEF period 4 | -2.3 | -2.5 | -2.2 | -3.2 | -2.6 / -3.1 | +1.0% |
| rank margin 0.9 | -0.6 | -0.4 | -0.8 | -0.1 | | -0.5% |
| near 1 | -0.5 | -0.4 | -0.4 | -0.6 | | 0.0% |
| CDEF rows 8 | -0.5 | -0.7 | -0.6 | -0.3 | | -0.4% |
| linear rate | -0.4 | -0.1 | -0.8 | +0.1 | | +0.1% |
| window exit 2 | -0.3 | 0.0 | -1.1 | -0.1 | | -0.7% |

Chroma skip is the expensive cut: it explains most of the PSNR-YUV and
VMAF v1 deficit against M12 (both include chroma; MS-SSIM is luma only and
moves the other way). The small levers save nothing inside the bundle
(within noise one by one), but removing all of them together costs +8.2%
time (H0): they interact.

Rebuilds (vs av1-faster, same VAL set; Jetson time):

| bundle | J_real | PSNR-YUV | VMAF v1 | MS-SSIM | worst-1% Y | Jetson |
|---|---|---|---|---|---|---|
| K0: without chroma skip | | | | | | +3.4% |
| K2: K0 + gated L1T3 + cheap disposable frames + seed 0.5 | -4.6 | -7.0 | -9.8 | +0.1 | +5.3 | +1.0% |
| K3: K2 + skip-bias energy 0.25 | -3.3 | -5.9 | -10.7 | +5.1 | +3.3 | +0.8% |
| H0: core only (partial forward, pre-tx 100, seed 0.3, window 2x0) | -10.7 | -16.9 | -17.8 | -1.7 | -5.1 | +8.2% |
| H1: H0 + gated layers + cheap frames | -8.8 | -13.6 | -14.5 | -4.0 | -2.6 | +7.0% |

With preset levers alone, quality and Jetson time trade at about 1-1.5%
J_real per 1% of time around this point, so a clear 8-10% lead over M12 at
equal speed needs the exact speedups now being built (CDEF driver and
search reuse, precomputed coefficient cost tables). Plan: when they land,
spend the time on removing chroma skip first (-6.3% for +3.2%), then pre-tx
100, the seed gate and the window, in that order.

## av1-faster rebuilt (landed 2026-11-11)

The worst-1% PSNR-Y miss of K2 (+5.3%) came from the seed gate 0.5 together
with removing chroma skip, not from the layers (K4, the same without layers,
+5.0%). Adding P-frame rounding 32 and no noise-forced CDEF search won it
back and much more (K7: VAL -11.3%, proxy-6 -10.5%, no guard, +1.0% Jetson
time, but x86 lowlight +11.8% instructions). Chroma skip 7 instead of off
buys the lowlight time back:

| bundle (vs first av1-faster) | J_real VAL / proxy-6 | PSNR-YUV | VMAF v1 | MS-SSIM | w1% Y | Jetson | x86 instr |
|---|---|---|---|---|---|---|---|
| K7: no chroma skip + gated L1T3 + rounding 32 + noise sigma 0 | -11.3 / -10.5 | -14.3 / -13.8 | -16.2 / -10.2 | -3.0 / -9.1 | -2.1 / -2.5 | +1.0% | +4.0% |
| K8a: K7 + seed 0.5 | -10.2 / -9.4 | -12.9 / -11.9 | -15.4 / -9.3 | -2.2 / -8.3 | -0.9 / -0.5 | +0.1% | +2.8% |
| K9: K8a + skip-bias energy 0.25 | -8.2 / -8.4 | | | | +0.9 / +1.5 | -0.2% | |
| **K9c = av1-faster: K9 + chroma skip 7** | **-7.5 / -7.1** | -7.4 / -8.4 | -9.8 / -7.0 | -2.0 / -6.2 | +4.0 / +1.1 | **-1.9%** | **-0.4%** |

The +4.0% worst-1% PSNR-Y on VAL is one clip, bodycam_airport, at 46-51 dB
luma, giving about 0.4 dB of luma to chroma (worst 4-frame window 46.6 vs
46.7 dB at 600 kbps). Judged invisible and accepted. Long GOP (900 f, one
key, PSNR-YUV per third, vs the first av1-faster): crowd +0.22 / +0.30 /
+0.26 dB, pan +0.10 / +0.09 / +0.23, static chirla (300 kbps) +0.42 / +0.36
/ +0.34; no drift. Static recovery: the layered av1-faster recovers at the
next base frame (`av1_layered_streams_recover_at_the_next_base_frame`).
