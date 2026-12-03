# Lean pre-analysis (2026-11-11)

Goal: cheaper frame pre-analysis (`crates/nc-analysis/src/preanalysis.rs`,
pyramid, still, noise), partly by measuring at lower resolution.

## Where the time is (Jetson, perf cycles per 720p macroblock, crowd_mot17_09, CBR 600)

| stage | h264 Default | H.264 Faster | H.264 Veryfast | hevc Default | HEVC Faster |
|---|---|---|---|---|---|
| `sad_quads_8x8_row` (luma + chroma change vs previous frame) | 123 | 130 | 134 | 133 | 135 |
| `moments_8x8_row` | 83 | 73 | 80 | 84 | 71 |
| `preanalysis::analyze` (per-block loop) | 69 | 72 | 71 | 68 | 74 |
| pyramid `downscale_2x` | 46 | 38 | 29 | 53 | 67 |
| still / noise / global | 67 | 71 | 74 | 87 | 73 |
| total encode | 5500 | 3266 | 2942 | 9391 | 5457 |

x86 (callgrind, 30 f): pre-analysis is 7.3% of H.264 Faster instructions,
the per-block loop alone 2.9% (~65 instructions per 8x8 block).

## What the change check costs (owner question: why do even rows save so little?)

Jetson bench (`preanalysis::analyze` and its kernels alone over 60 real
crowd 720p frames, ns per macroblock; x 1.56 for cycles) plus x86
callgrind with cache and branch simulation:

| piece | Jetson c/MB | bound by | evidence |
|---|---|---|---|
| current luma stream (first read, in the moments pass) | ~55 | memory | x86: one L1 miss per cache line exactly; kernel variants no faster |
| previous luma stream (the luma SADs) | ~59 | memory | SAD alone 76 ns real vs 40 with prev = cur |
| chroma, both frames (4 streams) | ~50 | memory | 32 ns real, 23 with prev = cur |
| SAD / moments arithmetic | <10 | - | udot, zipped stores, 4 chains, prefetch: all within 2 ns |
| per-block loop (stats, static test, 16-byte stores) | ~80 | compute, IPC ~2 | 66 x86 instructions per 8x8 block; 0.27 mispredicts per block |
| grid zeroing per frame | 0 | - | push instead of zeroing: no change |
| pyramid downscale re-reading the current luma | 30-50 | memory | 39 ns alone; 11 ns when run per strip after the moments |

Rows are visited in order (8-row strips, blocks left to right), so
locality is as good as a separate pass gets: the cost is that every
stage streams whole frames from memory. Even rows halve only the
previous frame's luma (the moments still read every current row), about
a quarter of the change check, and the static decisions they change cost
coding time back. Still recomputed elsewhere: the motion search's
zero-vector SAD per 64x64 (`sad_wide::<64>` on even rows, ~1.1% of
H.264 Faster) and its zero-vector grid for static SBs (~1%) re-read both
frames for what the pre-analysis 8x8 SADs hold exactly; using those is a
behaviour change (exact SADs instead of even-row estimates), the next
lever.

## Landed

> **Historical, removed 2026-12-03.** This section predates the one-path bundle and names what it deleted: source analysis and its switch (`analysis.recon_reference`, `ReferenceSource`, the kept source frames), row sampling (`analysis.frame_sample_rows`), even-row statistics (`analysis.preanalysis_rows`), the non-mean pyramid levels (`analysis.pyramid_downsample`), the search's own zero-vector SADs (`analysis.zero_sads_from_pre` is now the only behaviour) and the two-path scene fit. Every codec and preset now analyses against the reconstruction, whole frame, on 2x2-mean levels (docs/handoff/static-detect.md, "One path: built").

- Dot-product NEON moments (`nc-dsp/src/sample/neon_dotprod.rs`): moments
  83 -> ~55 c/MB, H.264 Faster -2.9% cycles, identical streams.
- The half pyramid level is downscaled per luma block row inside
  pre-analysis, right after the row's moments (`Pyramid::half_to_fill`),
  for frames whose search reads it; the encoder applies the frame's search
  role before the frame-hold pre-analysis so that is known. Jetson (3
  runs each): downscale -15/-17/-26 c/MB, total H.264 Faster -0.8%,
  Fastest -0.8%, Default -0.5%; x86 within 0.1%; identical streams.
- Branch-free static test: x86 pre-analysis loop -7% instructions, Jetson
  bench -5.5 ns/MB (~0.3%); identical streams.

- `analysis.zero_sads_from_pre` (on in H.264 Veryfast): the motion
  search's zero-vector SAD per 64x64 and the zero-vector grid of static
  and one-position SBs come from the pre-analysis 8x8 SADs (exact) instead
  of an even-row re-read of both frames. H.264 Veryfast: Jetson -1.5%
  cycles, x86 +0.1%; pool levels J_real -0.36% [-0.61, -0.09] (L2+L3
  pooled, quality +0.2%, no guards); 900-frame single-key static run
  within 0.1 dB per third; static_recovery passes. H.264 Faster: Jetson
  -0.5%, x86 +0.4%, L1 quality +0.28%: not taken.

