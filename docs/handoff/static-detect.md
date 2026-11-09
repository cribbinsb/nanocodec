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

## Lever screens (staged TRAIN J_real, 150 frames)

| lever | preset (k) | result |
|---|---|---|
| `decision.static_zero_vector` 1 (detector-gated) | AV1 Fast (0.6) | proxy-4: J +0.6 / +0.6, crowd +1.9 / +2.1 (pp22_027 +3.3), static +0.2: AMBIGUOUS, stopped. The crowd loss is not only selection: with ~0 CPU saving outside static clips it cannot pass at k 0.6. |
| L1T2 adaptive + `layers.adaptive_min_still` 0.5, before the structure fix | HEVC Fast (0.6) | WORSE (flat-in-L1T2 defect above) |
