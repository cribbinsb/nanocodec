# Algorithmic speed in mode decision on the fast rungs (fast-decision, 2026-11-21)

Owner brief: exact cuts are exhausted and skip paths cap at ~1-2 % (fast-paths.md);
find decision stages that rarely change the outcome on the fast rungs and gate them
in the shared engine, Jetson first. Worktree `~/nanocodec-data/worktrees/fast-decision`,
data `~/nanocodec-data/work/fast-decision/` (`prof/` callgrind profiles and `tree.py`
stage breakdown, `trace/` decision-trace runs and `summ.py` / `hist.py`, `jpc/` Jetson
pcsample reports, `ic/` instruction A/Bs (`icount.sh`), `jab/` Jetson A/Bs (`jab.sh`),
`scr/` screens and final-checks).

## Method

- **Profile.** x86: callgrind of release builds (head d6cc59fd1), 31 frames minus the
  1-frame encode (P frames only), CBR 600 kbit/s, four quick clips (crowd_mot17_09,
  bodycam_airport, pan_jaad_0117, lowlight_pp22_004); `choose_inter_mode`'s callees
  grouped by stage (`prof/tree.py`). Jetson: pcsample self time, 90 f, three clips
  (crowd, bodycam, pan), I/O excluded.
- **Change rates.** A diagnostic build (branch `fast-decision-diag`, never landed:
  `decision_trace.rs`) counts per decided block what each stage ran, measured, and
  whether the vector only that stage contributed won the ranking; the "gain" of a
  stage is the ranking cost of the best candidate without that vector minus the
  winner's, summed and shown as a share of the summed winner cost (uncoded luma
  variance + λ·bits: a decision-time proxy, not a BD figure; the probe's 0.8 % of cost
  was +4.1 % J_real when switched off in 2026-11-11). 60 frames, CBR 600, the same
  four clips.

## Where fast-rung mode decision spends (x86, release)

Share of P-frame instructions, mean of the four clips; `choose_inter_mode` inclusive and its
callees by stage (`prof/tree.py rel`). "refine" = sub-sample refinement (for the bilinear path
the inlined cost closure, listed by callgrind as `choose_inter_mode_with::{closure#5}`);
"exact" = codec-filter predictions of the ranking (`Measurer::predict_into`); "measure" =
whole-sample and bilinear measurements outside the refinement (probe, cheap vectors, ranking).

| rung | decision | refine | exact | measure | mode bits | mv lists | intra test | rest |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| H.264 Veryfast | 20.8 | 4.6 | - | 6.3 | 1.9 | 0.5 | 1.3 | 6.2 |
| HEVC Faster | 14.8 | 3.1 | 5.0 | 0.5 | 0.6 | 1.7 | 0.9 | 3.1 |
| AV1 Faster | 26.0 | 6.8 | 5.4 | 4.6 | 3.2 | 0.0 | 0.4 | 5.7 |
| AV1 Veryfast | 19.7 | 6.4 | 5.9 | 2.3 | 2.0 | 0.0 | 0.4 | 2.7 |
| VP9 Faster | 16.5 | 7.7 | - | 2.8 | 3.2 | 0.2 | 0.7 | 1.8 |
| VP9 Veryfast | 16.6 | 7.6 | - | 3.0 | 3.1 | 0.2 | 0.8 | 1.9 |
| AV2 Fast | 16.8 | 4.6 | 3.7 | 3.4 | 2.0 | 0.4 | 0.4 | 2.5 |
| AV2 Faster | 18.9 | 5.1 | 4.2 | 4.1 | 2.1 | 0.4 | 0.4 | 2.6 |

Gate-build profiles of every fast rung (`prof/base`, `tree.py base`) give the same order; the
whole-frame split (analysis / search / planner / decision / block coding) is in `prof/parse.py`
output and matches fast-paths.md (decision 6-34 % per clip, highest on lowlight and pan).

Jetson (pcsample self time, 90 f, crowd/bodycam/pan, I/O excluded): decision code itself
(`decision::*`, mode bits, vector lists, exact predictions) AV1 Faster 10.9 %, Veryfast 8.0 %,
H.264 Veryfast 8.8 %, HEVC Faster 6.2 %, AV2 Faster 5.8 %, Fast 5.0 %, VP9 Veryfast 5.2 %,
Faster 4.8 %; plus the bilinear sub-pixel variance kernels the refinement calls, 2-6 % (VP9
Veryfast 6.2 %, Faster 5.4 %), and whole-sample variance kernels shared with the planner and
the coder, 3-9 %.

