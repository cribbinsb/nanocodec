# VP9 Faster and Fastest: the speed points below VP9 Fast (VP9 Faster agent, 2026-11-12)

Goal (owner): VP9 `faster` at >= 1.5x VP9 Fast's speed on both platforms
(Jetson weighted ~2:1) giving up as little BD as possible (aim <= -36% BD-J
vs x264 medium), and VP9 `veryfast` at >= 2x VP9 Faster, far ahead of libvpx
VP9 rt 9 on both axes. Chart before (BD-J vs x264 medium; Jetson / x86
fps): VP9 Fast -42.5%, ~47 / ~110; libvpx rt 9 -5.7%, 47.8 / 113.

Worktree `~/nanocodec-data/worktrees/vp9-faster`, data
`~/nanocodec-data/work/vp9-faster/` (host and Jetson).

## Tools (data dir)

- `scr.sh TAG ANCHOR_PARAMS CAND_PARAMS [args]`: pool screen (same binary
  both sides, explicit parameter files; `fast.params` = presets/vp9/fast.toml,
  `p/*.params` = Fast + lever or bundle), CPU metrics backend (the GPU was
  full); `runq.sh ANCHOR TAG...` queues L1 screens at k 0.
- `cg.sh` / `cgsweep.sh BIN LEVERS PRESET` / `cgsum.py BASE TAG...`: x86
  callgrind, 60 f CBR 600 on the chart's three timing clips.
- Jetson `~/nanocodec-data/work/vp9-faster/`: `jcbr.py BIN CONFIGS 3` (CPU
  ms per frame, CBR 600, chart clips, core 3, under `jetson-timed.sh`),
  `build.sh`; host `ship.sh NAME [REV]`.
- `lg.sh TAG CLIP FPS FRAMES KBPS PARAMS...`: one key, CBR, per-third PSNR
  (`longgop.py`, HEVC Faster's with the codec from `CODEC`).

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

## Single levers on VP9 Fast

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

## Bundles (vs VP9 Fast)

| bundle | J_real (L1) | Jetson | x86 instr |
|---|---|---|---|
| **K1 = VP9 Faster** (DC intra, reuse 0, pruned intra, zero bound 3, 16x16, tx depth 0, non-base no loop filter) | **+6.6%** | **-26.1%** (60.3 fps CBR) | **-26.9%** |
| K2 = K1 + energy skip 15 | +11.3% | -28.0% | -28.5% |
| H2 (K-type with energy skip 20, tx depth 1, non-base depth 0) | +11.2% | -23.1% | |
| **Y2 = VP9 Veryfast** (K2 + 8x8, intra depth 0, intra gate 256, key variance plan, light pre-analysis, HME trio, half-sample, non-base window 1) | **+30.0%** | **-41.6%** (76 fps CBR) | **-41.7%** |
| Y6 (Y2 without energy skip, + non-base no residual RD) | +35.4% (bodycam +84%) | -42.0% | |
| Z3 / F2 / F6 (energy 40 or residual RD off) | +38 / +30 / +20% | -42 / -35 / -26% | |

Long GOP (900 f, one key, CBR 600, PSNR-YUV per third, vs VP9 Fast):
crowd_mot20_02 K2 -0.38 / -0.36 / -0.38 dB, Y5 (Y2 + non-base cuts)
-1.03 / -1.06 / -0.97; pan_bdd_00c12bd0 K2 -0.87 / -0.65 / -0.68, Y5
-2.20 / -2.18 / -1.97: constant losses, no drift (non-base frames without
the loop filter included). static_recovery passes with both presets.

## Verdict against the targets

Not reached: VP9 Faster is 1.35x Fast (target 1.5x), VP9 Veryfast 1.72x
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

## Round 2: libvpx real-time ports (2026-11-12 evening)

Two encoder levers ported from libvpx's real-time path (`vp9_pickmode.c`,
BSD; reimplemented):

- `vp9.nonrd_skip_scale` (`model_rd_for_sb_y`): an inter DCT transform
  block whose residual variance is below `scale x ac_q^2 / 64` codes no AC
  (its DC from the residual sum, `vpx_fdctNxN_1` / `vp9_xform_quant_dc`), or
  nothing when the squared mean is also below `dc_q^2 / 64`. One variance
  pass replaces residual + SAD + forward + quantize on those blocks.
- `vp9.residual_bits_per_level` (`block_yrd`): residual RD and transform
  trials price inter levels at 4 bits per unit of magnitude instead of
  walking the token trees (`coeff::cost`).

