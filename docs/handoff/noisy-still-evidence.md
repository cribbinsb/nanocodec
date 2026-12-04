# Noisy-still layer veto: full-pel motion evidence (work/compensable-fix, 2026-12-04)

Fix for the H.264 regression since 81c79b7a3 (neda_manor, earth_to_space and rva_jaani
coded without temporal layers). External review:
`~/nanocodec-data/work/astra-review-compensable-fix-20261204.md` (findings 1-5).

## Update 2026-12-04 late: sampled evidence (rebased on main 591f4e75a)

On main 591f4e75a (rebased; streams of the head and of main identical to the
2dab6241e-based builds on the nine clips x 3 presets x 2 rates, 54/54 each, so the tables
below stand): cost vs main 591f4e75a, H.264 veryfast crowd_mot17_09 +0.01 %,
static_chirla_s000c3_noise_high +0.07 % (streams identical); HEVC and AV1 medium on both
clips streams identical, -0.03 to -0.08 % (layout); preset_identity.py 387/387 identical;
clippy clean; tests pass (nc-analysis + nc-encoder all, nc-cli `static_recovery::` +
`scene_change::` 24, nc-checkasm 19).


Second review: `~/nanocodec-data/work/astra-review-compensable-fix-2-20261204.md`
(verdict: keep the narrower change and the residual's removal; findings 1, 3, 4 applied
here; finding 2, rva_jaani, is a separate task).

- **Sampling (finding 4).** At most one sample per `STILL_SAMPLE_PERIOD` (4) frames: the
  first distance-1 frame after that (flat and layered alike, one per L1T3 mini-GOP);
  unsampled frames carry no observation and leave the trend alone. Space: complete
  superblocks of a 1-in-4 lattice shifted two columns row to row, phase rotated by the
  observation count (four observations cover every superblock once); both shares divide by
  every sampled visible 8x8 block (bypassed and abstaining included); pictures under 16
  superblocks, and grids on which some phase would select no superblock (one superblock
  column: the row shift reaches only phases 0 and 2), are sampled whole (review 3, item 3).
  A sample that labels no visible block is no observation (`StillEvidence::of` returns
  `None`: the trend stays), unlike a labelled frame without stationary support
  (Unavailable: the trend is cleared). Spatial upper layers never collect.
- **Weight.** Each sample takes the usual `TREND_WEIGHT` 0.1 (a time scale of about 40
  frames, not a fixed onset: the average is seeded by the first supported observation, so
  a veto can set from the first sample; one sample lifts it when its moving share reaches
  0.1). Dense vs sampled
  layer decisions (top-layer spans per clip, 9 clips x 3 presets x 2 rates): identical
  except rva_jaani, whose veto comes 4-12 frames later (54 top-layer frames against
  45-54). Compounding the weight (1 - 0.9^4 = 0.34, same time constant in frames) set
  jaani's veto ~24 frames earlier and broke neda_manor's layering for 6 frames at medium
  and slower, so it was not kept. Lattice phases are covered by the rotation, not run as
  separate fixed phases.
- **Cuts (finding 3).** A scene-cut key forgets the evidence and drops the cut frame's own
  observation (single layer and spatial base). In a spatial stream every active layer's
  structure forgets it (each received the base observation and, at enhancement interval
  one, chooses its own patterns; review 3, item 1:
  `a_scene_cut_forgets_the_noisy_still_evidence_of_every_layer`). A periodic key keeps it. Through the frame
  scheduler: `the_noisy_still_veto_holds_on_grain_and_lifts_on_a_pan` (H.264, 320x192,
  fresh grain each frame then a pan, every other gate off): measured still on sparse
  samples with unsampled frames between, flat from frame 12, layered within 12 frames of
  the pan.
- **Synthetic grain (finding 1).** Grain keyed by frame (independent) and translated grain
  kept separately, on `smooth()` and `detailed()`, every lattice phase. Detailed: support
  0.78-0.99, moving 0 for both grains (asserted). Smooth +-30..45: moving 0.021-0.045 for
  BOTH grains (support 0.15-0.25): independent noise also reads as motion there, so it is
  not an artefact of the translation. Non-zero winners there are +-1 sample in every
  direction ((0,-1), (-1,1), (1,-1), (1,0)... roughly equal counts), so neighbours agree
  within `COHERENT_TOLERANCE` 1 by chance. (The log is of all non-zero winners, not only
  the corroborated ones.) The 1 % cut was not raised.
- **Sampled shares on the real clips** (temporary eprintln build, not committed; moving
  share on samples with support >= 0.1):

