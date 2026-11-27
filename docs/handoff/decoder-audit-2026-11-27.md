# Decoder hot-path audit (2026-11-27)

An independent pass over the six decoders' control paths, looking for the
kind of waste the AV1/VP9 encoder audit found (an iterator chain costing 6 %,
a per-coefficient recomputation of a per-block cap).

## Method

- Release callgrind (`profiling` profile, `--dump-instr=yes`) of one
  `decode --bench 1` pass per stream on the build box: per codec our
  crowd1080 3000k stream plus one foreign stream (x264, Axis 1080p HEVC,
  VVC conformance `8b420_A_2`, SVT-AV1, vpxenc, avmenc 2x2 tiles).
- Ranked by self cost per *function* (summing callgrind's file:function rows,
  which split one inlined loop over `iter/range.rs`, `slice/index.rs`, ...)
  and, the step that found everything below, by *loop*: per function, the
  most-executed instruction's count (the trip count) and how many
  instructions run that often (the body). A body of 4-8 instructions running
  tens of millions of times in control code is a scan, fill or clear.
  The per-instruction view (objdump against callgrind's addresses and
  source lines) then names the loop and shows its bounds checks, spills and
  memory-resident state.
- Bit-exactness: per-frame MD5 of every stream against the previous build.

## Landed

| Commit | Codec | Function | Cause | Release instructions |
|---|---|---|---|---|
| 579693d4d | HEVC | `sao::apply_band` (inlined into `LoopFilter::advance`) | scanned every 4x4 `BlockInfo` of each CTB row for `NO_FILTER` on every picture; 7-instruction loop, 18.4M trips | ours 1080p 7,038.5M -> 6,909.4M (-1.83 %) |
| a4641b7fe | AV2 | `coeff::read_typed`, `TileDecoder::residual_planes` | per transform: `fill(0)` of the whole buffer, `any()` scan (6-instruction loop, 38.6M trips), `end_of_block` raster pass, `entropy_context` sum: all known while reading | ours 1080p 11,631.1M -> 11,281.9M (-3.00 %) |
| 9979c32ea | AV2 | `ReferenceGrid::fill` | `flat_map` index iterator over 8x8 cells, twice, a bounds check a cell | 11,281.9M -> 11,234.6M (-0.42 %) |
| 0a08b69f4 | AV2 | `SymbolReader::symbol::<4>` | seven pushes, seven pops and `vzeroupper` per four-symbol read (a quarter of its instructions), needed only by symbols 1-3: those now read out of line | 11,235.1M -> 11,161.7M (-0.65 %) |

## Tried, not landed

- CABAC state in registers in the H.264 residual bin loops (split borrow of
  reader and contexts, and `refill` on values instead of `&mut self`): the
  loads left the loop but the stores stayed and spills grew; callgrind
  H.264 +1.8 %, HEVC +0.85 %, VVC +0.47 %. Cycles not measured: the
  store-to-load dependency removed may still pay on hardware.

## Seen, left for later (each under 1.5 %)

- AV2 `SymbolReader::symbol::<2>` (2.4 %): unrolled two-symbol read landed
  (-0.08 % ours 1080p, -0.11 % 600k), but its register saves stay at 18 % of
  its cost (hotpath_audit list 6 just below the threshold); the other
  alphabets have the same prologue.
- HEVC `PictureState::available`, out of line at 58 instructions a call:
  `#[inline(always)]` landed, -0.15 % ours 1080p, -0.27 % Axis 1080p.
- AV2 per-picture allocation and zeroing of `BlockState`/`EdgeGrid` (0.7 %);
  `EdgeMap::clear_row` memsets (1.2 %); `Av2Segments::new` scalar per-chunk
  copy (2.8 %, a measured trade-off, see its comment).
- VVC `same_pair_run` (deblock): two bounds checks per step, 1.3 % of the
  conformance stream. Rewritten as two strided iterators it was exact but
  +1.03 % instructions on that stream: not landed.
  `transform_tree::coded_units` nonzero scan (0.2 %).
- HEVC `PictureState::set_motion`: scalar `u32` fill of short rows (0.5 %).
- H.264 `InterContext::single`: ~400 instructions of setup per prediction
  block (10 % of decode), spread over window placement and checks; no single
  waste.
- AV1 and VP9: no loop of this kind above 0.3 %; their costs are in the
  coefficient readers and kernels, already ported from dav1d/libvpx.

## Why profiling missed these, and the check to add

Every finding sat inside a large function whose self cost looked legitimate
(`LoopFilter::advance` 13 %, `TileDecoder::residual` 4 %), and the loop's
instructions were spread over std-library file rows or charged to libc
`memset`, so no single row of a function-level report stood out. Per-change
profiling compares deltas, so a waste present from the start never shows.

The check, added to `tools/dev/hotpath_audit.py` as its lists 5 and 6
(list 3 already covered libc callers): a per-loop report from `--dump-instr=yes` callgrind of the
decoder yardstick streams (and encoder presets) at each release, flagging in
non-kernel code (a) loops of at most 8 instructions costing 0.3 % or more,
(b) functions called a million times or more whose prologue and epilogue are
a fifth or more of their self cost, (c) `memset`/`memcpy` callers at 0.3 %
or more. New flags are review items, kept with the yardstick results.