| lever | J_real (L1) | Jetson |
|---|---|---|
| nonrd skip 1 / 2 alone on VP9 Fast | +2.0 / | -5.0 / -7.2% |
| 4 bits per level alone on VP9 Fast | +3.1 | -8.0% |
| round 1 (K1) + nonrd 1 | +1.2 on K1 | -30.8% vs Fast |
| round 1 + 4 bits per level | +4.2 on K1 | -32.3% |
| **round 1 + both = VP9 Faster** | **+5.1 on K1** | **-33.3% (1.50x Fast)** |
| VP9 Veryfast + both | +4.1 on Y2 | -45.3% (Y2 -42.3%): not taken |
| VP9 Veryfast + nonrd 2, energy skip off | +11.9 | -46.8%: not taken |

VP9 Faster round 2 vs round 1 on the pool levels (2026-11-12 draw, k 0.6,
dCPU -6.5% Jetson): L1 +1.20%, L2 +0.19% [-0.45, +0.78], L3 +0.47%
[-0.04, +1.00] (n 127): AMBIGUOUS, i.e. a move along the speed line (pan
quality +9.6% the largest class). Long GOP (900 f, one key, 600 kbps, YUV
per third vs round 1): crowd_mot20_02 -0.17 / -0.13 / -0.15 dB,
pan_bdd_00c12bd0 -0.21 / -0.38 / -0.36: no drift. static_recovery passes.

VP9 Faster is now 1.50x Fast on the Jetson (target met); VP9 Veryfast stays
1.7x (Y2), short of 3x.

## Chart (refresh at a0ad39e7)

BD-J vs x264 medium; Jetson / x86 fps: VP9 Fast -42.5%, 47.0 / 114.6;
**VP9 Faster -36.5%, 69.5 / 144.8** (1.48x / 1.26x Fast); **VP9 Veryfast
-28.4%, 81.4 / 167.6** (1.73x / 1.46x Fast); libvpx rt 9 -5.7%, 47.8 /
113.0. Both are off the Pareto front: HEVC Faster (-36.0%, 93.2 / 204.9)
and AV1 Faster (-38.8%, 78.0 / 189.9) dominate them. VP9 Veryfast beats
libvpx rt 9 by 22.7 BD points at 1.70x / 1.48x its speed. Same-session x86
time vs SVT-AV1 M13: Fast 1.54x, Faster 1.32x, Fastest 1.19x.

## Round 3: exact cuts and libvpx real-time ports (2026-11-13)

P-frame profile (x86 callgrind, crowd CBR 600, 31 - 1 frames): VP9 Faster
66.5 M instructions vs HEVC Faster 43.5 M. Gaps: the intra transform search
of P-frame intra blocks with exact token costs (~12%), tree symbol paths
searched per symbol (`tree::reversed_path`, 1.9%), the forward-update
`remap` by linear search (1.6%), per-block glue in `code_residuals` /
`encode_block` (token emission ~4 M, spread thin), engine subpel bilinear
variance at 64x64 (~4 M, shared engine), the key frame (~13 P frames:
key planning `leaf_cost` 350 M).