```
veryfast neda      800 samples 150 unsupported 123 | support p10 0.045 med 0.059 | moving p10 0.0095 med 0.1926 p90 0.5731 max 0.6081
veryfast neda     1200 samples 150 unsupported 135 | support p10 0.026 med 0.039 | moving p10 0.0069 med 0.0432 p90 0.2560 max 0.4734
veryfast earth     800 samples 150 unsupported   2 | support p10 0.164 med 0.319 | moving p10 0.0542 med 0.1048 p90 0.2924 max 0.4894
veryfast earth    1200 samples 150 unsupported   8 | support p10 0.153 med 0.335 | moving p10 0.0636 med 0.1089 p90 0.2215 max 0.4917
veryfast jaani     800 samples  37 unsupported   1 | support p10 0.204 med 0.316 | moving p10 0.0000 med 0.0026 p90 0.0742 max 0.2422
veryfast jaani    1200 samples  37 unsupported   1 | support p10 0.215 med 0.322 | moving p10 0.0000 med 0.0021 p90 0.1086 max 0.3750
veryfast homes     400 samples  75 unsupported   0 | support p10 0.489 med 0.529 | moving p10 0.0000 med 0.0000 p90 0.0006 max 0.0017
veryfast homes     800 samples  75 unsupported   0 | support p10 0.520 med 0.547 | moving p10 0.0000 med 0.0000 p90 0.0006 max 0.0031
veryfast jaad      800 samples  38 unsupported  30 | support p10 0.026 med 0.074 | moving p10 0.1225 med 0.1333 p90 0.1886 max 0.1886
veryfast jaad     1200 samples  38 unsupported  37 | support p10 0.023 med 0.060 | moving p10 0.1517 med 0.1517 p90 0.1517 max 0.1517
veryfast hosp      283 samples  75 unsupported  75 | support p10 0.000 med 0.000 | moving p10 nan med nan p90 nan max nan
veryfast hosp      450 samples  75 unsupported  75 | support p10 0.000 med 0.000 | moving p10 nan med nan p90 nan max nan
veryfast otw       400 samples  38 unsupported  38 | support p10 0.007 med 0.013 | moving p10 nan med nan p90 nan max nan
veryfast otw       800 samples  38 unsupported  38 | support p10 0.008 med 0.014 | moving p10 nan med nan p90 nan max nan
veryfast crowd     800 samples  75 unsupported  46 | support p10 0.061 med 0.089 | moving p10 0.0194 med 0.0558 p90 0.1186 max 0.1347
veryfast crowd    1200 samples  75 unsupported  45 | support p10 0.064 med 0.095 | moving p10 0.0275 med 0.0589 p90 0.1389 max 0.1628
veryfast otw399    400 samples  38 unsupported   5 | support p10 0.095 med 0.393 | moving p10 0.0000 med 0.0006 p90 0.0061 max 0.0083
veryfast otw399    800 samples  38 unsupported   2 | support p10 0.105 med 0.414 | moving p10 0.0000 med 0.0006 p90 0.0050 max 0.0097
slower   neda      800 samples 150 unsupported 134 | support p10 0.034 med 0.045 | moving p10 0.0016 med 0.0188 p90 0.3990 max 0.5281
slower   neda     1200 samples 150 unsupported 135 | support p10 0.022 med 0.030 | moving p10 0.0036 med 0.0147 p90 0.2955 max 0.4844
slower   earth     800 samples 150 unsupported  13 | support p10 0.149 med 0.384 | moving p10 0.0403 med 0.0755 p90 0.1820 max 0.4068
slower   earth    1200 samples 150 unsupported  14 | support p10 0.125 med 0.403 | moving p10 0.0482 med 0.0869 p90 0.1737 max 0.4214
slower   jaani     800 samples  37 unsupported   0 | support p10 0.357 med 0.538 | moving p10 0.0000 med 0.0023 p90 0.0708 max 0.1239
slower   jaani    1200 samples  37 unsupported   0 | support p10 0.400 med 0.574 | moving p10 0.0000 med 0.0016 p90 0.0710 max 0.2096
slower   homes     400 samples  75 unsupported   0 | support p10 0.527 med 0.575 | moving p10 0.0000 med 0.0003 p90 0.0011 max 0.0022
slower   homes     800 samples  75 unsupported   0 | support p10 0.564 med 0.594 | moving p10 0.0000 med 0.0003 p90 0.0014 max 0.0022
slower   jaad      800 samples  38 unsupported  38 | support p10 0.023 med 0.056 | moving p10 nan med nan p90 nan max nan
slower   jaad     1200 samples  38 unsupported  38 | support p10 0.020 med 0.044 | moving p10 nan med nan p90 nan max nan
slower   hosp      283 samples  75 unsupported  75 | support p10 0.000 med 0.000 | moving p10 nan med nan p90 nan max nan
slower   hosp      450 samples  75 unsupported  75 | support p10 0.000 med 0.000 | moving p10 nan med nan p90 nan max nan
slower   otw       400 samples  38 unsupported   1 | support p10 0.131 med 0.205 | moving p10 0.0000 med 0.0000 p90 0.0008 max 0.0033
slower   otw       800 samples  38 unsupported   1 | support p10 0.144 med 0.212 | moving p10 0.0000 med 0.0000 p90 0.0008 max 0.0028
slower   crowd     800 samples  75 unsupported   0 | support p10 0.147 med 0.195 | moving p10 0.0278 med 0.0403 p90 0.0797 max 0.1006
slower   crowd    1200 samples  75 unsupported   0 | support p10 0.154 med 0.193 | moving p10 0.0261 med 0.0464 p90 0.0961 max 0.1325
slower   otw399    400 samples  38 unsupported   1 | support p10 0.549 med 0.691 | moving p10 0.0003 med 0.0011 p90 0.0039 max 0.0094
slower   otw399    800 samples  38 unsupported   0 | support p10 0.581 med 0.730 | moving p10 0.0000 med 0.0011 p90 0.0050 max 0.0122
```

  Stills: homes390 moving max 0.003 (median 0.0000-0.0003), otw399 median 0.0006-0.0011,
  max 0.012 (one sample), otw283 slower max 0.003; hospital and otw283 at veryfast are
  never supported (Unavailable: no veto; they stay flat through the other gates, identical
  to main). Moving: crowd median 0.040-0.059 (p10 0.019-0.028), earth 0.075-0.11, jaad
  0.13-0.15; neda is mostly unsupported (support median 0.03-0.06: the gate is unavailable
  and it layers). rva_jaani median 0.002: the evidence reads it as still. Margins of the
  0.01 cut: stills' medians at least 9x below it; crowd (the least moving clip the cut
  passes; rva_jaani's median, about 0.002, is below it) median 4x above, p10 2x above. A
  cut of 0.03-0.05 would sit inside crowd's samples (p10 0.019-0.028, median 0.040) and
  raising it would classify rva_jaani no better: the cut stays 0.01.
  Support 0.1: stills read 0.39-0.73 where searched; homes390 at least 0.49.