## How often each stage changes the decision (diagnostic trace)

Per decided block (60 f, CBR 600, four quick clips); "won" = the vector only that stage
contributed won the ranking; gain = see Method.

| rung | path | cand./block | probe run / won | seed refine run / moved / won | cheap refine run / won | bilinear refine run / moved | exact pred./block (lost) | intra tested / won | gain % of cost: probe / seed / cheap / refine |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| h264 fast | exact | 2.1 | - | 43 / 25 / 11.1 | - | - | 0.50 (0.19) | 38 / 6.0 | 0.00 / 2.31 / 0.00 / 0.00 |
| h264 faster | bilinear | 1.9 | - | - | - | 46 / 8 | - | 46 / 7.1 | 0.00 / 0.00 / 0.00 / 4.69 |
| h264 veryfast | bilinear | 1.9 | - | - | - | 51 / 9 | - | 47 / 7.2 | 0.00 / 0.00 / 0.00 / 5.08 |
| h264 medium | exact | 3.1 | 100 / 7.7 | 45 / 25 / 7.2 | 66 / 4.5 | - | 1.29 (0.96) | 0 / 0.0 | 0.79 / 0.67 / 0.45 / 0.00 |
| hevc fast | exact | 4.2 | 31 / 2.2 | 78 / 39 / 6.6 | 30 / 1.5 | - | 1.82 (1.27) | 100 / 8.1 | 0.19 / 1.03 / 0.09 / 0.00 |
| hevc faster | exact | 3.1 | - | 41 / 19 / 8.0 | - | - | 0.93 (0.51) | 100 / 8.4 | 0.00 / 1.45 / 0.00 / 0.00 |
| hevc medium | exact | 4.8 | 100 / 4.8 | 100 / 49 / 4.4 | 93 / 3.7 | - | 2.09 (1.58) | 100 / 9.5 | 0.54 / 0.41 / 0.34 / 0.00 |
| av1 fast | exact | 4.3 | 91 / 5.7 | 28 / 26 / 5.0 | 48 / 3.4 | - | 1.03 (0.55) | 34 / 2.1 | 0.68 / 0.59 / 0.35 / 0.00 |
| av1 faster | exact | 4.4 | 85 / 7.2 | 35 / 27 / 6.7 | 27 / 2.8 | - | 0.98 (0.56) | 40 / 4.7 | 0.80 / 0.67 / 0.22 / 0.00 |
| av1 veryfast | exact | 3.2 | 33 / 5.2 | 39 / 20 / 7.1 | - | - | 0.69 (0.39) | 33 / 3.1 | 0.37 / 1.08 / 0.00 / 0.00 |
| av1 medium | exact | 4.7 | 100 / 5.3 | 48 / 44 / 5.9 | 49 / 4.2 | - | 2.11 (1.55) | 33 / 4.0 | 0.55 / 0.66 / 0.36 / 0.00 |
| vp9 fast | bilinear | 2.9 | - | - | - | 100 / 14 | - | 55 / 6.4 | 0.00 / 0.00 / 0.00 / 2.35 |
| vp9 faster | bilinear | 2.8 | - | - | - | 100 / 9 | - | 80 / 10.3 | 0.00 / 0.00 / 0.00 / 1.96 |
| vp9 veryfast | bilinear | 2.8 | - | - | - | 100 / 11 | - | 81 / 11.4 | 0.00 / 0.00 / 0.00 / 2.55 |
| vp9 medium | exact | 4.9 | 100 / 7.0 | 100 / 94 / 11.2 | 74 / 5.6 | - | 3.68 (3.10) | 72 / 6.6 | 0.40 / 0.96 / 0.33 / 0.00 |
| av2 fast | exact | 3.8 | 100 / 7.7 | 62 / 50 / 11.5 | - | - | 1.17 (0.71) | 37 / 7.3 | 0.62 / 1.16 / 0.00 / 0.00 |
| av2 faster | exact | 3.8 | 100 / 8.0 | 59 / 48 / 11.5 | - | - | 1.13 (0.70) | 36 / 8.0 | 0.61 / 1.17 / 0.00 / 0.00 |
| av2 medium | exact | 4.0 | 100 / 5.9 | 83 / 79 / 14.7 | - | - | 1.68 (1.12) | 36 / 3.9 | 0.32 / 1.55 / 0.00 / 0.00 |
| vvc fast | exact | 4.4 | 100 / 11.2 | 70 / 67 / 9.9 | - | - | 1.21 (0.77) | 38 / 4.1 | 0.81 / 1.04 / 0.00 / 0.00 |

