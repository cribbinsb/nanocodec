# RD final decision stage (rd-compete-b, 2026-11-18)

Branch `rd-compete-b` (worktree `~/nanocodec-data/worktrees/rd-compete-b`), built on
rd-depth's λ intra gate and winner walk ([rd-depth.md](rd-depth.md)), rebased on
variance-integration. Scratch, logs and replays: `~/nanocodec-data/work/rd-compete-b/`.

## Problem (from rd-depth, measured)

On VC-1K phone calls our H.264 Default ranks the winner, the skip vector and intra by
uncoded metrics: mean-removed residual variance + λ·mode bits, and DC intra by the source's
AC energy. The coded-cost-best choice (luma SSE + CABAC bits) saves 6.3 % of the luma cost of
our choice on the six worst VC-1K clips (group A), 2.5 % on six good fresh clips (B); winner
→ intra, winner → skip vector and intra → skip vector carry 5.3 of the 6.3 points.

## Design

A shared engine stage, `nc-encoder/src/final_stage.rs` (`decision.final_stage`), runs where the
ranking used to end with the DC intra test. Three candidates at most: the ranking's (walked)
winner W, the codec's skip vector S when it differs, and the codec's best whole-block intra
prediction I. Two levels, luma only:

1. **Screen** (cheap): uncoded luma SSE + λ · mode bits. W's SSE is the ranking's own
   measurement; S costs one prediction-error pass; I comes from
   `CodecBackend::final_intra_screen` (H.264: the four `Intra_16x16` predictors from the
   reconstruction, best by SSE, + λ · 13.5 measured header bits), tried only where the source
   AC energy is below `final_intra_energy_ratio` (4) × W's screen cost.
2. **Price** (only when two or more screen within `final_margin_lambdas` λ per sample of the
   best): `CodecBackend::final_coded_cost`. H.264 (`nc-h264/src/backend/final_cost.rs`):
   luma transform (8x8 inter, `I_16x16` for intra) + quantisation without trellis,
   reconstruction into a scratch block, SSE, + λ · CABAC bits of the macroblock with chroma
   uncoded at the contexts as they stand; `P_Skip` priced as such. No chroma, trellis,
   transform-size RD or pruning: that full coder is what made `h264.rd_refine`'s trials cost
   +33 to +53 % instructions.

The stage replaces the DC intra test only where it is on; a codec without the hooks keeps
the screen's choice. HEVC/AV1/VVC plug in by implementing the two hooks (AV1/HEVC have the
transforms and rate estimates; VVC's `inter_leaf_cost` already prices inter leaves).

How SVT-AV1 and x264 keep this cheap, and what was taken:
- SVT-AV1 real time (M12 light PD1): MDS0 ranks by variance and passes one candidate to MDS3,
  which does luma DCT at the largest size, plain quantisation and an `eob`-only rate estimate
  (`6000 + eob·1000` 1/512 bits), then an RD skip-vs-code check. Taken: luma only, one
  transform size, no RDOQ, the skip-vs-coded comparison in coded units.
- x264 (ideas only): RD only on candidates whose SATD cost is within 5/4 of the best;
  early skip by probing the skip residual. Taken: price only the candidates the cheap
  metric cannot separate (the margin).
- Not taken: SVT's eob rate model. Replayed on the shadow logs, a level-count rate model
  (RMSE 4.5-11 bits against exact CABAC) captured 2.56 % of A's 6.3 % against 4.63 % with
  exact bits: the coded-residual bits decide these flips.

## Offline premise checks (shadow logs, 30 frames, QP 33/39)

Logged per P macroblock: rd-depth's coded costs plus, for W, S and I16, uncoded SSE, SATD,
mode bits and exact luma coded estimates (8x8 and 4x4). Replays (`an/r1.py`-`r4.py` in the
scratch dir) give the share of the luma cost gained by each rule, on the same costs:

| rule | A gain | B gain | priced per MB (A) |
|---|---:|---:|---|
| oracle over {W, S, I} | 5.29 % | 1.49 % | - |
| oracle over everything rd-depth logged | 6.34 % | 2.81 % | - |
| exact luma estimate (8x8) on all of W, S, I16 | 4.63 % | 0.74 % | W 100 %, S 33 %, I 83 % |
| same, 4x4 transform | 3.35 % | 0.66 % | |
| exact, S only / I only | 2.43 / 2.44 % | 0.17 / 0.51 % | |
| screen only (uncoded SSE + λ mode bits) | 2.26 % | (see log) | I screen 83 % |
| screen + price within 0.05 λ/sample | 3.99 % | 0.65 % | W 61, S 18, I 44 % |
| screen + price within 0.1 λ/sample | 4.25 % | 0.68 % | W 77, S 22, I 57 % |
| screen + price within 0.2 λ/sample | 4.43 % | 0.70 % | W 86, S 26, I 65 % |
| screen + price within 0.1, intra energy gate 4 | 4.05 % | 0.64 % | W 74, S 22, I-screen 66, I 54 % |

