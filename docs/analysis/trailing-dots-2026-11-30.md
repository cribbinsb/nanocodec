# "Trailing dots" on the demo's opening comparison (2026-11-30)

The owner reported visible trailing dots on the demo page's defaults; x264, at a lower
PSNR, shows fewer. The owner then located them: around the woman's head, a dot at 2.77 s
and lines at 4.3 s. **Section "The owner's two artifacts" (second pass) has their
cause:** a moving edge's pixel is copied by motion compensation without residual onto the
flat wall next to a macroblock edge. P_Skip then carries it forward. A one-pixel error
quantises to zero, and the deblocking filter's own step tests leave it alone. Lone ±1
coefficients (decimation) are not involved. The first pass below, made before the
location was known, is kept as it was.

## What plays on load

`web/app.js` `OPENING_STREAM`: view A plays the pre-encoded x264 medium stream of
*Four People* (`xiph-four-people-x264-medium-854x480-30fps-400k`). View B is live
nanocodec **H.264 Default (medium)**, matched to it by `view-settings.js`
`matchingSettings`:

- 854x480 at 30 fps, 300 frames;
- CBR 400 kbps, peak 800, 1 s buffer;
- key interval 150;
- still-camera off, psy-rd off, BT.709 limited.

Source pixels are the hosted `clips/xiph-four-people-720p.mp4`, scaled as the page does
(`tools/web/source_frames.py`, through `make-reference-streams.py` `write_source`). The
equivalent CLI command (`web/options.js` `cliCommand`):

```
nanocodec encode --codec h264 --width 854 --height 480 --fps 30 --frames 300
  --intra-period 150 --qp 32 --bitrate 400 --peak-bitrate 800 --buffer-ms 1000
  --colour bt709
```

The deployed demo is built from c70afc70e (gh-pages `pkg/build.json`). Its native build
and HEAD 9e865dfac code **byte-identical** streams for this command (482 860 B). The
reconstruction matches ffmpeg's decode.

| stream | bytes | PSNR Y | U | V | YUV (6:1:1) |
|---|---|---|---|---|---|
| nanocodec H.264 Default | 482 860 (386 kbps) | 37.38 | 45.64 | 46.43 | 39.55 |
| x264 medium (the page's A) | 453 993 (363 kbps) | 35.41 | 42.78 | 43.64 | 37.36 |

## What the artifacts are (by inspection of local crops, never published)

Two kinds were found by viewing zoomed crops of reconstructions beside the source and x264:

1. **Speckle left behind a moving hand.** One example is the centre-left man's sweater,
   frames 171-176, macroblocks (27-29, 15-17). As the hand leaves, nanocodec leaves
   dark 1-2 pixel specks where it was. P_Skip and zero-residual macroblocks then copy them
   forward for several frames. x264 is clean there. The per-macroblock dump (a temporary
   local `NC_MB_DUMP` print, not committed) shows that the specks come from
   **Intra_8x8 macroblocks in P frames** (frames 171-174, sparse ±1-3 levels up to scan
   position 48), followed by skips. With `h264.intra8x8=1` (I_8x8 on key frames only) the
   specks at this spot are gone: +0.03 % bytes, -0.03 dB PSNR-Y on this clip. At other
   I_8x8 spots it made no visible difference.
2. **Salt-and-pepper texture on dark moving detail.** One example is hair at frame 77,
   macroblocks (34-36, 15-16). The reconstruction's high-frequency energy is above the
   source's in that region (Laplacian RMS 21.5 against the source's 14.0; x264 16.8),
   with more error (RMS 7.6 against x264's 6.4). These are dense inter blocks: many
   levels of 2-12 up to scan position 48. A lone-coefficient rule cannot touch them. No
   lever tried removed it (table below).

## Hypotheses tested

The table covers the demo encode only. A "≈" means that by eye at the crops above the
artifacts were the same as the default's.

| lever | bytes | PSNR-Y | artifacts |
|---|---|---|---|
| (a) decimation at x264/JM strength: `h264.eliminate_luma_8x8=4` | 483 103 | 37.28 | ≈ (lone-DC 8x8 blocks 33.6k → 3.2k) |
| (a) trellis off (`quant.trellis=0`) | 483 890 | 37.50 | ≈ |
| trellis on I_8x8 (`h264.trellis_i8x8=1`) | 483 467 | 37.40 | ≈ |
| CSF-weighted trellis (`quant.trellis_csf=2`) | 484 086 | 36.99 | ≈ |
| psy off (`decision.psy_strength=0`) | 483 511 | 37.40 | ≈ (hair HF 19.4) |
| variance AQ (`rate.aq_strength=1`, x264 has aq-mode 1) | 482 531 | 36.66 | ≈ |
| no QP cadence (`rate.cadence_period=1`, startup 0, leaf 0) | 491 313 | 37.20 | ≈ |
| no intra in P frames | 482 947 | 37.30 | worse (more speckle) |
| I_8x8 on key frames only (`h264.intra8x8=1`) | 482 985 | 37.35 | the sweater trail gone; hair ≈ |

- **(a) Lone small coefficients.** H.264 already has JM-style coefficient elimination,
  x264's DCT-decimate idea (`h264.eliminate_luma_8x8` 2.30, `_mb` 6, `_chroma_ac` 3.92;
  `nc-dsp` `h264_eliminate_luma_*`). Its 8x8 threshold rounds to 2; JM and x264 use 4.
  The default stream therefore keeps 33.6k lone-DC ±1 8x8 blocks (27 % of coded inter 8x8
  blocks). Raising the threshold to 4 removes 90 % of them, but the visible artifacts do
  not change. Elimination also runs before the trellis and is not re-run after it. The
  dump shows the trellis leaves lone ±1 levels behind, but they are not what is seen.
