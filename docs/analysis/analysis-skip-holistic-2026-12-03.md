# DRAFT - NOT REVIEWED: the analysis motion search and the fast skip as one whole, 2026-12-03

Design proposal for the owner, before any encoder change. Status: offline evidence, first
round. It goes to an independent clean-context review (coordinator) and then to the owner
before anything is built. Nothing here changes encoder behaviour.

**The main caveat first: sections 2-3's policy results are OPEN-LOOP** (a policy's left /
top / top-right predictors are today's vectors, which today paid ~21.7 positions a block to
find; with only zero / co-located / camera every policy is far worse than today, +19 to +37 %
J). They are an upper bound until the closed-loop replay (section 6) says otherwise.

## 0. Data, tools, units

| What | Where | Reproduce |
|---|---|---|
| Records: H.264 medium, rung 800, 30 frames, all 162 graded dev clips; per macroblock the analysis path, gated scene SAD, today's 16x16 vector and SAD | `~/nanocodec-data/worktrees/skip-analysis/remote-out/mv-pool/*.npz` | `tools/dev/mv_range.py record` (skip-analysis branch) |
| Oracle: every 4th inter frame (7 a clip, 1,134 frames, 2.95 M 16x16 blocks), exhaustive whole-sample search +-128 x +-64 per frame of distance against the reconstruction; SAD at 8 free candidates; best SAD within radius 0..128 of each | `.../mv-pool/*.oracle.npz` (copy: `~/nanocodec-data/scratch/analysis-design/oracle`) | `tools/dev/mv_range.py oracle` |
| Skip-test records, H.264, test off / on / shipped, veryfast..slow, rungs 300 and 800, 162 clips | `.../remote-out/pool-{off,on,ship}` | `tools/dev/fit_gate.py record --decision static` |
| This proposal's model | `tools/dev/me_policy.py classes|sweep|confusion DIR [--workers 16]`, test `eval/tests/test_me_policy.py`; outputs `remote-out/{sweep.json,classes.txt,confusion-*.txt}` in this worktree | build box, 81 s |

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

## 6. Closed loop, distance scaling, walks, block sizes

(in progress)