The rest of the 6.3 % is the coded-cost walk (17 % of A's gain, 30 % of B's) and splits, not
attempted here.

## Cost budget

Measured per-call costs (callgrind, build box, H.264 Default base, WestWindEasy 720p QP 36):

| kernel / step | Ir per call |
|---|---:|
| exact 16x16 luma MC (`h264_luma_w16`) | 989 |
| 16x16 SATD (`satd_8x8_tiles`) | 173 |
| 16x16 variance/SSE (`variance_w16`) | 193 |
| `Intra_16x16` predictor (`predict::luma_16x16`) | 208 |
| luma 8x8 forward + quant, whole MB (`h264_forward_quantize_mb`) | 1,177 |
| `residual_into` 16x16 | 293 |
| `reconstruct_macroblock` (3 planes) | 1,707 |
| `mb_bits` (full MB CABAC count) | 4,590 |
| whole encode per MB: Johnny / KristenAndSara / WestWindEasy | 12.3K / 12.9K / 34.6K |

Per decided MB: screen of S ≈ 200-1,000 (full-pel / sub-pel), intra screen ≈ 4 × (208 + 193)
≈ 1.6K, pricing ≈ residual 0.3K + transform 1.2K + reconstruction ≈ 0.4K + SSE 0.2K + bits
1-3K ≈ 3-5K per priced candidate. Budget (+10 %): 1.2K per MB on Johnny, 3.5K per MB on
WestWindEasy, averaged over all MBs.

Measured whole-encode instructions (callgrind on the build box, gate build, 30 frames, QP 36,
H.264 Default with `decision.final_stage=1`, against the same build with it off: Johnny 1.531G,
KristenAndSara 1.600G, WestWindEasy 4.231G):

| variant | Johnny | KristenAndSara | WestWindEasy |
|---|---:|---:|---:|
| first build (f9a91d3): all four I16 modes predicted, intra screened on every MB, `transform_macroblock` pricing; margin 0 | +15.4 % | +13.4 % | +6.1 % |
| same, margin 0.05 / 0.1 / 0.2 | +48 / +59 / +62 % | +42 / +53 / +55 % | +13 / +18 / +22 % |
| closed-form DC screen, luma-only pricing; margin 0 | +13.0 % | +11.7 % | +5.6 % |
| + intra screened only past the ranking's intra gate; margin 0 | +4.5 % | +4.4 % | +5.0 % |
| same, margin 0.02 | +5.9 % | +6.0 % | +7.9 % |
| same, margin 0.03 | +6.5 % | +6.8 % | +8.3 % |
| same, margin 0.02, intra energy ratio 2 | | +5.1 % | +6.7 % |

(The first build's rows are against the profiling build's base: 1.33G / 1.40G / 3.75G.)
What cost what in the first build (Johnny, per call): the intra screen 2.1-3.5K (four
predictions + SSE; a scalar row/column-sum pass for closed forms cost 1.8K by itself and was
dropped), pricing 4.2K (2.6K of it `transform_macroblock` with its chroma bookkeeping). On flat
video nearly every macroblock is within any margin of λ per sample, so the margin, not the
per-call cost, sets the bill.

## Cost on the landed head (58ee4154d: winner walk, λ intra gate off)