- **(b) Dirty skip.** It is real as a carrier: the specks persist through P_Skip and
  zero-residual macroblocks. However, their residual against the source is below the
  quantiser's zero bound, so an x264-style "residual quantises to zero" skip test accepts
  them too.
- **(c) Deblocking.** Default 0/0 is the same as x264's, and it is never skipped
  (`filter.deblock_skip_share` 1).
- **(d) Chroma.** No chroma speckle was seen. Chroma PSNR is 2.9 dB above x264's.

Frame-wide counts of isolated dots, made by several detectors, did **not** separate
nanocodec from x264. The detectors were:

- isolated high-pass error;
- flat-source 4x4 deviations;
- temporal dots;
- excess high frequency per 8x8 (mean 0.316 against x264's 0.288, blocks above 4: 1.73 %
  against 1.81 %).

The difference is local and is seen by eye, not in the frame-wide numbers.

## Open: what decides the fix

- **Where the owner sees the dots.** A timestamp, a region or a screenshot of the page
  would settle which of the two kinds above (or a third) is meant. Without it, a fix tuned
  to one crop risks overfitting to it.
- If it is kind 1, `h264.intra8x8` = 1 on medium is a candidate stream change. It needs
  the inclusion gate (both chips, CPU and BD-J on the CBR ladder) and a monotone ladder
  check. That requires a screen, so a budget decision.
- If it is kind 2, the lead is excess high-frequency detail in dense inter blocks at QP
  33-35 on dark texture. Next would be the 6-tap MC of a noisy reference, and inter 8x8
  levels beyond the dead zone. The levers tried here do not reach it.

## The owner's two artifacts (second pass)

The owner located them on the demo default: around the woman's head, a dot at 2.77 s
(frame 83) and lines at 4.3 s (frame 129). Both are on the flat wall just left of her hair,
and both were found in local zoomed crops (never published). x264 shows neither.

| | dot | lines |
|---|---|---|
| pixel | (543, 142), 17 too dark | (527, 159), 13-14 too dark, with short specks beside it |
| position | x mod 16 = 15, y mod 16 = 14 | x mod 16 = 15, y mod 16 = 15 |
| meaning | p0 of the macroblock edge at x = 544; p1 of the one at y = 144 | p0 of the macroblock edges at x = 528 and y = 160 |
| created | frame 74, MB (33, 8) P_L0_16x16, mv (-8, 0)/4, **cbp 0** | frame 123, MB (32, 9) P_L0_16x16, mv (-4, 0)/4, **cbp 0** |
| carried | frames 75-93: MB (33, 8) **P_Skip mv (0, 0)**, value unchanged | frames 124 on: MB (32, 9) **P_Skip mv (0, 0)**, value unchanged |
| nearest edges | x = 544 vs MB (34, 8), mv (-3, -1), no residual: **bS 0**. y = 144 vs MB (33, 9), mv (-4, 0): bS 1, but the speck is at p1 | x = 528 vs MB (33, 9), coded 8x8 levels in its lower-left quadrant on 124 and 126: bS 2. y = 160 vs MB (32, 10), P_Skip: **bS 0** |

