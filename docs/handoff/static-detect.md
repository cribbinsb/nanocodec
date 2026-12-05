# Static-content detector (static-detect agent, 2026-11-09)

Goal (coordinator): a reliable static-content detector in the shared engine,
so the static-content levers (zero-vector shortcut, disposable frames / L1T2)
fire only on truly static content, not on crowd backgrounds, slow pans,
lowlight noise or handheld. Worktree `~/nanocodec-data/worktrees/static-detect`,
data `~/nanocodec-data/work/static-detect/` (`probe.sh` + `agg.py`: classifier;
`scr.sh`: staged J_real screens with frozen wrappers in
`targets/static-detect-s2/{flat,tl2}`; `cg.sh`: callgrind P instructions).

## The detector (`nc_analysis::still`)

Per 8x8 block, from pre-analysis' one-frame `is_static` (noise-aware zero-vector
SAD against the reference's source):

- **run**: consecutive static frames (`still.min_run`, default 8): entering
  takes several frames, one non-static frame leaves at once;
- **guard**: every block within `still.guard` blocks (default 1, a 3x3
  neighbourhood) must be static in this frame: the neighbourhood of a moving
  object never counts.

`FrameAnalysis::still` carries the map and its fraction. State is per
`Analyzer` (no globals); scene cuts need no reset (every block of a cut is
non-static). Cost: about 0.2M instructions per 720p frame (~0.4% of an HEVC
Fast P frame); the first version (per-block window slices, grid lookups) cost
2.5% and was rewritten as flat byte arithmetic.

## Classifier validation (TRAIN, 150 frames)

Oracle: a block is *truly static* when it is unchanged (same SAD limits as
pre-analysis, 8x8 and 4x4 quarters, luma) against each of the previous 8
source frames, so slow movers that pass a one-frame test fail it.
`crates/nc-analysis/examples/still_probe.rs`, all 24 TRAIN clips.

| detector | precision | recall | crowd prec. | static prec. | crowd blocks flagged | static flagged |
|---|---|---|---|---|---|---|
| pre-analysis `is_static` (run 1, guard 0) | 0.45 | 1.00 | 0.31 | 0.65 | 52% | 74% |
| run 1, guard 1 | 0.62 | 0.82 | 0.43 | 0.74 | 28% | 56% |
| run 4, guard 1 | 0.71 | 0.81 | 0.50 | 0.84 | 24% | 49% |
| **run 8, guard 1 (default)** | **0.82** | **0.80** | **0.56** | **0.97** | 21% | 42% |
| run 8, guard 2 | 0.87 | 0.64 | 0.59 | 0.98 | 13% | 35% |
| run 16, guard 2 | 0.89 | 0.51 | 0.62 | 0.98 | 11% | 27% |

Per class at run 8 / guard 1 (precision / recall): bodycam 0.87 / 0.65,
handheld 0.53 / 0.44 (1% of blocks flagged), lowlight 0.71 / 0.73, pan
0.85 / 0.83 (JAAD dashcams stop at crossings: those frames are truly static),
texture 0.57 / 0.55 (1%). The guard removes most false positives (edges of
movers); the run removes slow drift. Crowd precision stays near 0.56 because
the crowd sources' backgrounds drift slowly (source compression) past the
8-frame oracle: a zero vector is still right there.

Frame level (running average of the still fraction, weight 0.1, as the
adaptive structure keeps it): static clips 0.42-0.92 (but MEVA hospital
0.05-0.11: a noisy source the noise estimate under-reads), crowd up to 0.47
(mot17_09), lowlight up to 0.49 (jaad_0026), pan up to 0.41, bodycam /
handheld / texture <= 0.26. A minimum of 0.5 separates them, with little
margin.

## Wiring (all default off / unchanged)

- `still.min_run`, `still.guard`: the detector's settings.
- `decision.static_zero_vector` now reads the still map instead of the
  one-frame pre-analysis test (run 1, guard 0 reproduces the old lever).
- `layers.adaptive_min_still` (0 = off): the adaptive temporal structure
  layers a mini-GOP only while the running still fraction is at least this
  (entering needs it divided by `adaptive_enter_ratio`).
- **Structure fix:** a flat mini-GOP of an adaptive layered stream reported
  the stream's layer count, so every frame was a T0 "base" (no flat QP
  cadence, layered rate model). It now reports a flat position and codes
  exactly as a flat stream (HEVC Fast crowd_pp22_027 rate log identical
  frame by frame). Before the fix, HEVC Fast L1T2 that never layered lost
  J_real crowd +6.2%, pan +3.1%, static +2.1% (proxy-4, 60 frames) against
  flat. This changes every `--temporal-layers 2|3` stream with
  `layers.adaptive` 1 (the default); flat streams are unchanged.

## Lever screens (staged TRAIN J_real, 150 frames, vs the same preset flat)

CPU: host = callgrind P instructions (`cg.sh`), Jetson = core 3, 150 f,
3 rotated rounds (`jt.py`, on the Jetson in `~/nanocodec-data/work/static-detect`).
The J_real dCPU is measured on crowd09 + bc1, where these levers change
nothing, so screens below carry no CPU credit; static-clip CPU is reported
separately.

| lever | preset (k) | J_real TRAIN (full / low) | per class | CPU (static_cam22, 300 kbps) | verdict |
|---|---|---|---|---|---|
| `decision.static_zero_vector` 1 (detector-gated) | AV1 Fast (0.6) | proxy-4 +0.6 / +0.6 | crowd +1.9 / +2.1 (pp22_027 +3.3), static +0.2 | (fast-levers: -8.2% host cam22, ~0 on crowd/bodycam) | stopped (AMBIGUOUS, no CPU credit can make it pass) |
| L1T2 adaptive + `layers.adaptive_min_still` 0.5, before the structure fix | HEVC Fast (0.6) | proxy-4 +3.8 / +3.9 | crowd +6.2, pan +3.1, static +2.1 | | WORSE: the flat-in-L1T2 defect |
| same, after the fix | HEVC Fast (0.6) | +0.1 / +0.2 | every non-static clip within ±0.1 (the gate keeps them flat); static +0.8 / +1.0: cam22 +1.9 / +2.1 (MS-SSIM +4.0, flicker +0.06 dB), hospital +0.4, homes432 0 (never layered) | host -9.0% (frames 31-91), Jetson 0.962 (150 f incl. ~26 flat start-up frames) | WORSE (no guard; no CPU credit) |
| same | AV1 Fast (0.6) | -0.2 / +0.1, BETTER, no guard | static -0.3 / -0.2 (cam22 -1.2 / -1.0 but worst-1% Y +8.0, flicker +0.09 dB); bodycam -0.6 / +0.4, crowd -0.1 / +0.2 (unlayered clips move ±0.6 from header bytes shifting rate control) | (fast-levers: AV1 L1T2 host +1.9% cam22 / -2.6% homes390) | within noise; not adopted |

The gate does what it should: on every crowd, pan, bodycam, lowlight and
texture clip the HEVC streams are identical to flat. What remains is that
L1T2 itself barely pays on the static clips that do layer.

More HEVC Fast L1T2 on the five static TRAIN clips (150 f, vs flat), with
`adaptive_min_still` 0.4 so homes432 and both CHIRLA clips layer too:
cbr_base_step_ratio 0.35 J +2.8 / +2.5, flicker +0.09 dB (guard); 0.6
+4.4 / +4.1 (class guard). Every static clip that layers loses 0.4-8%. So
on these (already compressed) static sources L1T2 is not a quality win in
HEVC or AV1 under J_real; it is a CPU lever on static scenes only (HEVC
host -9%, Jetson -3.8% on cam22), which the J_real dCPU (crowd09 + bc1) does
not credit. Nothing was adopted into the presets.

**Structure fix screened on its own** (HEVC Default, TL2 adaptive, ungated,
before vs after the fix, staged TRAIN 150 f, k 0.1): J_real -0.8 / -0.6,
BETTER, no guard (crowd -1.9, pan -2.0, lowlight -1.1, bodycam -0.7, static
+0.8 / +1.0; flicker +0.03 dB, periodic pulse -0.21 dB). Flat (TL1) streams
are byte-identical to before in all five codecs (CQP and CBR, Fast presets).

## Still-block zero-residual skip (`av1.still_skip`, `hevc.still_skip`; removed)

History: both parameters and `still_skip_limit_scale` are gone; the shared static test
(`decision.static_skip`, `static_test.rs`, `encoder/static_skip.rs`) replaced them, and
`still_skip.rs` now holds only `StaticSkipTest` and the zero-vector copy. The record below
describes the removed mode.

`nc_encoder::still_skip`: on an inter leaf of at least 16x16 that the
stillness detector marks still, `try_static_skip` (now told whether the
block is still) tests the zero-vector residual of all three planes with the
shared pre-transform zero test (`residual_quantises_to_zero`, texture scale
1) against the backend's own quantisers, scaled by
`{av1,hevc}.still_skip_limit_scale`. On a pass the block is coded as the zero
vector with no residual (AV1 `skip`, HEVC skip or AMVP with `rqt_root_cbf`
0) without mode decision or transforms. Streams decode bit-exactly in our
decoders, dav1d, aomdec, HM and ffmpeg; with the params off every stream is
byte-identical (H.264/HEVC/AV1, Default and Fast).

CPU (host P instructions, static_cam22 300 kbps, frames 31-61, vs Fast;
detector `still.guard` 0 / `still.min_run` 4 unless noted):

| limit scale | AV1 Fast | HEVC Fast |
|---|---|---|
| 1 | +0.5% | +0.8% |
| 2 | -0.2% | +0.3% |
| 4 | -3.7% (-1.2% with the default detector) | -6.2% |
| 8 | -6.7% (-2.1% default detector) | -12.7% |

At scale 1 (the test nearly proves the residual is zero) only ~12% of the
offered still area passes (1.3% of the frame on cam22) and the test costs
more than it saves; the savings need scales of 4 or more. AV1 at scale 8 on
the cost protocol (frames 1-13): crowd09 -0.4%, bc1 +0.4%, cam22 -4.9%,
geometric mean -1.7%.

Quality, 150 f J_real (full / low) vs Fast on crowd_pp22_027 (cam22 stays
within +0.3%):

| limit scale | AV1 | HEVC |
|---|---|---|
| 1 | +1.1 / +2.5 | +3.4 / +2.9 |
| 2 | +3.6 / +4.6 | +5.5 / +4.7 |
| 4 | +7.2 / +7.9 | +7.2 / +5.4 |

AV1 at scale 8 on the staged TRAIN screen, proxy-4: J +1.6 / +1.3, crowd
class +4.2 / +3.6 (guard), pp22_027 +8.0: stopped. crowd_pp22_027 is the
clip the gated zero-vector shortcut also lost on: even residuals that
would quantise to zero are better served there by the full decision
(another vector, or sub-sample smoothing). With at most -1.7% CPU (x0.6 =
-1 J point) against a +1 to +8 crowd loss, the lever fails Fast at every
scale, and Default (k 0.1, the same quality loss for a sixth of the CPU
credit) is dominated, so it was not screened. Jetson not measured (nothing
to confirm). Not adopted; the params stay registered for the preset search.

## Next steps

1. Static-scene CPU needs a static-weighted dCPU (or a per-class CPU term)
   before any static-only lever can pass J_real; ask the coordinator.
2. Built and screened (above): the still-block zero-residual skip fails on
   crowd_pp22_027. Understanding why the zero vector is wrong there (camera
   vibration? sub-sample smoothing of a compressed source?) is the open
   question for any static shortcut.
3. The frame-level still fraction separates static from crowd/lowlight/pan
   with little margin (0.5 vs up to 0.49); MEVA hospital (noisy source)
   reads 0.05-0.11 because the noise estimate is low there.

## Against the reconstruction at HEVC (2026-12-02, reopened: readers fixed one by one)

> Historical (before the one-path bundle, 81c79b7a3, 2026-12-03): names removed options.

`analysis.recon_reference=1` is on for AV1 fast and medium only. The owner's ruling
(2026-12-02): a loss with it on is a defect in a reader, never a reason to stay on source
analysis. The first diagnosis here ("HEVC leaves 1.2-1.4x AV1's error per step", a
threshold question) was wrong: no static floor or error share moves the loss (meva stays at
+7.6..+8.9 % J for `recon_error_step` 0.1..1.0 and `recon_static_step` 0.6..1.5 on main
425afc54c). The losses are readers that took SADs against the reconstruction, coding error
included, for the scene's own change. All figures below: `nceval.quick --fast-loop`, 12 DEV
clips, CPU = instructions (ranking only), HEVC with recon on against off, unless said.

**The HEVC backend reads no analysis result of its own** except the still flag in its skip
test (`nc-hevc` `codec_backend.rs`): every reader below is engine code that HEVC's
parameters switch on (QP cadence and its motion gate, inherited depth, layer propagation at
slow), which AV1 fast and medium mostly do not. There is no codec-local threshold to fit.

| reader | what it read | evidence | state |
|---|---|---|---|
| rate control's temporal hint (`Complexity::from_preanalysis`) | `1 + sqrt(SAD)` against the reconstruction | meva 360p 424 kbps: 55,000 on every frame, 10,000 on the source, 36,000 where the scene moves; PSNR-Y 35.86 -> 35.24 dB at equal bytes | fixed, 4a7f4222d (`PreAnalysis::scene_change_sum`: the fresh source rows at distance 1, the corrected SADs further back) |
| sensor-noise estimate (`frame_noise`) | flat blocks' zero-vector source change, which holds camera motion | mean sigma lowlight_bdd 0.30 -> 0.56, ducks 2.51 -> 3.99; static share 0.40 read as 0.44, 0.07 as 0.17, so the cadence ran stronger | fixed, 0993a835e (min of best match and source change over the fresh rows) |
| static flag (planner never-split, skip offers) | SAD against the reconstruction under 0.15 x step | meva: static leaf area 0.74 on the source, 0.13 with recon, leaves +78 %; faster +17..+19 % instructions on still-camera clips | recon-others: flag from the corrected SAD |
| compensable share (`MotionAnalysis::compensable_share`; cadence motion gate, adaptive structure) | zero and best SADs both with the error | drone_c001 0.39 on the source, 0.18 with recon; lowlight 0.63 / 0.52 | recon-others: each SAD without the measured error |
| rate control's temporal noise (`frame_sample_blocks`) | min(best match, source change) | lowlight 0.34 on the source, 0.61 with recon | pending on `work/recon-hevc` (still blocks read the source change, moving ones the match without the error at the matched position, `ReferenceError::at`) |
| layer propagation (slow; `scene_blocks`) | match SAD less a frame-level 0.10 x step | slow, propagation off on both sides: drone_c001 +6.85 % J -> -0.66 %, chad +3.19 -> +0.62, drone_c004 +2.92 -> -0.71 | recon-others: `SceneBlocks` on the measured error |

Where HEVC stands (recon on against source analysis; 12 DEV clips, instructions, ranking only):

| rung | main 0993a835e | branch `work/recon-hevc` 1d2b51801 (scene grid, flag, hint) | what is left |
|---|---|---|---|
| faster | dJ -0.56 %, dInstr +7.85 %, score +1.86 | dJ +0.09 %, dInstr +7.59 %, score +2.43 [+0.57, +4.14] | the motion-search gates (below) |
| medium | dJ -0.03 %, +0.78 %, score +0.02 | dJ +0.27 %, +2.54 %, score +0.54 [-0.28, +1.41] | gates, `SceneBlocks` readers, the flag's scale |
| slow | dJ +0.87 %, +0.43 %, score +0.90 | dJ +1.26 %, +1.36 %, score +1.35 [-0.09, +2.96] | layer propagation (below) |

### The scene grid (first on branch `work/recon-hevc`; its scale and flag rule are superseded by the next section)

The owner's direction (2026-12-02): each reference slot already holds the half level of its
frame's SOURCE (the coded frame's own pyramid is swapped in at its refresh), so the scene's
change is measured source against source there, with no coding error and no correction.

- `ReconLevels::source_half` says whether a slot's half level was made from its frame's input
  (not from the reconstruction: a frame analysed without levels, or after a resize);
  `source_half_of(slot)` returns the level only then.
- `PreAnalysis::scene_sads`: per 8x8 cell, the zero-vector change between the input and the
  source of the frame in its reference slot, as a luma SAD, filled strip by strip in the pass
  (one `sad_quads_8x8_row` call on the two half levels gives a strip's cells). Accessors
  `scene_sad(cell)`, `scene_sad_sum(col, row, cells)`. One scale function,
  `luma_sad_of_level` (level SAD x 4 x the fourth root of the samples a level sample averages:
  5.66 for the 2x2 mean).
- The static flag and the static share are read from it (block limit from the source noise, no
  quantizer floor, no quarter and no chroma test), at any reference distance; rate control's
  hint reads it when the reference is not the previous input. Where it is `None` everything
  falls back to main's readers.
- Tests: `nc-analysis/tests/synthetic.rs` (tagged flat inputs, reconstructions 100 brighter:
  flat, L1T3 over two slots, a chain switching to layers and back, a frame coded into a slot
  without levels; every cell, flag and the share exact; the layered hint within 0.85-1.2 of
  source analysis) and `nc-cli/tests/scene_change.rs` through `Encoder::encode` for H.264, HEVC,
  VVC, AV1, VP9 and AV2 (flat, re-coded, keys every 4, L1T2, L1T3, the Default structure, held
  repeats: each frame's grid equals, cell for cell, the change against exactly one earlier
  input, the one the structure says). 6 of 6 pass.

Measured with it:

- **The flag against source analysis' own** (probe, 148 frames, static share by source flag /
  by the level at 5.66, blocks agreeing): lowlight_bdd 0.256 / 0.181, 0.918; ducks 0.065 /
  0.049, 0.977; drone_c001 0.884 / 0.877, 0.949; meva 0.885 / 0.927, 0.945; chad 0.722 /
  0.784, 0.911. **No single scale fits:** still noisy clips match at 8 (meva 0.886, chad
  0.740), moving-camera clips between 4 and 5: the level halves noise but not a smooth
  change. 4 x level SAD <= full SAD always; for pure noise the ratio is 8. Open: a rule
  fitted offline from recorded cells (the coordinator's plan A).
- **H.264 (the lead, on 464505e95 with its gates on `scene_sads`):** meva static search path
  94.4 % (91.2 % on source analysis), static-skip offers 78.9 % (76.9 %; 8-20 % before).
- **HEVC faster's still-clip CPU is the motion-search gates, not the flag** (frame_cost, meva
  360p rung 800, recon on vs off, d49f20a35): T0 frames +804,000 Ir of 13.35 M (+6.0 %), of
  which `sad_grid_best_64x64` +355,000, `SbSearchContext::run` +150,000, `scan_short` +89,000,
  `sad_scan_bounded` +81,000 and their wrappers +90,000: the zero-vector gates still read SADs
  against the reconstruction. The scene measurement itself is about +245,000 (1.8 % of that
  frame).
- **HEVC slow's loss is layer propagation, and the source levels recover it** (four clips,
  dJ / dInstr; main with recon -> flag only -> flag + `SceneBlocks` reading each block's zero
  term from `scene_sads` and its match at its vector on the source levels): drone_c001 +6.85 /
  +10.7 -> +7.63 / +9.2 -> +1.33 / +12.8; drone_c004 +2.92 / +14.9 -> +3.60 / +5.7 -> -0.97 /
  +10.2; chad +3.19 / +2.2 -> +2.72 / -3.5 -> +1.35 / +6.6; meva -8.29 / +7.2 -> -2.98 / -6.4
  -> +1.68 / +6.8. The match was a scalar loop over every block on every frame (about +8 %
  instructions): tag `recon-hevc-propagation-experiment`. To land: only where its readers run,
  then a row kernel if it still costs.
- **The displaced match must be exact in phase** (owner): read the reference's half level at
  whole positions only and make the input side from the luma at the matched phase; a mean of
  two level samples read a 3-sample pan of a detailed picture as 0.59 compensable where
  source analysis reads above 0.8.
- **AV1 against main with the grid** (1d2b51801; the base build may differ in kind, so the
  instruction figures are soft): fast dJ +0.48 %, dInstr +0.93 %, score +0.62 [+0.15, +1.20];
  medium dJ -0.15 %, +1.45 %, score +0.05 [-0.31, +0.45]. Fast loses on the still clips
  (chirla +1.25 % J at -7.6 % instructions, meva +1.31 % at -7.5 %, drones +1.3 / +2.5 %).

Tried and dropped: the compensable share from the source levels (within 0.05 of source
analysis on two of five clips single-evaluated, four of five with a small search; +4.7 %
instructions at HEVC medium as a scalar loop; tag `recon-hevc-share-wip`); a temporal-noise
sample at the half level (lowlight 0.730 against the source's 0.343, worse than main's 0.609);
the measured reference error for the static flag and the share (the least of many matches
lies below its own block's error, so `best - E` collapses and the share goes to 1 on still
scenes; and `SAD - E` splits still blocks where the error dominates).

Not the cause, checked: the quarter limit on the sampled static share (lowlight 0.445 ->
0.443 with it: the noise estimate was the cause); the step shares (above).

Tools: `--rate-log` columns `temporal_hint`, `static_fraction`, `compensable`,
`residual_sigma` and `cadence_offset` compared between recon off and on show each of these
directly, clip by clip; that is how they were found. (`--label-dump` changed the stream
slightly on 2026-12-02, meva frame 2: use it for shares, not for byte comparisons, until
fixed.)

### The scene rule, fitted offline, and the fixed costs (branch `work/recon-only`, 2026-12-02 late)

> Historical (before the one-path bundle, 81c79b7a3, 2026-12-03): names removed options.

Branch `work/recon-only` (worktree `recon-hevc`, on main e4410100f) holds the scene grid, the
H.264 lead's gates and thresholds (`recon-h264` c22aee187) and what follows.

