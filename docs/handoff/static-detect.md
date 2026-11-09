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

## Still-block zero-residual skip (`av1.still_skip`, `hevc.still_skip`; default off)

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
