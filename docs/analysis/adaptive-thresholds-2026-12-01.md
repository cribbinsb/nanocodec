# Adaptive tool thresholds: audit, 2026-12-01

Owner order (2026-12-01): clean up the adaptive tool thresholds (`threshold_control.rs`), make
them work coherently with the mechanisms landed since 11-23, make them uniform, and say what they
are worth. The mechanism and its history: `docs/handoff/light-pipeline.md` ("Adaptive tool
thresholds"), `docs/analysis/adaptive-thresholds-2026-11-23.md`.

## 1. Where it is on (main d1d67e393)

| rung | tools on | live (stream changes when switched off) |
|---|---|---|
| AV1 veryfast | depth, quarter | quarter; depth judged on 8 of 80 encodes (too few band runs), 72/80 identical |
| AV1 faster | subpel, rank, probe, motion, depth, quarter | all six |
| HEVC fast | rank, probe (subpel 0) | **none**: exact-rank margin 0 (base and light), probe gate 0, the seed controller off since the base-only split |
| HEVC faster | subpel, rank, probe | subpel; rank moves (to x2-4) but prunes only candidates that never win (streams identical, 20/20 clips); probe gate 0: inert |
| VVC fast, faster | subpel, rank, probe | subpel; margin 1.0 (prunes nothing) and probe gate 0: rank and probe inert |
| every H.264, VP9 and AV2 rung | none | - |

The two "lost landings" were not lost: both were replayed on the 11-23 baseline and dropped on
their numbers (docs/analysis/remediation-2026-11-28.md): adapt.refine at H.264 veryfast scored
-0.33 [-0.89, +0.07] (not significant, left off) and at VP9 faster -0.096 / -0.079 (just short
of that day's -0.10 bar; taken out in 6e967fc6f).

## 2. Defects and interactions

- **Motion evidence against the wrong exit (fixed).** `record_motion_evidence` placed a
  superblock in the band against the configured one-position exit, but the search judges each
  superblock against that exit times its zero-gate shift (`analysis.zero_gate_shift_*`, the gate
  network). H.264, HEVC and VVC have shifts by default, so `adapt.motion` there learned from the
  wrong blocks. `SbStats::one_position_gate` now carries the exit each superblock was judged
  against and the band uses it. Stream-identical wherever `adapt.motion` is on today (AV1 faster
  has no shift); test `each_superblock_reports_the_shifted_exit_it_was_judged_against`.
- **Inert configuration (cleaned).** The HEVC fast block, HEVC faster's probe and VVC fast /
  faster's rank and probe lines adapted gates that are 0 (or a margin of 1) there. They changed
  no stream but kept the controller (and the decision's evidence-gathering instance) running
  on HEVC fast. Dropped; every preset's streams identical (preset_identity, 387/387 streams).
- **Uniform targets.** `adapt.quarter_target` 0.02 and `adapt.refine_target` 0.02 are the values
  every rung that ran those tools was screened at; they are now the engine defaults and the AV1
  pins go (no stream changes: no rung runs either tool at the old defaults).
- **Re-codes.** A full re-code clears the evidence (`Encoder::begin_coding`), so a discarded
  coding never counts; a replayed re-code (`rate.recode_replay`) keeps the evidence of the coding
  it replays, whose decisions it codes: counted once. Static-skip leaves a replay decides again
  record nothing. Correct as is.
- **In-frame wind-back (closed: the wind-back was removed 2026-12-02, e368a0f4c).** A superblock the in-frame rate control
  winds back (`Verdict::WindBack`) is decided twice and its decision evidence (subpel, rank,
  probe, refine, quarter) recorded twice; depth evidence is not (the partition plan is reused),
  and motion evidence comes from the analysis once per frame. The quarter switch's probe phase
  also advances. Effect: those superblocks weigh double in their cycle, and the result stays
  deterministic. The engine-state snapshot fix (coordinator, 2026-12-01) covers it; no change in
  `threshold_control*.rs` is needed. RD-split node trials already restore the evidence
  (`EngineMark::evidence`).
- **Refinement and key frames.** Key frames are not observed. The first-key refinement frame
  (R2, `rate.first_key_refine_*`) is an inter frame coded with heavier planner settings
  (`inter_min_log2` 3, RD split); its evidence goes into the base role like any frame's. It is
  one frame of a stream, and the multipliers are not used by the key frame itself (depth
  removal and the motion exits need motion statistics; the inter tools do not run).
- **Determinism.** Counts of coded decisions updated between frames in coding order; with replay,
  wind-back and RD-split undo the order stays fixed. Same input, same stream.

## 3. What each tool is worth today

Free build-box measurement (`nc-remote`, 2026-12-01, binary d1d67e393 + the motion fix): 20
non-sealed dev-pool clips (the 12 DEV-set clips and 8 from `select-wide` set a), 150 frames,
the benchmark's CBR ladder and conditions (`nceval.fairness.own_conditions`), 4 rates within the
50 % cap (5,760 encodes). Quality: PSNR-YUV BD-rate per clip (3+ points), mean over clips.
CPU: user CPU seconds (the box has no PMU), summed per clip, geometric mean. **Noise:** arms
with identical streams read -1.8 to +0.7 % CPU, so a CPU figure inside about +-1.5 % is not
resolved. Proxy score = BD + k x dCPU with the rung's front slope (`front_k.json`): it is a
ranking, not an adoption figure (one chip, PSNR only, 150 frames).

Switching each tool **off** where it is on (positive: the tool pays):

| rung (k) | tool off | identical | BD % | CPU % | proxy score |
|---|---|---:|---:|---:|---:|
| AV1 faster (0.43) | all six | 0/80 | +0.58 | +0.91 | +0.97 |
| | depth | 22/80 | +0.80 | -0.46 | +0.60 |
| | quarter | 4/80 | +0.32 | +0.92 | +0.71 |
| | probe | 14/80 | +0.08 | +0.90 | +0.46 |
| | rank | 5/80 | +0.15 | +0.06 | +0.18 |
| | subpel | 0/80 | -0.26 | +0.12 | -0.21 |
| | motion | 9/80 | -0.40 | +0.55 | -0.16 |
| AV1 veryfast (0.57) | quarter | 4/80 | -0.15 | +0.96 | +0.40 |
| | depth | 72/80 | +0.01 | +0.32 | +0.19 |
| HEVC faster (0.31) | subpel | 0/80 | +0.61 | +0.51 | +0.77 |
| VVC fast (0.17) | subpel | 0/80 | +0.14 | +0.75 | +0.27 |
| VVC faster (0.10) | subpel | 0/80 | -0.12 | +0.39 | -0.08 |

Switching a tool **on** where its gate exists (negative: a candidate):

| rung (k) | tool on | BD % | CPU % | proxy |
|---|---|---:|---:|---:|
| H.264 veryfast (0.35) | motion | -0.91 | -1.09 | **-1.29** |
| | refine | -0.19 | -0.40 | -0.33 |
| H.264 faster (0.29) | motion / subpel | +0.32 / +0.18 | +0.30 / +1.14 | +0.41 / +0.50 |
| H.264 fast (0.28) | motion / subpel | -0.03 / +0.27 | -0.15 / -0.23 | -0.07 / +0.21 |
| AV2 faster (0.17) | depth | -0.18 | -0.71 | -0.30 |
| | motion | -0.02 | -1.53 | -0.27 |
| | quarter | +0.14 | -1.91 | -0.18 |
| | subpel / rank | +0.07 / +0.08 | -0.98 / +0.52 | -0.09 / +0.17 |
| AV2 fast (0.19) | motion / quarter / subpel | +0.05 / +0.52 / +0.61 | +0.48 / +0.54 / +0.61 | +0.14 / +0.62 / +0.72 |
| AV1 fast (0.15) | motion | +0.03 | -1.30 | -0.17 |
| | probe / rank | -0.11 / +0.12 | +0.05 / -0.96 | -0.10 / -0.03 |
| | quarter / subpel | +0.28 / +0.95 | -1.67 / -1.23 | +0.03 / +0.76 |
| VP9 veryfast (0.41) | depth / motion / refine | -0.50 / +0.59 / +1.17 | +1.88 / -0.72 / -3.56 | +0.27 / +0.29 / -0.30 |
| VP9 faster (0.28) | depth / motion / refine | -0.45 / +0.12 / +0.14 | +1.93 / +0.83 / +0.04 | +0.09 / +0.35 / +0.15 |
| VP9 fast (0.17) | depth / motion / refine | -0.22 / +0.15 / +0.09 | +1.68 / +0.29 / -0.52 | +0.07 / +0.20 / 0.00 |
| HEVC medium (0.11) | motion | +0.12 | +0.21 | +0.14 |
| VVC medium (0.18) | motion / subpel | +0.37 / +0.52 | +0.09 / -1.40 | +0.39 / +0.27 |

`adapt.quarter` is inert on H.264 and VP9 (no sub-sample walk at their fast rungs: 80/80
identical). The skip-refinement gate (`decision.skip_no_refine_lambdas`) bites only on the
bilinear ranking (H.264 veryfast; VP9 sets it to 0 on its fast rungs, H.264 fast and faster rank
exactly): x0.5 and x2 left H.264 fast and faster identical, and at H.264 veryfast x2 read BD
+0.22 % at CPU -2.9 %. One rung does not justify a controller tool; a static value there is the
simpler lever (proxy -0.80 at x2: a candidate for the rung's own retune).

## 4. Where the multipliers settle (stale targets)

Last judged multiplier per encode (80 per arm; bounds 0.5 and 4):

- **depth**: at the lower bound (most effort) on 59-71 % of encodes on every rung it runs (AV1
  faster, VP9, AV2). Its band superblocks are still planned below 32x32 on 40-100 % of them
  against a target of 0.15, so the controller is in effect a fixed x0.5 on
  `planner.depth_removal_qp_scale`: its +0.8 % BD at AV1 faster is the value of less removal,
  not of adaptation.
- **rank** (AV1 faster base): at the upper bound on 50 %, band win rates near 0: the margin
  shrinks to about 1.025 and prunes nearly every exact candidate outside it.
- **probe**: at the upper bound on about 40 % (AV1 faster).
- **motion**: band "wins" (best 64x64 SAD 1/8 below the zero vector's) are 60-90 % on many clips
  against a target of 0.2: the exits go to the lower bound (more search) on 20-60 % of encodes.
  The win is a weak proxy: a search finds a 12 % lower SAD in noise. It still pays at H.264
  veryfast, where the exits are aggressive.
- **refine** (VP9): at the upper bound on 65-86 %; **subpel**: spread over the whole range (its
  intended behaviour).

So depth, rank and motion have targets (or win definitions) that the evidence no longer meets
anywhere: they act as fixed offsets. Re-targeting them is a per-tool change for the paid screen,
not done here.

## 5. Proposed uniform setup and its screen (screened: section 6)

One controller configuration (engine `adapt.*` defaults: band 2, step 1.25, hysteresis 1.5,
period 4, min_runs 64, bounds 0.5-4; targets the engine's), presets differing only in which
tools are on, and every on/off pattern monotone along each ladder. Stream-changing proposals, in
one bundle per codec (the same mechanism), each needing a 64-clip `nceval.quick` screen on both
chips:

| arm | rungs | proxy | expected cost |
|---|---|---|---|
| H.264: `adapt.motion` + `adapt.refine` | veryfast (end rung), fast and faster as the monotone check | -1.29, -0.33 at veryfast; faster +0.41 | 3 arms |
| AV2: `adapt.depth` + `adapt.motion` (+ quarter) | faster, fast as the check | -0.30 / -0.27 / -0.18 at faster | 2 arms |
| AV1 faster: without `adapt.motion` and `adapt.subpel` | faster | -0.16, -0.21 (noise level) | 1 arm |

At the guide's $0.4-0.7 per arm coded at 64 clips on both chips (veryfast cheaper), the six
arms are about $2.5-4 and 20-30 min on warm pools. Not launched: they need the coordinator's
approval. Lower priority, not proposed: AV1 fast `adapt.motion` (-0.17), VP9 (no tool clears
its rung), HEVC / VVC medium (all positive).

## 6. The adoption screens (2026-12-01, approved by the owner)

`nceval.quick` at d2ff46a62, draw 2026-12-01, both chips (score c8i / c8g; box spend about
$0.20 over all six arms; the PC crash at 07:42 interrupted the drivers, finished with `--resume`):

| arm | rung | clips | dJ | dCPU | score | verdict |
|---|---|---:|---:|---:|---:|---|
| `adapt.motion` + `adapt.refine` | H.264 veryfast | 16 | -0.04 % | +1.09 / +1.24 % | +0.34 / +0.39 | does not improve |
| | H.264 faster | 16 | +0.11 % | +1.05 / +0.92 % | +0.41 / +0.37 | does not improve |
| | H.264 fast | 16 | -0.10 % | +0.80 / +0.65 % | +0.12 / +0.08 | does not improve |
| `adapt.depth` + `motion` + `quarter` | AV2 faster | 60 | -0.33 % | -0.10 / +0.09 % | -0.35 [-0.55, -0.16] / -0.32 [-0.54, -0.11] | **IMPROVES**, landed 19234e6c7 |
| | AV2 fast | 16 | +0.07 % | -0.03 / +0.52 % | +0.07 / +0.17 | does not improve |
| without `adapt.motion`, `adapt.subpel` | AV1 faster | 16 | +1.21 % | -1.22 % | +0.69 / +0.69 | does not improve (both pay) |

The free proxy (section 3) got two of the three wrong: H.264 veryfast's motion gain (-0.91 %
PSNR-BD, -1.1 % user CPU on one box) did not hold in J with timed CPU, and at AV1 faster the
motion and subpel controllers are worth +1.2 % in J together, not a loss. PSNR-only BD on 150
frames with untimed CPU is not a reliable ranking for these tools; the next round should rank on
the fast loop (`--fast-loop`, timed, J) instead.

## 7. Parked: a λ-priced rule and `adapt.zero_bound` (2026-12-01, not built)

Owner direction, parked for landed gains first. The rule would replace the win-rate target with a
price: each band run records the J its work gained (cost without minus cost with, λ units) and a
deterministic work estimate, and the multiplier moves until the marginal J per unit of work equals
the rung's front slope k (`eval/configs/front_k.json`) times the frame's mean J per unit of work.
Section 4 is the case for it: depth, rank and motion sit at their bounds under win-rate targets.
`adapt.zero_bound` would sample band blocks of each codec's zero test (between 1x and the current
multiple of the exact bound), code them, and record J_lost = (D_skip - D_coded) - λ(R_coded - R_skip);
H.264 first, the one codec whose bound matters (free sweep 2026-12-01: dJ +0.4 % to +4.8 % across
1-2; HEVC and VVC within +-0.05 %).

Reference encoders (SVT-AV1 v4.3.0 source; x265 documentation only) have no such closed loop:
their gates are per-preset constants in RD-cost units (cost deviation %, `RDCOST` thresholds),
modulated per frame by QP and previous-frame statistics (reference skip share, co-located intra,
neighbour skip). So: price in λ units, start the band from a λ- or step-scaled bound, keep
sampling sparse and updates damped, and always measure against the best fixed value. A unit test
must show any scaling actually moves the gate (SVT computes its parent-path QP scaling and then
discards it, `enc_dec_process.c` around line 1655).

Open lead (moving-still, 2026-12-01): on six still-camera pool clips at medium, re-codes of cells
whose source has been still for 8+ frames take 11-19 % of the stream (H.264 11 %, HEVC and AV1
19 %) and remove under 1 % of those cells' error against the source; whether those bits pay later
(as references) was not measured. The noise skip does not catch them: on those clips its map is
untrusted (the camera-still gate reads the global model's corner peak, 0.49 samples on a tripod
clip) or its step gate or luma test rejects the block (diagnostic counts in the moving-still
worktree); the camera-gate fix is with the global-motion agent.
