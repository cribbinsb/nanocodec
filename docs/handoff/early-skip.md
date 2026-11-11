# Early skip (early-skip agent, 2026-11-11)

Owner request: test each inter block's codec skip candidate before motion
search and candidate ranking, and code skip when its residual would quantise
to zero. Also (Mark, mid-task): make the static skip more aggressive, jointly
with it.

**Result: no preset wins; the mechanism lands off.** `early_skip.*`
(`crates/nc-encoder/src/early_skip.rs`, `CodecBackend::try_early_skip`;
H.264 `P_Skip` and HEVC merge-candidate-0 hooks). The frame-level motion
search runs before any block decision, so only the per-block decision is
skippable.

## Measurements

x86 callgrind, 30 f CBR 600 720p (crowd_mot17_09 / bodycam_bc1 /
lowlight_city_night), instructions vs the preset:

| preset | variant | crowd | bodycam | lowlight |
|---|---|---|---|---|
| h264-fastest | bound 1, no vector check | -11.8% | -17.8% | -4.8% |
| h264-fastest | bound 1, deviation 1 sample (shipped default) | -7.5% | -4.9% | -4.2% |
| h264-fastest | bound 1, deviation 0 | -5.6% | -0.6% | -4.2% |
| h264-fastest | bound 0.5, no vector check | -0.6% | +3.2% | +4.8% |
| h264-faster | bound 1, no vector check | -11.1% | -14.0% | -4.5% |
| default (H.264) | bound 1, no vector check | -8.0% | -4.3% | -1.8% |
| hevc-faster | bound 1, deviation 1 | +5.2% | +3.3% | +7.3% |
| default (HEVC, 20 f) | bound 1, no vector check | +0.4% | +2.4% | -0.3% |

Long single-key runs (900 f, CBR 600, PSNR-YUV per third, h264-fastest):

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
h264-fastest + early skip (deviation 1): J_real +0.60% [-0.88, +2.62];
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

## Not done

AV1 / VP9 / AV2 / VVC hooks (the H.264 and HEVC results gave no reason to
expect a win); Jetson timing (nothing to ship). A route that might work: a
skip test using the planner's or ranking's own measurements (no extra
prediction), with an RD comparison against the search vector's distortion
instead of the zero test.
