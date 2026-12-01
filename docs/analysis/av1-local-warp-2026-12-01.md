# AV1 local warped motion in the encoder (2026-12-01)

Gap #2 of [tool-coverage-2026-12-01.md](tool-coverage-2026-12-01.md): libaom (good, speed 5,
lag 0) loses +3.45 % median J bits (+5.93 mean; drone +14.8, crowd +7.1) with local warp off.
Our encoder never searched it. This note records what was built, what it measured, and why it
lands **off on every rung**.

## What was built

- **One model derivation for encoder and decoder** (`crates/nc-av1/src/warp_samples.rs`):
  the neighbour sample scan (AV1 §7.10.4 `find_warp_samples`), the sample selection (libaom
  `av1_selectSamples`), the least-squares fit (nc-dsp `av1_warp_estimation`, §7.11.3.8) with
  the shear test, and the overlappable-neighbour test that decides whether `motion_mode` is
  coded. The decoder (`decoder/tile/inter.rs`) now calls the same code; each side supplies
  its mode-info grid through `WarpCell`.
- **The encoder search** (`crates/nc-av1/src/backend/local_warp.rs`): on the engine's chosen
  single-reference vector, fit the model; gates, cheapest first: block size
  (`av1.local_warp_min_log2`), the fit's corner shift from a translation
  (`av1.local_warp_min_shift`, 1/8 samples), the translational prediction's error in λ per
  8x8 (`av1.local_warp_gate`), the warped prediction's SSE saving against λ · the symbol's
  extra bits (`av1.local_warp_saving`), then a one-transform RD estimate of both
  predictions (`av1.local_warp_rd`). The warp is predicted by nc-dsp's AV1 warp filter
  (AVX2 / AVX-512 ICL / NEON tiers already there).
- **Syntax**: `enable_warped_motion`, `allow_warped_motion` and `is_motion_mode_switchable`
  when `av1.local_warp` is 1; every eligible single-reference block then codes
  `motion_mode` (or `use_obmc` 0 where no sample or a scaled reference forbids the warp).
  Scaled (held, other-size) references never warp; same-size held references warp from the
  held picture.
- **Off by default: streams identical when off** (the sequence and frame headers code the
  same bits as before).

## Correctness

- `tools/ci/landing_conformance.py --codecs av1 --param av1.local_warp=1`: 254/254 streams
  (every AV1 preset incl. L2/L3 SVC, odd sizes) bit-exact in dav1d, aomdec and ours.
- Forced-warp streams (gate, saving 0, RD off: every fit with a lower SSE warps) at 64x64,
  136x76, 320x180: recon = dav1d = aomdec; turned into 9 fuzz seeds in
  `~/nanocodec-data/fuzz/av1-warp/seeds` (`fuzz/build_seeds.py`).
- Unit tests: a zooming neighbourhood fits a 1.0625 scale; a block with no coded neighbour
  has no samples and codes no `motion_mode`.

## Measurements (the overflow build box; quality and callgrind instructions)

21 non-sealed dev-pool clips (drone 4, pan 6, crowd 4, bodycam 2, static 2, videocall 1,
lowlight 1, texture 1), first 150 frames, the benchmark's CBR ladder and conditions
(`nceval.rate_ladder`, `nceval.fairness.own_conditions`). Quality: BD-rate on PSNR-YUV
(6:1:1) of the display reconstruction (a J proxy: VMAF and MS-SSIM not scored).
Instructions: callgrind, 3 clips (pan, drone, crowd) x 60 frames at one rung; dCPU on the
shared box's wall clock was too noisy to use.