**The record and the fit.** `--label-scene-cells` adds a `cell` table to the label dump (one
row per 8x8 analysis block of every frame with a reference: the level SAD and its four 2x2
quarters between the two SOURCE half levels, measured on either analysis path by
`nc_analysis::scene_probe`; pre-analysis' `sad_prev`, static flag and variance; `frame/scene`
holds the frame's static limit and reference distance). `tools/dev/fit_gate.py record
--decision scene` codes each condition twice (source analysis: its flag is the label; recon:
the features and the flag the encoder itself set) and joins them block by block
(`fit_gate_scene.py`; frames at different reference distances on the two paths are dropped,
and the level SADs of the two dumps must agree). `fit --decision scene` reports each rule's
false and missed static area per clip class, the hint scales, and the encoder's own flag
against the label.

Recorded: HEVC medium, rung 800, `layers.count=3 layers.adaptive=0` (reference distances 1, 2
and 4), 150 frames each of meva_school, chad_4_109 (still noisy), drone_c001, handheld_mot17_11,
lowlight_bdd100 (moving camera), vc1k android fast motion, ducks (fast motion): 10.9 M blocks.

| rule (static where) | fast motion false / missed | moving camera | still noisy | score (4 x false + missed, class mean) |
|---|---|---|---|---|
| 8 L <= T (chosen) | 0.16 / 4.98 % | 0.65 / 9.23 % | 4.58 / 3.58 % | 13.1 |
| 6.5 L <= T | 0.72 / 3.66 | 1.16 / 6.73 | 5.68 / 2.75 | 14.5 |
| 5.66 L <= T (the earlier scale) | 1.63 / 2.41 | 2.62 / 3.58 | 8.09 / 1.54 | 19.0 |
| 6.5 L <= T and 6.5 x largest quarter <= 0.4 T | 0.57 / 4.63 | 0.64 / 10.90 | 2.09 / 6.67 | 11.8 |
| 8 L <= T, or 5.66 L <= T and SAD against the reconstruction <= T | 0.70 / 3.09 | 0.73 / 8.18 | 4.59 / 3.55 | 13.0 |
| 4 L + 4 min(L, noise's level SAD) <= T (sigma model) | 0.52 / 3.51 | 5.16 / 3.84 | 12.95 / 0.64 | 27.5 |

- **Why nothing reproduces the flag closely.** On six of the seven clips the noise estimate
  reads about 0 (0.05-0.6; ducks 3.6), so the limit is the floor of 1 SAD per sample (T 64-75):
  a block's level SAD is then 0..16 in whole steps, and the 2x2 mean's rounding decides. The
  still clips' change is uncorrelated (luma SAD / level SAD about 6-7, pure noise 8), the
  moving clips' is smooth (4.1-4.4); the estimated sigma does not tell them apart (meva and
  chad read 0.05-0.09: their change is coding flicker in texture, not flat-block noise).
- **One rule, one conversion (`scene_change::LevelSad`).** luma SAD = 4 L + 4 min(L, T / 8)
  for the 2x2 mean (in general 4 L + 4 (k - 1) min(L, T / (4 k)), k the level's shrink of
  uncorrelated change): the part of the level SAD up to the static limit counts double. Its
  "<= T" is exactly 8 L <= T, and as the temporal hint (sum of 1 + sqrt) it reads 0.94-1.06 of
  source analysis' on all seven clips (per clip: chad 0.94, drone 1.06, ducks 0.93-1.01,
  handheld 1.01, lowlight 1.04, meva 0.99, android 1.04), where one scale reads 0.86-1.17
  (the scale that equalises the hint is 4.1-4.4 on moving clips, 6.3-6.8 on still ones; 5.66
  read ducks' layered hints 11-13 % high). The flag, the share, the hint and the lead's
  gates and thresholds (`motion/zero_sads.rs`, `motion/scene_match.rs`) all read it.
- **The encoder's flag against source analysis' at HEVC faster** (rung 800, shipped layering,
  150 frames; static % of area by the flag / by source analysis, false, missed): vc1k android
  16.8 / 28.5, 0.06, 11.73 (main with recon read 57.1 against 30.2); handheld 10.8 / 20.4,
  0.10, 9.73; ducks 4.3 / 6.7, 0.21, 2.61; meva 88.6 / 88.6, 2.62, 2.58. So the flag no
  longer passes moving blocks; it now misses a third of the static blocks of moving-camera
  clips (blocks whose whole change is a smooth step of under one level: the level reads them
  at 4 L, the rule at 8 L). A texture-dependent scale (8 on blocks of variance over 256, 5 on
  flat ones) measured 0.70 / 2.31, 1.01 / 6.69, 4.60 / 3.47 (score 12.6): a candidate if the
  missed blocks' CPU matters; not built.
- **`--label-dump` and the stream:** not reproduced at this head. meva 60 frames, HEVC medium,
  H.264 veryfast and AV1 fast, recon off and on, plain against a dump with the leaf, scene
  cell, static-trial and intra-trial tables: identical md5 in all 18 pairs (the re-code replay
  fix f06954437 is in the base).

**Fixed costs** (`frame_cost.py`, which now has `report --by call`: each caller's calls of
each callee, e.g. `--match memset`). H.264 veryfast, ducks 720p, recon on against off, per
frame class T0 / T1 / T2 (65 / 38 / 25 M Ir):

- the per-frame `memset` (+115,000 and a 29,000 `calloc`) was `ReferenceErrors::begin`, the
  reference-error grid: the grid is removed (no reader was left; 970 lines);
- `FrameCosts::of` (+104,000, of which 72,000 `realloc` growth): scene detection is off in
  every preset, so the costs are no longer summed without a detector;
- the scene measurement itself: `sad_quads_8x8_row` +62,000 and the per-cell finish in
  `PrePass::run_to` +189,000 (13 Ir a cell): 0.38 % of a T0 frame, 0.66 % of T1, 0.98 % of T2;
- still paid, all from the kept quarter rows (to go with them): the noise reader over
  `frame_sample_blocks` (+270,000 to +420,000; the nested iterator is slower than the
  gathered vectors it replaced: read row slices instead), `SourceChangeRows::publish` (a
  29,500 copy), the second still tracker (+55,000 to +88,000).

### State of `work/recon-only` at 401484d27 (2026-12-03 00:50): what is in, what the loops say, what is next

> Historical (before the one-path bundle, 81c79b7a3, 2026-12-03): names removed options.

In, on main e4410100f (NOT landed; check, clippy, analysis 81, encoder 458, CLI integration
76 tests pass; `preset_identity` against main: 369 of 387 streams identical, the 18 that
differ are AV1 fast and medium, which ship `analysis.recon_reference=1`):

- the scene grid, one conversion and static rule (`scene_change.rs`), the lead's gates and
  thresholds, the label dump's cell table and `fit_gate --decision scene`;
- **the reference-error grid removed** (986b24860);
- **`SceneBlocks` source against source** (0ee8f9f90, `source_match.rs`): zero term from the
  scene grid, match term on the reference's SOURCE half level at the block's vector (phase
  exact; an odd vector at the right or bottom edge reads the level position before the
  corner), asked per frame through `Analyzer::set_scene_matches` only when a reader is on
  (persistence, layer propagation, base MC concentration, first-key refinement); zero
  vectors and zero terms are not measured. 0.82 M Ir per HEVC slow inter frame (0.33 %),
  0.41 M at medium: no kernel. Without both grids the reader gets the raw field.
  `analysis.recon_error_step` and the allowance are deleted (36d7e9e83);
- **the kept quarter rows removed** (19bb682d0): every reader of `source_sads` / `sampled`
  reads the scene grid (`scene_match`: the smaller of a block's best match and its scene
  SAD, for the frame-level scalars; `PreAnalysis::scene_change(cell)` for the reuse term and
  the noise skip); the second still tracker, `analysis.recon_static_step`, the static floor
  and `ReconSettings` are gone. On the recon path every pre-analysis fills the half level
  from the input, so a frame that builds no search levels (`hme_from_seed`) still measures
  its grid and leaves its source level in its slot. The one frame after a resize has no
  grid: its static flags are cleared, the share is 0, the hint reads the blocks' own SADs.
  **Frame hold's exact repeat** needs no kept pixels on either path: equal block statistics
  and equal 64-bit hash marks of every fourth block row (`row_marks.rs`) against the last
  coded frame; a change confined to the unmarked rows that keeps every 8x8 sum and spread
  could pass;
- `analysis.scene_static_slack` (default 1: the fitted strict rule; 1.41 is the earlier 5.66
  scale, 2 is 4 L <= T).

Fixed cost now (H.264 veryfast, ducks 720p, recon on against off, T0 / T1 / T2): +1.39 /
+1.47 / +2.06 % (+2.07 / +3.08 / +5.81 % before the kept rows went). Left: the scene pass's
per-cell finish in `PrePass::run_to` (+186,000 Ir, 13 a cell) and its kernel (+63,000). On
the source path the row marks cost +45,600 Ir a frame and the kept rows' copies are gone:
net -51,000 to -62,000 a frame (exact for the streams, by `preset_identity`).

Instruction fast loops (12 DEV clips, ranking only), recon on against source analysis on the
same build unless said:

| rung | before B and G (38fe7ae39) | with B (36d7e9e83) | with B and G (401484d27) | same, slack 1.41 |
|---|---|---|---|---|
| H.264 veryfast | dJ +0.33 %, dCPU +1.96 % | | +0.10 / +3.32, score +1.26 [+0.03, +2.64] | -0.25 / +2.10, +0.48 [-0.42, +1.64] |
| H.264 medium | +0.59 / +1.66 | | not run | |
| HEVC faster | +0.24 / +3.79 | | not run | -0.11 / +6.38, +1.85 [+0.10, +3.59] |
| HEVC medium | +0.54 / +2.68 | +0.10 / +4.24 | not run | |
| HEVC slow | | +0.09 / +7.61, +0.58 [-0.11, +1.32] | +0.39 / +9.41, +0.99 [+0.09, +1.99] | +0.29 / +7.14, +0.75 [-0.15, +1.75] |
| AV1 slow | | +0.42 / +7.36, +1.03 [+0.16, +1.98] | not run | |
| AV1 fast against main's recon path | +0.73 / +0.49, +0.80 [+0.15, +1.54] | +0.37 / +0.17, +0.39 [-0.50, +1.38] | +0.53 / +2.03, +0.84 [-0.20, +1.97] | no result (the run printed none) |
| AV1 medium against main's recon path | +0.13 / +1.46, +0.33 | +0.03 / +1.49, +0.24 [-0.57, +1.00] | not run | |

The static test switched on with recon on both sides (38fe7ae39): HEVC faster 0.5 dJ -0.02 %,
dCPU +0.06 %; AV1 veryfast 0.7 +0.01 / +0.10; VVC faster 0.5 -0.01 / +0.01 (on main: +0.85 /
-0.32, +0.71 / -0.78, +0.56 / -0.55). Neutral: the loss went with the flag's over-read, and
so did the gain. No case for switching it on outside H.264.

What these say, and what is not known:

- **Quality is level at HEVC and H.264 (within +-0.4 % dJ); instructions are not.** The
  target (within about +1 % of source analysis at H.264) is not met in the loops: +2.1 to
  +3.3 % at veryfast, +7 to +9 % at HEVC slow and AV1 slow.
- **The kept-rows removal made the loops' CPU worse** (H.264 veryfast +1.96 -> +3.32 %, AV1
  fast against main +0.17 -> +2.03 %, HEVC slow +7.61 -> +9.41 %) although the fixed cost on
  ducks fell. Which of its behaviour changes does it is NOT KNOWN (candidates read in the
  code, unmeasured: the noise estimate now from every sampled row's smaller of match and
  scene SAD; the reuse term and the still runs now on the scene flags at the reference's
  distance instead of the previous input's; the always-built half level). First step: the
  per-clip table of the veryfast loop against the 38fe7ae39 one, then `--rate-log` columns
  (`residual_sigma`, `static_fraction`, `cadence_offset`) on the clip that moved most.
- **The slack helps where measured** (veryfast score +1.26 -> +0.48, HEVC slow +0.99 ->
  +0.75): the offline weight of four false blocks to a missed one was too strict for cost.
  The default is still 1 (the tests and the module doc state the strict rule); switching it
  to 1.41 needs the synthetic test's still check and the doc updated, and one more loop at
  HEVC faster and AV1 fast.
- **HEVC slow's +18 % instructions on drone_c001** (frame_cost, 36d7e9e83) is deeper
  partitions (64x64 kernels fall, 16 and 32 rise, `code_residual` +6.3 M Ir a frame). I
  first put it on the flag's missed static blocks; the slack loop does not bear that out
  (+9.41 -> +7.14 % only). NOT KNOWN. The planner's readers that still take SADs against the
  reconstruction, fitted on source matches: `MotionAnalysis.sb` (`me_dist`, the depth
  limits, `partition_plan.rs`), `aggregated`, and the fine field's vectors.
- meva loses 2.8-3.7 % dJ at H.264 and HEVC (38fe7ae39) with every frame-level reader equal
  to source analysis' (H.264 medium: hint 11,050 against 10,972, static share 0.887 / 0.886,
  residual sigma and cadence equal; compensable share 0.034 / 0.096). Block-level: the
  static search path takes 22.2 % of the area against 31.7 %, trellis work is +25 %. Not
  traced further.

Next, in order: (1) find what in 19bb682d0 moved the loops (above); (2) the planner's SAD
readers at the slow rungs (frame_cost `--labels` on drone_c001, HEVC slow, then the depth
limits' inputs with and without recon); (3) slack 1.41 as the default if (1) and (2) leave
it better; (4) the scene pass's finish as one vectorised row pass if it still matters after
that; (5) only then the local screens (AV1 fast and medium against main must not get worse;
H.264 veryfast / medium / slower; HEVC faster / medium / slow) and the landing: the
mechanism cannot land before AV1 fast and medium are at least level with main, because their
streams change. Known small defects left: `noise_skip` reads one frame of coding error after
a resize; `scene_sad_at` can read an unextended half-level border when `hme_level1` is off
(on in every shipped recon preset).

### Blocker (1) found: the interleaved search read no scene grid (2026-12-03 01:15, successor agent)

Measured (`frame_cost`, H.264 veryfast, chad, 60 frames, recon on both arms, 36d7e9e83 against
401484d27; `remote-out/a-chad`): bytes equal to within 1 % frame by frame, +2.06 M Ir a T0
frame (+5.4 %), all of it the motion search: `SbSearchContext::run -> zero_grid` 22.2 M ->
0.69 M Ir over the 59 frames (the static and one-position paths, 31 times fewer),
`JudgedSads::of` 3.5 M -> 0.3 M (it returned `None`), `evaluate_x4` +1.45 M and the window
scans +1.1 M a frame. The label dump still read 83.3 % static search on both arms.

Cause, read in the code and then confirmed by the loop below: the search that runs
interleaved with the pre-analysis pass (`RowMotion`, taken when the pass fills the half
level) reads `PrePass::so_far()`, and the scene grid was attached to the `PreAnalysis` only
in `PrePass::finish`. So on those frames `JudgedSads::of` and `scene_match` saw no grid and
the gates judged SADs holding the coding error. Before 19bb682d0 H.264 veryfast's base
frames reuse HME seeds, built no half level and searched after the pass (grid present);
19bb682d0 builds the half level on every recon frame, so every frame took the interleaved
search. Frames that built their pyramid were wrong before it too (every HEVC frame).

Fix (5ce5ca9ea, WIP commit): the grid lives in the analysis so far
(`PrePass::analysis.scene_sads`, filled strip by strip; `ScenePass::strip` writes into it).
H.264 veryfast fast loop, recon on against source analysis: dJ +0.02 %, dCPU +0.45 %
(was +0.10 / +3.32). Other rungs: see the table in the next successor section.

### Blocker (2) and the static rule (2026-12-03 02:00, successor agent)

> Historical (before the one-path bundle, 81c79b7a3, 2026-12-03): names removed options.

**Branch now: `work/recon-main`** (worktree `recon-hevc`): `work/recon-only` squashed onto main
aaf8776c0 as one WIP commit (f77f1a83b; ten conflict files resolved: main's `PictureUse`,
the `luma_sum` removal, `SbBest::block` restored for `quadrant.rs`, AQ persistence gone).
`work/recon-only` (ec9e4f50a) keeps the step-by-step history. Side worktrees `recon-grid-rm`
and `recon-prop` are removed.

Blocker (2), HEVC slow, measured with `frame_cost` (`remote-out/b-drone`, `b-ducks`, recon on
against off at 5ce5ca9ea):

- **A uniform +6.6 % on every moving clip was the scene match itself**, not the planner:
  `SourceLevels::matched_under` 8.3 M + `luma_span` 4.5 M Ir a frame on `ducks` (about 890 Ir a
  moving block; the 0.82 M quoted earlier was a mostly still clip). Now the input's level is
  built once a frame at each phase a vector's parity needs (`PhaseLevels`, the level's own
  kernel) and a block's match reads two planes: 12.8 M -> 6.3 M Ir a frame, streams
  identical (`remote-out/c-ducks`). Still about 430 Ir a block (`matched_under` self 3.1 M,
  `level_block` 2.0 M, the level builds 1.2 M of which 0.63 M is the downscale kernel's
  scalar tail on the 639-wide odd-phase planes): a candidate for more.
- **The rest was the static flag**: on `drone_c001` 43.9 % of the area was offered a whole
  static block against 70.2 % on source analysis (static share of cells 0.87 against 0.94),
  so 64x64 blocks split (the w64 kernels fall, w16 and w32 rise, +18.5 % Ir). The rule is now
  **static unless the level shows a change: 4 L <= T** (`scene_change.rs`; the earlier strict
  rule read all of L as hidden noise, 8 L <= T). `analysis.scene_static_slack` is removed.
- Not the planner's `sb` / `me_dist` readers: not needed to explain the cost; not measured
  further.

Fast loops, recon on against source analysis, 12 DEV clips, instructions (ranking only):

| rung | strict rule, 5ce5ca9ea | 4 L <= T, b3b773871 (before the rebase) |
|---|---|---|
| H.264 veryfast | dJ +0.02 %, dCPU +0.45 % | -0.27 / -3.23 (at 5ce5ca9ea with slack 2) |
| H.264 medium | +0.24 / +1.68 | +0.06 / -0.85 |
| HEVC faster | -0.04 / +2.74 | -0.31 / +1.81 (5ce5ca9ea, slack 2) |
| HEVC medium | -0.02 / +3.48 | -0.36 / +0.09 |
| HEVC slow | +0.34 / +7.25 | +0.16 / -0.17 |
| AV1 slow | +0.24 / +6.89 | -0.33 / -0.67 |
| AV1 fast against main's recon path | +0.36 / -0.25 | see the rebased table |
| AV1 medium against main's recon path | -0.14 / +1.49 | see the rebased table |

Readers against source analysis with the 4 L rule (HEVC medium, 60 frames, mean over inter
frames, source analysis / recon; `--rate-log`): the temporal hint is within 6 % except
drone +9 %; **the static share now reads high** (drone 0.915 / 0.961, ducks 0.083 / 0.32,
meva 0.904 / 0.965, chad 0.698 / 0.848, lowlight 0.24 / 0.281, handheld 0.171 / 0.204,
aboda 0.844 / 0.886), where the strict rule read low (drone 0.94 -> 0.87, ducks' first
frames 0.46 -> 0.16); the noise sigma reads 30-35 % high on drone and chad; **the
compensable share is still read with the coding error** (drone 0.377 / 0.131, chad 0.365 /
0.128, handheld 0.776 / 0.649): `MotionAnalysis::compensable_share` sums `sb` SADs against
the reconstruction. Not fixed: no loop shows a loss from it (the cadence offsets agree to
0.03), and a scene version needs each block's match without the error (the scene matches,
paid only on frames that ask).

Coordinator's notes for after the mechanism (2026-12-03 01:52): fast loops with at most 6
workers, one at a time; `docs/handoff/engine-cpu.md` "Per-frame constants 2026-12-03" has
patches meant for these files (reuse grids in `RowSearch::new` / `PrePass::new`,
`frame_noise` without the unzip, `StillTracker` lending its grids, the pre-pass summing the
spatial hint); loop recon on with `decision.static_skip_early=2` at H.264 veryfast and HEVC
faster (the early test may accept from `PreAnalysis::reference_sad` without reading luma).

### Rebased state and checks (2026-12-03 02:20)

> Historical (before the one-path bundle, 81c79b7a3, 2026-12-03): names removed options.

`work/recon-main`: f77f1a83b is the squashed mechanism on main aaf8776c0 (the screened and
checked build); on top, two exact commits to the scene match (phase levels built before the
blocks are read, matches gathered a row at a time: `ducks` HEVC slow another -0.42 % Ir a
frame, streams identical, `remote-out/c-ducks4`; the match is now about 5.4 M Ir a frame
there, 2.6 %) and the handoff.

Checks on f77f1a83b (build box): clippy `--workspace --all-targets -D warnings` clean;
tests analysis 59 + 3 + 19, encoder 432, CLI 53 + 76 integration (frame_hold, scene_change,
static_recovery among them) pass; `check_encode_paths` passes; `preset_identity` against main
aaf8776c0 369 / 387 identical, the 18 that differ are AV1 fast and medium;
`landing_conformance.py` 732 / 732 bit-exact in every decoder, and 732 / 732 again with
`--param analysis.recon_reference=1` on every codec and preset.

Fast loops on the rebased build against MAIN (its recon path), 12 DEV clips, instructions:
AV1 fast dJ +0.09 %, dCPU -4.56 %, score -0.60 [-1.40, +0.05]; AV1 medium -0.39 / -0.48,
score -0.45 [-1.32, +0.36]. The recon-against-source loops were not repeated on the rebased
build (the coordinator asked for no loops beside the timed screens).

**The AV1 screen against main** (local adoption screen, 63 clips, timed;
`scratch/recon-hevc/screen-av1b.json`; a first run ended NO VERDICT on a page-cache
refusal, V5, while another agent's fits held 45 GB): fast dJ -0.62 %, dCPU -1.06 %, score
-0.78 [-1.29, -0.25], upper bound below 0 but "NO VERDICT (paid screen required)" because
the CPU check split (6 pairs: time -5.11 %, instructions -2.93 %, gap 2.18 points; both
faster); medium dJ -0.47 %, dCPU +0.95 %, score -0.33 [-0.86, +0.25], DOES NOT IMPROVE by
the gate (mean better than main), CPU check agrees. Clips to look at: fast
`pool_lowlight_cevo_inof_md_indoor_night_ohcam_0` dJ +8.5 %, medium
`external_otw_portrait_crowd_1080p` +9.5 %: not looked at yet.

**Landed: 174319cec on main (2026-12-03 02:55)**, one commit (`work/recon-main-steps` keeps
the WIP steps, `work/recon-only` the pre-rebase history; both can be deleted once nobody
wants the steps). Its message carries `Reverts:` lines for the six commits whose mechanisms it
replaces by design (the land guard reads the removals as reverts). `land.sh --verify streams`
was started at 02:56 (`run/land-logs/verify-streams-174319cec.log`): read its end before
quoting numbers from this head.

**The H.264 switch screen** (recon on against source analysis, build f77f1a83b, local timed
screen, `scratch/recon-hevc/screen-h264.json`). Every line reads "NO VERDICT (paid screen
required)": time and instructions disagree, time always the better.

| rung | clips | dJ | dCPU (time) | score | CPU check: time / instructions |
|---|---|---|---|---|---|
| veryfast | 62 | -0.42 % | -7.03 % | -2.87 [-3.71, -2.18] | -11.83 % / -1.37 % (6 pairs) |
| medium | 63 | -0.03 % | -4.08 % | -0.92 [-1.50, -0.35] | -4.44 % / +0.28 % |
| slower | 16 (futile at stage 1) | +0.57 % | -2.74 % | +0.54 [-0.34, +1.80] | -2.89 % / -0.37 % (3 pairs) |

**Decided and done (coordinator, 2026-12-03 03:00): no paid screen; each rung judged under
both CPU readings.** H.264 veryfast, faster, fast and medium analyse on the reconstruction
(`analysis.recon_reference` 1 in H.264's `DEFAULT_PARAMS`; slow and slower pinned 0 with the
slower figures: remediation list, the crowd clips below). `preset_identity` against
174319cec: exactly those four rungs change (36 of 387 streams); H.264 landing conformance
61 / 61, static_recovery and the codec's tests pass.

**Why time and instructions disagree, measured** (`tools/dev/concurrency_counters.py`, the
PC, core 4, one encode at a time, 6 interleaved rounds, H.264 veryfast, 150 frames,
`quick:crowd_mot17_09`, `pan_jaad_0117`, `lowlight_pp22_004`, build f77f1a83b;
`scratch/recon-hevc/counters-c1.json`; another agent's fast loop ran on other cores). Per
frame, recon on against source analysis: instructions +1.58 %, user cycles -3.37 %, L2
demand misses -3.21 %, L2 prefetches hitting L3 -6.24 %, L2 prefetches missing L3 -10.92 %,
CPU seconds (user + system) -6.83 %, wall -11.58 %. CPU seconds fall about twice as far as
user cycles: part of the saving is outside user-space cycles; not broken down, and not
measured on the Jetson.

**The LOOK clips: one reader, the static share.** Rate-log readers, main aaf8776c0 (its recon
path) / f77f1a83b, 60 frames (`scratch/recon-hevc/readers/ab.py`, a scratch script over
`--rate-log`):

- `external_otw_portrait_crowd_1080p`, AV1 medium (dJ +9.5 %, dCPU +7.8 %; also +3.9 % dJ
  at AV1 fast and +9.6 % at H.264 medium against source analysis): static share 0.327 /
  0.483 in the mean (frame 8: 0.221 / 0.430, frame 16: 0.115 / 0.326); noise sigma 1.72 /
  2.23; temporal hint +4.5 %; the first refinement frame after the key is coded at QP 157
  against 123, 42,969 bytes against 102,394; the 60 frames total 423 kB against 458 kB.
- `pool_lowlight_cevo_inof_md_indoor_night_ohcam_0`, AV1 fast (dJ +8.5 %, dCPU -11.8 %):
  static share 0.974 / 0.989 in the mean, and 0.790 / 0.970 and 0.777 / 0.958 on frames 30
  and 45; temporal hint +15 %; sigma 0.071 / 0.084.

So where a crowd or a noisy scene moves a little, the 4 L rule flags 15-20 points more of
the picture static than main's rule did. Which of that is wrong was not labelled (source
analysis' flag on these two clips was not recorded). A candidate, not built: tell a smooth
change from noise by the block's change of sum, which is exact at full resolution and free
(pre-analysis has each block's `sum`; keep the reference source's sums per slot, a u16 a
block): luma SAD about 8 L - |sum change| (4 L where the change has one sign, 8 L where it
cancels), static where that is within T. `fit_gate.py --decision scene` needs a `sum` column
in the cell table to fit it; crowd and lowlight clips belong in the record.

**State at 03:45.** Main: 174319cec (mechanism) and 5f9f325b1 (H.264 veryfast to medium
switched), both stream-verified. Queued on the timing cores behind another agent's screen
(a background chain of this session; if it is gone, start them again, one at a time, pgrep
first): HEVC faster / medium / slow, then AV1 veryfast / slow, `analysis.recon_reference=1`
against source analysis on 5f9f325b1 (`scratch/recon-hevc/screen-hevc.{log,json}`,
`screen-av1-ends.{log,json}`). Rule for the switch: both CPU readings, not worse under
either; no paid screen.

**The crowd clip at H.264 medium is a temporal-structure difference** (`external_otw_
portrait_crowd_1080p`, build f77f1a83b, `remote-out/crowd-h264`, and
`scratch/recon-hevc/readers/layers.py`, a scratch script over `--rate-log`): source
analysis enters layers at frame 5 (60 frames: T0 47, T1 4, T2 8), recon on stays flat (59
T0). With recon on, `layers.adaptive_max_noise_residual=64` alone brings the layers back
(T0 17, T1 14, T2 28); camera jitter 64 or max static 1 alone change nothing. So the
noisy-still gate (`structure.rs`: compensable under 0.2 and residual over 1.8; only H.264
sets it) reads its residual high: `MotionAnalysis::scene_residual_per_sample` is the
smaller of the best match against the RECONSTRUCTION and the scene SAD, and on moving blocks
that is the match with the coding error in it. On the same frames, source / recon:
compensable 0.00-0.03 / 0.10-0.21, camera motion 0.000 / 0.2-0.6 (`global::fit` on vectors
found against the reconstruction), static share 0.02-0.25 / 0.33-0.47. Not measured: the
residual values (not in the rate log) and how much of the +9.6 % dJ the structure explains.
AV1 has no such gate: its +9.5 % on this clip is another reader. Fix candidate, not built:
the three frame-level motion scalars (structure residual, compensable share, the global
fit's vectors) from source-level matches (`scene_matches`) on the sampled rows only (a
whole frame costs about 370 Ir a moving block).

**OWNER ORDER, 2026-12-03 03:50-04:05: ONE BUNDLE, NOT STARTED (hand-over point: this
agent's context ran out at 04:10). It replaces every plan above it in this file**, the
codec-by-codec switch, the screens gating it and the sampled-rows design included. The
queued HEVC / AV1 switch screens are cancelled. Nothing of the bundle is in the tree; the
worktree `recon-hevc` (branch `work/recon-main`) is clean at main.

1. **One analysis path.** Every codec and preset analyses on the reconstruction. Delete
   `analysis.recon_reference` (25 lines of crates, 27 files with docs and tools), its pins
   (AV1 veryfast / faster / slow / slower, H.264 slow / slower) and defaults,
   `ReferenceSource` (41 lines, 9 files), the source-frame copies (`SourceFrame`,
   `retains_input`, `copy_into`: 50 lines, 20 files), every `self.recon` / `against_recon`
   branch (45 lines, 11 files). No fallback mode. Do not hold it for screens.
2. **One answer to each question, whole frame, from the downscaled levels.** Scene change:
   the grid (landed). Frame-level motion scalars (the noisy-still gate's residual,
   compensable share, the global fit's vectors): from statistics ALREADY computed, first
   choice the HME / pyramid search's own vectors and SADs (the slots' levels are
   source-built since 174319cec, so a level search may already be source against source:
   READ which picture each level's search matches and say so; this agent did not read it);
   only if that cannot serve, a match on the QUARTER level, whole frame. No new producer,
   kernel, parameter or pass without the written, measured reason an existing statistic
   cannot serve. No sampled rows.
3. **Delete the alternatives:** `analysis.frame_sample_rows` / `RowSample` (55 lines, 23
   files), `analysis.preanalysis_rows` / `StatRows` (54 lines, 14 files), the `Downsample`
   modes but the 2x2 mean (`EvenRowsMean` set nowhere, `Decimated` at VP9 veryfast only: 23
   lines, 11 files), `scene_residual_per_sample`'s min-with-recon-match form and the
   `residual_per_sample` variants (31 lines, 11 files), the after-resize special case if
   one build of the level removes it, any "did the scene change or move" reader on a SAD
   against the reconstruction. Coding-decision readers (residual, search seeds, skip tests)
   keep SADs against the reconstruction.
4. **The reader mess, fixed by types.** The analysis result exposes exactly two views and
   nothing raw: `Scene` (source against source: per-cell change, static flag and share,
   still runs, noise, the temporal hint's input, and named frame scalars
   `compensable_share`, `camera_motion`, `noisy_still_residual`, `static_share`,
   `temporal_change`, one implementation each) and `Residual` (against the reconstruction:
   the field's vectors and match SADs, zero-vector SADs for skip / static tests and seeds),
   with newtypes `SceneSad` / `ResidualSad` and no conversion; `AnalysisBlock`'s raw SAD
   accessors private; `PrePass::so_far` hands out the same two views. Every reader in
   nc-encoder, nc-analysis, the six backends and nc-cli names its view, with a one-line doc
   comment of the question it asks (today: `sad_prev()` / `reference_sad` / `scene_sad` /
   `scene_change(` 95 lines in 28 files; `is_static()` / `static_fraction` 116 lines in 39
   files). A re-packaging, not new measurements. One table (reader, view, question) in this
   file, generated or checked by a test.
5. **Per-codec things** in analysis and its readers become the engine's one behaviour or
   carry a written syntax reason, listed here: H.264's noisy-still gate
   (`layers.adaptive_max_noise_residual` 1.8), the per-codec zero-gate settings, VP9
   veryfast's even rows and decimated pyramid.
6. **Gates before landing are correctness only:** clippy, tests (the six-codec
   `scene_change.rs` extended to the motion scalars; static_recovery; spatial SVC, the
   scaler and held frames on the single path), `preset_identity` listing what changes,
   landing conformance 732 / 732. Two or three commits within the hour are allowed (readers
   on levels; presets switched; old code deleted), never both paths on main overnight. Each
   commit message counts mechanisms removed and added.
7. **Then measure and fix forward:** fast loops per codec at fastest / medium / slowest,
   then local screens (one timed at a time), base arm the RELEASED build
   (`tools/dev/binary_for.sh v0.12.0`, bc39d6fb2 / 7408bb243), which is also the reference
   for reader equality (its rate log and label dump are what source analysis read). A
   regression is a reader to fix, never a mode restored or a preset pinned back. The crowd
   clip (structure and scalars equal to source analysis') is a test target, not a gate.
8. An independent agent audits main afterwards for leftovers: dead parameters, unreachable
   branches, comments or docs describing two paths, tests of removed modes.

Size, from the counts above (not a design): about 60-70 files, the analyzer and
pre-analysis (3,400 lines) restructured, several hundred lines out; this agent's estimate
of 3-5 hours to a first landing is a guess, not a measurement.

Known reader defects the bundle must end (measured above): the noisy-still residual, the
compensable share (drone 0.377 on source analysis, 0.131 against the reconstruction), the
global fit (camera motion 0.000 / 0.2-0.6 on the crowd clip), the static share on crowd
and low-light clips (4 L rule: 0.33 / 0.48, 0.79 / 0.97), the noise sigma 30-35 % high on
drone and chad. Exact trims waiting: `docs/handoff/engine-cpu.md` "Per-frame constants";
the scene pass's per-cell finish (13 Ir a cell). Side arm waiting: the early static test
(`decision.static_skip_early=2`) accepting from the zero-vector residual SAD.

### The bundle in progress (landed; state at 09:10, 2026-12-03: successor, resume here)

> Historical (before the one-path bundle, 81c79b7a3, 2026-12-03): names removed options.

**Landed (2026-12-03 07:37): the bundle is 81c79b7a3 on main**, one commit (landing
conformance 732 / 732; `preset_identity` against 6f86ef877 15 of 387 streams identical).
The branches, merge order and open lists below are the record of how it was built, not
work to resume.

**State at 09:10, 2026-12-03 (successor: resume here).** Landed on main after the bundle,
each its own commit: eced9f588 (two nc-web preset tests re-pinned to AV1 Fast's non-base
pre-transform skip), ba56d08d1 (docs: one path as current state), c599bc74b (motion SADs
typed: `MotionBlock`, `AggregatedBlock`, `SbStats` SADs crate-private with `ResidualSad`
accessors, `SceneBlock` with `SceneSad`; 387 / 387 identical), 29c7fa1a0 (one static rule:
pre-analysis' full-resolution flag, chroma SADs and `StaticLimits` deleted in every ISA
tier; 387 / 387 identical), 2fa6227f3 (`scene_change.rs`: the frame scalars on a pan, a
noisy still and a cut in six codecs; `Encoder::last_scene` typed), 7d145e80b (another
agent: the analyzer keeps no input picture), 0460be874 (`PreAnalysis::from_blocks` test-only,
feature `test-fixtures`), 9bfedebbc (`SceneBlocks` scene answers or `None`, never the raw
field), 290aa600d (no raw scene SAD out of the views: `temporal_change`, `still_changes`
typed, `change_grid` gone, the reader check extended), 7a7882b7d (a bypassed superblock
stores nothing in the motion fields; `Residual::block` / `block_rows` / `aggregated_block`
resolve its SADs from pre-analysis; T1 -0.49 % and -0.38 % instructions,
docs/handoff/engine-cpu.md).

**State at 11:30, 2026-12-03 (successor: resume here).** The owner decided the same day that
the Scene view works in half-level units ("The level is the unit" below, branch
`work/level-scene`); the measurements that led there:

- **The noise estimate starved, and the conversion was a loop.** `frame_noise` measures only
  on superblocks whose zero vector the search accepted and needs 320 of their blocks; on
  `pool_ducks_take_off` (HEVC medium, 60 frames) it had a median of 144 of 14,400 blocks and
  measured on 1 frame of 59, so the first frame's spatial guess stood: sigma 4.91 on every
  frame against 2.42 on v0.12.0 (whose estimate was the flattest tenth of ALL blocks'
  full-resolution best-match SADs, source against source). Lowlight, meva, chad, pan and
  drone_c004 agree with v0.12.0 (0.25 / 0.29, 0.01 / 0.01, 0.01 / 0.01, 0.00 / 0.00, 0.03 /
  0.02). Every source-against-source candidate over moving blocks read 5.1-5.9 on ducks (all
  blocks' zero change 5.87, less the superblock's HME share 5.06, the phase-exact half-level
  match 5.21): `LevelSad::luma` counted the part of a level SAD under T / 8 twice and T came
  from the estimate, which settles a correlated change at twice its value.
- **Camera-motion limits do not move** (29 `layergate_fit` clips, H.264 medium, clip medians,
  v0.12.0 / main): the 20 clips at or under 2.0 read at most 1.82 (bwc116 1.52 / 1.82), the 9
  above at least 2.31 (lowlight_bdd_still2 2.37 / 2.31); under 16: at most 12.98, above:
  16.46. Ducks (2.25 -> 1.87) sits on the cadence gate's soft limit; new / old over the 14
  clips above 0.5 runs 0.59-1.20, median 0.98.
- **Layer propagation's feed** (dump of `PeriodFrame::new` and of each base's plan, 150
  frames): on meva (AV1 slower) the same in both builds (same vector in 99.5 % of cells,
  un-reused share per base 0.031 / 0.032, mean offset 0.223 / 0.225 QP), so that loss is not
  the propagation's input; on drone_c004 (VVC medium) the zero-vector cells' SAD read x1.38
  (un-reused 0.083 -> 0.111, offset 0.39 -> 0.53 QP). Read as `4 L` the un-reused share is
  0.075 (drone) and 0.019 (meva); a candidate feeding `4 L` (branch `scratch/prop-plain`,
  fast loop against 7a7882b7d): AV1 slower dJ -0.29 %, score -0.33 [-0.84, +0.05], meva
  -2.10 %; VVC medium dJ -0.11 %, drone_c004 -0.40 %; HEVC slow -0.07 %.
- **Do the readers of scene matches need cell granularity?** Candidates on e2120a246 (fast
  loop, 12 clips, instructions; branches `scratch/sb-prop`, `sb-basemc`, `sb-firstkey`), each
  reader alone reading the superblock's HME vector and the cell's zero term times the
  superblock's best / zero SAD ratio, without the match pass (dJ / dCPU / score): layer
  propagation AV1 faster +0.21 / -1.99 / -0.64, slow -0.18 / -2.11 / -0.36, slower +0.01 /
  -0.47 / -0.02, HEVC slow -0.23 / -1.49 / -0.33, veryslow -0.04 / -0.43 / -0.10, VVC medium
  0.00 / -1.73 / -0.31, slow +0.08 / -1.10 / -0.03, AV2 medium +0.16 / -2.30 / -0.13; base MC
  concentration HEVC medium +0.04 / -0.83 / -0.04, slower -0.06 / -0.43 / -0.10, VVC faster
  -0.13 / -1.13 / -0.24, medium -0.04 / +0.19 / -0.01, VP9 slow 0.00 / -0.88 / -0.08, slower
  +0.02 / -0.37 / -0.01; first-key refinement H.264 medium -0.27 / +0.06 / -0.25, slower
  -0.13 / +0.19 / -0.13, HEVC faster -0.14 / -0.10 / -0.17, medium -0.22 / -0.15 / -0.23,
  AV1 medium +0.05 / -0.14 / +0.03, slower +0.06 / -0.25 / +0.04, VP9 medium +0.02 / -0.23 /
  -0.02, AV2 medium +0.09 / +0.01 / +0.09, VVC medium +0.15 / +0.08 / +0.17. Superblock
  granularity serves the first two; first-key refinement is mixed. Not landed (the
  coordinator's call; to be re-run in level units). If all three move, `source_match.rs` and
  `set_scene_matches` go.
- **The four noise producers are four quantities**: `noise::frame_sigma` (flattest tenth of
  the still superblocks' blocks: the sensor sigma); `noise::first_frame` (the flattest
  blocks' spatial variance: no reference exists yet); `quality_cap::residual_sigma` (the
  median over ALL still-superblock blocks, textured too: grain and flicker, for the quality
  floor; the same input, `Scene::still_changes`, another population);
  `noise_skip`'s map (a per-cell variance, on cells whose zero SAD explains their best
  match); layer propagation's floor (the 25th percentile of a frame's scene-block SADs: a
  SAD floor, not a sigma; 0 on meva and drone_c004 in both builds). None merged.
- **The residual-as-scene readers** (periodic-key AQ's "has a reference" and similarity,
  `rate_plan.rs`' "has a reference") moved to `Scene` (candidate 750f9889b): HEVC medium
  dJ -0.03 %, slower 0.00 %; long windows HEVC medium, key share 1/150 +0.12 %, score +0.13
  [-0.10, +0.40], 1/300 +0.08 %. Ruled: they stay on `Residual`, the reason beside each.
- **Open, unexplained:** meva (AV1 slower) lost with layer propagation on main and gained
  before the switch, on an identical propagation input. Not to be chased before the level
  build lands.

Scratch for all of it: `~/nanocodec-data/scratch/recon-hevc/follow/` (`ratecols.py`: rate-log
columns and TMPDIAG lines per clip; `chain.sh`: fast loops one at a time; the diagnostic
binaries; `noise-*.json`, `cam-*.json`, `est-*.json`, `p2-*.txt`). Diagnostic branches
`scratch/noise-diag`, `scratch/noise-est`, `scratch/prop-plain-diag` and the worktrees
`recon-v012n`, `recon-main-diag`, `recon-hevc-base` are disposable.

**The whole against the released build** (`nceval.quick --local --fast-loop`, base
v0.12.0 = bc39d6fb2, candidate 81c79b7a3, 12 DEV clips, CPU = instructions, ranking only;
`~/nanocodec-data/scratch/recon-hevc/fastloop/*.json`): 13 of 18 arms better, 5 worse.

| codec | fastest | medium | slowest |
|---|---|---|---|
| H.264 | dJ -0.08 %, dCPU -1.78 %, score -0.70 [-2.64, +1.15] | +0.19, -1.75, -0.19 [-1.06, +0.56] | -0.53, -1.55, -0.55 [-1.51, +0.26] |
| HEVC | -2.00, +1.77, -1.45 [-2.62, -0.43] | -0.42, +1.37, -0.28 [-1.17, +0.66] | +0.15, -3.17, -0.30 [-1.30, +0.69] |
| AV1 | -0.79, -1.94, -1.90 [-3.26, -0.66] | -1.45, +4.13, -0.87 [-1.92, +0.14] | +0.69, -1.49, +0.57 [-0.21, +1.66] worse |
| VP9 | -0.15, -0.95, -0.54 [-1.35, +0.55] | -0.09, -0.39, -0.15 [-0.92, +0.72] | -0.23, -1.95, -0.40 [-1.11, +0.29] |
| AV2 | +0.37, +0.07, +0.38 [-0.38, +1.20] worse | -0.24, +2.83, +0.11 [-1.07, +1.24] worse | +0.44, -1.85, +0.33 [-1.27, +2.14] worse |
| VVC | -0.37, +2.60, -0.11 [-1.14, +0.92] | -0.15, +3.50, +0.50 [-0.32, +1.29] worse | +0.02, -1.29, -0.09 [-1.13, +0.81] |

(Rungs: H.264 veryfast / medium / slower; HEVC and VVC faster / medium / veryslow; AV1 and
VP9 veryfast / medium / slower; AV2 faster / medium / slower.) The same four clips carry
the losses in every codec (dJ at fastest / medium / slowest): `pool_meva_school_g336` (AV1
-5.1 / +0.9 / +6.0, AV2 +2.2 / +2.6 / +6.6 with CPU +9.3 at slower, VP9 +4.2 / +0.2 /
-0.6, VVC +3.1 / +1.6 / +0.4), `pool_ducks_take_off_pristine` (HEVC -0.4 / +3.2 / +4.4,
AV2 +0.9 / +4.1 / +6.0, VVC +0.6 / +2.2 / +3.4, VP9 +0.8 / +2.1 / +2.4),
`pool_drone_rounda_roundabouthd_c004` (H.264 +6.4 / +2.7 / +0.2, in every codec's worst
three but AV2's), `pool_chad_4_109` (H.264 +4.2 / +0.8 / +0.4, AV2 +3.2 / +1.4 / +1.5).
Their causes are not measured.

Open, in order: (1) the level-unit Scene (below) to its gates, evidence and landing; (2)
the static-share over-read, to be re-measured on it (v0.12.0 / main medians: lowlight 0.40 /
0.64, chad 0.70 / 0.86, meva 0.91 / 0.96; the 4 L rule reads 14.0 % false static, 0.04 %
missed; 6 L is unbiased); (3) the reader moves above, on the coordinator's word; (4) H.264
veryfast's first key, 1 QP coarser since the every-4th-row frame sample went (chad,
drone_c004); (5) `scene_change.rs` on spatial layers and seeded frames and
`PreAnalysis.blocks` private (branch `work/recon-blocks`).

**Branches** (none landed; main is untouched):

- `work/recon-main` (worktree `recon-hevc`, the owner of the bundle): f588a85a8 the views
  (`crates/nc-analysis/src/views.rs`: `Scene`, `Residual`, `SceneSad`, `ResidualSad`,
  wrapping the current results; `Residual::zero_sad(cell)` and
  `Residual::search_path(sb_col, sb_row)` are names the skip-test implementer builds on),
  fbefe87ef the frame scalars from level statistics, 686464a0d `search_path`.
- `work/recon-readers` (worktree `recon-readers`, a sub-agent): every reader outside
  nc-analysis onto the views, raw fields private, `tools/ci/check_analysis_readers.py`
  and the reader table. Running; state unknown until it reports.
- `work/recon-onepath` (worktree `recon-onepath`, a sub-agent): 6e78a39ff every preset on
  the one path (pins and defaults of the four parameters gone; workspace tests passed),
  e39ed5d34 the analyzer on one path (libraries compile, tests do not). Remaining: spatial
  layers (they still ran source analysis: `construct.rs` switched single-layer streams
  only), the nc-analysis tests, `RowSample` / `StatRows` / `Downsample` and the four
  parameters, `ZeroSads::Measured`, then every gate. Its checklist is the auditor's
  inventory, `~/nanocodec-data/scratch/coordinator/audit-phase1.md`.
- Merge order at the end: readers and one-path rebased onto `work/recon-main`, squashed to
  at most three commits (readers on views with the scalars; presets switched; old code
  deleted), landed within the hour.

**What each level search matches (read, analyzer.rs / frame_motion.rs / motion.rs).** The
quarter-level HME and the half-level refinement match the input's levels against the
reference SLOT's levels, which since 174319cec are the coded frame's own input levels
(source against source); the full-pel window matches the reconstruction. HME stored only
its vector; its zero-vector SAD and best SAD (quarter level, even rows of the 16x16 block)
were computed and dropped. It runs only on superblocks no zero-vector gate accepts, and
not on seeded frames (spatial enhancement layers; `hme_from_seed`, deleted 2026-12-03).

**The scalars as built (fbefe87ef; no pass, kernel or parameter added).**
`SbStats::hme_sads` keeps the two quarter-level SADs. `compensable_share` = over searched
superblocks (zero - best) / zero, times their share of the frame's scene-grid change;
`None` on a frame with searched superblocks and no HME SADs (seeded) or no scene grid.
`noisy_still_residual` = scene-grid change per sample x (1 - share). Camera motion:
`global::fit` on the HME vector grid (zero where a gate accepted the zero vector). Noise:
flat blocks' scene-grid change on superblocks whose zero vector was accepted
(`MotionAnalysis::still_changes`). Still to move: `scene.rs`'s cut cost
(`scene_residual_sum`) and rate control's `temporal_noise` (`scene_rows`), both the
min-with-recon-match form.

**Validation against v0.12.0 (source analysis), H.264 medium, rate log and a diagnostic
print (scratch `readers/scalars.py`, `diag.py`; 90 and 60 frames).** The acceptance
(coordinator): the layer, cadence and noisy-still decisions equal frame by frame on
crowd, lowlight, pan and drone.

- Camera motion reproduces: `pan_jaad_0117` 16.83 / 16.74, 15.92 / 15.74, 11.59 / 11.69,
  7.72 / 7.72 (frames 1, 15, 29, 43), mean 6.99 / 6.92.
- Layers: pan 90 / 90 frames equal, `pool_drone_rounda_roundabouthd_c001` 90 / 90 (flat).
  `external_otw_portrait_crowd_1080p`: v0.12.0 layered on frames 5-20 then flat, the
  branch flat throughout. `lowlight_pp22_004`: v0.12.0 layered from frame 5, the branch
  flat. On both, `layers.adaptive_max_noise_residual=64` alone restores layering on the
  branch; `adaptive_max_static=1` alone does on lowlight from frame 33 (static share 0.356
  / 0.655: the 4 L rule), not on the crowd.
- Compensable share reads lower: pan 0.74 / 0.64, 0.75 / 0.65, 0.76 / 0.55, 0.65 / 0.48,
  0.65 / 0.36; drone mean 0.363 / 0.097; lowlight 0.119 / 0.016; crowd 0.036 / 0.000.
  v0.12.0's was full resolution, 64 8x8 best matches a superblock against the source
  (`zz_sad`, `me_dist[0]`); the branch's is one quarter-level vector a superblock. Cause of
  the gap not measured.
- The new residual (branch, min / median / max over distance-1 frames): crowd 0.80 / 2.38
  / 7.51, lowlight 1.29 / 1.66 / 2.07, `static_otw_homes390` 1.83 / 2.06 / 3.36,
  `fit_static_otw399` 0.46 / 1.30 / 2.53, pan 4.44 / 5.09 / 6.17, drone 0.15 / 0.50 / 1.40.
  The gate's limit 1.8 was set between those two `otw` clips (2.3-2.5 and 1.3-1.5 on
  source analysis, `structure.rs`). v0.12.0's values on the same frames: a diagnostic
  build of the tag is in worktree `recon-v012-diag` (scratch; delete when read).
- Decided (coordinator, 05:00): (b), the scalar stays honest (the old share on noisy still
  scenes was the best of 24 positions of 64 blocks fitting noise) and every limit on it is
  re-derived in its unit as an engine rule. A half-level variant (the refinement's best SAD
  against the superblock's scene-grid sum) was tried and dropped: pan 0.74 / 0.59 / 0.61,
  drone 0.37 / 0.07 / 0.09 (v0.12.0 / quarter / half), no closer.

**The compensable limits** (29 `layergate_fit` clips, both builds printing the scalars,
H.264 medium, 60 frames, clip medians; `scratch/recon-hevc/readers/fit29-{v012,new}.txt`,
binaries beside them in `bin/`):

| limit | old | new | evidence |
|---|---|---|---|
| `layers.adaptive_max_compensable`, `rate.cadence_max_compensable` | 0.68 | 0.40 | the 20 clips at or under 0.68 read at most 0.37 (bwc116 0.68 / 0.37), the 9 above at least 0.41 (lowlight_bdd_drive 0.72 / 0.41) |
| `layers.adaptive_noise_compensable` | 0.2 | 0.03 | still scenes read 0.00-0.01 (otw399 0.03 / 0.00, school330 0.27 / 0.00, mot20_03 0.41 / 0.01); the least moving clip outside the gate, bodycam_arrest_b, 0.30 / 0.04. A thin margin: in this unit the share hardly tells a noisy still from a slow mover |
| `layers.adaptive_max_noise_residual` | 1.8 (H.264 only) | 1.8 (engine default) | homes390 2.22 / 2.06, otw399 1.25 / 1.30; the rule acts only where a stream layers adaptively and its evidence is not H.264 syntax |

On moving clips the residual reads up to 2.5 times the old one (crowd_pp22_124 2.76 / 6.96):
less is compensated. The scene-cut cost reads it since e2f7915c2.

**Decisions against v0.12.0 with those limits** (H.264 medium, 90 frames, layers equal):
pan 90 / 90, drone 90 / 90, homes390 90 / 90; crowd 1080p 78 / 90 (v0.12.0 layered on
frames 5-20, the branch never); lowlight_pp22_004 10 / 90 (the branch layers from frame 10
and falls flat at 74); fit_static_otw399 58 / 90. Which gate drops the last two out is not
measured; the static share is the candidate (otw399 0.54 / 0.68, lowlight 0.40 / 0.63
against `adaptive_max_static` 0.68): the 4 L rule, still open, per-cell numbers first.
Lowlight's side is to be decided by one fast-loop arm after landing (layers forced against
flat), not tuned to v0.12.0.

**State at 05:30: `work/recon-main` e2f7915c2** = views + scalars + limits + the readers
branch merged (70 readers, reader table below, `tools/ci/check_analysis_readers.py`) + the
cut cost and temporal noise on the scalars (`SceneRow`, `scene_rows`, `scene_residual_sum`
deleted). Clippy clean. Open, in order:

1. `work/recon-onepath` (sub-agent, spatial layers first) rebased onto `work/recon-main`:
   conflicts expected in `analyzer.rs`, `motion_analysis.rs`, `views.rs`; then every gate.
2. The static-share rule.
3. SAD newtypes on the motion structs (`MotionBlock::sad`, `AggregatedBlock`, `SbStats` are
   plain `u32` reachable only through `Residual`; `SceneBlocks` hands a scene SAD out in a
   `MotionBlock`): about 25 reader lines.
4. `scene_change.rs` extended to the scalars, spatial layers and seeded frames (a seeded
   frame's scalars are `None`: the structure keeps its average, the cut test has no cost).
5. Four readers that take "has a reference" or a similarity from the residual zero SAD
   (`aq.rs` periodic-key AQ, `bit_weight`, `cell_activity`; `rate_plan.rs`): moving them
   changes streams.
6. Squash to three commits, land, verify, then the fast-loop table against v0.12.0.

**Hand-over at 05:40 (this agent's context ran out; the coordinator ordered the stop).**

Branch heads: `work/recon-main` = this commit's parent 2aabd5fdc plus this note (worktree
`~/nanocodec-data/worktrees/recon-hevc`, clean); `work/recon-readers` 2e29e1605 (merged
into `work/recon-main`, worktree `recon-readers` can go); `work/recon-onepath` 8211e02a9 at
05:38 and moving (a sub-agent of the stopped session, worktree `recon-onepath`; it was
told to write its state into this file on ITS branch, sub-section "One-path branch state",
at every compiling commit: read that first, and `git log work/recon-onepath`). Main is
untouched at 54d5c023d (the design doc cb91016de landed beside); nothing of the bundle is
landed.

Checks on e2f7915c2 (build box): clippy `--workspace --all-targets -D warnings` clean;
`check_analysis_readers.py` 70 readers; `cargo test --workspace --no-fail-fast`: every
binary passes but ONE test,
`nc-av2 backend::tests::shared_scene_controls_insert_keys_without_changing_disabled_packets`
(1 of 179 in `nanocodec-av2 --lib`). It passed on the readers branch (2e29e1605, which
has the scalars of fbefe87ef), so it comes from one of two later commits: the limits
(0.68 -> 0.40, 0.2 -> 0.03, 1.8 engine-wide) or e2f7915c2 (the scene-cut cost reads
`Scene::noisy_still_residual`); which, and why, is NOT measured: start there. Not run on
this head: `preset_identity`, landing conformance, `static_recovery` alone,
`check_file_size.py`, `check_preset_monotone.py`.

**Update 06:00: the one-path sub-agent finished; `work/recon-onepath` = 1432f83de**
(8211e02a9 spatial layers on their pools' reconstructions, acb9fd4cd the deletions,
1432f83de its own state note in this file ON ITS BRANCH: read "One-path branch state"
there). Its report, not re-checked here: on acb9fd4cd clippy clean; `cargo test --release
--workspace` 2060 passed, 0 failed (43 binaries, AV1 `spatial_svc` 12 / 12); landing
conformance 732 / 732; `check_file_size`, `check_encode_paths`, `check_names`,
`check_preset_monotone` pass; `preset_identity` against main 54d5c023d 38 of 387
identical (H.264 fast and faster unchanged; H.264 medium 8 / 9, AV1 medium 7 / 9, AV1 fast
4 / 9, H.264 veryfast 1 / 9; everything else differs). Beyond its brief: a new type
`nc_analysis::SourceChain` (drives an analyzer where no encoder runs: the start-up
look-ahead, examples, tests) which needs its written justification or removal at the
merge; `hold.change`, `hold.max_mean_abs`, `analysis.zero_sads_from_pre` / `ZeroSads`,
the nc-dsp kernels `moments_8x4_row` and `pairs_2x`, `fit_gate_scene.py` deleted. It
branched before the readers merge, so it does NOT hold the views work, the limits or the
cut-cost change: the rebase onto `work/recon-main` is still to do (take recon-main's
reader functions and `views.rs`, re-apply only the removal of `sample` / `RowSample`),
and every gate is to be re-run on the merged head. Its unfinished list: pre-analysis
still computes the full-resolution static rule and chroma SADs that the scene pass
overwrites (an exact trim, four ISA tiers); `scene_probe.rs` / `--label-scene-cells` have
no reader; `SceneBlocks` hands out the raw field on frames nobody asked matches for;
`Fields::store` on static-bypassed superblocks untouched.

What each open item needs:

1. One-path merge: `git rebase work/recon-main` in worktree `recon-onepath` once its agent
   stops (or merge); in conflicts keep `work/recon-main`'s `views.rs`, scalar bodies,
   `frame_noise` on `MotionAnalysis::still_changes`, `Analyzer::camera_fit`,
   `quality_cap::residual_sigma(still_sads, blocks)`, and the one-path side's analyzer
   structure (no `ReferenceSource`, `SlotLevels`, resize by resampling the stored source
   half level, spatial layers through their pools' slot pictures). Then the deletions it
   has not reached (`RowSample`, `StatRows`, `Downsample` modes, the four parameters,
   `ZeroSads::Measured`), with `~/nanocodec-data/scratch/coordinator/audit-phase1.md` as
   the checklist, and every gate of the owner's point 5.
2. Static share: build both diagnostic binaries' numbers per cell, not per frame (the label
   dump's scene probe, `Analyzer::set_scene_probe`, and `tools/dev/fit_gate.py --decision
   scene` are the existing tools; the candidate rule with the block's change of sum is in
   "The LOOK clips" above). Per-clip frame medians old / new are in the fit29 files
   (column `static`).
3. SAD newtypes: field types `ResidualSad` on `MotionBlock::sad`,
   `AggregatedBlock::{whole_sad, split_sad}`, `SbStats::{zz_sad, me_dist}` or accessors;
   a block type with `SceneSad` for `SceneBlocks`; reader files: `fine_floor.rs`,
   `effort_class.rs`, `partition_plan.rs`, `labels.rs`, `aq.rs`, `quality_cap.rs`,
   `noise_skip.rs`, `key_oracle.rs`, `layer_propagation.rs`, `encoder/frame_end.rs`,
   `encoder/recon_analysis.rs`.
4. `crates/nc-cli/tests/scene_change.rs`: assert the scalars per codec (a pan: camera
   motion and a compensable share over 0.40; a noisy still: share under 0.03; a cut: the
   key), on flat / keys / L1T2 / L1T3 / held frames / spatial layers / resize, and that a
   seeded frame leaves the structure unchanged.
5. The four residual-as-scene readers: see the readers fork's list (`aq.rs`
   `apply_periodic_key_aq`, `bit_weight`, `cell_activity`; `encoder/rate_plan.rs`), plus
   the auditor's "need a ruling" list (scene flags settling coding choices).
6. Landing: at most three commits (readers on views with the scalars and limits; presets
   switched; old code deleted), `Reverts:` / `Priced:` lines, the bundle lands on the
   owner's order of 2026-12-03, not on a screen; then `land.sh --verify streams` and the
   fast-loop table against `tools/dev/binary_for.sh v0.12.0`.

Scratch (all under `~/nanocodec-data/scratch/recon-hevc/readers/`, scratch scripts over
`--rate-log` and a temporary print, for diagnosis only, never for reported quality):
`scalars.py BIN_A BIN_B CODEC PRESET FRAMES SET:CLIP` (frame-by-frame layers, cadence,
camera motion, compensable, static share of two builds), `layers.py` (layers under
parameter overrides), `diag.py BIN CODEC PRESET FRAMES SET:CLIP...` (min / median / max of
the `TMPDIAG` lines of a diagnostic build), `bin/nanocodec-v012-diag` (v0.12.0 with the
print), `bin/nanocodec-new-diag` (fbefe87ef with the print), `bin/nanocodec-limits` (the
limits, before the readers merge), `fit29-{v012,new}.txt`. The print, to rebuild a
diagnostic binary (never commit it): in `Encoder::observe_planned_motion`
(`encoder/frame_schedule.rs`), for distance 1, `eprintln!("TMPDIAG residual {:?}
compensable {:?} static {:.3}", ...)` of the frame's `Scene` scalars. To reproduce the
decision comparison, from the worktree, one clip at a time:

```
BASE=$(tools/dev/binary_for.sh v0.12.0 | tail -1)/nanocodec
nc-remote run --expect-minutes 8 --fetch target/release/nanocodec -- "cargo build -q --release -p nanocodec-cli"
python3 ~/nanocodec-data/scratch/recon-hevc/readers/scalars.py $BASE $PWD/target/release/nanocodec h264 medium 90 SET:CLIP
```

with `broad_independent_v1:external_otw_portrait_crowd_1080p`,
`pool:pool_drone_rounda_roundabouthd_c001`, `quick:pan_jaad_0117`,
`quick:lowlight_pp22_004`, `main:static_otw_homes390`, `layergate_fit:fit_static_otw399`.

### Reader table

Every reader of a frame's analysis outside `nc-analysis`, the view it reads and the question
it asks, generated from the `// Scene:` / `// Residual:` comments above each reader by
`tools/ci/check_analysis_readers.py --write`; the check (in `tools/ci/check.sh`) fails when
a reader has no comment, calls a raw accessor, or this table is stale.

<!-- reader-table:begin -->
| reader (file:function) | view | question |
|---|---|---|
| `nc-encoder/src/aq.rs:apply_base_mc_concentration` | Residual | is the motion field on the block grid (its size only)? |
| `nc-encoder/src/aq.rs:apply_base_mc_concentration` | Scene | how well does each block's own motion predict it? |
| `nc-encoder/src/aq.rs:apply_first_key_mc_refine` | Residual | is the motion field on the block grid (its size only)? |
| `nc-encoder/src/aq.rs:apply_first_key_mc_refine` | Scene | how well does each block's own motion predict it? |
| `nc-encoder/src/aq.rs:apply_periodic_key_aq` | Residual | does the frame have a reference at all? |
| `nc-encoder/src/aq.rs:apply_periodic_key_aq` | Residual | how well does the reference predict each block in place? |
| `nc-encoder/src/aq.rs:bit_weight_of` | Residual | what is left to code of the block at the zero vector? |
| `nc-encoder/src/aq.rs:cells_to_code` | Residual | what is left to code of each block at the zero vector? |
| `nc-encoder/src/decision.rs:is_static` | Scene | did every cell of the block stay static against its reference's source? |
| `nc-encoder/src/encoder/block_plan.rs:cadence_depth` | Scene | how does the picture move, and how much of it is static? |
| `nc-encoder/src/encoder/block_plan.rs:plan_blocks` | Scene | which blocks have been still for several frames? |
| `nc-encoder/src/encoder/block_walk.rs:sub_block_vectors` | Residual | the 8x8 field's vectors, as search seeds. |
| `nc-encoder/src/encoder/controls.rs:last_scene` | Scene | the whole view, for a caller's diagnostics and the tests. |
| `nc-encoder/src/encoder/frame_end.rs:finish_coded_frame_feedback` | Scene | which blocks have been still for several frames? |
| `nc-encoder/src/encoder/frame_end.rs:record_label_cells` | Residual | each cell's zero-vector SAD against the reference. |
| `nc-encoder/src/encoder/frame_end.rs:record_label_cells` | Scene | how long each cell's source has been still. |
| `nc-encoder/src/encoder/frame_end.rs:record_motion_evidence` | Residual | each superblock's search path and gate evidence. |
| `nc-encoder/src/encoder/frame_schedule.rs:decide_structure` | Scene | how does the picture move, and how much of it is static? |
| `nc-encoder/src/encoder/frame_schedule.rs:motion_signal` | Scene | how did the camera and the picture move, and how much of the picture is static, still, or noise that no motion removes? |
| `nc-encoder/src/encoder/frame_tools.rs:adjusted_for_frame` | Scene | the sensor noise level. |
| `nc-encoder/src/encoder/frame_tools.rs:apply_filter_effort` | Residual | did this frame run a motion search? |
| `nc-encoder/src/encoder/frame_tools.rs:apply_light_role` | Residual | each superblock's search statistics. |
| `nc-encoder/src/encoder/frame_tools.rs:configure_frame_tools` | Residual | each block's best match against the reference, which the noise map's still test compares with the zero-vector SAD (its noise reading is the scene's change, `noise_skip.rs`). |
| `nc-encoder/src/encoder/frame_tools.rs:configure_frame_tools` | Scene | is the camera still? |
| `nc-encoder/src/encoder/frame_tools.rs:configure_frame_tools` | Scene | the sensor noise level. |
| `nc-encoder/src/encoder/label_coding.rs:record_leaf_label` | Residual | how did the search treat this superblock? |
| `nc-encoder/src/encoder/picture_coding.rs:code_frame` | Residual | which superblocks did the search leave at the zero vector? |
| `nc-encoder/src/encoder/picture_coding.rs:code_frame` | Scene | is the camera still? |
| `nc-encoder/src/encoder/picture_coding.rs:code_picture` | Scene | how far did the camera move? |
| `nc-encoder/src/encoder/picture_coding.rs:frame_inputs` | Scene | which blocks have been still for several frames? |
| `nc-encoder/src/encoder/rate_plan.rs:frame_plan_with_rc_key` | Scene | how does the picture move (the QP cadence's motion gate)? |
| `nc-encoder/src/encoder/rate_plan.rs:frame_plan_with_rc_key` | Scene | how much of the picture is static? |
| `nc-encoder/src/encoder/recon_analysis.rs:analysis_sads` | Residual | the block's zero-vector and best-match SADs against the reconstruction it is predicted from. |
| `nc-encoder/src/encoder/recon_analysis.rs:measured_against` | Residual | which slot's reconstruction were the SADs measured against? |
| `nc-encoder/src/encoder/search_seeds.rs:square_search_sad` | Residual | the search's match SAD against the reconstruction. |
| `nc-encoder/src/encoder/search_seeds.rs:square_search_vector` | Residual | the search's vector for this square, as a seed. |
| `nc-encoder/src/encoder/static_skip.rs:sads_within` | Residual | the chroma cells' SADs, where the analysis measured them (it measured this reference: the luma verdict above is from its cells). |
| `nc-encoder/src/encoder/static_skip.rs:stored_verdicts` | Residual | are the block's chroma cells within the codec's bounds against the reconstruction it copies? |
| `nc-encoder/src/encoder/static_skip.rs:worst_analysis_cell` | Residual | the worst zero-vector SAD of the node's blocks. |
| `nc-encoder/src/encoder/static_trial.rs:analysis_zero_sad` | Residual | the node's summed zero-vector SAD. |
| `nc-encoder/src/fine_floor.rs:opens` | Residual | how did the search treat this superblock? |
| `nc-encoder/src/key_oracle.rs:of` | Residual | each block's best match against the reference. |
| `nc-encoder/src/labels.rs:analysis_search` | Residual | how the search treated the superblock, and its HME vectors. |
| `nc-encoder/src/labels.rs:analysis_search` | Scene | the camera's motion at the superblock. |
| `nc-encoder/src/labels.rs:grid_statistics` | Residual | each block's best vector and match SAD (label dump). |
| `nc-encoder/src/labels.rs:grid_statistics` | Residual | the block's best vector and match SAD (label dump). |
| `nc-encoder/src/labels.rs:grid_statistics` | Residual | the block's zero-vector SAD (label dump). |
| `nc-encoder/src/labels.rs:grid_statistics` | Scene | is the block static (label dump)? |
| `nc-encoder/src/labels.rs:node_pre` | Residual | the block's zero-vector SAD (label dump). |
| `nc-encoder/src/labels.rs:node_pre` | Scene | is the block static (label dump)? |
| `nc-encoder/src/labels.rs:node_search` | Residual | the search's match at the node's size (label dump). |
| `nc-encoder/src/noise_skip.rs:read` | Residual | does the zero vector explain each block's best match? |
| `nc-encoder/src/noise_skip.rs:read` | Scene | how much did the still block's source change (its noise)? |
| `nc-encoder/src/partition_plan.rs:quadrants_predicted_apart` | Residual | the search's match SADs at the node's size. |
| `nc-encoder/src/partition_plan.rs:split_evidence` | Residual | the search's whole and split match SADs of the node. |
| `nc-encoder/src/partition_plan.rs:superblock_stats` | Residual | the superblock's search statistics. |
| `nc-encoder/src/rate_control.rs:from_preanalysis` | Scene | how much did the picture change, and how much is static? The change is weighed against the spatial hint, from the input's full-resolution moments (`input_moments.rs`). |
| `nc-encoder/src/reuse.rs:observe_all` | Scene | how much did the block's source change? |
| `nc-encoder/src/reuse.rs:plan` | Scene | how much did each candidate block's source change? |
| `nc-encoder/src/reuse.rs:track` | Scene | how much did the block's source change? |
| `nc-encoder/src/spatial_encode.rs:next_layer_hme_seed` | Residual | the lower layer's 32x32 vectors, as search seeds. |
| `nc-encoder/src/spatial_encode/layer_rate.rs:layer_share` | Scene | how much of the picture is static? |
| `nc-encoder/src/spatial_encode/layer_rate.rs:prepare_upper_layer_budget` | Scene | how much of the lower layer's picture is static? |
| `nc-encoder/src/spatial_encode/upper_layers.rs:code_spatial_layer` | Scene | the sensor noise level. |
| `nc-encoder/src/spatial_encode/upper_layers.rs:code_spatial_layer` | Scene | which blocks have been still for several frames? |
| `nc-encoder/src/spatial_encode/upper_layers.rs:plan_spatial_reuse_and_aq` | Scene | which blocks have been still for several frames? |
| `nc-encoder/src/static_evidence.rs:begin` | Residual | which cells are refined at this coding's step against the reconstruction it copies, with zero vectors? |
<!-- reader-table:end -->

## The level is the unit (2026-12-03)

**Decision (owner, 2026-12-03: "why not just accept that is what we are measuring").** The
`Scene` view's measurements are half-level quantities and are handed out as such. A scene SAD
is a level SAD `L`: the sum of |difference| of a luma 8x8 block's 4x4 half-level samples, at
most 16 x 255 (`SceneSad::level`). The noise estimate is a level-sample sigma `sigma_L`
(`noise.rs`). Nothing converts either to luma units; `LevelSad`, its `luma` conversion,
`PreAnalysis::scene_scale`, `Scene::change_scale` and `static_block_limit` are deleted.

**Why.** Every scene SAD used to be handed out as `4 L + 4 min(L, T / 8)`, `T` the frame's
static limit: the part of a level SAD under an eighth of the limit counted twice, as noise
the 2x2 mean had halved. `T` came from the noise estimate, and the noise estimate was
measured from those converted SADs: a loop. On `pool_ducks_take_off` (HEVC medium) it held
sigma at 4.9 on every frame against 2.4 before, the static limit doubled and the static
share read 0.35 for 0.07. At the half level a change cannot be told correlated (motion,
which the mean keeps) from uncorrelated (noise, which it halves), so no reading in luma
units is right for both. The level's own reading assumes neither.

**Noise.** `noise_sigma` everywhere is `sigma_L`; for sensor noise it is half the luma
sigma. A frame that cannot measure (too few still flat blocks) holds the last measured
value; before any measurement the first frame's spatial guess decays (`noise::update`). No
limit the estimate sets enters its own measurement.

**Limits, old -> new.** Each is the old limit re-expressed exactly at the noise floor, where
the old reading per luma pixel was `l + min(l, 1/2)` for a level SAD of `l` per level sample
(the static limit at its minimum). So a limit `X` per luma pixel becomes `X / 2` for
`X <= 1` and `X - 1/2` above, per level sample (the judged value divides the level SAD by
the visible blocks x 16); a limit on the sigma halves. The parameter keys keep their names
(`*_sad_per_pixel`, `*_noise_sigma`) so presets and tools keep working.

| limit | old | new | rule |
|---|---|---|---|
| static rule (`static_level_limit`) | converted SAD <= 64 clamp(1.5 x 1.128 sigma, 1, 10) | `L` <= 16 clamp(3.0 x 1.128 `sigma_L`, 1, 10) | exact with sigma = 2 `sigma_L` |
| `analysis.static_sad_per_pixel` (default; H.264 fast, faster, veryfast) | 1 | 0.5 | X / 2 |
| `analysis.one_position_sad_per_pixel` (same) | 4/3 | 5/6 | X - 1/2 |
| `analysis.skip_hme_sad_per_pixel` (default, H.264 fast and faster; H.264 veryfast; VP9 veryfast) | 2; 4; 8 | 1.5; 3.5; 7.5 | X - 1/2 |
| `analysis.quadrant_min_sad_per_pixel` | 4 | 3.5 | X - 1/2 |
| `analysis.window_exit_sad_per_pixel` and its four `window_exit_shift_*` terms (H.264 medium: 0.349365, -0.0799899, -0.154972, 0.542458; HEVC and VVC medium: -0.103662, -0.291233, 0.394298, 0.444587) | X | X / 2 | the X <= 1 regime; its noise feature is unchanged |
| `layers.adaptive_max_noise_residual` | 1.8 | 1.3 | X - 1/2 |
| `decision.subpel_walk_max_noise_sigma` (default; AV1 and AV2 fast rungs; AV2 fast) | 255; 1; 82 | 127.5; 0.5; 41 | sigma / 2 |
| `av1.transform_rd_uv_max_noise_sigma` (default; AV1 fast rungs) | 255; 1 | 127.5; 0.5 | sigma / 2 |
| `av1.cdef_local_noise_full_search_sigma` (two AV1 presets; default 0 = off) | 1 | 0.5 | sigma / 2 |
| `structure.depth_deep_max_noise` (engine and presets; AV1 and AV2 defaults) | 1.5; 0.75 | 0.75; 0.375 | sigma / 2 |
| `av2.chroma_noise_scale` | 2 | 1 | sigma / 2 |

Ranges move with their limits. 0 stays 0 (off).

**Checked on the 29 `layergate_fit` clips** (H.264 medium, 60 frames, clip medians, main
894f68b5f against this build, the benchmark's CBR command; scratch
`level-scene/gates29.py`): no clip changes side of any frame-level limit, and every clip's
layered-frame count is equal (29/29). Nearest clips below / above each limit on the new
build: compensable 0.40: 0.371 / 0.415; noisy-still compensable 0.03: 0.010 / 0.038; static
share 0.68: 0.671 / 0.693; camera motion 2.0: 1.82 / 2.31, 16: 12.99 / 16.46. Camera motion
is identical on every clip; the compensable share moved on 14 clips by at most +0.014
(lowlight_pp22_093 0.173 / 0.187); the static share on two, far under its limit (police
0.276 / 0.220, foodvan_b 0.056 / 0.048). The noisy-still residual is not in the rate log: its
limit (1.8 -> 1.3) is checked only through the equal layering.

**What did not move, and why.** The zero-gate shift (`gates.scale(1 + linear + learned)`) is
a ratio. The `*_shift_noise` terms of the zero gates and of the two sub-pel exits
(`decision.skip_no_refine_shift_noise`, `decision.subpel_seed_shift_noise`) multiply the
noise feature, which stays the luma sigma's (below), into a scale or a lambda count. The
compensable share and its limits, the static share, the still run and `source_match`'s
min(zero, match) are ratios or comparisons of two level SADs: unit-free. The noise skip's
`MIN_SIGMA` and `CAP_TO_MEDIAN`, the reuse term's constants and `rate.noise_floor_scale`
act on a luma sigma made at their meeting site (below).

**Trained inputs take the luma reading at one site each** (trained on it; the gate network
is off in every shipped preset; not refitted): `linear_threshold::noise_feature`
(2 `sigma_L` / 5) and `GateInputs::new` (the noise and the zero SAD per sample, both
doubled).

**Meeting sites.** A reader that meets a coded or quantized luma quantity states
`sigma_luma = 2 sigma_L` once, through the one constant
`nc_analysis::noise::LUMA_SIGMA_PER_LEVEL_SIGMA` (also what `noise::first_frame` divides its
luma estimate by):

- `noise_skip.rs` `luma_sigma`: the map's sigma from `Scene::change`,
  `2 L / 16 / 1.128`; its variance meets the zero-vector residual's squared error and the
  step's codable variance.
- `reuse.rs` `source_change`: the luma mean absolute change `2 L / 16`, against coded errors
  and steps.
- `quality_cap.rs` `luma_sigma` (`residual_sigma`): `2 median(L) / 16 / 1.128`, for the
  noise-relative step floor; `COUNTED_SADS` is 64 (4 per level sample), the median exact.
- `examples/still_probe.rs`: its oracle measures on the luma.

**Readers of the input's own moments.** Four readers weigh a level SAD against the input's
full-resolution moments: rate control's temporal hint (`rate_control.rs`, against the
spatial hint), layer propagation (`layer_propagation.rs`, against the intra cost, and its
noise quantile), the AQ refinements (`aq.rs` `scene_mean_abs`, against the block's standard
deviation) and the scene-cut test (`scene.rs`, against the intra activity). They share one
stated factor, `nc_encoder::input_moments::LUMA_SAD_PER_LEVEL_SAD` = 4, the plain triangle bound (a
level sample is the mean of four luma samples; owner's ruling 2026-12-03: one constant, four
readers, no re-fit; the propagation evidence above pointed at about 4). It exists only because the input's moments
are still at full resolution; moving them to the level (the follow-up below) removes it.

**No fallback under a scene limit ("do not exempt").** Where a scene match does not exist
(an odd vector: the level is never interpolated, `scene_match.rs`), the block is not
exempted and no SAD against the reconstruction stands in: the full-pel window is searched
(no early exit) and the quadrant looks for its vector (`scene_match_under`). The zero-vector
gates likewise read the scene's SADs wherever any gate is open; before, a preset with the
skip-HME gate at 0 and the static gate open (VP9 slower) judged its static gate by the
zero-vector SAD against the reconstruction.

**Follow-up for the owner: the input's full-resolution measurements.** Moving these to the
level removes `LUMA_SAD_PER_LEVEL_SAD`. Each with its readers and what they compare it
with:

- **Block moments** (`BlockStats` `sum`, `sum_sq_dev` per 8x8; `PrePass::run_strip_rows`).
  Against a scene level SAD, through the factor: the temporal hint's partner, the spatial
  hint (`rate_control.rs` `Complexity::from_preanalysis`, also the key model's size
  prediction and the bootstrap's temporal / spatial ratio); layer propagation's intra cost
  (`layer_propagation.rs` `intra_cost`); the AQ refinements' sigma (`aq.rs`
  `apply_first_key_mc_refine`, `apply_base_mc_concentration`); the cut test's intra activity
  (`scene.rs` `FrameCosts::of`). Against a SAD on the reconstruction: `aq.rs`
  `apply_periodic_key_aq` (sigma), `cell_activity` (a key's weight is the moment, an inter
  frame's the zero-vector SAD) and `in_frame_rate.rs` `superblock_weights`. Against the
  frame's own mean: variance AQ (`aq.rs` `BlockAq::plan`), `psy.rs` `ActivityMap::plan`.
  Against a quantizer step: `effort_class.rs` `KeyClassifier::proxy`. Against a fixed limit:
  the noise estimate's flatness test and its first-frame guess (`noise.rs`
  `FLAT_MAX_SUM_SQ_DEV`, `first_frame`, which already divides by 2 for the level), the
  camera fit's texture test (`global.rs` `is_textured`). Against another input's moments,
  exactly: the repeat test (`preanalysis.rs` `repeats`) and frame hold (`hold.rs`). Dumped
  only: `labels.rs`, `key_oracle.rs`.
- **Macroblock energies and `luma_energy`** (16x16 and larger `n x variance`, from the
  moments). `decision/measurer.rs` `source_energy`: against the prediction's AC energy
  (the psy penalty, `intra_choice.rs`), as DC intra's distortion against an inter cost,
  and against the inter winner's cost (`final_stage.rs`); the gate network's variance
  input (`motion.rs` `gate_evidence`).
- **`mean_variance`** (frame mean of the block variances): `SearchConfig::runs_level1`,
  against `analysis.hme_level1_max_variance` (off by default).
- **Row marks** (`row_marks.rs`: a hash of each marked luma row): frame hold's exact-repeat
  test, against the last coded frame's marks. An identity, not a magnitude.
- **`cell_stats.rs`** (per-cell mean, variance, gradient, orientation histogram of the
  source luma, with its residual): the label dump (`labels.rs`, `nc-cli`
  `label_columns.rs`), for learned models.
- **Psy / AC energies measured at coding time** (`psy.rs` `ac_energy`, `psy_rd.rs`): the
  source block's AC energy against its prediction's or reconstruction's; `key_plan.rs`
  `leaf_cost` (source variance against lambda x bits). Coded-resolution quantities by
  nature: listed for completeness.
- **`nc-av1` `cdef::picture_variance`** (a pass over the source luma): against
  `av1.cdef_local_strong_variance_min`.
- **`grain.rs`** (the film grain model): measured on the source luma alone, signalled in
  the stream.

## Layer propagation from the coded frames (work/prop-forecast, 2026-12-03 evening)

**Why.** Moving the scene readers to the superblock pair (above) cost AV1 slower +0.68 on its
first stage, all of it layer propagation (+0.72 [+0.04, +1.45] alone); its forecast, computed
MB-tree style from analysis costs, had grown its un-reused share (0.208 at v0.12.0, 0.229 main,
0.283 on the branch). The owner asked for such models to be fitted offline against captured
ground truth instead of trial constants.

**What it is now** (`layer_propagation.rs`, `coded_blocks.rs`; arm a4). The term measures how
much of each base cell the coded frames of the last period carried. The engine keeps one
record of the frame's coded blocks (the list the reuse term kept, moved out of it, with the same
trial undo in `engine_trial.rs`); each inter block notes its vector, which references it
predicted from (primary, secondary = the last high-quality frame, compound: half each) and the
share of its reference that survives into it: 1 for a block coded without a residual (a skip,
the static skip, a skip run), else `1 - min(residual, intra) / intra` from the planner's
residual energy at the search vector against the block's own luma energy (pre-analysis; MB-tree's
`1 - inter / intra`). After each coded frame every cell points, along its block's vector
rounded to the 8x8 grid, at the base cell it carries and the share surviving the chain (one
origin map per frame of the period); each counts its share for its base cell. At the next base
frame the count over the period's frames (clamped to 1) is the measured share; the forecast is
`0.2244 + 0.7055 x` the moving average (memory 0.5), clamped, co-located; the strength
`layers.propagation` is 0.8 wherever the term runs (main's offset scale). Re-fit:
`python3 tools/dev/refit.py fit propagation-forecast` on `/mldata/nanocodec-datasets/propagation-shares-2026-12-04`. No pixel pass and no
analysis vector; the one analysis input left is the block energy.

**No history.** A key is its own period's base and is measured, so the first offsets come at
the next base frame: 4 frames after a key on L1T3, one cadence cycle on a flat cadence stream
(8 frames at the start of the dataset's clips, 4 later); the same wait as the analysis-based
forecast, so short clips lose nothing new. A scene cut codes a key. Nothing stands in before
the first period completes (neutral: the static ladder).

**The arms, in order** (2026-12-03 evening; whole pool = `tools/dev/pool_ab.py --priority
landing`, 171 clips, 150 frames, against main):

| arm | carry | strength | AV1 slower dJ | HEVC slow dJ |
|---|---|--:|---|---|
| a0 | skip only, binary, identity line | 1 | +4.75 % [+3.82, +5.68] | +2.00 % [+1.37, +2.63] |
| a1 | skip only, binary, fitted line | 0.25 / 0.4 | +0.74 % [+0.34, +1.14] (108 clips, 0.25) | +0.06 % [-0.35, +0.46] (96 clips, 0.4) |
| a2 | any primary inter, binary | 1 | +2.50 % [+1.52, +3.47] (72 clips) | not scored (box disk) |
| a4 | fractional, primary + secondary + compound | 0.8 | +0.07 % [-0.21, +0.34] | -0.24 % [-0.51, +0.04] |

a4 committed at strength 0.8 (46e50a90c, identical streams to the head after the recode fix:
preset_identity 243/243): instruction fast loops against main, 16 clips: HEVC slow dJ -1.10 %,
instructions -3.54 %, score -1.32 [-2.55, -0.33]; AV1 slower dJ -0.05 %, instructions -0.45 %,
score -0.09 [-0.87, +0.72]. Signed c8i adoption screen, HEVC slow: DOES NOT IMPROVE, dJ -0.13 %,
dCPU -4.61 %, score -0.42 [-0.93, +0.11] over 63 clips (stage 1 -0.54; hard check -1.78). Under the
shared-mechanism allowance (`--unify`, +0.30: a separate analysis pass replaced by the shared
measured-reuse term; the coordinator's ruling) HEVC slow IMPROVES (re-judged from the same
encodes: mean -0.40, upper +0.05). AV1 slower c8i `--unify`: IMPROVES THE FRONT, dJ -0.04 %,
dCPU -1.03 %, score -0.12 [-0.54, +0.30] over 63 clips (plain rule: upper +0.25, does not).
Instruction fast loops of the other rungs that run the term (16 clips, 46e50a90c vs 03dcb0a37):
AV1 faster score -2.61 [-4.28, -1.16] (dJ -0.69 %, instructions -4.51 %); AV1 slow -1.06
[-2.27, +0.22] (-1.01 %, -0.64 %); HEVC veryslow -1.21 [-2.10, -0.30] (-1.00 %, -1.41 %); AV2
medium -0.41 [-1.53, +0.57] (+0.09 %, -4.03 %); VVC medium -1.44 [-2.34, -0.61] (-0.87 %,
-3.15 %). None worse. The reader moves change the CBR streams of every preset but H.264, AV1 and VP9
veryfast and VP9 faster (preset_identity 151/387 identical; fixed QP identical), so the medium
rungs were screened too (c8i, `--unify`, 63 clips; plain-rule figures beside): HEVC medium score
-0.37 [-0.50, -0.23] (dJ -0.21 %, dCPU -1.42 %; plain IMPROVES too); AV1 medium -0.09 [-0.20,
+0.03] (-0.11 %, +0.18 %; plain upper +0.01); H.264 medium -0.04 [-0.17, +0.09] (-0.08 %,
+0.22 %; plain upper +0.08). Loops: VP9 medium -0.27 [-0.51, -0.04], HEVC faster +0.03 [-0.22,
+0.27], AV1 veryfast (identical streams) +0.01 after the carried share was limited to rungs
that run the term (it had cost +0.29 % of AV1 veryfast's instructions). Landed (45eff5c99).

**The ladder holes** (on 45eff5c99, the slow rungs' bundle: propagation 0.8, flat 1, grid 3,
prekey 1). Loops (16 clips): AV1 medium -1.65 [-3.32, -0.17], AV1 fast -0.55 [-2.00, +0.78],
HEVC slower -0.43 [-1.66, +0.61], HEVC medium +0.41 [-1.04, +1.97], HEVC fast +0.28 [-0.46,
+1.04]. c8i screens, 63 clips: AV1 medium IMPROVES (plain rule), dJ -0.87 %, dCPU +2.00 %,
score -0.59 [-1.13, -0.10] (landed 3ca5fd54f: the bundle in nc-av1 DEFAULT_PARAMS); AV1 fast
IMPROVES (plain rule too), dJ -0.73 %, dCPU +2.16 %, score -0.40 [-0.75, -0.08] (landed
be72335b9): AV1's range is now faster..slower, monotone. HEVC slower DOES NOT IMPROVE (even under
`--unify`): dJ +0.17 %, dCPU +0.16 %, score +0.18 [-0.25, +0.62]: HEVC keeps on at slow and
veryslow only (its Non-monotone note stands, now with this measurement); HEVC medium and fast
were not screened (loops worse).

**Rungs that never ran the term** (loops on f35f222cf with the same bundle, 16 clips): H.264
medium +1.43 [+0.01, +2.68] (dJ +0.51 %, instr +4.21 %) and slow +1.43 [+0.17, +2.71] (dJ
+1.02 %, instr +4.36 %): worse; VP9 medium -0.07 [-1.06, +0.72], VP9 slow -0.42 [-1.74, +0.82],
VVC fast -0.47 [-1.51, +0.47], AV2 fast -0.45 [-2.03, +0.69]: none clearly negative, not
screened. Next candidates if the line continues: VVC fast and AV2 fast (one rung below their
defaults, which run the term), then VP9 slow.

Instruction fast loops (16 clips, a1 at strength 1): AV1 slower dJ +3.23 %, instructions
+7.68 %; HEVC slow dJ +2.11 %, instructions -0.52 % (not attributed).

**Measured causes.** (1) Scale: a binary carried share is a different unit from the old
log-normalised reuse: mean `1 - forecast` 0.67-0.72 (AV1) and 0.56-0.57 (HEVC) for a0/a1 against
main's 0.246 / 0.247, so strength 1 coarsened base frames about 3x as much. (2) Skip-only carry
calls a residual-coded moving block unreferenced: against the cells later frames actually
predicted from (`realised_use_h4`, chained from the leaf table), a0's forecast had r 0.10 (AV1)
and 0.23 (HEVC), a2's 0.45 / 0.45 (drone 0.06 -> 0.24, crowd 0.14 -> 0.48, pan 0.15 -> 0.41 on
AV1). (3) But a2 still lost: correlation with realised use is not a sufficient offline gate.
Against main's per-cell offsets (the thing that works) a2 had r -0.03 on AV1 (static: a2 coarser
on 35.9 % of cells by more than 0.25 of the span, main on 5.5 %): AV1 slower predicts much from
the secondary reference (the cadence base itself) and compound, which a primary-only carry
missed (a3, fractional primary-only: AV1 r 0.39, mean 0.47). a4 adds them: r with main's offsets
AV1 0.63 (static 0.53, crowd 0.62), HEVC 0.61 (static 0.53, crowd 0.60); at strength 0.8 its
mean matches main's (AV1 0.258 / 0.234, HEVC 0.215 / 0.234) and the cells off by more than
0.25 are few and of both signs (AV1 static 5.0 % main coarser / 7.5 % new coarser, crowd
3.4 / 7.1; HEVC static 5.4 / 5.9, crowd 5.1 / 4.4).

a4 by class, AV1 slower: bodycam -0.18, crowd +0.37, drone +1.12, lowlight +0.43, pan -0.56,
static +0.02, texture -0.01, videocall +0.18 (worst vc1k darklight slowmotion +8.0, otw portrait
crowd 1080p +7.8, nyc crowd +7.2, uvg campus 1080p +6.7); HEVC slow: bodycam -0.16, crowd -0.07,
drone +2.76, lowlight -0.19, pan -0.50, static -1.07, texture +1.39, videocall -0.22 (worst drone
roundabout c002 +9.7, otw portrait crowd 1080p +5.1). Both runs include the branch's other two
reader moves (base-MC concentration, first-key refinement on the superblock pair).

**Offline checks** (102-clip subset: every drone, crowd and pan clip and every third other;
`/home/mark/nanocodec-data/scratch/prop-forecast/sub`, `against_main.py` there):

```
python3 tools/dev/reuse_calibration.py record --binary BIN --codec av1 --preset slower \
  --clip-set rc-sub.json --clip-dir ~/nanocodec-data/work/pool-ab/clips-150 --out DIR   # build box
python3 tools/dev/reuse_calibration.py pack DIR --out SUB/ARM-av1-slower
python3 tools/dev/reuse_calibration.py forecast SUB/ARM-av1-slower SUB/ARM-hevc-slow --clip-set rc-pool.json
```

The fit's target is the same carried share the forecast measures, so its r is partly by
construction; whole-pool A/B decides.

## After the level unit (0195463b8, 2026-12-03 afternoon)

**First stage of the local screen** (16 clips of the 2026-12-03 draw, timed on the PC; score
= dJ + k dCPU, 95 % interval):

| rung | against main 894f68b5f | against v0.12.0 |
|---|---|---|
| H.264 veryfast | -0.36 [-0.88, +0.18] (dJ -0.30 %, dCPU -0.17 %) | -2.38 [-5.07, +0.37] (dJ -1.41 %, dCPU -2.77 %) |
| HEVC medium | +0.03 [-0.44, +0.51] (dJ -0.19 %, dCPU +2.08 %) | +0.19 [-0.55, +0.97] (dJ +0.36 %, dCPU -1.60 %) |
| AV1 slower | +0.45 [-0.51, +1.95] (dJ +0.46 %, dCPU -0.15 %) | not scored: the shared GPU had under 8 GiB free (`nceval.quick --resume 20261203-133722-av1-slower-6992fabb`) |

**A flat-curve clip** (`vc1k_android_indoor_slowmotion_darklight`, AV1 slower, dJ +11.2 %
against main): the screen's own argv at its four rates, rate logs of both builds. Static
share, camera motion and structure (flat) are identical on every frame; the first
difference is frame 1's temporal hint (128.9k / 108.0k: the factor 4 against the old
4-8 L) and its coded bytes at the same QP (177 / 167); rate control then plans differently
(frame 2 QP 122 / 110). Mean qindex +2.9 to +4.1 at equal bytes (within -1 %); pooled PSNR-Y
-0.010 to -0.017 dB, VMAF v1 -0.15 to -0.25. Its curve is nearly flat: from 300 to 1200 kbps
PSNR-Y 41.07 -> 41.48 and VMAF 75.0 -> 78.2, so 0.01 dB is worth about 3.4 % of rate and 0.1
VMAF about 4.4 %; the same clip swung -13 % and +5.8 % in two skip-test screens the same day.
A useful hard case, but its dJ is read with its PSNR / VMAF deltas. No fix (coordinator: not
a defect; the factor 4 stays unless the v0.12.0 comparison shows a consistent loss on normal
clips). The rate log has no noise-sigma column (missing twice that day): to add.

**The scene readers at superblock granularity** (owner's ruling; `source_match.rs`, its
phase half levels, `Analyzer::set_scene_matches` and `Encoder::reads_scene_blocks` deleted).
`SceneBlocks` reads each superblock's quarter-level search (the HME vector and the `HmeSads`
pair, source against source): where the best vector beat the zero vector each block moves by
the superblock's vector and keeps the superblock's share of its zero term; every other block
is still at its zero term. No pass of its own, on every searched frame. Its three readers:
layer propagation, base MC concentration, first-key refinement (fast loops on the old units
above: propagation better on all 8 arms, base MC better or flat on 6, first-key mixed within
noise).

## The cheap hot-4x4 certificate (work/fastpath-merged, 2026-12-04 night)

**What.** One plane-agnostic row kernel, `Dsp::sad_quad_max_8x8_row(src, rf, sads, quad_max,
ref_sums: Option<..>)` (scalar, AVX2 (AVX-512 inherits), NEON, SIMD128; checkasm; replaces
`sad_ref_sum_8x8_row`): per 8x8 block the SAD, the largest of its four 4x4 SADs and optionally
the reference sum, from the same loads. AVX2 interleaves two rows four bytes at a time
(`vpunpck{l,h}dq` of source and reference) so one `vpsadbw` sums a half-block over both rows:
the same `vpsadbw` count as the plain row kernel plus four unpacks a row pair; NEON/SIMD128
split their pair-sum accumulators at row 4. Pre-analysis stores the maxima per luma cell
(`PreAnalysis::reference_quad_maxima`) and per chroma cell (`ChromaCells::with_quad_maxima`)
only where `decision.refined_skip` is on (`Analyzer::set_quad_maxima`); off runs the old
kernels. The refined offer (`Encoder::stored_verdicts`) then decides the hot-4x4 luma test and
the chroma 4x4/DC test exactly from stored values: no sample read except where a unit has no
stored chroma (NV12 input, edge units) or a block's class bound differs from the frame's.
Debug builds assert each stored verdict equals `static_test::within_limits` on the samples;
unit tests `the_stored_{luma,chroma}_verdict(s)_are_the_sample_tests_own` (2000 random trials
each, bound at the maximum and one below it, concentrated sign-cancelling pairs).

**Why not maxdiff (A) or maxdiff-vs-mean (A2).** Measured on 91e067d8b's luma candidates
(throwaway log, H.264 veryfast, 60 f, rung 800): the exact 4x4 test refuses only 1.1 % (otw283),
2.4 % (hospital), 0.3 % (dancers), 0 % (crowd17) of the blocks it reads, all noise just past
the bound (worst max-quadrant / bound 1.35-1.7). Of the sample-tested blocks (A) 16 x maxdiff
<= bound certifies 12.4 % / 3.8 % / 38 % (per-cell 16 x maxdiff / bound is mostly 0.75-2.0).
(A2) maxdiff <= k x SAD/64 + c: k=3,c=1 passes 4 % / 14 % / 40 % and wrongly passes 1.8 % /
7.7 % / 12.5 % of the refusals; k=4,c=1 65 % / 77 % / 89 % with 41 % / 65 % / 25 % wrong;
k=5,c=2 94 % / 98 % / 99 % with 79 % / 96 % / 63 % wrong. A2 is a shape test and these
refusals are noise-shaped, so it either leaves most blocks on samples or passes most of what
the test refuses. (B) decides 100 % with no wrong verdict and costs no more than (A) would.

**Review (astra-review-fastpath-merged-2-20261204) answered.** 1 (High, fixed, test): stored
chroma is accepted unread only from the cells' largest 4x4 SADs (exact) or, without them, at
one AC bound (`static_test::chroma_settled`); `a_sign_cancelling_chroma_pair_in_one_4x4_is_coded_as_without_the_path`
(ordinary skips off) fails on the old rule (amplitude 24: pair 4x4 SSE 1152 with the path vs
234 without; 32: 2048 vs 224) and passes now. At amplitude 16 (4x4 SAD 32) the path copies the
pair (SSE 512 vs 148): the pair is within the codec's own chroma 4x4 bound, so the sample test
passes it too; the bound's limit, not this path's (left out of the test; open). 2 (High): the
three preset pins are tagged `Unscreened:` with the stale screen numbers removed. 3 (Medium,
fixed): the faint-edge test also judges the edge's own columns in both arms (contrast missing
where it is, left where it was, within 2 levels of the full path); the full path itself lags
the edge a frame at QP 28 (frame 16: contrast -8.1 where it is, 18.6 left behind, in both
arms), so the oracle is the full path, not the source. The hot / hot-1 boundary is in the unit
test. 4 (Medium): the reference-sum scratch is now allocated only when measured; the other
points (a superblock fetch after a refined accept, open bounds in the fused kernel, the walk's
flag tests) are not changed: the claim stands as "off: streams identical to main, cost
+0.1 %" (below), not "runs main's code". 5 (Low, fixed): a missing bound returns
`SkipVector::Unknown`.

**Measured** (frame_cost, H.264 veryfast, 60 frames, rung 800, whole-encode instructions vs
main c5c1834a6; binaries `scratch/fastpath-cost/bin/`; F4 = no guard, F11 = 91e067d8b sample
guard, Q0 = luma certificate only, Q1 = + chroma at one bound, Q3 = this head):

| clip | F4 | F11 | Q0 | Q1 | Q3 | bytes main / Q3 |
|---|---|---|---|---|---|---|
| fit_static_otw283 | -24.56 % | -16.55 % | -21.24 % | -17.99 % | -21.52 % (T0 -24.21 %) | 227,960 / 227,613 |
| pool_meva_hospital_g301 | -18.52 % | -9.41 % | -14.38 % | -11.59 % | -15.09 % (T0 -17.11 %) | 74,722 / 74,650 |
| crowd_mot17_09 | +0.01 % | +0.06 % | | +0.80 % | +0.77 % | 237,982 / 237,839 |
| pool_ducks_take_off_pristine | +0.95 % | +0.65 % | | +1.12 % | +1.17 % (streams identical) | 251,196 |
| pool_dancers | | | | +2.73 % | -0.03 % | 200,729 / 200,569 |

Streams (local encodes, same command): Q0 identical to 91e067d8b on otw283, hospital, crowd17,
ducks, dancers (the luma certificate gives the sample test's verdicts); Q3 identical to Q1
(the chroma maxima give the sample test's verdicts); Q3 differs from 91e067d8b on otw283 and
hospital only by finding 1's fix (227,610 -> 227,613 bytes on otw283). Off
(`decision.refined_skip=0`): faster ducks +0.12 %, crowd17 +0.10 % (frame_cost, 30 f), streams
identical to main at faster and medium on otw283, crowd17, ducks.

**Kernel cost** (1080p moving clip, T0, a frame): luma with sums 341 k + chroma 134 k + 14 k
dispatch = 489 k against main's `sad_8x8_row` 235 k and 91e067d8b's `sad_ref_sum` 223 k +
chroma `sad_8x8_row` 79 k: +187 k over 91e067d8b, the main part of ducks' and crowd17's
+0.5 points since F11 (T2 frames +2.0 % / +1.2 %). checkasm bench (ns per 1884-wide row,
AVX2): `sad_8x8_row` 219, quad max 308, quad max + sums 393.

**Next.** The moving clips pay the maxima on every frame although the offer only runs on a
still camera: measuring them only for frames the encoder expects to code on the refined rule
(the last still-camera verdict at pre-analysis time) would bring crowd17 / ducks back to
F11's level. Not run: NEON and SIMD128 checkasm (aarch64 and wasm32 clippy -D warnings pass;
x86 AVX2 / AVX-512 checkasm ok, 5,551,837 cases each).

## Off costs nothing, the hot-4x4 guard (work/fastpath-merged @ 91e067d8b, 2026-12-04 evening)

**Off == main in cost.** Line-table callgrind of main and the branch (builds: `CARGO_TARGET_DIR=
target-lt CARGO_PROFILE_GATE_DEBUG=line-tables-only`, binaries `scratch/fastpath-cost/bin/MLT`,
`F5L`/`F6L`; normalise the job paths when diffing, `report --by line`): the measurer's
`bilinear_window` had fallen out of line (+130 k a T0 frame, now `#[inline]`), the walk carried an
optional source and a closure (now main's walk; the refined ask is one out-of-line call made only
under the refined rule), the coded-block evidence write sits behind one flag. Switch off vs main
(30 frames, streams identical): H.264 faster ducks -0.06 %, crowd17 -0.13 %; H.264 medium crowd17
-0.06 %; HEVC faster -0.33 %; AV1 veryfast -0.29 %.

**Finding 3 fixed** (`a_faint_edge_moving_inside_a_cell_is_not_left_behind` enabled, passes): no
4x4 luma SAD past the early test's reject bound (3 x the codec's 4x4 bound, `hot_4x4_bound`) is
copied. A unit whose every cell SAD is within it is sample-free (`StaticEvidence::luma_clean`);
the rest take one fused macroblock test (`static_test::within_limits`) in the run offer where the
whole source is at hand. Measured dead ends: the codec's own 4x4 bound (1x) failed nearly every
static block (otw283: no refined copy left, T0 +18 % vs main); declining unclean cells at 3x left
none either (+2.6 %). The guard costs the static clips about 8-9 points of their gain.

**Table** (frame_cost --labels, H.264 veryfast, 60 frames, rung 800, whole encode vs main
c5c1834a6; bytes main/cand; psnr-y T0 main/cand): otw283 -16.55 % (227,960/227,610; 33.57/33.56),
hospital -9.41 % (74,722/74,650; 38.62/38.62), drone roundabout c004 -11.61 % (295,136/295,101;
38.03/38.04), crowd17 +0.06 % (237,982/237,839; T2 27.63/27.62), pp22 -1.09 % (229,799/230,083;
39.36/39.37), narrator -0.82 % (84,249/84,085; 33.55/33.54), dark call -1.88 % (224,898/224,242;
40.79/40.79), ducks +0.65 % (identical streams: the evidence, kernel and ask on a still-camera clip
whose blocks never qualify). preset_identity (`--strip-metadata`) vs main: 364/387; the 23
that differ are H.264 veryfast (7), faster (8), fast (8).

## Rebased, review fixes, landing shape (work/fastpath-merged @ e71a5345a, 2026-12-04 evening)

Rebased on main c5c1834a6 (settled squares kept: the planner reads main's `settled`, the
branch's `copies` field is gone; the refined rule decides only the fast path's accept), the
evidence agent's row-pass `begin` cherry-picked (33a80b195). Binaries
`~/nanocodec-data/scratch/fastpath-cost/bin/F4` (= e71a5345a), main
`~/nanocodec-data/charts/builds/c5c1834a`; script `fc3.sh`, logs `r/`.

**Correctness review (`~/nanocodec-data/work/astra-fastpath-correctness-review-20261204.md`).**
1 (High, fixed, test): a light/regular class switch is one engine method
(`Encoder::use_light_params`) that forgets the static bound caches. 2 (High, fixed, test):
`decision.refined_skip` and `analysis.refined_{step,luma,drift}` are refused as `nonbase.`
settings (the analyzer takes them once): no frame role can enable the path or the drift bound
differently, so the signed-change request (ordinary settings) covers every role (the light
overlay already refused the switch). 3 (Medium, OPEN): `a_faint_edge_moving_inside_a_cell_is_not_left_behind`
(ignored, in `refined_fast_path.rs`): a +-12 two-column edge moving inside a macroblock passes
the cell SAD with a cancelling signed sum; worst 8x8 luma SSE 3-4x the path off. The colour
ramp test passes. Fix options: a hot-4x4 term from the analysis (`sad_quads_8x8_row` against
the reference, a kernel change in every ISA, re-fit), or a sample 4x4 luma test on the accept
(gives up part of the static clips' gain). 4 (Low, fixed, test): a skip-run member is a zero
candidate only on the codec's confirmed zero vector (a leaf still is; `arm_skip` decides).
5 (cost): an empty flush forgets nothing; a flush forgets only a refusal.
Astra's regression item 4: the leaf reads the scene flag lazily (`SceneStatic`), after the
refined and noise offers.

**Measured** (frame_cost, H.264 veryfast, 60 frames, rung 800, whole encode, F4 vs main
c5c1834a6; bytes base/cand): otw283 -24.56 % (227,960/227,258), hospital -18.52 %
(74,722/74,647), crowd17 +0.01 % (237,982/237,839), pp22 -2.45 % (229,799/230,102), narrator
-1.53 % (84,249/84,457), dark call -2.58 % (224,898/224,211), ducks +0.95 % (identical streams).
Switch off (decision.refined_skip=0, 30 frames, streams identical to main): H.264 faster ducks
+0.31 %, crowd17 +0.30 %; HEVC faster crowd17 -0.28 %; AV1 veryfast crowd17 -0.25 %.
preset_identity (F3, `--strip-metadata`) vs main: 364/387, the 23 that differ are exactly H.264
veryfast, faster, fast.

**Left on ducks (T0, per frame, F3):** `static_skip_test` +375 k, `code_picture` +215 k,
`refined_static` 96 k (not inlined), `note_coded_block` 69 k; the cell-diff kernel is net
-21 k against main's `sad_8x8_row` + `sad_prev` (no gating needed on this clip). Line tables
now build (`CARGO_TARGET_DIR=target-lt CARGO_PROFILE_GATE_DEBUG=line-tables-only`, F3L);
`frame_cost.py report DIR --by line` needs line tables on both arms to give deltas.

**Landing shape:** engine default off; on at H.264 veryfast, faster, fast (one range from the
fast end, `Codec reason:` in each file); checks: monotone and uniform pass. Pre-existing on
main: two VVC roundtrip tests panic in `Block::log2_size` on a rectangle (`skip_candidate`).

## The fast path after the slow pan: drift bound, scene-flag readers, one ask (work/fastpath-merged @ 0e256b653, 2026-12-04 afternoon)

Handover for the next agent. Branch on main 6309d6349 plus 25fe42a79 (cherry-picked; a
rebase onto c5c1834a6 conflicts with main's settled squares in `partition_plan.rs` /
`picture_coding.rs`: the planner's `copies` field this branch deletes meets main's new
`settled` field). Pinned binaries `~/nanocodec-data/scratch/fastpath-cost/bin/` (main6309,
H6 = 0e256b653); frame_cost runs `fc2.sh` / `off2.sh` there.

**What changed since 050ee8ae5.**
- Drift bound (c621da426): a cell is refined only if `|source sum - reference sum| <= 0.33 x
  its refined limit` (`analysis.refined_drift`; 1 = off). The signed sums come from the
  cell-diff kernel (cherry-picked 1b07a5e17, `Dsp::sad_ref_sum_8x8_row`), read beside the SAD
  in `RefinedRow::get`. Slow-pan test green; a ratio form (|diff|/SAD) was rejected on
  reasoning: it would refuse clean static cells whose small change is a DC offset of the
  reference's coding. m = 0.33 only tried; {0.25, 0.5} not yet.
- Off = off (9b142829d): sums measured only where the fast path and a drift bound are on
  (`Analyzer::set_sum_diffs`), otherwise the SAD kernel alone. Fail closed (1c42ba95e): with
  the bound on and no sums (a frame role enabling the fast path where the encoder's settings
  do not) no cell is refined.
- Scene-flag readers (4406457d4, owner-approved): `decision::is_static` is main's scene flag
  for the planner, early offer, RD split, labels and the skip run; `decision::refined_static`
  decides only the fast path's accept. Reading the refined rule everywhere had taken main's
  free early offer from scene-static blocks (crowd17 T2 about +0.5 M instructions a frame).
- One ask (4406457d4, 77481a75a, 43de0a979, 30f9e43b9; Astra's static-regression review):
  `RefinedOffer` (accepted / declined with the skip vector it derived / needs chroma),
  `SkipVector` derived once; the refined decision asked once a macroblock and remembered for
  its leaf (`EarlyStatic::note_refined`, forgotten at a coding's start and a run flush); the
  scene's flag computed only for the ordinary run offer; a member waiting on chroma samples
  finishes them before the ordinary gate (this last one can change run membership).
- Evidence (the evidence agent's a5a60c4ec, 53fca098f): empty row segments rejected before
  any refined test; neighbour state tracked only for units a candidate reads.

**Measured** (frame_cost, H.264 veryfast, 60 frames, rung 800, whole encode vs main 6309d6349;
psnr-y the encoder's own, T0 base/cand): otw283 -22.92 % (bytes -0.31 %, 33.57/33.56 dB),
hospital -17.61 % (-0.10 %, 38.62/38.62), crowd17 +0.22 % (-0.06 %, T2 27.63/27.62), pp22
-1.51 % (+0.13 %), narrator -1.20 % (+0.25 %), dark call -2.07 % (-0.31 %), ducks +1.07 %
(streams identical: pure machinery). Switch off (4406457d4, streams identical): H.264 faster
ducks +0.03 %, crowd17 -0.09 %; HEVC faster -0.35 %; AV1 veryfast -0.39 %. The intermediate
heads showed the static loss Astra explained: ce47a1301 paid a scene scan and two refined
asks per accepted member (otw283 -17.7 %).

**Left (ducks T0, instructions a frame):** `code_picture` +228 k (not attributed: the gate
binary has no line tables; a `CARGO_PROFILE_GATE_DEBUG=line-tables-only` build on the box
failed, not looked into), `static_skip_test` +84 k, `refined_static` 70 k (not inlined:
emitted once as `refined_static::<Av2Backend>`), `note_coded_block` 68 k, the kernel net
+67 k (cell-diff agent: needs <= ~20 k), `note_refined` / `refined_of` 41 k (not inlined).
Then: m in {0.25, 0.33, 0.5}; landing shape (default off in the engine, on in veryfast only
until screens), preset_identity, monotone / uniform checks, ledger entry.

## The refined fast path merged: cost, off == main, the slow pan (work/fastpath-merged, 2026-12-04)

Handover for the next agent on `work/fastpath-merged` (rebased on main 0a1dffede; the
correctness commits of work/fastpath-luma-main, the cost commits, the tests agent's three
test commits). Binaries pinned in `~/nanocodec-data/scratch/fastpath-cost/bin/` (main2 =
0a1dffede, base573 = 573b0c59e, R2 = 83813e7fe, the head's tree but one comment).

**State.**
- Cost commits (stream-identical): one eligibility pass per unit of the smallest block
  (`static_evidence.rs`: H.264 the macroblock, others the 8x8 cell; the 16x16 zero
  vector read first, then each cell's refined test); one `is_static` per macroblock shared
  by the two run offers; coded cells tracked only in unit rows that hold, or sit above, an
  eligible unit; the journal only after a trial's first mark; a one-unit block reads one
  flag; `coded()` plain writes without a trial; refined limits kept per quantizer.
  H.264 veryfast, fast path on, vs 573b0c59e (b858f158c): ducks T0 -1.84 %, dark call
  -1.39 %, streams identical. c8i screen of b858f158c, veryfast: IMPROVES, 63 clips, dJ
  +0.37 %, dCPU -4.00 %, score -1.03 [-2.06, -0.15].
- A moving-camera frame reads the scene rule (stream-changing, coordinator decision).
- Off == main: with the refined rule not in force nothing is built and `is_static` reads
  the scene flags as main does. `preset_identity --strip-metadata --new-param
  decision.refined_skip=0` vs main: 387/387 (without `--strip-metadata` 9 H.264
  veryfast streams differ only in the SEI options text: any `--param` labels the preset
  "medium"). Switch off, 30 frames: H.264 faster ducks -0.10 %, crowd17 -0.27 %; HEVC
  faster -0.17 %, AV1 veryfast -0.21 % (crowd17).
- Not stream-identical by design, so left as they are: the ordinary run offer still asks
  the refined test again (it may fall back to the chroma samples); the leaf still asks
  `is_static` again (a run flushed between can turn a neighbour from pending to copy);
  the early superblock offer still asks the skip vector at the superblock.

**Open: the slow pan (`a_slow_pan_keeps_no_more_luma_error_with_the_fast_path`, enabled,
fails).** Diagnosis (temporary prints, removed): every frame the camera is judged still,
all 16x16 analysis vectors are zero, the scene flag is static on every cell (a 1-sample
shift of a smooth gradient is under its threshold), and 836-960 of 960 cells pass the
refined SAD limit (~4.8 a sample at QP 28) while the reconstruction drifts 2-4 a sample
coherently. The fix decided (coordinator, 2026-12-04): a per-cell bound on the signed
mean difference source - reference reconstruction as part of the refined test,
|sum_diff| <= m x step x 64 (m a registered parameter, well below the SAD fraction,
~0.05-0.1; also bounded relative to the cell's mean luma like the SAD limit). The data
comes from work/cell-diff (the zero-SAD row kernel also yields the per-cell signed sum,
i16, stored beside the zero SAD). Wire it in `begin`'s pass (`RefinedRow::get` beside the
SAD test, no second pass); check the slow pan passes, the dark call and the coherent
exposure/gain clips lose less, and otw283 / hospital keep their gain.

**Open: tooling.** frame_cost on the build box hung twice on pool_lowlight_bdd100 (the
encoder blocked opening its input FIFO, no feeder): fix in `tools/dev/frame_cost.py` on
main (fail when the feeder is missing or exits, a no-progress watchdog), with a test. Until
then measure bdd on the PC (it ran fine there).

**Open: landing shape.** `decision.refined_skip` default off in the engine, on only in the
H.264 preset files whose screens pass (veryfast passes; faster pending a screen with it
on); ledger entries for each commit above.

## The refined rule: the coding side's static decision (static-rule, 2026-12-03 evening)

**What.** The search's static bypass (`motion.rs`, and the `GateCell::Noise` cell's "moving"
filter in `motion/zero_sads.rs`), the planner's static node, the static skip's offer
(`static_skip.rs`, `skip_run.rs`), the RD split's static node and the label column all read one
predicate, `Residual::all_refined` (`nc_analysis::refined`): a block is refined when its 8x8
zero-vector luma SAD against the RECONSTRUCTION is within `RefinedRule::at(step)`, that is
`64 x clamp(max(f x step, 3 x 1.128 x sigma_L), 1, 10)`, `f` = `analysis.refined_step` (engine
default, no pins). Owner: "static skip should only happen on 'fully refined' BG"; "fully refined
means it would not be chosen to be improved at the current QP anyway". The scene's static flag
stays for the scene's readers (static share, still map, structure, noise, gate-net evidence);
`Scene::all_static` is gone.

**Which step.** Coding readers: the step of the coding in progress (`Encoder::coding_refined`,
set in `code_picture`, recodes included). The search runs before rate control, so its bypass
reads the last step coded at the same rate position (`Encoder::rate_position`: the cadence role
of a flat stream, the temporal layer's role in a layered one). Measured forecast error (rate
log, medium, 3 clips): previous frame 30-36 AV1 qindex / 1.2-2.5 H.264 QP; same cadence
position 5-10 qindex.

**When the two disagree** (64x64 superblocks, share of all, 3 clips at medium): AV1 search-only
3.5 %, coding-only 3.6 % (both 56.9 %); HEVC 7.9 / 8.2 % (36.8 %); H.264 4.1 / 4.4 % (22.9 %).
Search-only: the bypassed superblock is coded from its zero-vector data and may split and code a
residual. Coding-only: a searched superblock becomes a static node at its searched vectors. Both
are safe.

**Noise floor at the level.** The floor is the scene's static limit per level sample read per
luma sample (motion keeps its size through the 2x2 mean). Stated in luma noise (x 2 sigma_L) it
admitted a slow pan under noise as refined, the bypassed superblocks fed the noise estimate the
pan and the estimate rose with its own floor (`a_pans_motion_is_not_read_as_noise` failed).

**Measured (cand2 = f 0.15, against main 19a5e5d4f / 525b49e91).**

| check | H.264 medium | HEVC medium | AV1 medium | AV1 slower |
|---|---|---|---|---|
| instruction loop (16 clips) score | -1.20 (dCPU -5.35 %) | +0.67 [+0.06, +1.46] | +0.14 (dCPU +0.51 %) | -0.16 (dJ -0.47 %, dCPU +3.93 %) |
| c8i screen, stage 1 | DOES NOT IMPROVE: dJ +1.51 %, dCPU -5.98 %, +0.20 [-0.32, +0.81] | | | |

The screen's loss sat on slow-motion calls (+3 to +7 %), pans, handheld, low light. At the
benchmark's rates the limit sat at the clamp's 10 per sample most of the time (median coding
limit per sample: H.264 crowd QP 43 10.0, chirla 6.0; HEVC 10.0 / 6.7; AV1 10.0 / 7.5): 0.15 x
step is too loose. The gate proof (planner-fit, H.264 r800) fits `recon/step` near 0.022.

Tighter fractions, loop scores against cand2 (composite against main in brackets):

| f | H.264 medium | HEVC medium | AV1 medium | AV1 slower |
|---|---|---|---|---|
| 0.05 | +0.32 (-0.88) | -0.35 (+0.32) | -0.11 (+0.03) | +0.42 (+0.26) |
| 0.025 | +1.74 (+0.54) | -0.26 (+0.41) | -0.06 (+0.08) | +0.52 (+0.36) |

A plain step fraction does two jobs (reject still blocks whose reference is coded coarser than
this frame; admit truly refined background) and no value wins at every rung; the reference-error
form (the gate proof's `refined`) separates them. cand1 (previous frame's step, noise floor in
luma units): AV1 medium whole pool dJ +0.37 % [+0.18, +0.56].

### cand6: state and next step (static-rule agent, 2026-12-03 21:35; a fresh agent takes over)

**Candidates on `work/static-rule`** (none landed; base fd0fa8657):

- cand1: f 0.15 on the previous frame's step, noise floor in luma units: AV1 medium whole pool
  dJ +0.37 %; the luma floor made a noise-estimate loop (fixed in cand2).
- cand2 (6806a2495): f 0.15, coding readers at the coding's step, search at the rate position's
  last step, level noise floor: H.264 medium c8i screen DOES NOT IMPROVE (dJ +1.51 %, dCPU
  -5.98 %, +0.20 [-0.32, +0.81]); the limit sat at the 10-per-sample clamp.
- f 0.05 / 0.025 arms: no fraction wins everywhere (table above).
- cand3r (ab918c3af): step weighted by reuse (0.025, x6 unreferenced): never measured.
- Reference-error form: the helper's commits (578afbdaf, 5739f5dd2), `analysis.refined_ref_error`
  default off (with the error subtracted the SAD test is implied by the plain one; the MSE
  bound added no recall in the AV1 fit).
- cand4 (0aa9f6fec): + left/top neighbours coded as copies (`coded_copies.rs`), search
  bypass also needs zero analysis vectors around. Not measured (superseded at once).
- cand5 (7a0041467): + zero best per 8x8 cell: static area collapsed in the encoder
  (chirla medium 77 -> 13 %), instructions +5 to +26 %: per-8x8 vectors on still blocks are
  often a sample off zero, and the stricter bypass cascaded.
- **cand6 (63e0d6843, HEAD)**: `decision::is_static` = refined at 0.1 x the coding's step
  (x1.5 on unreferenced frames) AND zero is the analysis' best vector at the block's own field
  size AND left/top cells coded as zero-vector copies (not yet coded: 16x16 analysis vector
  zero); search bypass on refined (forecast step) alone.

**Offline evidence** (H.264 whole-pool skip records; scripts `signals.py`, `widen.py`,
`smooth.py`, tables `pool-signals.txt`, `pool-widen.txt`, `pool-smooth.txt` in
`~/nanocodec-data/scratch/static-rule/`): A (SAD vs step) alone tops out at 86-88 %
precision; + codec skip vector zero: 98 % at 0.05 x step, loss 0.08 %; + zero best (the MB's
16x16 analysis vector): loss 0.02-0.04 % at 0.1 x step, recall 35-52 %; previous-frame copy
and absolute limits add nothing; smooth path at the skip vector <= 0.05 x step: 7 % of area,
98 % residual-free in main, loss 0.01 %.

**cand6 in the encoder** (`frame_cost --labels`, H.264, 60 frames, main fd0fa865 vs cand6;
logs `~/nanocodec-data/scratch/static-rule/fc-cand6/`): luma MSE and bytes level on all eight;
whole-encode Ir medium: crowd_mot17_09 +2.4 %, pan_jaad_0127 +2.2 %, chirla -0.7 %, darklight
call +0.6 %; veryfast +5.0 / +4.6 / -2.3 / +3.2 %. Static-offered area on T0, main -> cand6:
chirla 77 -> 16 % (medium) / 23 % (veryfast), crowd 30 -> 23 %, pan 18 -> 10 %, darklight
44 -> 19 %; on unreferenced T2 frames cand6 offers more (darklight 48 -> 68-77 %). Safe on
quality, but recalls less than main's scene flag on referenced frames, so CPU rises.

**Next** (the coordinator's brief to the successor): widen under the quality budget (owner:
"sufficiently close that quality is not impacted", the widest rule whose mistakes stay
within about 0.05 % J): the noise floor on A now that motion evidence guards slow pans
(chirla at QP 28: 0.1 x step is 1.6 per sample), and the neighbour form (separate whether
A or the coded-neighbour condition, which can cascade, limits recall). Then loops, the c8i
screens at H.264 medium and veryfast, identity list, conformance, landing.

**In flight when handed over:** instruction loops of cand6 against fd0fa8657 at H.264 medium,
H.264 veryfast, AV1 medium, HEVC medium (logs `fl6-*.log` in the scratch directory; they were
waiting on the release build). The smooth path is the static-path agent's
(`decision.refined_skip`, branch static-path) on this predicate.

### cand7: the chosen rule (static-rule successor, 2026-12-03 22:00)

**Rule** (`decision::is_static`, commit 7c51e2f96): `Residual::block_refined`, the block's summed
zero-vector SAD against the reference's reconstruction within `0.3 x step` per sample at the
coding's step (clamp 1..10 per sample, the block's own size, not every 8x8 cell), AND the left
and top cells coded as zero-vector copies (cells not yet coded: their 16x16 analysis vector
zero), AND every 16x16 analysis vector the block covers zero. One fraction for every frame.
Removed: `analysis.refined_unreferenced_gain`, the reference-error form
(`analysis.refined_ref_error`, `coded_error.rs` in both crates). The search bypass keeps the
per-cell `all_refined` at the forecast step (a small mover inside a superblock is searched).

**Offline table** (`~/nanocodec-data/scratch/static-rule/grid.py` -> `pool-grid.txt`; whole-pool
H.264 skip records, medium, referenced frames, motion = codec skip vector zero and analysis
16x16 vector zero; area / recall / J loss of the mistakes, family halves in brackets):

| neighbours | f 0.1 | f 0.2 | f 0.3 | f 0.4 |
|---|---|---|---|---|
| none | 23.7 / 38.3 / 0.020 | 32.6 / 51.4 / 0.115 | 34.7 / 53.5 / 0.197 | 35.3 / 53.8 / 0.249 |
| coded copies | 22.2 / 36.3 / 0.002 | 29.6 / 48.0 / 0.028 | 30.8 / 49.7 / 0.041 (0.040 / 0.042) | 30.9 / 49.8 / 0.044 |
| analysis zero | 17.3 / 28.0 / 0.003 | 24.4 / 38.8 / 0.044 | 26.2 / 40.8 / 0.088 | 26.7 / 41.0 / 0.119 |

Veryfast, coded copies: f 0.2 40.5 / 60.3 / 0.045 (0.039 / 0.053), f 0.25 41.3 / 61.3 / 0.053,
f 0.3 41.5 / 61.6 / 0.058 (0.052 / 0.066), f 0.4 41.6 / 61.7 / 0.061: 0.3 sits at the bar's edge
there (0.25 would be 0.053); kept at 0.3 for one value, the screen decides.

Unreferenced frames: recall stops rising at 0.15 x step, J loss <= 0.008 % (coded form) at any
f. A per-sample floor of 1..3 changes nothing above f 0.15. The encoder's level noise estimate
(gate-records `frame_noise_sigma`) is near 0 on most clips (static_chirla 0.0), so a noise floor
never binds. Static chirla at f 0.1: A passes 41 % of the area, analysis zero 85 %, skip zero
100 %: the step fraction was the limit there; on crowd, pan and the dark call the motion
evidence limits (area flat from f 0.15).

**Real encoder** (frame_cost --labels, H.264 medium, 60 frames; cand6 + `analysis.refined_step`
against main fd0fa865): static-offered on T0, chirla 69.0 % at 0.3 and 75.4 % at 1.0 (main
77.2 %), MSE identical; crowd 31.6 % (30.1), pan 14.7 % (18.0), dark call 48.6 % (44.1). But
instructions rose even at 1.0 (chirla +1.95 % with 96 % of the area bypassing the search): the
predicate's own reads cost ~3.2 M Ir per T0 frame (4.8 %).

**cand7 in the encoder** (7c51e2f96 against main 0c909e41, same tool; logs `fc8-*.log` in the
scratch directory). Static-offered on T0 (main -> cand7), medium / veryfast: chirla 77.2 ->
71.9 / 76.5 %; crowd 30.1 -> 32.9 / 36.7 %; pan 18.0 -> 14.5 / 16.7 %; dark call (T0) 44.1 ->
49.7 / 59.0 %. Luma MSE level (chirla 9.84 -> 9.83, crowd 46.95 -> 47.05, pan medium 36.93 ->
36.94; pan veryfast 43.09 -> 43.44 at 0.4 % fewer bytes; dark call medium 4.47 -> 4.54 at 1.1 %
fewer whole-stream bytes). T0 instructions, medium: crowd +0.1 %, pan +1.1 %, chirla +1.4 %,
dark call -3.0 % (whole encode -11.6 %); veryfast +2.8 / +3.6 / +6.0 / +8.8 %: the predicate's
evaluation still costs more than the decisions it removes until the bitmask evaluation and
the fast path are on top. Chirla medium at `analysis.refined_step=1.0`: 75.4 % offered, so of
main's 77.2 % the step fraction holds back 3.5 points and the neighbour and zero-vector tests
1.8. cand7 reads the 16x16 zero vectors
once per coding (`static_evidence.rs`) and orders the tests cheapest first; the static-path
agent builds the per-cell bitmask evaluation and the fast path on top.

### Reconciliation: why the table said 0.04 % and the loops 2 % (static-rule, 2026-12-03 23:00)

Loops (16 clips, instructions) of `work/static-merged` 7c249e9a5 (cand7 + the fast path
`decision.refined_skip` on) against main 0c909e412: H.264 medium dJ +1.11 %, dCPU -15.6 %, score
-2.30 [-5.46, -0.15]; AV1 medium dJ +1.92 %, -10.6 %, +0.43; HEVC medium dJ +0.85 %, +0.2 %,
+0.87. The loss sits on dark and low-light clips (H.264: dark call +5.9 %, lowlight +3.8 / +3.6 %).

- The search bypass on the refined rule (no motion evidence) at 0.3 x step bypassed moving
  low-light superblocks (AV1 medium: lowlight_bdd100 3.9 -> 38.3 %, MSE +5 %). 093f6729e puts the
  bypass back on the scene flag: MSE equal to main on both clips.
- The table's figure was a pool mean; per clip the rule cost 1.2-1.7 % (fit_lowlight_pp22_093)
  and 0.9 % (lowlight_bdd100).
- The "coded copies" neighbour column was main's own decision, the truth (a label leak); the
  encoder's neighbours are its own decisions. Without the neighbour test the same clips cost
  4.9-6.1 % and 2.3-2.5 %.
- A block sum at 0.3 x step allows 8-15 per sample on dark content, far over the codec's
  dead-zone bounds; the fast path with the codec's full SAD test kept is exact.

Refit on the codec's own bounds (skip vector and analysis vector zero, chroma at the codec
bounds, no neighbour test; `mfit.py`, `gfit.py`, `pool-mfit.txt`, `pool-gfit.txt`): luma 8x8
cell SAD <= g x the 4x4 bound, H.264 medium area / pool J loss / worst clip: g 1 (exact) 7.6 %
/ 0.000 / 0.01 %; 1.5: 10.6 / 0.001 / 0.05; 2: 13.3 / 0.003 / 0.21; 3: 18.1 / 0.011 / 1.02;
veryfast g 1 13.9 / 0.001; 1.5 19.2 / 0.009 / 0.54; 2 23.9 / 0.016 / 0.78. Next: a g parameter
on the static-path agent's exact accept, arms g 1 / 1.5 / 2 on the loop's dark clips.

### Dark and low-light: the luma-adaptive per-cell rule (fastpath-luma, 2026-12-04)

Owner: "'and a few dark and low-light clips' isn't it possible to understand why and e.g.
consider making it luma level adaptive?" Branch `work/fastpath-luma-main` (aeae3e18d, one
commit on main 106ad7de7; the history on `work/fastpath-luma`).

**Why** (recon diagnosis, `~/nanocodec-data/scratch/fastpath-luma/diag.py`: 093f6729e with
`decision.refined_skip` 1 against 0, the display recon per 16x16 cell, H.264 veryfast
rung 800, 150 frames). The copies the fast path made that the full path coded add, in % of
the clip's luma SSE: pp22_093 +5.15, lowlight_bdd100 +3.02, narrator +2.77, dark call
+1.22; static otw283 +0.38, hospital +0.08 (their whole-clip SSE falls 3-4 %). Weighted
by the error they keep, the costly copies are textured (sd 19-29) with one hot 4x4 (worst
4x4 16-26 a sample, block mean 5-6: the block sum hid it), their change mostly a coherent
shift (|mean difference| / SAD 0.6-0.9, static clips 0.2-0.4: exposure and gain), on cells
of mean luma 30-60 at QP 34-42 where 0.3 x step allowed 8-10 a sample. Not persistence
(runs 2-3 frames against 8-12 on the static clips); not chroma on H.264. The medium loop's
metric split (7c249e9a5): PSNR-Y and MS-SSIM lose, VMAF mixed.

**Rule**: every 8x8 cell (the analysis' own SADs, no block sum) within
`min(0.3 x step, 0.1 x its mean luma)` (`analysis.refined_luma`, the cell sums of the
analysis' moments). Offline replay on the diagnosis cells, extra-copy luma SSE left:
pp22 5.15 -> 0.11 %, bdd 3.02 -> -0.01 %, narrator 2.77 -> 0.92 %, dark call 1.22 -> 0.67 %;
static clips' shared copies kept 88-95 % (as without the luma term). Left: the dark
call's flat dark DC shifts (a signed per-cell mean difference would catch them: not
stored by the analysis), narrator's bright textured 4x4s (no 4x4 SADs in the analysis).

**Cost**: `is_static` per call plus the evidence build cost a moving clip about 3 %
(ducks, frame_cost). Now one pass per coding (`static_evidence.rs`), nothing more where
no aligned square of the smallest block is all refined. A padded coded picture (360-line
clips) is wider/taller than the analysed grid: read on the analysed grid (cf9191594
panicked there; 602e00445 silently had no fast path on those clips).

**Measured** (511853f77 = the rule on 0c909e412): c8i H.264 medium IMPROVES THE FRONT,
63 clips, dJ +0.01 %, dCPU -3.85 %, score -0.83 [-1.56, -0.18]. frame_cost H.264 veryfast
whole encode vs 0c909e412: crowd17 +0.03 %, ducks +2.62 %, dark call +2.29 %, bdd +4.01 %,
narrator -6.4 %, otw283 -46 %, hospital -36 %, pp22 -11 %. The 093f6729e screens for
reference: medium dJ +0.37 %, dCPU -4.83 %, DOES NOT IMPROVE (5 clips carried 20 of the
24 summed dJ points: police lowlight, volleyball, pp22, smoke sauna, bdd night; 37 of 63
clips above +2 % CPU).

## One path (landed as 81c79b7a3, 2026-12-03)

The current state of the analysis. The commit message of 81c79b7a3 lists the 19
mechanisms it removed and the 3 it added; the sections of this file and of the other
handoff docs that name the removed ones are marked "Historical".

**What every codec, preset and layer does.** A frame's pre-analysis and full-pel motion
search read the encoder's reconstruction in its reference slot; the scene's own change
(static flags, static share, still runs, noise, the temporal hint, the search's gates)
reads the input's 2x2-mean half level against the half level of the reference's SOURCE,
which each frame's pre-analysis fills from its own input and leaves in the slots its
reconstruction refreshes (`SlotLevels`). Whole frame, every row. No source picture is a
reference and no mode selects anything.

**Readers.** A frame's analysis is read through two views (`crates/nc-analysis/src/views.rs`):
`Scene` (source against source) and `Residual` (against the reconstruction), with
`SceneSad` / `ResidualSad` and no conversion. The frame scalars (`compensable_share`,
`camera_motion`, `noisy_still_residual`, `noise_sigma`, `static_share`, `temporal_change`)
are `Scene` methods, one implementation each. `tools/ci/check_analysis_readers.py` (in
`tools/ci/check.sh`) checks every reader and the "Reader table" above.

**`nc_analysis::SourceChain`** (`source_chain.rs`) drives an analyzer where no encoder runs,
each picture standing for its own reconstruction: the start-up look-ahead
(`startup_lookahead.rs`) analyses the first inputs before anything is coded; the examples
and the tests use it too. Its module doc carries the justification.

**After a resize** each slot's source half level is resampled once (`SlotLevels::resized`),
so the first frame at the new size measures its scene change like any other. Those levels
are resampled sources, not built from the new-size input.

**Frame hold** holds exact repeats only (`crates/nc-encoder/src/hold.rs`).
- `nc_analysis::SourceChain` (`source_chain.rs`, about 115 lines): drives an analyzer where no
  encoder runs, each picture standing for its own reconstruction. Needed because the
  start-up look-ahead (`startup_lookahead.rs`) analyses the first two inputs before
  anything is coded; the examples and the tests use it too. It calls the analyzer exactly
  as the encoder does and replaces the five no-reference entry points.
  Since the no-input-copy job (2026-12-03) the look-ahead no longer uses it (it measures
  on the two frames' levels, `nc-analysis/src/analyzer/startup_profile.rs`), and
  `SourceChain` is compiled only with nc-analysis' `source-chain` feature, which the
  examples and tests switch on and no encoder build does.

**Limits in the scalars' unit** ("The compensable limits" above):
`layers.adaptive_max_compensable` and `rate.cadence_max_compensable` 0.40,
`layers.adaptive_noise_compensable` 0.03, `layers.adaptive_max_noise_residual` 1.8 as the
engine default.

**Open** (the auditor's Phase 2 list, as under "The bundle in progress"): the analyzer's two
full-resolution input buffers (`INPUT_FRAMES`) and `SourceChain`'s slot copies; `SceneBlocks`'
raw-field arm; the full-resolution static rule pre-analysis still computes in
`Dsp::analysis_stats_row` and the scene pass overwrites; raw SAD access through
`PreAnalysis.blocks` and the grids; SAD newtypes on the motion structs; the fast-loop table
against v0.12.0 (not measured yet: CPU and quality of the bundle against the release are
unknown until it exists); the static-share over-read on crowd and low-light clips.

### One-path branch state (work/recon-onepath)

> Historical (before the one-path bundle, 81c79b7a3, 2026-12-03): names removed options.

Written 2026-12-03 06:20 for a successor. Nothing is landed or pushed; the branch has not
been rebased (it stands on main 54d5c023d plus f588a85a8 and 6e78a39ff).

**Commits** (oldest first): f588a85a8 (views), 6e78a39ff (pins and defaults removed),
e39ed5d34 (WIP C1, analyzer on one path), 8211e02a9 (spatial layers on the
reconstruction; frame hold is the exact repeat only), acb9fd4cd (the deletions, tests,
tools, docs), then this state note.

**Gates, all on acb9fd4cd, on the build box:**

- `cargo clippy --workspace --all-targets -- -D warnings`: clean.
- `cargo test --release --workspace --no-fail-fast`: 43 test binaries, 2060 passed, 0 failed,
  40 ignored (AV1 `spatial_svc` 12 / 12 among them).
- nc-dsp cross-target `cargo check`: aarch64-unknown-linux-gnu and wasm32 +simd128 compile
  (the kernel removal); NEON and SIMD128 were compiled, not run.
- `check_file_size.py`, `check_encode_paths.py`, `check_names.py`,
  `check_preset_monotone.py`: all exit 0 (analyzer.rs 1091 lines, preanalysis.rs 822).
- Landing conformance (gate build, 12 workers): 732 / 732 streams bit-exact in every
  decoder (H.264 61, HEVC 61, VVC 66, AV1 256, VP9 242, AV2 46).
- `preset_identity.py` against main 54d5c023d (build eb8f662d): 38 of 387 streams
  identical, 349 differ, as expected of a stream-changing bundle. Unchanged: H.264 fast and
  faster (9 / 9 each), H.264 medium 8 / 9, AV1 medium 7 / 9, AV1 fast 4 / 9, H.264 veryfast
  1 / 9. Every stream differs at: H.264 slow, slower; HEVC, VVC and AV2 at every rung; AV1
  veryfast, faster, slow, slower and all four layered presets; VP9 at every rung and all
  four layered presets. Which removed mode moves which rung was not separated.
- The leftover grep of the brief finds, outside sections marked historical and
  `levers.jsonl`: nc-web's own `SourceFrame` type and its mentions (crates/nc-web,
  tools/web, four docs), "Decimated enhancement" (spatial SVC intervals:
  `stress_matrix.py`, spatial-svc.md), the recorded parameters of past runs in
  `docs/results/bd-vs-speed-plan.json`, and the "One path: built" section above (since rewritten as "One path"). None is
  the removed path.

**Not run:** `static_recovery` as its own long run beyond the workspace tests, any fast
loop or screen (owner item 7), the Jetson.

**Unfinished** (reasons were in "One path: built", "Kept"; that section is now "One path", "Open"): the full-resolution static rule
and chroma SADs still computed and then overwritten; the scene probe without a reader;
`SceneBlocks`' raw-field arm; `Fields::store` for static-bypassed superblocks; the
auditor's reader list, per-codec settings without reasons and `last_scene_sads`.

**Rebase note** (from the coordinator, not checked here): `work/recon-main` (2aabd5fdc)
has since rewritten `views.rs`, deleted `SceneRow` / `scene_rows` / `scene_residual_sum` /
`sampled_fine` / `residual_per_sample` / `mean_me_dist`, moved `frame_noise` to
`MotionAnalysis::still_changes`, added `Analyzer::camera_fit` and changed
`quality_cap::residual_sigma`. This branch edits the same functions (list under "Readers
changed only as far as a deletion forced", plus `views.rs`: one import and
`BlockStats::is_static` for a clippy lint), so those hunks will conflict; take
recon-main's versions and re-apply only the removal of `sample` / `RowSample`.

### The parked attempt (earlier on 2026-12-02), for the record

> Historical (before the one-path bundle, 81c79b7a3, 2026-12-03): names removed options.

`analysis.recon_reference=1` is on for AV1 fast and medium only. At HEVC medium every
variant tried lost on the 12-clip fast loop (`nceval.quick --local --fast-loop`; score =
dJ + 0.106 dCPU):

| static floor | dJ | dCPU | score |
|---|---|---|---|
| 0.15 x step (AV1's) | +0.44 % | +2.14 % | +0.66 [-0.43, +2.31] |
| 0.3 x step | +1.19 % | -4.55 % | +0.71 [-0.38, +2.32] |
| 1.0 x luma RMS coding error | +0.27 % | +3.41 % | +0.63 [-0.55, +2.43] |
| 1.5 x luma RMS coding error | +0.63 % | -3.39 % | +0.28 [-0.68, +1.63] |

What is known:

- The step is already one codec-correct definition (`sample_step`: orthonormal-coefficient
  step for every codec); the static floor is not "scaled for AV1". At matched rates HEVC
  leaves 1.2-1.4x AV1's luma error per step, so at 0.15 x step HEVC counts far fewer blocks
  static against the reconstruction (meva 0.51 vs AV1 0.79, source 0.88) and the planner's
  never-split-static rule stops firing: leaves +78 % (meva), +140 % (chirla). That is the CPU
  loss (static-camera clips: meva +21.6 %, chirla +19.4 %).
- An error-relative floor (branch `work/recon-error`, ad257482c) equalises the static share
  across codecs (1.5: HEVC/AV1 0.956/0.977 chirla, 0.977/0.980 meva) and turns CPU negative,
  but HEVC still loses quality, almost all on `pool_meva_school_g336` (dJ +6.7..+7.9 % in every
  arm; without it the 1.5 arm is about +0.07 %). At CBR 1200 recon-off P frames keep refining
  the still scene from about frame 65 (36-39 dB); recon-on frames stay at 34.8-35.6 dB
  (35.81 -> 35.17 dB over 150 f).
- The planner's never-split rule means "residual quantises to zero": a step quantity. Floors
  clamp at `STATIC_MAX_SAD_PER_PIXEL` (10 SAD/px), so 0.3 x step is capped from HEVC QP ~35.
- Still detector ruled out: branch `work/recon-static` (d93f8ee07, 4c113e8af; also carries the
  H.264 agent's `decision.recon_source_static_skip`, default off) makes the still detector also
  require the block's own source change to be static. Meva CBR 1200 still share fell to
  0.02-0.14 (recon off 0.45) with leaves back at recon-off levels at 0.3 x step (541 vs 526),
  yet PSNR stayed 35.19-35.31 dB vs 35.81. Neither still share nor partition depth explains it.
- A per-block source-moment static test (|d sum|, |d sd|) was checked and dropped: at the
  thresholds that match the SAD static share it called 20-40 % of moving blocks static (chad,
  meva, drone).
- Untested readers that differ from the source path: the reference-error correction
  (`recon_error_step`: first-key refinement, base MC concentration, persistence) and the
  search vectors/SADs measured against the reconstruction. Next step if resumed: meva CBR
  1200 with `recon_error_step` 0 vs 0.15, then per-frame QP/residual on frames 65-125.

## Against the reconstruction: diagnosis, the measured error grid, and what is next (recon-others, 2026-12-02)

> Historical (before the one-path bundle, 81c79b7a3, 2026-12-03): names removed options.

State on main: `analysis.recon_reference` is on at AV1 fast and medium only. Each reference's
coding error is measured per 8x8 block (a16f6825a, live in real encodes since 4b094f6ab) but
**no reader uses it yet**; the two step settings (`analysis.recon_static_step` 0.15,
`analysis.recon_error_step` 0.10, engine defaults since a303ef8e5) still do the work. The
reader switch that would replace them is built and measured on branch `work/recon-land`
(23a3dd463, two commits) and was **not landed**: it fails the adoption screen at AV1 medium.

### Diagnosis (all measured on main 4a8ed26ef unless said)

> Historical (before the one-path bundle, 81c79b7a3, 2026-12-03): names removed options.

- The parked VVC / AV2 medium results (+7.54 / +5.69, dJ +6.2 / +5.2 %) were run with
  `recon_reference=1` alone; both steps were 0 in the engine then. With the steps: VVC medium
  dJ +0.39 % dInstr +3.0 %, AV2 medium +0.75 % / +0.64 %, VP9 medium +1.89 % / +3.6 % (fast
  loop, 12 DEV clips, instructions).
- At fixed QP, recon on is neutral and cheaper (VVC, AV2, AV1; chad and meva: luma PSNR within
  0.04 dB, bytes within 0.5 %, instructions -1.3..-7.9 %). The losses are in CBR: frame-level
  readers and the block statistics they read, not the block decisions.
- AV1 slow, chad 720p 500 kbps: the first cadence refresh (frame 8) first-codes 391 kbit with
  source analysis, 139 kbit with recon; 352 kbit with `layers.propagation=0`, 348 kbit with
  the error step at 0.2. Layer propagation reads `scene_blocks`, whose uniform allowance (a
  share of the step) is far below a still textured block's real coding error, so the block
  reads as not reused and is coded coarse. With propagation off on both sides AV1 slow is fast
  loop BETTER (dJ -0.37 %, dInstr -0.88 %); propagation is on exactly where recon lost (AV1
  faster / slow / slower, VVC and AV2 medium) and off where it was adopted.
- The rate hint against the reconstruction is flat (~330k on chad where the source reads
  30-240k) and the compensable share reads 0.15 flat where the source reads 0.33-0.47.

### The grid (`nc_analysis::reference_error`)

> Historical (before the one-path bundle, 81c79b7a3, 2026-12-03): names removed options.

`E = SAD(reconstruction, its own source)` per 8x8 block as four 4x4 quarter SADs, over the
rows pre-analysis reads, measured strip by strip in the row filter pass
(`nc_encoder::reference_error::ErrorPass`) and carried with the reconstruction into its slots.
`PreAnalysis::corrected_sad` / `reference_sad`, `Analyzer::reference_error(slot)`,
`Encoder::reference_error(slot)`; end-to-end test `crates/nc-cli/tests/reference_error.rs`
(six codecs; flat, re-coded, two layers, held repeats).

- **Real cost** (instructions, identical streams, a16f6825a against 4b094f6ab, recon on,
  chad 720p / meva 360p): AV1 fast +0.73 % / +0.73 % (494k / 169k per frame), AV1 medium
  +0.54 % / +0.36 %, H.264 veryfast +0.62 % / +1.09 %. **Main pays this at AV1 fast and medium
  today for a grid nothing reads**: either a reader lands or the measurement should be
  switched off until one does.
- The first landing measured nothing in real encodes (the encoder asked an analyzer that is
  moved out of it while a frame is coded); only the end-to-end test catches that.

### The reader switch (`work/recon-land`, not landed)

> Historical (before the one-path bundle, 81c79b7a3, 2026-12-03): names removed options.

`reference_error::without_error(sad, error) = sqrt(sad^2 - error^2)`; `PreAnalysis::blocks`
(`sad_prev`, the static flag) hold the corrected change with `reference_sad` keeping the SAD
as measured; `scene_blocks` reads a best match less the largest E it covers; the H.264
lead's gates (recon-h264 f4398c61e, adapted); both steps and `ReconSettings` deleted.

- Quadrature, not `SAD - E` (the triangle-inequality floor): luma PSNR, AV1 fast, source
  analysis / floor / quadrature: ducks 720p 1200 kbps 23.70 / 23.51 / 23.69 dB, meva 360p
  500 kbps 37.23 / 37.20 / 37.31, chad 27.83 / 27.84 / 27.89.
- Fast loop against main 95b977dba: AV1 medium dJ -0.11 %, dInstr +0.76 %, score -0.01
  [-0.69, +0.62]; fast dJ -0.21 %, dInstr +1.84 %, score +0.07 [-0.64, +0.86]. Recon on
  against off, with a since-removed compensable correction: AV1 slow dJ -0.57 %, dInstr
  +5.0 %, score -0.16; faster dJ +0.66 %, dInstr +5.6 %, score +3.06.
- **Adoption screen** (`nceval.quick --local --unify`, 16 clips, timed): AV1 medium **DOES
  NOT IMPROVE**: dJ -0.08 %, dCPU +3.91 %, score +0.47 [-0.09, +1.06]. The fast arm was
  stopped unfinished. static_recovery 13 passed; preset_identity 369/387, only AV1 medium and
  fast changing.
- **Why it costs CPU.** On a still block `S^2 = E^2 + n^2 + 2<e, n>` (e the reference's
  error, n the source's own change). The cross term does not vanish over 16 or 64 samples;
  once E is several times n, `sqrt(S^2 - E^2)` is dominated by it: about half the still
  blocks read 0 and the rest read well above the noise-relative static limit, so they are
  searched and split. The step-relative floor used to hide them. Measured: aboda 640x480 AV1
  fast, instructions against main with the steps +11.4 % at 300 kbps and +2.6 % at 800 kbps,
  with the source's static share unchanged (0.83) and luma PSNR level or better. (The block
  count behind this reading was not taken.) The static flag's chroma test, which still reads
  chroma against the reconstruction, is a smaller part (chad AV1 fast 11.27 G -> 10.78 G
  instructions with it ignored; source analysis 8.95 G).
- **Never take E out of a searched minimum** to form a ratio with the zero vector's: the best
  match is the least of many SADs that hold the error, so it is biased below E. A compensable
  share built that way read 0.73-0.85 on chad (source 0.33-0.42), mean qindex 189 against
  197, +26 % instructions, and was removed.
- Sound on their own, if wanted before the redesign: `without_error` with `scene_blocks` at
  the matched position (fixes the propagation mechanism above), and the lead's gates.

### Plan (owner's design; recon-hevc is building the first piece)

The static flag, static share, rate hint and the other zero-vector readers read the
**half-level source change**: each slot already keeps the half and quarter level of its
reference's *input* (the coded frame's own pyramid is swapped into the slot), so
SAD(half-level input, half-level slot) is the source's own change for every block, every
frame, at any reference distance, with no coding error in it. Test first, per temporal
structure (flat, L1T2, L1T3, adaptive switches, disposable frames, second reference, held
frames, keys, intra refresh, resize, spatial layers), six codecs, failing on an off-by-one
slot mapping; a slot whose levels were built from the reconstruction (a frame that skipped
its pyramid) must be flagged, never read as source. Then delete the two steps. The grid then
serves only a moving block's matched SAD, or goes (which removes its cost).

The grid's one live reader on main is `PreAnalysis::scene_change_sum` (rate control's
temporal hint) for frames whose reference is not the previous frame
(`encoder/rate_plan.rs:121`); remove the grid together with that reader's move to the
half-level change, not before (removing it alone changes AV1 fast and medium streams).

### Per codec: what is still wrong on main, and the clips that show it

All with recon on and the steps (0.15 / 0.10); fast loop, dJ per clip against recon off:

| codec, rung | result | clips | readers |
|---|---|---|---|
| AV1 slow | dJ +0.71 %, dInstr +0.99 %, score +0.79 | drone_rounda c004 +3.9 %, meva_school +3.9 %, chad_4_109 +2.7 %, c001 +2.1 %; chirla dInstr +13 % | layer propagation through `scene_blocks`' uniform allowance |
| AV1 faster (layered) | dJ +1.18 %, dInstr +1.38 %, score +1.77 | chad +5.2 %, c004 +3.8 %, meva +2.4 % (dInstr +13 %), c001 +2.3 % | propagation; the layer gate's static share and compensable share (not separated) |
| AV1 veryfast, slower | not re-measured today | | as faster / slow |
| AV1 medium (shipped on) | recon off is dJ +0.21 % worse overall | chad loses 2.1 % with recon on, c004 1.5 %, ducks 1.6 % | rate hint, compensable share |
| VVC medium | dJ +0.39 %, dInstr +3.0 %, score +0.94 | chad +5.7 %, c001 +1.2 %; meva dInstr +12.5 %, chirla +8.3 % | propagation (on), compensable share 0.15 flat, static flag (CPU) |
| AV2 medium | dJ +0.75 %, dInstr +0.64 %, score +0.83 | meva +6.3 % (dInstr +12 %), chad +3.8 %, c004 +1.9 % | propagation (on), static flag |
| VP9 medium | dJ +1.89 %, dInstr +3.6 %, score +2.49 | meva +10.2 % (dInstr +26 %), c004 +5.6 %, c001 +3.8 %, ducks +3.0 % | propagation is off here: not traced; start with the static flag and the hint on meva |

Readers still reading SADs that hold the reference's error on main: the static flag (with
its step floor) and its chroma test; `scene_blocks`' allowance (propagation, persistence,
AQ's motion terms); the rate hint and AQ activity (`sad_prev`); the compensable share; the
motion search's zero-vector gates, full-pel window exit and quadrant threshold; the temporal
noise of the rate log.

Tools used: `nceval.quick --fast-loop` / `--local`, the encoder's `--rate-log` and
`--sse-log`, `perf stat` instructions. Looks at single clips are looks, not verdicts.

## Against the reconstruction at H.264 (2026-12-02; branch `recon-h264`)

> Historical (before the one-path bundle, 81c79b7a3, 2026-12-03): names removed options.

Hand-over to the scene-grid work (`work/recon-hevc`): two commits on its aa2d73c4f, to be
merged with it. Not landed; static_recovery and the local screen not run.

**What was wrong** (main 425afc54c, `frame_cost.py run --labels`, fast loop of 12 DEV clips,
score = dJ + k dInstr; candidate `analysis.recon_reference=1` with the then static step 0.15
and error step 0.10): veryfast +2.10 % dJ / +0.05 % instructions, medium +0.57 / -2.82;
forced `layers.count=2 layers.adaptive=0` +5.26 / -0.25 and +4.43 / -2.11.

- A step-relative static floor cannot work on already-compressed sources. MEVA school
  (veryfast, 283 kbps): the source's own change is 0.33 SAD per pixel (90 % of blocks static);
  the zero-vector SAD against the reconstruction is 4.5-5.0. Static search path 92.8 % ->
  2.6 %, static-skip offers 75.9 % -> 10.0 %; T1 +61 % instructions with two layers.
- The same floor over-offered the static skip on moving content (bodycam offers 36.8 % ->
  57.8 %; videocall +8.4 % dJ for -9.5 % instructions).
- The frame static share collapsed on layered base frames (0.04-0.13 for 0.83-0.87), and rate
  control's temporal hint read 60-67k for 5-16k. Both are fixed by the scene grid's readers.
- H.264 medium's three zero-vector gates are 0: its static superblock path comes only from the
  blocks' static flags. Layer propagation is not an H.264 mechanism.
- Tried and dropped: taking the reference's measured error out of the SAD (linear or in
  quadrature). Where the error dominates it is not a usable estimate of a still block's change.

**The two commits** (nc-analysis, shared by every codec; nothing changes without a scene grid):

1. *Gates* (`motion/zero_sads.rs`): the static, one-position and skip-HME gates, and the gate
   network's zero SAD, judge `PreAnalysis::scene_sads` (the input against the reference's
   source at the half level) instead of the zero-vector SAD against the reconstruction. The
   SADs the search reports (`SbStats::zz_sad` included) stay the measured ones. Judged only
   where a gate or the network reads it (medium's gates are 0: no cost there).
2. *Thresholds* (`motion/scene_match.rs`): the full-pel window's early exit and the quadrant
   search's entry judge the match at the half level against the reference's source
   (`luma_sad_of_level`), for even vectors; an odd vector keeps the measured SAD (its input
   side would have to be made again from the luma at the matched phase; not built, since the
   scalar version cost +4.7 % instructions in the HEVC work).

**Fast loops on aa2d73c4f** (source analysis on main b0b956205 against recon on; instructions):

| rung | gates only: dJ / dInstr / score | with thresholds: dJ / dInstr / score |
|---|---|---|
| veryfast | -0.02 / +2.24 / +0.76 | -0.02 / +2.22 / +0.76 [-0.61, +2.29] |
| medium | +0.54 / +2.43 / +1.07 | +0.48 / +1.12 / +0.72 [+0.28, +1.20] |
| slower | -0.04 / +1.50 / -0.03 | -0.00 / +1.47 / +0.02 [-0.55, +0.56] |
| veryfast, forced two layers | not run | -1.04 / +3.04 / +0.02 [-1.22, +0.92] |
| medium, forced two layers | not run | +0.48 / +1.28 / +0.76 [-0.46, +1.90] |

Decision shares on MEVA veryfast with the gates (464505e95 base): static search path 94.4 %
(source analysis 91.2 %), offers 78.9 % (76.9 %).

**Open items**

- Veryfast is still +2.2 % instructions, on moving clips (ducks +9.4 %, lowlight +6.4 %,
  videocall +3.8 / +4.1 %). Ducks profile (20 frames): fixed per-frame analysis costs of about
  3 % of a T2 frame (`PrePass::run_to` +187k, `memcpy` +160k, `frame_noise` +135k,
  `FrameCosts::of` +103k, `StillTracker::update` +89k, `run_strip_rows` +84k) and static-skip
  offers 7.7 % -> 3.5 % (the flag's level scale reads low on moving content). None is in the
  gates.
- The temporal hint at longer reference distances reads about 11-13 % high on ducks (T1
  577-589k for 517-529k): the level scale again.
- MEVA medium with forced two layers: +4.8 % dJ at -2.1 % instructions, not looked at.
- Not run: static_recovery, `preset_identity` for the source-analysis presets (they should be
  identical: no scene grid, nothing judged), the local screen (veryfast, medium, slower), the
  Jetson counters.
- The tool for all of the above: `tools/dev/frame_cost.py run --labels` (decision shares per
  frame class), with both arms built the same way.

## Kept leaves (2026-12-04)

`CodecBackend::kept_leaf` (required, no default): what the codec coded for the leaf it just
encoded, from the state its coding left (no recomputation): the inter prediction
(`KeptInter`: from the primary reference alone as a translation, and the final vector after
any codec refinement, a finer component rounded away from zero), and whether luma and chroma
coded a residual. The engine derives a zero-vector copy once (`KeptLeaf::zero_copy`).
Per codec: H.264 from the macroblock record (`ref_idx`, the four 8x8 vectors, CBP); HEVC
from `record_cu` (the cell and its transform units); VVC from `push_leaf` (an affine CU is
not primary); AV1 from `code_block` (`LAST_FRAME` alone, not warped, not against a held
reference); VP9 from the coded vector after its 1/8 refinement (a held lower spatial layer
is not primary); AV2 from `record_inter` (skip mode is a compound pair, not primary).
Test: `crates/nc-cli/tests/kept_leaf.rs` (every backend, four cases).

Why: a default (`copied_reference` false) silently half-enabled the refined fast path's
neighbour evidence on HEVC, VP9, VVC and AV2 (frame_cost, 573b0c59e: neighbours refused
70-87 % of the static area of the static clips there against 1-2 % on H.264).

Not carried: the selected prediction's luma SSE. No codec keeps it from the kept coding
(mode decision measures it and discards it); carrying it would add work to the coding path.

Follow-up (open): the reuse term still reads `copied_reference` (H.264 and AV1 only). Moving
it onto `kept_leaf().zero_copy()` changes streams on VP9, VVC and AV2 (HEVC's copy report
was stream-neutral, rate-control.md "Copy reports"): to be measured; then delete
`copied_reference`.
