# Early skip (early-skip agent, 2026-11-11)

Owner request: test each inter block's codec skip candidate before motion
search and candidate ranking, and code skip when its residual would quantise
to zero. Also (Mark, mid-task): make the static skip more aggressive, jointly
with it.

**Result: closed for good (owner's condition: H.264 Veryfast not clearly
faster at equal quality). The code was removed again** (it landed off in
`bf7a06a2` / `9e029421`, which hold the `early_skip.*` group,
`CodecBackend::try_early_skip` and the H.264 / HEVC hooks, if anyone revisits it). The frame-level motion
search runs before any block decision, so only the per-block decision is
skippable.

## Measurements

x86 callgrind, 30 f CBR 600 720p (crowd_mot17_09 / bodycam_bc1 /
lowlight_city_night), instructions vs the preset:

| preset | variant | crowd | bodycam | lowlight |
|---|---|---|---|---|
| H.264 Veryfast | bound 1, no vector check | -11.8% | -17.8% | -4.8% |
| H.264 Veryfast | bound 1, deviation 1 sample (shipped default) | -7.5% | -4.9% | -4.2% |
| H.264 Veryfast | bound 1, deviation 0 | -5.6% | -0.6% | -4.2% |
| H.264 Veryfast | bound 0.5, no vector check | -0.6% | +3.2% | +4.8% |
| H.264 Faster | bound 1, no vector check | -11.1% | -14.0% | -4.5% |
| default (H.264) | bound 1, no vector check | -8.0% | -4.3% | -1.8% |
| HEVC Faster | bound 1, deviation 1 | +5.2% | +3.3% | +7.3% |
| default (HEVC, 20 f) | bound 1, no vector check | +0.4% | +2.4% | -0.3% |

Long single-key runs (900 f, CBR 600, PSNR-YUV per third, H.264 Veryfast):

| variant | crowd_mot20_02 | pan_bdd_00c12bd0 | static_chirla |
|---|---|---|---|
| off | 34.23 / 33.40 / 33.86 | 34.23 / 30.39 / 33.09 | 41.21 / 42.26 / 41.54 |
| bound 1, no vector check | 33.85 / 33.15 / 33.70 | 33.60 / 29.49 / 32.34 | 41.25 / 42.27 / 41.52 |
| bound 1, deviation 1 | 34.00 / 33.26 / 33.78 | 34.05 / 30.24 / 32.85 | 41.10 / 42.32 / 41.51 |
| bound 0.5 | 34.24 / 33.39 / 33.87 | 34.19 / 30.35 / 33.07 | 41.22 / 42.28 / 41.54 |
| static skip scales 2 (early off) | 34.23 / 33.39 / 33.80 | 34.21 / 30.38 / 33.10 | 41.30 / 42.29 / 41.43 |

No creeping decay with early skip (the losses are flat); the static-scale
2 run loses 0.11 dB in chirla's last third.

Pool L1 (2026-11-11 draw, 24 clips, single point, k 0.6, dCPU -5.5%):
H.264 Veryfast + early skip (deviation 1): J_real +0.60% [-0.88, +2.62];
quality about +3.9%, class guards crowd +8.8%, lowlight +6.4%, texture
+4.0%. Stopped there (L2 would have taken 100 min on one free slot).
`static_recovery` passes with early skip on in the three H.264 fast
presets.

## Why it does not pay

- The zero test passes at coarse quantisers on blocks whose skip vector is
  only roughly right: the full decision finds a vector a few bits away that
  predicts clearly better. Bounds strict enough to keep quality (0.5, or the
  skip vector equal to the search vector) accept too few blocks to repay
  the test.
- The engine already short-cuts the same blocks cheaply: H.264 keeps a
  winning skip vector unrefined (`decision.skip_no_refine_lambdas`) and
  takes `P_Skip` straight after the 16x16 prediction; HEVC's
  `hevc.early_merge_lambdas` and the still skips do the same. HEVC's test
  (merge list, 8-tap interpolation, zero test) costs about 4.3k
  instructions per attempt against about 6k saved per hit at a 22% hit
  rate.