These rows come from a temporary local per-macroblock dump (`NC_MB_DUMP`, not committed).
Its stream was byte-identical to the default's.

**The mechanism.**
1. A moving hair edge is motion-compensated with no residual, one or two pixels off. That
   leaves one dark edge pixel on what is wall in the next frame.
2. The wall is static, so the macroblock is coded P_Skip at (0, 0). Skip copies the speck
   unchanged for 19 frames (the dot) or for good (the lines).
3. Three things stop anything from correcting it:
   - Nothing can code it: a one-pixel error of 13-17 spreads over 16 transform coefficients,
     which all quantise to zero at QP 33-36. The P_Skip zero-residual test and RD are right
     to call the residual zero.
   - The deblocking filter does not touch it. The edge has bS 0 (no coefficients, vectors
     under one sample apart), or the speck itself is the step that fails the filter's test.
     At p0 the test is |p1 - p0| < beta; at the dot's frame-83 QP, beta is 11 and the step
     is 13-17.
   - The macroblock stays P_Skip, so nothing replaces it.

**Not the 8x8-transform internal-edge case.** Both pixels lie on 16-pixel macroblock
edges, not on 4-pixel edges inside an 8x8 transform. They are created by macroblocks with
no residual at all (cbp 0) and carried by P_Skip, which has no transform. Intra 8x8 is not
involved here. Its apparent cure in the first pass is a different stream that happens not
to land a pixel there.

### What removes them (demo encode)

| change | bytes | PSNR-Y | dot (543,142) at 78/83/88 | line (527,159) at 126/129/132 | frozen dots/frame (whole / head) |
|---|---|---|---|---|---|
| default | 482 860 | 37.38 | -15 / -17 / -17 | -15 / -14 / -13 | 16.0 / 0.49 |
| x264 medium | 453 993 | 35.41 | +5 / +2 / 0 | -3 / -2 / -1 | 66.1 / 0.02 |
| `h264.eliminate_luma_8x8=4` | 483 103 | 37.28 | +1 / +1 / +1 | -16 / -15 / -14 | 18.1 / 0.58 |
| `h264.inter_rounding_divisor=6` | identical stream: 5.60 already rounds to 6 | | | | |
| `h264.intra8x8=1` | 482 985 | 37.35 | +6 / +3 / +3 | -2 / +2 / +2 | 12.8 / 0.23 |
| `h264.static_skip=0` | 483 067 | 37.37 | -10 / 0 / 0 | -1 / -1 / +2 | 16.5 / 0.28 |
| deblock alpha/beta -2/-2 | 483 372 | 37.23 | | | 26.9 / 0.54 |
| deblock +1/+1 | 483 203 | 37.42 | | | 12.9 / 0.28 |
| **deblock +2/+2** | 483 054 | 37.40 | clean | clean | **12.1 / 0.12** |
| deblock +3/+3 | 483 572 | 37.35 | | | 8.3 / 0.12 |
| deblock beta +2 only | 483 482 | 37.42 | | | 9.8 / 0.17 |
| deblock alpha +2 only | 482 677 | 37.37 | | | 17.1 / 0.36 |

The frozen-dot count is computed as follows. Take luma pixels where the source is locally
flat (5x5 range < 12) and the reconstruction both differs from its 3x3 median by 8 or more
and from the source by 10 or more. Count those whose value has stood for at least 3 frames.
"Head" is the window x 480-640, y 100-240.

- **x264's whole-frame count is higher.** Its frozen pixels sit in the poster text and the
  bottom-right brochure stand, where "flat" is marginal, not on the wall. The head window
  is the owner's case.
- **By eye at both spots,** only +2/+2 (and x264) are clean in every frame shown. Beta +2
  alone leaves a faint dot at 126 and at 129.
