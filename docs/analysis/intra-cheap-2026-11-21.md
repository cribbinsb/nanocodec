# Key-frame gains without the cost (2026-11-21)

**Question (owner).** The key-frame RD searches of `key-frame-rdo-2026-11-21.md` make a key 4-14 %
cheaper at 1.4-9x its CPU. How much of that can be had at close to today's key CPU, and how does our
front of key BD-rate against key CPU compare with SVT-AV1's still-picture front (the bar: at or below
it at every CPU point)?

Method: `nceval.fixedqp ab --frames 1 --key-share 0.15`, quick level of draw `fixedqp-2026-11-21`
(24 clips), BD-J against each codec's medium key, key CPU as the whole one-frame process's CPU
seconds (as SVT's points were timed). Ranking evidence only; nothing here changes a preset.

## 1. What SVT-AV1 does on a still (`--avif 1`), M8 / M6 / M4

Read from v4.3.0 (`Source/Lib/Codec/enc_mode_config.c` `svt_aom_sig_deriv_*_allintra`,
`product_coding_loop.c`, `enc_dec_process.c`, `md_process.c`, `rd_cost.c`, `full_loop.c`);
`[inferred]` marks judgement. `--avif 1` sets `allintra`, its own preset tables (no base/reference
branches), and switches off TPL, temporal filtering, motion estimation, the downsampled pictures and
QP scaling. Light PD1 never applies to it. Thresholds marked `·q` scale with
q = max(10, qp)/63 below qp 46, else 1.05 − exp(−(qp − 35)/10).

| Control | M2 | M4 | M6 | M8 |
|---|---|---|---|---|
| Superblock | 64 | 64 | 64 | 64 |
| Smallest block | 4 | 8 | 8 | 8 |
| PD0 (planning pass) | level 1 | level 1 | level 1 | level 1 |
| Depth refinement after PD0 | level 6: ±1 depth, gated | level 6 | level 10: PD0's tree is coded | level 10 |
| Rectangular shapes | H, V, H4, V4 (pruned) | none | none | none |
| Luma candidates ranked by SATD | 61 + filter DC | 61 + filter DC | DC, V, H, smooth, filter DC | DC, V, H, smooth, pruned to 2-4 |
| Candidates to luma-only coefficient cost (MDS1) / full RD (MDS3) | 48 / 12 | 24·q / 6·q, within 20 % then 15 % of the best | 24·q / 6·q, tighter | 0 / 1 (MDS1 skipped) |
| Transform size search | 2 levels | 1 level (stops if depth 0 has no coefficients, or on cost) | 1 level | none |
| Transform types (blocks under 16 / from 16) | all 6 groups | all 6 groups, SATD exit 15·q % | 5 / 4 groups, exit 10·q % | 3 / 2 groups, exit 10·q % |
| RDOQ | full | full | by complexity: off / cut-off 60-80 % | as M6 |
| Coefficient rate in full RD | exact walk | exact walk | exact walk | 6000 + 1000·eob for sparse blocks, else the walk with contexts 0 |
| CDF / rate-table update per superblock | yes | yes | yes | no: frame-initial tables |
| Chroma mode | searched over the survivors' modes (+DC) | same | follows luma | follows luma |
| CfL | on (blocks to 32, chroma variance gate) | on | on | off |
| Separate final coding pass | yes | no: MDS3's result is the stream | no | no |
| Deblocking | full-image search | search with early exits | from Q | from Q |
| CDEF | 15 strength pairs | 3 strengths | 2 strengths, subsampled 4 | from QP |
| Wiener restoration | on, refined | on | on | off |

**The planning pass (PD0), the same at M2-M8.** Top-down over the square sizes 64 to 8. Per block:
one candidate (DC), luma only, predicted from the *source* neighbours (no reconstruction, so no
inverse transform), one DCT at the largest transform, plain quantiser, coefficient-domain distortion,
rate from half a coefficient walk with zero contexts (M7-M8: `6000 + 500·eob` for sparse blocks).
Depth exits: the split is not tried when the parent's cost is under 20x the split flag's cost; the
remaining quadrants stop once parent ≤ split bits + quadrants so far. This is the structure of our
`key_plan.rs` (which cites it) with our exits.

**Depth refinement (M2-M4, level 6).** Per PD0 leaf at most one parent depth and one child depth are
added to PD1, and only where PD0's own costs leave it open: the parent where its PD0 cost is within
15 % of the four current blocks' (and above a floor), the children where their PD0 cost plus the
split flag is within 15 % of the current block's; neither beyond the range of sizes PD0 chose in the
superblock. PD1 then decides by full RD with the parent biased by 0.995, stopping the remaining
quadrants on the parent's cost, and skips a child depth of blocks to 16x16 when the four quadrant
distortions are even (standard deviation under 250) and under 15 % of the coefficients are nonzero.
M6 and M8 code PD0's tree as it is.

**Staged mode decision (PD1).** MDS0 predicts every candidate from the reconstruction and ranks by
Hadamard SATD + λ · mode bits (with the chroma mode's bits assumed to follow luma). MDS1 (M2-M6):
luma only, DCT, largest transform, plain quantiser, coefficient-domain distortion, exact rate. MDS3:
transform size and type, RDOQ, spatial SSE, chroma and CfL, on the survivors only. At M8 one SATD
winner of 2-4 candidates goes straight to MDS3.

**Why M8 costs a quarter of our key [inferred].** One full RD per leaf after 2-4 SATDs (we
transform-price about ten modes); the planning pass's exits; the planned tree coded once with MDS3's
output as the stream; modelled rate for sparse blocks and frozen rate tables; chroma once, following
luma; no filter search.

**Where M4's 14 % over M8 comes from [inferred].** Directional modes with angle deltas through the
staged decision (M6 and M8 test none); depth refinement by full RD; an independent chroma mode over
the survivors; the full transform-type search with RDOQ on every tested type; transform size depth 1;
searched deblocking and CDEF.

M2 adds the four rectangular shapes, 4x4 blocks, transform depth 2, twice the candidates per stage,
a larger CDEF search and a separate coding pass.

## 2. Where our key's time goes (perf, hardware cycles)

`eval/intracheap/key_profile.sh` on the build box (c7a, one pinned core, `perf stat -r 5` and
`perf record -e cycles`), one 720x1280 crowd frame coded as a key at our medium settings, SVT-AV1 in
its still mode beside it. Our `--qp` and SVT's are different scales and the sizes below are far
apart, so this table gives shares and orders of magnitude, not the rate-matched comparison (that is
the harness's, section 4).

| Encoder | quantizer | bytes | CPU ms |
|---|---|---|---|
| ours AV1 medium | 120 / 180 / 225 / 250 | 373 k / 192 k / 93 k / 53 k | 250 / 188 / 146 / 109 |
| SVT-AV1 still M8 | 35 / 50 / 58 / 63 | 101 k / 26 k / 8.3 k / 1.9 k | 50 / 32 / 25 / 21 |
| SVT-AV1 still M6 | same | 101 k / 28 k / 8.8 k / 2.0 k | 179 / 102 / 74 / 56 |
| SVT-AV1 still M4 | same | 100 k / 28 k / 8.9 k / 1.8 k | 700 / 530 / 350 / 238 |
| ours HEVC medium | 30 / 40 / 46 / 51 | 290 k / 124 k / 59 k / 26 k | 208 / 142 / 95 / 61 |
| ours H.264 medium | 30 / 40 | 289 k / 115 k | 94 / 69 |
| ours VP9 / AV2 medium | 180 | 197 k / 107 k | 241 / 156 |
| ours VVC medium | 38 | 111 k | 331 |

Self cycles by symbol, medium key:

| Codec | Pricing coefficients (the context walk into a bit counter) | Other large items |
|---|---|---|
| AV1 | `CoeffCdfs::cost` 17.6 % at qindex 250, 29.7 % at 180, 39 % at 120; range symbols into `BitCounter` 3-6 % | intra prediction and edge preparation 16 %, quantiser 10 %, the real entropy write 3-7 %, CfL 4 %, memmove 3-5 % |
| HEVC | `write_residual::<BitEstimator>` 17-21 % | `code_residual` 16-18 %, trellis rate model 7 %, the real CABAC write 5-7 % |
| VP9 | `coeff::cost` 21.8 % | `code_residuals` 13.8 %, prediction 6 %, trellis level rates 4.8 % |
| VVC | `walk_sized::<BitCost>` 19.9 % | `quantize_rect` 16 %, prediction 5 % |
| H.264 | residual and syntax into `BitCounter` 22.7 % | Intra_4x4 RDO 11.6 % + `code_intra_4x4_mb` 10 % |
| AV2 | `write_typed_with_stats` 9.8 % | parity hiding's `conform` 8 % (on in AV2's Default), prediction 9 %, CDEF 3.4 % |

SVT-AV1 M8 spends 1-3 % in `svt_av1_cost_coeffs_txb` and under 5 % in RDOQ; M4, with about ten
times the candidates, 6.7 % and 17.5 %.

The same walk on inter frames (31 frames, one key, fixed QP): AV1 `CoeffCdfs::cost` 15.7 % of the
whole encode (trellis 7.6 %); HEVC `write_residual::<BitEstimator>` 9.5 %, `code_residual` 13.6 %,
trellis rate model 7.3 %.

**Reading.** Every codec of ours ranks about ten luma candidates per leaf by transform, quantiser
and an exact context walk where SVT-AV1 ranks by SATD and walks the coefficients of one (M8) to at
most six (M4) candidates, from rate tables. That, not the partition search, is the first structural
difference at equal work; AV1's speed rungs already have the staged form
(`av1.keyframe_satd_modes`).

## 3. The staged decision, shared (design)

SVT-AV1's structure, as it would sit in the shared engine for intra and inter candidates alike. Each
stage is a cost every backend can already produce; what is missing is the staging itself and the
table-driven rate of stage 1.

| Stage | SVT-AV1 | Cost | Ours today | Shared form |
|---|---|---|---|---|
| 0 | MDS0, every candidate | prediction SATD + λ · mode bits | AV1's speed rungs (`av1.keyframe_satd_modes`), HEVC and VVC rankings, `rank_intra`; inter: the ranking of `choose_inter_mode` | `nc_encoder::rank_intra` / the inter ranking, one list of (estimate, candidate) |
| 1 | MDS1, at most N1, within a cost band of stage 0's best | luma only, DCT at the largest size, plain quantiser, coefficient-domain distortion, rate from tables | AV1 medium runs this stage on every candidate with the exact context walk (17-39 % of the key); `av1.keyframe_model_candidates` is a modelled-rate form of it; HEVC `intra_rd_candidates` | one engine driver over a backend's `luma_transform_cost(candidate)`; the band and N1 are engine parameters |
| 3 | MDS3, at most N3, within a band of stage 1's best | everything coded: transform size and type, RDOQ, chroma, spatial error, real contexts | `leaf_rd.rs` (`decision.intra_rd_modes`, with `decision.intra_rd_margin` as the band); inter: `final_stage.rs`, `cu_pricing.rs` | `leaf_rd.rs`'s node trials, for inter leaves as for intra |

- **The band is the lever, not the count.** `decision.intra_rd_margin` is stage 3's band on the
  backend's own estimate; section 4 has its curve.
- **Stage 1's rate.** The exact walk recomputes contexts per coefficient. SVT prices from rate tables
  built from the CDFs once per superblock (M4-M6) or frame (M8), and by `6000 + 1000 · eob` for sparse
  blocks at M8. AV1's existing linear end-of-block rate (`av1.key_linear_rate_eob_share`) used *inside
  partition trials* lost 3.8 of the search's 9.0 %: a modelled rate may rank modes, not decide
  partitions.
- **Depth refinement** is the partition search inside a window with the margin gate
  (`planner.key_rd_margin`, agent intra-selector) on the plan's own costs; SVT's level 6 is window
  1/1 with a 15 % band.
- Not built here: the engine driver for stage 1 and the per-superblock rate tables. They are the
  next step, for inter frames too (section 2: the walk is 10-16 % of the whole AV1 and HEVC encode).
