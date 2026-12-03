# H.264 Fastest: the speed point below Faster (H.264 Veryfast agent, 2026-11-11)

> Removed 2026-12-03 (dormant-parameter clean-up, `docs/handoff/uniform-settings.md`):
> `h264.split_refine_mv16`, `h264.inter_intra_dc_only`, `h264.subpel_skip_lambda`,
> `h264.skip_pred_sad` (`skip_pred.rs`), `h264.trellis_i16x16` and
> `h264.deblock_beta_offset_qp_from`. Mentions below are history.

Goal (coordinator, a lower-priority bonus): an H.264 preset that takes x264
`ultrafast` off the BD-vs-speed Pareto front: at least 200 fps on the Jetson
and 550 fps on x86 (ultrafast: 190.5 / 525.8) at BD-J at most +30% against
x264 medium (ultrafast +38.9%, H.264 Faster -4.6% at 131 / 264).

**Not reached.** The shipped `presets/h264/veryfast.toml` is H.264 Faster
plus four levers (`h264.partition_search` 0, `h264.inter_intra_dc_only` 1,
`persist.reuse` 0, `h264.inter_zero_luma_scale` 3): Jetson 137.4 fps at the
600 kbps rung (H.264 Faster 123.9 in the same session, -9.5% time), x86
instructions -7.6% (-9.3 / -7.8 / -5.7% bodycam / crowd / lowlight, 40 f
CBR 600). On the rotating pool (2026-11-11 draw, vs H.264 Faster, k 0.6,
dCPU -9.0%): L1 J +0.71% [-0.62, +1.56] (n 24), L2 +1.53% [+0.44, +2.60]
(n 48), L3 +0.95% [-0.04, +1.96] (n 127, L2+L3): AMBIGUOUS, i.e. about as
much compression lost as k 0.6 credits the time saved (quality about +6.5%,
worst class lowlight +8.8%); `screens/pool_s4.log`. Chart (refresh at
5bd4238e, low rungs included): BD-J -1.0% vs x264 medium (H.264 Faster
-4.5%; +5.0% direct), Jetson 144.0 fps, x86 321.9 fps (H.264 Faster 128.8 /
247.2): Pareto on both charts, x264 ultrafast (190.5 / 525.8) stays on them. Every further cut found costs far more compression than its speed
is worth, and the fastest bundle measured (167 fps) is still below
ultrafast's 190. Worktree `~/nanocodec-data/worktrees/h264-fastest`, data
`~/nanocodec-data/work/h264-fastest/` (PC and Jetson).

## What the time is (Jetson, perf cycles per macroblock, 600 kbps rung)

H.264 Faster plus every cheap lever (crowd_mot17_09; lowlight / bodycam are
within ±20% except where noted), against x264 ultrafast (h264-faster.md):

| stage | ours | ultrafast |
|---|---|---|
| decision: ranking + sub-pel | 559 (bodycam 752) | 9 |
| MC + recon + copies | 361 | 337 |
| ME: HME + full-pel | 352 (bodycam 499) | 732 |
| transform + quant | 291 | 190 |
| frame / MB control | 235 | 450 |
| pre-analysis (pyramid, moments, still, noise) | 222 | 48 |
| zero-residual / skip tests | 208 | 262 |
| entropy (CABAC; CAVLC 186) | ~300 | 113 |
| total | ~2600-3100 | 2325 |

The gap is the engine's general decision path (candidate ranking with
variance measurements, mode-bit estimates, the intra test) and its
frame-level pre-analysis; no lever removes either, and the profile is flat
(no function above 6%). Reaching 200 fps needs a lean decision path for
16x16 macroblocks and a light pre-analysis, both structural engine work.

## New levers (landed, off by default; streams identical at every preset)

- `h264.partition_search` 0: every inter macroblock 16x16, no split search,
  and no 8x8 vectors gathered for it. The engine gathers the motion
  search's 8x8 sub-block vectors only for backends that use them
  (`CodecBackend::wants_sub_block_motion`, H.264 with partition search on),
  so HEVC/AV1/VP9/AV2/VVC skip that walk now (exact).
- `h264.inter_intra_dc_only` 1: intra macroblocks in P slices try only DC
  `Intra_16x16` and DC chroma (as `vvc.inter_intra_dc_only`).
