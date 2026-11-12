# VP9 Faster and Fastest: the speed points below VP9 Fast (vp9-faster agent, 2026-11-12)

Goal (owner): `vp9-faster` at >= 1.5x VP9 Fast's speed on both platforms
(Jetson weighted ~2:1) giving up as little BD as possible (aim <= -36% BD-J
vs x264 medium), and `vp9-fastest` at >= 2x vp9-faster, far ahead of libvpx
VP9 rt 9 on both axes. Chart before (BD-J vs x264 medium; Jetson / x86
fps): VP9 Fast -42.5%, ~47 / ~110; libvpx rt 9 -5.7%, 47.8 / 113.

Worktree `~/nanocodec-data/worktrees/vp9-faster`, data
`~/nanocodec-data/work/vp9-faster/` (host and Jetson).

## Tools (data dir)

- `scr.sh TAG ANCHOR_PARAMS CAND_PARAMS [args]`: pool screen (same binary
  both sides, explicit parameter files; `fast.params` = presets/vp9-fast.toml,
  `p/*.params` = Fast + lever or bundle), CPU metrics backend (the GPU was
  full); `runq.sh ANCHOR TAG...` queues L1 screens at k 0.
- `cg.sh` / `cgsweep.sh BIN LEVERS PRESET` / `cgsum.py BASE TAG...`: x86
  callgrind, 60 f CBR 600 on the chart's three timing clips.
- Jetson `~/nanocodec-data/work/vp9-faster/`: `jcbr.py BIN CONFIGS 3` (CPU
  ms per frame, CBR 600, chart clips, core 3, under `jetson-timed.sh`),
  `build.sh`; host `ship.sh NAME [REV]`.