- **Demo encode, default against +2/+2:** VMAF v1 90.02 against 90.14, MS-SSIM 0.99123
  against 0.99111. x264 scores 85.31 and 0.98781.

**Why stronger deblocking is the cure.** The speck cannot be coded (it quantises to zero)
and the skip is correct by RD. What removes it is a filter that accepts slightly larger
steps at block edges. That is beta, which gates whether the edge is filtered, and alpha.
x264 has the same 0/0 offsets, but it runs about 4 QP higher on this clip, where the
filter's tables are stronger. The strength rises monotonically with the offset and the
count falls with it.

### The other codecs (medium, same encode)

| codec | loop filters (medium) | frozen dots/frame (whole / head) | with stronger filtering |
|---|---|---|---|
| H.264 | deblock 0/0 | 16.0 / 0.49 | +2/+2: 12.1 / 0.12 |
| HEVC | deblock beta/tc 0/0, SAO | 1.9 / 0.03 | beta/tc +2/+2: 0.9 / 0.00 |
| VVC | deblock 0/0, SAO, ALF | 0.8 / 0.01 | |
| AV1 | deblock pick-from-Q (scale 1, sharpness 0), CDEF | 1.2 / 0.03 | |
| VP9 | filter level from Q (scale 1, sharpness 0) | 6.7 / 0.10 | level scale 1.25: 4.7 / 0.01 |
| AV2 | AVM qindex-derived deblock (delta 0), CDEF | 5.0 / 0.25 | delta +1: 2.1 / 0.04 |

- **Same direction everywhere:** stronger filtering lowers the count in every codec.
- **Very different size:** HEVC, VVC and AV1 are already near zero, through larger
  transforms and their second filters (SAO, CDEF, ALF). H.264 is 8-20x higher, and VP9 and
  AV2 sit in between.
- **No shared rule:** each codec's strength is its own syntax (H.264 alpha/beta offsets,
  HEVC/VVC beta/tc offsets, a VP9 level scale, an AV2 qindex delta). There is no one engine
  quantity they all share. The fix is therefore H.264's own deblocking offsets, with VP9
  and AV2 as follow-up candidates on their own syntax.

### Measured on five clips (CBR ladder, J_real, free on the build box)

The screen is `nceval.screen --local --no-staged --frames 150 --gate off`, on the
benchmark's CBR ladder, at H.264 medium, against the same build at its defaults. The clips
are the TRAIN set static_meva_hospital, crowd_mot17_09, bodycam_bc1, pan_jaad_0117 and
lowlight_pp22_004. It uses fixed clips, so it ranks the arms and is not adoption evidence.
bodycam_bc1 gave no BD (n/a in every arm).

| arm | J_real | crowd | lowlight | pan | static | verdict |
|---|---|---|---|---|---|---|
| deblock +2/+2 | +1.4 % | -0.3 % | **+3.2 %** (lowlight guard tripped) | (not scored) | (not scored) | WORSE |
| deblock +1/+1 | +0.2 % | -0.3 % | +1.2 % | -0.1 % | +0.1 % | WORSE |
| deblock beta +2 | +0.0 % | -0.6 % | +1.2 % | -0.0 % | -0.1 % | WORSE (neutral) |

In the +2/+2 arm, pan and static were left out of its stage, apparently because of a
failed first attempt's cache. Its two scored clips already decide it. These results agree
with the 2026-11-19 ledger rows: H.264 +1/+1 and +2/+2 gave no gain on VC-1K, and the
HEVC +2/+2 port was worse.

**CPU** (PC, CPU 14 under `tools/dev/host-timed.sh`, demo encode, 10 interleaved runs per
side): +2/+2 against the default is a 0.9994 median ratio, 823-837 ms against 825-834 ms.
That is nothing measurable, as expected: the offsets change only the filter's decisions.

## Conclusion (second pass)

- **Cause:** a motion-compensated edge pixel copied onto flat wall, then carried by
  P_Skip. It is too small to code at the medium QP of a 400 kbps 480p stream, and the
  deblocking filter's step tests (bS 0, or beta smaller than the speck) leave it alone. It
  is not lone coefficients, the 8x8 transform's internal edges, Intra 8x8 or chroma.
- **What removes it on the demo:** stronger H.264 deblocking. +2/+2 is clean at both of
  the owner's spots, at equal bytes, PSNR and VMAF. Beta +2 alone is almost clean.
