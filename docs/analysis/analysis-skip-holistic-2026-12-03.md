# SUPERSEDED BY THE BUILD (predict-search, 2026-12-03): the analysis motion search and the fast skip as one whole

**Status: superseded.** The owner had the design built in the encoder (worktree
`predict-search`: free predictors, small refinement, trigger, coarse walk with the owner's
grow rule, centre ties, distance scaling), judged by real encodes. This document is the
offline record: read section 8 (the independent review and its answers) before any number
here. Hand-over to the build:
`~/nanocodec-data/scratch/analysis-design/handover-to-build.md`.

Design proposal for the owner, before any encoder change. Status: offline evidence, first
round. It goes to an independent clean-context review (coordinator) and then to the owner
before anything is built. Nothing here changes encoder behaviour.

**Read section 8 first.** The independent review
(`~/nanocodec-data/scratch/design-review/review-2026-12-03.md`) found that the conversion of
the analysis J into benchmark dJ does not hold, that the simulator under-charged its cost
and leaked today's camera vector, and that the held-out half was not held out for the
parameters. Every "J vs today" in sections 2-6 is ANALYSIS J, not a benchmark result.

**The earlier caveat: sections 2-3's policy results are OPEN-LOOP** (a policy's left /
top / top-right predictors are today's vectors, which today paid ~21.7 positions a block to
find; with only zero / co-located / camera every policy is far worse than today, +19 to +37 %
J). They are an upper bound until the closed-loop replay (section 6) says otherwise.

## 0. Data, tools, units

| What | Where | Reproduce |
|---|---|---|
| Records: H.264 medium, rung 800, 30 frames, all 162 graded dev clips; per macroblock the analysis path, gated scene SAD, today's 16x16 vector and SAD | `~/nanocodec-data/worktrees/skip-analysis/remote-out/mv-pool/*.npz` | `tools/dev/mv_range.py record` (skip-analysis branch) |
| Oracle: every 4th inter frame (7 a clip, 1,134 frames, 2.95 M 16x16 blocks), exhaustive whole-sample search +-128 x +-64 per frame of distance against the reconstruction; SAD at 8 free candidates; best SAD within radius 0..128 of each | `.../mv-pool/*.oracle.npz` (now in `/mldata/nanocodec-datasets/mv-oracle-2026-12-03/oracle`) | `tools/dev/mv_range.py oracle` |
| Skip-test records, H.264, test off / on / shipped, veryfast..slow, rungs 300 and 800, 162 clips | `.../remote-out/pool-{off,on,ship}` | `tools/dev/fit_gate.py record --decision static` |
| This proposal's model | `tools/dev/me_policy.py classes|sweep|confusion DIR [--workers 16]`, test `eval/tests/test_me_policy.py`; outputs `~/nanocodec-data/scratch/analysis-design/me-policy-out/{sweep.json,classes.txt,confusion-*.txt}` | build box, 81 s |