Landed exact (streams identical): tree paths precomputed at compile time
(`Tree::new`), libvpx's forward `remap_prob`, `copy_square` block copies:
x86 -5.1% (Fast -4.8%), Jetson Fast -1.9%. Tried and dropped: the
decoder's fused inverse+add in the encoder (`vp9_inverse_add` with the
extent): +0.3% x86 instructions, no Jetson gain (the previous agent's "v7
2.6% slower" was this plus noise).

Levers (all off by default): `vp9.filter_search_rt`, `vp9.nonrd_block_test`
(round-2 screens), `vp9.inter_intra_tx_depth` (new: cap on P-frame intra
transform search; 0: quality -0.26% (better) L1, x86 -6.1%; 1: -0.48%,
-2.9%). `planner.depth_removal_qp_scale` 4 (HEVC Faster's): +0.75% for
-1.6% x86, not taken; `planner.split_rate_factor` 2: no effect on VP9.

VP9 Faster round 3 = round 2 + the three levers: L1-L3 BETTER, quality
-0.59% (n 127), Jetson 74.8 fps vs Fast 45.8 (1.63x; round 2 1.48x),
x86 instructions -40.8% vs Fast (1.69x). VP9 Veryfast gains only the exact
cuts (Jetson 82.0 fps, 1.79x Fast); `vp9.filter_search_rt` on it: L1
+0.09% quality, Jetson -1.0%, x86 -2%: not yet through L3.

Note: x86 wall times before 0c2ad202 are 12-22% slow (CLI input buffer);
re-time x86 after it.

## Round 5 close-out (2026-11-13 evening): where VP9 Veryfast stands

Landed, exact (streams identical on all six VP9 presets): one SAD pass per
inter plane block for 4x4 / 8x8 transforms coded once (bb3a432f,
VP9 Veryfast -2.64% x86 instructions, others within +0.05%) and
branch-free encoder dequantization (788e7462, -0.09% fastest .. -0.35%
faster).

x86 instructions per P frame (callgrind, (31 - 1) / 30 frames, CBR 600;
libvpx `--rt --cpu-used=9` at 790 kbps, about matched quality):

| clip | VP9 Veryfast before (morning) | VP9 Veryfast now (788e7462) | libvpx rt 9 |
|---|---|---|---|
| crowd | 56.0 M | 54.2 M | 61.0 M |
| lowlight | 40.8 M | 38.7 M | 44.4 M |
| bodycam | 59.6 M | 58.4 M | 76.8 M |
| mean | 52.1 M | 50.4 M | 60.7 M |

Remaining per-stage (mean, M per P frame): per-block residual control and
glue ~15, mode decision + sub-pel ~10, token emission and replay ~4, MC ~3,
copies ~2.7, ME ~2.5, transform + quantize + inverse ~4, pre-analysis ~1.8,
partition planning ~1, loop filter ~1.3 (libvpx's loop filter 6.5 and
planning 2.0 cost more than ours). No stage holds the 35-40% that ~2.5x
VP9 Fast would need.

Jetson (release builds, chart clips, CBR 600, binaries' commits checked):
VP9 Veryfast 84.8 fps at fafa2855 -> 84.0 fps at 788e7462 (+0.9% time),
VP9 Faster 75.6 -> 74.6 fps (+1.3%). Noise-level; the pair also spans
other agents' upstream changes, so it does not isolate these commits, but
the x86 instruction cuts do not show on the Jetson.

Why the rest of the plan cannot reach 6% on VP9 Veryfast: predicting
straight into the reconstruction can only remove the packed-prediction
copy (`copy_block_in`, ~0.8 M per P frame, 1.4%; the prediction has to
reach the reconstruction either way); coded nonzero transform blocks are
~3.6 K per P frame against ~17 K zero ones, and their cheapest piece
(dequantization) gave 0.09%.

Tried and dropped: coefficient tokens recorded per scan position instead
of per bit (recorder/replay -0.5%, but the rate estimate through the token
form stopped inlining: +1.1..3.4% overall); key-frame leaf pricing at bits
per level (key frame -3.4% instructions, +4.6% bytes); variance key
planning on VP9 Faster (L1 +1.46%, texture guard).

Conclusion: VP9 Veryfast is about 1.8x VP9 Fast on the Jetson (chart 88.0
fps) and ~17% below libvpx's fastest real-time level in x86 instructions;
libvpx has no faster regime to port, and no exact cut above 1-2% is
identified. Further speed needs either a quality trade (a coarser block /
transform regime, screened at L1-L3) or Jetson-cycle-driven work (perf on
the Jetson, not x86 instruction counts, which no longer predict its time).

## Status

Done (2026-11-13): VP9 SVC's single-layer cost, +0.55% / +0.63% ->
-0.01% (Default) / +0.10% (Fast) x86 instructions vs 5a825a5b (per-block
`BlockRefs` cache in `mode_bits`, inlined same-size prediction dispatch,
branch-free mode records). In progress: VP9 Veryfast (files: nc-vp9
`backend.rs` block path, presets/vp9/veryfast.toml). The vp9-svc-opt agent
owns SVC behaviour.

Round 4 probes (2026-11-13; L1 quality J k 0 / Jetson vs the preset):
- `vp9.intra_mode_search` 2 (libvpx real-time intra masks, luma DC/V/H,
  chroma DC): VP9 Veryfast -0.12% / -1.1% (x86 -6.2% on 31 f: its key
  frame spends ~39% in the intra search); VP9 Faster -0.77% / -0.8%.
  Both at L3 now.
- `planner.intra_plan` 1 on VP9 Faster (variance key planning; VP9 Faster's
  key frame is ~15 P frames, mostly leaf planning): +1.46%, texture guard:
  not taken. Pricing planned leaves at bits per level: key frame -3.4%
  instructions, +4.6% bytes: dropped.
- Key frame vs P frame (x86, crowd CBR 600): VP9 Veryfast 449 M vs 57 M
  (~8 P frames), VP9 Faster 851 M vs 55 M (~15).
- Jetson tools now fail loudly: `ship.sh NAME REV` builds a commit (release,
  -j1 link), and `build.sh` refuses a binary whose `--version` is not REV;
  time only after checking `bin/NAME --version`.

### VP9 Veryfast vs libvpx rt speed 9, per stage (2026-11-13)

x86 callgrind instructions per P frame ((31 - 1 frames) / 30), chart
clips, ours VP9 Veryfast at 600 kbps CBR, libvpx `--rt --cpu-used=9` at 790
kbps (about matched quality: the chart puts rt 9 ~22 BD-J points behind;
`s4/run.sh`, stage regexes in `s4/stages.md`; libvpx's static functions
land in "other").

| stage (M x86 instr / P frame) | crowd ours / rt9 | lowlight ours / rt9 | bodycam ours / rt9 | mean ours / rt9 |
|---|---|---|---|---|
| loop filter (incl. level pick) |   1.3 /   6.5 |   1.0 /   5.5 |   1.5 /   7.5 |   1.3 /   6.5 |
| entropy: tokens + bool coder |   3.7 /   3.2 |   3.4 /   2.8 |   4.2 /   3.6 |   3.8 /   3.2 |
| analysis: pyramid/pre-analysis/scene |   1.7 /   0.0 |   1.7 /   0.0 |   1.8 /   0.0 |   1.8 /   0.0 |
| ME: HME + full-pel search |   2.8 /   3.2 |   1.3 /   1.0 |   3.5 /   5.0 |   2.5 /   3.1 |
| partition planning |   1.3 /   2.1 |   0.8 /   1.0 |   0.9 /   3.0 |   1.0 /   2.0 |
| mode decision + sub-pel |  11.3 /  13.1 |   6.7 /   7.5 |  11.4 /  15.8 |   9.8 /  12.1 |
| intra prediction |   0.1 /   0.5 |   0.0 /   0.1 |   0.0 /   0.7 |   0.1 /   0.5 |
| forward transform + quant |   2.1 /   2.7 |   1.8 /   2.7 |   2.6 /   4.6 |   2.2 /   3.3 |
| inverse transform + recon |   2.0 /   0.2 |   1.2 /   0.3 |   2.4 /   0.2 |   1.9 /   0.2 |
| MC / inter prediction |   3.6 /   2.6 |   1.7 /   1.8 |   4.0 /   3.3 |   3.1 /   2.6 |
| copies / memset |   2.9 /   0.8 |   2.4 /   0.7 |   2.8 /   0.8 |   2.7 /   0.8 |
| residual coding control / block glue |  17.0 /   2.4 |  13.2 /   2.1 |  18.4 /   3.0 |  16.2 /   2.5 |
| other |   6.2 /  23.6 |   5.6 /  18.8 |   5.9 /  29.2 |   5.9 /  23.9 |
| total |  56.0 /  61.0 |  40.8 /  44.4 |  59.6 /  76.8 |  52.1 /  60.7 |

VP9 Veryfast already codes a P frame in ~15% fewer instructions than
libvpx's fastest real-time level, so libvpx has no faster regime to copy.
Ours spends 31% in the per-block residual/token glue (`code_residuals`,
`encode_block` self: per-transform-block passes, per-bit token recording
then replay), plus copies (2.7 M vs 0.8 M), pre-analysis (1.8 M, which
libvpx does not do) and mode decision (9.8 M). Our loop filter is cheaper
(1.3 M vs 6.5 M; non-base frames skip it).

Item 1 of the libvpx plan (2026-11-13): transform-block SADs from one
pass per plane block (landed bb3a432f, exact): VP9 Veryfast -2.64% x86
instructions, other presets within +0.05%. Tried and dropped: recording
coefficient tokens per scan position instead of per bit (exact) saved
only ~0.5% in the recorder/replay while the rate estimate (`coeff::cost`)
through the token form cost +1.4..3% (it stops inlining); the per-bit
recorder is not where the block glue goes. The glue is per transform
block (~650 instructions of control per 8x8 block, ~17 K blocks per
VP9 Veryfast P frame): next, item 2 (predict straight into the
reconstruction), then fewer passes for the coded (nonzero) blocks.

Ideas queued for Fastest / Faster (not yet measured):
- VP9 Faster's key frame costs ~13 P frames; its planner (`planner.intra_plan`
  2) prices every candidate leaf in `intra_leaf_cost` with forward +
  quantize + exact token cost (`coeff::cost`) on all three planes. A
  `vp9.residual_bits_per_level`-style price there (libvpx `block_yrd`) and
  luma-only leaf pricing are the obvious cuts; VP9 Veryfast already plans
  key frames by variance (`planner.intra_plan` 1).
- The engine's sub-pel search measures 64x64 blocks with bilinear
  sub-pixel variance (~4 M instructions per VP9 Faster P frame); HEVC uses
  its exact-filter codec subpel path instead (`decision.codec_subpel_*`
  has no effect on VP9).
- Token emission (`coeff::emit_tokens` through the recorder, ~4 M per P
  frame) and its per-frame replay.

Next: Fastest (1.8x of 3x): its key frame (key planning), the engine's
subpel bilinear variance on 64x64 blocks, token emission glue; L3 for
`vp9.filter_search_rt` on fastest. VP9 SVC (merged 2026-11-13): its
single-layer cost (+0.49% / +0.58%, spatial-svc.md §7.7) and the L2T1
overhead (+42% PSNR-YUV BD on 4 chart clips, vs +30.7% on Gemini's 10 pool
clips) are now part of this remit.
Next: the chart refresh of both presets (`tools/dev/chart_refresh.py
COMMIT --families nanocodec-vp9@faster,nanocodec-vp9@veryfast
--workers 3`), then the Fastest gap (per-transform-block passes of 8x8
blocks, engine decision kernels).
Note from vp9-quality (2026-11-12): VP9 Default now takes
`vp9.chroma_delta_gap_slope` 3 (J_real L3 -0.84%, no CPU cost); VP9 Fast,
-faster and -fastest pin it to 0 so their streams do not move. It is a free
quality lever for those presets too if a screen there agrees.

CHART_PLACEHOLDER

Note from vp9-svc-opt (2026-11-13): `nc-vp9` spatial paths changed. Spatial
frames are no longer error resilient: each layer keeps its own context
(`BackendSpatial::context_use`, `LayerGrids::context`), `S0` is always hidden
(`superframe.rs` `show_hidden_base`), frames take their size from a reference
(`FrameHeader::size_from_ref`), and there is a new
`FrameContext::adapted_from_coded`. Single-layer paths are unchanged
(identical streams). spatial-svc.md section 11.

## VP9 Veryfast re-tune for phone video (vp9-vf-retune, 2026-11-18)

A VC-1K diagnosis (8 random clips, PSNR BD vs x264) put most of Veryfast's
loss on phone video in two values: the 8x8 inter transform cap
(`vp9.inter_max_tx_log2` 3) and the luma energy pre-transform skip
(`vp9.pre_tx_skip_energy` 15). Veryfast now takes 16x16 (as Faster) and
energy 8. Pool screens (2026-11-18 draw, same binary, preset values as
explicit parameters), x86 callgrind (60 f CBR 300 / 800 on CTC Johnny,
KristenAndSara, ControlledBurn 720p; box):

| Candidate | L1 quality J | x86 instructions | L1 J at k 0.6 |
|---|---|---|---|
| tx 4, energy 15 | -2.52% (static class +4.45: guard) | -2.2% | |
| tx 4, energy 8 (landed) | -8.34% | +3.2% | -6.42% [-8.23, -4.72] |
| tx 4, energy 5 | -9.54% | +5.8% | -6.06% [-8.39, -3.88] |
| tx 4, energy 0 | -10.40% | +9.0% | -5.00% [-7.83, -2.46] |

Energy 0 alone: +6.8% instructions. Energy 8 then: L2 J (k 0.6) -5.22%
[-7.46, -3.89] (n 48), L3 -6.23% [-7.35, -5.06] (n 108, BETTER, no guard); final-check (L3 long window, 600 f,
keys every 10 s, n 33): quality J -3.94% [-5.43, -2.76], BETTER, no guard
(static class -0.23%, worst clips chirla_seq_024 / meva_bus +7.8%).
After it VP9 Faster costs 1.26x Veryfast's instructions (was 1.30x) and Fast
about 1.97x.