- **What it costs elsewhere:**
  - +2/+2 is +1.4 % J (lowlight +3.2 %) on the five clips.
  - Beta +2 is J-neutral (+0.0 %; lowlight +1.2 %, crowd -0.6 %), leaving the frozen-dot
    count at 9.8 per frame against 16.0 and the head window at 0.17 against 0.49.
- **The gate:** neither passes the inclusion gate, which needs a strict front gain, so
  neither is landed.
  - Beta +2 is the only candidate that fixes most of what the owner sees without losing J.
    It is a perceptual change the metrics call neutral, so it is the owner's decision.
  - A real adoption would need the sized screen (budget) and both-chip CPU (nil here).
- **Other codecs:** HEVC, VVC and AV1 do not show the effect (counts 1-2 per frame). VP9
  and AV2 show it mildly, and stronger filtering helps them in the same direction. Their
  strength controls are codec syntax with no common engine quantity, so no shared rule is
  proposed. VP9 (level scale) and AV2 (deblock delta) are follow-up candidates on their own.
- **A structural fix, not tried:** price the peak per-pixel error in the skip and
  zero-residual decision (a P_Skip copying a pixel off by more than about a quantiser step
  on a flat block is refused, and the block is re-predicted). That would fix the cause in
  the shared skip test (`zero_residual.rs`) rather than filtering the symptom. It is a code
  change for a later brief, measured the same way.

## Third pass: why H.264 has the specks, and a structural fix (branch `trailing-dots-3`)

**What the other codecs have.** They do not avoid the specks by a different skip rule.
Their second in-loop filter removes the specks afterwards. Frozen dots per frame (whole
frame / head window), demo encode at medium:

| | on | filter off |
|---|---|---|
| HEVC, SAO | 1.9 / 0.03 | 7.8 / 0.04 |
| AV2, CDEF | 5.0 / 0.25 | 19.0 / 0.23 |

SAO's edge-offset classes correct exactly such local peaks and valleys. H.264 has no
second filter, and VP9 (6.7) has deblocking only. So the H.264 fix has to be on the
encoder side: stop choosing the speck.

**The mechanism (`crates/nc-encoder/src/peak_error.rs`, commit 815e3ddbf on branch
`trailing-dots-3`, not landed).**

- **One shared measure, `flat_peak`.** It takes every 4x4 whose source range is below
  `decision.peak_flat_range` (12), and the largest |e − mean e| of its prediction error,
  less that source range. What the source's own noise can explain is not a speck.
- **Policy, `PeakPenalty`:** `decision.peak_penalty` (strength, 0 = off) and
  `decision.peak_limit` (sample levels). The cost is strength · (peak − limit)² · 16.
- **Final decision stage:** each inter finalist (winner, skip vector) pays its speck cost
  on its screen cost and on its coded cost, because a residual that quantises to zero
  cannot remove the speck. A winner with a speck also opens the intra screen, since intra
  is the prediction a flat block can take without one.
  - The measure runs only where the candidate's squared error can hold a speck and the
    block is well predicted: (limit + 1)² ≤ SSE ≤ area · flat_range² / 4.
- **The engine's static-skip pre-check:** a static skip carrying a speck is not offered,
  so the block goes through the full decision. Cells that a clean static skip copied in
  the previous frame are not measured again (`SpeckMemory`).
- **Tests:** unit tests for the measure (including the strip path against the 4x4
  reference), the penalty, the memory, and a final-stage case where a speck lets intra
  win a coded tie.

**Measured (penalty limit 4).**

| | demo bytes | PSNR-Y | frozen dots (whole / head) | owner's dot and lines | J_real, 5 clips (4 scored) | H.264 instructions (callgrind, 60 frames) |
|---|---|---|---|---|---|---|
| off | 482 860 | 37.38 | 16.0 / 0.49 | present | | 1.634 G |
| penalty 1 | 483 470 | 37.38 | 16.5 / 0.21 | **clean** at 75, 83, 126, 129 | **-0.2 %** (crowd -0.6, pan -0.4, static +0.1, lowlight +0.3) | 1.967 G (**+20 %**) |
| penalty 4 | (similar) | 37.38 | 14.4 / 0.15 | one faint dot at 126 | **-0.4 %** (crowd -0.5, pan -1.0, static -0.1, lowlight +0.2) | |