- `lg.sh TAG CLIP FPS FRAMES KBPS PARAMS...`: one key, CBR, per-third PSNR
  (`longgop.py`, hevc-faster's with the codec from `CODEC`).

## Where VP9 Fast spends its time

Jetson perf (crowd, CBR 600, 150 f): the residual pipeline dominates
(`code_residuals` + `encode_block` glue 13%, forward / quantize / inverse
~25%, coefficient rate `coeff::cost` 5%), then the loop filter 5%,
memcpy/memset 5%, MC 5%, and the shared engine (analysis, planner,
decision) ~25%. x86 callgrind per P frame (crowd): 108 M instructions, 70 M
of them in `encode_block` (40 M `code_residuals`). The profile is flat: no
single lever buys more than ~6%.

## New levers (landed, off by default; every shipped preset's streams identical)

- `vp9.pre_transform_zero_scale` (HEVC's): inter residual within N x the
  zero proof's SAD bound skips the transform (1 = exact proof).
- `vp9.inter_max_tx_log2` (HEVC's `max_transform_log2`): largest inter
  transform.
- `vp9.pre_tx_skip_energy` (AV1's light-PD1 energy test): inter luma whose
  prediction SSE is below `energy x area x qindex / 100` codes no residual;
  dropped planes now also skip the residual SAD (exact).
- `vp9.inter_intra_dc_only` (HEVC / H.264 / VVC's): P-frame intra blocks
  code DC without a mode search.
- Every `vp9.*` parameter is re-read per frame (`set_frame_params`), so
  `nonbase.vp9.*` works (cross-codec frame-role overlay).
- Exact: DC-only DCT blocks add one constant without dequantizing and
  inverting the block (`ResidualBuffers::add_residual`).

## Single levers on vp9-fast

J_real quality (k 0, pool L1 of 2026-11-12, 24 clips) / Jetson CPU (`jcbr.py`)
/ x86 instructions (60 f, 3 chart clips):

| lever | J_real | Jetson | x86 |
|---|---|---|---|
| `vp9.inter_intra_dc_only` 1 | -0.6 | -2.3% | -2.9% |
| `persist.reuse` 0 | -0.2 | -1.2% | -1.0% |
| `vp9.intra_mode_search` 1 | +0.2 | -0.8% | +0.1% |
| `vp9.pre_transform_zero_scale` 3 / 4 | +0.6 / | -2.2 / -3.8% | |
| `vp9.inter_max_tx_log2` 4 | +1.9 | -4.6% | -3.7% |
| `nonbase.vp9.inter_tx_depth` 0 | +2.0 | -3.6% | |
| `vp9.inter_tx_depth` 0 / 1 | +4.8 / +2.2 | -6.2 / -2.1% | -1.6 / -0.4% |
| `nonbase.vp9.filter_level_scale` 0 | +3.4 (bodycam +10) | -4.4% | |
| `vp9.pre_tx_skip_energy` 15 / 20 / 40 | +3.1 / +4.5 / +10.7 (lowlight +8 / +12 / +28) | -3.4 / -4.9 / -8.9% | -4.1 / / -10.1% |
| `decision.intra_gate_variance` 256 | +1.7 | -1.6% | +0.4% |
| `planner.intra_plan` 1 | +1.3 | -1.0% | -0.3% |
| `vp9.residual_rd` 0 | +7.2 | -5.5% | |
| `analysis.window` 2x0 | +2.6 | -1.2% | +1.6% |
| `planner.inter_min_log2` 5 | +3.4 | -1.1% | +1.1% |
| `vp9.interp_filter` 1 (regular only) | +3.5 | -1.0% | +1.1% |
| `vp9.filter_level_scale` 0 (all frames) | | -5.9% | -3.9% |

No effect on VP9 (identical streams): `decision.codec_subpel_seed_lambdas`,
`refine_cheap_vector`, `exact_rank_margin`, `codec_fullpel_probe`,
`max_cheap_vectors` (VP9 is not on the exact-filter ranking path).
Parameter-only floor: every lever above at its cheapest together is about
-45% Jetson (1.8x) at J_real +30..+40%.

## Bundles (vs vp9-fast)

| bundle | J_real (L1) | Jetson | x86 instr |
|---|---|---|---|
| **K1 = vp9-faster** (DC intra, reuse 0, pruned intra, zero bound 3, 16x16, tx depth 0, non-base no loop filter) | **+6.6%** | **-26.1%** (60.3 fps CBR) | **-26.9%** |
| K2 = K1 + energy skip 15 | +11.3% | -28.0% | -28.5% |
| H2 (K-type with energy skip 20, tx depth 1, non-base depth 0) | +11.2% | -23.1% | |
| **Y2 = vp9-fastest** (K2 + 8x8, intra depth 0, intra gate 256, key variance plan, light pre-analysis, HME trio, half-sample, non-base window 1) | **+30.0%** | **-41.6%** (76 fps CBR) | **-41.7%** |
| Y6 (Y2 without energy skip, + non-base no residual RD) | +35.4% (bodycam +84%) | -42.0% | |
| Z3 / F2 / F6 (energy 40 or residual RD off) | +38 / +30 / +20% | -42 / -35 / -26% | |

Long GOP (900 f, one key, CBR 600, PSNR-YUV per third, vs vp9-fast):
crowd_mot20_02 K2 -0.38 / -0.36 / -0.38 dB, Y5 (Y2 + non-base cuts)
-1.03 / -1.06 / -0.97; pan_bdd_00c12bd0 K2 -0.87 / -0.65 / -0.68, Y5
-2.20 / -2.18 / -1.97: constant losses, no drift (non-base frames without
the loop filter included). static_recovery passes with both presets.

## Verdict against the targets

Not reached: vp9-faster is 1.35x Fast (target 1.5x), vp9-fastest 1.72x
Fast (target 3x). The remaining parameter levers cost more than 1% J_real
per 1% time (residual RD off, energy skip past 15, smaller blocks, filter
choice), and the profile is flat. Reaching 1.5x / 3x needs structural work
in the VP9 block path: a cheaper residual-RD rate estimate (`coeff::cost`,
5%), fewer per-transform-block passes (residual SAD, forward, quantize,
dequantize + inverse for 8x8/16x16 blocks: ~30% at Fastest), and the
engine's per-block decision (`subpel`, `variance` kernels ~10%).
Checks run: L1 pool screens only (L2/L3 skipped: the bundles are moves
along the speed line; the chart is the placement), long GOP,
static_recovery, identity of every shipped preset (levers off).

## Status (paused 2026-11-12, coordinator: decoder speed first)

Landed: 9f212c25 (levers, exact speedups, both presets, all wiring).
Not done: the chart refresh. `bd-vs-speed-builds.json` registers both
families at 9f212c25 (this WIP commit); the run was stopped in its
`measure` step (Jetson build interrupted too). Next: from this worktree,
`python3 tools/dev/chart_refresh.py 9f212c25 --families
nanocodec-vp9@vp9-faster,nanocodec-vp9@vp9-fastest` (log
`work/vp9-faster/chart1.log`), fill the chart point here, land docs/results.
After that: the structural VP9 block-path work in the verdict below (rate
estimate for residual RD, per-transform-block passes) to reach 1.5x / 3x.
