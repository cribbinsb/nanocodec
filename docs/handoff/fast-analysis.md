# Faster analysis on the fast rungs (fast-analysis agent, 2026-11-21)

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
  (`av1.still_skip`, `hevc.still_skip`) is offered only to blocks the stillness detector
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

## Non-exact candidates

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