- **Cost** (callgrind, gate builds, frame_cost.py, 30 frames, vs main 2dab6241e): H.264
  veryfast crowd_mot17_09 +0.09 %, static_chirla_s000c3_noise_high +0.14 % (streams
  identical). Steps: dense +1.57 / +3.19 %; frame + lattice sampling +0.20 / +0.27 %;
  integer classify, row slices, inlined `GridBest::sad` +0.18 / +0.23 %; one-pass loop
  with a bit mask for the coherence test +0.09 / +0.14 %. HEVC medium and AV1 medium,
  both clips: streams identical, -0.02 to -0.03 % (layout). Not done: reusing the search's
  own zero-vector SAD (the zero grid costs about 5 k instructions per sampled frame on
  chirla).
- **Checks on the sampled head:** clippy -D warnings (nc-analysis, nc-encoder, nc-h264,
  nc-cli, nc-dsp, all targets) clean; tests nc-analysis + nc-encoder all pass, nc-cli
  `static_recovery::` + `scene_change::` 24 passed, nc-checkasm 19 passed;
  preset_identity.py vs main 2dab6241e 387/387 identical; the final build's streams equal
  the measured build's on the nine clips x 3 presets x 2 rates (54/54).
- **Parameter surface (reviews 3 and 4).** `layers.adaptive_max_noise_residual` and
  `layers.adaptive_noise_compensable` (both in v0.12.0) stay as deprecated compatibility
  inputs (`params::RETIRED_NOISE_GATE`; the `LayerParams` fields are doc-marked
  deprecated). v0.12.0's off spellings (residual 64, the range's top; compensable 0: that
  release's gate required the compensable average below it) switch today's gate off, as
  `layers.adaptive_noise_max_motion=0`. The former defaults (residual 1.8, v0.12.0's
  H.264 preset, and 1.3; compensable 0.2 and 0.03) are accepted without effect. Any other
  value is refused when the encoder is configured (`params::retired_refusal`, reported as
  the existing `ConfigError::Unsupported` with a message naming
  `layers.adaptive_noise_max_motion`; the exported `ParamError` keeps v0.12.0's three
  variants). Refusing an explicit tuned value of these two expert limits is an accepted
  break (coordinator's decision, 2026-12-04): their units no longer exist, and an old
  value is never reinterpreted (`CHANGELOG.md`, Unreleased). Tests: `params`
  `retired_noise_gate_limits_load_only_off_or_as_former_defaults`, `structure`
  `retired_noise_gate_limits_switch_the_gate_off_or_leave_it`, nc-cli `scene_change`
  `the_retired_noise_gate_limits_load_as_off_or_former_defaults_only`.
- **Lattice eligibility (review 4).** A picture is sampled sparsely when it has at least 16
  superblocks and at least two superblock columns (with spacing four and a row shift of
  two, two columns of two rows reach every phase, and a single row of 16 has at least four
  columns); `evidence.rs` checks it per superblock as one comparison, and
  `a_sparse_lattice_selects_superblocks_in_every_phase` checks every grid up to 20x20.
- **Curve check (benchmark history curves, 2026-12-04; builds 3497c940d and main
  22ee0a170, not the reviewed heads).** 30 history clips, H.264, 12 families, 252
  clip-family decisions per arm against the 2026-12-02 curves, guard 4 %. Classifier
  3497c940d: 206 within and 46 over the guard, verdict FAIL in all 12 families; over the
  198 decisions with a numeric J the unweighted mean extra rate is -0.231 % (the -0.39 %
  quoted earlier counted one-sided bounds at the bound). Main 22ee0a170: 205 numeric
  values, mean +5.788 % (+5.34 % with bounds at the bound). The decisions over the guard
  span nine distinct clips, among them rva_jaani, yellowstone, hustadvika,
  epic_kitchens_p11_107, vcd2_fac675 and lightning_safety; a clip's improved mean does not
  mean every family of it is within the guard. These clips are held for regression
  detection (docs/PROCEDURES.md), so the check is evidence of a recovered regression, not
  an adoption screen. (`layers.adaptive_max_static` 0.75, fitted on largely the same
  clips, is split off to `work/static-075` and awaits the sized screen.)

### Acceptance table, sampled head (vs 12-02 bc39d6fb and vs main 2dab6241e)

| preset | clip | kbps | dYUV vs 12-02 | dYUV vs main | dbytes vs 12-02 | dbytes vs main | top layers 12-02 / main / head |
|---|---|---|---|---|---|---|---|
| veryfast | neda | 800 | +0.071 | +1.437 | +0.80% | +0.14% | 425 / 3 / 445 |
| veryfast | neda | 1200 | +0.064 | +1.474 | +0.56% | +0.28% | 425 / 3 / 445 |
| veryfast | earth | 800 | +0.158 | +1.121 | -0.13% | +1.09% | 445 / 0 / 445 |
| veryfast | earth | 1200 | +0.187 | +0.930 | +0.01% | +0.77% | 445 / 0 / 445 |
| veryfast | jaani | 800 | -0.215 | +0.191 | -4.64% | -0.36% | 102 / 27 / 54 |
| veryfast | jaani | 1200 | -0.215 | +0.243 | -4.65% | +0.50% | 102 / 27 / 54 |
| veryfast | homes | 400 | +0.061 | +0.000 | -0.50% | +0.00% | 0 / 0 / 0 |
| veryfast | homes | 800 | +0.173 | +0.000 | -0.54% | +0.00% | 0 / 0 / 0 |
| veryfast | jaad | 800 | -0.032 | +0.000 | +0.24% | +0.00% | 109 / 109 / 109 |
| veryfast | jaad | 1200 | -0.013 | +0.000 | +0.55% | +0.00% | 109 / 109 / 109 |
| veryfast | hosp | 283 | +0.277 | +0.000 | -3.68% | +0.00% | 0 / 0 / 0 |
| veryfast | hosp | 450 | +0.289 | +0.000 | +0.18% | +0.00% | 0 / 0 / 0 |
| veryfast | otw | 400 | +0.397 | +0.000 | -3.70% | +0.00% | 0 / 0 / 0 |
| veryfast | otw | 800 | +0.042 | +0.000 | -3.85% | +0.00% | 0 / 0 / 0 |
| veryfast | crowd | 800 | +0.172 | +0.000 | +0.34% | +0.00% | 36 / 39 / 39 |
| veryfast | crowd | 1200 | +0.215 | +0.000 | +0.06% | +0.00% | 36 / 39 / 39 |
| veryfast | otw399 | 400 | +0.196 | +0.373 | +0.84% | +2.96% | 88 / 75 / 3 |
| veryfast | otw399 | 800 | +0.067 | +0.085 | -5.34% | -5.63% | 88 / 75 / 3 |
| medium | neda | 800 | +0.024 | +1.681 | +0.68% | +0.68% | 432 / 3 / 445 |
| medium | neda | 1200 | +0.017 | +1.836 | +0.42% | +0.85% | 432 / 3 / 445 |
| medium | earth | 800 | +0.030 | +1.253 | +0.01% | +0.89% | 445 / 0 / 445 |
| medium | earth | 1200 | -0.016 | +1.402 | -0.03% | +0.80% | 445 / 0 / 445 |
| medium | jaani | 800 | -0.481 | +0.282 | -7.38% | +0.77% | 104 / 27 / 54 |
| medium | jaani | 1200 | -0.551 | +0.289 | -7.31% | +0.21% | 104 / 27 / 54 |
| medium | homes | 400 | +0.018 | +0.000 | +0.05% | +0.00% | 0 / 0 / 0 |
| medium | homes | 800 | +0.022 | +0.000 | +0.04% | +0.00% | 0 / 0 / 0 |
| medium | jaad | 800 | +0.014 | +0.000 | +0.39% | +0.00% | 109 / 109 / 109 |
| medium | jaad | 1200 | -0.009 | +0.000 | +0.21% | +0.00% | 109 / 109 / 109 |
| medium | hosp | 283 | +0.303 | +0.000 | +3.27% | +0.00% | 0 / 0 / 0 |
| medium | hosp | 450 | -0.004 | +0.000 | -3.35% | +0.00% | 0 / 0 / 0 |
| medium | otw | 400 | -0.074 | +0.000 | +3.02% | +0.00% | 0 / 0 / 0 |
| medium | otw | 800 | +0.076 | +0.000 | +4.78% | +0.00% | 0 / 0 / 0 |
| medium | crowd | 800 | +0.069 | +0.000 | +0.05% | +0.00% | 63 / 48 / 48 |
| medium | crowd | 1200 | +0.068 | +0.000 | -0.35% | +0.00% | 63 / 30 / 30 |
| medium | otw399 | 400 | -0.055 | +0.308 | -2.64% | +2.39% | 95 / 75 / 0 |
| medium | otw399 | 800 | -0.311 | -0.095 | -1.82% | -1.50% | 95 / 75 / 0 |
| slower | neda | 800 | +0.078 | +1.962 | +0.95% | +0.34% | 432 / 3 / 445 |
| slower | neda | 1200 | +0.056 | +2.136 | +0.42% | +0.27% | 432 / 3 / 445 |
| slower | earth | 800 | +0.014 | +1.566 | -0.04% | +0.89% | 445 / 0 / 445 |
| slower | earth | 1200 | +0.026 | +1.766 | -0.09% | +0.82% | 445 / 0 / 445 |
| slower | jaani | 800 | -0.444 | +0.308 | -7.67% | +1.08% | 104 / 27 / 54 |
| slower | jaani | 1200 | -0.556 | +0.309 | -7.59% | +0.95% | 104 / 27 / 54 |
| slower | homes | 400 | +0.036 | +0.000 | +0.13% | +0.00% | 0 / 0 / 0 |
| slower | homes | 800 | +0.007 | +0.000 | -0.02% | +0.00% | 0 / 0 / 0 |
| slower | jaad | 800 | +0.001 | +0.000 | +0.17% | +0.00% | 109 / 109 / 109 |
| slower | jaad | 1200 | +0.010 | +0.000 | +0.36% | +0.00% | 109 / 109 / 109 |
| slower | hosp | 283 | +0.004 | +0.000 | +3.67% | +0.00% | 0 / 0 / 0 |
| slower | hosp | 450 | -0.099 | +0.000 | +1.27% | +0.00% | 0 / 0 / 0 |
| slower | otw | 400 | +0.283 | +0.000 | +6.94% | +0.00% | 0 / 0 / 0 |
| slower | otw | 800 | -0.023 | +0.000 | +1.71% | +0.00% | 0 / 0 / 0 |
| slower | crowd | 800 | +0.091 | +0.000 | -0.02% | +0.00% | 63 / 45 / 45 |
| slower | crowd | 1200 | +0.100 | +0.000 | +0.12% | +0.00% | 63 / 36 / 36 |
| slower | otw399 | 400 | -0.119 | -0.057 | +0.31% | -1.10% | 95 / 75 / 0 |
| slower | otw399 | 800 | -0.542 | -0.177 | -5.20% | -7.14% | 95 / 75 / 0 |

## Update 2026-12-04 evening (rebased on main e136715a2)

- **Residual removed (coordinator's decision).** The veto is decided by the coherently
  moving share on frames with broad stationary support alone
  (`StillObservation::Measured { motion }`, `layers.adaptive_noise_max_motion` 0.01; 0
  switches the gate off). `layers.adaptive_max_noise_residual`, the stationary SAD sum in
  `SbEvidence` and `StillEvidence::residual` are gone (also from
  `eval/nceval/refit_targets.py`). Streams identical to eb66b207b on the nine clips below,
  H.264 veryfast/medium/slower: 54/54 sha256 (gate builds, before the rebase).
- **Which gate keeps homes390 flat:** the noisy-still veto alone. H.264 veryfast, medium and
  slower, 400 and 800 kbps: every other adaptive gate off and this one on: flat; this one
  off: 221 of 300 frames on the top layer. So homes390 is a measured (searched) still, not
  the bypassed Unavailable path.
- **Synthetic tests:** `a_searched_noisy_still_is_measured_still` (detailed scene, +-30
  grain: support 0.99, motion 0) and `a_bypassed_noisy_still_is_unavailable_never_motion`
  (smooth scene, +-6 grain: every superblock bypassed, support 0, Unavailable: the gate does
  not veto and the other gates decide). Probe seen while making them, not acted on:
  `smooth()` with +-30..45 grain reads a moving share of 0.03 (support 0.17-0.23), above
  the 0.01 cut, so that synthetic noisy still would NOT be vetoed.
- **Cost (callgrind, gate build, frame_cost.py, 30 frames, vs main e136715a2):** H.264
  veryfast crowd_mot17_09 whole encode +1.57 % Ir (T0 +0.89 %, T1 +0.02 %, T2 +4.22 %;
  streams identical); H.264 veryfast static_chirla_s000c3_noise_high +3.19 %. The cost is
  the per-block classification (`SbEvidence::of` 0.25-0.87 M Ir per frame, `coherent`
  0.04-0.11 M, the same-row zero grid 0.05-0.18 M). The two cuts suggested (zero grid only
  for superblocks with a non-zero winner; nothing on frames whose distance is not 1) are
  already how it works (T1, distance 2: +0.02 %). Reaching ~0.1 % needs a design change
  (sparse superblocks or sampled frames), which changes the measurement and must be
  re-measured: NOT done. HEVC medium and AV1 medium: streams identical, Ir within
  +-0.05 % (memcpy/layout; the evidence code costs ~25 Ir per frame: the flag only).
- **preset_identity.py vs main e136715a2:** 387/387 streams identical (every codec and
  preset, its 45-frame crowd/static/pan clips): no preset's streams change there; the H.264
  changes show only on the clips in the table (neda, earth, jaani, otw399).
- **NOT fixed:** rva_jaani (-0.2..-0.6 dB vs 12-02, finding 3); otw399 goes flat
  (-0.06..-0.18 dB vs main at slower, -0.10 at medium 800; +0.09..+0.37 at veryfast and
  medium 400); the H.264 cost above.

### Acceptance table (head vs 12-02 bc39d6fb and vs main e136715a2; p2.py conditions)

| preset | clip | kbps | dYUV vs 12-02 | dYUV vs main | dbytes vs 12-02 | dbytes vs main | top layers 12-02 / main / head |
|---|---|---|---|---|---|---|---|
| veryfast | neda | 800 | +0.071 | +1.437 | +0.80% | +0.14% | 425 / 3 / 445 |
| veryfast | neda | 1200 | +0.064 | +1.474 | +0.56% | +0.28% | 425 / 3 / 445 |
| veryfast | earth | 800 | +0.158 | +1.121 | -0.13% | +1.09% | 445 / 0 / 445 |
| veryfast | earth | 1200 | +0.187 | +0.930 | +0.01% | +0.77% | 445 / 0 / 445 |
| veryfast | jaani | 800 | -0.234 | +0.172 | -5.02% | -0.76% | 102 / 27 / 51 |
| veryfast | jaani | 1200 | -0.215 | +0.243 | -4.65% | +0.50% | 102 / 27 / 54 |
| veryfast | homes | 400 | +0.061 | +0.000 | -0.50% | +0.00% | 0 / 0 / 0 |
| veryfast | homes | 800 | +0.173 | +0.000 | -0.54% | +0.00% | 0 / 0 / 0 |
| veryfast | jaad | 800 | -0.032 | +0.000 | +0.24% | +0.00% | 109 / 109 / 109 |
| veryfast | jaad | 1200 | -0.013 | +0.000 | +0.55% | +0.00% | 109 / 109 / 109 |
| veryfast | hosp | 283 | +0.277 | +0.000 | -3.68% | +0.00% | 0 / 0 / 0 |
| veryfast | hosp | 450 | +0.289 | +0.000 | +0.18% | +0.00% | 0 / 0 / 0 |
| veryfast | otw | 400 | +0.397 | +0.000 | -3.70% | +0.00% | 0 / 0 / 0 |
| veryfast | otw | 800 | +0.042 | +0.000 | -3.85% | +0.00% | 0 / 0 / 0 |
| veryfast | crowd | 800 | +0.172 | +0.000 | +0.34% | +0.00% | 36 / 39 / 39 |
| veryfast | crowd | 1200 | +0.215 | +0.000 | +0.06% | +0.00% | 36 / 39 / 39 |
| veryfast | otw399 | 400 | +0.196 | +0.373 | +0.84% | +2.96% | 88 / 75 / 3 |
| veryfast | otw399 | 800 | +0.067 | +0.085 | -5.34% | -5.63% | 88 / 75 / 3 |
| medium | neda | 800 | +0.024 | +1.681 | +0.68% | +0.68% | 432 / 3 / 445 |
| medium | neda | 1200 | +0.017 | +1.836 | +0.42% | +0.85% | 432 / 3 / 445 |
| medium | earth | 800 | +0.030 | +1.253 | +0.01% | +0.89% | 445 / 0 / 445 |
| medium | earth | 1200 | -0.016 | +1.402 | -0.03% | +0.80% | 445 / 0 / 445 |
| medium | jaani | 800 | -0.554 | +0.209 | -8.91% | -0.89% | 104 / 27 / 48 |
| medium | jaani | 1200 | -0.616 | +0.224 | -7.98% | -0.52% | 104 / 27 / 51 |
| medium | homes | 400 | +0.018 | +0.000 | +0.05% | +0.00% | 0 / 0 / 0 |
| medium | homes | 800 | +0.022 | +0.000 | +0.04% | +0.00% | 0 / 0 / 0 |
| medium | jaad | 800 | +0.014 | +0.000 | +0.39% | +0.00% | 109 / 109 / 109 |
| medium | jaad | 1200 | -0.009 | +0.000 | +0.21% | +0.00% | 109 / 109 / 109 |
| medium | hosp | 283 | +0.303 | +0.000 | +3.27% | +0.00% | 0 / 0 / 0 |
| medium | hosp | 450 | -0.004 | +0.000 | -3.35% | +0.00% | 0 / 0 / 0 |
| medium | otw | 400 | -0.074 | +0.000 | +3.02% | +0.00% | 0 / 0 / 0 |
| medium | otw | 800 | +0.076 | +0.000 | +4.78% | +0.00% | 0 / 0 / 0 |
| medium | crowd | 800 | +0.069 | +0.000 | +0.05% | +0.00% | 63 / 48 / 48 |
| medium | crowd | 1200 | +0.068 | +0.000 | -0.35% | +0.00% | 63 / 30 / 30 |
| medium | otw399 | 400 | -0.055 | +0.308 | -2.64% | +2.39% | 95 / 75 / 0 |
| medium | otw399 | 800 | -0.311 | -0.095 | -1.82% | -1.50% | 95 / 75 / 0 |
| slower | neda | 800 | +0.078 | +1.962 | +0.95% | +0.34% | 432 / 3 / 445 |
| slower | neda | 1200 | +0.056 | +2.136 | +0.42% | +0.27% | 432 / 3 / 445 |
| slower | earth | 800 | +0.014 | +1.566 | -0.04% | +0.89% | 445 / 0 / 445 |
| slower | earth | 1200 | +0.026 | +1.766 | -0.09% | +0.82% | 445 / 0 / 445 |
| slower | jaani | 800 | -0.523 | +0.228 | -8.57% | +0.09% | 104 / 27 / 45 |
| slower | jaani | 1200 | -0.624 | +0.241 | -8.60% | -0.16% | 104 / 27 / 51 |
| slower | homes | 400 | +0.036 | +0.000 | +0.13% | +0.00% | 0 / 0 / 0 |
| slower | homes | 800 | +0.007 | +0.000 | -0.02% | +0.00% | 0 / 0 / 0 |
| slower | jaad | 800 | +0.001 | +0.000 | +0.17% | +0.00% | 109 / 109 / 109 |
| slower | jaad | 1200 | +0.010 | +0.000 | +0.36% | +0.00% | 109 / 109 / 109 |
| slower | hosp | 283 | +0.004 | +0.000 | +3.67% | +0.00% | 0 / 0 / 0 |
| slower | hosp | 450 | -0.099 | +0.000 | +1.27% | +0.00% | 0 / 0 / 0 |
| slower | otw | 400 | +0.283 | +0.000 | +6.94% | +0.00% | 0 / 0 / 0 |
| slower | otw | 800 | -0.023 | +0.000 | +1.71% | +0.00% | 0 / 0 / 0 |
| slower | crowd | 800 | +0.091 | +0.000 | -0.02% | +0.00% | 63 / 45 / 45 |
| slower | crowd | 1200 | +0.100 | +0.000 | +0.12% | +0.00% | 63 / 36 / 36 |
| slower | otw399 | 400 | -0.119 | -0.057 | +0.31% | -1.10% | 95 / 75 / 0 |
| slower | otw399 | 800 | -0.542 | -0.177 | -5.20% | -7.14% | 95 / 75 / 0 |

The tables below are the predecessor's (vs main 758a86492).

## State of the branch

- **Scope.** Compared with main (758a86492), only the noisy-still veto changes. The
  compensable share, the scene-cut cost (`scene.rs`), the cadence
  (`rate.cadence_max_compensable` 0.40) and `layers.adaptive_max_compensable` (0.40) are
  main's again. 4f4e82566 had changed them; they are put back here so that their effects
  are kept out of this change (review finding 5).
- **Finding 1, done.** `structure.rs` carries one joint observation
  (`StillObservation::{Unavailable, Measured{motion, residual}}`). An adjacent frame
  without stationary support clears the gate's history, so it does not veto until a
  measured frame arrives. Longer-distance frames carry no observation and leave the gate
  as it was. Unit tests cover these transitions, including the veto returning after a key.
- **Finding 2, partly done.** `nc-analysis/src/motion/evidence.rs` gives each textured
  8x8 block one of three outcomes: moving, stationary or ambiguous. Moving needs a
  same-row zero-vector SAD comparison (one extra grid position, only for superblocks
  with a non-zero winner), a gain of at least 20 % and two textured neighbours that
  agree. Stationary means the zero vector won or came within 8 %. The residual is the
  exact zero SAD against the reconstructed reference on the stationary support.
  **Still open: the residual limit in reconstruction units** (see below).
- **Finding 4, done.** The evidence is counted only when
  `SearchConfig::motion_evidence` is set. The encoder sets it per frame
  (`apply_search_role`) only when the structure's noisy-still gate is on and the
  reference distance is 1. Instruction counts have not been measured.
- **Finding 3 (rva_jaani), not started.**

## Measured (p2.py vs the 12-02 release bc39d6fb and main 758a8649, H.264)

| preset | clip | kbps | dYUV vs 12-02 | dYUV vs main | dbytes vs 12-02 | top layers 12-02 / main / branch |
|---|---|---|---|---|---|---|
| veryfast | crowd | 800 | +0.172 | +0.000 | +0.34% | 36 / 39 / 39 |
| veryfast | crowd | 1200 | +0.215 | +0.000 | +0.06% | 36 / 39 / 39 |
| veryfast | earth | 800 | +0.158 | +1.122 | -0.13% | 445 / 0 / 445 |
| veryfast | earth | 1200 | +0.187 | +0.930 | +0.01% | 445 / 0 / 445 |
| veryfast | homes | 400 | +0.061 | +0.000 | -0.50% | 0 / 0 / 0 |
| veryfast | homes | 800 | +0.173 | +0.000 | -0.54% | 0 / 0 / 0 |
| veryfast | hosp | 283 | +0.277 | +0.000 | -3.68% | 0 / 0 / 0 |
| veryfast | hosp | 450 | +0.289 | +0.000 | +0.18% | 0 / 0 / 0 |
| veryfast | jaad | 800 | -0.032 | +0.000 | +0.24% | 109 / 109 / 109 |
| veryfast | jaad | 1200 | -0.013 | +0.000 | +0.55% | 109 / 109 / 109 |
| veryfast | neda | 800 | +0.071 | +1.436 | +0.80% | 425 / 3 / 445 |
| veryfast | neda | 1200 | +0.064 | +1.474 | +0.56% | 425 / 3 / 445 |
| veryfast | otw | 400 | +0.397 | +0.000 | -3.70% | 0 / 0 / 0 |
| veryfast | otw | 800 | +0.042 | +0.000 | -3.85% | 0 / 0 / 0 |
| veryfast | otw399 | 400 | +0.196 | +0.373 | +0.84% | 88 / 75 / 3 |
| veryfast | otw399 | 800 | +0.067 | +0.085 | -5.34% | 88 / 75 / 3 |
| medium | crowd | 800 | +0.069 | +0.000 | +0.05% | 63 / 48 / 48 |
| medium | crowd | 1200 | +0.068 | +0.000 | -0.35% | 63 / 30 / 30 |
| medium | earth | 800 | +0.030 | +1.253 | +0.01% | 445 / 0 / 445 |
| medium | earth | 1200 | -0.016 | +1.402 | -0.03% | 445 / 0 / 445 |
| medium | homes | 400 | +0.018 | +0.000 | +0.05% | 0 / 0 / 0 |
| medium | homes | 800 | +0.022 | +0.000 | +0.04% | 0 / 0 / 0 |
| medium | hosp | 283 | +0.303 | +0.000 | +3.27% | 0 / 0 / 0 |
| medium | hosp | 450 | -0.004 | +0.000 | -3.35% | 0 / 0 / 0 |
| medium | jaad | 800 | +0.014 | +0.000 | +0.39% | 109 / 109 / 109 |
| medium | jaad | 1200 | -0.009 | +0.000 | +0.21% | 109 / 109 / 109 |
| medium | jaani | 800 | -0.554 | +0.209 | -8.91% | 104 / 27 / 48 |
| medium | jaani | 1200 | -0.616 | +0.224 | -7.98% | 104 / 27 / 51 |
| medium | neda | 800 | +0.024 | +1.681 | +0.68% | 432 / 3 / 445 |
| medium | neda | 1200 | +0.017 | +1.836 | +0.42% | 432 / 3 / 445 |
| medium | otw | 400 | -0.074 | +0.000 | +3.02% | 0 / 0 / 0 |
| medium | otw | 800 | +0.076 | +0.000 | +4.78% | 0 / 0 / 0 |
| medium | otw399 | 400 | -0.055 | +0.308 | -2.64% | 95 / 75 / 0 |
| medium | otw399 | 800 | -0.311 | -0.096 | -1.82% | 95 / 75 / 0 |
| slower | crowd | 800 | +0.091 | +0.000 | -0.02% | 63 / 45 / 45 |
| slower | crowd | 1200 | +0.100 | +0.000 | +0.12% | 63 / 36 / 36 |
| slower | earth | 800 | +0.014 | +1.565 | -0.04% | 445 / 0 / 445 |
| slower | earth | 1200 | +0.026 | +1.766 | -0.09% | 445 / 0 / 445 |
| slower | homes | 400 | +0.036 | +0.000 | +0.13% | 0 / 0 / 0 |
| slower | homes | 800 | +0.007 | +0.000 | -0.02% | 0 / 0 / 0 |
| slower | hosp | 283 | +0.004 | +0.000 | +3.67% | 0 / 0 / 0 |
| slower | hosp | 450 | -0.099 | +0.000 | +1.27% | 0 / 0 / 0 |
| slower | jaad | 800 | +0.001 | +0.000 | +0.17% | 109 / 109 / 109 |
| slower | jaad | 1200 | +0.010 | +0.000 | +0.36% | 109 / 109 / 109 |
| slower | jaani | 800 | -0.523 | +0.229 | -8.57% | 104 / 27 / 45 |
| slower | jaani | 1200 | -0.624 | +0.241 | -8.60% | 104 / 27 / 51 |
| slower | neda | 800 | +0.078 | +1.963 | +0.95% | 432 / 3 / 445 |
| slower | neda | 1200 | +0.056 | +2.136 | +0.42% | 432 / 3 / 445 |
| slower | otw | 400 | +0.283 | +0.000 | +6.94% | 0 / 0 / 0 |
| slower | otw | 800 | -0.023 | +0.000 | +1.71% | 0 / 0 / 0 |
| slower | otw399 | 400 | -0.119 | -0.058 | +0.31% | 95 / 75 / 0 |
| slower | otw399 | 800 | -0.542 | -0.177 | -5.20% | 95 / 75 / 0 |

In these runs the branch's PSNR and bytes equal main's exactly on homes390, otw283,
hospital, crowd_mot17_09 and jaad_0127. neda_manor and earth_to_space are back within
0.08 dB of 12-02 (veryfast +0.07 / +0.19 dB), with bytes within 1 %. Two clips are not
right:

- **rva_jaani** is better than main (+0.21 to +0.24 dB) but still -0.52 to -0.62 dB from
  12-02. On slower, both gates fire on it. With the veto off
  (`layers.adaptive_max_noise_residual=64`) it codes 54 top-layer frames (45-51 with it
  on). With `adaptive_max_static=1` it codes 75. Its coherent-motion share has a median
  of 0.002: the slow drone's sub-sample motion leaves the zero vector winning at full pel.
- **otw399** (a quieter noisy still that layers on main and on 12-02) now goes flat
  because of the veto. That is better than main at veryfast and at medium 400, and worse
  at medium 800 (-0.10 dB) and slower (-0.06 / -0.18 dB). The reason is the next section.

## The residual limit (open)

The residual on the stationary support is the luma SAD per sample against the
reconstruction. Distance-1 frames, p10/median/p90, slower:

| clip | 400 / 800 kbps (jaani 800 / 1200) |
|---|---|
| homes390 (must stay flat) | 5.25/5.69/6.24, 4.79/5.28/5.63 |
| otw399 (layers on main) | 4.52/5.40/7.40, 3.81/4.22/5.28 |
| otw283 (clean still) | 4.41/5.30/7.52, 2.65/3.13/4.52 |
| rva_jaani | 4.42/5.06/5.44, 3.85/4.51/5.00 |
| earth (moving: the motion share decides) | 2.75/2.92/3.40 (800) |

The ranges overlap: at the benchmark's rates the reference's coding error dominates the
residual, so no fixed limit separates homes390 from otw399 or otw283. Dividing by the
reference step does not separate them either (median res/step 0.10-0.18 on every clip,
veryfast). Subtracting the coded reference frame's luma MSE in quadrature (sigma =
sqrt((res/0.8)^2 - mse_ref)) gives medians of homes 3.3-3.5, otw399 2.1-2.4 and otw283
1.7-2.5, but rva_jaani reads 4.3-4.7, so it would be vetoed. That correction also needs
the reference's MSE in the motion signal, which is not computed when frame distortion is
not observed. `adaptive_max_noise_residual` stays at 1.3, which is below every measured
frame, so today the veto is decided by `adaptive_noise_max_motion` (0.01) and by the
stationary support alone.

## Tests

The structure and evidence unit tests pass, as do the synthetic `a_two_sample_pan_over_texture_moves_coherently`,
`a_slow_pan_over_a_gradient_is_not_a_still_scene` (textured landmarks),
`a_featureless_pan_abstains` and `noise_on_a_bypassed_still_scene_is_never_motion`. No
synthetic noisy still yet has stationary support: with uniform grain of ±6 or ±12 on
`smooth()`, and with every zero-vector gate set to 0, the evidence was all zero (most
likely the pre-analysis static flags bypassed every superblock, `all_static`; not
verified). So a test that the veto holds on a searched noisy still is still missing.

## Left

1. Choose the residual measure and limit, or drop the residual and use the motion share
   only, with otw399's measured cost stated. Decide with the reviewer.
2. rva_jaani: finding 3 (a global fit on the full-pel winners, LAYER gate only).
3. Instructions per frame on crowd_mot17_09 at H.264 veryfast, before and after.
4. HEVC and AV1 medium identity on the same clips; `tools/dev/preset_identity.py`.
5. The synthetic searched-noisy-still test.

Probe tooling: `p2.py` and `p3.py` (per-frame `DBGSTILL` dump, which needs a local
eprintln that is not committed) in the coordinator session's scratchpad `bisect/`.
