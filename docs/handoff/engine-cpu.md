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
