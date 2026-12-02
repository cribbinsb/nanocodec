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

## Against the reconstruction at HEVC (parked 2026-12-02)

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

State on main: `analysis.recon_reference` is on at AV1 fast and medium only. Each reference's
coding error is measured per 8x8 block (a16f6825a, live in real encodes since 4b094f6ab) but
**no reader uses it yet**; the two step settings (`analysis.recon_static_step` 0.15,
`analysis.recon_error_step` 0.10, engine defaults since a303ef8e5) still do the work. The
reader switch that would replace them is built and measured on branch `work/recon-land`
(23a3dd463, two commits) and was **not landed**: it fails the adoption screen at AV1 medium.

### Diagnosis (all measured on main 4a8ed26ef unless said)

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
