# Noisy-still layer veto: full-pel motion evidence (work/compensable-fix, 2026-12-04)

Fix for the H.264 regression since 81c79b7a3 (neda_manor, earth_to_space and rva_jaani
coded without temporal layers). External review:
`~/nanocodec-data/work/astra-review-compensable-fix-20261204.md` (findings 1-5).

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
