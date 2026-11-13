# Stream analysis (decoder block records, `nanocodec stat`, demo overlays)

Branch `stream-stats` (worktree `~/nanocodec-data/worktrees/stream-stats`,
target `~/nanocodec-data/targets/stream-stats`).

## What exists

- `nc_common::stream_stats`: a codec-neutral, opt-in analysis sink. A
  decoder given a `StreamStats` (`Decoder::collect_stats`) pushes one
  fixed-size `BlockRecord` per coding, prediction, transform and loop-filter
  block. Each record has the rectangle in luma samples, a `Pred` (intra / inter /
  skip / merge), a `Shape`, depth, modes, `IntraClass`, flags (coded planes,
  transform skip, QP delta coded, bi), QP and delta, two reference indices,
  vectors and MVDs, non-zero levels and bits. Picture-level facts go in with
  `fact()`. Records of the last completed picture are in `records()`.
  `aggregate` turns a picture's records into keyed tallies (`keys`).
  `records_only()` skips the tallies, which bounds memory for a viewer.
  `pack_records` packs them into 24 `i16` values each, for the page.
- HEVC (`nc-hevc/src/dec/stats.rs` + parse points in `ctu.rs`) and H.264
  (`nc-h264/src/decoder/stats.rs`, built from the decoded `MbState` after
  each macroblock) fill it. H.264 limits are in its module doc: MVDs are
  magnitudes only, chroma coded flags are per MB, and bits are per MB.
- `nanocodec stat --codec hevc|h264 --input S [--json]` writes per-picture
  tallies; `nceval.streamstats --codec hevc|h264 S` (`toolstats.py`)
  summarises key and P frames. Example: `docs/analysis/soc-encoder-tools.md`.
- nc-web (analysis build): `BrowserDecoder.set_analysis(on)` returns
  whether the codec is supported; `analysis_frame()` packs the latest
  picture's records and returns their byte offset; `analysis_length` gives
  the count.
- Page: `web/analysis.js` reads, summarises and draws the records;
  `web/analysis-view.js` holds the controls, the per-view overlay and stats,
  zoom and pan, layouts, fullscreen and the hover record. The decode worker
  sends the records with each shown frame while analysis is on.

## Off means free: a Cargo feature

All analysis code is behind the `analysis` feature (nc-common's
`stream_stats`, the hooks in nc-hevc and nc-h264, nc-web's export, nc-cli's
`stat`), off in every normal build. The normal decoders, CLI, C API and
WASM modules therefore contain none of it. Two earlier designs cost too
much with analysis off. A runtime test at every parse point cost +0.3%
HEVC / +0.2% H.264 decode instructions. Monomorphising the parser on a const
flag was worse (+1.2%): the two instances give the parser's single-call
helpers two callers, and LLVM stops inlining them. The hooks are
`#[cfg(feature = "analysis")]` statements, on the pre-sink code unchanged.
In HEVC, `sao::parse` returns `Signalled`, which is `()` without the feature.

- Analysis builds: `cargo build -p nc-cli --features analysis` (in its own
  target dir, for `nanocodec stat`), and `pkg/analysis/` (tools/web/build.sh),
  which the page loads only when a viewer switches analysis on. Switching
  analysis restarts the comparison with that module.
- Checks: land.sh builds only the default configuration. `check.sh`'s full
  run adds feature-on clippy (nc-cli, nc-web) and tests (nc-common, nc-hevc,
  nc-h264, nc-cli).

## Filling the records for the other decoders

Each decoder needs: a `stats: Option<StreamStats>` field; `collect_stats`,
`stats` and `take_stats` as in HEVC; `begin_frame` + facts at picture
start (set `facts::MV_UNITS_PER_SAMPLE`); `finish()` when the picture is
done; and records pushed at these points:

- **AV1 / AV2** (`nc-av1`, `nc-av2` block decode): one Coding record per
  block (`decode_block`: bsize gives w and h, `Pred::Skip` for skip mode
  or skip with no residual, intra or inter), with Shape from the partition
  type (`PARTITION_HORZ` = `HalfHorizontal` and so on; the 4-way and
  HORZ_A/B partitions map to the nearest shape, or add variants). Push one
  Prediction record per block: the intra y mode with `IntraClass` (`DC_PRED`
  = Dc, `SMOOTH*` and `PAETH` = Planar or Other, directional modes = Angular
  with the angle delta in `mode2`), or the inter mode with merge-like modes
  (NEAREST / NEAR / GLOBAL) as `Pred::Merge` and NEWMV as `Pred::Inter`, plus
  the vectors at 1/8 sample (`MV_UNITS_PER_SAMPLE` = 8). Push one Transform
  record per transform block (tx size and depth, the `all_zero` flag as
  coded) and the qindex as `qp` (clamped to i8, or add a field). CDEF and
  loop restoration go in Filter records per 64x64 or unit. Bits come from
  the symbol decoder's position (dav1d-style `msac` tell).
- **VP9** (`nc-vp9`): per block, the same as AV1 with VP9 modes
  (`ZEROMV`/`NEARESTMV`/`NEARMV` = Merge, `NEWMV` = Inter); segment-level
  QP; the tx size per block. Bits come from the bool decoder's position.
- **VVC** (`nc-vvc`): as HEVC, plus multi-type-tree shapes (binary and
  ternary splits: add `Shape` variants or record each leaf CU with its own
  size, which already shows the split), affine and MMVD as merge variants in
  `mode`, ALF per CTB as Filter records, and ISP/MIP as `IntraClass::Other`.

`web/analysis.js` `ANALYSIS_CODECS` and nc-web `set_analysis` list the
supported codecs: add the codec to both when its decoder fills the records.
The intra-direction drawing (`intraDirection`) needs that codec's mode-to-angle
table.

## Next

- QP for AV1 is a qindex (0-255). The QP heat map's fixed 15-51 scale needs a
  per-codec scale before AV1 joins.
- The overlay's QP view shows our quantizer cadence (`qp_cadence.rs`) as a
  4-frame pulse; the BWC SOC streams show their dense adaptive QP.