- `h264.cavlc` 1: CAVLC slice data (`crates/nc-h264/src/cavlc.rs`; 8x8
  transform blocks as four interleaved 4x4 blocks; mode decision keeps the
  CABAC model at its slice-initial contexts). Conformance: landing check
  plus `syntax_stress.py --seeds 1-160` (640 streams, half CAVLC, JM +
  FFmpeg + ours); the stress matrix now draws CABAC or CAVLC for H.264.
  `BitWriter::put_bits` writes runs of bits per byte (exact; it carries the
  CAVLC data).

## Bundles (chart BD-J vs x264 medium, 11 VAL clips; Jetson fps, one session each)

`S` = the four shipped levers plus `decision.psy_strength` 0,
`analysis.static_sad_per_pixel` 4, `analysis.one_position_sad_per_pixel` 6
and `h264.subpel_skip_variance` 64. Those four bought no Jetson time
(137.4 / 136.7 / 135.0 fps with and without them) and cost the rotating
pool: S was quality +12.2% vs H.264 Faster on L1 (lowlight +32%: dark
content falls under absolute SAD gates and skips its search), S without the
SAD gates +7.8%, the shipped four +6.1%.

| bundle | BD-J | Jetson fps |
|---|---|---|
| H.264 Faster | -4.5% | 123.9 |
| S | +4.0% | 137.4 |
| S + deblocking off in P | +10.9% | 146.2 |
| + window 1, half-sample only, one cheap vector | +18.5% | ~148 |
| S + deblock off + `intra_test_dc` 0 | +33.0% | ~155 |
| S + deblock off + CAVLC | +47.8% | 157.3 |
| + window 1, half-sample only, one cheap vector | +57.2% | 158.8 |
| + `intra_test_dc` 0 | (>+60%) | 167.4 |

- **CAVLC** is -6% time for +37 BD points: at fixed QP it costs +10% bytes
  at QP 32, +14% at 38, +19% at 44, and the chart's ladder sits at the high
  QPs (pan_jaad_0117 at 300 kbps codes at ~22 dB PSNR-Y, where CAVLC loses
  0.5 dB at equal rate).
- **Deblocking off in P** decays over long GOPs (900 f, one key, PSNR-YUV
  per third vs on): crowd_mot20_02 -0.49 / -0.70 / -0.77 dB, pan_bdd
  -0.67 / -0.66 / -0.64, chirla -0.22 / -0.15 / -0.11. Not taken (as for
  H.264 Faster).
- Shipped preset vs H.264 Faster over a long GOP (900 f, one key, CBR 600,
  PSNR-YUV per third): crowd_mot20_02 -0.26 / -0.39 / -0.53 dB, pan_bdd
  -0.49 / -0.32 / -0.31.
- Rejected single levers (J_real vs H.264 Faster, proxy-4, 60 f, k 0):
  `decision.intra_gate_variance` 1024 +26.8% (pan +29%; -15% bodycam time),
  300 +4.8%; `decision.intra_test_dc` 0 +19.2% (-5.9% time);
  `decision.distortion_row_step` 2 +1.4% for no time on the Jetson;
  `decision.codec_subpel_seed_lambdas` has no effect with bilinear ranking.

## Off-path cost

`tools/dev/offpath_ab.sh` (x86, 31 f crowd CBR 600): streams identical at
every codec's Default and Fast; HEVC / AV1 / VP9 / AV2 / VVC -0.2..-0.5%
instructions (no sub-block vector walk), H.264 Default +0.10%, Fast +0.14%
after keeping the CAVLC writer and `sub_block_vectors` out of line (+0.5 /
+0.74% before).

## Tools (data dir)

`scr.sh TAG --param ...` (J_real vs H.264 Faster, fixed clips: ranking
only), `batch.sh FILE`, `cgp.sh BIN TAG` (x86 callgrind, 3 chart clips),
`cbd.py BIN PRESETS_DIR FAMILY...` / `cbd_all.sh` (chart-method BD of a
variant presets directory, no decoding), `ship.sh NAME` (Jetson build);
Jetson `jfps.py CONFIGS ROUNDS`, `prof.sh`, `stages2.py`.