Reading the table:
- On the exact-filter rungs (HEVC, AV1, AV2, VVC) the gated stages already run where they
  pay: the integer probe wins 5-11 % of blocks, the seed refinement 5-12 %, and the shared
  threshold controller (`adapt.*`, light-pipeline.md) tunes those gates per clip on AV1
  Faster, HEVC Fast/Faster and VVC Fast. About half the exact predictions are of candidates
  that lose (0.4-0.8 per block); most of them are estimated below the best cost so far, so
  the prune margin cannot reach them (margin 1.0: below).
- The bilinear-ranking rungs (VP9 Fast/Faster/Veryfast; H.264 Faster/Veryfast) refine the
  winner with no λ gate in VP9: 100 % of blocks, moving 9-14 %. VP9's presets set the seed
  gate (`decision.codec_subpel_seed_lambdas` 0.05), but it applied only to the exact path
  they no longer take (`vp9.exact_ranking` 0): an inert setting.
- The walk's quarter stage after a half stage that did not move (AV1/AV2 SVT walk) is
  22-53 % of the refined seeds and 4-8 % of what refined vectors gained where they won.

## Landed

- **87fe15c98 (exact): the bilinear refinement prices a vector's mode bits only where its
  distortion can still win.** A refinement vector is taken only if (distortion + rate) · bias
  < best and the rate is never negative, so a vector whose distortion alone fails cannot win
  and is not priced (`RefineCost::cost_four_below`). preset_identity 306/306. x86
  instructions (31 f, CBR 600, five quick clips): VP9 Veryfast -0.94 %, Faster -0.79 %, Fast
  -0.64 %, H.264 Veryfast -0.59 %, Faster -0.53 %.
- **15cd8d00b: the bilinear ranking's winner refinement honours the seed gate
  (`decision.codec_subpel_seed_lambdas`), VP9 Faster and Veryfast.** VP9's presets set 0.05
  for the exact path they no longer use; it now gates the bilinear refinement too (the larger
  of it and the codec's own variance gate, H.264's 24/sample).

  | rung | Jetson cycles crowd / bodycam / pan / lowlight | x86 | L1 / L2 / L3 J (k 0.6) | L3 quality | final-check quality |
  |---|---|---:|---|---:|---:|
  | VP9 Veryfast | -4.5 / -1.7 / -3.4 / -2.3 % | -3.55 % | -1.46 / -0.75 / -1.30 % [-1.43, -1.15] | +0.85 % | +0.48 % [+0.23, +0.97] |
  | VP9 Faster | -3.7 / -1.2 / -2.6 / -1.5 % | -2.44 % | -0.75 / -1.03 / -0.82 % [-0.96, -0.67] | +0.55 % | +0.36 % [+0.28, +0.51] |
  | VP9 Fast (light frames; 1b4d6683d) | -2.2 / -1.2 / -1.5 / -1.3 % | -1.72 % | -0.62 / -0.30 / -0.69 % [-0.81, -0.57] | +0.3 % | +0.34 % [+0.22, +0.44] |

  No guards anywhere; adopted on judgement (the long-window quality cost is about a sixth of
  the CPU saved, against the k 0.6 line). Pinned to their old streams: H.264 Faster/Veryfast
  (their own variance gate dominates: -0.1/-0.2 % x86) and VP9 L2/L3 Fast (not screened).
  VP9 Fast's L2 tripped the drone class guard (+3.5 %); it did not recur at L3 or in the
  final-check.

## static_zero_vector on HEVC Faster and H.264 Fast (owner request, 2026-11-21)

Same lever as fast-paths.md item 5. Jetson cycles 90 f CBR 600; x86 = five quick clips; pool
draw 2026-11-21, k 0.6, anchor = the same build with the preset as shipped.

| rung | Jetson crowd / bodycam / pan / lowlight | x86 | L1 / L2 / L3 J | final-check quality | outcome |
|---|---|---:|---|---|---|
| HEVC Faster | +0.2 / -3.3 / +0.1 / +0.5 % | -0.20 % | +0.00 / -0.05 / -0.26 % [-0.41, -0.11] | +0.33 % [-0.02, +0.46], no guard | not landed |
| H.264 Fast | +0.6 / -6.0 / +0.3 / +0.3 % | -1.74 % | -0.72 / -1.17 / -0.83 % [-0.90, -0.76] | +0.19 % [+0.04, +0.28], pulse guard +0.61 dB | held |

