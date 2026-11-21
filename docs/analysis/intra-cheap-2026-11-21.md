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
