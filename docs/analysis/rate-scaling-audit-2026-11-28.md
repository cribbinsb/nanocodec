# Rate-scaling audit: do our gates work at both ends of the rate range? (2026-11-28)

Owner question: "Are all our thresholds, tool decisions etc properly scaled to work
appropriately at both low QP / high bitrate and high QP / low bitrate? For example,
non-refinement at high bitrate is an issue we have had before."

Short answer: **mostly yes in the engine, no on the fast rungs.** The engine's decision gates
are λ- or step-scaled or measure content, and the absolute ones tested here cost under 1 %
at either end. The fast rungs had three speed tools that ran at every quantizer, plus one
absolute H.264 gate. Together they capped high-rate quality by 4-18 % BD, and almost all of
that is recovered without touching the benchmark ladder.

Scripts and raw outputs: `~/nanocodec-data/scratch/rate-audit/` (`loop.py`, `tab2.py`,
`spec*.json`; scratch, not kept) and the job's `remote-out/rate-audit/out*.json`.

## 1. Method

- **Static pass.** Every registered parameter (`nanocodec params --codec C`, 870 rows) and
  every threshold-like constant in nc-encoder, nc-analysis and the codec backends. Each was
  classed by its units and what scales it, with the effective value per codec and preset
  (codec defaults and preset files).
- **Empirical pass.** Direct encodes on the build box, using the benchmark CBR conditions
  (`nceval.fairness.own_conditions`), 150 frames and one key. The five clips are all 720p
  with high source rates, so no point is coded above half its source rate:
  - vidyo1 (pristine, a static video call);
  - crosswalk (pristine, a crowd);
  - old_town_cross (pristine, a moving camera);
  - in_to_tree (pristine, texture);
  - lowlight_pp22_004 (raw, low light).
- **Two 3-point ladders.** The low ladder is 300/500/800 kbit/s, the bottom of the
  benchmark's ladder. The high ladder is 4/6/9 Mbit/s, which is 3.3-7.5x the ladder's top
  rung (lowlight: 2.7/4/5.8 Mbit/s). Both are scaled per clip as `nceval.rate_ladder` does.
- **What an arm is.** One gate disabled or rescaled. Each arm reports BD-rate against the
  shipped preset, as the mean of the PSNR-YUV and MS-SSIM BD, for each ladder.
- **CPU.** Each encode's user+sys time on the shared box. A byte-identical arm read
  x0.89-x1.01, so the box's noise is about ±10 %. These CPU figures are indicative only.
- **Size.** Five runs, about 3 000 encodes, 25 min of wall time on the shared build box
  (marginal cost under $0.20).

Quantizers reached (mean over frames): on the low ladder, H.264/HEVC QP 30-53 and
AV1/VP9 qindex 120-240. On the high ladder, QP 18-31 and qindex 31-132.

## 2. Static pass: the table

> Historical (before the one-path bundle, 81c79b7a3, 2026-12-03): names removed options.

"Scaled by" means what the threshold is measured against. Risk is the risk *before* the
empirical pass. The result column gives the high-rate effect of removing or rescaling the
gate: 4-9 Mbit/s BD | 300-800 kbit/s BD.

