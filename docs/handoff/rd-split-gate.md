# A cheap gate for the RD partition search (rd-gate, 2026-11-21)

Branch `rd-gate` (worktree `~/nanocodec-data/worktrees/rd-gate`); scratch, dumps, logs and
scripts in `~/nanocodec-data/work/rd-gate/` (README there: how to make the per-node dump).
Question: can a cheap rule pick the nodes the RD partition search (`planner.rd_split`,
`nc-encoder/src/rd_split.rs`) trials, so the search reaches the Default presets?

## Diagnostic: which nodes the search changes (branch `rd-gate-diag`, not landed)

Per trialled node (more than one candidate): the planned candidate's coded cost, the
winner's, the area the alternatives coded, and cheap features (the planner's margin,
the motion search's whole/split SADs and the quarters' vector spread, source energy,
static and still cells, the planned leaf's variance, after the planned coding the
children's split pattern, skips, coded vectors, intra and second-reference use, and,
from the final partitions, the left/above neighbours' and the co-located (last frame)
leaf sizes). HEVC, VVC, AV1 x Default and Slow (each with `planner.rd_split` 1), the six
quick clips x 2 QPs (HEVC 28/36, VVC 30/38, AV1 100/180), 20 frames: 1.16 M nodes.

- The gain is concentrated: ranked by an oracle (gain per coded area), 10 % of the
  alternatives' area holds 63-77 % of the coded-cost gain, 20 % holds 84-92 %.
- Cheap features barely see it. Per feature the change rate moves (planned split that
  the leaf beats: 71 % where the children's coded vectors are identical, 25 % where they
  spread), but the gain per area stays flat (0.8-1.4x the mean) across the planner's
  margin (as the margin-gate dump found: change rate flat 21-31 %), the vector spread,
  the split-SAD ratio, the children's skip share, energy and static cells. A regression
  tree on all of them (leave-one-clip-out) kept 32-56 % of the gain at 30 % of the area.
