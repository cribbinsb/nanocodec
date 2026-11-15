# H.264 Faster: the speed point below Fast (h264-faster2 agent, 2026-11-10)

Goal (Mark via coordinator): a new H.264 `faster` as close to x264 ultrafast
(Jetson 190 fps at the chart's 600 kbps rung) as possible. Accepted range,
widened twice: 1.5x our Fast at <= +10% bits; then up to +20% BD vs x264
medium (about +36% vs Fast). Pick the fastest point inside that, report the
whole frontier. Worktree `~/nanocodec-data/worktrees/h264-faster2`, data
`~/nanocodec-data/work/h264-faster2/`; Jetson
`~/nanocodec-data/work/h264-faster2/`.

## Tools (data dir)

- `scr.sh TAG [--param ...]`: J_real screen of H.264 Fast + params vs
  H.264 Fast (`--k 0`, quality only), unstaged, on `CLIPS` (default proxy-6)
  at `FRAMES` (default 150), binary `BIN`; logs in `screens/`.
- `q*.sh`, `qb.sh`: batches of `scr.sh` on proxy-4 clips at 60 frames
  (`qb.sh` reads a bundle file, `BUNDLES`, `QBIN`).
- `bundles*.txt`: named parameter sets (`name: preset --param ...`).
- Jetson `jcbr.py BIN BUNDLES [ROUNDS]`: CPU ms/frame in CBR at the chart's
  600 kbps rung on its three timing clips (lowlight_city_night,
  crowd_mot17_09, bodycam_bc1), core 3, interleaved rounds, median; prints
  fps of the mean time. `jcfg.py BIN CONFIGS`: instructions/cycles at fixed
  QP (crowd 39, bodycam 45). `prof.sh BIN TAG [params]`: perf record;
  `stages.py REPORT`: self time grouped into encoder stages.
- `ship.sh NAME`: build the worktree on the Jetson into `bin/NAME` (and
  `bin/NAME-ca`, NEON checkasm). `after.sh PID CMD`: run CMD after PID
  exits (use it, not `pgrep -f` loops: those match their own command line).

## Stage profile (Jetson perf self time, F2 bundle, CBR-like QPs)

| stage | crowd QP 39 | bodycam QP 45 |
|---|---|---|
| decision: ranking + sub-pel (incl. psy energy) | 20.4% | 21.1% |
| analysis: HME + full-pel window | 10.1% | 16.6% |
| transform + quant | 11.7% | 10.0% |
| MC + recon + copies | 11.4% | 9.9% |
| entropy (CABAC) | 10.2% | 6.0% |
| analysis: pre-analysis, still, noise | 7.9% | 6.0% |
| deblocking | 6.9% | 8.6% |
| frame / MB control | 6.7% | 7.6% |
| zero-residual / skip tests | 5.9% | 3.1% |
| partition / split search | 2.5% | 4.3% |
| analysis: pyramid | 1.6% | 1.4% |
| intra | 1.4% | 3.0% |

The profile is flat: no stage above ~20%, so no single cut reaches 1.5x.

## Result: the shipped H.264 Faster (H3q with deblocking on)

`presets/h264/faster.toml`: H.264 Fast plus `h264.inter_zero_luma_scale` 2,
`split_gate_satd` 96, `split_refine_steps` 1, `intra4x4_gate_satd` 64,
`analysis.hme_range_x` 8, `hme_level1` 0, `skip_hme_sad_per_pixel` 8, a
4x1 full-pel window, `decision.static_zero_vector` 1 and bilinear candidate
ranking (`h264.exact_ranking` 0). Quarter-sample refinement stays (H3q):
dropping it (H3) saved 1.1% time for +4.5 points.

- **vs H.264 Fast, J_real, full TRAIN (18 clips, 150 f, CBR ladder):**
  +16.1% (full +18.6%, low +13.6%); per class bodycam +8.6 / +4.4,
  crowd +21.2 / +17.7, lowlight +21.4 / +17.2, pan +21.3 / +13.1, static
  +19.1 / +17.6 (static_meva_hospital +42%), texture +19.9 / +11.6;
  flicker +0.01 dB; 0 compliance losses. (Guards trip by design: the
  budget was up to +20% BD vs x264 medium, about +36% vs Fast.)
- **vs x264 medium, chart method** (11 VAL clips, real-use CBR ladder, full
  gate, all 11 scored directly; the chart's 40/75 kbps low rungs not run):
  BD-J **+2.2%**, BD-PSNR-YUV -1.1%. Same run: x264 ultrafast +40.1%,
  openh264 +23.1% (the chart, with low rungs: +33.3% / +21.9%).
- **Jetson** (chart timing tool, rate-matched QPs at the 600 kbps rung, core
  3, one interleaved session): H.264 Faster 6.7 / 7.4 / 9.2 ms per frame
  (lowlight / crowd / bodycam), **129 fps**; H.264 Fast 7.9 / 8.8 / 11.5 ms,
  106 fps: **1.21x**. x264 ultrafast 5.0 / 5.2 / 5.5 ms, 191 fps.
- **x86** host callgrind, 13 f: -16.0% crowd (QP 39), -13.4% bodycam (45),
  -18.6% static_cam22 (36): about 0.84x H.264 Fast's instructions.
- Streams pass our decoder in every screen point; the chart and TRAIN runs
  used the full gate (JM + FFmpeg + ours) on the points they scored.

## Single levers (vs H.264 Fast)

J_real: quality only (`--k 0`), proxy-4 clips (crowd_mot20_02,
crowd_pp22_027, pan_jaad_0117, static_cam22) at 60 frames, CBR ladder;
sigma about 2.4 points, so these rank levers, they are not adoption numbers.
Jetson: instructions at fixed QP (crowd 39 / bodycam 45), or CPU time at the
600 kbps rung (CBR).

| lever | J_real | Jetson | note |
|---|---|---|---|
| `h264.inter_zero_luma_scale` 1.5 / 2 / 3 | +0.8 / +1.4 / +5.0 | instr -3.0 / -6.4 / -8.3% | best ratio; 2 is the knee |
| `h264.split_gate_satd` 96 | 0.0 | instr -0.8% | free |
| `analysis.hme_range_x` 8 | -0.1 | instr -1.5% | free |
| `decision.static_zero_vector` 1 | +0.1 | instr -0.3% | free |
| `analysis.skip_hme_sad_per_pixel` 8 (+ level 1 off) | +0.9 | instr -1.9% | |
| `h264.intra4x4_gate_satd` 64 | +0.8 | instr -1.3% | |
| `analysis.hme_level1` 0 | +0.7 | instr -1.1% | |
| `h264.exact_ranking` 0 | +3.7 | instr -5.4%, CBR -4.5% | bilinear ranking |
| `decision.subpel_stages` 1 (half only) | +1.4 | instr -2.3%, CBR -1.7% | prototype* |
| `decision.subpel_stages` 0 (whole samples) | +15.1 | instr -7.8% | prototype*; brutal, as Mark said |
| `h264.deblock_inter` 0 | +3.4 | instr ~-1%, CBR -3.5% | landed lever (off in every preset); **long-GOP decay**, see below |
| `decision.psy_strength` 0 | +1.6 | instr -0.4%, CBR +0.8% | no gain |
| `decision.intra_gate_variance` 150 / 1024 | +1.6 / +8.7 | instr -0.5% / CBR -4.1% | |
| `decision.codec_subpel_seed_lambdas` 0.3 / 1 | +5.0 / +12.8 | instr -5.0 / -6.6% | NEW refinement matters |
| `analysis.window_half_width` 1 + height 0 | +3.7 | instr -4.3% | |
| `analysis.one_position_sad_per_pixel` 6 | +3.0 | instr -2.5% | |
| `decision.early_skip` 1 (every block offered the static skip test) | +2.1 | instr +0.7 / -7.1% | prototyped, not landed |
| `decision.subpel_search_sad` 1 | +2.0 | CBR -1.8% | prototype* (fused 2-tap SAD kernel) |
| `decision.predictor_search` 1 | **-2.4** | CBR **+8.8%** | prototype*; a quality lever |
| predictor search + `analysis.source_search` 0 | +23.8 (pan +78) | CBR -0.9% | prototype*; predictors miss pans |
| `decision.distortion_row_step` 2 | +2.2 | instr +1.2 / +1.7% | slower |

\* Prototypes, not landed: no preset uses them, and their code cost the
default path +0.08..+0.3% H.264 Fast instructions with every one of them off
(inlining shifts in the refinement and the leaf decision, x86 callgrind).
The code is on the local branch `h264-faster2-halfpel-proto` (commit
"WIP: before dropping unused engine levers"): the fused half-sample SAD
kernel `sad_halfpel_x4` (scalar, AVX2, NEON, SIMD128, checkasm clean on
AVX2 and NEON), `decision.subpel_stages`, `decision.subpel_search_sad`,
`decision.predictor_search` (+ `predictor_search.rs`) and
`analysis.source_search`. Lessons for a re-land: specialise the stage
loop by const generics, keep the new paths `#[inline(never)]`, and check
`tools/dev/offpath_ab.sh` before anything else. `predictor_search` beside
the source search is worth a Default screen (quality -2.4% for +8.8% time).

Other measured: `h264.static_skip_*_scale` 2 alone -9.8% crowd instr
(static backgrounds), but with `early_skip` 1 it is J_real +22.5%.
`max_cheap_vectors` 2, `codec_fullpel_probe` 0, `mixed_motion` 0,
`hme_range_y` 2, `window_exit_sad_per_pixel` 2: within noise (<1%).
Two NEON kernel rewrites (a one-pass `sad_4x4_macroblock` and stores in
`sad_quads_8x8_pair`) were exact but changed Jetson instructions by
+0.02%: the kernel's profile share is reference/source cache misses
(it is the first touch of each macroblock), so both were dropped.

## Not built

- **CAVLC.** Its CPU ceiling is the entropy share: 6% (bodycam) to 10%
  (crowd) of Jetson time at these settings, and CAVLC costs about a third
  of CABAC (openh264's instruction ratio), so about -4..-7%. Its bit cost
  inside one encoder is +12.5..+14% mean, +10..+33% at low rates
  (h264-fast.md). At -5% for +13% it is the worst ratio of every lever
  above, so the frontier never reaches it.
- **Precomputed half-sample planes**: the fused 2-tap kernel already
  scores a half-sample stage in one pass; the bilinear refinement it
  replaces is only 3-6% of Jetson time, and the parked lazy planes were
  slower (h264.md).
- **Partitions from a 16x16 trace**: the source search's grid kernel
  already measures every 8x8..64x64 block per position and keeps each
  block's best (the H.264 split search starts from those); split search is
  2.5-4.3% of time and `split_gate_satd` 96 costs nothing, so there was no
  gain left to take.

## Bundles: the frontier

Cumulative bundles, J_real vs H.264 Fast as above; Jetson fps = 1000 / mean
CPU ms per frame at the 600 kbps rung over the chart's three timing clips
(`jcbr.py`, 3 rounds, H.264 Fast at 102-104 fps in each run).

| bundle | adds | J_real | Jetson fps | x Fast |
|---|---|---|---|---|
| F1 | zl 2, split gate 96, HME x 8, static zero vector | +2.1 | 111.7 | 1.07 |
| F2 | + i4x4 gate 64, HME level 1 off | +4.0 | 115.2 | 1.11 |
| H1 | + skip HME below 8 SAD/pixel | +4.1 | 114.0 | 1.11 |
| H2 | + bilinear ranking, deblocking off in P | +13.2 | 124.7 | 1.21 |
| H3q | + full-pel window 4x1, split refine half only | +20.7 | 130.8 | 1.27 |
| H3 | + half-sample refinement only | +25.2 | 132.2 | 1.29 |
| H4 | + early skip, intra gate 1024 | +49.7 | 133.9 | 1.30 |
| H5 | + whole-sample vectors only | +74.0 | 143.3 | 1.40 |
| F5 | H3-like + seed gate 1, window 1x0, row step 2, deblock off | +67.1 | 152.9 | 1.47 |

Past H3 every 1% of speed costs 3% or more in bits: the knee. x264
ultrafast's 190 fps is not reachable by search and decision levers: what is
left at F5 is transform, quantisation, reconstruction, CABAC, the
pre-analysis and per-macroblock control (about 60% of the time), none of
which a speed preset can skip.

## Long GOP (single key, 300 f, CBR 600 kbps; PSNR-YUV 6:1:1 per third)

| clip | H3q with deblocking off | with deblocking on | bilinear ranking off |
|---|---|---|---|
| pan_jaad_0223 | -0.80 / -1.45 / -1.51 dB | -0.50 / -0.84 / -0.81 | -0.48 / -0.82 / -0.92 |
| static_meva_hospital | -0.83 / -1.15 / -1.25 | -0.64 / -0.69 / -0.70 | |
| crowd_mot17_09 | -1.19 / -1.08 / -1.26 | | |
| bodycam_bc1 | -0.76 / -0.70 / -1.16 | | |

Deblocking off makes the gap grow over the GOP (blocking accumulates in the
references), so H.264 Faster keeps deblocking; with it on, pan and static
settle after the first third.

## Probes after the selection (single key, 300 f, CBR 600; PSNR-YUV per third vs H.264 Faster)

- **Deblocking by frame role** (`nonbase.h264.deblock_inter`, a throwaway
  per-frame overlay, not landed): only base (low-QP) frames filtered: pan
  -0.13 / -0.33 / -0.33 dB, static -0.04 / -0.27 / -0.30, crowd -0.44 /
  -0.29 / -0.42; the inverse (only non-base frames filtered): pan -0.13 /
  -0.24 / -0.28, static -0.04 / -0.13 / -0.13, crowd -0.18 / -0.20 / -0.27.
  Both decay, for at most half of deblocking's 3.5%: dropped.
- **L1T2** (`--temporal-layers 2`, same preset): pan +0.42 / +0.11 / +0.22
  dB, static +0.12 / +0.24 / +0.19, crowd -0.02 / 0.00 / -0.10 at the same
  rate: the layer QP cascade is a gain at 600 kbps (for the qp-cascade
  agent). The cheap top layer on top of it (`decision.nonbase_disposable_only`
  1, `nonbase.decision.subpel_stages` 1, deblocking off there) costs
  -0.02..-0.14 dB more. (Superseded: `layers.count` is now a parameter,
  and H.264 Faster layers where the gate allows; see "Gated L1T3" below.)
## Off-path check (tools/dev/offpath_ab.sh 41378c6e): +0.000% instructions, streams identical, every codec's Default and Fast.

### Start-up QP cadence + motion gate on H.264 Faster (adopted, 2026-11-10)

The Default's start-up cadence (period 8, base boost 4) and cadence motion
gate, pinned off here by 8f7f36e0, now apply to H.264 Faster (pins removed).
J_real vs both off (k 0.6, dCPU 0, same binary, `work/h264-faster3/screens/su-{train,val}.log`):
TRAIN proxy-4 BETTER -2.8% (static_cam22 -7.8%, crowd_mot20_02 -2.8%,
crowd_pp22_027 +0.9%, pan_jaad_0117 +0.8%), pulse -0.10 dB; VAL
val-proxy-5 BETTER -4.4% (static_otw_homes390 -20.2%, crowd -3.8%,
lowlight -3.1%, pan +1.1%, bodycam_airport +2.6%), window flicker +0.05 dB,
no guard, pulse +0.07 dB. Long GOP (900 f, one key, CBR 300, PSNR-YUV per
third): chirla 38.72 / 40.58 / 39.93 -> 38.79 / 40.59 / 39.95, pan_bdd
31.31 / 28.08 / 30.15 -> 31.34 / 28.09 / 30.16. x86 instructions (60 f,
CBR 600): static_cam22 -1.7%, crowd_mot17_09 -0.1%, bodycam_bc1 +0.2%.

## Disposable-frame levers (landed off, h264-faster3 agent, 2026-11-10)

Landed without a preset using them (all off by default; streams identical
and x86 instructions within +0.04% at every codec's Default and Fast,
`tools/dev/offpath_ab.sh`):
- per-frame `h264.*` (`CodecBackend::FRAME_PARAM_SPECS`), so `nonbase.h264.*`
  overlays work; `CodecBackend::STREAM_FIXED_PARAMS` keeps parameter-set
  syntax and the once-built intra trellis switches out of the overlay;
- `decision.subpel_half_only`: the fixed-stage sub-pel search stops after
  the half-sample cross;
- `analysis.hme_from_seed`: the full-pel window centres on the previous
  frame's HME vector rescaled to this frame's distance, so a frame nothing
  references builds no pyramid.

The L1T2 + cheap disposable frames H.264 Faster candidate built on them
failed VAL (layering loses bodycam_airport +9.2% and lowlight_pp22_049
+12.4%); it and its measurements stay on branch `h264-faster3`
(handoff section "Temporal layers with cheap disposable frames").

## Gated L1T3 with cheap disposable frames (adopted, layer-gate agent, 2026-11-11)

H.264 Faster now sets `layers.count` 3 with the adaptive layer gate
(docs/handoff/hierarchical-p.md "Layer gate", fitted on 44 fresh clips in
neither TRAIN nor VAL) and runs the disposable-frame levers above on the T2
frames. Content the gate rejects (repeated inputs, static fraction > 0.68,
camera jitter > 2, camera motion > 16 px/frame) stays flat: those clips
measure identical to the old preset. J_real vs flat H.264 Faster, k 0.6, same binary,
full gate (`~/nanocodec-data/work/layer-gate/gate5-{train,val}.log`):

- TRAIN 18 clips: **-8.0%** (CBR step ratios 0.5 / 0.75; the engine's 0.35 / 0.7, adopted after, another -2.1% TRAIN and VAL), no guard, pulse +0.13 dB; seven clips flat
  (both TRAIN bodycams among them); losers crowd_mot17_09 +4.4%,
  lowlight_bdd_00c497ae +10.1%.
- VAL 11 clips: **-7.0%**, no guard, no clip worse (pan_jaad_0101 -24.8%,
  crowd -14%; bodycam_airport, lowlight_pp22_049, pan_bdd_00cef86b and two
  static clips flat), pulse +0.13 dB.
- Long GOP (900 f, one key): per third within -0.08..+0.22 dB PSNR-YUV.
- x86 instructions (90 f, CBR 600): crowd_mot17_09 -1.0%, flat clips
  +0.4..+0.7% (the gate's own measurements). Jetson fps not re-measured:
  the chart refresh will show it.

## Fixed per-macroblock costs (h264-speed agent, 2026-11-10)

Goal: cheaper H.264 per macroblock by exact work on the costs every preset
pays (transform, reconstruction, CABAC, pre-analysis, per-MB control).
Worktrees `~/nanocodec-data/worktrees/h264-speed{,-b,-cabac,-pre}`; tools
in `~/nanocodec-data/work/h264-speed/` (`same.sh BIN [all]` identity vs a
`BASE`, `cg.sh BIN` x86 instructions/frame at CBR 600 on the chart clips,
`ship.sh NAME [REV]` Jetson build; Jetson `jfps.py CONFIGS` fps with each
line naming its binary, `prof.sh` perf record, `stages2.py` cycles per MB
by stage for ours and x264).

**Jetson cycles per macroblock** (720p, CBR 600, chart clips, perf
cycles:u / 3600 MBs / 150 f; lowlight / crowd / bodycam). x264 at the
chart's rate-matched QPs (ultrafast: CAVLC, no deblocking, no sub-pel;
superfast at the veryfast QPs):

| stage | H.264 Faster (start) | x264 ultrafast | x264 superfast |
|---|---|---|---|
| CABAC / CAVLC | 273 / 266 / 323 | 104 / 113 / 104 | 162 / 190 / 209 |
| deblocking | 81 / 126 / 217 | 0 | 149 / 189 / 235 |
| pre-analysis (pyramid, moments, still, noise, AQ) | 306 / 309 / 265 | 44 / 48 / 38 | 947 / 887 / 922 (lowres) |
| HME + full-pel ME | 256 / 344 / 533 | 690 / 732 / 783 | 201 / 403 / 544 |
| decision: ranking + sub-pel | 575 / 601 / 887 | 7 / 9 / 9 | 28 / 37 / 56 |
| intra + partition | 39 / 142 / 282 | 27 / 45 / 99 | 87 / 273 / 552 |
| transform + quant | 325 / 348 / 415 | 235 / 190 / 197 | 248 / 239 / 328 |
| MC + recon + copies | 428 / 475 / 567 | 314 / 337 / 314 | 497 / 596 / 625 |
| zero-residual / skip SADs | 267 / 239 / 170 | 297 / 262 / 251 | 300 / 240 / 272 |
| frame / MB control | 406 / 466 / 605 | 425 / 450 / 507 | 537 / 623 / 626 |
| total | 2976 / 3339 / 4290 | 2270 / 2325 / 2455 | 3350 / 3936 / 4642 |

Against superfast the fixed stages are already comparable (we win MC,
control, deblocking; lose CABAC by ~80 and transform by ~100 cycles/MB);
the gap to ultrafast is decision (~600 vs ~10: ultrafast has no sub-pel,
which `decision.subpel_stages 0` showed costs +15 points), CABAC vs CAVLC
(~160) and deblocking (~140), i.e. coding tools, not implementation.

**Landed (all exact: streams identical, `same.sh`):**

| commit | change | x86 instr Default / fast / faster |
|---|---|---|
| f3db26f2 | fused scaling + inverse + add (`h264_add_inverse_4x4/8x8`, generic over I32Lanes; zero blocks skipped, DC-only blocks add `(d+32)>>6` without a transform); used by MB reconstruction and Intra_4x4/8x8 | -1.4 / -1.7 / -1.7% |
| 8f3df7b3 | one-check square block copies (`nc_dsp::copy_square`) for prediction → recon, static-skip copies, whole-sample MC | -1.3 / -1.9 / -2.2% |
| 8e5dd3b1 | fused chroma transform + DC Hadamard + quantisation (`h264_forward_quantize_chroma`); dead zone and AC elimination skipped without AC levels | -1.1 / -1.5 / -1.6% |
| 70aac671 | reconstruction takes each plane's block view once (`PlaneViewMut::sub_view_mut`) | -0.3 / -0.5 / -0.55% |
| a654b8de, cd7250c5, 86706385 | (CABAC fork) mvp reuse in `write_motion`, direct 16x16 MV prediction, integer mvd bits, cheaper `Neighbours::of` | -0.7 / -0.9 / -1.0% |

Jetson (jfps, 5 rounds, one session): upstream 04dd2358 95.4 / 113.0 fps
(fast / faster) → with the above 97.8 / 116.1 (+2.5 / +2.7%).

**Upstream regression found:** the reuse term (`nc-encoder/src/reuse.rs`,
5f6a930e..d9936212, periodic-key work) costs H.264 Faster +10% x86
instructions (crowd: 37.86 → 41.75 M/frame; Default +4.9%, fast +7.1%)
and Jetson 125.1 → 113.0 fps (fast 104.1 → 95.4). On the Jetson
`ReuseTerm::observe` (a full-frame 8x8 SSE pass over every row holding a
still cell) is 1.1-2.0%, `ReuseTerm::plan` 0.4-1.8%, log2/exp2 0.2-0.6%,
and decision cycles rose ~100-180 per MB (refined still cells). That is
bigger than everything this round saved; any preset that does not need it
should be able to switch it off. Since halved (2026-11-11): Jetson
H.264 Fast 98.6 -> 100.9 fps, H.264 Faster 117.6 -> 120.8 (reuse off 108.2 /
131.1); round 2 (copy reports, rows in turn): 104.9 / 126.4 fps, +2.9 /
+3.3% time against reuse off. See `rate-control.md`, "Cheaper reuse
term".

**Tried and dropped:** next-superblock prefetch of source, reference (at
the search vector) and recon (`prfm`): Jetson -5% fps (slower). Reusing
the static-skip test's SADs for the coded MB's zero test: +0.5% x86 (rare
hits, the cached struct costs more). The CABAC engine is at ~15
instructions per bin (x264's C coder level); see the fork's notes in the
commits.

**Not reached:** H.264 Faster ≥ 1.5x H.264 Fast. Exact fixed-cost work moves
both presets about equally (it was asked for every preset), so the ratio
stays ~1.19; the remaining per-MB difference to x264 ultrafast is coding
tools (sub-pel, CABAC, deblocking), which the h264-faster2 frontier
already priced.

Pre-analysis fork (landed after the table above): 3a7ac006 (one-pass
pre-analysis strips, AVX2 four-block moments, bucketed noise selection,
half-pyramid border only when HME level 1 runs) and cebf2cac
(`quality_cap::residual_sigma` only with `--rate-log`): x86 -3.1 / -2.6 /
-1.8% (faster / fast / Default), Jetson +1% (pre-analysis there is bound by
previous-frame cache misses; prefetch did nothing). Deblock driver without
divisions was +0.65% x86 (dropped); deblock kernels untouched.

**Round total** (cebf2cac vs upstream 04dd2358, all exact): x86 Default
-5.9%, H.264 Fast -8.0%, H.264 Faster -8.8%; Jetson (jfps, 5 rounds, one
session) H.264 Fast 95.5 → 98.6 fps (+3.2%), H.264 Faster 113.1 → 117.2 fps
(+3.6%), ratio 1.19. The original base (50fda4b0, before the reuse term)
measured 104.3 / 125.4 fps in the same session.

Porting across codecs (the rule added 2026-11-11): the fused
scale + inverse + add and the chroma transform + DC + quant kernels follow
H.264's own transform and DC structure (HEVC/AV1/VVC already add their
inverses in place through their own kernels); the MV-prediction and CABAC
changes are H.264 syntax. `nc_dsp::copy_square` is generic and is the one
candidate for other backends' prediction → reconstruction copies (not done).
The upstream slowdown is the reuse term (bisected with callgrind, above),
not 9037eaa2.