- **Positions**: one 16x16 whole-sample SAD over all rows (256 absolute differences). Today's
  superblock search shares one 64x64 even-row position among its sixteen 16x16s: 0.5 a block.
  `IR_PER_POSITION` = 38 Ir is an estimate from the 2026-12-03 ME profile (engine-cpu.md "ME
  kernels"), not calibrated.
- **J** = SAD + sqrt(lambda) x bits; H.264 mvd bins against the median of left, top,
  top-right; sqrt(lambda) 14.7 (median lambda 217 of the H.264 medium rung-800 records).
- **Classes (oracle)**: a window is *enough* when within max(2 %, 16) of the oracle's best.
  *static*: zero is enough. *smooth*: not static, some free predictor (co-located, camera,
  left, top, top-right, median; not today's) enough within +-2. *complex*: the rest.
- **Cadence** (H.264 medium's adaptive layers): `d1` flat base, distance 1 (71 % of blocks);
  `d4` base of a three-layer period, distance 4 (23 %); `d2/top`, `d1/top` the upper layers.
- **Today at veryfast** is emulated from medium's records (veryfast's zero gates re-applied
  to the recorded gated scene SAD; the smaller HME range not modelled): it flatters veryfast.

## 1. As-is (`me_policy.py classes`)

| class / cadence | area | positions veryfast / medium | J over oracle (medium) | SAD over oracle | miss | best vector > 16 px |
|---|---|---|---|---|---|---|
| static | 30.9 % | 4.1 / 16.6 (63 % on the hierarchical path) | +1.95 % | +0.4 % | 2.6 % | 10.7 % (flat) |
| smooth | 34.7 % | 12.4 / 24.6 | +6.4 % | +4.3 % | 31.7 % | 15.6 % |
| complex | 34.4 % | 11.0 / 23.4 | +28.0 % | +47 % | 98 % | 80 % |
| all, d1 | | 7.7 / 20.0 | +10.0 % | +11.6 % | 39 % | 30 % |
| all, d4 | | 13.1 / 25.3 | +17.8 % | +22.5 % | 61 % | 54 % |
| all, d1/top, d2/top | | 11.0 / 24.8, 12.6 / 25.6 | +6.8, +9.8 % | | 46, 52 % | |

- Overspend: static and smooth blocks get 16-25 positions each, mostly the full hierarchical
  search.
- Underspend: complex blocks and long reference distance (d4: 61 % miss; windows are not
  scaled with distance).
- Thin: part of "complex" is the exhaustive search fitting noise (section 6 separates it).
- 64x64: today's HME vector SAD +10.0 % over the 64x64 oracle, 48.5 % of superblocks miss.

## 2. The design: one mechanism

**(1) Order.** Per 16x16, the first step of the analysis is the free stage: SADs of the free
predictors (zero = pre-analysis' SAD, already paid; co-located last frame scaled to this
distance; camera; left, top, top-right), best p*. Zero best is the static check; the skip
test's "free comparison" reuses these SADs. Blocks that pass are never searched, so a
static or smooth block avoids both the search and the coding-time decision. 32/64/128 blocks
are assembled from 16x16s that pass at the same vector (owner's rule).

**(2) Range sizing.** Dense refinement r0 around p*, then a recovery ladder; settings monotone
along the ladder: veryfast r0 0, recovery straight to the wide search, trigger 1.5; medium r0
0, +-2 then wide, trigger 1.25; slow r0 1, +-4 then wide, trigger 1.25. Distance scaling and a
deeper walk for complex blocks on slow rungs: section 6.

**(3) Predict, then recover.** Trigger: refined SAD > trigger x expected SAD (median of the
neighbours' SADs, floor 4 per sample). Recovery: the owner's walk (section 6), then the wide
search. Worst case bounded by today's cost plus the free stage; recovery fires on 5-8 % of
blocks. Confusion of the free prediction against the oracle (% of area [J at the prediction
over the oracle]), `confusion --trigger 1.25`:

| oracle \ predicted | static | smooth | complex |
|---|---|---|---|
| static | 30.9 [+1.6] | 0 | 0 |
| smooth | 4.9 [+14.8] | 25.5 [+6.3] | 4.3 [+9.1] |
| complex | 10.0 [+29] | 21.2 [+26] | 3.2 [+45] |

Static recall is 100 %, but a third of predicted-static area is not static: the trigger must
apply there too. Complex is poorly identified by free evidence (3.2 of 34.4 points).

**(4) Integration with skip, refinement and future reuse.** One cost: D x (1 + R) + lambda x
bits, R from the engine's existing models:
- `reuse.rs` (per 8x8 cell, inter frames, one row of cells measured a frame): the cell's
  coded error against its target (restore level or inter-level expectation) and spread; R =
  still run length (still r frames: r more), capped at the next key; price lambda / (1 + R).
  Off at H.264 veryfast (`persist.reuse = 0`).
- `layer_propagation.rs` (T0 frames): per block, the forecast reuse share from the previous
  period, behind the T0 QP offsets.
- Top-layer (disposable) frames: R = 0.
- "Fully refined" = `reuse.rs`'s refine gate false for the cell (error within target +
  spread). Static skip only on fully refined cells; the same statistic of the reference block
  gates smooth skip and the search depth. Fast variant: accept after the free stage (no
  reconstruction write on disposable frames where the codec allows it); quality variant:
  sub-pel refinement around the skip vector.

**The static predicate (one definition, shared with the gate-proof agent's work; owner's
"fully refined").** static(block) = the zero vector's RD cost is within 2 SAD-lambda bits of
the best vector's AND the reference's coded MSE at the block is <= step^2 / 12 of the
current frame (coding at this step would not improve it). Gate-time estimate: never static
where that reference bound fails; else static where (zero SAD per sample against the
reconstruction - sqrt(2/pi) x the reference's RMS coded error) / step < t (`refined` in
`eval/nceval/gate_forms.py` on main; first table
`~/nanocodec-data/scratch/planner-fit/gate-r800.txt`). The static check of this design, the
skip accept on static blocks and the refinement path all read this one predicate. Note for
this proposal's own tables: its "static" oracle class (section 0) is the weaker zero-good
part only (zero within max(2 %, 16) SAD of the best); its static shares are therefore an
upper bound on the predicate's (rung 800, H.264: the predicate's gate calls 3-11 % of blocks
static at 0.1-0.3 % RD loss, against 31 % zero-good area here).

**(5) Offline evidence, open-loop** (`me_policy.py sweep`, whole pool): compute vs J over the
oracle.

| point | positions | J over oracle |
|---|---|---|
| today veryfast (emulated) | 9.36 | +13.75 % |
| policy veryfast `r0/R0/t1.5/f4/S` | 3.96 | +12.15 % |
| today medium | 21.72 | +12.35 % |
| policy medium `r0/R2/t1.25/f4/S` | 7.03 | +11.10 % |
| policy slow `r1/R4/t1.25/f4/S` | 18.61 | +9.96 % |
| temporal predictors only, `r0/R2/t1.25/f4/T` | 9.16 | +19.12 % |

Per class (medium policy against today medium): J better in every content class but texture
(+0.33 %). Per clip: 30 of 162 worse at medium (worst +2.1 %: pool_dancers, a bdd lowlight
clip), 76 of 162 at veryfast (worst +3.0 %), pooled better. Estimated saving: ~2.0 M Ir per
720p frame at medium, 0.74 M at veryfast.

## 3. Refinement split and propagation (H.264 skip-test records)

- Fully refined vs not (`tools/dev/skip_refined.py RECORDS --preset veryfast,medium`, needs the skip-analysis branch's `fit_gate`/`skip_model`): at veryfast the new form's extra
  accepts are 19.8 % of area: 19.0 % blocks the full path itself codes residual-free (no
  first-order change), 0.8 % not, carrying all of the first-order loss; medium 18.9 / 0.6 %.
  Restricting to fully refined keeps ~96 % of the accepted area. Whether `reuse.rs`'s causal
  state finds the 0.8 % is untested (needs dump R2).
- Propagation vs real per-clip on/off dJ (veryfast, no darklight): first-order r 0.20,
  `reuse.rs`'s run-length rule 0.30, frames-left proxy (a = 0.5) 0.52 but over-predicting the
  mean 4x; darklight -16..-69 predicted against -18 measured. The refresh variant and other
  rungs: data agent (R1, in `skip_model`).

## 4. Replaces, build order, risks

- Deleted (8): the three zero-vector gates; the quarter-level HME as the default path; level
  1; the fixed full-pel window; the window exit and its four shifts; the zero-gate shifts and
  network terms; mixed-motion and quadrant positions (the neighbour predictors subsume them);
  the per-preset `analysis.*` window/range parameters. New (1): the trigger, which reuses the
  neighbour SADs. Stays: pre-analysis, the fields, the skip test v1, `reuse.rs`,
  `layer_propagation`.
- Build order: closed-loop replay; distance scaling; 8/32/64 evidence; independent review;
  owner; build; the 3-minute whole-pool real-encode check before any screen.
- Risks: open-loop predictors; veryfast emulated; H.264 medium only; Ir calibration estimated.

## 5. Data requested (R1-R5, via the coordinator)

R1 propagation-aware `skip_model`; R2 `reuse.rs` / `layer_propagation` per-cell state in the
label dump and test-off records with `persist.reuse = 1`; R3 `mv_range` records + oracle at
veryfast and slow; R4 oracle at 8x8 and 32x32; R5 HEVC fast and AV1 veryfast skip/merge
vectors per block.

## 6. Closed loop, recovery, distance, block sizes (whole pool)

Tool: `tools/dev/me_closed_loop.py run` (GPU, one host thread; inputs default to the dataset
`/mldata/nanocodec-datasets/mv-oracle-2026-12-03`), tables `... report RUN.json`. Output of
this section: `~/nanocodec-data/scratch/analysis-design/cl-pool.json` (162 clips, every inter
frame, 4,698 frames).

**What the replay is.** Per frame, the 8x8 whole-sample SAD of every position within +-96 x
+-48 luma against the reconstruction (the dataset's reconstructions, identical to the
oracle's) is computed once; 16x16/32x32/64x64 SADs are its sums. Blocks are decided in
dependency order (anti-diagonal waves): the spatial predictors and the vector predictor are
the policy's OWN left/top/top-right results; the co-located predictor is the policy's OWN
field of the previous inter frame scaled to the distance (closed in space and time); a block
that falls back to today's search hands today's vector on. The search prices vector bits
(J = SAD + sqrt(lambda) x H.264 mvd bins against the policy's own median predictor):
without it the closed loop drifts to noise vectors (first smoke: the slow policy +8 % J
against today). Controls without pricing are reported. Limits: today's vectors are the
recorded H.264 medium ones (today at veryfast is only costed, not re-searched); vectors past
+-96 x +-48 are clamped (blocks where today's vector lies outside are left out of the scores:
`outside` lines); whole samples only; the analysis J is not the benchmark's J (calibration
pair scheduled: section 7).

### 6.1 Closed-loop results, pooled (positions a 16x16, J over the bit-priced oracle in the
window, J against today)

| point | positions | J over oracle | J vs today | fell back to today's search |
|---|---|---|---|---|
| today (H.264 medium vectors) | 21.55 (veryfast gates: 8.98) | +11.06 % | 0 | |
| `vf` (free stage, fallback on the trigger 1.5) | 2.76 | +8.41 % | -2.38 % | 5.0 % |
| `med-walk` (+ descent walk 4 on the trigger 1.25) | 4.82 | +5.85 % | -4.69 % | 7.7 % |
| `slow-walk` (refine r1, walk 8) | 13.05 | +3.65 % | -6.67 % | 8.1 % |
| `med-walk-unpriced` (control, SAD-only search) | 4.95 | +8.67 % | -2.15 % | 7.4 % |
| `slow-walk-unpriced` (control) | 14.06 | +10.37 % | -0.62 % | 7.7 % |
| `med-walk-nofb` (walk is the only recovery) | 2.79 | +8.10 % | -2.66 % | 0 |
| `slow-walk-nofb` | 10.94 | +4.81 % | -5.63 % | 0 |

- The open-loop picture survives the closed loop. Of the medium gain, about half is bit
  pricing and half the structure (unpriced control -2.15 % at 4.95 positions); at slow the
  unpriced refinement drifts to noise vectors (-0.6 %).
- Final-step walk against square window: walk 4.82 positions / -4.69 %, square +-2 6.03 /
  -3.82 % (medium); slow 13.05 / -6.67 % against 18.60 / -5.85 %. The walk in the direction
  of motion ("line") behaves like the descent walk. NOTE: the owner's walk is a coarse-space
  tile walk (6.3-6.4), not this final-step walk.
- **Owner question 3, final-step form:** the walk as the only recovery is measurably worse
  than keeping today's search as the last rung, and much worse on bodycam: `med-walk-nofb`
  is worse than today on 32 clips, bodycam class +6.9 % (worst +19.2 %,
  pool_external_antare_intruder_bwc); `med-walk` (today's search on 7.7 % of blocks) is
  worse on 4 clips, worst +0.72 %. The coarse-space walk is the form that could replace
  today's search: 6.4.

Per content class (J against today / positions as a share of today's):

| policy | bodycam | crowd | drone | lowlight | pan | static | texture | videocall |
|---|---|---|---|---|---|---|---|---|
| vf | +1.04 / 26 % | -1.01 / 13 % | -1.69 / 3 % | -6.03 / 9 % | -3.94 / 15 % | -1.95 / 6 % | +2.62 / 19 % | -5.00 / 14 % |
| med-walk | -4.31 / 42 % | -2.91 / 24 % | -2.13 / 8 % | -8.02 / 14 % | -6.76 / 26 % | -2.73 / 13 % | -0.35 / 42 % | -7.44 / 20 % |
| slow-walk | -7.92 / 78 % | -4.69 / 60 % | -2.34 / 60 % | -10.29 / 57 % | -8.72 / 64 % | -3.32 / 59 % | -2.96 / 78 % | -10.22 / 53 % |
| med-walk-nofb | +6.92 / 27 % | -1.28 / 13 % | +0.52 / 3 % | -5.71 / 8 % | -5.64 / 15 % | -2.54 / 6 % | +0.78 / 23 % | -5.13 / 14 % |

(`report RUN.json --worst vf,med-walk,slow-walk,med-walk-nofb`.)

Worst clips: `vf` worse than today on 33 clips (worst +3.8 %, a videocall clip and bodycam);
`med-walk` on 4 (worst +0.72 %); `slow-walk` on none.

### 6.2 Cadence (J against today)

| frames | today positions / J over oracle | vf | med-walk | med-walk-scaled | slow-walk |
|---|---|---|---|---|---|
| d1 base | 19.95 / +10.3 % | 2.24 / -3.04 % | 4.03 / -5.12 % | | 12.21 / -6.81 % |
| d1 top (disposable) | 24.60 / +10.7 % | | 6.01 / -4.39 % | | 14.31 / -6.34 % |
| d2 | 25.12 / +12.4 % | 3.84 / -1.41 % | 6.43 / -4.14 % | | 14.79 / -6.73 % |
| d4 | 25.35 / +15.1 % | 4.55 / +0.96 % | 7.59 / -3.15 % | 8.12 / -3.74 % | 15.94 / -6.42 % |

At distance 4 the cheapest point is worse than today (+0.96 %); scaling the final-step walk
with distance buys 0.6 points for 0.5 positions there; scaling the square window costs
158 positions for 1 point (not worth it).

### 6.3 The front, fitted half and held-out half

Clips split by a fixed hash of their name (64 fitted, 98 held out). The front (lower
envelope over policies of positions against J vs today) is chosen on the fitted half and read
on both:

| point on the fitted front | fitted: positions / J | held out: positions / J |
|---|---|---|
| vf | 3.04 / -2.96 % | 2.56 / -1.93 % |
| med-walk-nofb | 3.06 / -3.18 % | 2.59 / -2.26 % |
| vf-line | 3.41 / -3.70 % | 2.89 / -2.30 % |
| med-walk | 5.31 / -5.49 % | 4.47 / -4.05 % |
| med-walk-scaled | 5.37 / -5.56 % | 4.52 / -4.14 % |
| slow-walk-nofb | 11.23 / -6.34 % | 10.74 / -5.07 % |
| slow-walk | 13.58 / -7.52 % | 12.68 / -6.00 % |
| slow-square-scaled | 33.05 / -7.55 % | 28.19 / -6.07 % |

The held-out half reproduces the order and the front (its own front: the same policies);
the gains are about a point smaller there. Distance-4 frames: the same front, from +0.7 %
(vf) to -6.8 % (slow-walk, 15.3 positions) on the held half. Beyond ~13 positions the
square windows flatten (-6.0 % at 13 -> -6.1 % at 28): the upward family (deeper and
repeated walks, every predictor refined, a second pass) tests whether anything else buys
more there (6.5: not run, superseded by the build).

### 6.4 The owner's coarse-space walk: does the first window point the right way?

The owner's walk is in the coarse space: start with a small coarse window around the centre;
when the minimum is on its edge, add the adjacent coarse block on that side, search it,
repeat; then refine as usual. The question first: does the first window point the right way?

Tool: `tools/dev/coarse_walk.py run` (whole pool, 162 clips, 1,134 oracle frames), table
`python3 tools/dev/coarse_walk.py report ~/nanocodec-data/scratch/analysis-design/coarse2.json`.
Coarse level = source downscaled twice by 2x2 rounded means against the reference frame's
source at the same level (as the HME). Wide answer = the minimum over +-128d x +-64d luma.
Outside = the wide minimum beats the first window's by more than max(2 %, 1 per sample).
Ties go to the position nearest the window centre: the raster-order first minimum (what the
encoder's scans keep) put a flat block's minimum in the top-left corner and faked left and
top edge minima (per-side likelihood ratios L 15 against R 61 before the fix). Superblock
level (64x64 = a 16x16 coarse block):

| first window | geometric edge share | edge given outside | edge given inside | right of 4 (best baseline) | LR left / right | LR top / bottom | outside |
|---|---|---|---|---|---|---|---|
| 3x3 ring | 89 % | 93 % | 29 % | 72 % (38) | 6.6 / 6.4 | 7.1 / 7.5 | 7.5 % |
| 9x3 | 74 % | 88 % | 20 % | 69 % (39) | 40 / 36 | 7.1 / 7.2 | 5.1 % |
| 9x5 | 53 % | 76 % | 7.0 % | 63 % (37) | 38 / 35 | 20 / 18 | 3.7 % |
| 13x5 | 49 % | 73 % | 6.5 % | 61 % (37) | 48 / 45 | 20 / 18 | 3.2 % |
| 17x5 | 47 % | 73 % | 6.4 % | 63 % (40) | 60 / 56 | 20 / 18 | 3.0 % |
| 17x7 | 37 % | 63 % | 3.6 % | 53 % (33) | 56 / 57 | 32 / 28 | 2.4 % |
| today 33x9 | 27 % | 53 % | 2.4 % | 51 % (41) | 108 / 82 | 40 / 34 | 1.7 % |

Baselines for right-of-4: uniform 25 %; "always the most common true side" 29-41 %; "the side
a uniformly placed minimum indicates" 31-37 %. Rules: a corner is on both edges; right-of-4
compares the dominant axis of the true overshoot (normalised by the half-size); the minimum's
side has a dead zone of a third of the half-size per axis. LR = P(minimum on edge s | best
outside on side s) / P(minimum on edge s | best inside).

- The signal is real at small windows: 26-35 points over the best baseline (9x3 69 against
  39); 9 points at 33x9. By distance, d1 lifts 30-35 points (9x3 81 against 46), d4 only
  15-23 (58 against 35). By class (9x3): bodycam 79 %, pan 73, videocall 73, crowd 65,
  static 61, lowlight 52, texture 40 (geometry 33: no signal).
- Left/right edge minima are strong evidence at every window (LR 35-60); top/bottom edge
  minima of a 3-row window are weak (LR 7, as a 3x3 ring), moderate at 5 rows (about 20) and
  7 rows (about 30). For 9x3 only horizontal decisions are meaningful (the owner's
  suspicion).
- Rule E (extend before refining whenever the minimum is on an edge): precision 19 % (9x3),
  29 % (9x5), 26 % (17x5), 30 % (17x7): NOT "always". Taller windows cut false alarms
  (20 -> 7 -> 3.6 %) but also miss more outside bests (88 -> 76 -> 63 %). Extensions are
  cheap (27 coarse positions a 9x3 tile), so the order is decided on the front (6.5).
- Extensions, coarse positions a superblock (all superblocks) / coverage of the wide answer
  (inside, or reached when outside) / led away (outside, walk stopped short):

| scheme | positions | coverage | reached when outside | led away |
|---|---|---|---|---|
| 9x3 + symmetric tile walk | 34.7 | 97.7 % | 55 % | 34 % |
| 9x3 + the owner's grow (rows at top/bottom, a 9-wide block at left/right) | 32.9 | 97.9 % | 60 % (d1 75, d4 44) | 29 % |
| 9x5 + grow | 49.4 | 98.1 % | 49 % | 27 % |
| 17x5 + walk | 93.6 | 98.4 % | 47 % | 26 % |
| today 33x9 window | 297 | 98.3 % | | |
| today 33x9 + walk | 308 | 98.9 % | 34 % | 19 % |

  Growing rows adaptively is cheaper than starting at 5 rows at about the same coverage
  (32.9 against 49.4 positions). Texture stays the failure case (reached about 16 %, led away
  about 60 %).
- 16x16 (4x4 coarse blocks): direction is barely above chance (right of 4 about 41 %): the
  walk belongs to the superblock level.

### 6.5 Hierarchical variants and the upward family in the closed loop

`me_hier.py` emulates the hierarchical search per superblock (coarse window + optional walk,
full-pel 8x3 around the coarse vector, each 16x16 keeps its best; half level charged, not
credited; neighbour-superblock predictors, quadrants and mixed motion not modelled: on
pan_jaad_0117 the emulated 33x9 is +3.3 % analysis J against the recorded today, so the
variants are compared with each other). Variants: today's 33x9 with raster ties and with
centre ties; 9x3, 9x5, 17x5 + tile walk; 9x3 + grow; each alone and as the last rung of vf,
med-walk and slow-walk; and an oracle selector (per block the variant with the lowest J, at
its cost). Runtime about 6 s a frame (one GPU job, one host thread): it runs on the 44-clip
stratified subset (22 fitted, 22 held out, every class; `subset.txt`), about 2 h.
Not run: stopped at the change of plan (the review's cost fixes came first; the build now answers it with real encodes).

### 6.6 Block sizes

32x32 and 64x64 are the sums of their 16x16s at one vector; per policy the best of its
children's vectors at the larger size against the oracle at that size (`report`, lines
`32x32` / `64x64`). 8x8 waits for R4.

### 6.7 Noise against real misses (complex class)

Of today's complex blocks 94.4 % miss the oracle in SAD but 76.8 % in bit-priced J: 21 % of
complex blocks (12 % of all) are the exhaustive search fitting noise, not misses. Static
blocks: 2.6 % SAD misses, 12.5 % J misses (today picks noise vectors that cost bits).

## 7. Calibration: analysis J against the benchmark's dJ

Pair: main against main with `analysis.hme_range_x=4 analysis.hme_range_y=1
analysis.window_half_width=1 analysis.mixed_motion=0 analysis.quadrant_min_sad_per_pixel=0`,
H.264 medium. Benchmark: whole-pool real encodes (171 clips, 150 frames), dJ +3.25 %
[+2.51, +3.98]. Offline: `tools/dev/me_calibrate.py` on the dataset's `records/` (base) and
`records-narrow/` (arm), each against its own reconstruction, 162 clips, 30 frames.

| group | clips | analysis dJ | benchmark dJ | factor | Pearson r (per clip) |
|---|---|---|---|---|---|
| pooled | 162 | +3.17 % | +3.29 % | 1.04 | 0.79 |
| bodycam | 11 | +23.69 | +14.50 | 0.61 | 0.89 |
| crowd | 29 | +4.25 | +3.10 | 0.73 | 0.62 |
| videocall | 30 | +1.87 | +1.88 | 1.01 | 0.67 |
| pan | 29 | +1.53 | +2.94 | 1.92 | 0.59 |
| texture | 7 | +3.59 | +2.28 | 0.64 | 0.35 |
| drone | 5 | +1.79 | +7.40 | 4.13 | 0.60 |
| lowlight | 19 | +0.82 | +2.43 | 2.95 | -0.11 |
| static | 32 | -0.66 | +1.35 | n/a | -0.01 |

- Pooled, one point of analysis J is about one point of benchmark dJ (factor 1.04, r 0.79):
  the offline front reads roughly in benchmark terms. Per class it does not: bodycam and
  crowd convert at 0.6-0.7, pan at 1.9; static and lowlight show a benchmark loss the
  analysis J does not see.
- Not clean: the base records are a5377117b while the pool_ab base is main 4607a5a09 (the
  arm records are 4607a5a09), so the analysis dJ also carries main's own changes since
  a5377117b; static and lowlight, where the narrowed search should change little, are where
  that shows. Fix: one `mv_range.py record` of plain main 4607a5a09 (`records-main/`,
  `recon-main/`). The 150-frame benchmark against 30-frame records is a second difference.
- dCPU of the pair is owed; it checks the 38 Ir a position estimate.

## 8. Response to the independent review (2026-12-03)

Review: `~/nanocodec-data/scratch/design-review/review-2026-12-03.md` (re-ran 6.1-6.3 from
the saved JSON; the numbers reproduce). I agree with its findings; each is answered with
the fix or with the evidence that is still missing.

**F1, the conversion to benchmark terms: agreed, withdrawn.** "Factor 1.04" was a ratio of
means. On the same file the OLS slope is 0.46 with intercept +1.8 % (0.26 without bodycam),
r 0.34 for |analysis dJ| < 5 %, and 78 % of the 59 clips the analysis J calls better are
worse in the benchmark. The pair only tests narrowing (a loss) and never bit pricing, which
the coding-time decision already does around its seeds (`decision/refine.rs`). So the
claimed -2.4 / -4.7 / -6.7 % are analysis-J figures with no established benchmark meaning.
Done: `me_calibrate.py` now reports slope, intercept, Pearson, Spearman and sign agreement,
and is re-run on the clean pair (records-main/ against records-narrow/, both main
4607a5a09): the clean-pair table below (it confirms the review). Still needed: a pair in the GAIN direction on one base build;
no existing parameter adds bit pricing or the free predictors, so that pair is the additive
real-encode candidate below; the only existing gain-direction switch is widening a cheap
rung's search to medium's (H.264 veryfast: `analysis.hme_range_x=16
analysis.window_half_width=4 analysis.mixed_motion=1`), which calibrates search reach, not
pricing.

**F2, the CPU side: agreed, fixed in the simulator, re-run.** (`87914c7af`)
- The zero vector's SAD against the reconstruction is now charged one position a block
  (pre-analysis' zero SAD is a half-level scene SAD, `zero_sads.rs`).
- A fallback is charged per 64x64 superblock: a superblock with any block falling back pays
  the whole superblock search once (`per_superblock_fallback`, tested).
- Still not charged: control (dedup, medians, wavefront), scattered per-16x16 SADs against
  today's batched grid kernel. These need an implementation's instruction count; the
  simulator cannot give them.
- The analysis search is about 3.5 M of 100 M Ir a 720p medium frame: whatever the policy,
  the search alone is a 1-2 % CPU lever. The brief's speed-up on static and smooth content
  must come from the skip integration (the coding-time decision avoided), which has no
  measurement yet.
Re-run (`cl-pool-v2.json`, corrected charges): stopped unfinished at the owner's change of
plan (the design is being built in the encoder, worktree `predict-search`); no corrected
figures exist. The fixes stand in the tool.

**F3, leaks: fixed.** The camera predictor is now the median of the policy's own previous
field, scaled (`87914c7af`). The fallback still hands on today's recorded medium vector at
every rung: at veryfast that flatters the fallback (stated; a veryfast record would fix it).

**F4, the held-out half: agreed.** Triggers, floors and radii were chosen on the whole pool.
Fix: thresholds are re-chosen on the fitted half only (fixed hash split) and every figure is
read on the held half: not done (stopped with the rerun).

**F5, the rung mapping: agreed, withdrawn.** The vf / med-walk / slow-walk ladder was hand
placed. With no trustworthy conversion the rung score cannot be computed; no rung mapping is
claimed until real encodes give dJ and dCPU.

**F6, distance 4, texture, bodycam: agreed** (the cheapest point is worse there; the
walk-only recovery is unsafe on bodycam).

**F7-F9: agreed** (the policy's objective matches the scoring metric; only 16x16 is
decided; no non-H.264 candidate semantics; the coarse walk has direction evidence but no RD
result yet).

**F10, skip integration and "fully refined": agreed, not established.** The shared static
predicate (2(4)) is now defined with the gate-proof agent; its gate-time form exists on main
(`gate_forms.py`); its use in the skip and refinement decisions, and the reuse weighting, are
not yet tested (R2 is still needed for the refinement state).

**The reviewer's first build (c): I agree it is the right first build**, with these details:
1. Additive: the free predictors (co-located own field scaled to the distance; left, top,
   top-right 16x16 results; zero) as extra full-pel candidates beside today's search, at
   every rung; nothing deleted.
2. Today's hierarchical search skipped on a superblock only when EVERY 16x16 of it passes the
   trigger (refined SAD within `trigger` x the median of its neighbours' SADs, floor per
   sample), so no isolated fallback exists and the saving is a whole superblock's HME.
3. Bit pricing of the analysis's choice behind its own switch, screened separately.
4. Judged by whole-pool real encodes (dJ and dCPU from the same encodes) at H.264 veryfast,
   medium, slow, rungs 300 and 800, with distance-4 frames, bodycam, texture and pan
   reported separately; then HEVC and AV1 medium. Its results are also the gain-direction
   calibration of this simulator.
The coarse-space walk, the deletions and the skip integration wait for it.

### 8.1 Calibration on the clean pair

`tools/dev/me_calibrate.py records-main records-narrow --base-recon recon-main` against the
pool_ab per-clip dJ (H.264 medium, 162 clips; result
`~/nanocodec-data/scratch/analysis-design/calibrate-clean.json`):

| group | clips | analysis dJ | benchmark dJ | ratio of means | OLS slope | intercept | r | Spearman | same sign |
|---|---|---|---|---|---|---|---|---|---|
| pooled | 162 | +3.46 | +3.29 | 0.95 | 0.47 | +1.66 | 0.79 | 0.55 | 69 % |
| bodycam | 11 | +23.8 | +14.5 | 0.61 | 0.68 | -1.70 | 0.89 | 0.94 | 100 % |
| crowd | 29 | +4.72 | +3.10 | 0.66 | 0.19 | +2.19 | 0.60 | 0.68 | 83 % |
| pan | 29 | +2.16 | +2.94 | 1.36 | 0.40 | +2.08 | 0.62 | 0.55 | 69 % |
| videocall | 30 | +1.59 | +1.88 | 1.18 | 0.32 | +1.38 | 0.65 | 0.38 | 67 % |
| texture | 7 | +3.56 | +2.28 | 0.64 | 0.19 | +1.59 | 0.30 | 0.32 | 100 % |
| lowlight | 19 | +0.51 | +2.43 | 4.8 | -0.07 | +2.47 | -0.13 | -0.03 | 47 % |
| static | 32 | +0.18 | +1.35 | 7.7 | 0.31 | +1.29 | 0.24 | 0.40 | 50 % |
| drone | 5 | +2.21 | +7.40 | 3.4 | 1.18 | +4.79 | 0.51 | 0.90 | 100 % |
| |analysis| < 5 % | 121 | | | | 0.37 | | 0.32 | 0.43 | |

Same build on both sides now, and the picture holds: a slope near 0.5 with an intercept of
+1.7 % (the narrowed search loses ~1.7 % in the benchmark even where the analysis J barely
moves: on static and lowlight the analysis J does not see the loss at all), weak agreement
for small changes. Analysis J ranks large losses (bodycam) well and says little about small
changes. Only real encodes convert; this pair is the loss direction only.