- The one strong feature: **the neighbours' and co-located leaf sizes relative to the
  node**. A lookup on (planned kind, size, neighbour level, co-located level) fitted
  leave-one-clip-out keeps 49-65 % of the gain at 30 % of the area, 63-76 % at 40 %,
  70-83 % at 50 % (in-sample 57-72 / 68-80 / 77-86 %); margin and coded-vector spread add
  nothing on top. As a two-threshold rule: a planned split tries the leaf where
  `nb + co >= M`, a planned leaf tries the split where `min(nb, co) <= D` (levels relative
  to the node, clamped to +-2; unknown counts as the node's size). M = D = -1 keeps 80-83 %
  of the coded-cost gain at 52-60 % of the trialled area on the Default presets (74-82 % at
  48-54 % on Slow); M = 0, D = -1 52-55 % at 25-32 %.
- Key frames: on five long clips (720 f, 10 s keys, CBR 100-800 kbps, Default) key frames
  are 5.2-7.4 % of the bits (AV1 6.8, VVC 6.0, HEVC 5.7 % mean), the keys after the first
  3.4-3.8 %.

## The gate (`planner.rd_split_context`, off; landed code, no preset uses it yet)

`nc-encoder/src/depth_context.rs` keeps, per 8x8 cell, the smallest side of the leaf the
search coded (current frame and last committed frame; reset at a size change, unknown
after a frame without the search); `rd_split.rs` records each node's leaves when its
search ends and reads left/above (spatial, already coded) and co-located (last frame) at
each planned node. `rd_split_deepen_context` (D) and `rd_split_merge_context` (M) are the
thresholds; `rd_split_context_period` N searches one superblock in N (rotating by frame)
without the gate, so a size the gated search keeps agreeing with is still re-checked.
Gate off codes identical streams (`preset_identity` 306/306).

## Closed loop (gate driving its own context)

20 frames, the six quick clips x 2 QPs, Default with the search, frame RD cost (sum of
the superblocks' coded costs) against the full search, and the alternatives' coded area:

| | area vs full | RD cost vs full | gain kept (vs no alternatives) |
|---|---:|---:|---:|
| HEVC M -1 D -1 | 44 % | +0.47 % | 73 % |
| HEVC same, period 8 | 56 % | +0.33 % | 81 % |
| VVC M -1 D -1 | 44 % | +0.49 % | 68 % |
| VVC period 8 | 53 % | +0.35 % | 77 % |
| AV1 M -1 D -1 | 43 % | +0.00 % | 100 % |
| AV1 period 8 | 52 % | +0.18 % | 83 % |

600 frames, one key, fixed QP (HEVC 34, VVC 36), five long clips, per 100-frame segment:
the gated search's RD-cost gap to the full search is +0.89..+1.20 % (HEVC M/D -1), +0.73..
+0.89 % with period 8, against +2.0..+3.0 % for no alternatives; it grows over the first
300 frames by about 0.2 points and is flat after, as is the trialled area (45-50 %, 55-59 %
with period 8). No drift from the feedback loop beyond that; the period-8 rotation holds
65-73 % of the gain in every segment.

## Fixed QP (quick draw fixedqp-2026-11-21, 23-24 clips, cloud) and x86 P instructions

Against each Default without the search (`planner.rd_split` 0); CPU by callgrind (key +
12 P frames of the three cost clips, geometric mean). Net = J + 0.1 x dCPU.

| HEVC Default | J [90 % CI] | P instr | net |
|---|---:|---:|---:|
| full search | -5.4 [-6.0, -5.0] | +85.8 % | +3.2 |
| gate M -1 D -1 | -4.2 [-4.6, -3.8] | +40.3 % | -0.2 |
| gate, period 8 | -4.4 [-4.8, -4.0] | +47.7 % | +0.4 |
| gate M 0 D -1 | -2.5 [-2.8, -2.3] | +25.2 % | 0.0 |
| gate M -1 D -2 | -3.0 [-3.5, -2.7] | +34.9 % | +0.5 |
| gate M -1, deeper ungated (D 3) | -4.8 [-5.3, -4.4] | +47.3 % | -0.1 |
| gate M 0, deeper ungated | -3.0 [-3.3, -2.8] | +30.3 % | 0.0 |
| no larger leaf (deeper only) | -1.8 [-2.1, -1.5] | +23.9 % | +0.6 |
| no larger leaf, 8x8 CUs | -2.3 [-2.9, -1.3] | +84.0 % | +6.1 |
| full search, frame period 2 / 4 | -4.0 / -3.0 | +53.6 / +30.4 % | +1.4 / 0.0 |
| gate M -1 D 3, frame period 2 | -3.4 [-3.8, -3.1] | +33.0 % | -0.1 |
| gate M -1 D -1, frame period 2 | -3.1 [-3.4, -2.8] | +29.1 % | -0.2 |
| no deeper split | -3.5 [-4.0, -3.1] | +71.2 % | +3.6 |
| no deeper split, gate M -1 | -3.0 [-3.4, -2.6] | +34.3 % | +0.4 |
| no deeper split, gate M 0 | -1.4 [-1.6, -1.3] | +17.2 % | +0.3 |

| AV1 Default | J | P instr | net |
|---|---:|---:|---:|
| full search | -4.7 [-5.2, -4.3] | +128.4 % | +8.1 |
| gate M -1 D -1 | -3.5 [-3.9, -3.1] | +61.3 % | +2.6 |
| gate, period 8 | -3.7 [-4.1, -3.3] | +70.9 % | +3.4 |
| gate M 0 D -1 | -1.9 [-2.4, -1.6] | +38.2 % | +1.9 |
| no deeper split | -2.8 [-3.4, -2.4] | +89.3 % | +6.1 |
| no larger leaf | -0.8 [-1.3, -0.2] | +39.4 % | +3.1 |
| full search, frame period 2 / 4 | -3.1 / -2.2 | +72.0 / +36.9 % | +4.1 / +1.5 |
| no deeper split, gate M -1 | -2.3 [-2.8, -1.9] | +49.2 % | +2.6 |
| no deeper split, gate M 0 | -1.1 [-1.4, -0.9] | +22.6 % | +1.2 |

| VVC Default | J | P instr | net |
|---|---:|---:|---:|
| full search | -6.0 [-6.7, -5.5] | +77.2 % | +1.7 |
| gate M -1 D -1 | -4.0 [-4.5, -3.6] | +40.3 % | 0.0 |
| gate, period 8 | -4.2 [-4.7, -3.8] | +44.8 % | +0.3 |
| gate M 0 D -1 | -2.5 [-2.9, -2.3] | +29.7 % | +0.5 |
| gate M -1, deeper ungated (D 3) | -5.2 [-5.8, -4.8] | +47.7 % | -0.4 |
| gate M 0, deeper ungated | -3.7 [-4.3, -3.2] | +36.3 % | -0.1 |
| no larger leaf (deeper only) | -2.9 [-3.5, -2.5] | +31.4 % | +0.2 |
| no larger leaf, 8x8 CUs | -4.7 [-5.4, -3.9] | +94.3 % | +4.7 |
| full search, frame period 2 / 4 | -4.1 / -3.1 | +47.4 / +27.0 % | +0.6 / -0.4 |
| gate M -1 D 3, frame period 2 | -3.8 [-4.3, -3.5] | +31.8 % | -0.6 |
| gate M -1 D -1, frame period 2 | -2.9 [-3.4, -2.6] | +27.8 % | -0.1 |
| no deeper split | -3.0 [-3.6, -2.5] | +59.5 % | +3.0 |
| no deeper split, gate M -1 | -2.5 [-3.0, -2.1] | +31.2 % | +0.6 |
| no deeper split, gate M 0 | -1.2 [-1.5, -1.0] | +19.5 % | +0.8 |
| gate M -1 D -2 | -2.6 [-3.0, -2.1] | +32.2 % | +0.6 |

Whole-encode x86 instructions at a 10 s key period (key + 299 P frames; the search does not
touch key frames) are 0.95-0.97x the P-frame figures above: HEVC full +83.0 %, gate -1/-1
+39.0 %, D 3 +45.8 %; VVC +72.4 / +37.8 / +44.8 %; AV1 +122.3 / +58.3 / +78.6 %.

Reading: the deeper split is the cheap half (HEVC: 15 points of CPU for 1.9 J; D -1 -> -2
saves 5 points and loses 1.2 J); the merges (a planned split tried as a leaf) are the
expensive half: all of them cost 37 points more than M -1 for 0.5 J. The offline dump
under-rated the deeper split (its coded-cost gain per node is small; its J is not).

Slow (the search already on): the gate cuts P instructions by 19.6 % (HEVC), 28.9 % (AV1),
18.9 % (VVC) at M/D -1; 16.5 / 24.5 / 16.3 % with period 8; 13.9 / 20.5 / 13.8 % with
period 4. J against Slow (fixed QP, n24): HEVC +2.1 / +1.7 / +1.3, AV1 +1.7 / +1.1 / +0.9,
VVC +3.0 / +2.6 / +2.1 (M/D -1, period 8, period 4). Slow is k 0: the gate is not for Slow.

H.264: no quadtree below the macroblock (superblock = minimum block = 16x16), so the
engine's search has no nodes; its partition choice inside a macroblock (16x16 / 16x8 /
8x16 / 8x8) already has an RD comparison, `h264.rd_refine` 2 ("16x16 against the best
split by coded cost"). On H.264 Slow (fixed QP, quick draw, n24): `rd_refine` 1 J -0.4
[-1.2, -0.2], 2 -0.4 [-1.2, -0.2]: the coded comparison of the partition adds nothing.

AV2 Default (node trials landed by `rd-av2`, 4ab55522a), fixed QP n24 / whole-encode x86
instructions (10 s keys) / net: full search -5.4 [-5.9, -5.0] / +60.3 % / +0.6; gate -1/-1
-4.1 [-4.4, -3.8] / +31.1 % / -1.0; D 3 -4.8 [-5.2, -4.5] / +45.2 % / -0.3; D 3 M 0 -3.3
[-3.6, -3.1] / +32.5 % / -0.05. AV2's trials are the cheapest per node of the five codecs.

## Key frames (item 3, first step)

HEVC Default, `nceval.quick` (L1 24 clips 150 f; probe 6 clips, 10 s keys, the two lowest
CBR rungs), cloud, no CPU charged: the widest key-frame mode search the codec has
(`hevc.intra_rd_candidates` 8) L1 J -0.14 % [-0.51, +0.23], probe -0.40 % [-0.79, +0.20];
with a finer key partition (`planner.intra_bias` 1150) L1 -0.44 % [-0.77, -0.15], probe
-0.71 % [-1.08, -0.15]; `planner.intra_bias` 1150 alone L1 +0.36 % [-0.06, +0.80], probe
-1.01 % [-1.52, -0.28]; 1250 alone L1 +0.24 %, probe -0.58 %. The whole-stream effect of
better keys is about half a percent at most, under the bar for building an RD key-frame
partition search now; recorded, not built.

## Real CPU and the Default candidates (aws_cpu_ab, whole encode, CBR rung)

Cycles against each Default at 51c9ad19a (zen5 / graviton3 / graviton4, interval within
+-1 %; no target disagrees): AV2 gate -1/-1 +33.0 / +31.4 / +30.0 %; HEVC gate -1/-1 +34.2 /
+34.0 / +32.5 %; HEVC D 3 +42.3 / +40.6 / +38.6 %; VVC D 3 +37.9 / +36.0 / +34.4 %; VVC D 3
with frame period 2 +22.5 / +21.0 / +20.3 %. Net at k 0.1 with fixed-QP J and the mean of
x86 and ARM: VVC D 3 N 2 -1.7, VVC D 3 -1.6, AV2 -0.9, HEVC -0.9.

Stage 1 (`nceval.quick`, L1 n24 / 10 s-key probe n6, CPU charged): AV2 gate L1 -1.19 %
[-1.60, -0.81], probe -1.11 %; HEVC gate L1 -0.90 % [-1.48, -0.33], probe -1.86 %; VVC D 3
L1 -0.42 % [-1.10, +0.23], probe +0.22 % (CPU charged at an earlier, higher estimate,
+44.8 %); VVC D 3 N 2 L1 -0.42 % [-0.77, -0.06], probe +0.11 % (charged at +30.5 %). All
CONTINUE; queued to `nceval.train` (final check + L3).

Preset spacing (x86 callgrind P instructions, the cost clips at fixed QP): HEVC Fast 68.3 M,
Default 125.9 (1.84x Fast), Default with the gate 176.5 (2.58x Fast; Slow 666.8 is then
3.8x the Default, 5.3x before); VVC Fast 79.2, Default 163.2 (2.06x), with D 3 241.3 (3.05x;
Slow 686.9 = 2.85x), with D 3 N 2 about 215 (2.7x; Slow 3.2x); AV2 Fast 46.0, Default 72.5
(1.58x), with the gate 96.4 (2.10x; Slow 205.1 = 2.13x).

## Train verdicts and the held Default bundles (2026-11-21)

`nceval.train` (k 0.1, draw 2026-11-21, final check 34 clips 600 f with 10 s keys, L3 108
clips): AV2 gate -1/-1 L3 -0.97 % [-1.62, -0.34], final check -4.27 % [-4.70, -3.48], PASS;
HEVC gate -1/-1 L3 -0.15 % [-0.46, +0.16], final check -4.07 % [-4.87, -2.99], PASS; VVC D 3
L3 -0.86 % [-1.11, -0.61], final check -4.32 % [-5.29, -3.25] with 0/34 clips worse on J,
WORSE only on the long-window key-pulse guard (+0.52 dB against 0.50; a pass on judgement);
VVC D 3 N 2 L3 -0.55 % [-0.85, -0.26], final check -2.84 %, pulse guard +0.78 dB (rejected).
(A first VVC round bundled the two VVC alternatives, which set the same parameters, and
summed their CPU: its "full" arm, L3 +3.10 %, is a tool artefact.)

Fixed QP on the same draw, against each Default: the gate HEVC -4.0 %, VVC (D 3) -4.9 %, AV2
-4.1 %; Slow HEVC -13.8 %, VVC -12.3 %, AV2 -11.8 %. On a log-CPU chord from Default to Slow
(published x86 fps ratios 2.24 / 1.88 / 2.73) the gate's CPU (1.34 / 1.36 / 1.31x) would buy
-5.0 / -6.0 / -3.2 %: above the chord only for AV2.

fps (720p CBR 600, 4 quick clips, aws_cpu_ab user time; graviton3 / graviton4 / zen5),
Default -> Default + gate: HEVC 85->64 / 105->80 / 178->133; VVC D 3 52->38 / 64->48 /
114->82; AV2 64->49 / 81->62 / 152->114. Jetson, published chart: HEVC 45.3, VVC 29.8, AV2
39.2 fps; expected with the gate ~34, ~22, ~30.

Held for the owner (+30-38 % CPU on a Default is his decision): branches
`rd-gate-av2-default`, `rd-gate-hevc-default`, `rd-gate-vvc-default` in the rd-gate worktree,
each one commit on variance-integration (the codec's `DEFAULT_PARAMS`, its fast presets
pinning `planner.rd_split` 0, Slow pinning `planner.rd_split_context` 0); each checked:
`preset_identity` 297/306 (only that codec's Default streams change), landing conformance
bit-exact (AV2 29/29, HEVC 33/33, VVC 25/25), `static_recovery` 13/13.

## Leads not done here

- AV1: the trials' whole `CdfContext` copies are 16.5 % of all instructions with the search
  on (callgrind, Default + search, crowd 7 f: memcpy 406 M of 2471 M, about half the
  search's added 736 M); a sub-agent (`rd-cdf`) is replacing them with copies of only what a
  trial touches. AV1 Default stays net positive in every gated variant until then.
- A richer gate: refit on planner-selector's 4.03 M fully coded nodes
  (`~/nanocodec-data/work/rd-gate/refit/gatefit.py`) with residual features (quadrant residual
  variance at the node vector, `tex_gain`) beats the context rule at small trial shares
  (held-out half, gain at 10 / 30 % of the area: merges HEVC 0.23 / 0.52 vs 0.17 / 0.45,
  deeper AV1 0.67 / 0.81 vs 0.19 / 0.63), but the offline coded-cost gain misranked which half
  pays in J (deeper splits are the efficient half closed loop), so any refit needs closed-loop
  J before it counts. The residual features would need the planner's per-node statistics kept
  for the search.
- Not tried: a per-frame trial budget (merges, the expensive half, have no pre-coding score
  beyond the context; a budget would need the planner's per-node residual kept for the
  search), cheaper trial internals (luma-only pricing, reusing the planned coding's motion).

## Cheaper gates (2026-11-21, landed off in d9d202463)

- `planner.rd_split_deepen_residual` T: a planned leaf tries the split only where its
  residual variance per sample at its search vector (from planning) is at least T x λ.
  Offline (planner-selector's 4.03 M fully coded nodes, held-out half): rv/λ > 0.05 keeps
  73 / 81 / 83 % of the deeper-split coded gain at 40 / 44 / 34 % of its area (HEVC / VVC /
  AV1); a residual + context tree keeps 31-68 % at 10 % of the area against 15-19 % for the
  context rule. For merges no cheap feature beats the context (tree 0.20-0.29 vs context
  0.17-0.22 at 10 %; oracle 0.73-0.80).
- `planner.rd_split_merge_skipped` (removed 2026-12-03, never shipped): a planned split tries the leaf only where every leaf of
  its coded split is a skip (the post-coding signal; the planned-leaf skip exit already
  exists, `rd_split_skip_exit`).

Fixed QP (quick draw n24) J against the Default / x86 callgrind whole encode (fixed QP, 10 s
keys) / cycles zen5 and Graviton 3-4 mean (aws_cpu_ab, CBR) where run. r05 = residual 0.05
with merges at M -1; m0 = merges at M 0; ms = merges only when the split's leaves are all
skips (no context); msc = skipped AND context; d_ = deeper splits only (no merges).

| | HEVC | VVC | AV2 | AV1 |
|---|---|---|---|---|
| r05 | -4.1 / +38 | -4.5 / +38 | -4.5 / +35 | |
| r05m0 | -2.6 / +23 (+24.7 / +21.3) | -3.1 / +27 (+25.0 / +21.4) | -3.1 / +22 (+24.6 / +20.1) | (+25.1 / +23.3) |
| r10m0 | -2.3 / +19 (+20.7 / +17.9) | -2.2 / +21 (+21.0 / +17.9) | -2.5 / +17 (+22.2 / +18.1) | -1.8 / +18 (+21.6 / +20.4) |
| r05ms | -2.4 / +22 | -3.3 / +25 | -3.3 / +25 | |
| r05msc | -2.4 / +20 | -2.8 / +24 | -3.0 / +21 | |
| d_r05 | -1.3 / +16 | -2.2 / +22 | -2.0 / +15 | -1.0 / +13 |
| d_r10 | -1.0 / +13 | -1.4 / +17 | -1.5 / +10 | -0.6 / +10 |
| d_r20 | -0.6 / +11 | -0.4 / +13 | -1.2 / +6 | -0.6 / +9 |

On top of the zero-trial split selector (`planner.split_selector` 1, scale 0.5, both sides):
the gate gains a little less at the same cost: HEVC gate -1/-1 -3.5 (alone -4.2), D 3 -4.3
(-4.8), r05m0 -2.4 (-2.6); VVC -3.7 (-4.0), -5.2 (-5.2), -3.2 (-3.1); AV2 -3.5 (-4.1), -4.0
(-4.8), -2.2 (-3.1).

AV1 with the CDF undo journal (5c97073e0): full search cycles +65.9 % zen5 / +64.4 % ARM, gate
-1/-1 +39.3 / +38.0 %.

Reading: every variant lies near one line, 0.10-0.12 J per % of CPU (the deeper-only ones
0.08-0.11); the gates choose a point on it, they do not change its slope. The owner's target
for a Default (at most +15 % CPU for at least 3 % J) is not reached by any of them: the line
gives -1.5..-2 % at +15 %. Rung candidates by CPU band went to the preset-ladder agent:
about +20 %: AV2 / HEVC r10m0, VVC D 3 with frame period 2 (-3.8 at +22.5 / +20.6 % cycles);
about +25 %: r05m0; +35-48 %: the held Default bundles.

## Direction and margin on the Default (pframe-transfer, 2026-11-22)

Question: the key-frame search gained most from one direction (VP9 merge-only, AV1 deepen-only;
docs/analysis/intra-cheap-2026-11-21.md). Does the P-frame plan have a one-sided bias? Fixed QP
(`nceval.fixedqp ab`, medium, draw fixedqp-2026-11-22, n 21-24, build 2c78d00e3), J % against the
Default without the search; deepen = `rd_split_shallower` 0, merge = `rd_split_deeper` 0, m1.2 =
`rd_split_margin` 1.2:

| | full | deepen | merge | deepen m1.2 | merge m1.2 | full m1.2 |
|---|---:|---:|---:|---:|---:|---:|
| HEVC | -4.46 | -2.11 | -2.31 | -1.93 | -1.30 | -3.22 |
| VVC | -5.54 | -3.03 | -2.50 | -2.69 | -1.89 | -4.48 |
| VP9 | -5.51 | -2.84 | -2.48 | -2.39 | -1.84 | -4.27 |
| AV1 | -3.71 | -0.82 | -2.68 | -1.13 | -2.05 | -2.84 |
| AV2 | -4.27 | -1.42 | -2.98 | -1.05 | -2.34 | -3.42 |

The two directions add up (deepen + merge = full): no P-frame bias is one-sided as on keys. AV1 and
AV2 P plans over-split (merges carry ~70 %; AV1 keys under-split). Whole-encode cycles (aws_cpu_ab,
CBR 600, zen5 / graviton4): deepen m1.2 HEVC +15.9 / +14.5 %, VVC +15.4 / +12.8, VP9 +16.9 / +15.0,
AV1 +15.6 / +12.9, AV2 +13.1 / +10.2; merge m1.2 +18-26 %; full m1.2 +28-41 %. J per % of CPU: VVC
deepen m1.2 0.19, VP9 0.15, HEVC 0.13, AV1 / AV2 0.08-0.11 (rd-gate's line).

Train (k 0.1, against 2c78d00e3, draw 2026-11-22), deepen m1.2: VP9 L3 -0.30 % [-0.62, -0.03],
final check -2.04 % [-2.41, -1.67] PASS (L3 drone-class low-rate note +3.92 > +3.00); VVC L3
-0.50 % [-0.72, -0.30], final check -2.06 % [-2.47, -1.68] PASS; HEVC L3 +0.27 % [-0.01, +0.54]
AMBIGUOUS, final check -1.76 % [-2.08, -1.44]: ejected. Not landed in medium: at +13-17 % cycles
all three are ladder candidates between medium and slow (docs/handoff/presets.md "The ladder";
the preset commit is ec2cdb020 on branch `pframe-ladder-held`).