| rung | arm | BD-rate PSNR-YUV, mean (median) | instructions | score dJ + k·dCPU |
|---|---|---|---|---|
| medium | full search (defaults) | -0.76 % (-0.55) | +20.1 % | +1.8 (k 0.141) |
| medium | RD off (SSE test only) | -0.59 % (-0.33) | ~+20 % | fails |
| medium | saving 4 | -0.00 % | ~+20 % | fails |
| medium | min_shift 1, gate 4 | -0.26 % (-0.30) | +5.8 % | +0.5 |
| medium | min_shift 2, gate 4 | -0.36 % (-0.37) | +3.6 % | +0.1 |
| medium | min_shift 1, gate 8, min 16x16 | -0.16 % | +4.1 % | +0.4 |
| fast | full search | -0.82 % (-0.75) | (~+20 %, medium's) | +2.0 (k 0.152) |
| slow | full search | -0.93 % (-0.60) | (~+20 %, medium's) | +0.6 (k 0.082) |
| slow | min_shift 1, gate 4 | -0.47 % | (~+6 %, medium's) | -0.0 |

By class (medium, full): pan -1.5, lowlight -0.9, bodycam -0.7, static -0.6, crowd -0.5,
drone -0.1 (our drone clips are hovering roundabout views: little zoom or rotation).

**Why the CPU is high.** Of the instructions, the fit and scans cost about 1 % (an arm that
stops after the fit); the rest is the warped prediction of ~1,200 trials per 720p frame:
the AV1 partition search (`backend/node_trial.rs`) codes each node at several sizes and keeps
the winning coding, so the warp must be tried inside the trials. Few trials repeat (90-98 %
distinct), so a decision cache does not help. Per-trial statistics (4 clips, 291k trials,
6.1k wins, gain counted in bits by the RD estimate): halving the trials by the shift or
error gate keeps ~85 % of the gain, a third of them ~70 %.

**Why the gain is small against libaom's.** libaom refines the vector for the warp
(`av1_refine_warped_mv`) and runs it through full RD of each candidate; ours warps the
translational winner's vector and estimates luma only.

## How the reference encoders decide (read 2026-12-01)

- **SVT-AV1 v4.3 real time** (`svt_aom_sig_deriv_mode_decision_config_rtc`, our primary
  guide, M12 `--rtc`): `wm_level = 0` on every frame: no local warp at all. Its default
  (non-RTC) path uses it only up to M11, on base-layer frames only from M4 on, and with a flat
  or two-level structure (ours) only up to M6 (`enc_mode_config.c` 9137-9165). Its levels
  refine the vector under the warp (8-16 iterations) and gate by a distortion band
  (`lower_band_th`); blocks need an overlappable neighbour and at least 8 samples on each side.
- **libaom 3.15.3 real time**: off in a realtime-only build and at speed 7 and up
  (`av1_cx_iface.c`); in the non-RD path (speeds 5-6) only a `NEWMV` block whose filter
  search does not run tries it, and speed 6 (`extra_prune_warped`) turns that off. In the RD
  path `extra_prune_warped` limits it to blocks of 16x16 and below.
- **libaom good, speed 5 and up** (where the +3.45 % figure was measured): a frame-level gate,
  `prune_warped_prob_thresh` 16 of 128 at 720p (8 at 480p): the frame allows warps only while
  the share of inter blocks that chose them in recent frames of its update type (a running
  average) stays above it (`encodeframe.c` 2218-2230, 2627-2650). A `NEWMV` block refines its
  vector under the warp (`av1_refine_warped_mv`: a square or diamond of 1/4-sample steps, up to
  8 iterations, each step re-selecting samples and re-fitting, cost the warped prediction
  error); other modes warp on their own vector. Blocks with no sample skip it.

So the real-time reference we measure against spends nothing here, and the encoders that do
spend gate it per frame by its recent use and per block by mode (`NEWMV`) and size, and
refine the vector. Our search tried every single-reference block in every partition trial
with no frame gate and no refinement, which is where both the CPU and the missing gain come
from.

## Verdict and rung assignment

No arm improves the front at fast or medium (scores +0.1 to +2.0); at slow the gated arm is
at 0.0 with its CPU taken from medium's count, the only near-break-even point. By the
monotone ladder rule **`av1.local_warp` stays 0 on every rung** for now (a CPU-costing tool
could only run from slow to slower, and nothing there is shown to pay). The next screen, if
any, is the gated arm (`min_shift 1, gate 4`) at slow and slower on the sized screen (paid:
coordinator's approval with a dry-run estimate). The code
lands off (streams identical, conformance checked with it on) as the base for the next steps:

1. Base the search on the references: a frame-level gate on the recent share of warped
   blocks (libaom's 16/128 at 720p, a running average per frame type), `NEWMV` blocks only,
   16x16 and below at the fast end; then the vector refinement under the warp (libaom's
   square search, a few iterations) on the blocks that pass. Measure free (callgrind on the
   PC when it is quiet), no paid screen without the owner's go.
2. Score VMAF and MS-SSIM too (the proxy is PSNR only).

## Carry-over to other codecs

- **AV2 causal warp** (`WARP_CAUSAL`, warp extend, warp delta): our AV2 decoder derives it
  (`nc-av2/src/general/block/warp_motion.rs`, a dav2d port with AV2's own sample rules and
  model rounding); the AV2 encoder sequence header codes the tools off. The AV1 derivation
  is not shared (different sample and rounding rules, different syntax), so there is no
  code to port as is; the search structure (gates, saving test, RD confirm) carries over
  once AV1's version pays.
- **VVC affine**: explicit control-point vectors (inherited or coded), no causal fit; the
  shared idea is only the gated trial on the chosen candidate. Still refused beside the
  second reference (fixed QP -0.69 at +15-17 %), unchanged.
- H.264 / HEVC / VP9 have no warped motion.
