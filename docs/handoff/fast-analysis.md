# Faster analysis on the fast rungs (fast-analysis agent, 2026-11-21)

> Removed 2026-12-03 (dormant-parameter clean-up, `docs/handoff/uniform-settings.md`):
> `h264.split_refine_mv16`, `h264.inter_intra_dc_only`, `h264.subpel_skip_lambda`,
> `h264.skip_pred_sad` (`skip_pred.rs`), `h264.trellis_i16x16` and
> `h264.deblock_beta_offset_qp_from`. Mentions below are history.

Owner question: can the initial analysis be sped up for the faster tiers
(skip parts, more aggressive low resolution)? Worktree
`~/nanocodec-data/worktrees/fast-analysis`, data
`~/nanocodec-data/work/fast-analysis/` (`prof/`: x86 callgrind, `run.sh`,
`cgparse.py`, `table.py`, `cglines.py` per source line; `jpc/`: Jetson
pcsample `jrun.sh`, `pairs.py`, `jtable.py`, and `jcost.sh` / `jsum.py` for
jperf A/B of a parameter; `summary.py` makes the table below).

## Where analysis time goes (per stage, every fast rung)

x86: callgrind, gate build of 87fe15c98, CBR 600 kbps, 720p, P frames only
(31 frames minus 1), inclusive cost of each stage's functions as a share of
a P frame. Jetson: pcsample self time (300 frames, ~10-48k samples), each
kernel sample charged to its caller, harness I/O excluded, share of the
encode. Range over the four quick clips (pan_jaad_0117, crowd_mot17_09,
bodycam_airport, static_chirla_s000c3).

Columns: pre-analysis = `preanalysis::analyze` with the half pyramid level
it fills; pyramid = the quarter level (and the half level's border); HME =
the quarter-resolution scans and level 1; full-pel = the 8x3 window grids;
search bookkeeping = `motion::search`'s own code (zz gates, zero grids,
`me_dist`, cost variance, field stores); AQ map = `BlockAq::plan*` with
layer propagation; reuse term = `ReuseTerm` (recon measurement and plan).

Each cell: x86 % of a P frame / Jetson % of the encode, min-max over the clips.

| rung | analysis x86 / Jetson | pre-analysis (+half level) | pyramid (quarter) | HME | full-pel | search bookkeeping | global | noise | still | AQ map | reuse term |
|---|---|---|---|---|---|---|---|---|---|---|---|
| H.264 Fast | 9.6-15.2 / 11.8-19.2 | 2.5-4.0 / 4.3-5.4 | 0.1-0.5 / 0.0-0.1 | 0.3-3.6 / 0.2-2.5 | 1.2-4.1 / 1.0-5.6 | 2.1-3.0 / 3.3-4.0 | 0.5-0.6 / 0.1-0.5 | 0.5-1.3 / 0.8-1.3 | 0.3-0.5 / 0.4-0.8 | 0.0-0.4 / 0.1-0.4 | 0.8-3.3 / 0.8-4.0 |
| H.264 Faster | 11.1-11.6 / 13.6-15.7 | 2.3-3.4 / 4.9-5.6 | 0.1-0.5 / 0.0-0.0 | 0.3-1.4 / 0.0-0.9 | 1.3-2.2 / 0.9-2.6 | 2.7-2.8 / 3.1-4.6 | 0.6-0.7 / 0.3-1.2 | 0.6-1.7 / 0.2-1.5 | 0.4-0.6 / 0.5-1.7 | 0.0-0.5 / 0.1-0.3 | 0.9-3.7 / 0.9-5.5 |
| H.264 Veryfast | 12.8-17.9 / 14.8-17.5 | 3.3-6.8 / 5.8-8.6 | 0.1-0.6 / 0.0-0.0 | 0.0-1.2 / 0.0-0.9 | 1.0-2.1 / 0.3-3.1 | 3.4-4.9 / 3.3-3.7 | 0.6-0.9 / 0.4-1.6 | 0.6-2.0 / 0.3-1.6 | 0.5-0.8 / 0.6-2.0 | 0.0-0.0 / 0.0-0.0 | 0.0-0.0 / 0.0-0.0 |
| HEVC Fast | 8.2-13.3 / 7.3-12.8 | 2.0-3.2 / 2.7-3.7 | 0.1-0.4 / 0.0-0.0 | 0.3-3.1 / 0.2-2.4 | 1.1-4.3 / 0.7-4.2 | 1.7-2.4 / 2.0-2.7 | 0.4-0.4 / 0.2-0.3 | 0.7-1.1 / 0.6-0.7 | 0.3-0.4 / 0.3-0.5 | 0.0-0.7 / 0.1-0.5 | 2.0-3.9 / 1.4-2.8 |
| HEVC Faster | 10.1-17.1 / 8.9-16.2 | 2.5-3.9 / 3.5-4.7 | 0.2-0.4 / 0.0-0.0 | 0.4-3.9 / 0.1-3.0 | 1.4-5.6 / 0.8-5.3 | 2.1-3.1 / 2.4-3.5 | 0.5-0.5 / 0.2-0.3 | 0.9-1.4 / 0.7-1.0 | 0.4-0.5 / 0.3-0.9 | 0.0-0.9 / 0.1-0.7 | 2.5-4.8 / 1.7-3.4 |
| AV1 Fast | 6.2-12.5 / 5.7-11.2 | 1.8-2.4 / 2.3-3.3 | 0.1-0.3 / 0.0-0.0 | 0.2-2.8 / 0.1-2.1 | 0.8-4.1 / 0.5-3.6 | 1.3-2.3 / 1.6-2.6 | 0.3-0.4 / 0.1-0.3 | 0.6-0.9 / 0.5-0.8 | 0.2-0.3 / 0.3-0.4 | 0.0-0.6 / 0.1-0.5 | 1.1-2.9 / 1.2-2.0 |
| AV1 Faster | 8.3-15.1 / 9.0-15.0 | 2.0-2.9 / 2.8-4.1 | 0.1-0.3 / 0.0-0.0 | 0.4-3.2 / 0.3-2.8 | 1.2-5.1 / 1.0-5.2 | 1.6-2.6 / 2.3-2.7 | 0.4-0.4 / 0.2-0.3 | 0.4-1.2 / 0.3-0.8 | 0.3-0.4 / 0.3-0.6 | 0.3-5.6 / 0.5-2.6 | 0.6-4.1 / 0.5-2.7 |
| AV1 Veryfast | 11.8-20.5 / 12.0-18.1 | 3.0-4.5 / 3.7-4.9 | 0.2-0.5 / 0.0-0.0 | 0.6-4.8 / 0.5-3.1 | 2.0-6.9 / 1.7-6.5 | 2.5-3.6 / 2.9-3.3 | 0.5-0.6 / 0.1-0.4 | 0.5-0.8 / 0.3-0.8 | 0.4-0.5 / 0.4-0.6 | 0.0-0.3 / 0.1-0.2 | 0.8-1.4 / 0.5-0.9 |
| VP9 Fast | 5.1-11.1 / 4.8-10.7 | 1.6-3.3 / 2.0-2.9 | 0.1-0.4 / 0.0-0.0 | 0.2-2.6 / 0.1-2.1 | 0.7-3.5 / 0.4-3.5 | 1.1-1.9 / 1.4-2.2 | 0.2-0.5 / 0.1-0.3 | 0.5-0.9 / 0.3-0.5 | 0.2-0.4 / 0.2-0.6 | 2.3-3.7 / 1.8-2.9 | 1.6-2.8 / 1.2-1.8 |
| VP9 Faster | 9.8-16.8 / 8.9-16.8 | 2.5-4.5 / 3.1-3.8 | 0.2-0.5 / 0.0-0.1 | 0.4-3.9 / 0.2-3.1 | 1.3-5.4 / 0.8-5.5 | 2.1-3.0 / 2.4-3.5 | 0.5-0.6 / 0.3-0.5 | 0.8-1.4 / 0.8-1.2 | 0.4-0.5 / 0.3-0.6 | 0.0-0.0 / 0.0-0.0 | 0.0-0.0 / 0.0-0.0 |
| VP9 Veryfast | 10.1-12.9 / 9.7-10.9 | 1.9-3.8 / 2.7-4.2 | 0.1-0.5 / 0.0-0.0 | 0.3-1.2 / 0.0-0.7 | 1.3-3.1 / 0.7-3.2 | 2.3-3.0 / 2.7-3.2 | 0.5-0.8 / 0.3-0.3 | 0.9-1.6 / 0.8-1.7 | 0.4-0.7 / 0.2-0.6 | 0.0-0.0 / 0.0-0.0 | 0.0-0.0 / 0.0-0.0 |
| VVC Fast | 5.1-10.2 / 5.2-10.5 | 1.5-2.5 / 2.1-2.5 | 0.1-0.3 / 0.0-0.0 | 0.2-2.4 / 0.1-1.9 | 0.7-3.3 / 0.5-3.4 | 1.1-1.8 / 1.5-2.4 | 0.2-0.3 / 0.1-0.2 | 0.5-0.7 / 0.4-0.6 | 0.2-0.3 / 0.2-0.3 | 0.0-0.5 / 0.1-0.4 | 1.5-2.4 / 1.2-1.9 |
| AV2 Fast | 5.0-12.3 / 4.2-12.2 | 1.6-2.1 / 1.7-2.5 | 0.1-0.2 / 0.0-0.0 | 0.2-2.5 / 0.1-2.1 | 0.7-4.2 / 0.4-4.1 | 1.1-2.2 / 1.1-2.3 | 0.2-0.3 / 0.1-0.2 | 0.3-0.7 / 0.3-0.7 | 0.2-0.3 / 0.2-0.3 | 0.0-0.5 / 0.0-0.3 | 0.5-2.4 / 0.4-1.5 |
| AV2 Faster | 5.4-14.6 / 4.6-13.0 | 1.7-2.2 / 1.9-2.6 | 0.1-0.2 / 0.0-0.0 | 0.2-3.4 / 0.1-2.4 | 0.7-4.8 / 0.4-4.3 | 1.2-2.5 / 1.3-2.5 | 0.3-0.4 / 0.1-0.2 | 0.3-0.8 / 0.2-0.5 | 0.2-0.3 / 0.3-0.3 | 0.0-0.6 / 0.1-0.4 | 0.6-2.8 / 0.4-1.7 |

Reading it:

- Analysis proper is 4-21 % of a P frame on both machines. The largest
  single stages are the Jetson's pre-analysis (1.7-8.6 %, memory-bound:
  `docs/handoff/lean-preanalysis.md`; x86 1.5-6.8 %) and full-pel (up to
  6.9 % on pan and crowd).
- HME and full-pel scale with motion (pan, crowd up to 5-7 %; static and
  bodycam about 2 % or less): SBs below the zz gates already skip them.
- Search bookkeeping is 1-5 % and diffuse (callgrind per line: `me_dist`
  sums 0.16-0.29 %, zero grid from pre-analysis 0.1-0.3 %, field stores
  0.07-0.13 %, iterator glue for the rest): no hot spot.
- Global motion, noise and stillness are each 0.1-2 %.
- Outside analysis, the AQ map and the reuse term reach 2-6 % on some
  rungs (below).

## Exact: stages computed but unused (landed)

Audit of every analysis output against its readers, per rung: the motion
fields (8x8, 16x16, 32x32, 64x64: decision candidates, seeds, partition
planner, effort classes), `me_dist` / cost variance (planner, effort
classes, filter effort), global motion (seeds, structure, camera rules),
noise sigma (static limits, backends), stillness (reuse, static zero
vector, structure), repeat detection (structure gate, only where the gate
reads it), the noise map (already only when `decision.noise_skip` > 0, off
on every fast rung) and the half level's border (already only with HME
level 1). Every one is read on every fast rung, except one:

- **VP9 Fast's variance AQ term** (`rate.aq_strength` 0.0003; also VP9
  L2/L3 Fast): VP9 codes 7 segment offsets, so the term is rounded to steps
  of 8/3 QP; its largest possible value (0.0003 x 14 octaves) always rounds
  to 0. `BlockAq::variance_rounds_away` skips its per-cell `log2` when that
  holds (and no persistence offset is added before the rounding).

Landed with it, exact speed-ups found by the same profile:

- `RateController::effective_block_offset` reuses the bits term while the
  offset repeats (a `powf` per non-zero cell was 1.9 % of HEVC Faster on
  bodycam).
- `noise::update` finds each block's variance bucket once (the test ran in
  both passes, a third of the estimate's cost).
- `global::is_textured` counts its cells by run length.

Commits 824e72ab7, d3a6a6ec7, 246cdaa7d, 2e998d43f;
`preset_identity` 306/306 identical. x86 whole-encode instructions (31 f):

Jetson: jperf, 150 frames, min of 3 rounds, 87fe15c98 against da273f66
(the same code before the clippy fix); x86: callgrind 31 frames (all frames)
against 87fe15c98, the build named.

| rung | Jetson cycles (mean; pan / crowd / bodycam / static) | Jetson instr | x86 instr (mean; clips) |
|---|---|---|---|
| H.264 Fast | -0.26 % (+0.02 / -0.27 / -0.57 / -0.21) | -0.10 % | -0.08 % (AQ+RC build) |
| H.264 Faster | -0.62 % (-0.85 / -0.70 / -0.50 / -0.42) | -0.13 % | not run |
| H.264 Veryfast | -0.61 % (-0.89 / -0.68 / -0.52 / -0.35) | -0.05 % | -0.11 % |
| HEVC Fast | -1.10 % (-0.36 / -0.31 / -2.36 / -1.37) | -0.73 % | -0.48 % (AQ+RC build) |
| HEVC Faster | -0.71 % (+0.22 / -0.27 / -2.43 / -0.34) | -0.91 % | -0.78 % (bodycam -2.52) |
| AV1 Fast | +0.02 % (+1.15 / +0.26 / -1.38 / +0.04) | -0.59 % | -0.51 % (AQ+RC build) |
| AV1 Faster | -0.36 % (+0.21 / -0.14 / -1.53 / +0.02) | -0.92 % | not run |
| AV1 Veryfast | +0.26 % (+0.79 / +0.45 / -0.21 / 0.00) | -0.38 % | not run |
| VP9 Fast | -1.75 % (-1.42 / -1.88 / -2.21 / -1.48) | -1.65 % | -1.16 % (AQ+RC build) |
| VP9 Faster | +0.03 % (-0.17 / -0.26 / +0.24 / +0.30) | -0.03 % | -0.08 % |
| VP9 Veryfast | -0.07 % (-0.30 / +0.04 / -0.35 / +0.31) | -0.04 % | not run |
| VVC Fast | -0.57 % (-0.11 / -0.50 / -1.42 / -0.27) | -0.55 % | -0.35 % (AQ+RC build) |
| AV2 Fast | -1.02 % (-0.78 / -0.75 / -1.57 / -0.97) | -0.48 % | not run |
| AV2 Faster | -1.03 % (-0.45 / -0.63 / -2.09 / -0.94) | -0.59 % | -0.52 % |

Mean instructions fall on every rung; the cycle increases (AV1 Fast pan +1.15 %,
AV1 Veryfast pan +0.79 %) are on clips where the instructions fall, within
the code-layout spread `docs/handoff/avx512.md` measures (up to ~2 %).

## Static blocks on disposable frames: where the work goes (2026-12-02)

Question (from the absolute profile audit, `docs/analysis/absolute-profile-2026-12-02.md`):
do motion search and mode decision run in full on static blocks, so that an exact early
exit from the pre-pass's zero-vector SAD would save 39-54 % of T1 instructions?

Measured with the label dump's per-leaf outcome columns (format 8: `leaf/static_block`,
`leaf/search`, `leaf/copied`, beside `mode`, `skip`, `positions`;
`docs/analysis/nn-dataset-schema.md`): 16 frames, the benchmark's CBR command at the
800 kbps rung, `layers.count=2 layers.adaptive=0` (the audit's conditions), main
`8ab0b8a41`. Area in 16x16 units per T1 frame (3,600 = the whole 720p frame).
"Bypassed" = the analysis search's static path (zz SAD gate, no search).

| codec@preset clip | static skip (no decision) | decided, pre-analysis static | decided, not static, ends copy/skip | of which in bypassed SBs | decided, coded | search positions | SB area bypassed |
|---|--:|--:|--:|--:|--:|--:|--:|
| h264@veryfast vidyo4 | 2,083 | 0 | 546 | 370 | 970 | 5,622 | 2,276 |
| h264@veryfast wildtrack | 2,912 | 1 | 454 | 279 | 233 | 3,576 | 3,000 |
| av1@veryfast vidyo4 | 0 | 703 | 2,445 | 1,629 | 452 | 1,424 | 2,276 |
| av1@veryfast wildtrack | 0 | 1,586 | 1,895 | 1,488 | 119 | 863 | 3,000 |
| hevc@faster vidyo4 | 0 | 771 | 2,320 | 1,562 | 509 | 897 | 2,276 |

Findings (measured):

- **The analysis motion search already exits exactly on static superblocks:** 63 % (vidyo4)
  and 83 % (wildtrack) of T1 area is in SBs on the static path, with no search. Search
  cost sits in SBs that hold motion; the static-skip blocks inside searched SBs are 190
  (vidyo4) and 194 (wildtrack) areas a frame on H.264.
- **H.264 already skips mode decision on every block the exact static test admits:** 58 %
  (vidyo4) and 81 % (wildtrack) of T1 area, 0 search positions, in skip runs. No block
  pre-analysis marks static reaches the decision on T1 (0-1 areas). So the exact exit the
  audit proposed exists on H.264; its average Ir/MB mixes these cheap blocks with the
  1,516 (vidyo4) / 687 (wildtrack) decided MBs a frame.
- **AV1 and HEVC take no static skips on these runs:** their static skip
  (`av1.still_skip`, `hevc.still_skip`, since removed for `decision.static_skip`) was offered only to blocks the stillness detector
  (`nc_analysis::still`, several frames static) marks, so 703-1,586 pre-analysis-static
  areas a frame go through `choose_inter_mode`, and all end as zero-vector copies or skips;
  their decisions measure only 22-33 search positions a frame (already limited to the
  zero vector).
- **The largest group on every codec is not provably static:** leaves pre-analysis does
  not mark all-static (one 8x8 cell over its noise-aware bound) that are decided in full
  and end as zero-vector copies or skips: 15 % (H.264 vidyo4) to 68 % (AV1 vidyo4) of T1
  area, most of it inside SBs the analysis bypassed. A shortcut there changes streams.

Conclusion: no exact early exit of the proposed kind is left to build: where the exact
test proves a block static, H.264 and the analysis already exit, and on AV1/HEVC offering
the static skip without the stillness gate changes streams (the backend's skip may differ
from the decision's choice). The remaining waste is approximate-only: (a) AV1/HEVC static
skip offered on pre-analysis static (not only still) blocks; (b) the static-skip offer
extended to leaves in bypassed SBs. Both need a fast loop then a screen. Related records:
`codec-zero-vector-skip-tests-read-analysis` (exact, slower), `h264-neighbour-skip` (quality
loss), `static-skip-texture` (held).

## The shared static test: references and diagnosis (static-test agent, 2026-12-02)

### How the references decide a static block cheaply

**SVT-AV1 v4.3.0, read** (`~/nanocodec-data/ext/svt-av1-v4.3.0/Source/Lib/Codec/`; this checkout):

- No single "static" flag; three levels, each cheaper than the next stage it guards.
- *Motion estimation, per 64x64, source against source:* `get_zz_sad` (`motion_estimation.c:1540`,
  every other row). `me_static_b64_bypass` (`:2833`): with `rtc_tune` the bound is one grey
  level per sample (`me_static_b64_th = 64*64`, `enc_mode_config.c:840`), not quantizer
  dependent; it skips HME and integer search, sets every vector to zero and drops the other
  references. `me_early_exit_th = 64*64*8` trims the search in three steps (`th`, `th/4`, `th/6`).
- *Per superblock:* `pd0_detector`, `lpd1_detector_skip_pd0` (`enc_dec_process.c:2394, 2213`)
  use the 8x8 ME cost variance and the 64x64 distortion against `picture_qp` multiples and the
  neighbours' and co-located superblock's skip/intra flags; they pick the lighter decision
  path, they never force a skip.
- *Per block, light PD1, on the real prediction:* `lpd1_should_perform_tx`
  (`product_coding_loop.c:6330`) scores the block and skips the luma transform, quantisation
  and coefficient rate: `100 * SSE < dist_energy_th * (bw * bh * qp_index)` (th 30-40), the
  left and above blocks both skip or both NEARESTMV, and an estimated skip cost against a rate
  threshold. `zero_y_coeff_exit` (`:6593`) then skips chroma unless the source chroma variance
  is high; `lpd1_chroma_energy_skip` (`:6458`) drops a chroma plane whose SAD (every other
  row) is under `5/8` per sample. After a transform, `lpd1_blk_skip_luma_rd` (`:6421`) zeroes
  the block when `skip_cost * pct < coded_cost * 100`, pct 90/75/60.
- Its skip is the NEAREST vector of the reference stack, not a literal zero vector
  (`mode_decision.c:1450`); a zero-vector-only candidate set exists but is off
  (`lpd1_globalmv_bypass_th = 0`).
- Read so: SVT's cheap test is distortion against `area * qindex` (energy, not a proof that
  every coefficient is in the dead zone), backed by neighbour context, and its "is it worth
  coding" check is an RD comparison biased towards skip.

**libvpx VP9 real-time, libaom real-time, openh264: recalled, not read** (no source on disk):

- libvpx/libaom non-RD pick mode (`vp9_pickmode.c` / `nonrd_pickmode.c`, `model_rd_for_sb_y`,
  the "skip txfm" check): block variance and SSE of the zero/nearest prediction against
  thresholds built from the squared DC and AC quantizer steps; under both, the transform is
  skipped (`SKIP_TXFM_AC_DC`), with a chroma SSE check before the whole block is a skip. A
  per-superblock source-SAD pass against the last source (`avg_source_sad`, content state)
  and the co-located block's last mode bias the zero vector and prune partitions.
- openh264 (`svc_base_layer_md.cpp`, `svc_mode_decision.cpp`): the P_Skip check runs first
  (`WelsMdInterJudgePskip`): the skip vector's SAD against a bound taken from the neighbouring
  and co-located macroblocks' skip SADs, then a real transform-and-quantise "all zero" test of
  luma and chroma (`WelsTryPYskip`, `WelsTryPUVskip`). Its background detection and screen
  content static check (8x8 SADs of the pre-pass, co-located skip) accept without the transform.
- x264 is GPL: nothing taken from it.

Common shape: a cheap SAD or SSE with a quantizer-relative accept bound and a reject bound,
context from neighbours and the co-located block, and a small transform only for the
undecided middle. None proves "every coefficient quantises to zero" by an energy bound.

### Diagnosis: why AV1's and HEVC's tests reject what the decision codes as copies

Measured from the label dumps of 425afc54c (vidyo4, 800 kbps, two forced layers, T1 frames,
area shares of the blocks offered: pre-analysis static or in a bypassed superblock):

| | static test accepts | rejected, then decided as a zero-vector skip CU | decided, zero vector, coded | decided, other vector |
|---|--:|--:|--:|--:|
| AV1 veryfast, test off | 0 % | 95.6 % | 0.1 % | 4.3 % |
| AV1 veryfast, `still_skip` + both offers | 16.6 % | 79.7 % | 0.1 % | 3.6 % |
| HEVC faster, test off | 0 % | 97.0 % | 0.9 % | 2.1 % |
| H.264 veryfast (its own test, shipping) | 84.5 % | 0 % (15.0 % a zero-vector luma copy, not `P_Skip`) | 0.1 % | 0.4 % |

Read in the code:

- **The quantity.** `zero_vector_residual_is_zero` (`still_skip.rs`, `zero_residual.rs`) is a
  Parseval proof: each 8x8 cell's whole mean-removed energy, and the cells' means, must be
  under ONE coefficient's squared zero limit, in luma and both chroma planes. Noise spreads
  its energy over 63 coefficients, so the bound is about 8 times (in amplitude) what
  quantising needs. H.264's test bounds a 4x4 block by its SAD: the same kind of bound on a
  quarter of the samples, which is why it accepts five times as much.
- **The decision measures something else.** It does not ask "does every coefficient
  quantise to zero"; it compares J: AV1 drops a coded luma residual when
  `pct * D_skip < 100 * (D_coded + lambda * R)` (`drop_unprofitable_luma_residual`, pct 60
  under `skip_bias_energy`), HEVC by its root-cbf cost. So a block can fail a zero proof and
  still be a skip by RD, which is what 80-97 % of the offered area does.
- **Rounding and threshold.** Not the cause: both use the frame's own zero limits (AV1 at the
  planned dead zone, `Quantizers::zero_limits`; HEVC `orthonormal_zero_limit`) at scale 1.