- HEVC Faster: the CPU saved is a third of HEVC Fast's (dCPU -0.47 % against -1.6 %): only
  bodycam saves on the Jetson. The trace shows HEVC Faster already ends 10.5 % of its blocks
  at the planner's cached measurement (`prefer_cached_inter`; HEVC Fast 5.2 %). The
  long-window loss is one class: drone (one clip, pool_drone_rounda_roundabouthd_c002, J-full
  +1.2 %, J-low +2.5 %); every other class within ±0.1 %, median 0.0 %. At k 0.6 the
  final-check quality outweighs the CPU (about +0.05 J): not landed.
- H.264 Fast: the pulse guard's clip is pool_external_meva_admin_720p_536p (static, J-full
  +0.6 %, J-low -0.4 %). Absolute PSNR-Y of its later keys (keys every 10 s, 600 f): 97 kbps
  key 28.60 -> 27.49 dB with the P frames before them +0.21 dB; 194 kbps unchanged; 388 kbps
  key +0.43 dB, P before +1.16 dB. The 388 kbps pulse is better P frames, but the 97 kbps key
  is 1.1 dB worse, beyond the few tenths a judged guard allows. Held on
  branch `fast-decision-szv` (preset commit ready); a key-quality look by rate control is
  the open item.

## Measured and not pursued

- `adapt.subpel/rank/probe` on AV2 Faster and AV1 Veryfast: x86 +0.70 % / +1.36 % (the
  controllers loosen the gates there).
- `decision.exact_rank_margin` 1.0: AV1 Veryfast -0.14 %, AV1 Faster -0.53 %, HEVC Faster
  +0.01 % x86.
- AV2 Faster `light.decision.max_cheap_vectors` 2: +0.05 % x86.
- AV2 Faster integer probe off on light frames (AV1 Veryfast's lever): Jetson -2.0 %, x86
  -1.92 %, L1 J -0.22 % [-0.58, +0.17] (quality +0.96 %): on the line.
- Quarter-sample walk stage only after a half-sample move (engine change on branch
  `fast-decision`, 332be8fdb: the SVT/coordinate walk honours
  `decision.subpel_quarter_needs_half_move`; inert by default, 279/279 identical; not
  landed, nothing uses it):

  | rung | Jetson | x86 | L1 J (k 0.6) |
  |---|---:|---:|---|
  | AV1 Veryfast | -1.2 % | -1.84 % | +0.04 % [-0.71, +0.95], bodycam class guard (quality +4.44 %): stopped |
  | AV1 Faster | -1.4 % | -1.93 % | -0.12 % [-0.59, +0.39] (quality +0.83 %) |
  | AV2 Faster | -1.1 % | -0.90 % | +0.04 % [-0.29, +0.39] (quality +0.66 %) |

  The 4-8 % "gain share" of those quarter moves in the trace (above) cost 0.7-0.9 % quality:
  like the probe, the decision-time proxy understates the coded effect several times.

## What this says about the fast rungs

- Every decision stage on the exact-filter rungs is already gated, and gating any of them
  further lands at or above the k 0.6 line (probe off on AV2 light frames, quarter stage,
  rank margin, the adaptive controller). The remaining decision cost there is mostly the
  work that decides: exact predictions of the winner and the seed refinement (each 1-1.5 %
  of decision cost in gain, the largest single gains in the trace).
- The real gap was the bilinear path: VP9 refined every block with no λ gate, the presets'
  gate being inert there. That and the exact mode-bit early-out are the landed speed-ups
  (VP9 Veryfast about -4.5 % x86 together, Faster -3.2 %, Fast -2.4 %).
- AV2 Faster is not separated from AV2 Fast by decision work: its decision is 19 % of a P
  frame against Fast's 17 %, and the levers above cost the quality they save. Its separation
  needs block-coding work (`encode_block` 36-53 % of its P frames).

## Next

- H.264 Fast `static_zero_vector`: held on `fast-decision-szv` for the 97 kbps key loss on
  pool_external_meva_admin (rate-control look at the key budget after still runs).
- The integer probe as a single direction (the half-sample stage's winning direction) instead
  of four measurements: the probe is 36-44 % of the bilinear measurements on AV1/AV2/VVC
  fast rungs (not built).
- The second reference's cheap ranking could take the same rate-after-distortion bound
  (not measured).
- AV1 `mode_bits` (3.2 % of AV1 Faster P frames, about 4 calls per block) is the largest
  exact item left in decision.
