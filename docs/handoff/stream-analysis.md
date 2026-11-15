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
  zoom and pan, layouts, fullscreen, the hover record and the difference
  line (`differenceSummary`: skip, intra, ≥32 blocks and mean QP of the two
  views by area; QP flagged when one view is on a qindex scale and the other
  on a QP scale). The decode worker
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
  target dir, for `nanocodec stat`), and both browser modules
  (tools/web/build.sh builds nc-web with `analysis` since 2026-11-15; off at
  run time it costs one branch per block, and the separate `pkg/analysis/`
  module it replaced cost a third build per publish). Switching
  analysis keeps the comparison running (or paused) on its instant: only the
  decode workers are replaced, and each new one decodes the view's stream
  again from its last key frame to the picture on screen (`web/pipeline.js`
  `switchDecoders`; live views keep the packets since their last key, pre-encoded
  views have the whole stream).
- Checks: land.sh builds only the default configuration. `check.sh`'s full
  run adds feature-on clippy (nc-cli, nc-web) and tests (nc-common, nc-hevc,
  nc-h264, nc-cli).

## PSNR map

`BrowserDecoder::error_map` (analysis builds; `crates/nc-web/src/error_map.rs`)
sums squared errors per 8x8 luma block (and the co-located 4x4 chroma blocks)
with nc-dsp's `sse` kernel, against the source the frame's `psnr` call
unpacked (a smaller spatial layer is compared upscaled, as `psnr` does). The
decode worker turns the sums into per-block and per-plane PSNR
(`web/error-map.js`, 8x8 and merged 16x16 grids) and sends them with the
frame; the page draws them on a fixed 20-50 dB scale. `web/tests/psnr-map.py`
compares every frame's plane PSNR, PSNR-YUV and sampled blocks, for a
pre-encoded and a live view, normal and slowed page, with ffmpeg decodes
scored against `make-reference-streams.py`'s source frames (2026-11-14: all
818 frames within 0.01 dB).

## MS-SSIM

`nc_dsp::ms_ssim` follows `eval/nceval/msssim.py` step by step (unit test
against it to 1e-5). Measured 2026-11-14 on a loaded machine: 90 ms native,
109 ms WASM SIMD128 per 720p frame (scalar Rust; `msssim.py` on OpenCV SIMD
~35 ms), so the page runs it only with analysis on, in a metrics worker per
view that scores the newest shown frame at most once a second (`web/metrics-worker.js`,
`decode-worker.js` `queueScore`; nc-web `scored_luma`, `ms_ssim_luma`). The
debug report carries each scored frame's `msSsim`, and the replay checks it.

## Filling the records for the other decoders

Each decoder needs: a `stats: Option<StreamStats>` field; `collect_stats`,
`stats` and `take_stats` as in HEVC; `begin_frame` + facts at picture
start (set `facts::MV_UNITS_PER_SAMPLE`); `finish()` when the picture is
done; and records pushed at these points:

- **AV1** (done: `nc-av1/src/decoder/tile/analysis.rs`): per block one
  Coding record (`qp` = qindex, `bits` from the symbol reader), one
  Prediction record (intra y mode with class, or the inter mode: NEWMV
  family `Inter`, other modes `Merge`, skip mode or a skipped non-NEWMV
  block `Skip`; vectors 1/8 sample, `mv_units_per_sample` 8) and one
  Transform record per luma transform block (coded = `eob > 0`,
  `nonzero` = eob). Hooks: `partition` (shape), `leaf` (start),
  `intra_block` / `inter_block` (end), `transform_block`, `tiles` (frame
  facts and finish). Not recorded yet: CDEF / loop restoration, palette and
  intra block copy details, MVDs.
- **AV2** (done: `nc-av2/src/tile_analysis.rs`): per block a coding
  record (luma AC qindex, bits from the entropy reader), a prediction record
  (intra modes in AV1's numbering; NEWMV `Inter`, NEARMV / GLOBALMV `Merge`,
  skip mode and residual-free blocks `Skip`; 1/8-sample vectors) and its
  luma transforms at the block's layout. Hooks: `TileDecoder::block` (start),
  `intra_block`, `finish_inter`, and a `Recorder` field built in `decode`;
  `Decoder::decode_shown` completes each frame.
- **VP9** (done: `nc-vp9/src/decoder/analysis.rs`): per block a coding
  record (segment qindex, bits from the bool decoder), prediction records
  (one, or one per 4x4 of a sub-8x8 block: intra mode with class, TM as
  Other; NEARESTMV / NEARMV / ZEROMV `Merge`, NEWMV `Inter`, a residual-free
  non-NEWMV block `Skip`; 1/8-sample vectors) and transform records tiling
  the block at its `tx_size` with the block's coded flag. Hooks:
  `decode_partition` (shape), `decode_block` (start, end); the decoder moves
  its `StreamStats` into the frame scratch for each frame.
- **VVC** (done): our own streams' canonical path records each coding unit
  from its parsed syntax (`nc-vvc/src/analysis.rs`, one hook in
  `SliceDecoder::coding_unit`; `decode_slice` takes the records in analysis
  builds); general streams record their parsed units after motion
  derivation (`decoder_blocks/analysis.rs`, one hook in `decode_general`).
  `qp` is `QpY` (own path) or the slice QP (general path); vectors are
  1/16 sample; merge-type CUs are `Merge` / `Skip`, AMVP CUs `Inter`.
  Not recorded: ALF / SAO per CTB, MTT split types beyond the leaf sizes.

`web/analysis.js` `ANALYSIS_CODECS` and nc-web `set_analysis` list the
supported codecs: add the codec to both when its decoder fills the records.
The intra-direction drawing (`intraDirection`) needs that codec's mode-to-angle
table.

## Next

- QP for AV1 is a qindex (0-255). The QP heat map's fixed 15-51 scale needs a
  per-codec scale before AV1 joins.
- The overlay's QP view shows our quantizer cadence (`qp_cadence.rs`) as a
  4-frame pulse; the BWC SOC streams show their dense adaptive QP.