- **Skip vector.** AV1 and HEVC accept at the zero vector whatever the candidate list holds,
  so no vector mismatch rejects a block. 2-4 % of the offered area is decided at a non-zero
  vector (not yet known whether those are better matches or noise); H.264 codes 15 % of it
  as a zero-vector luma copy that is not `P_Skip` (its skip vector there is not zero, or
  chroma is coded: not yet separated).

Not yet measured (needs the static test's inputs in the label dump): how far the rejected
blocks' SADs sit from a dead-zone bound, and the J lost by skipping each.

### What is built (2026-12-02), in the owner's order

> Historical (before the one-path bundle, 81c79b7a3, 2026-12-03): names removed options.

The test is H.264's static skip test, made the engine's (`nc_encoder::static_test`,
`encoder/static_skip.rs`): every 16x16 unit of an offered block has each 4x4 luma SAD, each
4x4 chroma SAD and each 8x8 chroma SAD of its zero-vector residual within the codec's bounds
(`Dsp::macroblock_sad`). A codec supplies only `CodecBackend::static_sad_limits` (H.264: its
own static skip bounds; AV1, HEVC: `static_test::sad_limits` of their dead zones,
`CodecBackend::dead_zones`), `zero_skip_vector` (whether its skip codes the zero vector) and
its skip syntax. The verdict reaches the backend as `StaticSkipTest::zero_residual`. Where
H.264's `P_Skip` vector is not zero the block stays with H.264's own test of that vector's
prediction (syntax reason: the vector is predicted, §8.4.1.1).

1. **One shared test, at its current place.** The Parseval variant of AV1 and HEVC
   (`zero_vector_residual_is_zero`, `PlaneZeroLimits`) and `decision.static_skip_static` are
   removed; `av1.still_skip` / `hevc.still_skip` then switched the shared test on for every
   block pre-analysis marks static, as H.264's is offered (both since removed: item 2).
2. **Exact gates from the analysis SADs** (`static_test::luma_implied`, `chroma_implied`):
   where pre-analysis measured the reference the block predicts from, on every row
   (`analysis.recon_reference`, `PreAnalysis::reference_sad`), a worst 8x8 cell over four 4x4
   bounds fails the test without reading a sample, and cells all within one bound pass its
   luma half, leaving two chroma cell SADs. Same verdicts, fewer tests.
   CPU of 1 and 2 together with the edge copies below (`tools/dev/frame_cost.py`, callgrind
   instructions per frame, H.264 veryfast, 800 kbps, two forced layers, 30 frames, main
   a16f6825a built in the same profile; streams identical):

   | clip, analysis | T0 | T1 |
   |---|--:|--:|
   | pool_vidyo4, on the reconstruction | -0.42 % | -1.68 % |
   | pool_vidyo4, on the source (gates idle) | -0.63 % | -1.54 % |
   | pool_wildtrack_cam1, on the reconstruction | -0.97 % | -3.54 % |

   The three parts were not built separately, so their shares are not measured. An earlier
   build of 1 and 2 alone, before the test's views were fetched once per block and the
   backend stopped rebuilding them, cost +1.0 % T0 and +1.2 % T1 on the source and +1.0 % /
   -1.0 % on the reconstruction. The gates' accept path (two chroma cell SADs for the 4x4
   test) is about a wash per block; a chroma zero-vector SAD per cell from analysis would
   make it free.
   **Uniform since 2026-12-02 (exact; identity 387/387, also with
   `analysis.recon_reference=1` on both sides and the reconstruction read):** every codec
   takes part. VP9 (`PlaneQuantization::zero_limit` of the 8x8 transform over its gain of
   8), AV2 (`pre_tx_skip::zero_limits`, AC) and VVC (`Quantizers::inter_dead_zones`, the
   8x8 quantiser's largest zero coefficient over 16) report `dead_zones`, bounds through
   `static_test::sad_limits`, and accept `test.zero_residual == Some(true)`. ONE engine
   parameter switches and scales the test: `decision.static_skip` (0 = off, else the
   multiple of the codec's bounds), with `decision.static_skip_chroma_scale` beside it
   only because H.264 veryfast ships chroma at 1.56 (to go when the fit below replaces
   it). `h264.static_skip` with its two scales and `av1.still_skip` / `hevc.still_skip`
   with `still_skip_limit_scale` are gone. The engine default is 0; H.264's
   `DEFAULT_PARAMS` set 1 (its shipped state); the other five stay off until fitted and
   screened. The scaled bounds reach a backend as `StaticSkipTest::limits` (H.264 tests a
   non-zero `P_Skip` vector against them itself). H.264 with `h264.skip_pred_sad` on
   answers `zero_skip_vector` false, so the shared test never decides there (its own test
   records the SADs the screen reads). Removed as dead: `decision.static_skip_bypassed`
   and the approximate skip runs (`decision.skip_run_disposable_scale`,
   `CodecBackend::skip_run_bounds`).
3. **Measured, not adopted: the test before the motion search, and the test switched on
   outside H.264** ("Switching the test on" and "The early test" below).
4. **The offline fit is built** (`fit_gate.py --decision static`, "The offline proof"
   below). Not done: the Hadamard middle (`static_low` is recorded and unused).

Offline evidence so far, from `--label-dump --label-static-trials` (the benchmark's CBR
command, two forced layers, `analysis.recon_reference=1`; one clip each, so a first look,
not a fit):

- The pre-analysis SAD equals the SAD measured from the samples on 100 % of leaves (H.264,
  AV1, HEVC; pool_vidyo4 60 f at 800 kbps and pool_meva_school_g336 150 f at 424 kbps): the
  analysis SAD is the block's real zero-vector luma residual.
- H.264 veryfast, vidyo4, blocks pre-analysis marks static: the test accepts 62 % of T0 area
  and 86 % of T1 area. The gates settle 29 % of the offered T0 area (25 % accepted, 3 %
  rejected) and 90 % of the offered T1 area without the 4x4 test.
- H.264's bounds are 7.3 (luma 4x4), 3.7 (chroma 4x4) and 12.5 (chroma 8x8) times its dead
  zones. AV1 and HEVC with those multiples, on blocks marked static: accept 42-54 % of T0 and
  70-76 % of T1 area on vidyo4; 5-9 % of the area is accepted where the full path codes
  something other than a zero-vector skip. The J those lose, as a share of the decided
  leaves' J, is 0.4-1.1 % on T0 and 1.8-3.3 % on T1 (H.264's own: 0.01 %); on
  meva_school it is under 0.01 %. So the H.264 multiples are not yet shown safe for AV1 and
  HEVC: fit them before switching on.
- Offering the test to every block instead of the static ones (the "before the search"
  step) accepts 5.9 % (H.264 T1) to 16.5 % (HEVC T1) of the area where the full path codes
  something else: a real quality trade, as expected.

### The offline proof (2026-12-02): `fit_gate.py --decision static`

> Historical (before the one-path bundle, 81c79b7a3, 2026-12-03): names removed options.

`tools/dev/fit_gate.py record --decision static` codes the benchmark's CBR command with
`--label-static-trials` (use `--param decision.static_skip=0 --param
analysis.recon_reference=1`, so every leaf carries the full path's outcome) and
`fit --decision static` replays the test on the records (`tools/dev/fit_gate_static.py`):
accepts, false accepts and their J as a share of the WHOLE frames' J, false rejects, the
share each level settles, per bound scale, chroma scale and accept-gate width (`--gate`).
`--offer all` replays the test offered to every leaf (the before-the-search step).
`--summary` / `--check` keep and re-check the fitted bounds
(`eval/configs/static_test_fit.json`; its records are 60 encodes, re-made in about a
minute by the command below, not kept).

Records: main 20633be21, each codec's fastest rung (H.264/AV1/VP9 veryfast, HEVC/AV2/VVC
faster), two forced layers (T0 base, T1 disposable), rungs 300 and 800, 90 frames, clips
pool_vidyo1 (videoconference), pool_meva_school_g336 and pool_wildtrack_cam1 (CCTV),
pan_jaad_0117 and pool_bodycam_knife_drawn_04 (moving); `--sample 0.2`.

Replay at chroma scale 1, exact gates: accepted share of the offered area / J lost, worst
clip, % of that layer's frames' J. VP9 reports no coded bits (`CodecBackend::coded_bits`),
so its losses are upper bounds.

| | scale 0.5 | 0.7 | 1 | 1.4 | 2 |
|---|--:|--:|--:|--:|--:|
| H.264 T0 | 40 / 0.08 | 56 / 0.12 | 78 / 0.15 | 93 / 0.47 | 99 / 0.82 |
| H.264 T1 | 85 / 1.07 | 95 / 1.87 | 99 / 2.07 | 100 / 2.10 | 100 / 2.10 |
| HEVC T0 | 32 / 0.05 | 53 / 0.12 | 75 / 0.37 | 90 / 0.72 | 97 / 1.07 |
| HEVC T1 | 73 / 0.25 | 90 / 0.73 | 97 / 1.36 | 99 / 1.67 | 100 / 1.72 |
| AV1 T0 | 27 / 0.02 | 39 / 0.07 | 61 / 0.12 | 81 / 0.29 | 95 / 0.54 |
| AV1 T1 | 67 / 0.18 | 84 / 0.24 | 95 / 0.61 | 99 / 0.86 | 100 / 0.92 |
| VP9 T0 | 24 / 0.02 | 29 / 0.10 | 42 / 0.30 | 69 / 0.59 | 90 / 1.04 |
| VP9 T1 | 38 / 0.10 | 65 / 0.15 | 87 / 0.22 | 97 / 0.57 | 100 / 0.95 |
| AV2 T0 | 24 / 0.03 | 36 / 0.08 | 63 / 0.20 | 89 / 0.54 | 98 / 0.83 |
| AV2 T1 | 62 / 0.11 | 83 / 0.30 | 95 / 0.97 | 99 / 1.90 | 100 / 2.14 |
| VVC T0 | 26 / 0.09 | 46 / 0.19 | 69 / 0.50 | 86 / 1.04 | 96 / 1.75 |
| VVC T1 | 65 / 0.32 | 86 / 0.75 | 97 / 2.08 | 99 / 2.86 | 100 / 2.96 |

- Pooled over the five clips the loss is 0.03-0.33 % at scale 1; the worst clip is
  pool_vidyo1 on T1 in every codec (a disposable frame's J is small, so few leaves move it).
- H.264's shipped bound (scale 1) loses 2.07 % of T1 J on that clip by this measure, more
  than any other codec at its own scale 1 except VVC: the other codecs' dead-zone bounds at
  scale 1 are not looser than what H.264 ships. Bounds within 0.5 % in every clip and layer
  (the kept summary): AV1 0.7, AV2 0.7, HEVC 0.5, VVC 0.5, VP9 1.0 (H.264 would be 0.35).
- The chroma bounds bind little: the fit takes chroma scale 2 in most groups (more accepts
  at the same loss), which agrees with H.264 veryfast's shipped 1.56.
- **The accept gate can be twice as wide for free.** With cells within TWO 4x4 bounds
  accepted from the cell SADs alone (`--gate 2`; the engine's exact gate is one bound), the
  accepted area moves by at most +0.6 points and the J lost by at most +0.003 points in
  every codec and layer, while the share of the offered area that runs the 4x4 test falls
  2 to 10 times (AV1 T1 at scale 1: 47 % to 11 %; H.264 T1: 30 % to 3 %; VVC T1: 41 % to
  7 %). At four bounds (no 4x4 test at all) the worst-clip loss rises by 0.1-0.9 points.
- A floor of 0.1-0.2 % remains on T1 at the smallest scales (AV1, VVC): leaves the full
  path codes as a skip at another vector for a fraction of a bit, where the replay prices
  the copy at one whole bit.

Instructions (`tools/dev/frame_cost.py`, callgrind Ir per frame; pool_vidyo1, rung 800, two
forced layers, 24 frames, `analysis.recon_reference=1`; `decision.static_skip` 1 against 0 on
main 20633be21; streams differ):

| | T0 | T1 | whole encode | the test's own Ir per T1 frame |
|---|--:|--:|--:|--:|
| H.264 veryfast | -4.28 % | -40.68 % | -15.3 % | (shipped) |
| HEVC faster | -2.60 % | -3.02 % | -2.4 % | |
| AV1 veryfast | +0.25 % | -2.03 % | -0.25 % | 1.02 M of 16.7 M |
| VP9 veryfast | +0.03 % | +1.67 % | +0.43 % | 0.97 M of 21.5 M |
| AV2 faster | -0.65 % | -0.83 % | -0.56 % | |
| VVC faster | -1.31 % | -16.94 % | -3.4 % | 1.12 M of 35.0 M |

Read so: outside H.264 and VVC the full path already decides a static block cheaply (large
skip CUs), so the test at static blocks saves little, and the 4x4 test (`macroblock_sad`,
`within_limits`, `chroma_skip`: about 1 M Ir per T1 frame, run on 45-70 % of the offered
area because one-bound gates settle little at these bounds) eats most of it; in VP9 it costs
more than it saves. The wider accept gate above is the fix for the test's cost; the saving
outside static blocks is the before-the-search step.

### The accept gate (landed 2026-12-02)

> Historical (before the one-path bundle, 81c79b7a3, 2026-12-03): names removed options.

`static_test::GATE_ACCEPT_BOUNDS` = 2: a block whose worst analysis cell is within two 4x4
bounds passes luma without its 4x4 blocks being read, and a chroma cell likewise (the
offline replay above: same accepts and loss as the exact gate). It acts only where
pre-analysis measured the reference on every row (`analysis.recon_reference` 1, and not
with even-row statistics, `analysis.preanalysis_rows`: VP9 veryfast and H.264 faster get
nothing from the gates). Shipped presets' streams are unchanged (preset_identity 387/387);
with `analysis.recon_reference=1` streams change slightly. `frame_cost.py`, same
conditions as the table above, `decision.static_skip` 1 against 0, exact gate -> gate 2:

| | T0 | T1 |
|---|--:|--:|
| H.264 veryfast | -4.28 -> -4.42 % | -40.68 -> -41.61 % |
| HEVC faster | -2.60 -> -2.68 % | -3.02 -> -4.42 % |
| AV1 veryfast | +0.25 -> +0.21 % | -2.03 -> -3.11 % |
| VP9 veryfast | +0.03 -> +0.03 % | +1.67 -> +1.66 % (gates idle: even rows) |
| AV2 faster | -0.65 -> -0.66 % | -0.83 -> -1.62 % |
| VVC faster | -1.31 -> -1.29 % | -16.94 -> -17.80 % |

What still costs in the 64x64 codecs: the test is offered top-down (a 64x64 node, then its
32x32 and 16x16 children when it declines), so a superblock with one moving cell tests the
same 16x16 units up to three times, and one cell over the gate sends all of a node's units
to the 4x4 test. Next step, exact: one verdict per 16x16 unit, kept for the superblock, a
node passing when all its units do.

### Switching the test on outside H.264 (2026-12-02): does not improve

> Historical (before the one-path bundle, 81c79b7a3, 2026-12-03): names removed options.

Local instruction fast loops (`nceval.quick --local --fast-loop`, 12 DEV clips, shipped
layering, `analysis.recon_reference=1` on both sides, main c81ed0551 with the two-bound
gate; ranking only):

| arm | dJ | dCPU (instructions) | score |
|---|--:|--:|--:|
| HEVC faster, `decision.static_skip` 0.5 | +0.85 % | -0.32 % | +0.75 [+0.29, +1.27] WORSE |
| HEVC faster, 0.25 | +0.05 % | +0.10 % | +0.08 [-0.09, +0.26] WORSE |
| AV1 veryfast, 0.7 | +0.71 % | -0.78 % | +0.26 [+0.08, +0.44] WORSE |
| VVC faster, 0.5 | +0.56 % | -0.55 % | +0.50 [+0.03, +1.08] WORSE |

All five non-H.264 codecs stay at `decision.static_skip` 0 (the engine default; no pins).
AV2 and VP9 were not looped: their instruction saving on the most static clip is under
1 % of the encode (table above; VP9's is a cost).

- The saving is small because these codecs' full path already codes a static block as one
  large skip CU cheaply; the test's own cost is a third to all of what it saves.
- **The ten-fold gap between the replay and the loops is explained (2026-12-02): the
  static flag under `analysis.recon_reference=1`.** The loops' loss sits on moving-camera
  clips (HEVC 0.5: vc1k android fast motion +3.02 %, handheld_mot17_11 +2.93 %, CCTV clips
  about 0), which the replay's first five clips did not hold. Measured on the worst clip
  (vc1k_android_indoor_fastmotion, HEVC faster, rung 800, 150 frames, shipped layering):
  - The flag: with a noise estimate of 0 in both cases (so the same limit, 1 SAD per
    sample), pre-analysis marks 57.1 % of the 8x8 cells static against the reconstruction
    and 30.2 % against the source; whole leaves offered to the test are 32.8 % of the area
    against 6.5 %.
  - What the test then overrides (`fit --coded-as`, scale 0.5): of the area it accepts
    with the recon flag, the full path codes 42 % as a zero-vector skip, 36 % as a skip at
    another vector and 21 % INTRA; the replayed loss is 0.41 % of the frames' J (source
    flag: 0.013 %, thirty times less; 48 % of a five times smaller offer accepted).
  - Per frame, test on against off (`fit --frames` on two records): the static skip takes
    7-12 % of the area, the intra share falls 1-3 points, mean QP 32.79 -> 32.85, leaf bits
    -0.86 %, squared error +1.9 % over the clip. Frame 1: error +0.3 %, bits -1.3 %;
    frames 61-90: error +4 %, bits -2 to -4 % at the same skip share. So the loss builds
    up in later frames (blocks that are not static in the scene keep a stale copy), it is
    not rate control re-spending (QP moves by 0.06), and it is not the skip's syntax cost
    (bits fall).
  - The same loop with `analysis.recon_reference=0` on both sides: HEVC faster 0.5 dJ
    -0.02 %, dCPU +0.24 %, score +0.06 [-0.04, +0.16] (worst clip +0.54 % against +3.02 %).
    The quality loss is gone; so is the CPU gain, because the gates need the recon SADs.
  **The defect:** under analysis on the reconstruction the static flag
  (`AnalysisBlock::is_static`, limit `StaticLimits::for_noise`) no longer means "the scene
  did not change here": it passes moving flat blocks whose residual against the
  reconstruction is small, and the static test is only safe on blocks that are unchanged
  in the scene (it then skips refreshes the full path makes by intra or a moving skip).
  **The fix (not built here; the flag belongs to the recon-analysis work):** the offer must
  be scene stillness (the measure the source analysis flag had: 30 % of cells on this
  clip), and the test's bounds stay on `reference_sad()`. With that, re-run the four loops
  above before any switch-on; H.264's shipped test has the same exposure the moment
  `analysis.recon_reference` becomes the only path, so its presets need the same loop.

### The early test, before the search, on every block (2026-12-02): built, measured, not landed

Built as `decision.static_skip_early` (the test offered to blocks pre-analysis does not
mark static, at its own smaller scale: a dozen lines in `Encoder::static_skip_test`, the
scale of a non-static block being the smaller of the two; not kept) and measured before
any screen:

- Offline (`fit_gate.py fit --decision static --offer all --gate 2`): up to scale 0.35 the
  early offer adds 0-3 points of skipped area (H.264 T1: 7-10) over the static-block offer;
  at 0.5-0.7 it adds 5-10 points at 2 to 50 times the loss (AV1 T1 at 0.7: 54 % against
  44 % of the area, 1.07 % against 0.15 % of the frames' J; H.264 T1 at 0.5: 73 % against
  59 %, 6.6 % against 0.14 %). A block pre-analysis does not mark static and whose SAD is
  still small is where the full path gains most.
- Instructions (`frame_cost.py`, two forced layers, 24 frames, early 0.35 against 0):
  H.264 veryfast pool_vidyo1 T0 +4.96 %, T1 -0.85 %; pool_wildtrack_cam1 T0 +3.65 %, T1
  -1.77 %; AV1 veryfast (static_skip 0.35) T0 +0.42 %, T1 +0.62 %; VVC faster T0 +0.28 %,
  T1 +0.31 %. Stream sizes move by 0-3 bytes: it accepts almost nothing new and pays for
  the offers (in H.264 a block whose `P_Skip` vector is not zero builds that vector's
  prediction for its own test).

So there is no threshold at which the early test pays on this evidence: under 0.35 it costs
instructions for no skips, above 0.5 the loss grows faster than the area. No parameter was
landed (it would be 0 in every preset). What would change this: a rejection that costs
nothing for H.264's non-zero skip vector (a SAD bound from the analysis vector field), and
the unit-verdict cache below.

### The early test before the plan (early-static agent, 2026-12-03): landed, off

> Historical (before the one-path bundle, 81c79b7a3, 2026-12-03): names removed options.

Owner's requirement: the skip test runs FIRST, before motion search and mode decision, gated
positively and negatively by cheaper tests, one shared mechanism for every codec, one
threshold per preset. Landed as `decision.static_skip_early` (85de8078e; 0 in every preset,
preset_identity 387/387; landing conformance with it forced to 2 at every preset of all six
codecs: 732/732 streams bit-exact in every decoder). Code: `encoder/static_skip.rs` ("The
early test"), `static_test.rs` (`rows_within`).

**Profile first** (`frame_cost.py`, callgrind Ir per frame, gate build of main 16fee17a, 40
frames, 800 kbps; H.264 / AV1 / AV2 with two forced layers (T1 frames), HEVC / VP9 / VVC as
shipped (no layers: T0); static clip pool_vidyo1, moving clip crowd_mot17_09 in brackets):

| | frame | analysis | planner | `choose_inter_mode` | `encode_block` | loop filters | area with no residual / flagged static |
|---|--:|--:|--:|--:|--:|--:|--:|
| H.264 veryfast T1 | 16.8 (26.3) | 4.8 (6.0) | 0 | 2.8 (7.3) | 2.5 (6.4) | 0 | 70 % in skip runs / 70 % |
| AV1 veryfast T1 | 20.0 (30.1) | 5.6 (8.0) | 2.1 (2.3) | 3.1 (3.6) | 4.5 (7.9) | 1.4 (4.9) | 96 % / 20 % |
| AV2 faster T1 | 31.0 (40.2) | 6.3 (8.5) | 3.8 (4.5) | 7.2 (7.7) | 6.2 (9.8) | 3.8 (6.2) | 98 % / 22 % |
| HEVC faster T0 | 43.2 (50.6) | 5.5 (8.3) | 1.8 (3.2) | 5.8 (8.0) | 15.8 (16.6) | 4.5 (5.5) | 65 % / 30 % |
| VP9 veryfast T0 | 40.0 (51.4) | 6.1 (7.6) | 2.1 (3.6) | 7.3 (9.4) | 14.6 (20.3) | 5.4 (5.9) | 67 % / 27 % |
| VVC faster T0 | 88.9 (108.2) | 7.4 (9.7) | 6.6 (7.4) | 12.7 (16.7) | 35.3 (47.4) | 9.2 (10.4) | 53 % / 29 % |

- An H.264 skip-run member pays about 1,090 Ir (the test 697 per macroblock tested, the run
  write, edge copy and quantizer offset 395); a macroblock on the leaf walk 5,970.
- Callgrind cannot split a frame's cost by block outcome. The A/B of the built exit does:
  the superblocks it accepts cost 1,570 Ir per 16x16 before (AV1 T1; HEVC 2,600), the rest of
  the picture 4,400 (HEVC 12,400). So the frame averages overstate what a static block pays,
  and the flag, not the test, was the bottleneck: 20-30 % of the area is flagged static
  where 53-98 % ends with no residual.

**The design, as built.** One test (the 4x4 SAD test above) with one hierarchy in front:

1. *Free, per frame:* the camera is still (`noise_skip::camera_is_still`, the translation of
   the frame's camera model under 0.5 samples); read once a frame (`EarlyStatic::begin_frame`).
2. *Free, per block:* pre-analysis flags every cell static, or the analysis motion search
   bypassed the block's 64x64 on its zero-vector SAD (`SbSearch::Static`, SVT's test).
   Anything else is not offered and pays nothing.
3. *The samples:* the 4x4 SADs of the zero-vector residual against the reference, a row of
   8x8 cells per kernel call (`sad_quads_8x8_row`), luma first, stopping at the first row
   over the bounds; one compare per row.

It is offered to a whole superblock before the planner (`early_static_superblock`, in
`code_picture`), and an accepted one is coded as the codec's largest zero-vector skips
(`code_early_static_superblock`: a copy of the reference and the skip syntax; no plan, no
candidates, no prediction, transform or quantisation). Only the largest blocks take the
early offer; H.264's macroblock is its superblock, so its early offer is where a macroblock
joins a skip run (the samples are tested before the skip vector is predicted). A re-code
replays the same test. The late test (`decision.static_skip`, flagged leaves) is unchanged;
a block both tests take is tested at the larger scale.

**Offline proof** (`fit_gate.py --decision static`, new `--unit superblock` and `--offer
bypassed|near|all`; source analysis as shipped, 7 clips incl. vc1k android fast motion and
handheld_mot17_11, two rates, 90 frames, every leaf). Accepted share of ALL the area / worst
clip-and-layer J lost, T0 then T1, superblock unit:

| | flag only, scale 1 | flag or bypassed, 1 | flag or bypassed, 2 | every superblock, 1 |
|---|--:|--:|--:|--:|
| AV1 veryfast | 7.0 / 0.02, 14.5 / 0.02 | 18.6 / 0.15, 36.4 / 0.15 | 30.1 / 0.26, 40.5 / 0.23 | 23.7 / 5.2, 35.9 / 6.8 |
| AV2 faster | 5.8 / 0.00, 14.3 / 0.01 | 7.8 / 0.00, 21.3 / 0.01 | 20.2 / 0.05, 31.3 / 0.02 | 20.1 / 5.4, 46.5 / 9.6 |
| VP9 veryfast | 6.1 / 0.02, 12.5 / 0.01 | 6.1 / 0.02, 12.7 / 0.01 | 9.3 / 0.03, 17.7 / 0.02 | 14.2 / 5.1, 44.1 / 8.8 |
| VVC faster | 7.8 / 0.01, 14.0 / 0.02 | 6.6 / 0.01, 14.6 / 0.02 | 9.6 / 0.01, 19.2 / 0.02 | 28.3 / 7.8, 51.4 / 16.0 |

- The free gate is what makes the early test safe: offered to every superblock the worst
  clip loses 5-16 % of J at scale 1 (every leaf: 0.5-22 % from scale 0.5). So the review's
  "return from `choose_inter_mode` once a residual is inside the dead zone" (4.1 b) is not
  built: without scene evidence it is this losing test.
- One-position superblocks (`--offer near`) double the worst-clip loss for 1.5 points of
  area; leaves below the superblock add 3 points. Neither is offered.
- The replay does not see later frames. The first loop without the still-camera level lost
  +1.5 to +2.8 % J on vc1k android fast motion at every scale (replay: 0.15 %); with it
  +0.1 % (AV1 veryfast, scale 2).

**What an accepted superblock pays** (`frame_cost.py report --by call`, pool_vidyo1, early 1
against 0): AV1 veryfast T1, 119 superblocks (52.7 % of the area): 13,000 Ir each, was 25,000
(the test 5,500 including the failed tests of other offered superblocks, AV1's skip syntax
with its MV stack 3,500, the reference copy 1,000, the engine's walk 1,400). HEVC: test 0.63 M
and coding 0.41 M a frame for 73 superblocks. AV2: coding 1.58 M a frame, of which its
`encode_block` 1.32 M: its forced skip still predicts and measures the block before
`skip_next` is read (`block_coder/inter_search.rs`), an exact trim left for the AV2 backend.
AV1 predicted an accepted skip's three planes a second time; removed here (exact). The floor
is the test: a 4x4 SAD pass costs 3 to 5 copies of the samples. It is free only where the
analysis has read those samples against the same picture (analysis on the reconstruction:
`samples_within` then takes `PreAnalysis::reference_sad`).

**Measured and removed:** a 16x16 luma SAD in front of H.264's fused kernel (reject over 16
bounds): streams identical, H.264 veryfast T0 +1.0 %, T1 +2.6 % (failing macroblocks are
rarely that far over). A per-macroblock lookup of the bypass (0.33 M Ir a frame in H.264):
now per frame.

**Fast loops** (`nceval.quick --local --fast-loop`, 12 DEV clips, shipped layering, CPU =
instructions, ranking only; f531cfc5a, the landed code):

| rung | early | dJ | instructions | score |
|---|--:|--:|--:|--:|
| H.264 veryfast | 1 | +0.02 % | +0.85 % | +0.32 [+0.02, +0.65] worse |
| H.264 veryfast | 2 | +0.28 % | -17.18 % | -5.71 [-10.16, -2.65] better |
| HEVC faster | 2 | -0.03 % | -9.84 % | -3.06 [-5.12, -1.42] better |
| HEVC faster | 4 | +0.99 % | -16.88 % | -4.21 [-7.74, -1.81] better |
| AV1 veryfast | 2 | +0.25 % | -5.61 % | -2.97 [-4.90, -1.34] better |
| AV1 veryfast | 4 | +1.60 % | -10.58 % | -4.46 [-7.80, -2.00] better |
| AV2 faster | 2 | -0.04 % | -4.20 % | -0.73 [-1.40, -0.16] better |
| AV2 faster | 4 | +1.45 % | -12.42 % | -0.61 [-2.28, +0.50] better |
| VVC faster | 2 | -0.33 % | -2.91 % | -0.62 [-1.11, -0.24] better |
| VVC faster | 4 | +0.05 % | -5.84 % | -0.54 [-1.26, +0.04] better |
| VP9 veryfast | 2 | +0.15 % | -1.29 % | -0.38 [-0.74, -0.08] better |

- Scale 1 buys almost nothing (the bounds sit at the noise level: on pool_vidyo1 AV1 accepts
  8 % of T1 area at 0.5 and 57 % at 1); scale 2 is where still-camera clips fall 8-38 % in
  instructions (H.264 veryfast: chad -38 %, aboda -31 %, meva -31 %; HEVC faster: chad -24 %).
  Scale 4 costs +1 to +6 % J on those clips. One value, 2, is the candidate for every codec.
- Moving-camera clips are untouched (android, ios, handheld, ducks: |dJ| and |dCPU| under
  0.3 %).

**Adoption screens (2026-12-03): not adopted at scale 2; the fast-loop set was kind.**
Local screens, 63 clips, timed (instruction checks agree):

| rung | dJ | dCPU | score, upper bound | verdict |
|---|--:|--:|--:|---|
| HEVC faster, early 2 | +1.15 % | -3.34 % | +0.19, +0.82 | DOES NOT IMPROVE |
| H.264 veryfast, early 2 | +1.37 % | -6.36 % | -0.65, +0.08 | DOES NOT IMPROVE |

No preset is pinned. AV1, AV2, VVC and VP9 were not screened in this form.

- *Where it loses:* still-camera clips with people, sport or clean video-call content
  (HEVC: pool_crowd_pp22_027 +18.0 % J for -5.5 % CPU, uvg_volleyball +9.9 / -8.0,
  vidyo1_pristine +5.0 / -7.9; H.264: volleyball +10.1 / -16.1, vidyo1_pristine +6.9 / -15.7,
  caucafall +5.2 / -19.4). *Where it wins:* noisy CCTV with few movers (H.264: chad -29 %
  CPU, drones -24 / -26 %, chirla -22 %, wildtrack -20 %, each within +1.6 % J). The 12-clip
  DEV loop set holds the second kind and none of the first.
- *By metric* (the screen's points, BD-rate): MS-SSIM carries most (crowd_pp22 +34 %,
  volleyball +21 %), then PSNR-YUV (+11 / +12 %) and VMAF (+14 / +6 %). *By plane* at the same
  target rate: luma -0.21 to -0.48 dB (largest at the lowest rung: the bounds grow with the
  dead zone), chroma about 0 above rung 300. Exception: H.264 on vc1k android dark light
  loses in chroma only (U -0.10 to -0.58 dB): H.264 veryfast's
  `decision.static_skip_chroma_scale` 1.56 puts the early chroma bound at 3.1.
- *Not long-run decay:* squared error of the coded leaves, early 2 over off, per 50 frames of
  600 (`fit_gate.py fit --frames` on two records): crowd_pp22 1.11, 1.09, 1.10, 1.09, 1.08,
  1.09, 1.05, 1.04, 1.02, 1.03, 1.04, 1.05; volleyball 1.05 ... 1.03. Up from the first
  frames and level; the 150-frame window loses more than the 600-frame one.
- *No form of the free level separates the two kinds* (targeted loop: that screen's six
  worst and six best clips, HEVC faster, instructions; dJ / dCPU): scale 2 +4.00 / -12.5;
  scale 1.4 +2.04 / -6.6; the bypass and 75 % of the cells flagged static +3.70 / -10.7; and
  90 % flagged +2.49 / -8.2; 90 % flagged without the bypass +2.52 / -8.1. All on one line,
  dJ about -0.31 dCPU, the rung's front slope: superblocks that are static by the best
  scene evidence still lose when skipped between one and two bounds. A SAD scale cannot tell
  a block the full path leaves uncoded from one where it codes a small luma residual.
- *Roles* (same loop): HEVC faster, early 2 on the cadence's non-base frames only
  (`nonbase.decision.static_skip_early=2`): +1.03 % / -8.82 %, score -1.68 [-3.43, 0.00];
  on base frames only: +2.03 / -3.30, score +1.01. So in HEVC the non-base frames hold 70 %
  of the saving and a quarter of the loss. H.264 veryfast (its adaptive layers rarely run
  on these clips): non-base only 0.0 / -0.6; scale 1.4 everywhere +0.71 / -8.22, score -2.15
  [-3.28, -1.30]; scale 2 +2.49 / -18.2.
- *Next:* the band test and the skip-predictor rule (below).

**The band test (offline, 2026-12-03; engine form on branch `work/early-static-band`, not
landed).** Owner's hierarchy: total SAD, sub-block SAD, then a very small transform of the
downscaled difference. Replayed with `fit_gate.py fit --decision static --unit superblock
--offer bypassed --band HI,T,low|ac` (13 clips: that screen's worst and best and the android
dark clip; rungs 300 and 800; 90 frames; every leaf): a superblock is accepted at SAD scale 1,
or within HI bounds where every 8x8 cell's 2:1 downscaled 4x4 Walsh-Hadamard has |DC| and
|AC| within T dead zones of its plane (the labels' `LowFrequencies`: twice an orthonormal
8x8 coefficient). Accepted % of all the area / falsely accepted % of all the area / J lost
% of the frames (one-frame loss: relative only), HEVC faster:

| clip | SAD 1 | SAD 1.4 | SAD 2 | 1 + band(3, T 1, DC + every AC) | 1 + band(3, 1, DC + 2 lowest) |
|---|--:|--:|--:|--:|--:|
| chirla | 22.9 / 0.0 / 0.001 | 42.4 / 0.1 / 0.003 | 61.8 / 0.4 / 0.034 | 52.3 / 0.1 / 0.004 | 59.4 / 0.2 / 0.014 |
| chad_4 | 14.2 / 0.0 / 0.000 | 37.5 / 0.1 / 0.001 | 60.5 / 0.2 / 0.005 | 52.2 / 0.1 / 0.001 | 64.3 / 0.2 / 0.003 |
| drone c004 | 22.0 / 0.1 / 0.005 | 43.6 / 0.3 / 0.017 | 64.9 / 1.1 / 0.058 | 54.6 / 0.2 / 0.009 | 63.4 / 0.3 / 0.012 |
| meva_school | 7.2 / 0.0 / 0.000 | 25.5 / 0.0 / 0.001 | 51.1 / 0.2 / 0.003 | 51.9 / 0.1 / 0.001 | 61.6 / 0.3 / 0.010 |
| caucafall | 35.0 / 0.3 / 0.008 | 53.5 / 0.8 / 0.022 | 65.3 / 1.5 / 0.052 | 57.1 / 0.3 / 0.009 | 60.4 / 0.3 / 0.009 |
| crowd_pp22_027 | 34.1 / 9.6 / 0.385 | 39.7 / 12.6 / 0.707 | 43.5 / 15.0 / 1.225 | 37.0 / 10.9 / 0.506 | 38.0 / 11.4 / 0.587 |
| volleyball | 62.7 / 1.0 / 0.035 | 74.2 / 2.4 / 0.126 | 79.5 / 4.1 / 0.305 | 75.4 / 2.4 / 0.116 | 77.2 / 3.0 / 0.173 |
| vidyo1_pristine | 46.0 / 1.4 / 0.066 | 56.9 / 2.6 / 0.191 | 63.3 / 4.5 / 0.485 | 53.2 / 1.7 / 0.098 | 54.3 / 1.8 / 0.116 |
| fit_pan_pp22_068 | 13.3 / 4.5 / 0.158 | 15.1 / 5.3 / 0.245 | 16.1 / 6.0 / 0.341 | 13.9 / 4.7 / 0.175 | 14.1 / 4.8 / 0.189 |
| android dark light | 19.4 / 0.7 / 0.016 | 27.2 / 1.5 / 0.043 | 31.6 / 2.8 / 0.098 | 21.2 / 0.8 / 0.020 | 21.2 / 0.8 / 0.020 |

- Band(3, 1, DC + every AC) keeps 85-100 % of SAD-2's area on the CCTV clips at a third to a
  tenth of its loss and puts the losers at about the SAD 1 to 1.4 level. T 0.5 accepts
  nothing over SAD 1; T 2 loses as SAD 2 does. H.264 veryfast: the same pattern (chirla
  80.8 / 0.1 / 0.020 against SAD 2's 82.2 / 0.4 / 0.049; vidyo1_pristine 69.8 / 0.5 / 0.073
  against 75.1 / 1.8 / 0.323; volleyball barely helped: 88.4 / 0.4 / 0.102 against 89.3 /
  0.7 / 0.151).
- **Its cost with the existing kernels rules that form out** (`frame_cost.py`, pool_vidyo1,
  band 3 against off, `downscale_2x` + `h264_hadamard_4x4` per cell through per-unit views):
  HEVC faster +30.1 % a frame, AV1 veryfast T0 +46.1 % / T1 +41.2 %, H.264 veryfast T0
  +54.3 % / T1 -6.1 %: about 150,000 Ir per superblock in the band against the 25,000-42,000
  of its full decision. It needs one fused row kernel (2x2 sums of the difference, 4x4 WHT,
  max |DC| and |AC| per cell, ending at the first failing cell) in every ISA tier; by a count
  of its operations (not measured) about 8,000 Ir per 64x64, which would leave an accepted
  in-band superblock at about 20,000 Ir. Not written.
- **What the false accepts at SAD 1 are** (`fit --coded-as`, HEVC faster): on crowd_pp22_027
  the accepted area is 67 % zero-vector skips and 31 % residual-free skips at ANOTHER vector
  (the merge candidate), which carry 97 % of the loss (0.373 of 0.385); fit_pan 37 % / 98 %;
  no intra, 1-2 % coded. Offering flagged superblocks only cuts that loss 26-30 times and
  the area 2.5-4.5 times. H.264's `P_Skip` already has the condition by syntax
  (`zero_skip_vector`): its false accepts on the same clips are 1.5 % and 1.4 % of the area
  against HEVC's 9.6 % and 4.5 %. Next level, one engine rule: an early skip only where the
  codec's first skip / merge predictor is the zero vector (experiment for HEVC on the band
  branch, fb7fdce1e: `zero_skip_vector` answers from `first_merge_vector`).

- **The band and the rule in a loop** (the targeted set, HEVC faster; dJ only: the
  instruction column is the slow form's): SAD 2 +4.00 %; band 3 +1.31 % (volleyball +2.5
  from +9.9, vidyo1_pristine +0.4 from +5.0, crowd_pp22 +6.5 from +18.0, fit_pan +2.6 from
  +5.2; the six CCTV clips within +0.9); band 2 +1.35 %; band 3 on non-base frames only
  +0.62 %; band 3 with the skip-predictor rule +0.71 % (crowd_pp22 +3.0, fit_pan +0.6); band 3
  with the rule on non-base frames only +0.23 % (crowd_pp22 +1.1, every other clip within
  +1.0). The rule is one engine default on the band branch (d836d25ca:
  `CodecBackend::zero_skip_vector` answers from `skip_vector`, which every zero-vector codec
  implements; landing conformance with band and rule forced on: 732/732).
  H.264 veryfast (`P_Skip` has the rule by syntax): band 3 +0.21 % against SAD 2's +2.49 %
  (volleyball +4.0 from +10.1, vidyo1_pristine 0.0 from +6.9, caucafall -0.1 from +5.2,
  crowd_pp22 +0.6 from +5.2); band 2 +0.20 %.
- **The cheap form of the band** (not built): the source's half level exists (the frame's
  pyramid; `Downsample::Filtered` is the rounded 2x2 mean; VP9 veryfast decimates,
  `analysis.pyramid_downsample = 2`, so not there). The reference's does not: since 174319cec
  a slot's half level is made from that frame's INPUT, on both analysis paths. So: one
  `downscale_2x` of the reconstruction per reference picture (0.20 M Ir a 720p frame) or
  per offered superblock, then a 4x4 Hadamard with max |coefficient| per tile of the two
  half levels' difference, 64 tiles a 64x64. The labels' `LowFrequencies` are already that
  difference of rounded means, so the offline table stands for it.

**VP9 and VVC get no bypass** (for the nc-analysis owner): `analysis.zero_gate_cell` is 64
(the superblock's average zero-vector SAD) at H.264 veryfast, AV1 veryfast and HEVC faster and
32 at AV2 faster; VP9 veryfast and VVC faster do not set it and take the engine default 0
(the worst moving 8x8 cell), so 17-20 % of a static clip takes the bypass against 66-77 %.
VP9 faster and fast pin 64, so VP9 veryfast is a checkerboard. It changes the search too:
it needs its own loop.

**What a coding-side exit cannot reach** (AV1 veryfast T1, 20.0 M): analysis 5.44 M
(pre-pass 1.36, `Fields::store` 0.90 whatever the content, still tracker 0.45, `frame_noise`
0.30, global fit 0.21, `zero_grid` 0.33) and the rate plan 1.36 M (`temporal_noise` 0.94,
`Complexity::from_preanalysis` 0.39).

**Not built, with the reason:**
- Skip runs for the 64x64 codecs (review 1.3): a skipped superblock is one skip block there;
  what a run would save is the per-superblock copy (1,000 Ir of 13,000 in AV1) and, on unread
  frames, the copy itself. Each codec's skip syntax per superblock, read: H.264 one
  `mb_skip_flag` per macroblock (the run loop exists); HEVC split flag, skip flag, merge
  index and the CTU's SAO syntax, 3,100 Ir measured; AV1 partition, skip, segment, CDEF,
  reference and mode symbols with the MV stack scan for the mode contexts, 3,500 Ir; VP9 and
  VVC the same kind (not measured apart); AV2 12,000 Ir until its forced skip stops
  predicting.
- One read for the static test and the variance (review 4.8): a new fused kernel in three
  ISA tiers; with the early offer limited to the largest blocks and stopping at the first
  failing row the double read is small (not measured apart).
- The Hadamard middle: the 4x4 SADs come out of the same kernel call as the cell SADs, so
  there is no undecided middle left to refine at the fitted scale.

### The skip test at the codec's skip vector (early-static2 agent, 2026-12-03 04:30; in progress, not landed)

Owner's direction (2026-12-03): ONE engine skip test, "does the codec's skip candidate leave
a residual that quantises to zero"; the static case is that test with a zero candidate (its
free gate is the static flag / bypass); no refusal rule; statistics the analysis has are
re-used; a transform-type level is required for non-zero candidates. Modelled on openh264
(read: `svc_base_layer_md.cpp` `WelsMdInterMb` / `WelsMdPSkipEnc`, `svc_encode_mb.cpp`
`WelsTryPYskip` / `WelsTryPUVskip`): context gate (a neighbour or the co-located MB was a
skip), real MC at the quarter-pel skip vector into a buffer that becomes the reconstruction,
SAD accept against the SAD predicted from neighbouring skips, then the real DCT + quantiser
with a max per 4x4 (isolated +-1 levels tolerated), all before its motion search. SVT-AV1
RTC (read: `product_coding_loop.c` `lpd1_should_perform_tx`, `fast_loop_core_light_pd1`,
`motion_estimation.c` `me_static_b64_bypass`): the test is an energy score
(`100 * SSE < th * area * qp_index`, neighbour skip / NEAREST context, an RD estimate) on the
MDS0 winner, after ME and after every candidate's prediction.

Branch `work/early-static2` (worktree `~/nanocodec-data/worktrees/early-static2`, WIP commits
on top of the band branch rebased on main 5f9f325b1). Scratch
`~/nanocodec-data/scratch/early-static2/`.

Built so far:

- **`Dsp::half_hadamard_row_peaks`** (`nc-dsp/src/pixel/hadamard_peaks/`: scalar, AVX2,
  AVX-512, NEON, simd128; checkasm passes on AVX2, AVX-512 and simd128; NEON compiles,
  not run on the Jetson yet; the hot loop's disassembly not reviewed yet): a row of 8x8
  cells of source and prediction at full resolution, the rounded 2x2 means made in-register,
  4x4 Hadamard of the difference, max |DC| and max |AC|. No reference half level is stored:
  the level is by construction that of the samples the block predicts from, at any
  whole-sample displacement, so the temporal-structure question and VP9 veryfast's decimated
  pyramid do not arise. `static_test::low_frequencies_within` calls it a row of cells at a
  time (`strips_within`); a unit test holds it to the labels' slow `low_frequencies`.
- **Cost** (`frame_cost.py`, band 3 against early 0, 24 frames, 800 kbps; zero-vector engine
  as on the band branch): pool_vidyo1 HEVC faster T0 -4.41 % a frame (slow form +30.1 %),
  H.264 veryfast T0 +1.83 % / T1 -2.34 % (slow T0 +54.3 %), AV1 veryfast T0 +1.73 % / T1
  -4.82 % (slow +46.1 / +41.2); crowd_mot17_09 HEVC -0.36 %, H.264 +0.05 / -0.65, AV1 -0.93 /
  -3.10. The band level is 0.45 M Ir a HEVC frame; the 4x4 SAD rows before it 1.06 M.
  (`remote-out/k1-*` in the worktree; before the `array::map` fix in the kernel.)
- **`static_test::Displacement`**: every evidence function reads the reference at a
  whole-sample displacement (even, so chroma is whole too). The engine still passes zero.
- **Labels** (`--label-static-trials`): `static_skip_mv`, `static_analysis_mv`,
  `static_analysis_best_sad`, `static_skip_sads`, `static_skip_low`,
  `static_skip_copy_error` (docs/analysis/nn-dataset-schema.md).
- **Replay** (`fit_gate.py fit --decision static`): `--skip-vector zero|refuse|at`,
  `--context analysis|skip|either` (openh264's neighbour / co-located skip gate),
  `--sad-accept` (its predicted-skip-SAD accept), `--better M` (the owner's free reject:
  the analysis search's SAD times M under the candidate's). Records: `remote-out/rec`
  (HEVC faster, AV1 veryfast, 13 clips, rungs 300 and 800, 90 frames, every leaf,
  `analysis.recon_reference=1`). Recording needs the clips in a `eval/clipset/dev-*.json`
  (a temporary untracked file was used) and runs on the build box with `--data` clips.

**The design both implementers build to: `docs/handoff/inter-pipeline-design.md`** (with its
addendum): one test at the codec's skip vector, one scale, one residual summary the ranking
reads, five codec hooks (`skip_vector`, `predict_at`, `dead_zones`, the skip syntax,
`max_leaf_log2`), the per-slot 16x16 skip record later (its main consumer is the analysis-side
one-position gate).

**Replay, 2026-12-03 04:35** (`scratch/early-static2/rp-{hevc,av1}-*.txt|json`, table script
`rptab.py`; records `remote-out/rec`: 13 clips, rungs 300 + 800, 90 frames, every leaf,
`analysis.recon_reference=1`; superblock unit, band 3 / T 1; accepted % of all area / falsely
accepted % / J lost %):

- *Where the candidate is* (share of area, HEVC faster; AV1 veryfast in brackets):
  crowd_pp22_027 not zero 52.9 (66.8), of it a whole-sample copy 0.9 (1.9), fractional 52.0
  (64.9), fractional and coded residual-free there by the full path 21.5 (39.1); fit_pan 82.2
  (83.8) / 10.3 (13.9) / 72.0 (69.9) / 36.0 (40.4); fit_crowd 58.4 / 1.7 / 56.7 / 26.1 (33.5);
  mot20_06 52.8 / 6.0 / 46.7 / 13.1 (17.6); vidyo1_pristine 28.0 / 1.9 / 26.1 / 5.2;
  volleyball 12.1 / 0.6 / 11.5 / 2.2 (4.9); the five CCTV clips 0.8-6.9 not zero. So the
  value is behind FRACTIONAL candidates: `predict_at`.
- *Test at the candidate, whole-sample only, gate "analysis vector == candidate"*: the
  refusal rule's numbers (crowd_pp22 22.6 / 0.8 / 0.054 against 32.5 / 7.8 / 0.321 at zero),
  +2.5 points of area on fit_pan only.
- *openh264's context gate* (a neighbour or the co-located area was a skip) is true on
  94-99 % of all area here: not a gate. Behind our test it adds area on static-ish clips at
  no loss (otw399 22.1 -> 52.0 at 0.009) but loses 0.18-0.31 % J on the four crowd / pan
  clips; alone at the zero candidate it is "offer everything" (fit_pan 6.1 % J). Not used for
  the zero candidate (the Scene gate stays).
- *openh264's predicted-SAD accept*: +8 to +12 points on CCTV at 0.15-0.19 % J (chirla
  0.005 -> 0.155). Not taken.
- *"Analysis found materially better" reject* (ratio 1.5, 2): no change behind the analysis
  gate; to be fitted on fractional candidates.

**Engine, on the branch (WIP, early switch 0 in every preset):** the test runs at the
codec's skip candidate (`Encoder::skip_candidate`): a whole-sample candidate reads the
reference at the displacement and an accepted block is one copy
(`still_skip::copy_skip_prediction`); any other candidate is predicted by the codec into the
reconstruction (`CodecBackend::predict_at`, luma first, chroma only on a luma pass,
`static_test::planes_within`) and an accepted block keeps it. Gate at a moving candidate:
the analysis vector is the candidate to within a sample. `predict_at` exists for HEVC
(`predict_skip_planes`, the CU's luma / chroma interpolation), AV1 (regular filter, which
an armed skip then codes: `choose_interp_filter`; not under the syntax stress test nor
against a held, scaled reference) and VVC (`inter::predict_cu_view` straight into the
reconstruction; its armed CU still predicts once more in `code_unit`: a trim left). Not
yet: VP9 (its coded vector is refined to high precision and its filter and mode are chosen
inside `predict_inter_block`: the hook must return the prediction that function will code)
and AV2 (`BlockCoder::predict_inter` chooses the block's filter in a switchable frame; its
forced skip also still predicts and measures before `skip_next`): both default to "not
offered" for candidates that are not a whole-sample copy. H.264 still tests `P_Skip` in its
backend (`static_skip_holds`); folding it in needs `skip_vector(block, after_run)`.
NEON checkasm: ok on the Jetson (5,647,916 cases).

When implementer 1's typed views land (`nc_analysis::views`, branch `work/recon-main`
686464a0d), three reads swap to them, one line each: `worst_analysis_cell`
(`pre.reference_sad(cell)` -> `Residual::zero_sad(cell)`), `EarlyStatic::begin_frame`
(`motion.sb` search paths -> `Residual::search_path(col, row)`), `square_search_vector` /
`square_search_sad` (`motion.fine` / `aggregated` -> `Residual::fine()` / `aggregated()`).

**Landed:** the kernel, 84c83ff63 (exact, no caller on main). Everything else is on
`work/early-static2` (one squashed WIP commit on main + small ones), which lands only after
implementer 1's single-path bundle. Checked there (before H.264's hook): `preset_identity`
387/387 against main, landing conformance with `decision.static_skip_early=3` forced
732/732, encoder 435 tests. `predict_at` also exists for H.264 now (the labels use it; its
backend test is not folded in yet).

**First loop of the test AT the candidate** (HEVC faster, early 3, moving candidates gated by
"analysis vector within one sample", predicted path on; targeted 12 clips, instructions;
`scratch/early-static2/tg-hevc-e3.json`): dJ +1.33 %, dCPU -7.27 %, score -0.91
[-2.36, +0.39]. Per clip dJ / dCPU: fit_pan +5.10 / -4.1, crowd_pp22_027 +3.52 / -2.8,
volleyball +2.27 / -9.7, chad +1.26 / -14.2, fit_crowd +1.17 / -6.3, otw399 +1.14 / -6.9,
vidyo1_pristine +1.04 / -4.7, mot20 +0.65 / +0.6, caucafall +0.40 / -5.8, drone -0.01 /
-8.5, chirla -0.23 / -8.3, meva -0.25 / -15.5. No better than the zero-vector band (+1.31 %;
+0.71 % with the refusal rule) and fit_pan worse (+2.6 / +0.6 before): the gate for
fractional candidates is too loose (it also lets sub-sample candidates past the scene gate).
frame_cost (`remote-out/k2-*`): pool_vidyo1 T0 -3.58 % a frame, crowd_mot17_09 -0.18 %; the
predicted path's test is 0.13-0.22 M Ir a frame. NEXT: the second record
(`remote-out/rec2`: evidence at fractional candidates through `predict_at`; HEVC faster, AV1
veryfast, H.264 veryfast) and its replay (`scratch/early-static2/replay2.sh`, tables with
`RP=rq python3 rptab.py CODEC VARIANT...`): fit the gate (`--analysis-reject`, `--better`,
scene gate for sub-sample candidates) BEFORE another loop.

**Second replay, 2026-12-03 05:35** (`remote-out/rec2`, with the evidence at fractional
candidates; `scratch/early-static2/rq-*`; HEVC faster; accepted % of all area / falsely
accepted % / J lost %):

| clip | refuse | at the candidate, gate = analysis vector within a sample | + reject where the analysis SAD x 1.1 < the candidate's | + reject where the analysis SAD < the candidate's (ratio 1.0) |
|---|--:|--:|--:|--:|
| fit_pan_pp22_068 | 6.8 / 0.4 / 0.017 | 44.5 / 8.3 / 1.306 | 41.0 / 6.2 / 0.478 | 26.3 / 2.5 / 0.173 |
| fit_crowd_pp22_039 | 7.6 / 0.3 / 0.009 | 28.9 / 4.4 / 0.445 | 28.0 / 3.9 / 0.226 | 18.9 / 1.3 / 0.060 |
| crowd_pp22_027 | 23.2 / 1.0 / 0.043 | 37.8 / 3.8 / 0.347 | 36.6 / 3.0 / 0.155 | 32.8 / 1.9 / 0.079 |
| crowd_mot20_06 | 12.5 / 0.3 / 0.011 | 18.3 / 2.0 / 0.243 | 17.3 / 1.3 / 0.077 | 14.6 / 0.4 / 0.016 |
| volleyball | 70.4 / 1.2 / 0.038 | 73.0 / 2.4 / 0.328 | 72.5 / 1.9 / 0.083 | 71.5 / 1.3 / 0.044 |
| vidyo1_pristine | 42.8 / 0.3 / 0.008 | 46.1 / 1.6 / 0.133 | 45.6 / 1.3 / 0.071 | 43.6 / 0.4 / 0.014 |
| CCTV (5 clips) | 50-53.5 / <= 0.3 / <= 0.007 | +0.2-0.5 points, <= 0.072 | <= 0.025 | as refuse |

- The fractional candidates are reachable: +10 to +20 points of the picture on the moving
  clips. The analysis-vector gate alone is far too loose (the first loop's result); the
  owner's free reject ("the analysis search found better") is what makes it safe, and the
  ratio is 1.0: the candidate's luma SAD must not exceed the search's. Under 1 it also
  rejects every static block (the search's SAD at zero IS the zero SAD): 0.9 accepts nothing.
- `--analysis-reject` (the analysis SAD against 1 or 2 bounds a block): no effect at all.
  A band threshold of 0.5 dead zones: halves the static clips' area. Neither taken.
- AV1 veryfast: the same pattern (`rq-av1-*`; fit_pan 5.2 -> 42.6 at 0.837 % J ungated,
  40.3 at 0.248 with ratio 1.1).
- `--scene-small` (scene gate for candidates under a sample) could not be replayed: the
  records keep no vector magnitudes (`skip_small` is derived at record time; record again
  to use it).

In the engine since then (`Encoder::found_better`): a moving candidate is offered only with
analysis on the reconstruction (`frame.on_reference`: the search's SAD is against the picture
the block predicts from), where the analysis vector is within a sample of it, and is
rejected where its luma SAD (one `Dsp::sad` of the block: on the reference at the
displacement, or on the codec's luma prediction) is over the search's. The design doc wants
this ratio shared with `analysis_zero_prune`: not done (the ratio is the constant 1.0 in
`found_better` for now). **Loop with the reject**
(`scratch/early-static2/tg-hevc-e3b.{log,json}`; HEVC faster, early 3, targeted 12 clips,
`--both-param analysis.recon_reference=1`, instructions): dJ +0.45 %, dCPU -7.27 %, score
-1.79 [-3.20, -0.61]. Per clip dJ / dCPU: crowd_pp22_027 +2.24 / -2.4, fit_pan +1.84 / -3.1,
volleyball +1.83 / -9.1, mot20 +0.56 / +0.2, vidyo1_pristine +0.44 / -3.7, otw399 +0.30 /
-6.5, chirla +0.15 / -7.6, caucafall +0.03 / -5.9, fit_crowd -0.20 / -4.5, meva -0.36 /
-13.9, chad -0.45 / -17.3, drone -0.97 / -11.9. Volleyball's loss is the zero candidate's
(it was +2.5 under the refusal rule); crowd_pp22 and fit_pan are the fractional path's
remaining false accepts. **AV1 veryfast, same loop** (`tg-av1-e3b.{log,json}`): dJ +0.16 %,
dCPU -1.90 %, score -0.93 [-1.89, -0.18]; per clip otw399 +1.50 / -2.9, fit_crowd +0.36 /
-1.6, chirla +0.28 / +1.6, vidyo1_pristine +0.22 / -0.8, fit_pan +0.12 / -1.5, volleyball
+0.11 / -4.5, crowd_pp22 -0.19 / -0.3, chad -0.15 / -8.5, meva -0.34 / -1.7 (shipped
layering: few disposable frames on these clips).

Ratio 1.0 in the replay for the other two codecs (`rq-{av1,h264}-at-b10`): AV1 veryfast as
HEVC (fit_pan 5.2 -> 25.4 % of the area at 0.083 % J, crowd_pp22 14.3 -> 30.0 at 0.044,
fit_crowd 5.2 -> 14.3 at 0.025, the static clips as under refusal). **H.264 veryfast does
NOT fit this gate** (its unit is the 16x16 macroblock; record made with its shipped
`decision.static_skip` off): against "refuse" the test at `P_Skip`'s vector with band 3 and
ratio 1.0 LOSES area on the static clips (volleyball 88.0 -> 84.7 %, vidyo1_pristine 69.5 ->
64.9: the reject also drops zero-candidate macroblocks whose 16x16 search found a better
vector) and still loses on the moving ones (fit_pan 25.8 % at 0.674 % J against 20.6 at
0.023; crowd_pp22 0.245 against 0.129). So folding H.264's `P_Skip` test into the engine
test needs its own fit first (the reject only for moving candidates, as the engine does it,
which this replay variant did not separate; and a 16x16 block's band scale), not a straight
port of the 64x64 codecs' gate.

**Branch head checked (build box, 05:52):** fmt, clippy `--workspace --all-targets -D
warnings`, encoder 435 tests, `preset_identity` 387/387 against main, landing conformance
732/732 with `decision.static_skip_early=3` forced, and 732/732 with
`analysis.recon_reference=1` forced beside it (the moving candidates' path, which only runs
with analysis on the reconstruction). `scratch/early-static2/check3.log`.

Not built yet, in order: `predict_at` for VP9 / AV2 and H.264's test folded in
(`skip_vector(block, after_run)`); a record with the fractional candidates' evidence and its
replay (gate: candidate rounded to the pel grid equals the analysis vector and its SAD under
the reject level; the better-reject ratio, shared with `analysis_zero_prune`; H.264 in it);
one scale and one verdict per largest block (the late / early split and the top-down
re-offer go); the residual summary read by the ranking (`skip_no_refine_lambdas`, AV1's
`pre_tx_skip` onto dead-zone units, identity-checked first); renames (`decision.early_skip`,
"skip test"); THIRD_PARTY.md (openh264 flow); targeted loop with crowd_pp22_027, volleyball
and vidyo1_pristine in it; screens; the per-slot record and the analysis gate last.
Kernel landing (exact) still needs: NEON checkasm on the Jetson, `preset_identity`.
Disassembly (AVX2, gate binary): the step loop is register-only (no calls, no stack use
inside; three load forms for 4 / 2 / 1 cells sharing one fold); the loop function was not
inlined into its two callers (maxima through the stack): now `inline(always)`.

**H.264 and the gate: measured, 2026-12-03 06:30** (records `remote-out/rec2`, H.264 veryfast,
13 clips, shipped layers, `decision.static_skip` off in the record; macroblock unit, band 3,
SAD scale 1, chroma scale 1; accepted % of all area / falsely accepted % / J lost %). The
"does not fit" above was two faults of the replay, not of H.264:

| clip | refuse | at `P_Skip`'s vector, ratio 1.0, as replayed before | reject for moving candidates only | and a `P_Skip` the full path coded counted as one | no reject | ratio 1.1 |
|---|--:|--:|--:|--:|--:|--:|
| fit_pan_pp22_068 | 20.6 / 0.2 / 0.023 | 25.8 / 7.4 / 0.674 | 31.4 / 7.4 / 0.679 | 31.4 / 0.4 / 0.073 | 47.5 / 1.8 / 0.630 | 40.8 / 0.8 / 0.147 |
| fit_crowd_pp22_039 | 29.3 / 0.1 / 0.011 | 25.7 / 3.2 / 0.175 | 35.0 / 3.2 / 0.178 | 35.0 / 0.3 / 0.066 | 40.6 / 0.9 / 0.360 | 38.7 / 0.5 / 0.118 |
| crowd_pp22_027 | 51.4 / 0.6 / 0.129 | 48.2 / 2.2 / 0.245 | 55.8 / 2.3 / 0.252 | 55.8 / 0.7 / 0.168 | 59.8 / 1.3 / 0.378 | 58.2 / 0.9 / 0.214 |
| crowd_mot20_06 | 26.8 / 0.0 / 0.001 | 20.8 / 0.9 / 0.057 | 28.9 / 0.9 / 0.057 | 28.9 / 0.1 / 0.013 | 33.9 / 0.5 / 0.192 | 31.5 / 0.1 / 0.027 |
| volleyball | 88.0 / 0.3 / 0.076 | 84.7 / 0.3 / 0.088 | 88.3 / 0.3 / 0.095 | 88.3 / 0.3 / 0.091 | 88.8 / 0.4 / 0.180 | 88.6 / 0.3 / 0.115 |
| vidyo1_pristine | 69.5 / 0.1 / 0.018 | 64.9 / 0.4 / 0.052 | 70.6 / 0.5 / 0.060 | 70.6 / 0.1 / 0.034 | 72.8 / 0.3 / 0.114 | 72.1 / 0.2 / 0.053 |
| otw399 | 42.7 / 0.1 / 0.012 | 42.0 / 1.6 / 0.042 | 44.7 / 1.6 / 0.043 | 44.7 / 0.1 / 0.014 | 45.2 / 0.2 / 0.033 | 45.1 / 0.2 / 0.019 |
| chirla, caucafall, chad, drone, meva | 79.3-81.0 / <= 0.1 / <= 0.019 | 1.2-3.6 points less | as refuse | +0.0-0.2 points, <= 0.021 | <= 0.050 | <= 0.022 |

- *The area lost on static clips* (volleyball 88.0 -> 84.7) was the replay's `--better`
  applied to ZERO candidates too: a macroblock whose 16x16 search preferred another vector
  has a search SAD under its zero SAD. The engine asks the reject of moving candidates only
  (`found_better`); the replay now does the same, and the loss is gone (88.3).
- *The J lost on moving clips* (fit_pan 0.674 %) was 0.605 points an accounting fault: the
  label dump has no skip flag for H.264 and its CAVLC `P_Skip` writes no bits when coded, so
  a `P_Skip` the full path coded itself AT that vector (coded error = the skip copy's error,
  0 bits) was charged a whole lambda as a false accept (7.0 of the 7.3 falsely accepted
  points of area). `at_skip_vector` now counts a block coded at the skip vector with the
  displaced copy's own error as residual-free there (the zero vector's rule). In-memory
  correction on rec2 for the table above; a new record reproduces it from the tool.
- *The unit* (16x16 against the superblock's cells): with the two faults gone H.264 at ratio
  1.0 is in the 64x64 codecs' range (fit_pan +10.8 points of area for 0.050 points of J;
  HEVC +19.5 for 0.156), so the unit needs no rule of its own.
- *The chroma bound* (H.264 veryfast ships chroma scale 1.56): no effect in the replay
  (chroma scale 1.56 against 1.0 moves accepted area by at most 0.4 points on chirla and J
  lost by at most 0.005 on any clip).
- *The analysis vector at 16x16 against 8x8, and `P_Skip`'s vector inside skip runs*: not
  separable in these records (the record was made with the test off, so its skip vectors
  are the full path's; with the test on, more left neighbours are zero-vector skips). The
  targeted loop below is the measurement of the whole.
- *The late test's SAD-only accept* (H.264's own `static_skip_holds`: a block pre-analysis
  marks static, at a moving `P_Skip` vector, on the 4x4 SADs alone, no gate, no reject): not
  in the record (`decision.static_skip` was off in it). It is gone from the code: with the
  early switch on, every moving candidate takes the one gate and reject.

**H.264 folded in (06:30).** H.264's `P_Skip` test is the engine's: `try_static_skip`,
`static_skip_holds`, `SkipPrediction`, `zero_skip_vector`, `joins_skip_run`,
`copy_skip_run`, `static_skip_vector` and the `ZERO_STATIC_SKIP` constant are deleted, and
`StaticSkipTest` (what the engine told a backend's own test) became the engine-internal
`AcceptedSkip` (vector, predicted, within noise). Hooks now: `skip_vector(block, after_run)`
(H.264: zero right of a zero-vector skip still to be written, else its predicted vector),
`predict_at`, `dead_zones`, `arm_skip(block, mv) -> bool` (H.264 arms only its predicted
vector: `P_Skip` carries none) and `code_skip_run` (H.264 only: one skip symbol per
macroblock; reason in its doc). A skip-run member is a zero candidate; the run's copy is the
engine's. With the early switch off the late test is as before (a static block, at the
candidate, SADs alone): identity. Behaviour that changes only under switches no preset
ships: `h264.skip_pred_sad` no longer screens the skip test (only the coded macroblock's
zero test), and a noise skip (`decision.noise_skip`) of an H.264 block whose `P_Skip` vector
is not zero is no longer re-tested at that vector (it is decided as usual).

**H.264 targeted loop, 85efcc3b5** (`scratch/early-static2/tg-h264-e3.{log,json}`, old switch
value 3 = band 3 behind the 4x4 SADs; 12 targeted clips, instructions, both sides
`analysis.recon_reference=1`): veryfast dJ +0.70 %, dCPU -6.14 %, score -1.44 [-4.03, +0.75];
medium +0.37 / -12.10, -2.27 [-4.44, -0.68]. Per clip dJ / dCPU, veryfast: volleyball +4.14 /
-7.1, fit_pan +1.78 / +5.3, fit_crowd +1.40 / +4.1, crowd_pp22 +0.97 / +0.8, chirla +0.82 /
-11.1, vidyo1 +0.52 / +1.3, otw399 +0.33 / -2.6, mot20 +0.12 / +4.3, chad +0.07 / -28.0,
caucafall -0.07 / -8.4, meva -0.14 / -17.6, drone -1.41 / -8.5; medium: volleyball +2.16 /
-11.6, fit_pan +1.64 / -0.6, crowd_pp22 +0.86 / -2.7, otw399 +0.73 / -5.3, the rest within
+0.40, meva -0.74 / -33.6. On the moving clips the test COSTS instructions at veryfast.
Profile (`frame_cost.py`, fit_pan, 24 frames, `remote-out/k3-pan-h264`, log
`scratch/early-static2/k3-pan-h264.log`): T0 +4.64 % a frame (42.82 M -> 44.81 M), T1 +4.15 %.
Added per T0 frame, self: `static_skip_test` +0.54 M, `rows_within` +0.51 M,
`sad_quads_8x8_row` +0.49 M (+0.16 M in its dispatch), `row_peaks_avx2` +0.39 M,
`planes_within` +0.35 M, `skip_vector` +0.35 M (+0.15 M `skip_mv_from`), `sad::<16>` +
`luma_sad` 0.30 M, `scaled` 0.13 M and `zero_dc_threshold_4x4` 0.11 M (the bounds, derived per
macroblock); saved: sub-pel variance -0.31 M, `choose_inter_mode` -0.26 M, `code_macroblock`
-0.22 M and smaller. So about 1.2 M of the 3.5 M added was the 4x4 SAD rows and 0.24 M the
per-block bounds.

**The test without the 4x4 SAD rows (replay, then built).** Replay of rec2 (in memory, the
tool's own `levels` pieces; HEVC faster, AV1 veryfast, H.264 veryfast with its `P_Skip`
counted; gate = at the candidate, ratio 1.0, moving only): "frequencies alone" (each cell's
Hadamard DC and AC within one dead zone, luma and chroma; no SAD decides) against "4x4 SADs
first, frequencies only over them" (the form looped above), accepted % of all area / J lost %:

| clip | HEVC SADs first | HEVC frequencies | AV1 SADs first | AV1 frequencies | H.264 SADs first | H.264 frequencies |
|---|--:|--:|--:|--:|--:|--:|
| fit_pan_pp22_068 | 26.3 / 0.174 | 25.9 / 0.161 | 25.4 / 0.083 | 24.7 / 0.074 | 31.4 / 0.073 | 31.2 / 0.059 |
| crowd_pp22_027 | 32.9 / 0.080 | 32.1 / 0.062 | 30.0 / 0.044 | 29.4 / 0.044 | 55.8 / 0.168 | 54.8 / 0.159 |
| fit_crowd_pp22_039 | 18.9 / 0.060 | 18.6 / 0.056 | 14.3 / 0.025 | 14.1 / 0.023 | 35.0 / 0.066 | 34.9 / 0.047 |
| volleyball | 71.5 / 0.044 | 71.2 / 0.041 | 66.5 / 0.015 | 66.1 / 0.014 | 88.3 / 0.091 | 88.1 / 0.092 |
| vidyo1_pristine | 43.6 / 0.014 | 42.6 / 0.008 | 34.0 / 0.004 | 33.4 / 0.003 | 70.6 / 0.034 | 69.4 / 0.030 |
| caucafall | 53.5 / 0.007 | 52.5 / 0.002 | 49.5 / 0.003 | 48.5 / 0.002 | 79.4 / 0.007 | 78.0 / 0.005 |
| meva | 50.1 / 0.000 | 50.3 / 0.000 | 43.7 / 0.000 | 43.4 / 0.000 | 80.2 / 0.007 | 80.9 / 0.017 |

(the other six clips: area within 0.9 points, J lost within 0.008 points, either way.)
A cell accept gate at 1 or 2 SAD bounds changes the accepted area by at most 0.3 points and
J lost by at most 0.008: every block it passes passes the frequencies, so it is only a free
shortcut where the analysis already holds the cell SADs. A cell reject at 12 bounds (scale 3)
moves area by under 0.05 points; at 8 bounds (scale 2) by up to 1.7 (H.264 meva); at 4 bounds
(scale 1) it halves the static clips' area. A threshold of 0.75 dead zones: fit_pan HEVC
0.161 -> 0.074 % J, crowd_pp22 0.062 -> 0.023, volleyball 0.041 -> 0.010, but chirla 50.3 ->
30.9 % of the area, meva 50.3 -> 27.4.

Built on that: an early offer is decided by the frequencies alone
(`static_test::frequencies_within`, luma then chroma), behind two free levels where the
analysis measured the zero candidate (`cell_rejects` at scale 3, `cell_accepts` at the
accept gate for luma); the 4x4 SAD rows are gone from the early path (they remain the static
background's shipped test, `decision.static_skip`, H.264). The bounds are derived once a
frame and settings class. **The switch is now `decision.early_skip`: the frequency threshold
in dead zones (0 off, 1 = the form above; the old `decision.static_skip_early` value 3 was the
SAD band's scale, which no longer decides anything).** (A role form,
`nonbase.decision.early_skip`, was screened once and is WITHDRAWN: see "State at 2026-12-03
09:45" below.)

**The three losers, per coded outcome** (HEVC faster, rec2, the frequencies form; every record
frame is layer 0; shares of all area / of the frames' J):

| clip | zero candidate, static flag: area, J lost | zero candidate, search bypass only | moving candidate | the J lost, by what the full path coded |
|---|--:|--:|--:|---|
| volleyball | 62.4, 0.033 | 7.8, 0.007 | 1.0, 0.001 | a skip at another vector 0.027, a coded block at another vector 0.012, other 0.002 |
| crowd_pp22_027 | 8.3, 0.006 | 14.7, 0.028 | 9.0, 0.028 | a skip at another vector 0.051, coded at another vector 0.010 |
| fit_pan | 4.6, 0.001 | 2.2, 0.014 | 19.1, 0.146 | a skip at another vector 0.142, coded at another vector 0.018 |

- The false accepts are residual-free blocks the full path codes at ANOTHER vector than the
  candidate (82-88 % of the J lost on the two moving clips, 66 % on volleyball): the
  ranking's choice among skip candidates, as the design's C(ii).3 says.
- Gate evidence that exists and separates them: the frequencies' own margin. Falsely accepted
  zero-candidate leaves sit nearer the dead zone (luma DC / zone median 0.59-0.62 against
  0.31-0.42 for the true ones, luma AC 0.66-0.71 against 0.35-0.40; cell SAD 1.9-2.7 bounds
  against 0.95-1.6). The analysis search does not separate them (its SAD over the zero SAD:
  median 1.00 for both kinds), nor the co-located skip context (0.87-0.99 for both).
- The replayed loss is one frame's (0.04-0.16 % of J) while the loops lose about 2 % on these
  clips: the replay does not carry a skipped block's error into the frames that predict from
  it. Not measured which part of the loop's loss that is.
- So the lever is the threshold itself (`decision.early_skip` under 1; NOT a role prefix: struck
  out by the owner, see "State at 2026-12-03 09:45"),
  ranked by loop: results below.

**Design step "the reject ratio shared with `analysis_zero_prune`": measured, not shared.**
The skip reject's ratio is 1.0 by the replay (1.1 doubles the J lost; under 1 rejects every
static block). One shared parameter would switch the ranking's zero prune on at 1.0 wherever
the skip test is on, so that was looped alone (targeted 12 clips, instructions, both sides
`analysis.recon_reference=1`, commit 85efcc3b5; `scratch/early-static2/tg-{hevc,av1}-zp1.*`):
`decision.analysis_zero_prune=1` at HEVC faster dJ +0.14 %, dCPU +0.71 %, score +0.36 [+0.08,
+0.58], FAST LOOP WORSE (11 of 12 clips cost instructions); AV1 veryfast dJ -0.14 %, dCPU
+1.06 %, score +0.47 [-0.16, +1.05]. Gathering the two SADs per leaf costs more than the
pruned candidate saves. So the ratio stays the constant in `found_better`, and
`decision.analysis_zero_prune` (0 in every preset) is a candidate for deletion with
`analysis_sads`, not a home for the ratio. Not deleted on this branch (decision.rs is the
ranking's; one exact change of its own).

**Design step "the ranking reads the test's summary; `skip_no_refine_lambdas` and AV1's
`pre_tx_skip` energy rule on dead-zone units, identity-checked": read, not built.**
- No stream-identical conversion exists, by the code: the ranking's rule is `variance <
  c * lambda * area` with lambda a continuous function of the quantizer; H.264's dead zone is
  an integer threshold per QP (`H264Quantizer::zero_dc_threshold_4x4`: `((1 << qbits) - offset
  - 1) / mf`, over 4), so `c * lambda / zone^2` is not one constant across QPs. AV1's energy
  rule is `100 * sse < energy * area * q_index` (`nc-av1/src/backend/residual.rs:777`): linear
  in the quantizer index, where a dead-zone square is quadratic in the step. A per-quantizer
  constant would be identical and say nothing. The other codecs' lambda and dead-zone
  definitions were not read.
- The measures differ too: the test's summary is cell SADs and downscaled Hadamard peaks,
  the ranking's is the block's variance at each candidate plus lambda times bits. Handing the
  ranking the summary for the skip candidate changes its comparison with the other candidates
  (which stay variances) unless every candidate is measured the same way: a stream-changing
  rewrite of `choose_inter_mode`'s cost, to be looped, not an identity step.
- What is exact and still open: a block the test DECLINED has had its candidate predicted
  (`predict_at` wrote luma into the reconstruction) and its luma SAD taken; the ranking
  predicts and measures that candidate again. Passing the declined candidate's prediction to
  the ranking's cache (`Measurer`'s exact-luma cache) removes one prediction per declined
  block with identical streams. Not built.

**Targeted loops of `decision.early_skip`, ddd2be984** (the frequencies form; 12 targeted clips,
instructions, both sides `analysis.recon_reference=1`; ranking only;
`scratch/early-static2/tg-{hevc,av1,h264}-es.{log,json}`, per clip with `perclip.py`):

| rung | early_skip | dJ | dCPU | score | the 4x4-SADs-first form |
|---|--:|--:|--:|---|---|
| HEVC faster | 1 | +0.35 % | -8.64 % | -2.30 [-3.83, -1.12] | -1.79 [-3.20, -0.61] |
| HEVC faster | 0.75 | +0.28 % | -3.11 % | -0.68 [-1.33, -0.07] | |
| AV1 veryfast | 1 | -0.01 % | -3.24 % | -1.86 [-3.11, -0.86] | -0.93 [-1.89, -0.18] |
| AV1 veryfast | 0.75 | -0.03 % | -0.58 % | -0.36 [-1.04, +0.19] | |
| H.264 veryfast | 1 | +0.32 % | -9.37 % | -2.95 [-6.31, -0.13] | -1.44 [-4.03, +0.75] |
| H.264 medium | 1 | +0.25 % | -14.26 % | -2.87 [-5.52, -1.01] | -2.27 [-4.44, -0.68] |

- Per clip dJ / dCPU at 1, HEVC faster: volleyball +1.88 / -12.1, crowd_pp22 +1.58 / -3.0,
  fit_pan +1.52 / -3.3, otw399 +0.59 / -7.3, the rest within +0.34, drone -0.70 / -12.8.
  AV1 veryfast: none over +0.46 (fit_pan). H.264 veryfast: volleyball +4.50 / -8.2, fit_pan
  +1.48 / +5.2, fit_crowd +1.21 / +4.1, the rest within +0.60, otw399 -2.09 / -5.0; medium:
  volleyball +2.76 / -12.6, fit_pan +1.21 / -0.6, crowd_pp22 +0.87 / -3.2.
- The threshold 0.75 gives back most of the saving for little J (HEVC: fit_pan +0.15,
  volleyball +0.84, crowd_pp22 still +1.05): not the losers' fix.
- Still open: volleyball on every codec but AV1 (H.264 veryfast +4.50; its loss in the replay
  is zero candidates with the static flag); H.264 veryfast still costs instructions on the
  moving clips (fit_pan +5.2 %, mot20 +5.0 %, fit_crowd +4.1 %; not re-profiled since the
  SAD rows went).

### H.264 on from veryfast to slow; what the other codecs' agent needs (early-skip-cost, 2026-12-04)

Landed: exact cheap rejection (58b76ab2c, 6224a84e7, ce40fbb68, 4e98c8b89; identity 387/387
shipped and forced on), then 6309d6349 (veryfast, faster, fast take early skip with medium's
rate and zero-bound values; c8i 63 clips: veryfast -2.63 [-4.10, -1.31], faster -1.92 [-2.99,
-0.97], fast -1.82 [-2.77, -0.96]).
- Where the H.264 fast loss sat (pool_meva_hospital_g301, J +5.78 %): early accepts on a
  near-static clip skip a real change (frame 96: 854 B against 9,300 B), the carried undershoot
  grows (-119 K against -62 K bits, buffer empty), and the next cadence-boost frame is coded at
  QP 12, predicted 50 K bits, spent 256 K; then QP 3-8 higher for 10+ frames. The predictor's
  blind spot is written up in rate-control.md ("Open defect").
- The fix was three per-preset values set to medium's, each a share on that clip (one-clip loop,
  early skip on against off, the value on both sides): rate.cadence_scale 1.0 -> 1.4: +5.78 ->
  +1.52 %; rate.first_key_bits_per_pixel 0.072 -> 0: +1.44 %; h264.inter_zero_luma_scale 1.25 ->
  1.0: +2.86 %; all three: -0.84 %.
- Attribution (16-clip instruction loops): the three values alone bring the quality (dJ -0.40 /
  -0.21 / -1.65 % at fast / faster / veryfast, instructions +0.6..0.9 %, no upper bound below 0);
  early skip alone the CPU (instructions -7.2 / -5.1 % at fast / veryfast, dJ +0.3 %); both:
  -2.56 / -2.59 / -3.36. Neither passes alone.
- The trade accepted: the dark slow-motion call (vc1k_android_indoor_slowmotion_darklight_
  720x1280_30_3684123115, flat-curve) loses +3.7..+5.1 % J, all from rate.cadence_scale 1.4
  (+3.70 % alone; early skip alone +0.26 %).
- What is left of the test's own overhead on H.264: about 100 instructions per macroblock in
  the test function's own code (static_skip_test, 0.17-0.31 M a frame), plus the analysis
  search reads for a moving candidate (0.2-0.4 M). On moving clips early skip still costs
  +1.6 % (T0) / +2.6 % (T2) instructions where it declines (veryfast ducks), against +3.3 /
  +6.0 % before. Line profile (profiling build, T2 veryfast ducks): search_bypassed about 0.12 M a
  frame, asked twice for a skip-run join (may_offer_static, then still_offer), the square
  gate 0.03 M, Displacement::of 0.01 M: about 75 instructions a macroblock; the next exact cut
  is asking search_bypassed once per block (about 0.04 M, 0.13 %). Raw profiles deleted at
  cleanup; frame_cost reproduces them in minutes.

### State at 2026-12-03 09:45: on main, HEVC faster and fast pinned; what the next agent does

**START HERE.** Everything above this heading in this section is the history of how the test
was built; this is where it stands.

**The owner's rules for this work (binding, the coordinator's wording of 2026-12-03):**
- The design: a real skip test at the codec's skip vector, with a Hadamard-type residual
  check, BEFORE search and mode decision, as ONE engine mechanism; the static-background test
  is only its zero-vector case. "Stop inventing new mechanisms for everything, strongly prefer
  single unified solutions done once, centrally, and re-using those statistics. A new or per
  codec thing needs to have an explicit justification." No old code left beside new.
- "how about ACTUALLY LOOKING at the details of where this is worse, figuring out the
  decisions it got wrong and fixing in an offline test - STOP 'randomly guessing'": NO screen
  of a variant that has not first been shown offline to fix identified wrong decisions.
- "restricting to non base frames was a horror bodge"; "i already told you you can't 'randomly
  special case' off things without a compelling written reason": no role-, frame-type-,
  codec-, preset- or content-specific switch-off or threshold as a way to make a number pass.
  If the analysis shows a real, explainable mechanism whose correct form depends on such a
  property, it goes to the coordinator WITH the evidence and the written reason, for the owner
  to decide; it is not something to try.
- Anything that varies from the design above is brought to the coordinator first: no redesign
  without asking.
- Never run `land.sh` or cargo locally beside a timed screen (two screens were void for it):
  land between screens.

**On main:**

| commit | what |
|---|---|
| 83c0592c6 | the mechanism, off in every preset (`decision.early_skip`, dead zones; H.264's own `P_Skip` test deleted; `predict_at` in all six codecs; AV2's armed skip writes syntax only). `Exact:` identity 387/387; forced on, conformance 732/732 |
| bca073540 | HEVC faster: `decision.early_skip = 1` |
| d6fd07695 | exact: an early offer at the zero candidate passes the shipped static test (`decision.static_skip`, H.264) first, the frequencies only on what it declines |
| 0e4b866a7 | HEVC fast: `decision.early_skip = 1` (medium does not take it: the switch rung) |

Branch history before the squash: tag `early-static2-pre-rebase`. Not done before the first
pin: the long-window loop (`--fast-loop --long-window`, refused by the launch gate at 25 min;
the coordinator: it can wait). `static_recovery` with the pin at HEVC faster: 13 passed.

**Adoption screens, 2026-12-03** (`nceval.quick --local`, draw 2026-12-03, timed on the PC;
dJ / timed dCPU / score [95 %]; JSON and logs `~/nanocodec-data/scratch/early-static2/sc-*`):

| rung | arm | commit | clips | dJ | dCPU | score | verdict |
|---|---|---|--:|--:|--:|---|---|
| HEVC faster | early_skip=1 | 83c0592c6 | 63 | +0.09 % | -2.34 % | -0.63 [-1.00, -0.31] | IMPROVES (time -1.55 %, instructions -0.49 %, agree): pinned |
| HEVC fast | early_skip=1 | d6fd07695 | 63 | +0.15 % | -3.20 % | -0.65 [-1.06, -0.29] | IMPROVES (time -1.93 %, instructions -2.63 %): pinned |
| HEVC medium | early_skip=1 | d6fd07695 | 16 | +0.46 % | -2.39 % | +0.21 [-0.42, +1.05] | DOES NOT IMPROVE |
| AV1 veryfast | early_skip=1 | 83c0592c6 | 16 | +0.24 % | -0.14 % | +0.16 [-0.74, +1.04] | DOES NOT IMPROVE |
| AV1 veryfast | nonbase.decision.early_skip=1 | d6fd07695 | 16 | +0.53 % | -0.29 % | +0.36 [-0.67, +1.34] | DOES NOT IMPROVE; arm WITHDRAWN (a guess from a frame-type split; recorded as a negative, never to be screened or landed again) |
| H.264 veryfast | early_skip=1 | 83c0592c6 | 16 | +0.30 % | +0.55 % | +0.49 [-0.75, +1.52] | no verdict by the tool (time -1.43 %, instructions +3.57 %); above 0 under either reading (rerun on a quiet machine; the first run, void, is `sc-h264-veryfast-void.*`) |
| H.264 veryfast | early_skip=1, with d6fd07695 | d6fd07695 | 63 | +0.15 % | -2.30 % | -0.65 [-1.65, +0.21] | not adopted: upper bound above 0, and the CPU check disagrees (time +0.75 %, instructions +3.35 %) |
| VVC faster | early_skip=1 | 83c0592c6 | 16 | +0.24 % | -0.74 % | +0.16 [-0.22, +0.60] | DOES NOT IMPROVE (rerun; first run void, `sc-vvc-faster-void.*`) |
| AV2 faster | early_skip=1 | 83c0592c6 | 16 | +0.47 % | -0.81 % | +0.33 [-0.14, +0.83] | DOES NOT IMPROVE |
| VP9 veryfast | early_skip=1 | 83c0592c6 | 16 | -0.00 % | +1.19 % | +0.49 [+0.09, +0.84] | DOES NOT IMPROVE (costs CPU) |
| H.264 medium | early_skip=1 | 91960d8a7 (c8i) | 63 | +0.08 % | -3.90 % | -0.77 [-1.30, -0.32] | IMPROVES: on (03c3f9def, 2026-12-04) |
| H.264 slow | early_skip=1 | 54aff1c31 (c8i) | 63 | +0.20 % | -6.02 % | -0.36 [-0.69, -0.08] | IMPROVES: on (2566b23c1) |
| H.264 fast | early_skip=1 | 03c3f9def (c8i) | 16 | +0.03 % | -2.46 % | -0.65 [-1.88, +0.34] | DOES NOT IMPROVE: hard check stop, pool_meva_hospital_g301 +5.78 % (it gains at medium and slow); faster and veryfast not screened |

**H.264 along the ladder (early-skip-night, 2026-12-04).** Fast loops on 91960d8a7 (16 clips,
instructions, ranking only), score [95 %]: veryfast -0.91 [-2.63, +0.58], faster -1.55
[-3.55, +0.11], fast -1.36 [-2.78, -0.27], medium -2.00 [-3.78, -0.68], slow -0.93 [-1.83,
-0.28], slower +0.13 [-0.20, +0.49] (k 0.012). Screens above: on at medium and slow, off
elsewhere. The losers on every screened rung are external_uvg_volleyball_720p and
external_otw_portrait_crowd_720p (dJ +3.3 to +3.7 %); external_uvg_campus_1080p (fast loop
+2.4 %) per frame at 1200 kbps: a slow luma drift (worst frame -0.47 dB) that recovers,
nothing broken. Open: why meva_hospital loses +5.8 % at fast when it gains at medium.
Diagnosis (one clip, instruction loop, diagnostic only): with H.264 fast's zero-vector gates
off on both sides (`analysis.static_sad_per_pixel`, `one_position_sad_per_pixel`,
`skip_hme_sad_per_pixel` = 0, medium's values) the clip still loses +5.78 % (streams
unchanged: the gates do not act on it); with `h264.inter_zero_luma_scale` 1 on both sides
(medium's base-frame value; fast has 1.25) it loses +2.86 % at -24.5 % instructions. The test's
bounds are the codec's dead zones, so fast's 1.25x luma zone widens the early test on base
frames: about half the loss. The rest is not found.
The early test's SAD levels on the dead zone instead (`decision.early_skip_quantizer_zone=0`,
044698cca) do not reach it: fast loops with `decision.early_skip=1` and the zone at 0, against
main, fast dJ +0.33 %, instructions -6.42 %, score -1.44 [-2.94, -0.31], meva_hospital +5.79 %
(+5.78 with the zone at 1); faster -1.51 [-3.54, +0.12]; veryfast -0.95 [-2.72, +0.57]: the
same as the widened zone within 0.1. So the half that `h264.inter_zero_luma_scale` explains is
outside the early form's SAD levels: in the static background's test the early offer runs
first at a zero candidate (`static_background`, the quantiser's zone at
`decision.static_skip`) or in the quantiser itself. Not screened.
The static background's test on the dead zone too (both bounds unwidened, early test on;
fast loops against main): fast dJ +0.33 %, instructions -6.21 %, score -1.39 [-2.91, -0.24],
meva_hospital still +5.79 %; faster -1.38 [-3.43, +0.26]; veryfast -0.68 [-2.40, +0.78]. Neither
zero bound carries the loss, so the half `h264.inter_zero_luma_scale` explains is the
quantiser's own widening. Line finished: the switch and the `ZeroZone` argument are deleted
again (no preset used them).

**The other codecs (2026-12-04).** Fast loops of `decision.early_skip=1` (16 clips,
instructions, ranking only; base fe882a070 unless noted), score [95 %] and dJ: AV1 medium
+0.05 [-0.22, +0.33] (+0.50 %), AV1 slow -0.15 [-0.49, +0.20] (+0.02 %), HEVC medium -0.48
[-1.03, -0.05] (-0.03 %), HEVC slow -0.36 [-1.13, +0.16] (-0.02 %), VP9 medium +0.11 (+0.18 %),
VVC medium -0.89 [-1.42, -0.46] (-0.03 %), AV2 medium -0.35 [-0.72, -0.07] (-0.14 %), VVC fast
-0.80 [-1.36, -0.31] (-0.25 %), VVC slow +0.08 (+0.41 %), VVC faster -0.61 [-0.91, -0.35]
(-0.25 %). c8i screens (63 clips unless stopped): VVC medium dJ +0.14 %, dCPU -2.20 %, -0.27
[-0.45, -0.10] IMPROVES (db4e7fe14); VVC fast +0.10 / -1.64 / -0.18 [-0.35, -0.02] IMPROVES
(20b332b5a); VVC faster -0.01 / -1.82 / -0.19 [-0.34, -0.04] IMPROVES (VVC on from faster to
medium); HEVC medium +0.21 / -2.38 / -0.04 [-0.18, +0.10] DOES NOT IMPROVE (its second
failure; the loop said -0.48); AV2 medium futile at stage 1 (16 clips, +0.53 / -0.93 / +0.41).

**What the fast loop predicts of a screen (this test, 2026-12-04).** Fast-loop score (16
clips, instructions) against the c8i screen's score (timed CPU), same arm:

| rung | loop score | loop dJ | screen score | screen dJ | agree |
|---|---|--:|---|--:|---|
| H.264 medium | -2.00 [-3.78, -0.68] | +0.02 % | -0.77 [-1.30, -0.32] (63) | +0.08 % | yes |
| H.264 slow | -0.93 [-1.83, -0.28] | +0.15 % | -0.36 [-0.69, -0.08] (63) | +0.20 % | yes |
| H.264 fast | -1.36 [-2.78, -0.27] | +0.26 % | -0.65 [-1.88, +0.34] (16, hard-check stop) | +0.03 % | no (one clip) |
| VVC medium | -0.89 [-1.42, -0.46] | -0.03 % | -0.27 [-0.45, -0.10] (63) | +0.14 % | yes |
| VVC fast | -0.80 [-1.36, -0.31] | -0.25 % | -0.18 [-0.35, -0.02] (63) | +0.10 % | yes |
| VVC faster | -0.61 [-0.91, -0.35] | -0.25 % | -0.19 [-0.34, -0.04] (63) | -0.01 % | yes |
| HEVC medium | -0.48 [-1.03, -0.05] | -0.03 % | -0.04 [-0.18, +0.10] (63) | +0.21 % | no |
| AV2 medium | -0.35 [-0.72, -0.07] | -0.14 % | +0.41 [-0.16, +1.35] (16, futile) | +0.53 % | no |

- The loop's score is 2.6 to 4.4 times the screen's where both pass (H.264, VVC): its
  instruction dCPU is larger than the timed dCPU (H.264 medium -9.2 % against -3.9 %, VVC
  medium -4.7 % against -2.2 %), and its dJ is 0.1 to 0.4 points lower.
- Where the loop's upper bound sits within about 0.1 of zero after that shrink (HEVC medium
  -0.05, AV2 medium -0.07), the screen failed; a loop needs an upper bound near -0.3 or lower
  (VVC faster -0.35, H.264 slow -0.28) to have passed here. HEVC and AV2 also lost 0.25 to 0.7
  points of dJ between the loop's clips and the draw.
- A rule of thumb from these eight pairs only (one test, two kinds of outcome): read a loop's
  score as about a third of its size. Loops with an upper bound of -0.28 or lower passed five
  screens of six (H.264 fast failed on one clip's hard check); the two with an upper bound
  above -0.1 (HEVC medium, AV2 medium) both failed.

HEVC faster's worst clips (dJ / dCPU): fit_pan_pp22_068 +1.96 / -4.7, volleyball +1.88 /
-10.2, vc1k_android_indoor_slowmotion (dark) +1.69 / +0.1, crowd_pp22_027 +1.58 / -3.4.
AV1 veryfast per clip (step 1 of the procedure, done), all frames: worst pool_otw_homes_00168
+3.49 / +0.9, external_nyc_crowd_720p +1.15 / -3.6, static_meva_hospital +0.91 / +1.6,
vc1k_android_..._goodlight_720x1280 +0.66 / +0.0, crowd_mot20_06 +0.25 / +2.1; best
static_chirla_s000c3 -2.29 / -3.1, pool_dancers -0.21 / -3.1. The withdrawn non-base arm:
worst vc1k_android_..._darklight_1280x720 +5.09 / -1.5, pool_otw_homes_00168 +3.18 / +1.2,
static_meva_hospital +1.87 / +0.3, external_nyc_crowd_720p +1.11 / -3.5; best
static_chirla_s000c3 -3.19 / -3.1, pool_dancers -0.39 / -2.2.

**Profiles** (`frame_cost.py`, build box, 24 frames, shipped settings, gate build of
83c0592c6, `decision.early_skip` 1 against 0; Ir per frame; logs `scratch/early-static2/
p1-{st,mv,or}-{av1,h264}.log`, data `remote-out/p1-*` in the worktree):

| codec, clip | T0 | T1 | T2 | whole |
|---|--:|--:|--:|--:|
| AV1 veryfast, pool_vidyo1 (static) | +0.96 % | -1.69 % | -4.85 % | -0.77 % |
| AV1 veryfast, fit_pan_pp22_068 (moving) | +1.88 % | -9.84 % | -1.22 % | -1.01 % |
| AV1 veryfast, crowd_mot17_09 (ordinary) | +0.03 % | -0.04 % | -2.37 % | -0.48 % |
| H.264 veryfast, pool_vidyo1 (every frame T0) | -2.54 % | | | -2.15 % |
| H.264 veryfast, fit_pan_pp22_068 (every frame T0) | +1.42 % | | | +1.22 % |
| H.264 veryfast, crowd_mot17_09 | +3.11 % | +4.20 % | +4.97 % | +3.39 % |

- AV1, added per T0 frame (self): the 64-wide luma interpolation of predicted candidates
  +0.13 M (static), +0.84 M (pan), +0.27 M (ordinary); the peaks kernel +0.13 to +0.29 M; a
  second MV-stack build for the skip vector (`find_mv_stack`, its scans, `stack_for`) about
  +0.2 M; `worst_analysis_cell` + `Residual::zero_sad` +0.18 M on the static clip. The largest
  savings on T0 are -0.09 M (64-point forward transform) and -0.05 to -0.12 M (variance).
  Offered against accepted area per frame type is NOT counted yet: whether the offer is gated
  out or an accepted block still pays is not known.
- H.264, before d6fd07695: on the static clip the frequencies replaced the shipped SAD test
  on blocks it already accepted (3.4 M a frame: `frequencies_within` 1.60 M, the peaks kernel
  1.57 M, its dispatch 0.27 M, against the 1.8 M of the SAD test); fixed exactly by d6fd07695.
  Still there: on declined blocks, `static_skip_test` +0.39 M, `skip_vector` +0.36 M (+0.14 M
  `skip_mv_from`), `search_bypassed` +0.14 M per T0 frame of crowd_mot17_09 (about 0.9 M).
  Not re-profiled after the fix.

**The procedure the next agent follows (the coordinator's, 09:30; AV1 veryfast first, then
H.264 veryfast, AV2 faster, VVC faster, VP9 veryfast). No screens until step 5.**
1. WHERE it is worse: from the screens' per-clip JSON, the clips with the largest dJ loss and
   the clips where it gains; pick the three worst and two best. (AV1: listed above.)
2. WHICH decisions: on each worst clip, at the screen's rate, record with the label dump
   (`--label-static-trials`; `fit_gate.py --decision static --coded-as --frames`) every block
   the early test ACCEPTED, with: what the full path (test off) coded for that same block
   (skip at the same vector / skip or merge at another vector / coded residual, how many bits
   / intra), the J the full path got against the J of the forced skip (same frame), the
   test's evidence (candidate SAD, analysis SAD and vector, Hadamard peaks against the
   threshold, chroma SADs, block size, frame layer, QP), and the same for blocks it REJECTED
   that the full path coded as a residual-free skip at that vector (missed area). Then the
   later-frame effect, which the replay cannot see and which was 10x the replayed loss once
   before: per-frame luma error and bytes, on against off, over the clip (`frame_cost.py
   --labels` / `report --frames`): does the loss sit in the frames where blocks are accepted
   or accumulate afterwards (an accepted skip leaving a worse reference)?
3. Classify the wrong accepts by cause with counts and J share (e.g. a small real residual the
   Hadamard threshold lets through at this QP; chroma; a better merge candidate than index 0;
   texture / detail refresh the full path would have coded; error accumulation on blocks
   skipped many frames running), and say which cause carries the loss. Numbers, not a story.
   SEND THE STEP-3 TABLE TO THE COORDINATOR BEFORE CHANGING ANY RULE.
4. FIX in the offline replay: change the rule (threshold scaling with QP or layer, a per-block
   consecutive-skip limit, chroma bound, candidate choice...) only as the classification
   dictates, re-replay on the worst AND best clips, and show the wrong accepts fall while the
   right ones stay; include the later-frame check by actually encoding the worst clip with the
   changed rule (one encode, not a loop).
5. Only then one screen of that rule.
For H.264 veryfast the remaining cost is on DECLINED blocks (above): profile which declined
blocks could have been rejected for free before computing the skip vector. If the label dump
lacks a field, add it to the standard tool (tested), not a private script.

**Tools and files.**
- Replay: `tools/dev/fit_gate.py record|fit --decision static` (`fit_gate_static.py`;
  `--skip-vector at --better 1.0 --unit superblock --offer bypassed --coded-as --frames`).
  Its band option still replays "4x4 SADs first"; the frequencies-alone form shipped in
  83c0592c6 was replayed in memory with the tool's `levels` pieces and is NOT yet an option of
  the tool: add it there first. H.264 needs a new record for the `P_Skip` correction to show.
  Records `remote-out/rec2` (worktree `~/nanocodec-data/worktrees/early-static2`) predate the
  one-path bundle and `analysis.recon_reference` no longer exists.
- Scratch `~/nanocodec-data/scratch/early-static2/`: `screens.sh` / `screen.sh` (the queue:
  waits for no other local loop and load under 10), `check.sh` (lint, test, build, identity,
  conformance on the build box; copy to `remote-out/` and pass with `--data`), `prof.sh`,
  `perclip.py` (per-clip dJ / dCPU of a result JSON), `sc-*.json|log`, `tg-*` (targeted loops),
  `p1-*.log`, `check*.log`, `targeted.json` (`NC_DEV_SET` for the 12-clip targeted loop).
- Not done, parked by the coordinator until the test works everywhere: the ranking reading
  the test's summary, the late / early parameter fold, the remaining hook and parameter
  deletions of the design's C(vii), the renames (`static_skip.rs`, `EarlyStatic`), a VP9
  block armed at a whole-sample candidate still predicted twice, AV2's instructions per armed
  skip (not measured).

### The skip test measured offline on the whole pool (skip-analysis agent, 2026-12-03 afternoon)

The owner's form was built on branch `work/skip-analysis` as a5377117b. Its order: free
reject, the whole-sample SAD comparison, 4x4 SADs, then the half-resolution Hadamard. It is
not landed: the owner asked for one setting on at every rung.

**Its local screens against shipped (on vs off):**

| rung | dJ | dCPU | score | verdict |
|---|--:|--:|---|---|
| veryfast | +1.21 | -1.03 | +0.85 | does not improve (16 clips) |
| fast | +0.57 | -1.92 | +0.04 | does not improve |
| medium | +0.17 | -5.81 | -1.10 [-1.87, -0.48] | improves |
| slow | +0.05 | -7.91 | -0.69 [-1.20, -0.30] | improves |

The new form loses at the cheap rungs.

**Tools (on main, 257d5a0ba and 4607a5a09):**
- `tools/dev/pool_ab.py`: real encodes, the screens' scorer, the whole graded pool, in
  minutes. Against the 16-clip veryfast screen it gives rank r +0.99 (dJ +1.29 vs +1.22). It
  is the quality evaluator.
- `tools/dev/skip_model.py` (`fit_gate.py model`): any form replayed on test-off records. It
  predicts CPU (per-clip r 0.82-0.93 against the screens). Its quality accounting is first
  order plus a propagation weight (`--propagation first|reuse|refresh|realised`).
- `tools/dev/reuse_calibration.py`: realised reuse per 8x8 cell, the encoder's reuse-term and
  propagation state beside it.
- `tools/dev/mv_range.py`: the MV-range oracle.
- Datasets: `/mldata/nanocodec-datasets/` (`eval/nceval/datasets.py`).

**How well the replay predicts quality.** H.264 veryfast; Pearson r, all clips / without the
dark clip:
- Against the records' own 30-frame PSNR change (a target whose split-half ceiling is 0.80 /
  0.64):
  - first order: +0.59 / +0.20;
  - refresh: +0.63 / +0.35;
  - realised reuse, a = 1: +0.70 / +0.54.
- Against pool_ab's whole-pool J (ceiling near 1):
  - first order: -0.27 / +0.19;
  - realised: -0.21 / +0.37.
- The residual is largest on the dark clip (+41 points: PSNR sees a gain, J a loss) and on
  static clips (real worse than modelled).
- The replay's quality term is PSNR only. The next step is a measured perceptual cost per
  skipped block (the forced-skip agent's capture), plugged in as `--cost measured`.

**Rule.** An offline table may rank the cheap levels in front (offer, free reject,
comparison). A residual test is called better only after real encodes: pool_ab, then a
screen.

### The zero-vector gates at the fast rungs: one setting (gate-candidates, 2026-12-03)

Every fast rung of every codec now runs the engine's zero-vector gates (static 0.5, one
position 5/6, skip-HME 1.5 level units): H.264 veryfast's skip-HME 3.5 and VP9 veryfast's 7.5
went back to 1.5 (H.264 pins 1.5 explicitly, since its DEFAULT_PARAMS are 0 / 0 / 0 for
medium). What still differs per rung is the gate cell (`analysis.zero_gate_cell`: 64, 32 or 0)
and `adapt.motion` (AV1 and AV2 faster); the linear `zero_gate_shift_*` terms run at medium only.

| rung | whole pool (pool_ab) dJ | instructions (16-clip loop) | c8i screen, 63 clips |
|---|--:|--:|---|
| H.264 veryfast | -0.61 % [-0.95, -0.28], 171 clips | +0.72 % | IMPROVES: mean -0.52, upper +0.01 (--unify); dJ -0.71 %, dCPU +0.44 % |
| VP9 veryfast | -0.32 % [-0.75, +0.11], 123 clips | +0.63 % | IMPROVES: mean -0.59, upper -0.06; dJ -0.60 %, dCPU -0.09 % |

- The lead came from the re-fit's MV-oracle proof, whose H.264 veryfast point was mislabelled
  (0 / 0 / 3.5 for 0.5 / 0.833 / 3.5; fixed 6e42c519f). With the true point the oracle
  could not decide H.264 (off the front under its pessimistic window bound, on it under the
  optimistic one) and put VP9 clearly off; real encodes decided both for the uniform value.
  The fitted alternatives (H.264 1.75 / 1.75 / 2.25, VP9 3 / 3 / 3.5) were not run: the
  uniform value passed first.
- Gains by class (pool): videocall -1.46 / -1.52 %, lowlight -1.87 / -0.33 %; crowd +0.05 /
  +0.43 %. Worst clips: H.264 `pool_gmdcsa24_s1_adl05` +8.0 %, VP9 `external_uvg_traffic_720p`
  +7.3 %. The dark slow-motion videocall clip (flat curve) moves +3.25 % on H.264 and -7.63 % on
  VP9.
- Not yet carried: H.264 faster and fast, HEVC faster, AV1 / AV2 / VVC fast rungs already run
  these values; the open question is the gate cell (64 / 32 / 0), not the thresholds.

### Next steps (in order of expected value)

0. The early test is landed and off; at SAD scale 2 it does not pass a screen (above). In
   order: (a) the targeted loop's dJ for the band and for the skip-predictor rule (free; the
   band branch); (b) if the six losing clips come back to about the SAD-1 level, the fused
   band kernel in nc-dsp, then `zero_skip_vector` answered by every codec from its first
   skip / merge predictor; (c) ~~screens, looser on non-base frames than on base frames through
   the role prefix~~ (STRUCK OUT by the owner 2026-12-03: no role-, frame-type-, codec-, preset- or
   content-specific switch-off or threshold as a way to make a number pass);
   (d) under analysis on the reconstruction, re-measure the test's cost: the exact gate
   accepts from `PreAnalysis::reference_sad` without reading luma; (e) AV2's forced skip
   (`block_coder/inter_search.rs`: it predicts and measures before `skip_next` is read);
   (f) `analysis.zero_gate_cell = 64` at VP9 veryfast and VVC faster; (g) fold
   `decision.static_zero_vector` in (not looped: the early test is not on anywhere).
1. Make the static flag mean scene stillness under analysis on the reconstruction (the
   explained gap above), then repeat the switch-on loops and loop H.264's presets.
2. One verdict per 16x16 unit kept for the superblock (exact): removes the repeated tests
   of a declined 64x64 node's children in HEVC, AV1, VP9, AV2 and VVC.
3. Skip runs' T0 cost (H.264 veryfast, pool_vidyo1, T0, `frame_cost.py report --by fn`,
   test on against off): `flush_skip_run` 0.79 M Ir per frame self (the CABAC run writer
   `write_skip_run` and the reuse-term notes are inlined into it; about 400 Ir per skipped
   macroblock), `within_limits` 0.63 M, `static_skip_test` 0.79 M (0.28 M with the test
   off), `static_skip_mv` 0.22 M, of 33.2 M. Not yet split by line (needs a `--profile
   profiling` build); candidates read in the code, unmeasured: `Neighbours::of` per run
   member in `write_skip_run` (the left neighbour of every member after the first is the
   run's own skip) and one `MbInfo` store per member.
4. The Hadamard middle (`static_low` is recorded; no replay form yet).

### The true cost of a skip: the forced-skip experiment (forced-skip agent, 2026-12-03)

**Why.** The per-block skip model (`skip_model.py`) predicted the test's CPU well but not its
quality. Hypotheses were an open-loop replay and rate control's re-spend. This experiment
measures the closed-loop cost directly: random, sparse, separated blocks are forced to the skip
in the whole pool's screen encodes.

**Built (main 01e72a1c2, e81d7371e).** `--forced-skips FILE` / `--forced-skips-log FILE`
(`nc-encoder/src/forced_skip.rs`, Diagnostic, exact: identity 387/387) goes through the
engine's skip path (`try_static_skip`: `skip_vector`, `predict_at`, `arm_skip`), and blocks the
reuse term refines can be forced too. The label dump gained `leaf/reuse_offset` (the reuse
term's planned offset: negative = it would spend bits on the block at this QP; the owner's
"fully refined" predicate). Tools: `tools/dev/forced_skip.py` (`run`, `accepts`, `collect`),
`forced_skip_fit.py report`, and refit target `skip-cost-forced`. Dataset:
`/mldata/nanocodec-datasets/forced-skip-h264-2026-12-03` (README). Possible per codec: H.264
everywhere, since every macroblock is a 16x16 leaf. The 64x64 codecs reach a forced 16x16 only
where the partition plan splits to it. Forcing their plan to split there is not built.

**Measured (H.264 veryfast, persist.reuse=1, 171 clips x 4 rungs, 150 frames; the encodes' own
BD over squared error, all planes; the screens' BD-J was still queued at research priority):**

| quantity | value |
|---|---|
| noise floor: null arm (4 near-free blocks) per-clip dJ | mean -0.02 %, sd 0.11 |
| ceiling: real on-change against its repeat on the null encode | r 0.989 without the dark clip (0.998 with), rank 0.93, sd of the difference 0.16 |
| additivity: union(m1, m2) against m1 + m2, 58 clips | slope 0.987, r 0.992 |
| forced 1 % of eligible blocks: stream bytes / squared error | -0.06 to +0.00 % / +1.6 to +1.9 % |
| test on (main's form): bytes / error / BD | -0.01 % / +0.39 % / +0.685 % |

- **Mechanism (measured):** CBR re-spends every bit a skip saves. The skip's whole cost is
  error, so a model that credits the bits a skip saves is wrong in sign. The open-loop first
  order gives r -0.03 (without the dark clip) against the real on-change; with the refresh
  carry weight it gives r +0.21.
- **Marginal cost:** each forced arm's dJ against the forced blocks' first-order error (the
  candidate copy's error less the base's coded error, as % of the encode's error). One
  multiplier, 1.07 [0.97, 1.20], predicts the check half's arms at r 0.89 (fit half 0.83).
  Per-property levels (SAD ratio, Hadamard, moving, age, horizon, refines) do not improve the
  check half (0.77). With area as the unit instead of error, the check r is 0.54.
- **Owner's hypothesis** (a static skip is free on fully refined background). At the lowest SAD
  ratio, cost per 1 % of error share: static and not refined now +3.4 [+0.9, +5.6]; static and
  refines +4.0 [-18, +24]; moving and not refined +3.4 [+1.1, +5.8]. Measured: a static skip on
  a block the reuse term would not refine now is not free per unit of its own error. The
  refines cells are too rare among eligible blocks (2-10 % of forced) to decide that side. A
  capture with masks restricted to them would.
- **Validation of the skip test's quality side** (per clip against the real on-change, r without
  the dark clip / rank / check half):

  | prediction | r | rank | check r | mean (real +0.685) |
  |---|--:|--:|--:|--:|
  | open-loop first order (skip_model) | -0.03 | -0.04 | -0.37 | -0.93 |
  | first order, refresh carry | +0.21 | +0.14 | +0.07 | +0.71 |
  | measured cost (error unit, flat) x replay's new accepts | +0.47 | +0.47 | +0.55 | +0.26 |
  | measured cost (area unit, flat) x replay's new accepts | +0.52 | +0.39 | +0.66 | +4.65 |
  | measured cost x real accepts (position join) | -0.05 | +0.42 | +0.38 | +1.57 |

  Per class (error unit, flat): crowd 0.70, texture 0.56, videocall 0.55, static 0.47, bodycam
  0.45, pan 0.42, lowlight 0.19, drone -0.32 (5 clips).
- **What limits it (residual):** the cost model validates out of sample on forced arms, so the
  gap to the ceiling is in which blocks the test accepts and what the full path would have
  coded there:
  - The replay (form `main` on base records) finds 0.56 % of MBs newly accepted. A position
    join of real on-encode accepts finds 1.68 %.
  - On moving content the join is wrong. fit_pan_bdd_ce82 shows 20 % "new" accepts for a
    -0.94 % real change. A position in the on encode is not the base's block once the vector
    or the frame's decisions differ.
- **Next, in order:**
  1. A shadow decision for test-accepted blocks: the label dump prices the full path on a
     block the test accepted (labels only, stream unchanged). The on encode then carries its
     own counterfactual error, and the closed-loop accepted set is priced by the measured
     multiplier.
  2. The screens' BD-J (GPU, queued) in place of the own metric. Rerun `collect` and `report`
     without `--metric own`.
  3. Masks restricted to the refines strata, for the owner's hypothesis.
  4. Medium only if 1 validates.
- **What it cannot resolve:** properties are the base's. A forced block's state at forcing time
  differs after earlier forced blocks, though additivity says the interaction is small at 1-2 %.
  The dark clip's flat RD curve turns tiny changes into 40-80 % offsets, so it is excluded from
  the fits.
- **Earlier validation's own ceiling:** the skip records' 30-frame PSNR on-vs-ship change
  against the 150-frame pool_ab J (a5377117b's form, 162 clips) is r 0.45 without the dark
  clip. The old r 0.47 was at that target's own limit.

### The label dump under re-codes (fixed 2026-12-02)

`--label-dump` decided every re-coded frame afresh while a plain encode replays the first
coding's decisions (`rate.recode_replay`), so the dump's stream differed on every re-coded
frame, on every codec (HEVC medium, meva_school, 424 kbps: from byte 31936). The dump now
records and replays as any encode does and labels the kept coding as it is replayed
(`code_or_replay_superblock`). `crates/nc-cli/tests/label_dump_cli.rs` has a rate-controlled
case that re-codes frames on all six codecs.

## Predictive search (predict-search agent, 2026-12-03; on at H.264 medium)

The owner's analysis redesign for superblocks on the hierarchical path, built as one engine
search (`nc-analysis` `motion/predict.rs`, `analysis.predict`, off by default; module doc for
the steps): free candidates as full-pel grid positions, a priced descent, and the owner's
coarse walk (`LevelSearch::walk`: 9x3, a 9-wide block left/right and a row top/bottom while
the minimum is on that edge, ties to the start, repetitive texture widened to the whole
window) only where the result is unexpectedly bad or the descent did not settle; then the
level-1 refinement and the full-pel window (`analysis.predict_window`).

**Diagnostic** (`analysis.search_compare = 1`): both searches on every such superblock, the
label dump's `sb/search_compare`; `tools/dev/search_compare.py run|report` (build box clip
store, FIT/CHECK halves by family). Same-or-better = the predictive 64x64 vector's SAD + vector
bits (sqrt(lambda) a bit) at most the hierarchical one's. FIT half, 97 clips, 60 frames, rung
800, closed loop (the coded search is the predictive one):

| rung, setting | same-or-better | same vector | 16x16 cost sum | full-pel P / H | coarse P / H | Ir (crowd_mot17_09, frame_cost) |
|---|--:|--:|--:|--:|--:|---|
| AV1 veryfast, default (r1, 2 steps, trigger 1.25, floor 4) | 95.4 % | 87.0 % | -0.55 % | 21.4 / 26.9 | 21 / 299 | T0 -0.69 %, T1 -1.84 %, T2 -1.79 % |
| H.264 veryfast, default | 96.3 % | 84.7 % | -0.62 % | 16.4 / 13.9 | 19 / 155 | T0 +0.25 %, T1 -0.37 %, T2 +0.25 % |
| H.264 medium M1 (default) | 95.9 % | 85.9 % | -0.13 % | 19.5 / 26.2 | 16 / 298 | T0 -2.30 %, T1 -3.57 %, T2 -3.13 % |
| H.264 medium M3 (r2, 3 steps, trigger 1.0) | 96.5 % | 85.4 % | -0.13 % | 32.7 / 26.4 | 18 / 298 | T0 -0.57 %, T1 -1.53 %, T2 -0.17 % |
| H.264 medium M4 (always walk) | 98.4 % | 95.0 % | -0.11 % | 29.2 / 26.1 | 38 / 298 | T0 -0.65 %, T1 -1.64 %, T2 +0.28 % |
| AV1 medium M1 | 96.4 % | 89.3 % | -0.63 % | 18.4 / 26.7 | 13 / 298 | -3.00 % (one layer) |
| AV1 medium M4 | 98.8 % | 96.6 % | -0.57 % | 29.2 / 26.6 | 36 / 298 | -0.79 % |

- Misses concentrate on bodycam (92-95 % even walking always; misses +8-11 % cost) and
  distance-4 frames (93-97 %); texture agrees best (98-100 %). Superblocks accepted straight
  from the free candidates agree 95.5 %.
- At H.264 veryfast there is no saving: its full-pel window is 4x3 / 2x3, so the free stage
  and a ring cost what today's full-pel stage does; only the coarse scan (~0.6 M Ir a frame)
  goes, and the control code costs about as much.
- Variants that lost: a cross descent with trigger 1.5 (84-91 %), recovery by a descent
  instead of the window (91-93 %), a descent before the first trigger on superblocks whose
  best candidate is already unexpectedly bad (more positions, no better).
- Owner's variants on M1 (diagnostic, H.264 medium): distance scaling (descent steps and
  walk budget x distance up to 4, `analysis.predict_distance_scale`) 95.8 %, distance 4
  92.2 % against 93.3 %: more steps let more distance-4 superblocks settle without walking;
  no gain. The audit (`analysis.predict_audit`, X from 1/4, floor 1/16, doubled where the
  hierarchical search wins over 5 % of audits by over 5 % cost, else halved; rotating
  diagonal lattice; audited superblocks keep each block's better vector) 96.2 %: 6.5 % of
  superblocks audited, the hierarchical search won 1.4 % of audits (bodycam 9.7 % audited,
  2.6 % won): the share sits near its floor everywhere, since the misses are small.
- Whole-pool real encodes (pool_ab, 171 clips, H.264 medium, same build, predict 0 vs 1):
  M1 dJ +0.15 % [-0.28, +0.59] (bodycam -2.62 %; static +0.80, lowlight +0.80, pan +0.66;
  worst static_meva_hospital +12.8, lowlight_pp22_004 +10.6, pool_otw_homes_00015 +8.6);
  M4 dJ -0.23 % [-0.57, +0.11] (bodycam -2.82 %, every other class within 0.35, worst clip
  +1.40). M1's outliers were a frame-structure flip, not vectors (measured, frame_cost on
  static_meva_hospital, 60 frames): its untriggered superblocks reported the quarter-level
  best SAD at their own vector, the compensable share (`motion_analysis.rs`, read by the
  frame schedule's layer decision) fell to about zero on still scenes, and base frames went
  from 21 to 44 of 59 (+7.7 % bytes). Fixed in ec5fcf988 (the 9x3 first window's minimum):
  21 / 13 / 25 frames per layer as main, Ir T0 -0.58 %, T1 -1.63 %, T2 -2.51 %.
- With the fix (analysis.predict=1, default settings), the evidence and verdicts:

| rung | pool_ab (171 clips) dJ | fast loop (16 clips) | c8i screen (draw 2026-12-03) |
|---|---|---|---|
| H.264 medium | -0.14 % [-0.48, +0.21], bodycam -2.62 % | dJ +0.08 %, Ir -2.23 %, score -0.41 [-0.82, -0.03] | IMPROVES: 63 clips, score -0.23 [-0.43, -0.02], dJ -0.00 %, CPU -1.04 % |
| H.264 slow | -0.12 % [-0.47, +0.22], bodycam -2.60 % | dJ -0.14 %, Ir -1.40 %, score -0.27 [-0.57, +0.02] | does not improve: futile at stage 1, score +0.18 [-0.24, +0.70] |
| AV1 medium | -0.05 % [-0.46, +0.36], bodycam -3.63 % | dJ -0.34 %, Ir -1.63 %, score -0.57 [-1.31, +0.06] | does not improve: 63 clips, score -0.20 [-0.48, +0.06], CPU -1.58 % |

- **Landed 2026-12-03 (3ab9302de):** on at H.264 medium (DEFAULT_PARAMS); every other
  H.264 rung pins 0 (slow, slower by the slow screen; veryfast, faster, fast unscreened:
  at veryfast the full-pel windows are 4x3 / 2x3, so the search saves no instructions);
  off on every other codec (engine default 0). preset_identity against main: 378/387,
  the 9 differing streams all H.264 medium.
- Next: AV1 medium missed by 0.05 (upper bound +0.05): the always-walk form (M4:
  `predict_trigger = 0`, `predict_floor_per_sample = 0`) had the better quality at H.264
  medium (pool dJ -0.23 %) for less CPU saving; untried at AV1 on real encodes. The fast
  rungs need their own screen before they can join.
- **Always-walk form on at the slow end, unscreened (owner decision 2026-12-04):** predict 1,
  trigger 0, floor 0, radius 2, steps 3, distance scale 1, pinned at slow, slower, veryslow of
  every codec (H.264, HEVC, AV1, VP9, VVC, AV2); medium and faster unchanged.
- Evidence (pool_ab 171 clips x 4 rates, 2026-12-04): H.264 slower -0.25 % [-0.58, +0.08],
  slow -0.25 %; HEVC veryslow -0.18 %; AV1 slower -0.22 %, slow -0.20 %; bodycam -2.5 to -3.9 %;
  worst clips +1.0 to +4.0 %. HEVC slow/slower and all VP9/VVC/AV2 rungs unmeasured.
- Re-check at the next screen or history point; revert any rung that loses.

## Non-exact candidates

> Historical (before the one-path bundle, 81c79b7a3, 2026-12-03): names removed options.

Three registered analysis levers carry the cheaper analysis other rungs
already use; each was costed on every rung first (Jetson jperf 150 f, min of
3 rounds, cycles; x86 callgrind 31 f, instructions; dCPU = (2 x Jetson +
x86) / 3), and only rungs whose dCPU reaches about -0.7 % (J credit ~0.4 %
at k 0.6) were screened (CBR pool levels at k 0.6, draw 2026-11-21).

- **Even-row statistics and a decimated half level**
  (`analysis.preanalysis_rows` 1, `analysis.pyramid_downsample` 2; H.264
  Faster and VP9 Veryfast have them).
- **Zero-vector SADs from pre-analysis** (`analysis.zero_sads_from_pre` 1;
  H.264 Veryfast has it): the temporal reuse of the pre-analysis 8x8 SADs
  for the zz gates and the zero grid of static SBs (the "fused" and
  "temporal reuse on static blocks" ideas: the only re-read of both frames
  that pre-analysis already measured).
- **Seeded HME on non-base frames** (`nonbase.analysis.hme_from_seed` 1;
  H.264 Fast/Faster/Veryfast have it): the non-reference frames of a
  layered mini-GOP centre on the last frame's HME vectors and build no
  pyramid. Only rungs with temporal layers (AV1 Faster/Veryfast, AV2
  Fast/Faster) can use it.

Results:

| lever, rung | Jetson cycles | x86 instr | dCPU | L1 | L2 | L3 | final-check (600 f) | outcome |
|---|---|---|---|---|---|---|---|---|
| zero SADs, AV1 Veryfast | -1.04 % | -0.02 % | -0.70 | -0.41 % [-0.75, -0.06] | -0.15 % [-0.35, +0.05] | -0.52 % [-0.77, -0.29] BETTER, n 108 | -0.01 % [-0.15, +0.17], no guards | **landed** fd0a72f42 (static_recovery passes; only AV1 Veryfast's 9 streams change, 297/306 identical) |
| zero SADs, AV2 Faster | -1.05 % | -0.01 % | -0.70 | -0.25 % [-0.51, +0.03] | -0.36 % [-0.68, -0.05] | -0.46 % [-0.76, -0.17] BETTER, n 108 | -0.04 % [-0.28, +0.14], no guards (run first) | **landed** c7dde6f7a (static_recovery passes; only AV2 Faster's streams change) |
| zero SADs, HEVC Faster | -0.88 % | +0.02 % | -0.58 | -0.18 % [-0.49, +0.17] (Stage 1 quick; probe +0.02 %) | - | -0.48 % [-0.69, -0.26] BETTER, n 108 | -0.01 % [-0.21, +0.25], no guard | **landed** 565adefaa (nceval.train) |
| zero SADs, VP9 Veryfast | -0.99 % | +0.28 % | -0.57 | -0.15 % [-0.48, +0.18] (Stage 1 quick; probe -0.18 %) | - | -0.45 % [-0.60, -0.28] BETTER, n 108 | -0.00 % [-0.15, +0.07], no guard | **landed** dd2aaabc4 (nceval.train) |
| even rows, H.264 Veryfast | -0.94 % | -0.69 % | -0.86 | -0.83 % [-1.60, -0.14] | -1.08 % [-1.81, -0.34] | not finished | +0.78 % [+0.64, +1.00] WORSE, key pulse +0.59 dB | rejected |
| even rows, AV1 Fast | -0.97 % | -0.67 % | -0.87 | -0.08 % [-0.46, +0.29] | - | - | - | stopped (quality +0.4 % eats the CPU) |
| even rows, AV2 Faster | -1.08 % | -0.49 % | -0.88 | +0.40 % [-0.03, +0.86] | - | - | - | stopped |
| seeded HME, AV2 Fast | -1.34 % | -0.68 % | -1.12 | - | - | - | +12.4 % [+1.7, +14.7] WORSE, bodycam +64.8 %, key pulse +0.9 dB | rejected (seeds fail on shaking cameras, as HEVC Faster's +23.6 % bodycam, 2026-11-11); AV1 Faster / Veryfast (-0.92 / -1.06 dCPU) not screened for that reason |

Notes for whoever continues:

- The final-check decided both rejections that the pool screens would have
  passed or not reached: run it first (it took 16-30 min here) and screen
  only what survives it.
- Zero SADs now run on H.264 / AV1 / VP9 Veryfast, HEVC and AV2 Faster.
  Left: H.264 Faster (dCPU -0.46; 2026-11-11 L1 quality +0.28 %), VVC Fast
  (-0.36) and the rungs whose Jetson saving is under 0.7 %.
- A screen resumed after its 30-minute timeout re-reads the preset from the
  worktree (`presetargs.py`): commit a candidate preset on a side branch,
  never on the screening tree, or the resumed anchor carries the change.
- Not built, with the reasons in the ideas ledger (`ideas search analysis:`):
  coarser HME (an eighth-resolution level), motion-adaptive windows, HME
  early-out, lazy block-size grids, key frames without motion, pyramid at
  ingest, sparse camera motion, frame-level static exit, stale
  pre-analysis on non-reference frames, quantizer-adaptive depth and the
  temporal partition prior (rejected, below).

## Quantizer-adaptive depth (rejected)

Probe: fixed QP, 90 frames, PSNR-YUV BD of a lighter search (HME level 1
off, range 8, window 2x0) over the low and the high half of eight
quantizers. AV1 Veryfast pan +21.8 / +16.7 %, crowd +4.6 / +4.6 %, bodycam
+6.9 / +4.2 %; HEVC Faster pan +26.4 / +38.4 %, crowd +7.9 / +7.1 %, bodycam
+5.8 / +7.2 %. The search matters as much at coarse quantizers as at fine
ones, so gating it by quantizer saves nothing for free.

## Temporal partition prior (rejected, removed)

Planner time (`Planner::plan`, inclusive) is 4-8 % of HEVC/AV1-family
instructions; planning nothing below 32x32 (`planner.inter_min_log2` 5)
halves it. The prior (`planner.temporal_prior`, built in ede8dabef): a
superblock whose previous inter plan had no leaf below 32x32 and whose 64x64
search vector moved at most one sample is planned without smaller splits.

- Chained (a prior-constrained plan feeds the next frame): x86 -2.0..-6.6 %
  on HEVC/AV1/VVC Fast, but stable superblocks lock at 32x32: fixed-QP
  PSNR-YUV BD up to +8.9 % (AV1 Fast pan, high QPs).
- One frame at most (a constrained plan is not carried): x86 -0.5..-1.9 %;
  Jetson cycles HEVC Fast -1.29, AV1 Fast -0.62, AV1 Faster -0.48, AV2
  Fast -2.49, AV2 Faster -1.25 %; fixed-QP BD about 0 on pan/crowd.
- Final-check (600 f, keys every 10 s): HEVC Fast J +0.63 % [+0.34, +1.14],
  AV1 Fast +1.54 % [+1.13, +2.22], AV2 Fast +1.87 % [+1.47, +2.51] (crowd
  class +4.2 %), all WORSE. AV1 Faster and AV2 Faster were not run (same
  mechanism, three of three worse). The code was removed (3ab85c355).

## Picture-edge normalisation of the scene limits (fixed 2026-12-03)

An external review found two defects at picture edges in the scene match
(`motion/scene_match.rs`), both confirmed by unit tests that failed on
f4eff38a2:

- **The window exit overcounted a partial SB's error.** Its limit counted
  the SB's level samples inside the picture, but the SAD summed the whole
  32x32 half-level block, border copies included: the last SB row of 720p
  (8 of 32 level rows inside) read 4x the residual per sample (uniform
  residual 2: SAD 2048 over 256 samples), so it searched its full window
  where an inside SB with the same residual exits. Now the SAD sums only
  the samples inside and the limit counts the same samples.
- **The match read the half level's border without HME level 1.** That
  border is extended only with `analysis.hme_level1` on, but the exit
  compared even vectors crossing the edge against it regardless (poisoned
  borders 0 vs 255 at (-8, 0): 75538 vs 83378). Now the reference is read
  from the picture only, gathered (clamped) where the block reaches past
  it. No shipped preset sets `hme_level1` to 0, so this bit only `--param`
  and tuning runs.

Same pattern checked in the neighbours: the 16x16 zero-vector gate cell
(`GateCell::Block16`, `analysis.zero_gate_cell` 32: AV1 and AV2 fast and
faster) divided a cell across the edge (1080p's last block row) by all
four 8x8 blocks, reading half its change; it now divides by its blocks
inside. Sound already: the SB-average gates (visible blocks), the 8x8 and
noise cells, the quadrant entry (whole quadrants only, and off without
level 1), scene SADs (partial 4x4s scaled to 16), and the HME SADs (a ratio
of two SADs over the same block, no per-sample limit).

Streams: 387/387 identical in `preset_identity` (720p, 45 frames); the
window exit is live only at H.264, HEVC and VVC medium (the other rungs pin
its shifts to 0). Local stage-1 screens (draw 2026-12-03, 16 clips): H.264
medium dJ +0.04 %, CPU +0.17 %, score +0.08 [-0.09, +0.26]; HEVC medium
dJ +0.01 %, CPU +0.08 %, score +0.02 [-0.02, +0.06]. Neutral; landed as a correctness fix.

## Every codec and preset

Jetson cycles (mean of four clips) / x86 instructions per lever and rung,
and what was done. "has it": the rung already sets the lever.

| rung | exact (landed) | even rows + decimated | zero SADs from pre-analysis | non-base seeded HME |
|---|---|---|---|---|
| H.264 Fast | -0.26 % / -0.08 % | -0.53 % / -: below the bar | -0.63 % / -: below the bar | has it |
| H.264 Faster | -0.62 % / - | has it | -0.82 % / +0.26 %: below the bar (2026-11-11: L1 quality +0.28 %) | has it |
| H.264 Veryfast | -0.61 % / -0.11 % | -0.94 % / -0.69 %: final-check WORSE (+0.78 %), rejected | has it | has it |
| HEVC Fast | -1.10 % / -0.48 % | -0.49 % / -: below the bar | -0.70 % / -: below the bar | no layers |
| HEVC Faster | -0.71 % / -0.78 % | +0.56 % / -: costs cycles | -0.88 % / +0.02 %: **landed** (L3 -0.48 %, final-check -0.01 %) | no layers |
| AV1 Fast | +0.02 % / -0.51 % | -0.97 % / -0.67 %: L1 J -0.08 % [-0.46, +0.29] (quality +0.4 %), stopped | -0.53 % / -: below the bar | no layers |
| AV1 Faster | -0.36 % / - | -0.38 % / -: below the bar | -0.31 % / -: below the bar | -0.99 % / -0.77 %: not screened (AV2 Fast final-check +12.4 %) |
| AV1 Veryfast | +0.26 % / - | +0.04 % / -: no gain | -1.04 % / -0.02 %: **landed** (L3 -0.52 %, final-check -0.01 %) | -1.05 % / -1.08 %: not screened (AV2 Fast final-check +12.4 %) |
| VP9 Fast | -1.75 % / -1.16 % | -0.31 % / -: below the bar | -0.28 % / -: below the bar | no layers |
| VP9 Faster | +0.03 % / -0.08 % | +0.19 % / -: costs cycles | -0.47 % / -: below the bar | no layers |
| VP9 Veryfast | -0.07 % / - | has it | -0.99 % / +0.28 %: **landed** (L3 -0.45 %, final-check -0.00 %) | no layers |
| VVC Fast | -0.57 % / -0.35 % | -0.44 % / -: below the bar | -0.80 % / +0.52 % (dCPU -0.36): below the bar | no layers |
| AV2 Fast | -1.02 % / - | -0.90 % / -0.11 % (dCPU -0.64): below the bar | -0.02 % / -: no gain | -1.34 % / -0.68 %: final-check +12.4 % WORSE (bodycam +64.8 %), rejected |
| AV2 Faster | -1.03 % / -0.52 % | -1.08 % / -0.49 %: L1 J +0.40 % [-0.03, +0.86], stopped (its 2026-11-20 bundle with even rows also failed) | -1.05 % / -0.01 %: **landed** (L3 -0.46 %, final-check -0.04 %) | -0.30 % / -0.29 %: below the bar |

Every change here is in shared code (nc-analysis, nc-encoder) or a shared
parameter; the exact changes act on every codec and preset that runs the
path (Default and Slow too: identity covered all 306 streams).
