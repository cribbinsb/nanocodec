# Distilling the slow rungs' decisions into the fast rungs (2026-11-22)

**Question (owner, via the learned-search line, docs/analysis/learned-search-2026-11-22.md).**
At medium and faster there is little or no search to steer: the planner decides depths,
shapes and modes from cheap rules, and a guide must cost about 1 % of a superblock. Can a tiny
model teach the fast rungs the slowest rung's outcomes (Stockfish trains on deeper search than
it can afford at runtime), and how much is there to win?

**Status.** Work in progress; every number names its data. Nothing here changes a stream.

Scripts: `eval/distill/`. Hook: the partition transplant oracle
(`crates/nc-encoder/src/transplant.rs`, `nanocodec encode --partition-record FILE` /
`--partition-replay FILE`, default off).

## 1. The oracle

### 1.1 Method

For each fast rung (AV1 medium, fast, faster, veryfast; HEVC and VVC medium, fast, faster)
and each decision type, one arm: the rung with every parameter of that decision group set to
the slowest rung's effective value (AV1 slower, HEVC and VVC veryslow; `distill.arms`). The
groups, by parameter name:

- **partition**: the inter planner (`planner.*` but the key plan): with `planner.rd_split` the
  slowest rung's RD partition search, and the slowest rung's planner thresholds;
- **skip**: skip / merge exits (`av1.pre_tx_skip*`, `av1.skip_bias*`, `hevc.early_merge*`,
  `*.merge_candidates`, `decision.skip_*`, zero-out gates);
- **transform**: transform size / type search (`av1.inter_tx_split`, `av1.transform_rd*`,
  `hevc.inter_tu_split`, `hevc.max_transform_log2`, partial forward transforms, `vvc.tx64`);
- **mode**: the mode and motion search (`decision.*`, `adapt.*`, inter-intra, intra candidates);
- **all**: the four together. Filters, quantisation (trellis), rate control, references,
  layers and key frames stay the rung's.

Each arm is the slowest rung's *mechanism* for that decision inside the fast rung: the
decisions a perfect distilled guide would predict, in the fast rung's own context (its
references and other tools). Its J is the ceiling of such a guide; its CPU is the price of
getting those decisions by search instead.

For partitions the ceiling's CPU is measured too: the arm's encode records the partition it
coded in every inter superblock, and the plain rung codes those partitions without the search
(`--partition-replay`). The replayed stream is byte-identical to the arm's (section 1.3), so
the replay is exactly the arm's coding at the cost of a perfect partition predictor.

J: `nceval.screen --clips adopt --levels quick --k 0`, the day's L1 draw (2026-11-22, 24
clips, 150 frames, single-point, CBR), quality only, on rented boxes (`aws_measure --batch`),
build 7adbd3646. CPU: `tools/dev/aws_cpu_ab.py`, Graviton4 and Zen 5, the four quick clips,
150 frames, CBR 600, 3 interleaved rounds, cycles.

### 1.2 Ceiling per decision type

Quality J (k 0) against the rung, with its 90 % interval, and cycles on Graviton4 and Zen 5.

| codec | rung | partition | skip | transform | mode | all four |
|---|---|---|---|---|---|---|
| AV1 | medium | -3.0 [-4.3,-2.2] / +57, +62 | -1.3 / +9, +6 | none | -2.0 / +17, +11 | -6.8 / +99, +91 |
| AV1 | fast | -4.3 [-5.1,-3.4] / +55, +59 | -2.3 / +6, +3 | +8.1 (bug, below) | -2.9 / +36, +25 | -8.7 / +130, +114 |
| AV1 | faster | -6.8 [-7.4,-6.1] / +61, +69 | -2.5 / +7, +4 | +7.3 (bug) | -3.5 / +48, +31 | -12.7 / +167, +149 |
| AV1 | veryfast | -11.9 [-13.2,-10.6] / +81, +108 | -2.6 / +11, +9 | -1.1 / +13, +13 | -5.9 / +69, +42 | -19.1 / +254, +250 |
| HEVC | medium | -7.8 [-8.5,-7.1] / +78, +101 | 0.0 (inert) | none | -2.1 / +44, +37 | -9.2 / +173, +190 |
| HEVC | fast | -6.5 [-7.5,-5.8] / +90, +120 | -1.6 / +9, +8 | -0.5 / 0, 0 | -8.2 / +76, +70 | -15.7 / +296, +318 |
| HEVC | faster | -11.7 [-13.2,-10.3] / +105, +147 | -0.6 / +9, +9 | -1.7 / +12, +7 | -11.2 / +110, +92 | -23.2 / +402, +447 |
| VVC | medium | -8.0 [-9.1,-6.9] / +72, +91 | -0.1 / +1, 0 | +0.3 / +6, +2 | -1.3 / +28, +27 | -9.2 / +138, +154 |
| VVC | fast | -9.6 [-10.4,-8.6] / +73, +95 | -0.8 / +12, +9 | -1.0 / +4, +3 | -7.7 / +75, +73 | -18.1 / +274, +288 |
| VVC | faster | -9.6 [-10.7,-8.9] / +91, +113 | -0.5 / +16, +11 | -1.2 / +5, +4 | -8.7 / +99, +92 | -18.4 / +352, +357 |