Rebased onto 58ee4154d; the stage brings its own λ intra gate (`decision.final_intra_gate_lambdas`
0.03) and a winner-error limit (`decision.final_max_winner_lambdas`: blocks whose winner's
prediction error exceeds it keep the ranking's decision). Callgrind, gate builds, 30 frames,
QP 36, against the landed binary (`charts/builds/58ee4154`):

| | Johnny | KristenAndSara | WestWindEasy |
|---|---:|---:|---:|
| stage off, Default / Fast / Faster / Veryfast / Slow | -0.09 / +0.28 / +0.17 / +0.15 / -0.14 % | -0.08 / +0.25 / +0.26 / +0.29 / -0.13 % | -0.30 / -0.29 / -0.29 / -0.32 / -0.23 % |
| margin 0.02, winner limit 1 λ | +6.2 % | +6.7 % | +8.8 % |
| margin 0.03, winner limit 1 λ | +6.6 % | +7.3 % | +9.8 % |
| margin 0.05, winner limit 1 λ | +8.3 % | +9.6 % | +11.4 % |
| margin 0.02, winner limit 0.5 λ | +6.3 % | +6.5 % | +7.2 % |

Stage off codes identical streams to the landed head (`preset_identity.py`, every codec and
preset: 306/306); its instruction differences (±0.3 %, both signs) are code layout.

## Results

### Fixed QP, VC-1K worst six + pool_chad_3_086 + pool_external_meva_admin_720p_536p

`nceval.fixedqp ab --clipset` (matched QP, J = PSNR-YUV / VMAF v1 / MS-SSIM thirds, BD %
against the same build with the stage off, i.e. rd-depth's Default; negative is better). Ranks
ideas only.

First rule (60ec913): the screen's cheapest candidate won outright unless two or more were
within the margin of the best, which were then priced.

| variant | J [90 %] | PSNR | VMAF | MS-SSIM |
|---|---:|---:|---:|---:|
| margin 0 (screen only) | +1.9 [+0.7, +3.2] | +2.7 | -2.8 | +4.6 |
| margin 0.02 | -0.9 [-1.8, -0.0] | -0.3 | -4.0 | +0.7 |
| margin 0.03 | -1.9 [-2.7, -1.1] | -1.1 | -4.5 | -0.5 |
| margin 0.02, intra energy ratio 2 | -0.9 [-1.8, -0.0] | -0.0 | -4.0 | +0.7 |

The screen alone loses: it switches to the skip vector or intra on uncoded error, blind to what
the winner's residual buys (PSNR and MS-SSIM worse on every VC-1K clip). So the rule became
(91918842): an alternative is priced when it screens below the winner or within the margin above
it, the winner is priced with it, and the screen never switches by itself.

### On the landed head (58ee4154d), rule of 91918842 + own intra gate + winner limit

Fixed QP, same eight clips, against the landed Default (the stage off codes identical streams):

| variant | J [90 %] | PSNR | VMAF | MS-SSIM | instructions J / KS / WWE (gate) |
|---|---:|---:|---:|---:|---|
| margin 0.02, winner limit 0.5 λ | -3.8 [-6.3, -1.5] | -5.8 | -1.3 | -6.2 | +6.3 / +6.5 / +7.2 % |
| **margin 0.02, winner limit 1 λ (chosen)** | **-4.0 [-6.6, -1.6]** | -5.9 | -1.6 | -6.4 | +6.2 / +6.7 / +8.8 % |
| margin 0.03, winner limit 1 λ | -4.6 [-7.1, -2.4] | -6.7 | -1.7 | -7.4 | +6.6 / +7.3 / +9.8 % |
| margin 0.05, winner limit 1 λ | -4.9 [-7.3, -2.8] | -7.2 | -1.3 | -7.8 | +8.3 / +9.6 / +11.4 % |

Per clip (chosen point): the two dark clips -22.3 / -14.8 %, the other VC-1K -2.1 to -5.3 %,
pool_chad_3_086 -1.3 %, pool_external_meva_admin_720p_536p 0.0 %. VMAF improves with the
stage (rd-depth's intra gate cost VMAF +3-4 %): intra is chosen only where its coded cost wins.

Chosen: margin 0.02, winner limit 1 λ (commit 64d378c57, H.264 Default; Fast/Faster/Veryfast
pin the stage off; Slow inherits it). Margin 0.03 is the next point on the frontier (-0.6 J for
+0.4-1.0 % instructions) if the budget allows.

Per preset, profiling (release + debug info) builds, 30 frames QP 36, against 58ee4154d:

| preset | Johnny | KristenAndSara | WestWindEasy |
|---|---:|---:|---:|
| Default | +6.79 % | +7.21 % | +9.77 % |
| Slow | +6.98 % | +6.53 % | +7.24 % |
| Fast (off) | +0.10 % | +0.09 % | +0.08 % |
| Faster (off) | +0.18 % | +0.15 % | +0.11 % |
| Veryfast (off) | +0.12 % | +0.13 % | +0.14 % |

The stage-off residue (+0.1-0.2 %) is `choose_inter_mode` taking the reconstruction and testing
the stage switch (+15 Ir per decided block) plus inlining shifts; it first was +0.5-0.9 % until
the off path stayed inline and the split luma transform was forced inline.

Where the Default's extra instructions go (gate build, per block reaching the decision): Johnny
1.1K, WestWindEasy 5.2K. On WestWindEasy the pricing runs 44K times per 30 frames at 6.0K each
(luma transform 2.5K, CABAC count 2.7K), the intra screen 43K times at 2.5K.

Pool screens (`nceval.screen --clips adopt`, rotation 2026-11-18, anchor = the same build with
the stage off = the landed Default): L1 (n=24, single point) J -3.78 % [-4.95, -2.58] CONTINUE;
L2 (n=48, single point) J -2.42 % [-3.39, -1.64] CONTINUE; L3 (n=108, single point, 600 f)
J -1.35 % [-2.00, -0.73], verdict WORSE on the periodic-key pulse guard (mean +0.30 dB over the
7 clips long enough for two keys, against +0.25; worst clip fit_lowlight_police +1.32 dB, whose J
is +6.35 %). By class: videocall -5.51 % (20 clips), crowd -1.61, lowlight -1.46, pan -1.26,
static -0.63, drone -0.52, bodycam +1.51 % (12 clips; the class that loses). Worst clips:
pool_meva_hospital_g301 +10.9 %, pool_tango_360p +8.2, external_antare_refused_bwc_1080p +7.0,
fit_lowlight_police +6.4, pool_bodycam_knife_drawn_05 +6.3, pan_bdd_00cef86b +5.9 %.
(`~/nanocodec-data/work/rd-compete-b/screen-p02w1.{log,json}`.)

The key drop on pool_otw_homes_00168 at 528 kbps (final-check) is rate control, not the stage:
key frames are I slices, which the stage never touches; the later key got 386,664 bits against
552,488 (-30 %) at 528 kbps, and 221,176 against 168,024 (+32 %) at 264 kbps, with the P frames'
mean bits within 1 % at both rungs. The CBR controller's key budget, set from the P frames' history,
moved both ways; with one later key per clip the pulse guard reads it as a single sample.

`nceval.levels final-check --old 58ee4154 --new 64d378c57 --codecs h264` (the day's L3 long
window: 33 clips, 600 frames, CBR ladder, keys every 10 s): J -1.55 % [-1.99, -1.17] (PSNR -2.1,
VMAF -1.3, MS-SSIM -1.2; lowlight -3.7, crowd -1.9, static -0.7, drone -0.7 %); worse on 5 of
33 clips. Verdict WORSE on one guard: the periodic key pulse (|key PSNR-Y minus the median of
the P frames before it|) grows +0.76 dB on its worst clip (pool_otw_homes_00168, whose J is
-2.1 %). Its absolute Y quality by rung (anchor -> stage; later keys, the P frames
just before them, the 8 frames after, all frames): 132 kbps key 27.93 -> 27.42, P before 29.86 ->
30.09, after 27.47 -> 27.05, all 27.51 -> 27.65; 264 kbps key 28.58 -> 29.72, P 30.49 -> 32.98,
after 28.09 -> 29.34, all 30.46 -> 30.56; 528 kbps key 34.70 -> 32.47, P 34.19 -> 33.20, after
33.17 -> 31.55, all 32.95 -> 32.93; 1056 kbps key 36.02 -> 36.76, P equal, after 34.26 -> 34.70.
So not a pure better-P pulse: at 528 kbps the key is 2.2 dB lower (CBR budget moving between key
and P frames), more than the "few tenths" a judged guard allows; it stands until explained. Worst-1 % frames: bodycam w1%Y1 +21 % (two clips).

## Cross-improvement round (2026-11-19, after reading rd-final)

Worst-six VC-1K J (the six clips both stages measured; fixed QP, mean of per-clip J, against the
landed Default) and gate-build instructions on ControlledBurn / Johnny / KristenAndSara /
WestWindEasy 720p, same build with the stage off:

| point | worst six J | eight-clip J | instructions CB / J / KS / WWE |
|---|---:|---:|---|
| margin 0.02, winner limit 1 λ | -8.6 % | -4.0 % | +5.0 / +6.5 / +6.9 / +9.3 % |
| **margin 0.03, winner limit 1 λ (Default now)** | **-9.8 %** | -4.7 % | +5.4 / +6.9 / +7.5 / +10.2 % |
| margin 0.05, winner limit 1 λ | -10.2 % | -4.9 % | (J/KS/WWE +8.3 / +9.6 / +11.4 %) |
| margin 0.03, no winner limit | -9.9 % | -4.8 % | |
| margin 0.03, intra energy ratio off | -9.9 % | -4.8 % | |
| margin 0.03, stage intra gate 0.01 λ | -9.7 % | -4.6 % | |
| margin 0.03, winner limit 2 λ | -9.9 % | -4.8 % | |
| + chroma priced (`h264.final_chroma`), margin 0.02 | -8.8 % | -4.2 % | +7.0 / +8.8 / +9.2 / +12.9 % |
| + chroma priced, margin 0.03 | -10.1 % | -5.0 % | +7.7 / +9.4 / +10.5 / +14.1 % |

Pricing chroma (rd-final's exact trials price all planes) buys 0.2-0.3 points of worst-six J for
2.0-3.9 % instructions: below the margin's own slope, so it stays off. The gates
(winner limit, energy ratio, intra gate level) move J by at most 0.2 points.

Margin 0.03 on the pool (2026-11-19 draw, same build stage off as anchor): L1 J -3.80 %
[-5.86, -1.99] n=24, L2 -2.26 % [-2.95, -1.65] n=48, L3 (single point, 600 f, n=108) -2.53 %
[-3.08, -2.02], every class better (videocall -4.93, pan -3.78, lowlight -3.24, drone -1.96,
crowd -1.60, static -1.46, bodycam -0.76 %), worse on 20 of 108 (max +4.3 %). Verdict WORSE on
one guard: the worst clip's periodic key pulse +0.68 dB (> 0.50; class mean within bound) on
external_antare_box_bwc_720p, whose J is -6.1 %. There the key frames are better, not worse:
anchor -> stage at 132 kbps key Y 31.18 -> 31.95 dB (key bits 99,750 -> 111,780, P frames' bits
-7 %), P frames before the keys 27.95 -> 27.91, all frames 28.66 -> 28.67; at 66 kbps key 26.80 ->
27.46, P 24.01 -> 24.13. The P frames got cheaper, rate control gave the keys the bits, and the
key stands further above its P frames.

final-check of the margin-0.03 Default (9aabdd60b) against 58ee4154d, 2026-11-19 draw (36 clips,
600 frames, CBR ladder, keys every 10 s): J -2.68 % [-3.13, -2.24], BETTER, no guard tripped.
Class-balanced J-full -2.5 % (bodycam -2.0, crowd -2.6, drone -2.0, lowlight -4.6, pan -2.9,
static -1.1 %), PSNR -2.9, VMAF -2.1, MS-SSIM -2.6 %; worse on 4 of 36 (worst
pool_meva_hospital_g301 +2.6 %); dKey1 -0.07 dB, dKeyN +0.06 dB; bodycam's worst-1 % frames
w1%Y1 +11.5 %.

Per preset (profiling builds, 30 frames QP 36, against 58ee4154d), margin 0.03:

| preset | Johnny | KristenAndSara | WestWindEasy |
|---|---:|---:|---:|
| Default | +7.16 % | +7.89 % | +10.82 % |
| Slow | +7.22 % | +6.91 % | +7.58 % |
| Fast (off) | +0.10 % | +0.10 % | +0.07 % |
| Faster (off) | +0.18 % | +0.16 % | +0.10 % |
| Veryfast (off) | +0.12 % | +0.13 % | +0.14 % |

The L3 losers of margin 0.02 (bodycam, pool_tango_360p, pool_meva_hospital_g301) do not lose at
fixed QP: margin 0.02 J -0.5 % [-1.0, +0.3] over six of them (meva_hospital +0.18, the rest
-2.0 to +0.3 %); with chroma -0.9 %. Their CBR losses come with rate control, as the key drop.

## Next

- Cheaper pricing would buy a wider margin (0.05 gives -4.9 % on the eight clips): reuse the
  winner's luma levels in the macroblock coder when it wins (SVT's MDS3 reuse), and a rate
  estimate exact on headers but cheaper on coefficients.
- The coded-cost walk (17 % of A's shadow gain, 30 % of B's) and splits are not in the stage.
- HEVC / VVC / AV1 / VP9 / AV2: wired 2026-11-20 (below).

## Exact H.264 pricing kernels (2026-11-19)

The CABAC counter indexes the cost table by packed state and bin. A
whole-macroblock price uses a single integer sum. The residual RD path
still keeps its per-part totals. The count of repeated unary bins uses one
cost lookup and multiply, with the live writer adapting on every bin.
An uncoded 4x4 still exits after its coded-block flag.

The 8x8 fusion trial quantises the column-pass vectors before storing
them and counts nonzero levels there. It uses the same coefficients,
rounding and zero-quadrant mask as the separate transform and quantiser.
The first fused version retained two clamps and added about 0.04% to
0.07% to whole-encode instructions over the CABAC build. Both clamps
are redundant within the documented 8-bit sample residual and level
ranges. Removing them made the fused kernel cheaper.

Callgrind on the Zen 4 build box used 30 public CTC frames, QP 36, H.264
Default, gate binaries. The control is `f23b8614c` via `binary_for.sh`.
Function counts include both final-stage and ordinary coding calls.

| Sequence | CABAC `mb_bits` Ir/call, before → after | 8x8 forward/quantise Ir per macroblock call, before → after |
|---|---:|---:|
| Johnny | 1,925 → 1,590 | 1,186 → 1,138 |
| WestWindEasy | 2,604 → 2,149 | 1,416 → 1,359 |

The CABAC change saved 0.32% and 1.20% whole-encode instructions
respectively. The tuned fusion saved a further 0.04% and 0.05% under callgrind.

| Change | Sequence | Zen 5 instructions | Zen 5 cycles | Jetson instructions | Jetson cycles |
|---|---|---:|---:|---:|---:|
| CABAC total | Johnny | −0.350% | −0.201% | −0.234% | −2.707% |
| CABAC total | WestWindEasy | −1.276% | −0.592% | | |
| Fusion after CABAC | Johnny | +0.128% | +1.169% | −0.018% | −0.072% |
| Fusion after CABAC | WestWindEasy | +0.279% | +0.222% | | |

The native Zen 5 sample had four shuffled links per side and four paired
rounds per link. Jetson used five alternating pairs. On Johnny every Zen 5
link slowed with the fusion (+0.40% to +2.45% cycles), so the branch
`bench/astra-h264-fused-20261119` retains the trial for reference.
The CABAC change alone reduced the measured final-stage surcharge from
6.83% to 6.77% on Johnny and from 10.24% to 10.05% on WestWindEasy.
The target of halving that surcharge remains open. Raw counts and the
trial patches are in `work/astra-kernels-20261119/`.

## The stage in HEVC, VVC, AV1, VP9 and AV2 (final-stage-wiring, 2026-11-20)

Branch `final-stage-wiring`; scratch `~/nanocodec-data/work/final-stage-wiring/`. Until
then only H.264 priced candidates (`CodecBackend::prices_final_candidates`); the rejected
VP9 (+5.6 %) and AV1 (+2.4 %) screens measured a stage that could only drop the DC intra
test (docs/analysis/silent-noop-audit-2026-11-20.md, (c) 1 and 2).

**Hooks, per codec** (`backend/final_cost.rs` in each crate; luma only, the codec's
largest transform, plain quantiser, the entropy coder's bit estimate at the contexts as
they stand, nothing coded):

| codec | skip vector | intra screen | coded cost |
|---|---|---|---|
| HEVC | merge candidate 0 of the reference being decided | planar/DC/H/V on the first TU, every TU from the reconstruction (the screen whole-CU pricing already used) | `luma_residual_cost` per TU (intra or inter rounding and scan) + mode bits; merged and uncoded = skip |
| VVC | merge candidate 0 (existing) | planar/DC/H/V, references gathered once per TU (`intra::predictions_into`) | `inter_cost::luma_cost` / `residual_cost` (the planner's `inter_leaf_cost` pricing) + mode bits; primary reference only |
| AV1 | NEARESTMV (list position 0, else zero) | DC, or DC/V/H/smooth/Paeth where `av1.inter_intra_search` searches | `residual_rd_cost` at the block's transform + mode and skip-flag bits |
| VP9 | NEARESTMV | the coder's `choose_intra_modes`, per transform block from the reconstruction | DCT/ADST per 32x32-capped transform, plain quantiser, coefficient-domain error, token bits + mode and skip-flag bits |
| AV2 | first derived reference vector, else zero | DC/smooth/smooth-V/smooth-H/Paeth | `BlockCoder::final_luma_cost`: one unsplit transform, coefficient estimate (the key planner's leaf pricing) + mode bits |

Engine changes (`decision.rs` `Finish::decide`): the ranking's own decision
(`intra_or_inter`) runs first; intra won through the directional estimate
(`decision.intra_directional`, AV1/HEVC/VVC), which the whole-block screen cannot price,
stands; where the stage agrees with the ranking, whole-CU pricing keeps the ranking's
margins; with `decision.final_intra_candidate` 0, intra stays the ranking's decision
(before, 0 dropped intra altogether). `decision.winner_walk_keeps_skip` (default 1) makes
the walk's skip exemption a setting. H.264 streams are identical (preset_identity).

**Skip exemption of the winner walk** (fixed QP, matched QP, draw fixedqp-2026-11-20,
quick level; J = PSNR-YUV/VMAF v1/MS-SSIM thirds, BD %, negative better; keeping the skip
vector unwalked against walking it):

| preset | J [90 %] | n |
|---|---:|---:|
| H.264 Default (walking it, against keeping) | +0.2 [+0.1, +0.5] | 22 |
| H.264 Slow (walking it) | +0.3 [+0.0, +0.6] | 22 |
| HEVC Slow | -0.2 [-0.3, -0.1] | 22 |
| VP9 Default | +0.3 [+0.1, +0.4] | 22 |
| AV1 Slow | +0.3 [+0.0, +0.4] | 23 |
| AV2 Slow | +0.5 [+0.2, +0.9] | 24 |

So the AV1 family walks it (`decision.winner_walk_keeps_skip` 0 in their
`DEFAULT_PARAMS`: there any vector may skip its residual, while H.264 `P_Skip` and HEVC
`cu_skip_flag` tie residual-free coding to the inherited vector). HEVC Slow pins 0 as
well: its final-check (33 clips, 600 f, CBR ladder) gave J +0.49 % [-0.13, +0.76] with
the drone `quality_low` guard tripped (+4.0). Streams of every preset are unchanged.

**The stage, fixed QP** (stage on against off, same build, Default unless named):

| codec | variant | J [90 %] | PSNR | VMAF | MS-SSIM | whole-encode instructions (Johnny / KristenAndSara / WestWindEasy, 30 f) |
|---|---|---:|---:|---:|---:|---|
| AV1 | engine defaults (margin 0.1) | +0.6 [+0.4, +1.0] | +0.1 | +0.9 | +0.2 | +12.8 / +10.3 / +12.1 % |
| AV1 | + directional intra kept | +0.3 [-0.0, +0.7] | -0.1 | +0.7 | -0.2 | |
| AV1 | no skip candidate (margin 0.03) | -0.1 [-0.3, +0.1] | -0.4 | +0.5 | -0.8 | +6.0 / +3.9 / +7.6 % (margin 0.1) |
| AV1 | skip only (intra to the ranking) | +0.4 [+0.2, +0.7] | +0.2 | +0.2 | +0.6 | |
| VP9 | engine defaults | +0.0 [-0.3, +0.4] | +0.3 | -1.3 | +0.6 | +10.3 / +10.7 / +5.8 % |
| VP9 | skip only, margin 0.1 | -0.6 [-0.7, -0.3] | -0.3 | -0.8 | -0.4 | +8.9 / +9.6 / +3.2 % |
| VP9 | skip only, margin 1 | -0.9 [-1.0, -0.6] | -0.5 | -1.3 | -0.6 | +10.3 / +11.2 / - |
| VP9 | skip only, margin 0.03, winner limit 1 λ, no pricing below 0.2 λ | -0.5 [-0.6, -0.2] | -0.3 | -0.7 | -0.2 | +1.3 / +1.8 / +0.7 % |
| HEVC | engine defaults | +0.1 [-0.2, +0.5] | -0.1 | -0.0 | -0.1 | +17.2 / +18.0 / +19.5 % |
| HEVC | skip only | +0.0 [-0.1, +0.1] | -0.1 | +0.1 | -0.1 | |
| VVC | engine defaults | -1.7 [-2.0, -1.3] | -2.2 | -0.7 | -2.4 | +10.3 / +9.8 / +19.9 % |
| VVC | skip only | -0.5 [-0.6, -0.3] | -0.5 | -0.5 | -0.4 | |
| AV2 | engine defaults | +0.6 [+0.2, +1.3] | -0.6 | +2.2 | -0.8 | +12.9 / +12.1 / +20.9 % |
| AV2 | skip only | -0.1 [-0.2, +0.1] | -0.2 | -0.2 | -0.3 | |

On the VC-1K dev set (8 clips, ranks ideas only): AV1 +0.9 (no skip candidate -0.3; with
`av1.inter_tx_split` 0 on both sides the same gap, +0.7 / -0.3, so the transform split is
not why AV1's skip candidate loses); VP9 -0.2, margin 1 -1.3, intra screened everywhere
-0.9. Not known yet: why AV1's skip candidate and the intra candidate of VP9/AV1/AV2 lose
outside dark content (PSNR and MS-SSIM gain on lowlight and static, lose on bodycam and
pan; VMAF moves against PSNR). The VVC cost is mostly downstream: the stage itself is
3.6 % of a 10-frame Johnny encode, the rest is the intra CUs it chooses being coded.

**Adoption (2026-11-21).**
- VVC Default: margin 0.03, winner limit 1 λ (H.264's values). Pool k 0.1, dCPU 8.2 %
  (draw 2026-11-21): L1 -1.89 % [-2.38, -1.41], L2 -0.80 % [-1.37, -0.34], L3 (108
  clips, single-point) -0.76 % [-1.18, -0.36] BETTER; final-check (34 clips, 600 f,
  ladder) J -1.79 % [-2.00, -1.49] BETTER, no guard (bodycam -3.0, lowlight -2.8, crowd
  -1.8, drone -1.3, pan -1.3, static +0.0 %). VVC Fast and Slow pin it off.
- VVC Slow (held): at the engine's margin 0.1, no winner limit, fixed QP -0.9 %
  [-1.2, -0.6]; final-check (34 clips, against dde12bf70) J -1.28 % [-1.54, -1.06]
  but the periodic-key pulse guard trips (+0.56 dB) on pool_external_meva_admin_720p_536p,
  whose own J is +2.3 % (static: otw_lots_064 +1.2, chirla_seq_024 +1.5 %): not a
  better-P pulse. With the Default's values inherited: J -0.37 % [-0.78, -0.28], the
  long-window pulse +0.56 dB on pool_crowd_MOT20_mot20_08 (J -0.7 %), absolute key
  quality not checked. Re-measured on the RD partition search base (e94d4c070):
  fixed QP (draw fixedqp-2026-11-21) margin 0.1 -1.2 % [-1.7, -0.8], Default values
  -0.7 %; final-check of margin 0.1 J -0.97 % [-1.27, -0.78] BETTER, no guard: landed
  (c1f6a14ea).
- VVC Default, cheaper points (fixed QP against the landed Default, draw
  fixedqp-2026-11-21): margin 0.02 -0.2 % at -0.1..-0.4 % instructions, intra energy
  ratio 2 -0.0 % at -1.1..-2.2 %, winner limit 0.5 λ +0.1 %; the pair (-1.7..-2.4 %
  instructions) on the pool k 0.1: L1 +0.45 % [+0.13, +0.81], stopped.
- VP9 Default (held, branch `final-stage-vp9-default`): skip only, margin 0.03,
  winner limit 1 λ, no pricing below 0.2 λ. Pool k 0.1, dCPU 1.3 %: L1 -0.13 %, L2
  -0.21 %, L3 -0.22 % [-0.33, -0.05] BETTER, but final-check +0.15 % [-0.08, +0.21]
  AMBIGUOUS (no guard; worse on 16 of 34).
- AV1, HEVC, AV2: no variant gains at fixed QP on Default; Slow (k 0) results below.

| Slow preset (fixed QP, quick draw fixedqp-2026-11-20) | stage | no skip | skip only |
|---|---:|---:|---:|
| VVC | -0.9 [-1.2, -0.6] | -0.6 [-0.9, -0.4] | -0.2 [-0.4, -0.1] |
| VP9 | -0.1 [-0.6, +0.3] | -0.2 [-0.6, +0.3] | -0.3 [-0.5, -0.2] |
| AV1 | +0.4 [+0.1, +0.7] | +0.2 [+0.1, +0.5] | +0.1 [-0.1, +0.2] |
| HEVC (draw fixedqp-2026-11-21) | -0.3 [-0.6, -0.0] | -0.1 [-0.3, +0.2] | -0.3 [-0.4, -0.1] |
| AV2 | +1.7 [+1.2, +2.2] | +1.6 [+1.0, +2.1] | +0.3 [+0.2, +0.5] |

VP9 Slow skip only at margin 1 / 4: -0.3 [-0.4, -0.2] / -0.2 [-0.4, -0.0].
final-checks of skip only (intra to the ranking), margin 0.1, against 1ea4bd5b7: HEVC
Slow J -0.17 % [-0.34, +0.02] BETTER, no guard: landed (3cad52e6e); VP9 Slow +0.14 %
[-0.29, +0.27] AMBIGUOUS: not taken (as VP9 Default).
