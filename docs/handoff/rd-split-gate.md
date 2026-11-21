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
| no deeper split, gate M -1 | -2.3 [-2.8, -1.9] | +49.2 % | +2.6 |
| no deeper split, gate M 0 | -1.1 [-1.4, -0.9] | +22.6 % | +1.2 |

| VVC Default | J | P instr | net |
|---|---:|---:|---:|
| full search | | +77.2 % | |
| gate M -1 D -1 | | +40.3 % | |
| no deeper split | -3.0 [-3.6, -2.5] | +59.5 % | +3.0 |
| no deeper split, gate M -1 | -2.5 [-3.0, -2.1] | +31.2 % | +0.6 |
| no deeper split, gate M 0 | -1.2 [-1.5, -1.0] | +19.5 % | +0.8 |
| gate M -1 D -2 | -2.6 [-3.0, -2.1] | +32.2 % | +0.6 |

Reading: the deeper split is the cheap half (HEVC: 15 points of CPU for 1.9 J; D -1 -> -2
saves 5 points and loses 1.2 J); the merges (a planned split tried as a leaf) are the
expensive half: all of them cost 37 points more than M -1 for 0.5 J. The offline dump
under-rated the deeper split (its coded-cost gain per node is small; its J is not).

Slow (the search already on): the gate cuts P instructions by 19.6 % (HEVC), 28.9 % (AV1),
18.9 % (VVC) at M/D -1; 16.5 / 24.5 / 16.3 % with period 8; 13.9 / 20.5 / 13.8 % with
period 4. J: (pending).

H.264: no quadtree below the macroblock (superblock = minimum block = 16x16), so the
engine's search has no nodes; its partition choice inside a macroblock (16x16 / 16x8 /
8x16 / 8x8) already has an RD comparison, `h264.rd_refine` 2 ("16x16 against the best
split by coded cost"). On H.264 Slow (fixed QP, quick draw, n24): `rd_refine` 1 J -0.4
[-1.2, -0.2], 2 -0.4 [-1.2, -0.2]: the coded comparison of the partition adds nothing.