- The static skip's limits are already quantiser-relative (no absolute SAD
  gate, so no lowlight trap); doubling them buys time only on lowlight
  (-4.3%) and starts a small static decay.

## Exact probe (coordinator / owner follow-up, 2026-11-11)

H.264 now decides in two stages: the 4x4 SAD bounds at unit scale (a proof
of an all-zero residual; the preset's `h264.inter_zero_*_scale` widening,
3 in Fastest, is undone, which was most of the earlier quality loss)
accept at once; above `early_skip.filter_scale` times those bounds the
candidate is rejected; in between the exact test (transform, quantise and
sparse elimination at the macroblock's quantisers) decides. Accepted
blocks code nothing at the skip vector, so the remaining cost is only the
vector choice (`max_search_deviation` 1).

x86 instructions vs the preset (lowlight / crowd / bodycam):

| preset | filter 1 (proof only) | filter 2 | filter 4 (exact for 96% of attempts) |
|---|---|---|---|
| H.264 Veryfast | +3.0 / -2.5 / +3.0% | +11.3 / +0.8 / +5.8% | +20 / +29 / +32% (transform for every candidate) |
| H.264 Faster | +1.7 / -3.2 / +1.9% | +8.2 / -0.3 / +4.3% | +16 / +16 / +9% |
| default | -1.0 / -5.1 / -0.5% | -2.3 / -6.3 / -4.0% | -13 / +2.4 / -0.9% |

The exact transform costs about 5.5k instructions a macroblock (a third of
an H.264 Faster macroblock's whole budget), and a SAD filter loose enough to
send it the blocks the proof misses passes nearly all of them. Fastest and
Faster already take `P_Skip` cheaply after the 16x16 decision with widened
bounds, so a strict early test skips fewer blocks than their normal path.
Quality is near-neutral: Fastest (deviation 1, filter 4) long runs -0.0 to
-0.1 dB; Default (filter 2) crowd -0.11 / -0.06 / -0.06, pan -0.09 / -0.07
/ -0.07, chirla 0 / -0.03 / +0.07 dB. Pool L1 (2026-11-11, 24 clips, k 0.1,
dCPU -4.2%): Default filter 2 `J_real` +0.79% [+0.08, +1.64], crowd guard
+4.0%: a confident loss. Closed: no preset adopts early skip. HEVC's gate
(coordinator's point 2) was not built: its cheap merge path already takes
these blocks, and Default HEVC was neutral.

## Lean exact probe (last try, 2026-11-11)

Stage 2 rebuilt on the dispatched kernels (16x16 residual, `h264_forward_4x4`
plus `h264_quantize_4x4` per 8x8 quadrant with early exit, then
`h264_forward_quantize_chroma` per component): about 3.3k instructions per
probed macroblock (from 5.5k), plus about 1k for the skip prediction and
the two SAD passes. H.264 Veryfast, filter 2 / 4: +7.4 / -0.6 / +4.5% and
+8.4 / +0.2 / +6.0% instructions (lowlight / crowd / bodycam). Bound:
with the exact stage free, filter 4 would be about -5.6% on lowlight and
about 0 elsewhere; at the 800-instruction target about -2% on lowlight, and
filter 1 (no exact stage at all) was already +3.0 / -2.5 / +3.0%. A
dedicated SIMD `quant_all_zero` kernel therefore cannot make Fastest
clearly faster; not built, no Jetson timing or screen run.

## Not done

AV1 / VP9 / AV2 / VVC hooks (the H.264 and HEVC results gave no reason to
expect a win); Jetson timing (nothing to ship). A route that might work: a
skip test using the planner's or ranking's own measurements (no extra
prediction), with an RD comparison against the search vector's distortion
instead of the zero test.
