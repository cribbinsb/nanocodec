# Engine CPU: pre-analysis, motion estimation, planner (engine-cpu agent)

Goal (coordinator, 2026-11-09): cheaper P frames in the shared analysis
stage (`nc-analysis` plus the engine-side analysis in `nc-encoder`) for
every codec, for Default and the Fast presets. Worktree
`~/nanocodec-data/worktrees/engine-cpu`, target
`~/nanocodec-data/targets/engine-cpu`, data `~/nanocodec-data/work/engine-cpu/`
(`prof/prof.sh` + `prof/stage.py`: callgrind 13-frame minus 1-frame stage
table; `ident/ident.sh`: byte identity, 5 codecs x 2 clips x 2 QPs + CBR).

## Profile at da0e13d (P-frame instructions, M per frame)

crowd_mot17_09 720p, 13 minus 1 frames, Default; AV1 q180, HEVC QP 36,
AV2 q180. Inclusive callgrind costs.

| function | AV1 | HEVC | AV2 |
|---|---|---|---|
| P frame total | 104.29 | 114.68 | 173.61 |
| **analysis (`Analyzer::analyze_written_timed`)** | **8.76** | **8.74** | **8.82** |
| motion search (`motion::search`) | 5.09 | 5.09 | 5.09 |
| - full-pel grid kernel (85 blocks per position) | 1.88 (+0.21 dispatch) | same | same |
| - HME window scan (33x9 at quarter res) | 0.95 | same | same |
| - HME level 1 (8x3 at half res) | 0.41 | same | same |
| - zz SAD | 0.07 | same | same |
| - search glue (field stores, candidates, `me_dist`, cost variance) | ~1.25 | same | same |
| pre-analysis: 8x8 moments | 0.74 | 0.74 | 0.74 |
| pre-analysis: luma + chroma zero-motion SADs | 0.50 | 0.50 | 0.50 |
| pre-analysis glue (per-block stats, static test, chroma grid) | ~1.1 | same | same |
| pyramid (2 downscales) | 0.22 | same | same |
| border extension (picture + pyramid) | 0.31 | same | same |
| noise estimate (flat-block selection) | 0.33 | same | same |
| global motion fit | 0.15 | same | same |
| allocation (fields, grids) | 0.12 | same | same |
| temporal residual sigma (`quality_cap::residual_sigma`) | 0.36 | 0.36 | 0.36 |
| VLPD0 planner (`Planner::plan_node`) | 3.73 | 4.13 | 3.59 |

(The "moments" and "copy_from" rows of `stage.py` also count codec-side
callers: AV1 1.10 / 0.59, AV2 0.83 copy; the analysis share is 0.74 / 0.)