- **Quality:** J improves, so this is not a perceptual trade-off: fewer stale specks is
  also better PSNR, VMAF and MS-SSIM.
- **CPU:** the cost is the measure. It runs about once per macroblock (finalists 56k and
  static pre-checks 35k calls over 60 frames, at ~3.2k instructions each). The compiler
  does not vectorise the fixed-array version.
- **The gate:** at H.264 medium's front slope k = 0.218, the gate needs
  dJ + k · dCPU < 0. So the CPU cost must fall below about 1 % (penalty 1) or 1.8 %
  (penalty 4).

**Other codecs.**
- At their medium presets, HEVC, AV1, VP9 and AV2 code identical streams with the penalty
  on. Their final stage is off, and the static pre-check never fires for them.
- With `decision.final_stage = 1`, the penalty does not help VP9 (6.8) or AV2 (3.9), but
  AV2's final stage alone cuts its frozen dots from 5.0 to 1.9: a separate lead for AV2.
- VVC (final stage on) stays at 0.8.

The mechanism is shared, but on this evidence it is an H.264 fix.

**Next steps.**
1. Move the measure into nc-dsp as a kernel (scalar reference, AVX2/AVX-512, NEON,
   simd128, checkasm). It is one pass of byte min/max, i16 differences and four-lane sums
   per row; about 1 instruction a sample would bring the overhead near 1 %.
2. Re-time on both chips and screen the penalty-4 rung (budget).
3. Deblock beta +2 stays the fallback option for the owner: J-neutral, no CPU cost, and
   it fixes most of the demo.

## Fourth pass: the measure as an nc-dsp kernel (branch `trailing-dots-3`, 459cb55da)

**The kernel.** `Dsp::flat_peak` (`crates/nc-dsp/src/flat_peak/mod.rs`) is one generic
body over the shared 16-bit lanes, with these tiers:
- the scalar reference;
- AVX2 and AVX-512 (16 lanes);
- NEON and simd128 (8 lanes).

**Checks.** `nc-checkasm` (`check_flat_peak.rs`) compares every tier with the scalar
reference: widths 4-64, heights in multiples of 4, random strides, flat sources with
sparse specks, extremes, and four flatness thresholds. All pass:

| tier | where | cases |
|---|---|---|
| AVX2 | PC | 4.81 M |
| AVX-512 | build box | 4.81 M |
| NEON | Jetson | 4.89 M |
| simd128 | wasm32 build only | not run |

There is no wasm runner on the box.

**Measure change: column segments.** The measure now works on segments of one column by
four rows, not on 4x4 squares. Even vectorised, the 4x4 version's per-square reductions
(store to the stack, scalar groups of four) cost about 1.7k instructions per 16x16, a
fifth of them stack traffic. Column segments keep every step lane against lane, with one
horizontal maximum per block.

**Assembly** (AVX2 strip loop): a straight run of `vpmovzxbw`, `vpsubw`, min/max,
`vpsllw`, `vpabsw` and `vpcmpgtw`/`vpand` for the flatness deduction. The row slices are
cut once per segment row, so the loads carry no per-load bounds checks.

**Static pre-check.** It is gated by the block's SSE (one `Dsp::variance`), and the
clean-copy memory no longer allocates.

**Instructions** (H.264 medium demo encode, 60 frames, penalty 1, limit 4, callgrind on
the PC):

| version | total instructions | over off |
|---|---|---|
| off | 1.634 G | |
| scalar 4x4 (third pass) | 1.967 G | +20 % |
| 4x4 kernel | 1.828 G | +12 % |
| column kernel | 1.731 G | **+5.9 %** |
| column kernel, MSE gate at limit² | 1.719 G | +5.2 % |

- **Where the remaining cost goes.** About 91k measures over 60 frames, roughly one per
  macroblock: 56k final-stage finalists and 35k static pre-checks. Each costs about 600
  instructions, about 55 M in all (3.2 %). Another ~1.2 % is the callers and the clean-copy
  memory, and ~1.5 % comes from the decisions themselves (more intra screens and pricing).
