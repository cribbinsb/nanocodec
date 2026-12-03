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
  as things stand.** The benchmark's timed encodes ask for no reconstruction (no `--recon`,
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
  fourth frame. Likely cause (read, not verified by a test): the search re-runs whenever the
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

### Built, exact, not landed: unseen pictures in AV1 (branch `disposable-unseen-filters`)

92bc9a7fe: the engine tells the backend who reads the finished picture
(`PictureUse`, `CodecBackend::set_picture_use`; `reads_finished_picture` split from
`reads_frame_reconstruction`, since partition trials read blocks before any filter reaches
them, so `NODE_TRIALS` no longer makes every non-H.264 picture "read"), and AV1 leaves an
unseen picture's CDEF to decoders: no band where the strengths are reused, luma only where
the luma search measures it. preset_identity 387/387 against main on its first version (it
then never engages at a shipped preset); the final version's streams were identical in the
four `frame_cost` runs and it has had no identity run with the path engaged. It saves nothing
at any shipped preset (frame_cost AV1 veryfast T1 +0.05 % / -0.00 %), because the chroma error
ratio above counts as a reader; it is the base of the first candidate below, and is dead
code without it, so it is not landed. The same for VP9 (whole loop filter) and AV2 (CDEF
application after the probe) was written and measured at 0.0 % for the same reason; that
patch is not kept on the branch.

### Candidates for the coordinator (fast loop, 12 DEV clips, CPU = instructions; ranking only)

| rung | lever | dJ | instructions | score |
|---|---|--:|--:|--:|
| av1 veryfast | `chroma.feedback_disposable=0` (6915a328b on `disposable-unseen-filters`): disposable frames do not measure the error ratio, so their CDEF is left to decoders | +0.01 % | -2.03 % | -1.15 [-1.80, -0.55] BETTER |
| av1 faster | the same | +0.07 % | -0.60 % | -0.18 [-0.41, +0.00] BETTER |
| av1 veryfast | `nonbase.decision.subpel_half_only=1` | -0.02 % | -0.03 % | -0.04 [-0.12, +0.03] flat |
| av1 veryfast | `nonbase.analysis.window_half_width=1` | +1.32 % | -2.16 % | +0.09 [-0.55, +0.67] worse |
| av1 veryfast | `nonbase.decision.intra_gate_variance=1024` | +0.48 % | +0.08 % | +0.53 [+0.07, +1.01] worse |
| av2 faster | `nonbase.analysis.window_half_width=1` | +1.18 % | -1.80 % | +0.88 [+0.44, +1.27] worse |
| av2 faster | `nonbase.decision.intra_gate_variance=1024` | +1.20 % | -0.13 % | +1.18 [+0.34, +2.10] worse |

Next for the first row: the same switch for AV2's and VP9's own ratio parameters (their
`chroma.policy` is 0, so the engine switch does not reach them yet; AV2 T1 filters are
12-15 %, VP9's 21 % in the absolute profile), then a CDEF memory per layer in AV1 so that
layered frames stop searching every frame. H.264's levers of this kind are already in its
presets or rejected in the ledger (cheaper HME, parabola sub-pel, skip admission).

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