**AV2's analysis is not 2x AV1's.** It is the same code on the same 64x64
SB grid (the analysis never sees the codec's SB size) and costs the same
8.8M per P frame; it is a smaller share of AV2's P frame (5.1%) because AV2
is costlier elsewhere. No codec uses `OWN_PICTURE_PIPELINE` any more, so
there is no second analysis either. A "20M" figure most likely added the
planner (3.6M), CDEF search (`cdef_search::refine` + `best_addition`,
~1.9M) and part of mode decision.

Bigger shared costs outside this stage (for whoever owns mode decision):
`Measurer::measure` 18.6M (AV1) / 21.0M (HEVC) / 9.9M (AV2),
`Measurer::predict_into` 13.7M / 11.0M / 4.9M, `refine_codec_seed` 11.6M /
13.3M / 8.3M per P frame: together ~42% of AV1 and ~40% of HEVC P frames.

## Exact cuts (byte-identical; landed)

| commit | change | AV1 | HEVC | AV2 |
|---|---|---|---|---|
| `f8444a5` | noise selection on packed u64 keys; residual sigma only under rate control (fixed QP never read it) | -0.49 | -0.50 | -0.50 |
| `47da10a` | planner measures both leaf vectors with one `Measurer` | -0.18 | -0.18 | -0.16 |
| total | | 104.29 -> 103.67 (-0.59%) | 114.68 -> 114.00 (-0.59%) | 173.61 -> 172.93 (-0.39%) |

Landed hashes verified on `variance-integration`.

Every analysis kernel already has AVX2/NEON/SIMD128 versions and is wired
in (grid SAD, SAD scan, moments, quads, downscale); there was no unwired
kernel to use. What is left is glue spread thinly over many lines
(~2.5M per P frame across search and pre-analysis, no line above ~0.1M) and
the dispatch checks of the grid/scan kernels (~0.37M, `nc-dsp`, SIMD
agent's area): diminishing returns.

## Non-exact levers (registered, defaults unchanged; `50aa8fd`, comments `7f60541`)

`analysis.*`, for the Fast preset search (preset agent told):

| param | default | what it skips | dCPU P (AV1 q180, crowd) |
|---|---|---|---|
| `hme_range_x`, `hme_range_y` | 16, 4 | HME window columns/rows (8, 2: 17x5 instead of 33x9) | -0.98% |
| `hme_level1_max_variance` | 0 (off) | level 1 on frames with mean 8x8 variance >= value (SVT M12: 1000) | 0 on crowd (variance < 1000) |
| `static_sad_per_pixel`, `one_position_sad_per_pixel`, `skip_hme_sad_per_pixel` | 1, 4/3, 2 | SVT's zz gates; raising them sends SBs down cheaper paths (2/3/4) | -1.11% |
| `window_exit_sad_per_pixel` | 0 (off) | rest of the full-pel window when the centre's 64x64 SAD/pixel is below it (3) | -0.36% |
| existing: `window_half_width/height` | 4, 1 | 8x3 -> 2x1 window | -2.3% (HEVC) |
| existing: `hme_level1`, `mixed_motion` | 1, 1 | off | -0.13%, -0.23% (HEVC) |

The whole analysis stage is ~8.5% of an AV1/HEVC P frame, so even every
lever at once removes at most ~4%: they are Fast levers, not Default ones.
J_real: see "Screens" below.

## Screens

- **zz gates 2/3/4, AV1, J_real proxy-4** (`work/engine-cpu/screens/av1-gates.log`,
  dCPU -1.11%): J-full +1.0%, J-low +1.1% (crowd +1.8%, pan +1.1/+1.7%,
  static 0), worst-1% -0.5%, no guard; J_real (k 0.6) +0.4%: AMBIGUOUS. At
  Default's k 0.2 it is +0.8%: worse. Proxy-6 was stopped (load: about
  45 min for 3 parts); the lever is weak at about 1% BD for 1% CPU.
- The other new levers are smaller in CPU (< 1%) and were not screened.
  They are handed to the preset agent's Pareto search instead
  (a32e3166b9009aa53, told 2026-11-09).
- Not one of these is a Default candidate: the whole stage costs only
  ~8.5% of an AV1/HEVC P frame.

## Next steps

1. Larger shared targets are in mode decision, not analysis:
   `Measurer::measure` + `predict_into` + `refine_codec_seed` are ~40% of
   AV1/HEVC P frames (see the profile above). `Measurer::new` costs ~144
   instructions per call (region + padded view + checks). Call sites that
   build one Measurer per vector are worth an audit, as the planner fix
   showed.
2. The dispatch checks of `sad_grid_best_64x64_at` and `sad_scan_16x16_*`
   cost ~0.37M per P frame (~50 instructions per call). A batched
   window-scan entry in `nc-dsp` would remove most of it (SIMD agent's area).
3. The planner's `partition_bits` call (HEVC ~0.64M per P frame, 272
   instructions per call) could be cached per depth and context
   (codec-side).

## Gotchas

- `stage.py` keys match by substring; codec-side callers of the same kernel
  (AV1 moments, AV2/AV1 `copy_from`) show up in its rows. Use
  `callgrind_annotate --tree=calling` on `analyze_written_timed` for the
  analysis share alone.
- Release builds have no line info; `cargo build --profile profiling`
  (same codegen + debuginfo) for line-level annotation.

## Mode decision (2026-11-09, second task)

### Engine motion defaults (`5a5c30c`)

The AV2 agent's proposal is done. AV1's measured motion-decision point is
now the engine default in `DecisionParams`: subpel margins 1.0, integer
probe 1, cheap-vector refinement 1 (gate 0.05), seed gate 0.03. AV1 and
AV2 dropped their copies. HEVC keeps its 0.05 seed gate and pins the
legacy 1.1 margins. H.264 and VP9 pin every legacy value until a J_real
screen measures them, and HEVC `fast` pins the margins itself. Verified
byte-identical by `nanocodec params --codec X` diffs (all five codecs)
and stream identity (also for the built-in presets).

### Profile (crowd_mot17_09 720p, 13 minus 1 frames, M instructions per P frame)

Instrumented counts over 13 frames: AV1 q180 has 17,925 decisions with
20.3 bilinear measurements and 2.9 exact predictions each; HEVC QP 36 has
19,119 decisions with 21.7 and 1.9; AV2 q180 has 12,771 decisions with
17.4 and 1.9. Bilinear measurements by stage (AV1): NEW refinement 109K,
cheap-vector refinement 91K, integer probe 71K, cheap-vector distortion
42K, planner 40K, exact ranking (whole-sample) 10K.

Repeats within one block's decision: 7.7% of bilinear measurements (AV1),
13.8% (HEVC), 5.5% (AV2). They come from the cheap refinement walking
over NEW-refinement positions, from repeated merge vectors (HEVC 15K),
and from the ranking re-measuring whole-sample cheap vectors. Exact
predictions never repeat. A bilinear measurement costs ~600 instructions
(~155 of them glue), and an exact AV1 16x16 prediction ~1.3K in the
kernel (~3K with variance and setup).

| function (inclusive) | AV1 before → after | HEVC | AV2 |
|---|---|---|---|
| P total | 103.68 → 103.98 | 114.01 → 113.16 | 155.40 → 155.63 |
| `Measurer::measure` (bilinear) | 18.57 → 18.57 | 20.93 → 19.85 | 12.79 → 12.79 |
| `Measurer::predict_into` (exact) | 13.71 → 13.71 | 10.96 → 10.96 | 7.81 → 7.81 |
| `refine_codec_seed` | 11.54 → 11.54 | 13.35 → 13.35 | 7.39 → 7.39 |
| `Dsp::predict` (all callers) | 14.62 | 11.62 | 10.21 |
| `mode_bits` | 3.41 | 0.69 | 5.22 |
| with `exact_rank_margin` 1.1: P total | 97.17 (-6.5%) | 108.78 (-3.8%) | 152.48 (-2.0%) |
| with it: `predict_into` | 7.05 | 6.51 | 4.91 |

### Exact cuts

- `34cb816`: each distinct cheap vector is measured once. HEVC -0.77%;
  AV1 +0.26% and AV2 +0.15% from code layout (AV1 has no repeated cheap
  vectors).
- Tried and dropped: a general per-block measurement memo (vector →
  statistics, packed-key linear scan). It catches every repeat but costs
  ~80 instructions per lookup, which is more than it saves: AV1 +1.3%,
  HEVC +0.2%. The old engine note ("revisits too rare") still holds.
- Nothing else exact was found. Exact predictions have no repeats; the
  winner's exact luma is already cached for the block encode
  (`CACHE_EXACT_LUMA`); kernels are AVX2.

### Levers (defaults unchanged; `34cb816`)

| param | setting | AV1 | HEVC |
|---|---|---|---|
| `decision.exact_rank_margin` (skip a sub-sample candidate's exact prediction when its known bilinear cost > margin x best exact cost so far) | 1.3 / 1.1 / 1.0 | -4.8 / -6.5 / -8.3% | -2.8 / -3.8 / -5.2% |
| `decision.max_cheap_vectors` (rank only the codec's first N predicted vectors) | 2 / 1 | -5.0 / -10.5% | -1.7 / -7.6% |

J_real, `exact_rank_margin` 1.1 on AV1, proxy-4 (`work/engine-cpu/screens/av1-prune11.log`):
J-full -0.1%, J-low -0.1% (crowd +0.2%, pan -0.5%, static 0), worst-1% Y
-1.1%, no guard. J_real -4.0% at k 0.6 (about -1.4% at k 0.2), AMBIGUOUS
only because of the stage sigma. Quality-neutral for -6.5% CPU, so it is a
Default candidate as well as a Fast lever. Proxy-6 was running at handoff
(json `av1-prune11.json` when done). `max_cheap_vectors` is not screened.

Next: the bilinear glue (~155 instructions per measurement, ~4.7M per AV1
P frame) sits in `Measurer::measure` + the inlined `prediction_variance`
checks. A batched "measure these N vectors" entry point in nc-dsp
(SIMD agent's area) is the remaining exact lever.

### `exact_rank_margin` 1.1 as the engine default (per-codec screens)

J_real screens (CBR ladder, `nceval.screen` staged, binary at `34cb816`;
logs `work/engine-cpu/screens/<codec>-prune11.log`):

| codec | dCPU (P instr.) | stage | J-full / J-low | J_real (k 0.6) | adopted |
|---|---|---|---|---|---|
| AV1 | -6.5% | proxy-6 150f | +0.1% / -0.1% | -3.9% BETTER | yes (engine default) |
| HEVC | -3.8% | proxy-6 150f | +0.4% / +0.1% (6/6 clips worse) | -2.0% BETTER | no: pinned 0 (above the +/-0.2% near-free bar; J at k 0.2 about -0.5%) |
| AV2 | -2.0% | proxy-4 60f | +0.3% / +0.3% (static clip no curve) | -0.9% BETTER | no: pinned 0 (same reason) |
| H.264 | -0.3% | proxy-4 60f | +0.2% / +0.2% | 0.0% AMBIGUOUS | no: pinned 0 (no CPU to gain) |
| VP9 | 0 | - | inert (no exact-filter ranking; streams identical) | - | default, no effect |

HEVC and AV2 pass at k 0.6 (Fast's weight): the Fast presets can still
turn it on there.

## Jetson Fast-preset profile at 5f502e1 (SIMD agent, 2026-11-09)

`perf record -e cycles:u` on the Jetson (core 3, under `jetson.lock`),
150 f 720p, rate-matched QPs (`work/simd2/qps.json`), AV1 `--codec av1
--preset fast` q230/229, HEVC `--codec hevc --preset fast` QP 47, H.264 Default QP 39/45;
crowd_mot17_09 and bodycam_bc1. Inclusive shares come from a 40-frame
`--call-graph dwarf` run on crowd. Data: `~/nanocodec-data/work/simd2/f-*.perf`,
`i-*.perf` (cycles + instructions), `g-*.perf` (call graphs) on the Jetson.
Targets: AV1 Fast 1.17x and HEVC Fast 1.10x SVT M12, H.264 1.26x openh264.

Shared-engine items (percent of encode cycles, crowd / bodycam):

| item | AV1 Fast | HEVC Fast | H.264 | note |
|---|---|---|---|---|
| analysis (`analyze_written_timed`, incl.) | 14.8 | 16.3 | 18.3 | motion search 10-12 of it |
| full-pel grid (`sad_grid_best_64x64` + `keep_min`) | 3.7+0.9 / 6.1+1.3 | 3.5+2.0 / 5.8 | 3.4+1.1 / 5.5+1.5 | NEON is at the UADALP/UABD issue bound; fewer positions is the lever |
| HME scan (`sad_scan_16x16_even_rows`) | 2.0 / 3.7 | 2.4 / 4.2 | 2.3 / 5.2 | same bound |
| `sad_quads_8x8_row` | 1.7-2.0 | 2.1 | 2.2 | low IPC (0.5x of average): cache misses on the reference, not ALU |
| `Measurer::measure` + `predict_into` + `refine_codec_seed` (incl.) | 10.1 | 11.1 | 20.6 | batched "measure N vectors" kernel is the exact lever (SIMD agent can take it) |
| VLPD0 planner (`plan_node`, incl.) | 6.5 | 7.7 | - | |
| `variance::<64>` | 4.3 / 3.6 | 2.1 | - | kernel is dotprod NEON; call count is the lever |
| `code_picture` self | 1.5 (IPC 0.3x) | 0.5 | - | frame-level memory traffic |

Codec-side items for the codec agents: AV1 `mode_bits` 3.1, `CoeffCdfs::cost`
1.6-5.4 (incl.), `quantized_eob` 2.3, `find_mv_stack` 2.1, CDEF search
(`cdef::filter_plane` 10.7 incl.; the kernels are byte NEON, the number of
strengths filtered is the lever); HEVC `code_residual` 19 incl., 
`write_transform_node` 5.0, `merge_candidates` 4.1 (of which
`temporal_candidate` 2.6), `choose_intra_mode` 5.5, deblock control 2.0;
H.264 `write_coded` 16 incl. (`write_residual_block` 5.1),
`deblock_picture` control 1.2-3.6 self, `residual_skip_views` 1.4.

Kernel-side items the SIMD agent is taking: H.264 NEON deblock (luma+chroma
5.3-7.6%), H.264 8x8 forward+quantize in 16-bit lanes (3.8-6.7%), SAO and
AV1 loop-filter whole-plane copies (`__memcpy_generic` 3-5%, low IPC),
HEVC angular (`predict_oriented` 1.8-3.5%) and H.264 directional intra
(1.3-3.5%) as NEON kernels.

## In-loop filters in the coding pass (row filter, deblock-rows agent, 2026-12-01)

A backend's in-loop filter can run a fixed number of superblock rows behind
coding, while the reconstruction is still in cache, instead of a second
whole-picture pass (`crates/nc-encoder/src/row_filter.rs`).

- **Hook.** `CodecBackend::row_filter() -> Option<RowFilter { lag, reach_above }>`
  and `filter_superblock_row(source, recon, row)`. `FilterPass` (one per coding,
  in `code_picture` / `code_repeat_picture`) filters row r once row r + lag is
  coded and the rest after the last block, before `end_frame`. A backend
  without a row filter keeps `filter_frame`, called by the same pass.
- **Lag instead of line buffers.** Lag 1 keeps the row above unfiltered while
  the next row is coded, which is all intra prediction reads (H.264, VP9). A
  filter that must run closer, or a later stage that needs pre-filter lines
  of the row above (CDEF, LR, ALF), keeps its own line buffers.
- **Borders.** For a reference picture the pass extends borders band by band
  as lines settle (`reach_above` lines above the last filtered row are still
  open; `Picture::extend_border_rows`); `ReferencePool::finish` skips its
  whole-picture extension when the backend has a row filter.
- **Frame-end measurements.** VP9's chroma error ratio runs in the last row's
  call. The engine's frame-end recon measurements (luma MSE for rate control
  and inheritance, the HQ-frame SSE, resolution evidence) are conditional and
  still read the whole picture after coding.
- **Codecs.** H.264 (6237b3ec1, f8e8c8532): lag 1, reach 3, `deblock_mb_row`,
  the threshold table built once per slice. VP9: lag 1, reach 14
  (`loopfilter::apply_row`). HEVC, AV1, AV2 and VVC still use `filter_frame`.
- **Gotcha.** `reach_above` counts chroma lines as the luma lines they cover:
  VP9's 16-wide chroma edges change 7 chroma lines (14 luma); a reach of 7
  extended reference borders too early and 23/387 VP9 streams differed.
- **Cost.** H.264, crowd 720p, 31 f, CBR 600, x86 callgrind: veryfast +0.06 %,
  medium +0.04 % instructions (banded border extension and the row hook;
  the deblocking itself is unchanged).

## Memory traffic: where the last-level misses go (cache-traffic agent, 2026-12-02)

Method: callgrind with cache simulation sized like the Jetson (D1 64 KiB,
last level 512 KiB = one encode's share of the A78 cluster's 2 MiB L3 at
four encodes at once), crowd 720p CBR 400, runs of 20 and 60 frames: the
difference over 40 frames is the per-inter-frame cost, the rest of the
20-frame run is one-time (key frame and start-up). The simulation matches
the board: AV1 medium 0.55 M L3 refills/frame on the Jetson (about 35 MB)
against 32 MB simulated over 20 frames. Jetson checks: `jbound.py` (cycles,
instructions, L2/L3 refills, bus accesses, wall and system time; N encodes
at once on cores 0..N-1, arms interleaved), kept in
`~/nanocodec-data/scratch/row-pipeline/`.

Last-level misses per inter frame, MB (before the fixes below):

| Source | AV1 medium | H.264 medium |
|---|---|---|
| Total per inter frame | 24.1 | 14.8 |
| Pre-analysis (8x8 SADs, moments, half level) | 3.5 | 3.3 |
| Frame-end luma error (`luma_mse`) | 1.8 | 1.1 |
| AV1 CDEF band driver copying deblocked rows (`fill_rows_to`) | 2.3 | - |
| AV1 deblocking | 1.6 | - |
| Mode decision reads (variances, chroma skip, MB SAD) | about 2.5 | about 2.6 |
| Motion search reference windows | 1.4 | 1.4 |
| Recon border extension | 0.8 | 1.0 |
| AV1 mode-info reset in `begin_frame` | 0.6 | - |
| One-time (first 20 frames, mostly the key) | 160 | 31 |

AV1's key frame alone is about 80 MB: the multi-set CDEF strength search
(`cdef::search_sets`), candidate by candidate over whole planes.

Landed (all exact, `preset_identity` 387/387; Jetson, 720p, 4 encodes at
once):

- f47d2c980: the frame-end luma MSE is summed in the row filter pass as
  lines settle (`row_filter.rs`, `LumaError`), where they settle within the
  row just filtered (H.264, VP9). H.264 L3 refills -4 to -9 %, cycles
  -0.9 / -1.1 % veryfast, -1.0 / +0.1 % medium; VP9 medium -0.5 / -0.2 %.
  AV1 (CDEF reach of a whole superblock: lines settle two rows behind) keeps
  the frame-end measurement: in the pass it cost +0.2 to +0.6 %.
- 3ec3c652d: the same on unseen pictures (filters only signalled): H.264
  medium cycles -0.6 %.
- 6ead72f43: AV1 mode info reset per superblock as it begins instead of a
  whole-grid reset per coding: AV1 medium -0.4 %, fast -0.1 %.

Rejected (exact, measured slower):

- AV1 CDEF search copying only the measured units into each candidate's
  buffer: instructions +1.4 % (many small row copies), cycles +0.5 % medium.
- AV1 key-frame CDEF search block by block (no plane copies): key every 10
  frames, instructions +0.45 %, cycles +0.24 / +0.45 %.
- Row and superblock pipelining of the motion search beside coding (ledger
  `row-pipeline-motion-search-...`, branch `row-pipeline-recon`): cycles
  +0.1 to +1.6 %, L2 refills up 2 to 15 %; a superblock row's working set
  (about 700 KiB across search, coding and filters) is 2.7 times the A78's
  L2, so interleaving only adds conflict.

Remaining, not started (estimated cycles at four encodes at once):

- AV1 CDEF in place, decoder style (no band copy): saves the line-buffer
  writes only; new kernels on every ISA tier; about 0.3-0.5 %.
- Clamped-coordinate motion compensation or a narrower recon border: AV1,
  HEVC and VVC prediction already gather clamped windows; the engine's
  measurer (padded view and vector limits), VP9 and the recon analysis need
  the border; streams change (vector clamping). About 0.3-0.5 %.
- AV1's frame-end luma MSE (1.8 MB): would have to be measured inside the
  CDEF band stage, while its lines are cached.
- Pre-analysis (3.5 MB): a separate pass by design; folding it into coding
  needs the whole-frame readers (hold, still map, reuse/AQ offsets, RC
  complexity) moved to a sample, and the pipelining results above say it
  will not pay.

## Per-macroblock working set: resolution sweep (mb-cache agent, 2026-12-02)

Owner's design: H.264 veryfast with a per-macroblock working set that fits
L2 (target 256 KiB, stretch 128): the input MB, a fixed-range reference
window sliding along the MB row, the reconstruction MB plus the neighbour
context the next MBs need, and small coder state; deblocking one MB row
behind. Disposable (top-layer) frames first, then T0.

Method: H.264 veryfast at 883ba67ce, `layers.count=2`, 60 frames, CBR at
720p's 400 kbps bits per pixel (25, 100, 225, 400, 900 kbps), centre crops
of `crowd_pp22_189_1080p` (crops, not downscales, so detail per pixel is the
same at every size; downscales changed instructions per pixel by up to
19 %). Counters per frame, read between frames through a measurement-only
frame hook (worktree `mb-cache`, `mbp/`, never landed): Jetson
`jframe.py` (A78 cycles, L2D/L3D refills; 1 or 4 encodes at once on cores
0-3), PC the same on timing core 14 (Zen 3 raw: 0x64/0x08 L2 demand misses,
0x71/0x72 L2 prefetches, 0x44/0x08 DRAM fills), Mac `jframe_mac.py`
(proc_pid_rusage cycles, `caffeinate -i`, RAM disk). Medians over every
frame from the second on.

Cycles per pixel, T0 / T1:

| machine | 320x180 | 640x360 | 960x540 | 1280x720 | 1920x1080 |
|---|---|---|---|---|---|
| Jetson, 1 encode | 17.4 / 11.0 | 16.3 / 9.5 | 16.7 / 9.6 | 16.9 / 10.0 | 15.8 / 9.7 |
| Jetson, 4 at once | 19.3 / 12.6 | 19.4 / 12.1 | 20.1 / 12.5 | 19.6 / 12.3 | 18.0 / 11.8 |
| Jetson, 4 / 1 | 1.10 / 1.14 | 1.19 / 1.26 | 1.21 / 1.30 | 1.16 / 1.23 | 1.14 / 1.22 |
| PC, 1 encode | 17.7 / 11.2 | 16.1 / 9.5 | 15.6 / 9.2 | 15.9 / 9.9 | 16.7 / 11.0 |
| Mac M4, 1 encode | 11.5 / 7.4 | 9.9 / 5.7 | 9.7 / 5.4 | 9.2 / 5.3 | 8.6 / 5.1 |
| Mac M4, 3 at once | 11.6 / 7.3 | 10.2 / 6.0 | 10.4 / 6.1 | 10.5 / 6.3 | 10.3 / 6.5 |
| Mac, 3 / 1 | 1.01 / 0.98 | 1.03 / 1.04 | 1.08 / 1.12 | 1.15 / 1.20 | 1.20 / 1.28 |

Refills per pixel, T0 / T1:

| | 320x180 | 640x360 | 960x540 | 1280x720 | 1920x1080 |
|---|---|---|---|---|---|
| Jetson L2, 1 encode | 0.28 / 0.20 | 0.19 / 0.11 | 0.19 / 0.09 | 0.17 / 0.08 | 0.15 / 0.07 |
| Jetson L3, 1 encode | 0.08 / 0.08 | 0.18 / 0.17 | 0.24 / 0.22 | 0.26 / 0.22 | 0.27 / 0.24 |
| PC DRAM fills | 0.013 / 0.012 | 0.019 / 0.019 | 0.021 / 0.021 | 0.027 / 0.025 | 0.058 / 0.057 |

Instructions per pixel fall slightly with size everywhere (T0 about 43 to
37, T1 28 to 24).

Cache hierarchies (read from the machines, 2026-12-02):

| machine | L1i | L1d | L2 | last level |
|---|---|---|---|---|
| Jetson Orin Nano (A78AE) | 64 KiB | 64 KiB | 256 KiB per core | L3 2 MiB per cluster of 4 cores (cores 0-3; cores 4-5 share the other 2 MiB; 4 MiB in all). Victim cache for data (lines enter on L2 eviction), inclusive for instructions |
| PC (Ryzen 9 5950X) | 32 KiB | 32 KiB | 512 KiB per core | L3 32 MiB per 8-core CCD |
| Mac mini (M4, P-cores) | 192 KiB | 128 KiB | 16 MiB shared by the 4 P-cores | (system cache) |

The Jetson runs above (4 encodes on cores 0-3) share one cluster's 2 MiB
L3. Because it is a victim cache, data reused within a strip after it
leaves L2 is found in L3 only if it was evicted there, not if it was
streamed past; the L3 refill counts above are therefore refills from DRAM of
lines no L2 eviction kept, and the strip size should keep the strip's reused
data within L2 + this encode's share of L3.

Reading:

- No macroblock-level spill: alone, cycles per pixel are flat (Jetson) or
  falling (Mac) from 360p up, and Jetson L2 refills per pixel are flat or
  falling. Each MB's working set already fits a core's L2.
- The spill is frame-wide. Jetson L3 refills per pixel go from 0.08 at
  180p (the whole frame state fits the 2 MiB L3) to about 0.25 from 540p:
  about 17 bytes per pixel of DRAM traffic on a T0 frame, roughly three
  times one pass's need (source, reference window, recon written on T0).
  The frame-wide passes (analysis pre-pass, per-block plan, coding,
  frame-end measurement, reference update) each stream the frame again.
- It costs under concurrency: 4 encodes on the Jetson +14 to 30 % cycles,
  3 on the Mac up to +20 / +28 % at 1080p (shared 16 MiB L2), the PC alone
  +20 % on T1 at 1080p with DRAM fills doubled (its L3 is shared with
  other agents' work). Disposable T1 frames suffer more than T0 though
  nothing of theirs is kept.
- The target is therefore the 4-at-once penalty and the bytes per pixel,
  not a resolution knee: T1 should cost input + reference-window traffic
  only, T0 that plus the recon written once.

### Step 1 landed: analysis superblock row by superblock row (exact)

Pre-analysis (`preanalysis::PrePass`), the current frame's half and quarter
levels (`Pyramid::build_band`) and the motion search (`motion::RowSearch`)
run one 64-line superblock row at a time (`analyzer.rs` `RowMotion`,
`next_frame_pre`), while the source and reference rows they all read are in
cache, instead of three whole-frame passes. Each row reads only rows above
it, so the fields are exactly the separate passes' (`preset_identity`
387/387). Frame hold's repeat test reads pre-analysis strip by strip and
stops at the first changed block (`Analyzer::pre_analyze_next_while`,
`FrameHold::rows_repeat`); the frame's analysis continues that pass with the
search behind it. Not used where the search reads frame-level pre-analysis
values (`SearchConfig::reads_frame_preanalysis`: level-1 variance gate,
zero-gate network); against the reconstruction hold still measures every row
(the pass keeps input rows for the next frame).

Jetson, H.264 veryfast `layers.count=2`, crop clips, 4 encodes at once, 6
interleaved rounds, against main (T0 / T1):

| | 360p | 720p | 1080p |
|---|---|---|---|
| cycles | -2.0 / -1.0 % | -4.5 / -6.2 % | -4.2 / -4.3 % |
| L3 refills | -6 / -7 % | -6 / -6 % | -7 / -6 % |
| L1i refills | -14 / -22 % | -17 / -30 % | -17 / -41 % |

Instructions -1.7 %. Interleaving the stages per row did not cost
instruction-cache misses here: L1i refills fell (fewer, shorter whole-frame
loops), so the owner's I-cache trade-off has not bitten at 64-line strips.

## Skip runs (t1-fast agent, 2026-12-02)

Static macroblocks are coded in runs (`crates/nc-encoder/src/encoder/skip_run.rs`): a
macroblock the static skip accepts at the zero vector (the same test, offered under the same
conditions as the leaf walk) only extends a run; the run is written in one CABAC skip-flag loop
(`nc_h264::syntax::write_skip_run`) and its reconstruction copied one sample row of the run at a
time, deferred on unread frames to the members a later macroblock's intra prediction reads.
Exact: 251538da7 (runs), 828ebe9fc (CABAC loop); preset_identity 387/387, read vs unread 54/54,
landing conformance verified.

Measured with `tools/dev/frame_cost.py` (callgrind Ir per frame; H.264 veryfast, 800 kbps,
`layers.count=2 layers.adaptive=0`, 16 frames; streams identical), parent of 251538da7 against
828ebe9fc:

| clip | T0 | T1 | whole |
|---|---|---|---|
| pool_wildtrack_cam1 | +2.0 % | −15.6 % | −3.6 % |
| pool_vidyo4 | +0.5 % | −7.3 % | −2.0 % |

Encode against our decoder on current main (2731bd7a3, `frame_cost.py --decode`, same
conditions):

| clip | T0 enc | T0 dec | T0 enc/dec | T1 enc | T1 dec | T1 enc/dec | T1/T0 enc |
|---|---|---|---|---|---|---|---|
| pool_wildtrack_cam1 | 34.0 M | 10.0 M | 3.39x | 16.2 M | 5.84 M | 2.78x | 48 % |
| pool_vidyo4 | 39.7 M | 15.9 M | 2.50x | 20.8 M | 6.54 M | 3.17x | 52 % |

**Correction.** Earlier figures on pool_wildtrack_cam1 from `frame_cost.py` before 47c5e6f21
(T0 −9.0 % / T1 −9.7 %, encode/decode 5.07x / 6.95x, "T1 is 89 % of T0") coded the clip's
`.mp4` read as raw YUV, i.e. noise: they are invalid. T0 rises slightly with runs (+0.5 to
+2.0 %) and is not yet explained.

Approximate admission on disposable frames (`decision.skip_run_disposable_scale`, off,
ee2b4c035): a per-8x8 SAD gate at 0.25 bundled with the disposable-frame distortion change
(be05b3413) improves the front at veryfast with forced layers (local screen, 61 clips, −0.42
[−0.67, −0.19]) but not with the shipped adaptive layering (stage 1 +0.12, futile); larger
scales, a still-background gate and a whole-macroblock low-frequency Hadamard gate all lose
(ledger: h-264-approximate-skip-admission-on-disposable-frames). A per-quadrant Hadamard gate
against the frame quantizer's dead zones (faf13d6cc, branch t1-bundle) is built but unscreened.

**Edge copies on unread frames (static-test agent, 2026-12-02).** A deferred run member was
copied whole (luma and chroma) when a neighbour reached the decision path. Intra prediction
reads only its edges (H.264 §8.3), so `copy_deferred_neighbours` now copies the right column
for the superblock right of it, the bottom row for the ones below and below-left, and the
bottom-right sample for the one below-right (`skip_run.rs` `Edge`, per-member pending bits).
Only H.264 forms skip runs, so no other codec's intra reach is involved yet; a codec that
gains runs must check its own (HEVC and AV1 read further along the above row and the
below-left). Exact: identity and the combined `frame_cost` figures are in
`docs/handoff/fast-analysis.md`, "What is built".

**Owner of this code since 2026-12-02: the static-test work** (`docs/handoff/fast-analysis.md`,
"The shared static test"). The run's admission test is now the engine's shared static test.
The approximate admission (`decision.skip_run_disposable_scale`) was removed on 2026-12-02
(off everywhere; fitted bounds of the shared test, `decision.static_skip`, take its place);
the t1-bundle Hadamard gate is not landed. The T0 cost of runs is still unexplained.

## Disposable frames 2026-12-02

Question (owner): at the fast end, are disposable (top temporal layer, never referenced)
frames fully optimised, i.e. does a frame nobody predicts from pay only for itself?
Measured with `tools/dev/frame_cost.py --decode` only (callgrind Ir per frame, user space,
exact; not time), profiling build of 3fd821882 on the build box, the benchmark's CBR command
(no reconstruction output, so disposable frames are unseen), 800 kbps, 40 frames (1 key, 19
T0, 20 T1), forced `layers.count=2 layers.adaptive=0`; static clip `pool_vidyo1`, moving clip
`quick:crowd_mot17_09` (720p; Ir/MB = Ir / 3600).

### Profile: T1 against T0 and against our decoder (M Ir per frame)

| codec@preset | clip | T0 enc | T0 dec | T0 enc/dec | T1 enc | T1 dec | T1 enc/dec | T1/T0 |
|---|---|--:|--:|--:|--:|--:|--:|--:|
| h264@veryfast | vidyo1 | 33.2 | 13.7 | 2.42x | 13.8 | 6.01 | 2.29x | 0.41 |
| h264@veryfast | crowd | 41.6 | 15.2 | 2.74x | 22.5 | 8.36 | 2.69x | 0.54 |
| h264@faster | vidyo1 | 43.9 | 14.7 | 2.98x | 16.1 | 6.16 | 2.61x | 0.37 |
| h264@faster | crowd | 46.4 | 16.0 | 2.91x | 23.2 | 8.17 | 2.84x | 0.50 |
| av1@veryfast | vidyo1 | 50.3 | 18.9 | 2.66x | 17.3 | 4.30 | 4.03x | 0.34 |
| av1@veryfast | crowd | 56.2 | 23.2 | 2.42x | 28.0 | 9.59 | 2.92x | 0.50 |
| av2@faster | vidyo1 | 130.7 | 33.5 | 3.90x | 27.8 | 8.19 | 3.39x | 0.21 |
| av2@faster | crowd | 127.2 | 36.0 | 3.53x | 36.8 | 12.6 | 2.93x | 0.29 |

Top T1 functions by absolute self cost (static clip, M Ir per frame): H.264 veryfast
`skip_run::copy_edge` 0.90, `static_test::within_limits` 0.77, `code_picture` 0.70,
`choose_inter_mode` 0.66, `macroblock_sad` 0.60, `code_leaf` 0.54, `variance_w16` 0.48,
`SbSearchContext::run` 0.46, `chroma_skip` 0.45, `sad_quads_8x8_row` 0.44; AV1 veryfast
`variance_w32` 0.71, `code_block` 0.65, memcpy 0.61, `code_plane` 0.59, memset 0.55,
`sad_grid_best_64x64` 0.54, `SbSearchContext::run` 0.53, `put_taps` 0.52 (moving clip: CDEF
`block::<8>` 1.64, `block4_pair` 1.37 lead); AV2 faster `variance_w32` 1.02, memset 1.01,
`choose_inter_mode` 0.95, `variance_w16` 0.90, `variance_w64` 0.89, `sad_grid_best_64x64`
0.87, memcpy 0.76, `deblock::av2_chunk` 0.70.

### Where a T1 frame's cost goes (M Ir per frame, share of the T1 frame)

Groups are name patterns over self cost, as in the absolute profile; they overlap nowhere but
do not add up to the frame.

| cost | h264 vf static | h264 vf moving | h264 faster static | h264 faster moving | av1 vf static | av1 vf moving | av2 faster static | av2 faster moving |
|---|--:|--:|--:|--:|--:|--:|--:|--:|
| T1 total | 13.8 | 22.5 | 16.1 | 23.2 | 17.3 | 28.0 | 27.8 | 36.8 |
| in-loop filters | 0 | 0 | 0 | 0 | 0.89 (5.1 %) | 4.84 (17.3 %) | 3.25 (11.7 %) | 5.67 (15.4 %) |
| still and noise trackers | 0.30 (2.2 %) | 0.29 (1.3 %) | 0.60 (3.7 %) | 0.57 (2.5 %) | 0.60 (3.5 %) | 0.57 (2.0 %) | 0.60 (2.2 %) | 0.57 (1.5 %) |
| pre-analysis (static map) | 0.91 (6.6 %) | 0.91 (4.1 %) | 1.03 (6.4 %) | 1.03 (4.4 %) | 1.03 (5.9 %) | 1.03 (3.7 %) | 1.03 (3.7 %) | 1.03 (2.8 %) |
| motion search (analysis) | 1.61 (11.7 %) | 2.88 (12.8 %) | 1.81 (11.3 %) | 3.27 (14.1 %) | 2.35 (13.6 %) | 4.81 (17.2 %) | 3.00 (10.8 %) | 5.28 (14.3 %) |
| border extension | 0.06 (0.4 %) | 0.02 (0.1 %) | 0.06 (0.3 %) | 0.02 (0.1 %) | 0.06 (0.3 %) | 0.02 (0.1 %) | 0.06 (0.2 %) | 0.02 (0.0 %) |
| rate control | 0.05 (0.4 %) | 0.05 (0.2 %) | 0.17 (1.0 %) | 0.17 (0.7 %) | 0.17 (1.0 %) | 0.17 (0.6 %) | 0.17 (0.6 %) | 0.17 (0.5 %) |
| skip-run edge copies | 0.90 (6.6 %) | 0.69 (3.1 %) | 0.90 (5.6 %) | 0.71 (3.0 %) | 0 | 0 | 0 | 0 |
| static test | 2.21 (16.0 %) | 1.75 (7.8 %) | 2.22 (13.8 %) | 1.77 (7.6 %) | 0 | 0 | 0 | 0 |
| libc memset + memcpy | 0.66 (4.8 %) | 0.65 (2.9 %) | 0.70 (4.3 %) | 0.69 (3.0 %) | 1.15 (6.6 %) | 1.33 (4.8 %) | 1.76 (6.3 %) | 1.93 (5.2 %) |
| sub-pel and mode decision | 2.17 (15.8 %) | 5.66 (25.2 %) | 2.63 (16.4 %) | 4.85 (20.9 %) | 2.41 (13.9 %) | 3.28 (11.7 %) | 6.18 (22.2 %) | 6.59 (17.9 %) |

What exists only for later frames, or that a disposable frame should not pay:

- **In-loop filters on AV1, AV2 (and VP9): the largest, 5-17 % of a T1 frame; stream-changing
  as things stand (the switch for it landed 2026-12-03, below).** The benchmark's timed encodes ask for no reconstruction (no `--recon`,
  `--display-recon`, `--layer-md5`, `--sse-log`: `nceval.fairness` command, read), so nothing
  displays the encoder's copy of a disposable frame, and H.264 already leaves its deblocking to
  decoders (`signals_unseen_filters`). AV1, AV2 and VP9 still filter, for one reason (found
  with a debug print in the backend, then read): each measures the **luma/chroma error ratio
  of the filtered picture** after every frame for the next frame's chroma step and weight
  (`nc_encoder::plane_error_ratio`; AV1 `chroma.policy` 2 feedback, AV2
  `av2.chroma_weight_adapt` 0.67 and `av2.chroma_delta_gap_slope` 2, VP9
  `vp9.chroma_delta_gap_slope` 3). A statistic for later frames, measured on a frame no later
  frame references, keeps the whole filter chain alive. Leaving it out changes streams.
  Two more facts in the AV1 profile: its deblocking is already off on these frames
  (`nonbase.av1.loop_filter = 0`), and its T1 frames run the per-superblock CDEF luma search
  (`add_luma_gains` executes on them, by-line profile) although the preset searches every
  fourth frame. Cause (measured 2026-12-03, "The switch and AV1's CDEF memory" below): the search re-runs whenever the
  luma candidate differs from the previous frame's (`previous_candidate`,
  `loop_filters.rs`), that memory is per stream, not per layer, and with layers the previous
  frame is the other layer at another quantizer.
- **Skip-run edge copies (H.264): 3-6.6 %, exact, fixed below.**
- **Analysis state for later frames:** the still tracker and the noise estimate
  (`StillTracker::update`, `still::dilate`, `noise::update`, `frame_noise`,
  `recon_analysis::temporal_noise`) 1.3-3.7 %. Whether a T1 frame's update changes later
  frames' decisions: not measured here (the ledger's "cheaper shared analysis on disposable
  frames", 2026-12-01, found every output read by this frame or a later one). Two exact
  per-frame clears inside analysis: `RowSearch::new` (100 calls, 34 K Ir each over 21 frames:
  0.16 M a frame) and `PrePass::new` (42 calls, 58 K each: 0.12 M a frame) zero freshly
  allocated buffers every frame (`hotpath_audit.py`, H.264 and AV1 veryfast): about 2 % of a
  static H.264 T1 frame, for the analysis owner (nc-analysis was out of this brief's scope).
- **Pre-analysis and the motion search** (16-21 %) serve this frame's own coding. Whether
  any of a T1 frame's pyramid (`downscale_2x` 0.20 M, 1.5 % of a static H.264 T1) is kept
  for a later frame: not checked (analyzer out of this brief's scope).
- **Reference store, border extension, rate control:** already near zero on a T1 frame
  (borders are extended only for a picture a slot takes, `references.rs`; the 0.02-0.06 M of
  `extend_border_rows` left on T1 frames is not attributed to a caller; rate control
  0.05-0.17 M).
- **Distortion measurement:** already none on disposable frames (02b61a1da).
- **Entropy-context saves:** not separated in this profile (not known).

### Landed (exact)

- **Deferred skip-run edges copied with one view per plane** (`skip_run.rs`
  `copy_deferred_neighbours`): the pending edges of a walked superblock's neighbours are
  collected first, each plane's reference and reconstruction views are taken once (not per
  edge, and not at all where nothing is pending), and the right column is one walk at the
  plane's stride. `frame_cost.py`, base against candidate built alike, streams identical:
  H.264 veryfast T1 vidyo1 13.77 -> 13.47 M (-2.15 %), crowd -0.62 %, faster vidyo1 -1.86 %;
  whole encode -0.57 / -0.20 / -0.45 %; T0 and key +0.01 %; T1 encode/decode 2.29x -> 2.24x.
  Only H.264 forms skip runs. The copy (now inlined into `code_picture`, whose self cost
  rose by 0.61 M) is still about 0.6 M a frame on the static clip.

### Landed 2026-12-03: one mechanism for pictures nothing reads (`PictureUse`, exact)

ec9ead0da. The engine tells each backend who reads the frame once it is finished, and the
backend answers what its in-loop filters do in the encoder
(`CodecBackend::set_picture_use(PictureUse { read, feeds_later_frames }) -> FilterWork`,
`row_filter.rs`, `encoder/unseen.rs`). It replaces H.264's `signals_unseen_filters`: one hook.

- **`read` false** (no slot keeps the frame, the caller reads no reconstruction, the engine
  measures nothing of it): the backend keeps every filter syntax element and leaves the
  sample work to decoders. H.264 and VP9 answer `SignalledOnly` and run no filter (their
  levels are in the slice / frame header before a block is coded). AV1 leaves a CDEF whose
  strengths are reused to decoders and never filters chroma (`frame_filter_work`,
  `cdef_planes`); a frame that searches its luma strengths still filters luma, because the
  search measures it. AV2 leaves out the CDEF application after its strength probe (the
  probe reads trial filterings of the deblocked picture, never the filtered one), and the
  deblocking too where neither CDEF nor CCSO chooses on deblocked samples.
- **`feeds_later_frames` false** (a frame no later frame references, with
  `chroma.feedback_disposable` 0): no backend measures the luma/chroma error ratio on it;
  the next frame keeps the last kept frame's. One engine switch for AV1's policy feedback
  and chroma trim, AV2's `chroma_weight_adapt` / `chroma_delta_gap_slope` and VP9's
  `chroma_delta_gap_slope`. It follows from the frame's references alone, so the stream
  never depends on who reads the reconstruction. Default 1: streams unchanged.
- **Why the stream stays conformant:** a decoder filters from the syntax, and the syntax of
  an unread frame is written exactly as on a read one; only the encoder's own copy of that
  picture stops being what a decoder outputs, and nothing reads that copy. Proof:
  `preset_identity` against main 387/387 at the defaults; with the switch at 0, streams
  identical whether or not the caller reads the reconstruction (`--new-recon-read`,
  387/387); `landing_conformance.py --param chroma.feedback_disposable=0` 605/605 streams
  bit-exact in every decoder (av1, av2, vp9, h264).
- **Which presets the switch changes** (`preset_identity --new-param`): AV1 veryfast and
  faster, AV2 faster and fast, nothing else (VP9's layered files are the spatial ones, which
  pin its ratio slope 0).
- **HEVC and VVC** measure no ratio and take `PictureUse` no further: their SAO / ALF
  choices measure deblocked samples. An unread HEVC T1 picture still deblocks (2.3 M of a
  23.2 M static T1 frame, `set_piece` + `deblock_ctb_row` + `runs::luma` + SAO, about 10 %);
  with SAO off on the frame the deblocking could be left to decoders through the same hook.
  Not built: no layered HEVC or VVC preset ships.

### The switch and AV1's CDEF memory, measured

**AV1's CDEF luma search ran on nearly every frame of a layered stream** (the previous
agent's reading, now measured). A change of luma candidate restarts the per-superblock
search; the candidate follows the frame quantizer; the layers' quantizers differ by the
ladder's offsets; the memory was one per stream. `frame_cost`, AV1 veryfast, forced L1T2,
`quick:crowd_mot17_09` 40 frames 800 kbps, base against `av1.cdef_candidate_per_layer=1`
(the memory per temporal layer; landed off, exact at 0): the search's `BandCdef::filter_band`
self cost on T1 frames 184 K -> 17 K Ir a frame (searched on about 18 of 20 T1 frames, then
2). While the chroma ratio is still measured the frame is filtered anyway (T1 -0.77 %, T0
-0.81 %); with `chroma.feedback_disposable=0` beside it a T1 frame goes 28.40 -> 25.73 M
(-9.4 %; `cdef::block::<8>` 1.68 -> 0.16 M, `find_dir` 0.39 -> 0.04 M), T0 -0.75 %. It
changes streams (fewer searches). AV2 probes its CDEF strength on every frame with no such
memory; HEVC and VVC keep their SAO / ALF statistics per frame (`sao_search`, `alf_search`
commit per frame, usage gates per unit): the pattern "restart on a change against the
previous frame of another layer" exists in AV1 only.

Fast loop (12 DEV clips, CPU = instructions, ranking only):

| rung | lever | dJ | instructions | score |
|---|---|--:|--:|--:|
| av1 veryfast | `chroma.feedback_disposable=0` | +0.01 % | -2.03 % | -1.15 [-1.80, -0.55] |
| av1 veryfast | the switch and `av1.cdef_candidate_per_layer=1` | +0.40 % | -3.12 % | -1.39 [-2.41, -0.60] |
| av1 veryfast | `av1.cdef_candidate_per_layer=1` alone | +0.33 % | -0.47 % | +0.06 [-0.07, +0.20] |
| av1 faster | `chroma.feedback_disposable=0` | +0.07 % | -0.60 % | -0.18 [-0.41, +0.00] |
| av1 faster | the switch and the per-layer memory | +0.28 % | -0.92 % | -0.11 [-0.32, +0.06] |
| av1 faster | the per-layer memory alone | +0.24 % | -0.11 % | +0.19 [+0.03, +0.40] |
| av2 faster | `chroma.feedback_disposable=0` | +0.06 % | -0.48 % | -0.02 [-0.22, +0.16] |
| av2 fast | the same | +0.05 % | -0.45 % | -0.04 [-0.18, +0.12] |

AV2 is marginal (its presets gate layering, so few frames are disposable, and its probe and
deblocking still run): left off, not screened (coordinator, 2026-12-03).

Local screens (`nceval.quick --local`, draw 2026-12-03, 63 clips, on 534f8b0c9; the PC was
at load 31 with other agents' fast loops and mine, and both CPU checks say so):

| rung | lever | dJ | dCPU (time) | score | verdict |
|---|---|--:|--:|--:|---|
| av1 veryfast | the switch and `av1.cdef_candidate_per_layer=1` | +0.34 % | -1.79 % | -0.69 [-1.18, -0.18]; mean -0.66, upper bound -0.22 | NO VERDICT (paid screen required): the 6-pair check timed -0.34 % against instructions -2.99 %, a gap of 2.65 points over the 2 allowed. One clip to look at: `vc1k_android_indoor_slowmotion_darklight` dJ +8.8 % |
| av1 faster | the switch | -0.01 % | -0.03 % | -0.02 [-0.47, +0.44]; mean +0.02, upper bound +0.42 | does not improve (and NO VERDICT: check timed +5.33 % against instructions -0.50 %, disturbed) |

Nothing is switched on in a preset. AV1 veryfast meets the rule on the timed figures but has
no verdict; it needs the same arm again on a quiet PC (or the paid screen), and a look at the
flagged clip:
`python3 -m nceval.quick --local --codec av1 --commit main --arm
veryfast:chroma.feedback_disposable=0,av1.cdef_candidate_per_layer=1`.
The flagged clip, looked at (`frame_cost --labels`, 90 frames, 800 kbps, base against the
switch and against the bundle): luma error and bytes are the same within 0.1 to 0.2 % in
every layer for both (mean inter luma MSE 5.531 -> 5.524 switch, 5.526 bundle; bytes +0.17 %
/ +0.08 %; worst single frame +4.9 % MSE, frame 73, a T2), at qindex 73 / 119 / 137 and 41.5
dB. Nothing visible in luma at this rate from either change; which metric or rate carries
the +8.8 % is not known (chroma is not in the tool's table). AV1 faster stays off
(monotone: a CPU-saving lever on from the fast end to veryfast only).

### Should HEVC faster, VP9 veryfast and VVC faster run gated layers? No (measured)

`layers.count=3` with H.264's gate (`adaptive=1`, `adaptive_max_camera_motion=16`,
`adaptive_max_compensable=1`, `adaptive_max_repeat_share=0.25`, `adaptive_max_static=0.68`,
`adaptive_max_camera_jitter=2`) against shipped, fast loop, 12 DEV clips, CPU = instructions:

| rung | dJ | instructions | score |
|---|--:|--:|--:|
| hevc faster | +2.11 % | -2.43 % | +1.37 [+0.18, +2.83] WORSE |
| vp9 veryfast | +6.92 % | -3.38 % | +5.53 [+1.56, +9.73] WORSE |
| vvc faster | +3.89 % | -1.28 % | +3.76 [+1.71, +5.92] WORSE |

The quality loss is the larger term in all three. Why the leaves lose more here than in
H.264: not known. These runs are without the candidate above (VP9 has no such switch yet).

## Per-frame constants 2026-12-03

> Historical (before the one-path bundle, 81c79b7a3, 2026-12-03): names removed options.

Work a frame pays whatever its blocks do, which no coding-side static exit reaches: the
analysis and the rate plan. Measured with `tools/dev/frame_cost.py` (callgrind Ir per frame,
user space, exact; not time) and `report --by fn|line` plus `--by call` (65f5aefb1 on
`work/early-static`, not on main yet), profiling build of 414f10986,
800 kbps, 720p, 16 frames, `layers.count=2 layers.adaptive=0`, T1 means. Static clip
`pool:pool_vidyo1`, moving clip `quick:crowd_mot17_09`.

| inclusive M Ir per T1 frame | av1 vf static | h264 vf static | av1 vf moving | h264 vf moving |
|---|--:|--:|--:|--:|
| T1 frame | 18.28 | 13.90 | 27.12 | 21.96 |
| analysis (`analyze_with` + `pre_analyze_inner`) | 4.59 | 3.63 | 6.64 | 4.64 |
| rate plan (`plan_rate`) | 0.67 | 0.19 | 0.59 | 0.17 |
| pre-pass (`PrePass::run_to`) | 1.18 | 1.18 | 1.19 | 1.19 |
| `RowSearch::search_row`, all of it | 2.14 | 1.43 | 4.28 | 2.50 |
| of it `search_row` self (`Fields::store` and the per-SB set-up, inlined) | 0.338 | 0.338 | 0.338 | 0.338 |
| of it `SbSearchContext::run` self | 0.558 | 0.473 | 0.911 | 0.687 |
| of it `zero_grid` | 0.170 | 0.170 | 0.094 | 0.094 |
| `temporal_noise` (rate plan) | 0.483 | 0.133 | 0.402 | 0.105 |
| `frame_noise` (`noise::update`) | 0.298 | 0.164 | 0.286 | 0.198 |
| `global::fit` | 0.212 | 0.060 | 0.215 | 0.061 |
| `StillTracker::update` | 0.186 | 0.177 | 0.181 | 0.173 |
| `RowSearch::new` (memset) | 0.175 | 0.175 | 0.175 | 0.175 |
| `Complexity::from_preanalysis` (rate plan) | 0.164 | 0.047 | 0.164 | 0.047 |
| `PrePass::new` (memset, calloc) | 0.133 | 0.133 | 0.133 | 0.133 |
| `MotionAnalysis::residual_per_sample` (two callers) | 0.073 | 0.027 | 0.073 | 0.027 |
| `TemporalSeeds::of` | 0.051 | 0.051 | 0.051 | 0.051 |
| `code_picture` self (per-superblock set-up, and on H.264 the inlined skip-run copies) | 0.119 | 1.310 | 0.120 | 1.387 |

Why H.264's `temporal_noise`, `from_preanalysis` and `global::fit` cost about a third of
AV1's: not read (both read `RowSample` rows; the presets' sampling was not compared).

What each computes and whether it has to (a: repeated work that could be incremental or
skipped, b: a store, copy or clear that better ownership removes, c: every block where only
some are needed, d: needed):

- **`Fields::store`** (b, partly fixed): copies each SB's bests from the kernel's layout
  (`GridBest`: u16 and u32 SADs and packed vectors, by block size) into the frame's 8x8,
  16x16, 32x32 and 64x64 grids that every later reader uses. The same cost on every frame,
  searched or static.
- **`temporal_noise`** (a, fixed): the median zero-vector 8x8 SAD, for rate control's
  quality floor; it collected every SAD and selected.
- **`frame_noise` / `noise::update_from`** (a): the flattest tenth's median SAD, the
  analyzer's noise estimate, read by this frame's static limits and gates. Its cost is the
  passes over the blocks (self 0.244 M of 0.298 M), not the two selections (0.05 M), so a
  histogram median gains little.
- **`global::fit`** (c): `is_textured` sums 64 8x8 variances for each 64x64 block of the
  sampled rows (0.16 M of the 0.21 M on AV1).
- **`StillTracker::update`** (a/b): advances the static runs and returns three fresh grids
  (and three more against the reconstruction) every frame. Readers per preset: not read.
- **`RowSearch::new`, `PrePass::new`** (b): clear freshly allocated grids that the frame then
  overwrites. Their callgrind figures are one instruction per byte of `rep stosb`
  (`RowSearch::new`: 172,423 Ir of memset for 172,080 bytes of grids at 720p), so in time
  they are far smaller than 0.31 M Ir reads.
- **`Complexity::from_preanalysis`** (a): two `1 + sqrt` sums over the sampled blocks
  (spatial and temporal hints); both are read every frame (rate log, start-up feedback,
  frame budget).
- **`zero_grid`, `SbSearchContext::run`** (c, not changed): a bypassed SB still builds its
  85-block zero grid from pre-analysis (610 Ir per SB self) and its statistics; `run`'s
  static path walks the SB's 64 pre-analysis blocks up to five times (`zero_sad_from_pre`,
  `zero_grid_from_pre`, `worst_cell_per_pixel`, `all_static`, then `me_dist` and
  `cost_variance_8x8` over the grid). Their split inside `run` was not measured.
- **Pre-pass** (d on these presets as they stand): every block's moments and zero SAD.

### Landed (exact)

Each against the build before it, built alike, streams identical in all four encodes;
`preset_identity` for both together.

| change | av1 vf static T1 | h264 vf static T1 | av1 vf moving T1 | h264 vf moving T1 |
|---|--:|--:|--:|--:|
| `residual_sigma`: median by counting in the pass that reads the blocks (SADs below 256 counted per value, larger ones kept for a selection that runs only when the median is among them) | -0.262 M (-1.43 %) | -0.074 M (-0.53 %) | -0.201 M (-0.74 %) | -0.047 M (-0.22 %) |
| `Fields::store`: rows copied straight from the kernel's arrays (`Grid::row_run_mut`) | -0.050 M (-0.28 %) | -0.049 M (-0.35 %) | -0.049 M (-0.18 %) | -0.049 M (-0.22 %) |

Both together against 414f10986: T1 -1.71 % (AV1 static), -0.88 % (H.264 static), -0.92 % and
-0.44 % (moving); T0 -0.58 %, -0.37 %, -0.46 %, -0.23 %; key frames unchanged. `search_row` self
is 0.289 M after the second change: the 8x8 copy is 3.75 Ir a block, the rest is the SB
context, `SbStats` and the aggregated rows.

**A bypassed superblock stores nothing (2026-12-03, exact).** A superblock a zero-vector gate
bypassed (`SbSearch::is_bypass`: static or one position) builds no zero grid and is not
stored: the fields keep their initial zero vectors, its `me_dist` is its zero SAD at every
size and its 8x8 cost variance comes from pre-analysis' SADs, and a reader's SAD there is
resolved from pre-analysis by the `Residual` view (`block`, `block_rows`, `aggregated_block`;
`fine()` and `aggregated()` are gone). `frame_cost.py`, e2120a246 against it, built alike,
800 kbps, 16 frames, `layers.count=2 layers.adaptive=0`, streams identical: AV1 veryfast
`pool_vidyo1` T1 17.376 -> 17.291 M (-0.49 %), T0 -0.09 %; H.264 veryfast `crowd_mot17_09` T1
22.698 -> 22.612 M (-0.38 %), T0 -0.11 %. By function on the static clip (T1, self Ir):
`search_row` -0.167 M, `zero_grid` -0.125 M (gone), `SbSearchContext::run` +0.106 M (the
variance from pre-analysis), `Residual::aggregated_block` +0.095 M (the planner's reads now
sum pre-analysis' SADs on a bypassed superblock). So the net is about 0.09 M a frame, not the
0.5 M the two rows above suggested: what the store saved the readers now pay in part.

### Candidates, not landed

Exact, in files the recon-only rewrite owns (`preanalysis.rs`, `analyzer.rs`, `noise.rs`,
`still.rs`), written up for that agent:

- **Grid reuse** (`RowSearch::new` 0.175 M, `PrePass::new` 0.133 M, both mostly callgrind's
  per-byte count): the analyzer keeps the grids of the frame before last and hands them to
  `RowSearch` / `PrePass` (every cell inside the picture is overwritten by `Fields::store`
  and the pre-pass rows; check the cells nobody writes before dropping the clear).
- **`frame_noise`** (0.30 M AV1): `analyzer::frame_noise` unzips the sample into two Vecs,
  then `noise::update_from` builds a bucket Vec, a SAD Vec and a key Vec. Passing the
  sample's iterator through and counting buckets in the first pass removes the unzip; size
  not measured.
- **`StillTracker::update`** (0.18 M): `advance` builds `still`, `still_runs` and a copy of
  the runs every frame, twice against the reconstruction; grids kept in the tracker and
  lent out would remove six allocations and copies. Skipping it where no preset reads the
  runs needs the readers listed first.
- **Hints from the pre-pass** (`from_preanalysis` 0.16 M, `is_textured` 0.16 M on AV1): the
  pre-pass can accumulate the per-row `1 + sqrt(sum_sq_dev)` sum in the same order (exact)
  and a per-SB variance sum for the global fit.

In `motion.rs` (free to take): one walk of the SB's pre-analysis blocks in `run`'s static
path instead of up to five; size inside `run` not measured.

Stream-changing (not tried here): analysis on a share of the blocks or rows of a disposable
frame, the noise and still updates skipped on disposable frames (the ledger's "cheaper
shared analysis on disposable frames", 2026-12-01).

Reviewed and left: the per-superblock set-up in `picture_coding.rs` is inside
`code_picture`'s self cost, 0.12 M on AV1 (500 Ir per superblock, everything inlined there
included); the per-leaf `[Mv::ZERO; MAX_SUB_BLOCKS]` in `inter_leaf.rs` is 256 bytes on H.264
leaves with `partition_search` only; no function of `layer_propagation.rs` appears in
these T1 profiles.
The quality loss is the larger term in all three. Why: next section.

### Why layers lose outside H.264 (measured 2026-12-03)

Method: `tools/dev/frame_cost.py run --labels` (extended for this: per frame and per class
the quantizer, bytes, luma error of the encoder's reconstruction and the skip / copy / intra
shares; `report --frames`), one static clip (`pool:pool_vidyo1`) and one moving clip
(`quick:crowd_mot17_09`), 800 kbps, 60 frames, the same binary, forced `layers.count=2
layers.adaptive=0` against the flat arm without QP cadence (`layers.count=1
rate.cadence_period=1 rate.cadence_startup_period=0`); and the fast loop (12 DEV clips) of
the same pair and of forced L1T2 against the shipped flat arm.

Per layer (flat = the flat arm's inter frames; Ir per frame; error = luma MSE, a diagnostic):

| codec@preset, clip | flat QP / bytes / MSE / Ir | T0 QP / bytes / MSE / Ir (vs flat) | T1 QP / bytes / MSE / Ir (of a flat frame) | whole: MSE / bytes / Ir |
|---|---|---|---|---|
| h264@faster static | 28.5 / 3395 / 5.43 / 41.7 M | 27.3 / 6357 / 4.72 / 49.6 M (+19 %) | 33.8 / 720 / 5.98 / 19.8 M (0.47) | -1.3 % / +2.5 % / -16.2 % |
| h264@faster moving | 44.0 / 3329 / 72.3 / 43.4 M | 42.6 / 5454 / 61.1 / 51.4 M (+19 %) | 47.9 / 1325 / 95.4 / 27.5 M (0.63) | +8.7 % / +0.7 % / -8.8 % |
| hevc@faster static | 28.2 / 3389 / 4.75 / 43.6 M | 27.6 / 6114 / 4.37 / 58.4 M (+34 %) | 33.8 / 777 / 5.36 / 23.2 M (0.53) | +2.6 % / +0.3 % / -6.8 % |
| hevc@faster moving | 42.6 / 3307 / 59.0 / 50.0 M | 41.7 / 5447 / 51.4 / 66.9 M (+34 %) | 47.3 / 1193 / 72.3 / 31.6 M (0.63) | +5.2 % / -0.6 % / -1.9 % |
| vp9@veryfast static | 113.9 / 3121 / 6.60 / 44.0 M | 111.5 / 5563 / 5.81 / 51.5 M (+17 %) | 154.4 / 864 / 6.71 / 27.3 M (0.62) | -5.1 % / +1.3 % / -10.0 % |
| vp9@veryfast moving | 208.1 / 2966 / 59.8 / 52.4 M | 209.0 / 4611 / 60.6 / 60.3 M (+15 %) | 241.0 / 1411 / 79.7 / 36.5 M (0.70) | +17.5 % / +0.5 % / -7.3 % |
| vvc@faster static | 27.9 / 3425 / 4.28 / 93.7 M | 27.0 / 6531 / 3.76 / 127.7 M (+36 %) | 33.9 / 687 / 4.63 / 44.2 M (0.47) | -2.0 % / +3.5 % / -7.9 % |
| vvc@faster moving | 42.1 / 3343 / 52.0 / 104.1 M | 40.6 / 5738 / 44.1 / 142.1 M (+36 %) | 47.0 / 1243 / 62.6 / 62.8 M (0.60) | +2.8 % / +2.8 % / -2.0 % |

T1 decisions on the static clip (share of the coded area): no residual HEVC 87 %, VP9 85 %,
VVC 82 %; H.264 static skip 69.5 % (its `P_Skip` outside static skips is not marked in the
label dump) and 14.9 % more left an exact copy; intra 0.0-0.2 % in all four. Offered to the
shared static test (every 8x8 cell of the leaf static): H.264 70.1 %, HEVC 24.7 %, VVC
23.5 %, VP9 20.5 %, on the same analysis (75.6 % of superblocks searched as static in H.264
and HEVC alike): the larger leaves of the other codecs are static in every cell less often.

Fast loop, forced L1T2 (dJ / instructions / score):

| rung | against flat without cadence | against the shipped flat arm (with its cadence) |
|---|---|---|
| h264 faster | -2.22 % / -17.35 % / -7.17 [-11.74, -3.93] | -0.66 % / -16.46 % / -5.36 [-9.29, -2.48] |
| hevc faster | -4.86 % / -5.84 % / -6.66 [-11.90, -2.04] | -0.46 % / -4.03 % / -1.70 [-4.40, +0.77] |
| vvc faster | -1.37 % / -10.27 % / -2.40 [-6.87, +1.86] | +2.52 % / -3.77 % / +2.14 [-0.07, +4.20] |
| vp9 veryfast | +7.03 % / -9.05 % / +3.30 [-5.56, +10.99] | +11.34 % / -4.08 % / +9.66 [+4.50, +13.59] |

The questions asked, with the measured answer:

- **Is a T1 frame predicted from the nearest base frame?** Yes, in every codec: the
  structure is the engine's (`structure.rs`, L1T2 position 1 references slot 0, the T0
  before it, distance 1; read), and the T1 frames' cost and skip shares above are those of
  distance-1 prediction.
- **What quantizer offset do the leaves get?** The same ladder in all: T1 - T0 is +6.5
  (H.264), +6.2 (HEVC), +6.9 (VVC) QP on the static clip, and 43 qindex in VP9 (the same 6
  QP units on its scale); 5.3 to 6.4 on the moving clip (VP9 32, its T1 at 241 of 255).
- **Do the base frames get the bits back?** Yes: T0 frames take 1.55 to 1.9 times a flat
  frame's bytes, T1 frames 0.2 to 0.45, and the stream's bytes stay within -0.6 to +3.5 % of
  the flat arm's.
- **Is the shipped flat arm's QP cadence what layers were compared against?** Yes, and it is
  most of the answer for HEVC and VVC. Against flat WITHOUT cadence layers gain in HEVC
  (-4.86 %, more than H.264's -2.22 %) and VVC (-1.37 %). The cadence alone is worth about 4
  points in HEVC, VVC and VP9 and 1.6 in H.264 (the difference of the two columns), and it
  already runs its non-base frames cheaply, so against the shipped arm layers add little
  quality (HEVC -0.46 %) or lose (VVC +2.52 %).
- **Are T1 frames coded with merge / skip as cheaply as H.264's `P_Skip`?** In bits, yes:
  687 to 864 bytes a static T1 frame in all four. In instructions a T1 frame is 0.47 to 0.62
  of a flat frame in all four as well.

Defects found:

1. **VP9: every inter frame of a layered stream is error resilient, and that is the whole
   loss.** `nc-vp9` sets `error_resilient_mode` on every inter frame once the stream has
   layers (`begin_frame`: `position.layers > 1`), which resets all probabilities to their
   defaults on every frame, T0 included, forbids backward adaptation and drops the previous
   frame's vectors (VP9 §7.2). Measured by a probe build that makes the FLAT stream's inter
   frames error resilient (branch `disposable2-vp9-probe`, never to land): VP9 veryfast dJ
   +10.83 % [score +10.34], against +11.34 % for forced L1T2 over shipped flat. In the
   table the moving clip's T0 frames take 1.55 times the bytes at the same qindex for no
   quality (60.6 against 59.8). The standard gives a droppable top layer no cheaper form:
   without the flag a T0 frame reads the vectors of the frame decoded before it, which a
   base-layer receiver never decoded, and with the flag the contexts reset (libvpx's SVC
   pays the same). A second probe drops the flag from layered streams, so their top layer
   is no longer droppable (branch `disposable2-vp9-probe2`, never to land as it is): forced
   L1T2 against shipped flat goes from +11.34 % to dJ +0.82 %, instructions -2.14 %, score
   -0.06 [-2.62, +2.49]. So VP9 can have layers as a coding structure (efficiency about
   neutral, a little compute) or as scalability (droppable, 11 % dearer), not both; which
   the VP9 presets want is the owner's call.
   **Follow-up, landed (exact at every shipped preset):** only a frame that does not predict
   from the frame coded before it is error resilient now (`begin_frame`,
   `reference.distance != 1`): the leaves of a layered stream keep their reference's vectors
   and lose the flag, the base frames keep it. It cannot go further within the standard:
   `use_prev_frame_mvs` is derived, not signalled (our decoder, `decoder/mod.rs`: no flag,
   same size, last frame shown), so a base frame without the flag reads the vectors of the
   leaf decoded before it, which a base-layer receiver never decoded (probe 2 fails exactly
   there: `vp9-medium-l1t2: max_t0` in ffmpeg), and the flag itself resets all four contexts
   (`setup_past_independence`), so a context index per layer cannot survive a base frame.
   With the change, landing conformance 242/242 and 242/242 with `layers.count=3
   layers.adaptive=1` (every operating point, the base layer alone included, in vpxdec,
   ffmpeg and ours). Fast loop, forced L1T2 against shipped flat: +11.34 % -> dJ +10.18 %,
   instructions -3.61 %, score +8.69 [+3.80, +12.56] (against flat without cadence +6.55 %):
   the base frames' reset is nearly all of the cost. AV1 and AV2 do not have the pattern:
   each saves its CDFs per reference slot and an inter frame starts from its reference's
   (`slot_cdfs`, `primary_ref_frame`; `slot_contexts`), nothing is reset on a layered frame
   and no preset turns CDF adaptation off on one.
2. **HEVC and VVC: the compute saving is a quarter of H.264's because the T0 frames cost a
   third more, not because the leaves are dear.** Layering moves bytes into T0 frames (1.8
   times a flat frame's), and these codecs pay about twice H.264's instructions per extra
   coded byte: HEVC static T0 +14.8 M Ir for +2725 bytes (5.4 K Ir a byte; `write_residual`
   to the writer +1.25 M and to the bit estimator +0.77 M, the 16x16 forward transforms
   `staged16_bounded` +1.18 M, `hevc_rows::<16>` +1.03 M, `paired::forward::<16>` +0.71 M,
   quantization +0.53 M, sign hiding +0.46 M, SAO statistics +0.40 M), H.264 +7.9 M for
   +2962 bytes (2.7 K Ir a byte). With H.264's T0 growth HEVC's pair of frames would save
   14 % instead of 6.5 %. The residual is transformed, quantized and bit-estimated in the
   decision and again in the coding. For the HEVC / VVC owners: the trial transforms of a
   leaf whose decision is not in doubt; this is not layer-specific (it prices every coarse
   to fine change of rate). The T0 frame's absolute self cost by stage (HEVC faster, M Ir a
   frame, flat -> layered; names grouped by pattern, as the absolute profile):

   | stage | static: flat -> L1T2 | moving: flat -> L1T2 |
   |---|--:|--:|
   | forward / inverse transforms, quantization, sign hiding, level shave | 7.26 -> 12.86 (+5.60) | 5.63 -> 10.12 (+4.49) |
   | residual writing and bit estimation (CABAC) | 3.93 -> 6.77 (+2.84) | 3.57 -> 5.79 (+2.23) |
   | residual and reconstruction sample work (difference, add, copies) | 1.65 -> 2.65 (+1.00) | 1.92 -> 2.95 (+1.03) |
   | in-loop filters (deblocking, SAO) | 4.33 -> 5.79 (+1.47) | 4.96 -> 6.37 (+1.41) |
   | mode decision (motion compensation, sub-pel, variance, ranking, intra) | 8.57 -> 10.31 (+1.74) | 13.12 -> 17.58 (+4.46) |
   | analysis motion search | 3.35 -> 3.56 (+0.22) | 4.84 -> 5.28 (+0.44) |
   | other | 10.19 -> 12.13 (+1.94) | 11.56 -> 14.45 (+2.89) |
   | frame | 39.27 -> 54.08 (+14.80) | 45.59 -> 62.55 (+16.95) |

   So it is more residual, not a longer search: the analysis search grows 0.2 to 0.4 M
   (hierarchical searches 16.6 -> 22.9 % of superblocks static, 53.5 -> 60.0 % moving), the
   residual path 9.4 M of the 14.8 M on the static clip (64 %) and 7.8 M of 17.0 M on the
   moving one (46 %), where the mode decision adds 4.5 M (intra area 7.7 -> 13.8 %). The area
   coded with a residual rises 43 -> 59 % (static) and 38 -> 51 % (moving) at a quantizer 0.6
   to 0.9 lower.
3. **The static skip does not carry the leaves outside H.264**, but it is not the missing
   lever either: forced L1T2 with `decision.static_skip=1` against without, HEVC faster dJ
   +0.15 %, instructions -1.15 %; VVC faster +0.25 % / -1.40 %. It is offered on a quarter
   of the static area there (leaf granularity, above).
4. **H.264's gate values are the wrong test for HEVC.** HEVC faster against shipped: H.264's
   gate with `layers.count=3` +1.37 [+0.18, +2.83] (the section before); the same gate with
   `layers.count=2` +0.13 [-0.67, +0.73] (dJ +0.56 %, instructions -1.40 %); FIXED L1T2 -1.70
   [-4.40, +0.77] (dJ -0.46 %, -4.03 %), and with the static skip -0.87 [-3.17, +1.28]. Fixed
   two layers ranks best but its interval spans 0: a candidate for a local screen at HEVC
   faster, not a pass.

### Leftover exact items for other owners (seen, not touched)

- nc-analysis: `RowSearch::new` and `PrePass::new` zero freshly allocated buffers every frame
  (0.16 M + 0.12 M Ir a frame, about 2 % of a static H.264 T1 frame).
- nc-analysis: `noise::update` (0.25 M a frame) runs on every frame of a flat stream and on
  T1 frames, but not on layered T0 frames (frame_cost H.264 and HEVC, `-247,950` in the T0
  difference): whichever is intended, the two structures differ.
- nc-hevc / nc-vvc: an unread T1 picture still deblocks (above); `HevcBackend::code_residual`
  is 0.97 M a frame on a T1 frame that is 87 % no-residual.
- nc-h264: `CodecBackend::last_cu_skipped` is not implemented, so the label dump marks no
  `P_Skip` outside static skips (it would also feed the partition search, so it is not a
  label-only change).
- nc-av2: an unread picture still deblocks whole and probes CDEF (the probe reads sampled
  rows only; deblocking only those rows would be exact).

## ME kernels 2026-12-03

An external review of the analysis motion search and its pyramid kernels (HME scans, grid
SADs, AVX-512 and SVE2 notes), each claim checked against the code and the linked binary
before anything was built. One item landed; the rest are recorded so they are not retried.

### Profile before (callgrind Ir per T0 frame, AVX2 tier, crowd_mot17_09 720p, 40 frames, 84c83ff6)

Callgrind cannot run the AVX-512 tier (valgrind has no AVX-512), so AVX-512-only kernels have
no row; they were read in the linked binary instead.

| function | HEVC faster (T0 50.15 M) | AV1 veryfast (T0 59.66 M) |
|---|---|---|
| `sad_grid_best_64x64::<2>` with `keep_min`, four-position calls | 1.73 M (3.45 %) | 2.08 M (3.48 %) |
| same, single-position calls | 0.11 M (0.22 %) | 0.15 M (0.25 %) |
| `keep_min` (inside the above) | 0.30 M (0.60 %) | 0.37 M (0.61 %) |
| unbounded scans, inclusive (`hme_level1` 12 per SB, `hme_centre`) | 0.51 M (1.01 %) | 0.59 M (0.99 %) |
| of which `scan_short` | 0.34 M (0.69 %) | 0.40 M (0.67 %) |
| bounded scans, inclusive (`hme` rows) | 0.43 M (0.87 %) | 0.53 M (0.89 %) |
| of which the `sad_scan_bounded` kernel | 0.36 M (0.71 %) | 0.44 M (0.74 %) |
| `SbSearchContext::run` self (`hme`, `hme_level1`, `full_pel` inlined) | 0.76 M (1.52 %) | 0.84 M (1.42 %) |
| `sample::avx2::downscale_2x` | 0.20 M (0.41 %) | 0.20 M (0.34 %) |

### Landed (exact)

- **x86 SAD scan takes the sliding path from 8 positions** (`68f3f3f73`, `pixel/avx2.rs`
  `SLIDING_GROUP`): the level-1 refinement's 8-position scans went to the per-position short
  path because of a `< 16` guard. 387/387 identical; T0 Ir per frame HEVC faster crowd
  49,972,740 -> 49,792,017 (-0.36 %), AV1 veryfast pan_jaad_0117 T0 -0.40 %, T1 -0.75 %,
  T2 -0.96 %. No timing was taken.

### Built, measured, not landed (all exact, 387/387 or identical arms)

Figures are Ir per T0 frame, HEVC faster crowd, against the build with the item above
(49.79 M), summed over the functions the change touches.

| item | kernels | driver and dispatch | net |
|---|---|---|---|
| HME and quadrant rows from the centre row outwards (tighter bound for the halfway exit) | `sad_scan_bounded` -8,641 | shared walk +143,319, `run` -102,626 | +0.06 % |
| `hme_level1` row by row, a row stopping once its quadrant sums cannot win | scans -16,255 | +122,244 | +0.21 % |
| `sad_scan_min`: the scan returns (minimum, first position) by `vphminposuw` instead of a row of 33 u32 | +50,367 | dispatch +25,625, `run` -66,708 | +0.02 % (H.264 medium: +5,895 of 101.8 M) |

- Why the bound ideas do nothing: the HME rows are already bounded by the window centre's
  SAD from row 0, so the order of rows changes the halfway exits by 2 % of the kernel; and a
  level-1 row's four quadrant sums rarely differ enough for three of them to exceed the best
  row's four.
- Why the fused minimum does nothing: the kernel's extra six instructions per group of eight
  equal the driver's two (vectorised) passes over the row.
- The tie rule, for whoever revisits the order: the result is the smallest (SAD, row,
  column); with rows in any order a row replaces the best below its SAD, or at its SAD when
  the row is above the best's row or is the still-unmeasured seed's own row; a zero bound
  skips the row, it does not end the search. A property test (random and every 3x3 tie
  pattern, bounded-kernel groups reported as exact, the bound, or above it) agreed with the
  raster scan.
- **Reading these A/Bs:** a gate build (no LTO, 16 codegen units) of a tree that differs in
  nc-dsp or nc-analysis sources moves 0.2-0.4 % of a frame's instructions in functions the
  change does not touch (the same set in all three: `global::is_textured` -133,920 inlined
  elsewhere as +94,504 and +38,940, `sad_grid_best_64x64_at` +228,603 against
  `sad_grid_best_x4_at` -90,739, `transpose_square` +70,719). The frame totals of the three
  rows above read +0.15 %, +0.31 % and +0.37 % for that reason; sum the touched functions.

The AVX-512 keep-minimum's masked stores (`keep_min_small_x4`, `keep_min_large_x4`,
`keep_min`: a masked store to `best.small` / `best.large` that the next update loads, a
suspected store-forwarding stall) were replaced by whole stores of the minimum and timed, as
instruction counts cannot show a stall: `nc-checkasm --bench --isa avx512` on the build box
(Xeon 8488C, one pinned core, a shared machine; two alternating rounds; back-to-back calls on
one `GridBest`, the worst case for a stall), ns per call base / candidate:
`sad_grid_best_x4` 146.69, 147.05 / 147.36, 146.84; `sad_grid_best_x4_even` 99.40, 103.02 /
101.40, 102.19; single-position `sad_grid_best` 46.73, 46.75 / 53.53, 47.96 and
`sad_grid_best_even` 30.01-30.74 / 31.19-32.30 (it gains a `vpminuw`). No stall to remove;
not landed.

### Dropped after reading the linked binary (not built)

- AVX-512 `sad_narrow_x4::<16>` "masked loads": already plain `vmovdqu` /
  `vbroadcasti32x4` loads; the all-ones mask is folded.
- AVX-512 single-position `grid::<STEP>` "stack round trip": 282 straight-line instructions,
  three stack references, nothing materialised; and single-position calls are 0.22 % of a
  frame.
- AVX-512 scans from one 64-byte row load: about 24 of ~280 instructions per 33-position row,
  ~0.06 % of a frame, for a second scan body beside the shared x86 one.
- Note for disassembly reviews: the `nc-dsp` library's own assembly (`cargo rustc --emit asm`)
  shows out-of-line `array::map` closure calls in the AVX-512 grid kernels that the linked
  binary does not have. Read the linked binary.

### SVE2 (facts, nothing built)

- `Isa::Sve2` exists and is dispatched on aarch64 Linux (`cpu.rs`, HWCAP2): the NEON table
  plus SVE2 forms of the 8x8 SATD tiles, the diff and transform families and high-bit-depth
  MC, film grain and SAO. The ME kernels (grid SADs, scans, `downscale_2x`) are the NEON +
  dot-product ones.
- Our SVE2 code is inline assembly on the low 128 bits (`simd/sve2.rs`; stable Rust has no
  SVE types). c8g (Graviton4, Neoverse V2) has 128-bit SVE2; the Jetson's Cortex-A78AE has
  none. No machine we measure on has 256-bit SVE2, so wide-load designs have nothing to run
  on.
- The 128-bit proposals have no instruction case: two loads and seven `vext` are nine
  instructions for the present eight loads; `UABALB`/`UABALT` is two instructions per 16
  bytes, as `UABD` + `UDOT` is now (and `pixel/neon_dotprod.rs` records `udot` beating the
  widening accumulate on the A78).
- No per-kernel c8g profile of these kernels exists in the docs; the Jetson's are the 2026-11-17
  sample shares (`docs/analysis/encode-kernel-sharing.md`) and 172 ns per 33-position scan.
- A test path would need qemu-user for correctness (earlier SVE2 checkasm runs under QEMU are
  recorded in `docs/handoff/h264-vs-openh264.md`; the command is not written down and the PC
  has no qemu on its PATH) and a paid Graviton4 box for timing (owner's decision).

## Gate and pre-analysis exact fixes 2026-12-03 (review)

An external review of main 92e929b30 and its linked x86 binary named four exact fixes; each
claim was checked in the code and the binary first. Item 4 (AV2/AV1 CDEF NV12 band-local
scoring) went to another agent.

- **Zero-vector gate reads the scene SADs in place** (`motion/zero_sads.rs`). Confirmed:
  `JudgedSads::of` made eight `memcpy` calls per SB into a 64-cell array, and on the cell
  presets (`zero_gate_cell` 32: AV1 and AV2 fast, faster) `JudgedSads::grid` built a 528-byte
  `GridBest` (vector tags, 32x32 and 64x64 sums) for one maximum. Now the SB sum adds whole
  rows as fixed-width arrays, and the 16x16 maximum of a whole SB is one pass of row-pair
  sums (one division: a constant divisor keeps the order); edge SBs keep the visible-block
  denominator of 92e929b30. A first version that summed with `flat_map` over the rows'
  slices did not vectorise and cost more than the copy (H.264 veryfast +28 k Ir/frame);
  the first 16x16 version accumulated cell by cell with index checks (AV1 fast static
  +45 k). 387/387 identical.
- **Measuring it.** Callgrind on every affected rung showed the gate itself cheaper (H.264
  veryfast / HEVC faster: `of` + its `memcpy` 57-62 k -> `sad` 33 k Ir per T0 frame; AV1/AV2
  fast: `of` + `grid` + the cell code inside `run` 130-170 k -> 74 k), but the T0 totals of
  H.264 and HEVC +0.06..+0.12 %: the rebuild changed the codegen of an untouched
  function, `PrePass::new` (its 115,200-byte block grid fill became a `memset` call, `rep
  stosb`), and callgrind counts each `rep stosb` byte as an instruction (+97..115 k "Ir" per
  frame, exactly the grid's bytes). The hardware count (`perf stat -e instructions:u`, 60
  frames, 3 runs, same binaries) is the check for that: H.264 veryfast crowd 2,281.75 M ->
  2,277.44 M (-0.19 %), static -0.17 %; HEVC faster crowd -0.17 %, static -0.12 %. Callgrind
  AV1 fast T0 -0.03 % crowd, -0.10 % static; AV2 fast T0 -0.01 % crowd, -0.06 % static
  (base: main 609180c0d built in the same way on the build box).
- **One full-resolution SAD per 8x8 block in pre-analysis** (`Dsp::sad_8x8_row`, new shared
  row kernel: scalar, AVX2 (one 32-byte `vpsadbw` a row covers four blocks; the AVX-512
  table keeps it, as it kept the quadrant kernel), NEON, SIMD128; checkasm `sad_8x8_row`
  at every row length, 1-8 blocks). Every reader of `PrePass`'s quadrant scratch was traced
  first: the only one was `analysis_stats_row`, which summed the four; the skip/static test,
  noise, the Residual view's zero SADs and labels read the block record's total
  (`sad_prev`); the half-level scene pass keeps its own quadrants and kernel. The statistics
  kernel now takes one u16 a block (a widening load in each tier). The two other quadrant
  callers need quadrants and keep the old kernel: `static_test::within_limits` (the worst
  4x4) and VP9's `residual_skip::plane_quad_sads` (4x4 cells). AVX2 hot loop in the linked
  binary: per four blocks 8 `vmovdqu` + 8 `vpsadbw` (memory operand) + 7 `vpaddq`, then
  `vpermd`, `vpackusdw`, `vmovq`; no spills, no bounds checks, no calls; the tail is the
  same on 8-byte `vmovq` loads. 387/387 identical; checkasm AVX2, AVX-512 (build box), NEON
  (Jetson), SIMD128 (node) all pass. Callgrind T0 per frame (base 609180c0d): the luma row
  kernel 248 k -> 156 k Ir (crowd); T0 H.264 veryfast -0.21 % crowd, -0.28 % static; HEVC
  faster -0.17 %, -0.19 %; AV1 fast -0.15 %, -0.17 %; AV2 fast -0.01 % (T2 -0.22 %), -0.07 %.
- **A bypassed SB's sums are taken once** (`motion/zero_sads.rs`, `views.rs`). Confirmed:
  the search sums the 64 zero-vector SADs into `zz_sad`; on a bypass
  `cost_variance_from_pre` walked the same blocks again for the sum beside the sum of
  squares, and a 64x64 `Residual::aggregated_block` query on a bypassed SB walked them a third
  time (`reference_sad_sum`) for the same total. The variance now takes `zz_sad` as its sum
  and the 64x64 query returns `SbStats::zz_sad` (smaller blocks still sum their cells). The
  superblock lookup is done once per query. 387/387 identical. Callgrind T0 per frame (base:
  the gate fix): H.264 veryfast -0.01 % crowd, -0.03 % static; HEVC faster -0.11 %, -0.17 %;
  AV1 fast -0.03 %, -0.07 %; AV2 fast crowd -0.01 % (T2 -0.05 %).
- **The frame's compensable share is taken once** (`motion_analysis.rs`
  `CompensableChange`, second review of main 01e72a1c2). Confirmed in the code and the
  linked binary: `Scene::compensable_share` and `Scene::noisy_still_residual` each called
  `MotionAnalysis::compensable_share` (one walk of every SB's 8x8 scene SADs), the residual
  then summed the whole scene grid a third time, `motion_signal` asked for both and the
  cadence hint (scheduler, rate plan, block plan) for the share again; on reference
  distances over 1 the scheduler computed and then dropped them (`Option::filter`). Now the
  share and the grid's total change (the SBs tile the block grid, so the walk's sum is the
  total) are one `CompensableChange` stored on `MotionAnalysis` when the frame is analysed
  (`None` without a scene grid or without quarter-level evidence, as before); every reader
  takes it from there and the scheduler checks the distance first. 387/387 identical.
  Callgrind AV1 medium, crowd_pp22_189_1080p, 20 frames, base main 963970f2e (gate builds
  from the build box): `compensable_share` 1,064,564 + `noisy_still_residual` 22,337 Ir
  per T0 frame -> `CompensableChange::of` 212,851; T0 395.89 M -> 395.12 M (-0.19 %), key
  +0.01 %. `__memcpy_avx_unaligned_erms` showed +103 k "Ir" per T0 frame from a call site
  outside the change (codegen of a move after the struct grew; `rep movsb` bytes count as
  instructions), inside the net fall. H.264, HEVC, VP9, AV2 and VVC read the same shared
  view through the same schedulers: the same saving applies to every codec and preset with
  motion analysis; nothing codec-local exists.
- **A fractional skip candidate the search beats is declined at once**
  (`static_skip.rs` `predicted_within`, same review). Confirmed: after `found_better` found
  the analysis vector better, the luma frequencies (or 4x4 SADs) were still measured before
  the rejection. Now it returns there; the luma prediction already written is unchanged,
  chroma was never predicted on that path, and a plane test that would have been `None`
  ended in the same decline. 387/387 identical. Callgrind crowd_pp22_189_1080p, 20 frames,
  base 65ecd11c8: HEVC faster T0 136.79 M -> 136.57 M (-0.16 %; `frequencies_within`
  110.7 k -> 92.2 k, `predicted_within` 26.5 k -> 24.3 k), HEVC fast T0 -0.11 %; H.264
  veryfast +0.00 % (its moving candidates are rare there). The reviewer's second point (check
  the displacement before `worst_analysis_cell` scans the cells) was tried and dropped:
  it saved nothing measurable on HEVC and raised H.264 veryfast T0 +0.02 %, T2 +0.05 %
  (`samples_within` +10 k, the scan +9 k Ir a frame: worse codegen of the zero-vector path
  the static test takes almost always). AV1, VP9, AV2 and VVC run the same shared engine test
  (`decision.early_skip` presets take the saving where they offer fractional candidates);
  nothing codec-local.
