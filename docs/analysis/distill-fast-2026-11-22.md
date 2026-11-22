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