## Even rows everywhere / decimated pyramid (landed in H.264 Faster)

> **Historical, removed 2026-12-03.** This section predates the one-path bundle and names what it deleted: source analysis and its switch (`analysis.recon_reference`, `ReferenceSource`, the kept source frames), row sampling (`analysis.frame_sample_rows`), even-row statistics (`analysis.preanalysis_rows`), the non-mean pyramid levels (`analysis.pyramid_downsample`), the search's own zero-vector SADs (`analysis.zero_sads_from_pre` is now the only behaviour) and the two-path scene fit. Every codec and preset now analyses against the reconstruction, whole frame, on 2x2-mean levels (docs/handoff/static-detect.md, "One path: built").

`analysis.preanalysis_rows` 1: moments (`moments_8x4_row` on even rows,
doubled), the luma change and chroma change all read even rows only; the
quarter static limit x1.5 (`EVEN_ROW_SUB_BLOCK_RATIO`) keeps the static
share (uncalibrated, the noisy crowd lost 15 points of static blocks and
x86 coding work rose 2%). `analysis.pyramid_downsample` 1 / 2: the half
search level from even rows only, horizontal pair means / decimated
(`pairs_2x` kernels). Jetson (3 runs, total cycles): rows + decimated
H.264 Faster -1.8%, Fastest -0.6%, Fast 0; rows + pair means -0.7 / -0.4%.
x86 rows + decimated: faster -0.3%, fastest -0.8%. H.264 Faster, rows +
decimated: pool levels J_real -0.88% [-1.11, -0.67] (quality 0.0%), no
guards; single-key static run within 0.2 dB per third. Fastest not yet
screened (smaller gain).

### Earlier probe

Upper bound first: a timing probe read only even rows in every
pre-analysis stream (current and previous luma, chroma of both frames,
and the pyramid's half level built from even rows only, i.e. decimated
vertically). Jetson, 3 runs each, pre-analysis stages: 338 -> 285 c/MB
(-53, ~1.7% of H.264 Faster, ~1.8% of Fastest); totals within run noise
(the probe's values were not valid statistics, so coding time moved
too). That is the ceiling of the whole family before any quality cost:
the remaining ~285 c/MB are the per-block loop (~80), still/noise/global
(~70) and stream latency that halving does not remove. Below the 2% bar,
so the real kernels (an 8x4 moments kernel per ISA, decimated pyramid
modes) were not built or screened.

## Tried and dropped (each per-stage number is ±10 c/MB sampling noise)

> **Historical, removed 2026-12-03.** This section predates the one-path bundle and names what it deleted: source analysis and its switch (`analysis.recon_reference`, `ReferenceSource`, the kept source frames), row sampling (`analysis.frame_sample_rows`), even-row statistics (`analysis.preanalysis_rows`), the non-mean pyramid levels (`analysis.pyramid_downsample`), the search's own zero-vector SADs (`analysis.zero_sads_from_pre` is now the only behaviour) and the two-path scene fit. Every codec and preset now analyses against the reconstruction, whole frame, on 2x2-mean levels (docs/handoff/static-detect.md, "One path: built").

- **Half-resolution change** (`analysis.preanalysis_scale`, branch
  `lean-preanalysis-halfres`): luma SAD on the half pyramid levels, static
  limit x0.85 (calibrated: static share within -0.6..+2.8 points of full
  resolution on six TRAIN clips; x0.5 made 2-10 points fewer blocks
  static). The change SADs fall ~45 c/MB, but every frame then needs the
  half level before pre-analysis (+20, it re-reads the full luma) and a
  spread pass (+15): total cycles H.264 Faster +1.2%, fastest +2%,
  Default -0.2%, HEVC Faster +0.1%; x86 +0.4%. It only pays if the half
  level comes out of the moments pass (one read of the luma) — a fused
  moments + downscale kernel, worth ~1% at best. Not screened.
- **Even rows** (`analysis.preanalysis_rows`, branch
  `lean-preanalysis-evenrows`, owner idea): the luma change check reads
  only even rows of both frames (one quadrant-SAD call per two-block-row
  strip at doubled stride; halves doubled, static limits unchanged).
  Jetson, three runs each: the change SADs fell only ~12 c/MB (not half),
  total cycles H.264 Faster +1.2%, H.264 Veryfast -1.6%; x86 +1.2%
  instructions (coding work follows the changed static decisions). Below
  the 3% bar, so not screened, and even-row moments (now ~40 c/MB, at most
  ~0.7%) were not built.
- udot quadrant SADs: no gain (the change pass is memory-bound on the
  previous frame). Software prefetch of the next strip: no gain.
- A flatter per-block loop (per-row chroma maxima): no Jetson gain, +18%
  x86 instructions in the loop.