Partitions hold the largest prize at every rung but HEVC fast (mode -8.2 against -6.5), with
mode second at the HEVC and VVC fast rungs; skip and transform hold little.

The partition arm split into the RD search alone and the planner's thresholds alone
(`partition_search`, `partition_rules`; only where the arm moves both):

| codec | rung | search only | planner thresholds only |
|---|---|---|---|
| AV1 | faster | -5.9 [-7.4,-5.0] / +63, +67 | -2.1 [-2.7,-1.0] / +2, +5 |
| AV1 | veryfast | -9.0 [-10.2,-7.9] / +84, +97 | -7.9 [-9.4,-5.8] / +10, +20 |
| HEVC | medium | -5.6 [-6.7,-4.8] / +52, +55 | +0.6 [-0.7,+1.7] / +13, +20 |
| HEVC | fast | -6.1 [-7.2,-5.3] / +54, +56 | +3.6 [+2.7,+4.5] / +12, +20 |
| HEVC | faster | -10.1 [-11.3,-9.1] / +71, +86 | -0.6 [-2.0,+0.6] / +22, +36 |
| VVC | medium | -5.6 [-6.4,-4.9] / +44, +45 | +1.1 [-0.1,+2.1] / +12, +19 |
| VVC | fast | -6.9 [-8.0,-6.2] / +44, +51 | -0.0 [-0.6,+1.2] / +7, +11 |
| VVC | faster | -6.9 [-8.0,-6.3] / +54, +56 | +0.6 [-0.1,+1.3] / +11, +15 |

The search is the prize, not the thresholds: the slowest rung's planner thresholds alone
gain little or lose, except at AV1 veryfast (-7.9 % for +10 / +20 %: its light superblocks'
32x32 floor). At the presets' k 0.6 none of the thresholds-only arms is a clear win.

### 1.3 The perfect partition guide's own cost (the transplant)

The arm's encode records its partitions; the plain rung codes them (`eval/distill/replay_check.py`,
build box, the four quick clips, 150 frames, CBR 600). The replayed stream equals the arm's on
31 of 40 (rung, clip): every AV1 rung but faster bodycam, every VVC rung, HEVC medium. Where it
differs (HEVC fast and faster, all clips; AV1 faster bodycam), the arm also moves the
planner's thresholds, which the replaying rung keeps, so its leaf statistics and evidence
differ; the stream sizes stay within 0.5 %.

Open bug found on the way (ideas ledger
`av1-inter-tx-split-starved-cbr-level-overrun-open-bug`, repro
`eval/distill/repro_inter_tx_split.sh`): `av1.inter_tx_split=1` on AV1 fast and veryfast at a
starved 1080p CBR drives the planned level past the top quantizer (362 against 283) and
undershoots the target by 18 %, the transform arm's +119 % J on one clip.

Cycles of the replay against the plain rung (`tools/dev/aws_cpu_ab.py`, base and candidate the
same build ab2bae287, the four quick clips, 150 f, CBR 600, 3 rounds), beside the arm's J
(section 1.2) and the search's own cycles:

| codec | rung | J of the partition arm | replay: Graviton4 / Zen 5 | the search: Graviton4 / Zen 5 |
|---|---|---|---|---|
| AV1 | medium | -3.0 | +1.3 / +0.3 | +57 / +62 |
| AV1 | fast | -4.3 | +0.1 / -1.8 | +55 / +59 |
| AV1 | faster | -6.8 | +2.1 / +2.3 | +61 / +69 |
| AV1 | veryfast | -11.9 | +9.3 / +17.8 | +81 / +108 |
| HEVC | medium | -7.8 | +6.7 / +10.4 | +78 / +101 |
| HEVC | fast | -6.5 (replay not identical) | +10.8 / +15.2 | +90 / +120 |
| HEVC | faster | -11.7 (replay not identical) | +19.8 / +33.0 | +105 / +147 |
| VVC | medium | -8.0 | +7.5 / +12.6 | +72 / +91 |
| VVC | fast | -9.6 | +5.5 / +10.1 | +73 / +95 |
| VVC | faster | -9.6 | +9.2 / +14.3 | +91 / +113 |

A perfect partition guide would give AV1 medium, fast and faster their partition arm's J for
-2 to +2 % cycles: the search's partitions cost no more to code than the plan's there. On HEVC
and VVC, and AV1 veryfast, the searched partitions are finer and cost 6-33 % more to code, still
a fifth to a tenth of the search. The J and the cycles come from different clips (L1 draw and
the four quick clips): the J column is the arm's, and equals the replay's only where the
streams are identical.