| threshold | where | units | scaled by | presets | risk | result (high \| low) |
|---|---|---|---|---|---|---|
| `h264.subpel_skip_variance` 24 | nc-h264 backend.rs:129, decision.rs:893 | residual variance/sample | **none** (λ cap `subpel_skip_lambda` existed, default off) | bilinear rungs: H.264 Veryfast, Faster | high | **misbehaves**: Faster -14.4 \| -1.2, Veryfast -8.6 \| -0.2; fixed (section 4) |
| `planner.depth_removal_min_quantizer` 0 | params.rs:335 | relative quantizer | the floor *is* the scaling, but 0 = remove at every quantizer | CBR on AV1 Veryfast and Faster (light), HEVC Faster, VP9 Veryfast and Faster (Fixed QP pins 0.8/0.86) | high | **misbehaves**: AV1 Faster -12.3 \| -0.2, HEVC Faster -6.7 \| -0.1, VP9 Veryfast -4.9 \| -0.9, VP9 Faster -4.0 \| -0.5; fixed |
| `gate.partial_transform_min_quantizer` 0 | work_gate.rs:38 | relative quantizer | as above | AV1 Faster light (`light.av1.partial_forward 2`); HEVC Faster, VP9 Faster/Veryfast (1) | high (the 2026-11-23/25 finding) | AV1 Faster -3.6 \| -0.0, fixed; HEVC and VP9 inert (±0.1) |
| `decision.nonbase_min_quantizer` 0 | params.rs:785 | relative quantizer | as above | every layered rung with `nonbase.*` shortcuts | medium | H.264 Veryfast/Faster/Fast -1.5/-1.6/-2.9 \| 0.0; VP9 Veryfast -4.1 \| -0.1; AV1 Faster -14.5 \| -0.3 (overlaps depth removal); **HEVC Fast/Faster +0.6/+1.3: worse**; fixed where it gains |
| `h264.split_gate_satd` 33.3 | nc-h264 backend.rs:91 | 16x16 SATD/sample | **none** (`split_gate_lambda` 0.8 on Medium and up; Fast and Faster pinned 0 for CPU, 2026-11-21) | H.264 Fast, Faster | medium | √λ gate equal at QP 38 (1.8): Faster -4.8 \| -0.5, Fast -2.6 \| -0.4; fixed |
| `h264.intra4x4_gate_satd` / `intra8x8_gate_satd` | backend.rs:89 | SATD/sample | none (`intra_nxn_gate_lambda` off) | all H.264 | medium | λ gate 1: Medium -1.4 \| -0.5, Fast -0.8 \| -0.7, Faster -1.1 \| -0.3; gains at *both* ends, so a preset change for the pool, not a scaling fix (queued) |
| `decision.intra_gate_variance` 64 (AV1, AV2, VVC; H.264 16, VP9 6.9) | params.rs:631, decision.rs:2036 | inter residual variance/sample | none (`intra_gate_lambdas` off) | Medium and below, where `final_stage` is off | medium | AV1 Medium, gate 0: -1.4 \| -0.7; λ gates 0.1/0.3: -1.3 \| ±0.2, mixed on lowlight. Small at both ends (queued) |
| zero-vector gates `analysis.{static,one_position,skip_hme}_sad_per_pixel` 1/1.33/2 | motion.rs:303-309 | SAD/sample | ln λ shift on HEVC/VVC/H.264 Medium (`zero_gate_shift_lambda`); otherwise none | all but H.264 Medium | high on paper | **fine**: off costs or gains under 1 % at both ends (H.264 Veryfast -0.9 \| -0.3, AV1 Veryfast -0.6 \| -0.1, others ±0.3) |
| `av1.keyframe_flat_gate` 150 (x3 per size doubling), `av2.intra_flat_gate` | nc-av1 backend.rs:835, intra_candidates.rs:215 | DC SSE/sample | none (offline fit preferred absolute) | AV1 Fast and below, AV2 Faster | medium | **fine**: AV1 Faster off +0.04 \| -0.04 |
| `av1.chroma_skip_sad_num` 5/8 | mds3.rs:26 | sampled chroma SAD/sample | none | all AV1 | medium | off: **+32.9 \| +1.0 (much worse)**. The skip is what keeps AV1's inter chroma from overspending at high rate (vidyo1 +98 %, lowlight +59 %): chroma residuals that pass it seem to be coded without a rate check. Not a scaling bug; queued for diagnosis |
| still / static detection (`preanalysis.rs` 1.0, 1.5 x noise, 10 SAD/sample) | preanalysis.rs:60-71 | SAD/sample against the source noise | noise (a content property, correctly QP-free) | all | low | not changed: it decides *whether* a block is static; whether its residual is coded is the quantiser test below |
| still / static skip (`still_skip.rs`, H.264 `try_static_skip`) | still_skip.rs | zero-residual test | the backend's own quantisers | AV1, HEVC, H.264 | low | step-scaled by construction |
| reuse / refinement (`persist.reuse`, `reuse_keys`) | reuse.rs | step λ/(1+reuse) | λ | all | medium (the owner's example) | reuse off: AV1 Medium -0.9 \| +0.1, H.264 Medium -1.0 \| +0.7. Not a gate that stops refinement (section 3) |
| hold (`hold.change` 0.5 step, `hold.max_mean_abs` 1) | params.rs:1795 | SAD/sample | step, plus a deliberate absolute ceiling ("whatever the quantizer") | all | low | by design |
| `decision.skip_no_refine_lambdas`, `codec_subpel_seed_lambdas`, `winner_walk_min_lambdas`, `final_*_lambdas`, `cu_price_*_lambdas` | params.rs:663-731 | λ/sample | λ | all | low | scaled |
| `analysis.window_exit_sad_per_pixel` | params.rs:894 | SAD/sample | ln λ shift (H.264/HEVC/VVC Medium) | 0 (off) on every preset | low | off |
| `planner.high_8x8_cost_variance` 150 000 | partition_plan.rs:1208 | 8x8 cost spread | `qp_weight(qp)` | all | low | scaled |
| depth-removal thresholds `th_32_16`, `th_16_8`, `depth_removal_sad_per_step` | params.rs:327-333 | ‰ / SAD per step | `depth_removal_qp_scale`, step | fast rungs | low | scaled; the problem was the floor (above) |
| split override SAD share 0.1, `MAX_SAD_SHARE` 0.9, `min_gain` 0 | split_override.rs:46, params.rs:373 | SAD ratio | scale-free; `share_per_step` (off) adds a step term | all | low | it only adds splits, and the λ-priced planner decides; not tested |
| `av1.pre_tx_skip_energy` 15, `vp9.pre_tx_skip_energy`, `vp9.nonrd_skip_scale` | nc-av1 backend.rs:873 | SSE vs qindex x area; ac_q² | qindex (SVT's rule), ac_q² | AV1, VP9 | low | scaled |
| trellis / RD trim / tx-split gates (`quant.trellis*`, `gate.tx_split_*`) | params.rs | λ, relative quantizer, nonzero count | λ | all | low | scaled |
| AQ (`aq.rs`) | aq.rs:46-50 | log variance → QP offset | QP units (scale-free) | all | low | scaled |
| key caps (`rate.key_cap_buffer*`) | rate_control.rs | buffer share | rate | all | low | scaled |
| layer structure gates (`structure.rs` jitter, noise residual 64 = off) | structure.rs:233-236 | SAD/sample (content) | content | layered rungs | low | content gates; the high-rate layering question is `layers.adaptive_min_quantizer` (held 2026-11-23) |
| AV2 TIP SADs, deblock/CDEF/SAO thresholds | nc-av2 refine.rs:27 etc. | spec constants | spec | decoders and normative filters | none | spec |

## 3. Refinement at high bitrate

This used the shipped presets, vidyo1 (a static call with camera noise), and the key at
frame 0. Values are per frame: PSNR-Y and the frame QP.

| | key | frames 1-5 | 20-40 | 100-150 | P-frame QP |
|---|---|---|---|---|---|
| AV1 Medium 300 kbit/s | 36.0 dB, qindex 172 | 38.3 | 38.8 | 37.5 | 172 |
| AV1 Medium 9 Mbit/s | 50.5 dB, qindex 11 | 47.6 | 45.9 | 45.6 | 34 |
| H.264 Medium 300 kbit/s | 34.8, QP 39 | 36.1 | 36.9 | 35.9 | 38 |
| H.264 Medium 9 Mbit/s | 50.0, QP 12 | 46.5 | 45.0 | 44.7 | 19 |
| AV1 Veryfast 9 Mbit/s (before) | 50.6, qindex 11 | 47.0 | 45.8 | 45.2 | 40 |

- **Low rate.** The P frames refine past the key, by up to +2.8 dB.
- **High rate.** No gate stops refinement here. The CBR key is about 7 QP (23 qindex)
  finer than the P frames, and the P frames settle about 5 dB below it. That is the P
  frames' own quantiser plus camera noise at 45-50 dB, not a threshold.
- **The reuse term.** Switching it off moves high-rate BD by only -0.9 % (AV1 Medium)
  and -1.0 % (H.264 Medium), with mixed signs per clip. So it is not a misbehaving gate
  either.
- **Where high-rate refinement was blocked: the fast rungs.** Three tools ran at every
  quantizer: depth removal (no small blocks), AV1's partial forward transform (no high
  frequencies in large blocks, the 2026-11-25 "AV1 veryfast cannot refine" finding), and
  H.264's fixed sub-pel gate. Each puts a ceiling on how much a fine quantizer can add.
  Section 4 removes them below relative quantizer 0.5.

## 4. Fixes (landed)

All of these are inert or nearly inert on the benchmark ladder (300-1200 kbit/s 720p), and
gain where quantizers are fine.

1. **H.264 sub-pel gate scaled by λ** (`h264.subpel_skip_lambda` 0 → 0.4, codec default).
   The bilinear ranking's winner refinement was skipped below a residual variance of 24 per
   sample at every QP. Now the gate is at most 0.4 λ, so it is unchanged above QP ~30 and
   refines more below.
   - Faster: -11.5 % high, -0.4 % low (lowlight -25 %).
   - Veryfast: -8.8 % high, 0.0 % low.
   - 0.2 gained more at high rate (Faster -14.4 %). In the pool's quick level it cost one
     drone clip +4.5 % (L1 +0.50 % [-0.17, +0.64]); 0.4 gives L1 +0.19 % [-0.14, +0.33],
     drone +1.7 %.
   - Inert on Fast and up, which rank with the exact filter.
   - This was rejected on 2026-11-18 only because Default chose exact ranking instead. The
     bilinear rungs never got it.
2. **Depth-removal floor at relative quantizer 0.5 in CBR** (qindex 128, QP 25.5):
   - AV1 Faster light frames;
   - HEVC Faster;
   - VP9 Veryfast and Faster.

   Their Fixed-QP pins (0.8/0.86) already did this for fixed QP. CBR removed depth at every
   quantizer.
3. **Partial forward transform gated at 0.5 on AV1 Faster** (`gate.partial_transform_min_quantizer`).
   Veryfast's 2026-11-25 gate, carried to Faster's light superblocks.
4. **Non-base shortcut floor at 0.5** (`decision.nonbase_min_quantizer`):
   - H.264 Veryfast, Faster and Fast;
   - AV1 Faster;
   - VP9 Veryfast and Faster.

   It is not set on HEVC (+0.6/+1.3 % worse) or AV1 Veryfast (-0.65 %, +10 % CPU).
5. **H.264 split gate in √λ units on Fast and Faster** (`h264.split_gate_lambda` 1.8).
   1.8 √λ equals the fixed 33.3 SATD/sample at QP ~38, so the ladder keeps its gate.
   The 0.8 that Medium uses was rejected for these rungs on 2026-11-21 for +1-1.6 % cycles
   at ladder rates.

Bundles against the shipped presets: section 5 (exact presets, old binary against new).

## 5. Verification of the landed presets

Direct loop: the exact presets, old binary against new, with the sub-pel cap at 0.2. BD is
4-9 Mbit/s | 300-800 kbit/s:

| rung | BD high \| low |
|---|---|
| H.264 Veryfast | -10.2 \| -0.2 |
| H.264 Faster | -17.8 \| -1.5 |
| H.264 Fast | -5.4 \| -0.4 |
| AV1 Faster | -15.5 \| -0.5 |
| HEVC Faster | -6.7 \| -0.1 |
| VP9 Veryfast | -8.7 \| -0.8 |
| VP9 Faster | -4.4 \| -0.6 |

H.264 Medium streams were identical. The cap was then raised to 0.4: H.264 Faster -11.5 |
-0.4 and Veryfast -8.8 | 0.0 for the cap alone.

Pool quick level (`nceval.quick`, draw 2026-11-28, L1 24 clips, plus probes at keys every 150
and 300). Every rung gave CONTINUE:

| rung (bundle) | L1 J | probe mean J |
|---|---|---|
| H.264 Veryfast (cap 0.4) | +0.19 % [-0.14, +0.33] | +0.03 % |
| H.264 Faster (cap 0.4, split √λ 1.8, non-base 0.5) | -0.39 % [-0.59, -0.17] | +0.09 % |
| H.264 Fast (split √λ 1.8, non-base 0.5) | -0.67 % [-1.02, -0.20] | -0.22 % |
| AV1 Faster | -2.58 % [-3.16, -1.05] | -0.05 % |
| HEVC Faster | -0.29 % [-0.70, +0.01] | +0.07 % |
| VP9 Veryfast | -1.36 % [-1.78, -0.53] | -0.18 % |
| VP9 Faster | -0.53 % [-0.94, -0.23] | -0.06 % |

CPU was measured on the same build, with the old values pinned against the new ones:
release callgrind, 40 frames, at the 800 kbit/s rung.

- **Crowd (crosswalk, QP ~40):** -0.1..+0.8 %. The gates do not fire there.
- **Lowlight (QP ~31, at the 0.5 floor):** +1.5 % (HEVC Faster), +3.0 % (H.264 Veryfast),
  +4.0 % (VP9 Faster), +4.2 % (H.264 Faster), +6.7 % (VP9 Veryfast), +8.2 % (AV1 Faster).

The extra work appears only where the frame quantizer is fine, which is the point of the
fix. Across the pool it is limited to the top rungs of easy clips.

`tools/dev/preset_identity.py` (old vs new, 387 streams): 351 identical. The 36 streams that
change: AV1 faster 6, H.264 fast 7, faster 9, veryfast 6, VP9 faster 4, veryfast 4. HEVC
Faster's three identity streams are unchanged; they code above the floor.

## 6. Not changed, queued

- **H.264 λ-scaled I_NxN gates** (`h264.intra_nxn_gate_lambda` 1): -0.3..-0.7 % low and
  -0.8..-1.4 % high on Medium, Fast and Faster. It gains at both ends, so it is a quality
  lever for the pool, not a scaling fix. It was rejected on 2026-11-18 for +17-21 %
  key-frame instructions.
- **AV1/AV2/VVC `decision.intra_gate_variance` 64 → λ**: about -1.3 % high; mixed at low
  rate (lowlight +1.5..+1.8 %).
- **AV1 Veryfast depth-removal floor 0.5**: -12.5 % high but -4.4 % low at +5..13 % CPU. The
  static clips' ladder already reaches qindex 120-130 there, so it is a speed trade at
  benchmark rates and needs the pool and a CPU A/B.
- **AV1 chroma skip**: diagnosed and fixed in section 8.

## 7. AV2, VVC and the spatial (L2/L3) rungs

Same loop, clips and ladders as section 1; spatial rungs coded with `--scalability L2T1` /
`L3T1` (the `l2-`/`l3-` preset files, whole access units in the rate log, the 720p layer
scored). Two runs, about 960 encodes, 20 min of box time (one cold build included), under
$0.20; scripts in `~/nanocodec-data/scratch/rate-audit2/` (scratch).

**Static pass.** VVC keeps its codec floor `planner.depth_removal_min_quantizer` 0.8 on every
rung and has no partial forward transform or `nonbase.*` shortcuts; its zero-vector gates are
already ln-λ shifted. AV2 has no floor (codec value 0): Faster removes depth on light frames
(`light.planner.depth_removal_th_*` 25/50) and both Fast and Faster carry `nonbase.*`
shortcuts. The AV1 and VP9 `l2-fast`/`l3-fast` files pin the floor to 0 (both modes) and keep
the partial forward transform (`av1.partial_forward` 2, `vp9.partial_forward` 1) ungated.
The Medium spatial files inherit the codecs' floors and no partial forward.

**Arms** (BD 4-9 Mbit/s | 300-800 kbit/s, as section 1):

| rung | arm | high \| low | verdict |
|---|---|---|---|
| AV2 Medium | intra gate 0 | -1.65 \| -0.47 | gains at both ends: a pool lever, not a scaling fix (as AV1's, section 6) |
| AV2 Medium | zero-vector gates off | -0.05 \| -0.20 | fine |
| AV2 Fast | non-base floor 0.5 | -0.20 \| +0.04 | inert |
| AV2 Faster | light depth-removal floor 0.5 | -5.29 \| -0.26 | **misbehaves**; fixed |
| AV2 Faster | non-base floor 0.5 | -7.02 \| -0.10 | **misbehaves**; fixed |
| VVC Medium | intra gate 0 | -0.82 \| -0.01 | small |
| VVC Faster | intra gate 0 | -0.97 \| -0.70 | small at both ends |
| AV1 Fast L2T1 / L3T1 | depth-removal floor 0.5 | BD undefined (curves do not overlap: up to +2.3 dB at equal rate) \| -1.33 / -1.08 | **misbehaves**; fixed |
| AV1 Fast L2T1 | partial-transform gate 0.5 | crosswalk -4.9, tree -24.5, others undefined \| -0.03 | **misbehaves**; fixed |
| VP9 Fast L2T1 | partial-transform gate 0.5 | -14.25 \| -0.47 | **misbehaves**; fixed |
| VP9 Fast L2T1 / L3T1 | depth-removal floor 0.5 | -3.05 / -3.11 \| -0.19 / -0.07 | fixed |

The spatial Fast rungs saturated worst: AV1 L2T1 at 9 Mbit/s gained 1.4 dB (tree) to 2.4 dB
(vidyo1) PSNR-YUV from these two gates, at the same rate.

**Fixes (landed, preset files).** `planner.depth_removal_min_quantizer` 0 → 0.5 and
`gate.partial_transform_min_quantizer` 0.5 on AV1 and VP9 `l2-fast`/`l3-fast`;
`light.planner.depth_removal_min_quantizer` 0.5 and `decision.nonbase_min_quantizer` 0.5 on
AV2 Faster.

**Verification** (exact new presets against the new binary with the old values pinned):

| rung | BD high \| low | PSNR-YUV at 4-9 Mbit/s (mean, max) | CPU low \| high |
|---|---|---|---|
| AV1 Fast L2T1 | undefined \| -1.44 (lowlight -4.5) | +2.01, +3.47 dB | x1.02 \| x1.39 |
| AV1 Fast L3T1 | undefined \| -1.31 | +1.93, +3.30 dB | x1.01 \| x1.34 |
| VP9 Fast L2T1 | -15.75 \| -0.49 | +0.55, +1.17 dB | x1.00 \| x1.06 |
| VP9 Fast L3T1 | -14.72 \| -0.29 | +0.51, +1.10 dB | x0.95 \| x0.93 |
| AV2 Faster | -7.29 \| -0.20 | +0.25, +0.33 dB | x1.01 \| x1.09 |

CPU is the shared box's user+sys (±10 % noise, section 1). AV1 spatial's extra work is all
at fine quantizers, where the small blocks and full transforms are the point.

Pool quick level (`nceval.quick`, draw 2026-11-28): AV2 Faster L1 J -1.93 % [-2.54, -0.99],
probe mean -0.46 % [-0.71, -0.10] (1/150 -0.75 %, 1/300 -0.16 %, pulse -0.01 dB): CONTINUE.
`nceval.quick` has no scalability mode, so the spatial rungs' ladder-rate evidence is the
300-800 kbit/s loop above (inert to -1.4 %, no clip worse than +0.3 %).

`tools/dev/preset_identity.py` (AV1, VP9, AV2; old vs new): 199/225 identical; the 26 that
change are AV1 l2-fast 5, l3-fast 5, VP9 l2-fast 5, l3-fast 5, AV2 faster 6 (the spatial
files' fixed-QP streams too: the floor and gate apply in both modes).

## 8. AV1 inter chroma at high rate: diagnosis and fix

Question: with `av1.chroma_skip_sad_num` off, AV1 Medium was +33 % worse at 4-9 Mbit/s
(vidyo1 +98 %). Is inter chroma coded without a rate check, and does that cost us at the
ladder's rates too? Method: the section 1 loop (5 clips, two 3-point ladders, build box), a
temporary per-block log (not landed), then `nceval.quick` on the pool. Loop BD below is
the mean of PSNR-YUV **6:1:1 in dB** (as `nceval.metrics`) and MS-SSIM. The loop has no
VMAF, so the pool decides. Note: the SSE-pooled PSNR-YUV of `tab2.py` (sections 2-5)
underweights chroma: a chroma trade that looks good there can lose in J.

**The reading is right: chroma has no rate check.** Inter chroma is quantised by the
plain quantiser (`quant.trellis_chroma` 0 everywhere since 2026-11-15) and is never
priced. The SAD skip, an absolute threshold, was all that kept it in check. Per-block log,
skip off, 60 frames:

| clip, rate | blocks the skip would catch | blocks past the skip |
|---|---|---|
| vidyo1 9 Mbit/s (qindex 68, λ 11.9) | 143k blocks, 10.5 Mbit, 0.72 SSE/bit, 96 % RD-negative at λ | 2.6 SSE/bit, 74 % RD-negative |
| lowlight 5.8 Mbit/s | 0.53 SSE/bit, 95 % | 2.7 SSE/bit, 76 % |
| vidyo1 300 kbit/s (qindex 174, λ 327) | 25 SSE/bit, 82 % | 39 SSE/bit, 78 % |

With the skip off, at equal rate, UV gains +1.3 dB, Y loses 1.5 dB and the frame qindex
rises 33 -> 56: chroma takes the luma's bits.

**Why it shows at high rate: a qindex offset is not a step ratio.** `av1.chroma_delta_q`
-32 makes the chroma step 1.6-1.8x finer than luma's on the ladder (qindex 80-230), but
2.1x at qindex 55 and 5x at qindex 33. The same holds in every codec with a fixed finer
chroma offset. Coarser chroma (offset 0) in the loop, BD low | high:

| codec | low ladder | high ladder |
|---|---|---|
| H.264 (`chroma_qp_offset` -3 -> 0) | -0.3 | -6.6 |
| HEVC (-3 -> 0) | -0.6 | -5.4 |
| VP9 (`chroma_delta_q` -14 -> 0) | -0.9 | -8.8 |
| AV1 (-32 -> 0) | -0.7 | -2.9 |
| AV2 (-16 and coarse -12 -> 0) | +0.5 | -1.3 |
| VVC (`chroma_qp_offset` -1 -> +2) | -0.1 | -1.6 |

The other codecs do have a chroma rate mechanism, which AV1 lacks:

- VP9: the residual drop weighs chroma error (`vp9.chroma_sse_weight` 4);
- AV2: the block skip decision and `coeff_trim_chroma`;
- VVC: dependent quantisation of chroma at 0.25 λ;
- H.264: `eliminate_chroma_ac`;
- HEVC: a 0.25-step inter chroma rounding.

**Rate check, tried, not adopted.** `quant.rd_trim_chroma` applies the shared rate trim's
trailing and whole-block rules to inter chroma. It landed default off, in 6882adc1d and
557d893eb.

- **At luma λ:** loop -2.35 % high but +1.6 % low. Pool quick L1 J **+9.80 %**
  [+7.44, +12.59], KILL. Under J, chroma error is worth about 4/6 x MSE_Y/MSE_C of luma's:
  chroma is several dB cleaner on the ladder.
- **At λ / `adaptive_error_weight(4/6, MSE_Y/MSE_C)`** (the shared `PSNR_YUV_CHROMA_GAIN`):
  loop -0.5 % | -2.3 %, but L1 -0.15 % [-0.58, +0.22] and probe -0.14 %. Held: the ramp
  below does the same job with no extra work.
- **Skip off with the weighted check:** +6.3 % at high rate (vidyo1 +30 %). The check's
  static bit model underprices chroma, so the SAD skip stays as the speed shortcut it is.

**Fix (landed): the finer chroma offset ramps in by quantiser.** This is
`nc_encoder::coarse_chroma_extra`, which AV2 and VP9 already use: no extra offset at or
below the start qindex, all of it from the end qindex on.

AV1 Medium (codec default), Slow and Slower: `chroma_delta_q` 0 and
`chroma_delta_q_coarse` -32 over qindex 60..120.

- Loop: -0.1 % low | -2.7 % high (lowlight -5.8 %, vidyo1 -3.6 %).
- 90..150 and 120..180 gave -0.5 | -2.8 in the loop, but pool L1 -0.08 % (90..150).
- Pool quick results:

| rung | L1 J | probe mean |
|---|---|---|
| Medium | -0.54 % [-0.83, -0.24] | +0.01 % |
| Slow | -0.36 % [-0.67, +0.01] | -0.24 % [-0.37, -0.10] |

AV1 Fast, Faster and Veryfast: their -24, ramped the same way.

| rung | L1 J | probe mean |
|---|---|---|
| Faster | -0.42 % [-0.66, -0.13] | +0.03 % |
| Fast | +0.08 % | -0.30 % [-0.43, -0.10] |
| Veryfast | -0.22 % | -0.06 % |

VP9 Medium, Slow and Slower (codec default): -14 ramped over 90..150.

- Loop: -0.3 % | -8.8 % (vidyo1 -12.5 %, oldtown -11.6 %).
- Pool L1 -0.09 % [-0.47, +0.21], probe -0.22 % [-0.37, -0.03].
- 60..120 gave -0.1 | -7.1, L1 +0.04 %.
- The VP9 rungs that pin their own offset (Fast, Faster, Veryfast, L2/L3) pin the ramp off.

Not changed:

- **AV2** (-28 over 90..150 in place of -16 plus -12 over 120..180): loop -0.1 | -1.3,
  but the probe is worse, +0.52 % [+0.25, +0.80].
- **AV1 and VP9 L2/L3 rungs:** keep their fixed offsets, since `nceval.quick` has no
  scalability mode.
- **H.264, HEVC and VVC:** a QP offset is a fixed step ratio, so no ramp is needed for the
  scaling itself. Their high-rate gain from coarser chroma (-1.6..-6.6 %) means their
  finer-chroma offsets cost at high rate. The quantiser ramp of their chroma offset was
  tried and not adopted (section 9).

## 9. H.264, HEVC and VVC: chroma offset quantiser ramp, not adopted

Question: does ramping the finer chroma offset in by QP (as AV1 and VP9 in section 8) keep
the high-rate gain of a coarser chroma offset without losing at the pool's rates?

**Mechanism (landed, off by default).** `nc_encoder::ChromaRamp` (the codec offset plus
`coarse_chroma_extra`), realised per codec:

- H.264: one PPS per offset, as the engine chroma policy (`chroma_offsets.rs`, §7.4.2.2);
- HEVC: `pps_slice_chroma_qp_offsets_present_flag` and `slice_cb/cr_qp_offset` (§7.4.7.1);
- VVC: folded into the SPS chroma QP table, by luma QP (§7.4.3.4).

Parameters `h264|hevc|vvc.chroma_qp_offset_coarse{,_start,_end}`; 0 (off) keeps every
stream identical. Arms: offset 0 plus -3 ramped over QP start..start+8 (VVC: +2 plus -3,
so -1 at coarse QPs as now).

**Loop** (section 1 clips and ladders; base QPs about 18-30 high, 30-52 low), BD low | high:

| ramp (QP) | H.264 | HEVC | VVC |
|---|---|---|---|
| 14..22 | +0.0 \| -3.1 | -0.1 \| -1.4 | |
| 18..26 | -0.0 \| -5.3 | -0.1 \| -3.2 | |
| 22..30 | +0.0 \| -6.5 | +0.0 \| -4.4 | -0.0 \| -1.6 |
| 26..34 | +0.0 \| -6.7 | +0.0 \| -5.4 | -0.0 \| -1.6 |
| 30..38 | -0.0 \| -6.7 | -0.3 \| -5.4 | -0.0 \| -1.6 |

**Pool quick** (`nceval.quick`, draw 2026-11-28; L1 J, probe mean of the 1/150 and 1/300
shares): every arm is worse.

| rung, ramp | L1 J | probe |
|---|---|---|
| H.264 Medium 14..22 | +0.17 % [+0.01, +0.24] | +0.10 % |
| H.264 Medium 18..26 | +0.20 % | -0.01 % |
| H.264 Medium 26..34 | +1.02 % [+0.40, +1.32] | +0.34 % |
| H.264 Medium 30..38 | +1.08 %, KILL | |
| H.264 Fast 26..34 | +0.88 % | +0.54 % |
| HEVC Medium 14..22 | +0.15 % [-0.37, +0.59] | -0.08 % |
| HEVC Medium 18..26 | +0.29 % | -0.14 % |
| HEVC Medium 26..34 | +1.21 % | +0.52 % |
| HEVC Medium 30..38 | +1.11 %, KILL (probe) | +0.72 % |
| HEVC Fast 26..34 | +0.56 % | +0.63 % |
| VVC Medium 26..34 | +0.77 % [+0.45, +1.00] | +0.09 % |
| VVC Medium 30..38 | +0.72 % | +0.48 % |
| VVC Fast 26..34 | +0.39 % | +0.14 % |

The losses are concentrated in drone, static and crowd (up to +5.8 % class J). The loop's
high ladder (4-9 Mbit/s at 720p) lies above the pool's rates, and its metric has no VMAF;
even the 14..22 ramp, which leaves QP 22 and above unchanged, loses on L1. Why J prefers
the finer offset at fine QPs is not measured here. Unlike AV1, these codecs already have a
chroma rate mechanism (section 8). Streams unchanged; box time about 25 min, under $0.10.

## 10. The H.264, HEVC and VVC chroma "overspend": a metric artefact

Question: why does coarser chroma (offset 0) win the section 8 loop at high rate
(BD -6.6 / -5.4 / -1.6 %) but every quantiser ramp of it lose on the pool (section 9)?
Is it the offset, or chroma's rate-distortion handling?

**Method.** The same loop (section 1 clips and ladders, benchmark CBR conditions, one key
per 150 frames), plus three box-resident clips from the classes that lost on the pool,
coded on the pool ladder: drone (roundabout c001, 212-849 kbit/s), static (otw homes390)
and crowd (MOT17-09), both at 300-1200 kbit/s. Every frame is scored with the full J set:
libvmaf VMAF v1.0.16_3d0h with its four features and float_ms_ssim, plus PSNR-YUV 6:1:1
in dB from the encoder's SSE log, as `nceval.metrics` computes them. J is the mean of the
three BDs. Arms: H.264 and HEVC Medium `chroma_qp_offset` 0, VVC Medium +2, each against
main at ab0a8aac1. 252 encodes, 6.5 min of build-box time, about $0.10. Scripts:
`~/nanocodec-data/scratch/chroma-cause/` (`loopj.py`, `tabj.py`, `e1-out.json`; scratch).

**VMAF v1 is not luma-only.** The pinned model's four features are CAMBI,
`Speed_chroma_uv`, ADM3 and motion3. One of the four is a chroma feature, and the section 8
loop dropped VMAF. Coarser chroma raises `speed_chroma_uv` by +0.5 to +1.7 at the low and
pool rates, and VMAF falls by 0.3-1.1 points.

**Offset 0 against the shipped offset, BD % (+ is worse):**

| codec | ladder | J | PSNR-YUV | VMAF v1 | MS-SSIM |
|---|---|---|---|---|---|
| H.264 | low (268-800) | **+1.03** | +2.10 | +4.36 | -3.38 |
| H.264 | pool clips | **+4.83** | +7.06 | +10.31 | -2.86 |
| H.264 | high (2.7-9 M) | -7.04 | -3.97 | -2.92 | -14.22 |
| HEVC | low | **+1.09** | +2.97 | +4.29 | -3.97 |
| HEVC | pool clips | **+4.68** | +7.44 | +9.40 | -2.80 |
| HEVC | high | -2.39 | -0.67 | +3.07 | -9.56 |
| VVC (+2) | low | **+1.10** | +1.86 | +3.82 | -2.36 |
| VVC (+2) | pool clips | **+3.94** | +4.85 | +8.27 | -1.31 |
| VVC (+2) | high | -0.50 | +0.18 | +1.49 | -3.17 |

Pool clips per codec, H.264 | HEVC | VVC: static +12.5 | +9.7 | +6.1, drone +2.1 | +3.9 | +4.9,
crowd -0.1 | +0.4 | +0.9. These match the pool's losing classes in section 9.

**What decides the sign: saturation, not QP.** Offset 0 wins in J only where the base point
is already near the top of VMAF (94.3-99.1) and chroma is within about 4-6 dB of luma. That
covers every high-ladder clip except crosswalk on HEVC and VVC, which are neutral. Every
point with VMAF at or below 93.3 loses. Only the high-rate gains are driven by MS-SSIM:
there, its curve is so flat that a +0.3 dB luma gain is worth 10-21 % of rate. VMAF has
saturated, so neither it nor its chroma feature moves. QP does not index this regime. Drone
on the pool ladder codes P frames at QP 16-30, and 7-13 % of them are below QP 22 at its top
two rungs, at VMAF 93: offset 0 loses there. Oldtown at QP 25 sits at VMAF 95.4 and gains
11.8 %. This is why even the 14..22 ramp changed pool streams and lost.

**Offset or RD handling.** The finer offsets are what J wants at the benchmark's rates in
all three codecs. Their RD weights do not misprice chroma in the direction of overspend;
if anything they undervalue it:

- **What J values.** The PSNR-YUV third alone values a unit of chroma SSE at
  (4/6)·MSE_Y/MSE_C of luma's (`nc_encoder::PSNR_YUV_CHROMA_GAIN`): 3.3-6.7 at the pool's
  7-10 dB chroma-luma gaps. VMAF's chroma feature adds to that.
- **What the codecs use.** HEVC and VVC weigh chroma at 2^((QpY - QpC)/3), about 2 at
  offset -3 (HM's weight). H.264 Medium decides modes on luma alone (`h264.final_chroma` 0)
  and handles chroma with `eliminate_chroma_ac`.
- At high rate the gap shrinks to 4-6 dB, so chroma's PSNR-YUV worth falls to about 1.7-2.7
  and VMAF stops responding. Only then is the fixed finer offset more than J pays for.

**Not changed.**

- **The high-rate regime lies above the benchmark ladder:** 4-9 Mbit/s at 720p,
  VMAF 94-99. There, the gain is MS-SSIM's flat slope. A mechanism tuned to it would be
  tuned to a metric artefact outside the ladder.
- **The section 8/9 loop's high-ladder BDs overstate the case:** HEVC -5.4 is -2.4 under
  full J, VVC -1.6 is -0.5. They should not be quoted as an overspend.
- **A properly keyed version would need a saturation signal, not QP.** The previous
  frame's chroma-luma gap (`nc_encoder::error_gap_offset`, as AV2 uses) separates the two
  regimes only roughly here: losses at gaps of 5.9-10.9 dB, wins at 4.1-6.2 dB. It also
  feeds back on itself, since coarser chroma shrinks the gap. It is queued in the ideas
  ledger, not built.
- **AV1 and VP9 keep their ramps** (section 8). They were pool winners on a different
  cause: AV1's inter chroma had no rate check, and a qindex offset's step ratio grows at
  fine quantisers.
