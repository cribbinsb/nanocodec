# Lean pre-analysis (2026-11-11)

Goal: cheaper frame pre-analysis (`crates/nc-analysis/src/preanalysis.rs`,
pyramid, still, noise), partly by measuring at lower resolution.

## Where the time is (Jetson, perf cycles per 720p macroblock, crowd_mot17_09, CBR 600)

| stage | h264 Default | h264-faster | h264-fastest | hevc Default | hevc-faster |
|---|---|---|---|---|---|
| `sad_quads_8x8_row` (luma + chroma change vs previous frame) | 123 | 130 | 134 | 133 | 135 |
| `moments_8x8_row` | 83 | 73 | 80 | 84 | 71 |
| `preanalysis::analyze` (per-block loop) | 69 | 72 | 71 | 68 | 74 |
| pyramid `downscale_2x` | 46 | 38 | 29 | 53 | 67 |
| still / noise / global | 67 | 71 | 74 | 87 | 73 |
| total encode | 5500 | 3266 | 2942 | 9391 | 5457 |

x86 (callgrind, 30 f): pre-analysis is 7.3% of h264-faster instructions,
the per-block loop alone 2.9% (~65 instructions per 8x8 block).

## Landed

- Dot-product NEON moments (`nc-dsp/src/sample/neon_dotprod.rs`): moments
  83 -> ~55 c/MB, h264-faster -2.9% cycles, identical streams.

## Tried and dropped (each per-stage number is ±10 c/MB sampling noise)

- **Half-resolution change** (`analysis.preanalysis_scale`, branch
  `lean-preanalysis-halfres`): luma SAD on the half pyramid levels, static
  limit x0.85 (calibrated: static share within -0.6..+2.8 points of full
  resolution on six TRAIN clips; x0.5 made 2-10 points fewer blocks
  static). The change SADs fall ~45 c/MB, but every frame then needs the
  half level before pre-analysis (+20, it re-reads the full luma) and a
  spread pass (+15): total cycles h264-faster +1.2%, fastest +2%,
  Default -0.2%, hevc-faster +0.1%; x86 +0.4%. It only pays if the half
  level comes out of the moments pass (one read of the luma) — a fused
  moments + downscale kernel, worth ~1% at best. Not screened.
- **Even rows** (`analysis.preanalysis_rows`, branch
  `lean-preanalysis-evenrows`, owner idea): the luma change check reads
  only even rows of both frames (one quadrant-SAD call per two-block-row
  strip at doubled stride; halves doubled, static limits unchanged).
  Jetson, three runs each: the change SADs fell only ~12 c/MB (not half),
  total cycles h264-faster +1.2%, h264-fastest -1.6%; x86 +1.2%
  instructions (coding work follows the changed static decisions). Below
  the 3% bar, so not screened, and even-row moments (now ~40 c/MB, at most
  ~0.7%) were not built.
- udot quadrant SADs: no gain (the change pass is memory-bound on the
  previous frame). Software prefetch of the next strip: no gain.
- A flatter per-block loop (per-row chroma maxima): no Jetson gain, +18%
  x86 instructions in the loop.