- **The tighter gate** (MSE at most limit²) saved 0.7 % but left specks at the owner's
  spots, so it was reverted.
- **Jetson** (Cortex-A78AE, NEON, one pinned core, 6 interleaved runs, tighter-gate
  build): wall time 1.042x (395 against 411 ms median).

**Effect of the column measure** (penalty 1, limit 4):
- Demo: 482 711 bytes, PSNR-Y 37.37.
- Frozen dots per frame, head window: 0.15 (0.49 off).
- At the owner's spots, frames 126 and 129 are clean; a faint dot remains at 83. The 4x4
  measure was clean at all four.
- J on the five clips has not been re-measured for this version (the 4x4 version gave
  -0.2 %).

**Against the 1 % target.** Not met. The measure still runs about once per macroblock.
Below 1 % needs one of two changes:
1. **Fuse it into the pass that already reads the prediction error.** That is the
   measurer's whole-sample and exact `prediction_variance` for finalists, and a
   `variance + peak` kernel for the static pre-check. The incremental cost would be about
   35 vector operations per 16x4 strip, with no extra loads or calls.
2. **Run it only on rungs where the front slope allows it** (H.264 slow/slower, k toward
   slower 0.129).

Either way, the inclusion gate needs J re-measured on both chips.

## Fifth pass: deblock beta +2 on more clips, by frame role and by QP (owner's questions)

**Setup.** `nceval.screen --local` on the PC: H.264 medium, CBR ladder, 150 frames, J
scored on the local GPU (VMAFx), against the same binary at its defaults.
- **Clips:** the 35 natural TRAIN/VAL clips of the main set, of which 31 got a BD (three
  bodycam clips and `static_cam29` gave none). The fast subset's 30 clips the owner named
  are sealed (`nceval.sealing`: release measurement only) and were not used.
- **Interval:** a 95 % bootstrap over clips of the per-clip J-full.

| arm | J (mean) | 95 % interval | static | texture | lowlight | crowd | pan | bodycam |
|---|---|---|---|---|---|---|---|---|
| beta +2, every slice | +0.37 % | [+0.05, +0.78] | +1.27 | +0.57 | +0.32 | -0.12 | -0.12 | -0.15 |
| beta +2, keys at 0 | +0.16 % | [-0.03, +0.37] | +0.60 | +0.47 | +0.03 | -0.10 | -0.10 | -0.10 |
| beta +2, non-base only | +0.14 % | [-0.03, +0.34] | +0.61 | +0.08 | +0.00 | +0.03 | -0.10 | +0.05 |
| beta +2 from slice QP 32 | +0.17 % | [-0.01, +0.38] | +0.63 | +0.40 | +0.08 | -0.03 | -0.12 | -0.15 |
| beta +2 from slice QP 36 | +0.09 % | [-0.06, +0.29] | +0.54 | +0.10 | +0.00 | -0.13 | -0.12 | +0.05 |
| beta +2 from slice QP 40 | -0.03 % | [-0.16, +0.12] | +0.04 | +0.12 | -0.00 | -0.13 | -0.17 | +0.00 |

**Where the effect sits by rate.** The arms are compared with the anchor at each rung
(achieved rates within 0.1 %).
- **Lowest rung:** every arm gains (median ΔVMAF +0.14 to +0.34).
- **Upper rungs:** every arm loses slightly (mean ΔVMAF -0.1 to -0.2).
- **The QP band:** it removes the upper-rung cost as the threshold rises. From QP 40 the
  beta offset is J-neutral, with no class harmed.

**The mechanism** (landed, default off): `h264.deblock_beta_offset_qp_from` makes
`h264.deblock_beta_offset` apply only to slices at that QP or coarser. A unit test covers
it, and a default encode is byte-identical.

**The decision.** No arm improves J, so none passes the inclusion gate (neutral is out).
On the demo stream of current main, the owner's four spots are already clean without any
offset (the stream changed since this morning), and every arm's frozen-dot count is
within noise of the default (8.9-11.2 against 10.2 per frame).
- **Option:** "beta +2 from QP 40" is a free, J-neutral setting for the demo or a preset,
  if the owner wants the stronger filtering where specks show.
- **Other codecs:** not carried over. Their strength controls are each codec's own
  syntax, and the effect measured neutral.
