# Zero-copy input

Owner design (2026-12-02): the caller passes its own frame (plane pointers and
strides, any stride, no padding assumed); the encoder reads it in place for the
duration of the encode call and keeps nothing of it afterwards. No read into an
encoder buffer and no hidden copy anywhere.

- NV12 (and any non-planar layout) is converted **one superblock row at a time**
  into a small buffer, each time a stage needs those rows (pre-analysis converts
  its rows, coding converts them again); never a whole frame.
- A coded size larger than the input (720 -> 768 rows, 1080 -> 1088) edge
  replicates only the partial last superblock row or column, into a small strip.
- The analysis keeps no copy of an earlier input: every frame is matched
  against the encoder's reconstruction and the 2x2-mean half and quarter levels
  of its reference's source, which each frame's pre-analysis fills from its own
  input (one path since 2026-12-03; the source ring and its one-copy rule are
  gone).
- The CLI memory-maps a regular input file and passes pointers into the mapping
  (`nc-cli/src/input/mapped.rs`, the one documented `unsafe` call outside nc-dsp
  and nc-capi); a pipe is read once into the CLI's own packed frame buffer
  (`nc-cli/src/input/streamed.rs`) and handed over the same way.

## Steps

| Step | What | State |
| --- | --- | --- |
| 1 | CLI: mmap regular files, `RawFrame` per frame to `encode_raw`; NV12 from a pipe by superblock row | landed `09228fe07` |
| 2a | `nc_common::Source` / `SourceInput`: frame read in place, edge strips, NV12 chroma by window | landed `fca8a7e3e` |
| 2b1 | `CodecBackend` and the engine take `&Source<'_>`; codecs bridge to the owned picture | landed `66764f751` |
| 2c | each codec reads `Source`s and drops its bridge (one agent per codec, parallel) | landed: HEVC `840b48032`, H.264 `d0e3afe5a`, VP9 `d780ace97`, VVC `b59f97c07`, AV2 `557c874df`, AV1 `09f002058` |
| 2b2.1 | `SourceFetch` | landed `7dfbcbd96` |
| 2b2.2 | frame passes fetch the source band by band; shared helpers on `&Source` | landed `933e775e6` |
| 2b2.3 | engine codes each superblock from a fetch of the caller's frame (`encode_raw`); padded-source copy and bridge deleted | landed |
| 2b2.4 | analyzer reads the caller's frame (since 2026-12-03 no input is kept: one path, against the reconstruction and source-built levels) | landed `f800f7825`, `eb193ee0e`, `4a8ed26ef` |
| 3.1 | the analyzer keeps no input picture: its two bordered input pictures and one level pair are gone, every pass reads a `SourceFetch`; `encode(&Picture)` reads the picture in place; the top spatial layer reads the stream-size frame in place (2026-12-03) | landed |

| 3.2 | a frame coded smaller than the stream (source scaler) and spatial SVC's lower layers are resampled from the caller's frame where it lies; the stream-size `SourceScaler.input` and `SpatialSession.full_source` are gone; the top spatial layer analyses and codes the caller's frame in place | branch `work/no-input-copy-234` |
| 3.3 | start-up look-ahead on levels: `Encoder::look_ahead` keeps only the second frame's half and quarter luma levels; `SourceChain` is out of every encoder build (nc-analysis feature `source-chain`, tools and tests only); `write_raw` deleted | branch `work/no-input-copy-234` |
| 3.4 | `Encoder::source_mut` / `encode_written` / `encode_written_at` deleted; the CLI's pipe reader owns one reused packed frame buffer and calls `encode_raw` | branch `work/no-input-copy-234` |

Every step leaves streams identical (`tools/dev/preset_identity.py`); 3.3 may change a
first key (see its section), and changed none of the 387.

## Step 3.2 (resampling in place)

- `PictureResampler::scale` (`nc-encoder/src/source_scale.rs`) reads a `SourceFetch`
  of the caller's frame at its own size, a 64-row band at a time: planar planes are
  views of the caller's samples, NV12 chroma is the fetch's existing 32-row band
  split (`SourceBuffers`, 2 x 640 x 32 bytes at 720p). Each band goes through the
  plane's method: the 2x2 mean (`Dsp::downscale_2x`) writes its output rows at
  once; Lanczos-3 runs its horizontal pass on the band
  (`Dsp::resample_rows_with` / `PlaneResampler::scalar_rows`) and its vertical pass
  once every band is in (`resample_finish_with`). The Lanczos kernels are the same
  code as before, entered in two calls instead of one.
- What is written is the layer's own picture at its coded size (`LayerState::input`:
  a scaled single layer, or a lower spatial layer), a new downscaled picture, not a
  copy of the input.
- Kept as before, not an input copy but worth knowing: the Lanczos resampler's
  intermediate rows between its two passes (`PlaneResampler::scratch_rows`, output
  width x input height per plane: 854 x 720 luma for 1280x720 -> 854x480, 640 x 720
  for a 2:1 Lanczos base layer), present only where both dimensions change by a
  ratio other than an exact halving coded by the 2x2 mean. A single-layer scaler
  built its tables and this scratch anew every frame; it now keeps them, as spatial
  SVC always did.
- `Encoder::source_mut` / `encode_written` kept one lazily made stream-size picture
  of their own until step 3.4 removed the interface.
- Proof: `crates/nc-cli/tests/raw_input.rs` `resampled_nv12_codes_as_the_picture`
  (NV12 with padded strides through the half-size and three-quarter-size scaler and
  through two spatial layers at 1/2 and 2/3 gives the stream of the same picture
  handed over whole); `source_scale.rs` tests (band-fed resampling equals the
  whole-plane scalar reference; NV12 equals I420 per method).

## The types (nc-common `source.rs`, `source/fetch.rs`)

Owner design (2026-12-03): everything inside the input is a borrowed view of the
caller's frame; **only the padding of the input to the block size is copied**, in
common code, an edge block built the first time a fetch of the frame needs it and
kept for the rest of that frame. No reader copies, and no area is copied whole.

- `Source<'a>`: the three planes at the **coded** size, in frame coordinates.
  `Source::from(&picture)` is free (the whole picture in place).
- `SourcePlane<'a>`: the caller's plane (or the NV12 chroma rows held) and a
  reference to the plane's edge blocks. `block(x, y, w, h)` / `region(...)` return
  the block when it is one piece of memory: inside the input (the inline fast path:
  one bounds decision, the same checks as a `PlaneView` window), else, out of line,
  inside the built edge blocks. `parts(x, y)` returns a wider area in at most three
  parts (in place, the right edge, the bottom edge), cut at the edge blocks' first
  column and row, so sums and per-cell kernels run part by part with identical
  results. `real_size()` is the input's size, for a reader that clamps there.
- `SourceBuffers::frame(frame, SourcePadding, deinterleave) -> FrameSource` starts a
  frame: the last frame's edge blocks and NV12 band are forgotten. It is the only way
  to a `SourceFetch` of a caller's frame (`FrameSource::fetch(coded)`, one per pass:
  hold's test, the analysis, the coding), so no fetch can read another frame's
  blocks and a missing frame start does not compile. `Encoder::encode_frame` starts
  the frame once for all its passes.
- Edge blocks (`PlaneEdges`): per plane read in place, the partial last block column
  down the padded height and the partial last block row across the padded width
  (the corner block is in both), each with a lead-in of 2 luma / 1 chroma samples
  before it (the row above and column left that a DC estimate, SAO's edge classes
  or the grain blur read with a block). Luma blocks are 64 (the analysis' superblock
  and a frame pass's band; 128 for VVC's CTU) and reach the frame's size in whole
  blocks; chroma blocks are the codec's superblock in chroma (8 for H.264, 32 for the
  64-superblock codecs) and reach the coded chroma size only. They are built in
  pieces of at least 64 luma / 32 chroma samples along the edge, each once per frame
  (`EdgeStrip::build`, the one place the source is copied), and a piece no fetch of
  this frame has built is never handed out. Once a fetch lies wholly in the partial
  block row, its planes are that row's edge itself, so the row's blocks cost what
  blocks of the caller's plane cost.
- `SourceBuffers::copies()` counts the samples copied into edge blocks (`padded`) and
  the NV12 chroma samples split (`split`, a layout conversion, counted apart).
  A size that is a multiple of the block size both ways copies nothing.
- Readers that asked for an area across the edge, and what they do now:
  whole-width luma sums (`block_error.rs` `luma_mse`, `row_filter.rs` `LumaError`,
  `reuse.rs` cell rows), pre-analysis' block rows and row marks, AV1 CDEF
  (`sampled_sse`, `picture_variance`) and AV2 CDEF luma runs read **in parts**; AV1
  CDEF luma gains read a unit's row, not the plane's; the directional intra estimate
  (`intra_estimate.rs`) **clamps** its reach right at the input width when its block
  lies inside the input (the edges' clamp reads the same samples); VVC's key planner
  (`intra.rs` `EdgeReferences::of_source`) reads its chain a run at a time
  (`ChainSamples`); the AV1 key-planner DC window, SAO's edge statistics window and
  film grain's blur window are served by the lead-in.
- NV12 chroma has no plane to read in place: it is split a 32-row band at a time
  across the coded width into two small buffers, reused by the fetches inside the
  band (unchanged; once-per-band across passes is the next step).

Bytes copied per frame, measured with `SourceBuffers::copies()` (I420 file input, 30
frames, the benchmark's CBR command; NV12 copies the luma part only). "Before" is
main 50091b696 (a per-fetch copy of every area that left the input), averaged over
the 30 frames; "after" is every frame with a motion search (a key frame copies the
codec's own part only: 0 at 1280x720). Each edge block is copied at most once per
frame, its lead-in included; a size that is a multiple of 64 both ways copies 0.

| Size | Codec | Before | After | What is copied after |
| --- | --- | --- | --- | --- |
| 1280x720 | H.264 veryfast, HEVC faster | 79,189 | 84,480 | the motion search's superblock row 704..768 with its lead-in: 1280 x 66 luma (no codec pads 720p) |
| 960x540 | H.264 veryfast (codes 544) | 114,802 | 72,000 | luma row 510..576 (960 x 66) + chroma rows 263..272 (2 x 480 x 9) |
| 960x540 | HEVC faster (codes 544) | 206,315 | 79,680 | luma row + chroma rows 255..272 (2 x 480 x 17) |
| 404x720 | H.264 veryfast (codes 416) | 947,691 | 86,736 | luma column 382..448 (66 x 768) + row 702..768 (448 x 66) + chroma column (2 x 9 x 360) |
| 404x720 | HEVC faster (codes 408) | 1,438,967 | 89,616 | the same luma + chroma column 191..204 (2 x 13 x 360) |

1920x1080 by the same geometry (not measured): the motion search's row 1022..1088,
1920 x 66 = 126,720 luma; H.264 (codes 1088) adds chroma rows 535..544, 2 x 960 x 9 =
17,280.

Follow-ups:

- The motion search takes each 64x64 superblock as one view, so a frame whose height
  is not a multiple of 64 pads its last superblock row (1280x720: 84,480 bytes a
  frame, 48 of the 64 rows pure repetition; main's per-fetch copy of that row was
  81,920, without the lead-in). A search that reads only the visible
  part of that row would make 720p copy nothing (owner, 2026-12-03: not built here).
- Spatial layers still start a frame per pass (`with_analysis_fetch`, then the
  coding's own start in `code_spatial_layer`), so a layer picture's edge blocks are
  built once per pass, not once per picture: the `FrameSource` has to be carried from
  a layer's analysis to its coding (`spatial_encode.rs`, `base_layer.rs`,
  `upper_layers.rs`).

## Per-codec recipe (step 2c)

Work in your own worktree from main; one codec per agent; land on identity.

1. **Remove the bridge.** In `crates/nc-<codec>/src/backend/codec_backend.rs`,
   each `CodecBackend` method that takes `source: &nc_common::Source<'_>` starts
   with `let source = nc_encoder::source_picture(source);`. Delete it and pass the
   `&Source<'_>` down. Also remove the `nc_common::Source::from(..)` wrappers the
   bridge added where the codec calls its own trait methods or tests do
   (`grep -rn "source_picture\|Source::from" crates/nc-<codec>`), and VP9's two
   `#[expect(clippy::too_many_lines)]` that name the bridge.
2. **Retype the codec's internal functions** that take the coded source:
   `source: &Picture` (or `src`, or a `(source, recon)` tuple) becomes
   `&Source<'_>`. Pictures that are not the source (references,
   reconstructions) stay `&Picture`. Helpers shared by source and reference
   reads get a source variant rather than a generic.
3. **Read by block.** Replace `source.plane(p).view().sub_view(x, y, w, h)` and
   `source.plane(p).region(x as isize, ...)` with `source.plane(p).block(x, y, w,
   h)`; whole-row passes use `row_segments`. Keep `view()` only where the whole
   coded plane is genuinely needed, and list each such site in your report.
4. **Stay inside the coded area plus the partial last superblock.** A read at a
   negative coordinate, or past the 64-aligned strip, has no samples in place.
   **Report** each such read (file, line, why) instead of working around it.
5. **Chroma is row-local.** In 2b2, NV12 chroma is available one superblock row
   at a time: per-block methods (`encode_block`, `*_cost`, `try_static_skip`,
   ...) get the window of the superblock row being coded; `filter_superblock_row`
   gets its row's window. A chroma read of another superblock row from those
   methods, or a frame-wide chroma pass (`filter_frame`, CDEF/SAO/ALF searches
   over the whole frame), must be reported: list it so the engine can hand that
   pass windows.
6. **Shared helpers stay on `&Picture`** until every codec that calls them is
   converted: `nc_encoder::block_sse`, the SAO statistics (`nc_encoder::sao`),
   `plane_error_ratio`, `zero_vector_residual_is_zero`. Call them with
   `nc_encoder::source_picture(source)` for now and list the call sites; the last
   codec agent (or 2b2) moves them.
7. **Check:** `cargo clippy --all-targets -- -D warnings` and the codec's tests on
   the build box (`nc-remote run`), then
   `tools/dev/preset_identity.py OLD NEW --codecs <codec>` (OLD from
   `tools/dev/binary_for.sh <main>`): every stream identical. Land with
   `tools/dev/land.sh`. Speed: the change is exact (same samples read through a
   view), so identity is the check; a hot path that now builds a `Source` per call
   (`Source::from`) is a regression to remove, not to measure.

## Codec reports (2c) and what 2b2 must serve

| Codec | Landed | Source reads 2b2 must serve |
| --- | --- | --- |
| HEVC | `840b48032` (54/54 identical) | SAO statistics of row r-1 are gathered in `filter_superblock_row(r)` and read luma and chroma of row r-1, and of row r on the last row. No whole-frame chroma pass. |
| AV2 | `557c874df` (45/45) | (1) Key-frame planner `intra_leaf_cost` (`block_coder/intra_search.rs`, with `key_plan_chroma` also chroma): its source DC reads the row above each transform block, so a block on a superblock's top row reads the last row of the superblock row above (luma, and chroma when planning chroma). (2) `filter_frame` is a whole-frame pass over all three planes: the CDEF strength search (`cdef.rs` `unit_errors`: 8x8 luma / 4x4 chroma units on sampled unit rows; luma runs scored up to 256 samples wide in one `block`, which would straddle a right edge strip) and the CCSO search (`ccso_search.rs` `class_sums`: one block per CCSO unit, 256 luma / 128 chroma square, larger than the 64/32 strip alignment, so it needs row reads or smaller blocks once strips exist). Bridged to shared helpers: `block_sse` (`node_trial.rs` `node_trial_terms`), `plane_error_ratio` (`filter_frame`). |
| AV1 | `09f002058` (90/90) | Per-block reads are `block` views of the block being coded. Outside the block: the key-frame planner's DC (`residual.rs` `intra_plane_cost`, from `intra_leaf_cost`) reads the source row above and column left of each node, luma and chroma, so a node at the top of superblock row r reads chroma of row r-1, and its one window (`dc_value_of_window`, x-1, y-1, n+1) straddles the right/bottom edge strip at the partial last superblock. Whole-plane `view()` reads (frame passes, at the last row or row 0): `cdef.rs` `choose_luma` (Y), `choose_chroma` (U, V), `search_sets` (Y, U, V: key CDEF sets), `picture_variance` (Y, `band_cdef` at row 0), `BandCdef::filter_band` (Y, the band's rows only, through a whole view), `restoration.rs` `search` (`visible_source`, Y, U, V); `band_cdef` runs `choose_chroma` over the whole frame's U/V from `filter_superblock_row(0)` when the UV search is on. Bridged to `&Picture`: `zero_vector_residual_is_zero` (`try_static_skip`), `block_sse_rect` (`node_trial_split_price`), `plane_error_ratio` and `nc_analysis` grain `NoiseStats::measure` (whole Y, U, V; `finish_filters`). |
| H.264 | `d0e3afe5a` (54/54) | None outside the current superblock row; bridges only `block_sse` (`residual_rd.rs`, `backend/residual.rs`). |
| VVC | `b59f97c07` (54/54) | No reads outside the coded area. The key-planner neighbourhood (`intra.rs` `ChainArea::of_source`): one luma block from (x-1, y-1) to twice the transform unit right and below, clipped to the coded picture. ALF CTB reads at CTU 128. SAO of row r-1 in `filter_superblock_row(r)`, as HEVC. ALF on the last row reads luma across every CTB (no chroma). Bridged: `block_sse_rect`, SAO `decide_row`. |
| VP9 | `d780ace97` (90/90) | `recon::source_dc` (key-frame partition planning, `intra_leaf_cost`) reads the source line above the block: the first line of a superblock row reads chroma of the row above. The frame-end `plane_error_ratio` (a whole-frame pass) is now summed row by row as the loop filter settles rows (`nc_encoder::PlaneErrorSums`, `Vp9Backend::measure_settled_error`): row r-1 in `filter_superblock_row(r)`, the last row with it. |

With the per-area fetch (above) these are served by the fetch margins: per-block
methods read inside their superblock plus 1 line above and 1 column left (and VVC's
planner neighbourhood); a row filter fetches its row and the one above; a frame-wide
pass (AV1 CDEF/LR/grain, AV2 CDEF/CCSO, VVC ALF luma, `plane_error_ratio` sums)
fetches a superblock at a time. `PlaneErrorSums` adds any band in any order.

## Step 3.3 (start-up look-ahead on levels)

- Before: `look_ahead(next)` copied the whole second frame into a `Picture` (plus a
  resampled one under a scaler), the first frame was copied too when it came as a
  `RawFrame`, and a throwaway `Analyzer` behind `SourceChain` kept a bordered
  full-resolution copy of the first frame as its "reconstruction".
- Now: `look_ahead(next)` builds the second frame's levels from its luma in place
  (`Pyramid::build_view`, the pyramid's own 2x2 mean) and keeps only them
  (`StartupLookahead::On(Pyramid)`: half 640x360 and quarter 320x180 with their search
  borders at 720p). A stream coded smaller, or spatial SVC's base layer, first
  resamples the frame into the layer's own picture (which the first frame then
  overwrites) and takes the levels of that. Luma only: neither measurement reads
  chroma.
- At the first frame, `Analyzer::startup_profile` (`nc-analysis/src/analyzer/
  startup_profile.rs`) measures between the first frame's own levels (the ones its
  pre-analysis just filled: no second pass) and the kept ones: the static share by the
  scene pass (`scene_change.rs`) on the two half levels, the camera's motion by
  `global::fit` over the quarter-level search's vectors (`motion/level_search.rs`:
  `hme`, `hme_level1` and `hme_centre` moved out of `SbSearchContext` unchanged, so
  they also run without a full-resolution picture), zero for a superblock whose blocks
  are all static. No new kernel, no new parameter.
- What differs from the old measurement: the first frame is the one searched (its
  block statistics judge texture; the vectors point the other way, only their size
  is read), and the full search's per-pixel zero-vector gates are not run (a speed
  heuristic of the full-pel stage, partly fed by full-pel neighbours): every
  superblock that is not all static is searched.
- Measured, old against new, the first two frames of all 54 clips in
  `~/nanocodec-data/clips/main` (H.264 and AV1 medium give the same numbers): the
  static share is identical on every clip; the peak displacement differs by 0.73
  luma samples on average (largest: `static_chirla_s024c2` 4.2 -> 13.2, a noisy clip
  with a static share of 0.10); no clip crosses the one-sample threshold the
  first-key cap and the fixed-QP offset step at (27 of 54 moving, before and
  after). `preset_identity` 387/387 identical with the look-ahead on.
- Cost of the look-ahead (callgrind, two frames of crowd_mot17_09 720p, look-ahead on
  minus `rate.startup_lookahead=0`): H.264 veryfast 9.27 M -> 2.85 M instructions,
  AV1 medium 14.35 M -> 3.44 M.
- The benchmark's CBR conditions pass `rate.first_key_lookahead_off=1`: no benchmark
  or dev-screen encode runs the look-ahead at all.

## Step 3.4 (no encoder-owned input buffer)

- `Encoder::source_mut`, `encode_written` and `encode_written_at` are gone, with
  the stream-size picture behind them. The encoder's entry points are
  `encode_raw` / `encode_raw_at` (a borrowed `RawFrame`) and `encode` / `encode_at`
  (a `&Picture`, the same path through `RawFrame::from_picture`).
  `LayerState::input` exists only for a scaled layer and the lower spatial layers.
- The CLI's pipe reader (`nc-cli/src/input/streamed.rs`) owns one reused frame
  buffer, tightly packed in the input's layout (I420, YV12 or NV12 as it arrives:
  nothing is converted at read time), reads each frame into it and calls
  `encode_raw` exactly as the mapped path does (`input.rs` `packed_frame`).
- Read-ahead for the look-ahead: the first frame is read into the frame buffer
  and the second into a buffer of its own, which becomes the frame buffer when
  its turn comes (the first's is freed): two frames are held only while the first
  is encoded, one from then on. The replay cursor and its two-frame `Vec`, kept
  for the whole encode, are gone.
- Proof: a pipe against the mapped file gives the same stream for all six codecs,
  the three layouts, CBR (look-ahead on) and fixed QP
  (`crates/nc-cli/tests/stdio_cli.rs` `a_piped_input_codes_the_mapped_files_stream`,
  192x128); by hand at 1280x720, 6 frames of `pan_jaad_0101`, `head -c ... |
  nanocodec encode --input -` against `--input file`, CBR 800 and QP 32: the same
  SHA-256 for H.264, HEVC, VVC, AV1, VP9 and AV2 (12 of 12), and the same as the
  build before this step read from the pipe.

## Final inventory (2026-12-03) and what is left

Owner order: no full-resolution copy of the input anywhere on the encode path; at most
its 2x2-mean levels are kept; the caller's frame is read in place for the duration of the
call. State of main at `10804edb0`. Bytes are at 1280x720 4:2:0, as allocated.

### Removed

| Commit | What went | Bytes |
| --- | --- | --- |
| `7d145e80b` | the analyzer's two bordered input pictures and one of its two input level pairs; the copy `encode(&Picture)` made each frame; the top spatial layer's two copies of the stream-size frame | 3,748,218 per analyzer (one per spatial layer) |
| `d1a59e58e` | `SourceScaler.input`; `SpatialSession.full_source` | 1,382,400 each |
| `ae4d43b7b` | the look-ahead's second-frame picture, the first-frame copy, the throwaway analyzer and `SourceChain`'s bordered picture (now a tool/test feature, in no encoder build); `write_raw` | 1,382,400 held, 1,382,400 transient, about 1.79 MB |
| `5585ef831` (+ `50091b696`, its lock entry) | `Encoder::source_mut` / `encode_written*` and their picture; the pipe reader's two-frame replay buffer | 1,382,400; 2,764,800 |
| `267c5324c` | AV1's adaptive-resolution probe `shown` plane: the half-size picture as displayed is scaled and measured 16 rows at a time (`DisplayScaler::scale_rows`, `PROBE_BAND_ROWS`); `RetainedSamples::derived_stream_size` is gone | 967,743 (a 1280 x 16 band in its place) |
| `94e3beb46` | NV12 chroma split again by later fetches: aligned bands with a carried lead-in, luma-only readers fetch luma alone, the chroma offset reads U and V from one fetch (item 2 below) | conversions per chroma sample at 720p: H.264 1.29 -> 1.00, AV1 medium 5.15 -> 2.05 (3.10 x 460,800 samples a frame) |
| `a4e318f37` | a spatial layer picture's second frame start: analysis and coding share one `FrameSource` (`Encoder::with_layer_frame`) | frame starts per unit 6 -> 4 (AV1/VP9 L2T1 720p); edge blocks 2,449,920 -> 2,365,440 samples over 20 frames |
| `28eeeae26` | the fetch's whole-area copies: only the padding of the input to the block size is copied, each edge block built on first need and cached for the frame ("The types" above) | per frame 404x720 H.264 947,691 -> 86,736, HEVC 1,438,967 -> 89,616; 960x540 114,802 -> 72,000, 206,315 -> 79,680; 1280x720 79,189 -> 84,480 (the search's row 704..768 with its 2-row lead-in; 0 on a key frame) |

Every one left `preset_identity` at 387/387.

### Kept, and why (`Encoder::retained_samples`, `c22d94bcb`; measured before `28eeeae26`,
whose lead-in adds 2,560 to the fetch buffers at this size)

| Category | H.264 veryfast / HEVC faster, flat and L1T3 | AV1 medium flat | AV1 medium L1T3 | AV1 two spatial layers |
| --- | --- | --- | --- | --- |
| reference reconstructions (slots + the one being coded) | 5,861,943 | 5,861,943 | 7,815,924 | 20,630,480 |
| other reconstructions (visible crops, spatial layers' visible pictures) | 0 | 0 | 0 | 2,305,026 |
| downscaled input levels (half + quarter luma per slot + 1, the input's own pair) | 1,906,168 | 1,906,168 | 2,382,710 | 5,809,500 |
| resampled input (a lower layer's own smaller picture, Lanczos rows) | 0 | 0 | 0 | 1,062,631 |
| fetch buffers (edge blocks; NV12 band when the input is NV12) | 81,920 | 81,920 | 81,920 | 81,920 |
| resolution probe, halved source (since `267c5324c` also its 1280 x 16 display band) | 0 | 253,503 | 253,503 | 0 |
| derived stream-size plane (`HalfSizeProbe.shown`; removed by `267c5324c`, the category with it) | 0 | 967,743 | 967,743 | 0 |
| **full-resolution input** | **0** | **0** | **0** | **0** |

Measured on main `a4e318f37` (x86 gate build with a diagnostic print of the account
before each frame, not committed; 60 frames, file input, CBR 800 at 720p `crowd_mot17_09`,
1500 at 1080p `crowd_pp22_189_1080p`; the account before the 60th frame):

| Size, config | reference reconstructions | other reconstructions | input levels | fetch buffers | resolution probe | full-resolution input | total |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 1280x720 H.264 veryfast | 5,861,943 | 0 | 1,906,168 | 84,480 | 0 | **0** | 7,852,591 |
| 1280x720 HEVC faster | 5,861,943 | 0 | 2,918,772 | 84,480 | 0 | **0** | 8,865,195 |
| 1920x1080 H.264 veryfast (codes 1088) | 11,674,167 | 3,179,709 (visible crop) | 3,659,768 | 144,000 | 0 | **0** | 18,657,644 |
| 1920x1080 HEVC faster | 11,597,367 | 0 | 5,731,700 | 126,720 | 0 | **0** | 17,455,787 |

HEVC faster's levels are larger than the table above (2,918,772 against 1,906,168 at 720p):
not traced here (the account counts what the analyzer holds; `0195463b8`, the scene
agent's half-level unit change, landed between the two measurements). v0.12.0 has no
account (`c22d94bcb` came after it).

With the look-ahead held (before the first frame only) the levels are 2,382,710 (one more
pair, 476,542). AV1 coded at 960x540 from a 720p stream: resampled input 1,869,007; at
640x360 (2x2 mean): 368,829.

### Heap census (`tools/dev/heap_census.py`, valgrind dhat, 8 frames, `crowd_mot17_09`, run
before `28eeeae26`; full report: rerun the command in "Proof")

Peak live heap of the whole process: H.264 veryfast 10.3 MB, VP9 fast 16.1 MB, AV1 medium
18.2 MB, AV2 fast 19.4 MB, HEVC faster 20.4 MB, VVC fast 25.5 MB, AV1 two layers 40.9 MB.
Every site whose blocks have the size of a full-resolution plane, and what it holds (read
at the call site):

| Site | Blocks | Holds |
| --- | --- | --- |
| `nc-encoder/src/references.rs:44` | 3 luma (1,248,319, border 64), 6 chroma | reference reconstructions |
| `nc-analysis/src/pyramid.rs:70` | 4 x 352,831 | half levels (a size match with a bordered chroma plane; downscaled luma) |
| `nc-encoder/src/resolution_evidence.rs:51`, `:52` (AV1) | 253,503; 967,743 | the probe's halved source; `shown`: derived from the input, removed by `267c5324c` (now a 16-row band) |
| `nc-dsp/src/cdef/mod.rs:393` (AV1, AV2) | 921,600; 2 x 230,400 | unfiltered reconstruction for CDEF (`nc-av1/src/cdef.rs:181`, `:238`, `:651`) |
| `nc-av2/src/cdef.rs:1238` | 921,600 | CDEF trial output (reconstruction) |
| `nc-vvc/src/alf.rs:755`; `alf.rs:254` (953,856) | 921,600 | ALF-filtered luma; the padded luma ALF classifies: the reconstruction (`backend/alf_search.rs:178` passes `recon`) |
| `nc-av1/src/backend/codec_backend.rs:557` (two layers) | 3 x 253,503 (+ luma) | the lower layer's reconstruction held for the layer above (`recon.clone()`) |
| `nc-hevc` `grid.rs:144`, `nc-av2` `edges.rs`, `nc-av1` `modeinfo.rs:392` | 460,800 / 230,400 | per-block grids (a size match, not samples) |
| `nc-dsp/src/resample.rs:96` (two layers) | 2 x 460,800 | Lanczos intermediate rows (below) |

No site holds input samples at full resolution.

### Input methods

- C API / `encode_raw` / `encode(&Picture)`: the caller's planes, read in place.
- CLI, regular file: slices of the mapping.
- CLI, pipe: one reused packed frame buffer the reader owns, lent to `encode_raw` (a second
  one only while the look-ahead's second frame waits for its turn).
- NV12: luma in place; chroma split a 32-row band at a time into two buffers (2 x 640 x 32 =
  40,960).
- `--sse-log`'s reference frame (the harness's PSNR path, `nc-cli/src/sse_log.rs`) is a second
  read of the source in the CLI process, outside the encoder: out of scope (coordinator).

### Left for a successor (in this order)

1. **AV1's probe `shown` plane: done** (`267c5324c`, 2026-12-03): measured 16 rows at a
   time, the field `derived_stream_size` is gone; `retained_samples.rs` now holds the probe,
   like every buffer derived from the input, below a stream-size luma plane.
2. **NV12 chroma converted once per band: done where one band buffer allows it**
   (2026-12-03). Bands are aligned to 32 chroma rows and carry their 1-row lead-in from
   the band before (moved inside the buffer, not split again), so a pass down the frame
   splits each chroma sample once; luma-only readers fetch luma alone
   (`SourceFetch::fetch_plane` / `fetch_plane_rows`: AV1 CDEF luma gains and picture
   variance, AV1/AV2 CDEF and LR per-plane statistics, VVC ALF, the grain window, AV2 CCSO);
   the chroma offset (`PlaneErrorSums::add_rows`) reads U and V of a block row from one
   fetch. `crates/nc-cli/tests/raw_input.rs` `nv12_chroma_is_split_once_per_band` holds
   H.264 to <= 1.0 conversions per chroma sample at every rung and prints HEVC and AV1.
   Conversions per chroma sample per frame, by reader (NV12 1280x720, `crowd_mot17_09`,
   20 frames, CBR 800; `SourceBuffers` split counts tagged with the caller, a diagnostic
   build, not committed):

   | Codec | Before | After | Readers after (each converts its rows again) |
   | --- | --- | --- | --- |
   | H.264 veryfast | 1.29 (coding: band start unaligned) | **1.000** | coding only |
   | HEVC faster | 2.09 | 2.075 | coding 1.025, SAO statistics of row r-1 in `filter_superblock_row(r)` 1.050 (`nc-hevc` `loop_filter.rs:188`) |
   | VVC fast | 3.41 | 2.075 | coding 1.025, SAO of row r-1 1.050 (`in_loop.rs:138`); ALF luma 1.32 -> 0 |
   | AV1 medium | 5.15 | 2.047 | coding 1.000, chroma offset 0.547 (frame end), CDEF chroma statistics 0.400 (`cdef.rs` `PlaneErrors::add`), LR chroma statistics 0.100; chroma offset 2.07 -> 0.55, CDEF 1.90 -> 0.40 (its luma reads fetch luma alone) |
   | AV2 fast | 14.25 | 8.030 | coding 1.000, CDEF strength search 6.482 (`cdef.rs` `add_unit_errors`: each candidate strength's pass over the whole plane, U and V apart), chroma offset 0.547; CDEF luma runs 4.76 -> 0 |
   | VP9 fast | 2.03 | 1.561 | coding 1.014, chroma offset 0.547 |

   Every stream identical (`preset_identity` 387/387; the NV12 layout tests in
   `raw_input.rs`). What is left needs the owner (coordinator, 2026-12-03: one proposal with
   the pass-order question below, no buffers added and no passes reordered until then):
   (a) a second band buffer held for the SAO lag (HEVC, VVC: 2 x 640 x 34 = 43,520 bytes at
   720p) would make SAO's reads of row r-1 free; (b) the frame-end chroma readers (AV1 and
   AV2 CDEF searches, AV1 LR statistics, the chroma offset in AV1, AV2 and VP9) run as
   whole-frame passes after coding: once per band needs them run band by band behind
   coding (a pass reorder) or a frame of chroma.
   **CDEF searches scored band by band** (2026-12-03, branch `cdef-nv12`): the AV2 strength
   search and probe (`nc-av2` `cdef/search_errors.rs` `unit_errors`) and AV1's key-frame
   set search (`set_errors`) and `choose_chroma` score chroma one source band at a time,
   every plane and candidate of a band before the next, so each band's U and V are split
   once rather than once per candidate and plane; luma, read in place, keeps the
   whole-plane order. Streams identical (`preset_identity` 387/387). Test figure (320x192,
   3 frames, `nv12_chroma_is_split_once_per_band`, now bounded for AV1 and AV2): AV2
   fast..slower 9.68 -> 2.68, faster 7.09 -> 2.35; AV1 unchanged at 2.34 (its search runs on
   key frames only). At 720p (`frame_cost`, release builds, `pool_ducks_take_off_pristine`,
   20 frames, AV2 fast): NV12 `deinterleave_uv` per T0 frame 968,435 -> 266,633 Ir (-72 %;
   from 6.48 CDEF conversions of 8.03, about 2.2 left, scaled from those instructions);
   whole-encode instructions I420 -0.001 %, NV12 -0.33 % (T0 -0.16 %, T1 -1.13 %, T2
   -1.03 %); AV1 medium I420 -0.01 %, NV12 -0.04 % (key -0.16 %, T0 unchanged).
3. **Pass order and the cost of in-place input:** measured and closed for the PC, see
   "Pass order" below (pass reordering is not the lever there). Open: c8i and c8g.
4. **Spatial layers start a frame per pass: done** (`a4e318f37`, 2026-12-03): each layer
   picture is started once for its analysis and its coding (`Encoder::with_layer_frame`,
   padded for the layer's coded size as a single layer's frame is). Frame-hold's test and the
   downscale of the caller's frame for the lower layers still start their own (the top
   layer's picture is started twice per unit: downscale, then its analysis and coding).
5. **Peak RSS, measured** (2026-12-03; v0.12.0 `bc39d6fb2` against main `a4e318f37`, 60
   frames, CBR 800 at 720p `crowd_mot17_09`, 1500 at 1080p `crowd_pp22_189_1080p`, one run
   each, KiB as both tools report). PC: `/usr/bin/time -v`, x86 gate builds (`binary_for.sh`). Jetson: the child's
   `ru_maxrss` (no `/usr/bin/time` there), v0.12.0 the released aarch64 binary (PGO), main
   the aarch64 gate build. File input maps the clip, and RSS counts every mapped page read
   (60 frames: 81,000 KiB at 720p, 182,250 at 1080p); stdin input shows the encoder:

   | Machine, input | H.264 veryfast 720p | 1080p | HEVC faster 720p | 1080p |
   | --- | --- | --- | --- | --- |
   | PC, file | 106,732 -> 102,084 | 222,620 -> 211,524 | 113,768 -> 109,268 | 236,780 -> 229,088 |
   | PC, stdin | 28,996 -> 22,996 | 47,000 -> 33,732 | 34,964 -> 30,868 | 60,216 -> 49,056 |
   | Jetson, file | 102,876 -> 99,052 | 218,752 -> 209,356 | 109,848 -> 106,148 | 233,884 -> 226,756 |
   | Jetson, stdin | 24,816 -> 19,628 | 42,848 -> 30,384 | 31,596 -> 26,488 | 57,152 -> 46,124 |

   Memory traffic (`tools/dev/concurrency_counters.py`) was not measured here.
6. **Later, measured changes (not built):** the motion search reads only the visible part
   of a superblock overhanging the picture (then 1280x720 copies 0 bytes a frame; it changes
   what the search measures); the Lanczos resampler's intermediate rows
   (`PlaneResampler::scratch_rows`, out width x in height per plane, 460,800 luma for a 2:1
   Lanczos layer; a row-ring vertical filter would remove them); the corner edge block is
   held in both the column and the row edge (copied twice only when both edges are padded).
7. Recorded in the ideas ledger (2026-12-03): `no-input-copies-the-caller-s-frame-read-in-place-nothing-of-it-kept-at-full-resolution`,
   adopted, exact.

## Pass order (in-place input, 2026-12-03)

The question: the same binary reading its input in place (a mapped file, the product
path) costs more user cycles than when the same file is piped into a buffer, with
instructions equal and streams identical. Is that the order in which passes touch the
source, and does a block-chunk order fix it? Measured on the PC (5950X: 512 KiB L2 per
core), main `28eeeae26` and `94e3beb46`, CBR benchmark command, 150 frames of
`crowd_mot17_09` (960x540 scaled from the 720p file), `perf stat` on timing core 14 under
`tools/dev/host-timed.sh`, min of 5 to 10 runs per arm; file and stdin from tmpfs.

**The gap, file in place against stdin** (total CPU is user + sys: the stdin arm's sys
time holds the kernel's copy of every frame into the CLI's buffer):

| Case | User cycles | Total CPU |
| --- | --- | --- |
| H.264 veryfast 960x540 | +5.2..+6.9 % | +3.0..+4.0 % |
| HEVC faster 960x540 | +3.6..+5.1 % | +1.6..+4.8 % |
| H.264 veryfast 1280x720 | +3.6..+4.6 % | -1.4..-2.6 % |
| HEVC faster 1280x720 | +2.9..+5.7 % | -0.1..-2.0 % |

At 720p in place already costs less in total than streamed; at 540p it costs more.

**What the extra is.** The frame comes from DRAM once, in user code instead of in the
kernel's copy: the file arm adds about one frame of L1D fills from local DRAM per frame
(960x540: 11.1-11.7 k lines against the frame's 12,150; 720p: about 19.5 k against
21,600), about a third of them demand fills and two thirds hardware prefetches; the stdin
arm has 0.1-1 k at 540p. Per function (`perf record`, 960x540) the extra cycles sit in the
first reader of each byte: luma in pre-analysis' strip (`moments_row` +34..37 % of the
gap; its prefetched fills with `sad_quads_8x8_row`, `ScenePass::strip`, `RowMarks::push`),
chroma in coding (H.264 `chroma_skip` +24 %, `sad::<8>` +19 %; HEVC the static test's
`row_peaks_avx2` +20 %), whose demand fills (about 3.8 k a frame, close to the 4,050 chroma
lines) are spread over coding.

**What it is not.**
- Not re-touches: no line comes from DRAM twice (the fill count above).
- Not alignment: an LD_PRELOAD shim serving the frames from anonymous memory 0, 16 or 32
  bytes past a page gives the file arm's cycles within noise (H.264 540p +5.3..+5.9 %,
  HEVC +3.0..+3.7 % against stdin); at these sizes mapped frames and rows are 64-byte
  aligned anyway, and the streamed buffer is not.
- Not page faults (`MAP_POPULATE` no change) and not dTLB (huge pages no change), measured
  2026-12-02.

**The floor.** A diagnostic build (not landed) read every cache line of the frame once,
in address order, before any pass: 960x540, min of 10, against stdin, user cycles / total
CPU: H.264 +2.4 % / +0.9 %, HEVC +3.4 % / +2.4 % (today +5.2 % / +3.1 % and +5.1 % /
+4.4 %). Reading the frame from DRAM with plain user loads, sequentially and once, costs
more than the kernel's copy in the streamed arm, so at 540p no pass order brings in place
to or below streamed on this PC. What order can recover is at most the difference (H.264
2.8, HEVC 1.7 points of cycles), mostly chroma (chroma alone read first: H.264 +2.9 %
cycles); luma read first gained nothing (pre-analysis' 16-row strips are already at the
floor).

**Source-touch order of a frame today** (read from the code; distances estimated, not
measured per pass):

| Pass | Source read | Unit | When |
| --- | --- | --- | --- |
| hold's repeat test (`held_frames.rs`) | luma to the first changed block | 16-row strips | first touch when it runs |
| pre-analysis (`preanalysis.rs` `run_to`): moments (first reader), downscale, zero-vector SAD, row marks | luma; no chroma | 16-row strip, full width | first touch; its re-reads hit L1 |
| quarter level, HME | none (levels) | 64 rows | |
| full-pel search (`analyzer/pre_rows.rs`) | luma | 64-row band | one band behind pre-analysis (an L2 hit), unless hold finished the pre-analysis, the search reads frame-level values or the frame is seeded: then a whole frame later |
| scene matches; first-key features | whole luma | frame | after the analysis (when asked; first key) |
| coding (`picture_coding.rs`): planner, static test, ranking, residual | luma and chroma per superblock | raster | luma a whole frame of analysis later (out of the PC's L2, an L3 hit); chroma's first touch, in short row streams |
| row filter, luma error, HEVC/VVC SAO statistics | luma and chroma | rows, a lag behind coding | with coding |
| `filter_frame`, frame-end readers | codec bands, whole or partial | 64 rows, cells | after coding |

**P1, tried and dropped** (owner: "if it is simple and helps"): pre-analysis measured each
16x16 unit's chroma 4x4 zero-vector SADs beside the luma strip (chroma first read in band
order) and the static test's SAD form and H.264's residual skip read them instead of
measuring. Exact (`preset_identity` 387/387); runs only where a reader exists (H.264;
HEVC faster has none). Min of 10 on core 14, file arm, before (`94e3beb46`) -> after:

| Case | Total CPU, file vs stdin | File arm total CPU | User cycles, file vs stdin | Instructions | Demand / prefetch DRAM fills a frame (file) |
| --- | --- | --- | --- | --- | --- |
| H.264 veryfast 540p | +3.89 % -> +3.50 % | +0.10 % | +5.50 % -> +3.62 % | +1.26 % | 3,706 / 5,281 -> 2,638 / 6,367 |
| H.264 veryfast 720p | -2.59 % -> -1.40 % | +1.98 % | +3.61 % -> +3.84 % | +1.38 % | 8,161 / 11,188 -> 6,437 / 13,656 |

Chroma arrived prefetched as intended, but the pass (about 0.5 M instructions a 720p frame,
callgrind) costs what the readers save, and cycles did not follow. Ledger:
`chroma-zero-sads-in-the-pre-analysis-strip` (rejected).

**Conclusion.** Pass reordering is not the lever on the PC: the extra is the one DRAM
fetch of the frame moving from the kernel's copy into our first readers; it is a cost at
540p and a saving at 720p, and even a perfect sequential first touch leaves 540p above
streamed. Open: c8i and c8g (2 MiB L2) are not measured; tonight's history point will show
whether a gap to the day before 0.12.0 remains.

## Under load (concurrent encodes, 2026-12-03)

The question (owner): the in-place input and analysis on the reconstruction should use far
less memory bandwidth and cache; does main beat the older builds under real load (many
encodes at once), and by more than it does alone? Builds: **A = v0.11.0** (`c6e29916d`, the
last release before both pieces of work: `09228fe07` CLI input read in place and the analysis
on the reconstruction commits landed between v0.11.0 and v0.12.0), **B = v0.12.0**
(`bc39d6fb2`), **C = main** (`d7b60ff64`, same binary as `a4e318f37`); gate builds (x86:
`binary_for.sh`; aarch64: `aws_cpu_ab.py prebuild`). Streams differ between A, B and C, so
these are per-frame and throughput figures, not a pure-CPU verdict.

Method: `tools/dev/concurrency_counters.py`, the benchmark's CBR command, file input (B and C
map the clip, A reads it into its buffer), N encodes at once pinned one per
core, arms interleaved, 3 rounds (5 at N = 1 so every clip is coded). Clips: the first four
of `eval/configs/fast-loop-fixed.json` at native size (vc1k darklight 720x1280, ducks
1280x720, crowd_mot20_04 772x540, drone c004 1280x720) plus `hires:crowd_pp22_189_1080p`,
from frame 0, staged as raw files (`--clip-root`). Per-frame figures are the mean over the
five clips of each clip's median (1080p weighs most); aggregate fps is all frames over the
summed round walls (first start to last end: short clips finish early, so the tail of a round
runs below N); summed peak RSS is the median round's sum of `ru_maxrss` (mapped input pages
read count in it: B and C map the clip, A does not, so RSS is not the encoder's own memory;
item 5 above has the stdin figures). The tool gained `--stdin-arm` (same binary fed the file
on stdin), aggregate fps and summed RSS for this.

### Jetson Orin Nano (6x A78AE), 90 frames, cores 0..N-1, `jetson-timed.sh`

Events: user-space cycles, instructions, `L3D_CACHE_REFILL` (k per frame); scaling is
cycles per frame at N over at N = 1, per build.

| Codec | N | Mcycles/frame A / B / C | Minstr/frame A / B / C | k L3 refills/frame A / B / C | aggregate fps A / B / C | scaling A / B / C | summed RSS MiB A / B / C |
| --- | --- | --- | --- | --- | --- | --- | --- |
| H.264 veryfast | 1 | 18.08 / 19.24 / 19.30 | 42.39 / 44.37 / 44.36 | 265 / 240 / 208 | 90 / 86 / 86 | 1 / 1 / 1 | 51 / 141 / 136 |
| | 3 | 18.90 / 19.85 / 19.93 | | 287 / 254 / 229 | 195 / 196 / 194 | 1.045 / 1.031 / 1.033 | 155 / 354 / 340 |
| | 6 | 19.28 / 20.28 / 20.22 | | 286 / 256 / 232 | 285 / 281 / 271 | 1.066 / 1.054 / 1.048 | 317 / 941 / 906 |
| HEVC faster | 1 | 29.33 / 30.66 / 29.46 | 61.62 / 61.99 / 60.55 | 479 / 503 / 419 | 56 / 54 / 57 | 1 / 1 / 1 | 50 / 148 / 143 |
| | 3 | 30.52 / 31.84 / 30.90 | | 524 / 533 / 494 | 128 / 126 / 127 | 1.041 / 1.038 / 1.049 | 155 / 369 / 359 |
| | 6 | 31.12 / 32.35 / 31.24 | | 519 / 526 / 488 | 186 / 181 / 182 | 1.061 / 1.055 / 1.060 | 331 / 981 / 955 |
| AV1 medium | 1 | 68.89 / 66.41 / 73.92 | 149.74 / 142.78 / 161.65 | 605 / 620 / 596 | 25 / 26 / 23 | 1 / 1 / 1 | 50 / 144 / 143 |
| | 3 | 71.22 / 68.48 / 75.79 | | 709 / 729 / 682 | 57 / 59 / 54 | 1.034 / 1.031 / 1.025 | 157 / 363 / 360 |
| | 6 | 71.06 / 68.62 / 75.63 | | 709 / 725 / 695 | 80 / 87 / 73 | 1.031 / 1.033 / 1.023 | 318 / 960 / 956 |

Instructions per frame do not change with N (same streams per build). Noise: the H.264 N = 6
cell repeated gave cycles per frame A 19.36 (+0.4 %), B 20.25 (-0.1 %), C 20.20 (-0.1 %),
aggregate fps 283 / 280 / 270: cell-to-cell noise is a few tenths of a percent in cycles and
about 1 % in aggregate fps.

**Input path alone** (C file in place against C on stdin, streams IDENTICAL; user-space
counts, so the stdin arm's kernel copy is in neither its cycles nor its refills, only in its
CPU time and fps):

| Codec | N | Mcycles/frame file / stdin | k L3 refills/frame file / stdin | CPU ms/frame file / stdin | aggregate fps file / stdin |
| --- | --- | --- | --- | --- | --- |
| H.264 veryfast | 1 | 19.34 / 18.83 (-2.6 %) | 205 / 192 | 11.60 / 11.35 | 86 / 87 |
| | 6 | 20.26 / 20.23 (-0.1 %) | 229 / 227 | 12.17 / 12.22 | 271 / 267 |
| HEVC faster | 1 | 29.58 / 28.96 (-2.1 %) | 436 / 400 | 17.63 / 17.30 | 56 / 57 |
| | 6 | 31.25 / 31.27 (+0.1 %) | 485 / 489 | 18.67 / 18.72 | 181 / 182 |

**What the Jetson data shows.** Cycles per frame rise 2-7 % from 1 to 6 encodes for every
build. C's rise is smaller than A's for H.264 (4.8 against 6.6 %) and AV1 (2.3 against
3.1 %) and the same for HEVC (6.0 against 6.1 %); these differences are 1-2 points, a few
times the repeat noise, and they do not change the ranking: no build's per-frame cost moves
against another's by more than about 1.5 points between N = 1 and N = 6. C has fewer L3
refills per frame than A at every N (H.264 -19..-22 %, HEVC -6..-13 %, AV1 -1.5..-4 %), yet its
cycles per frame track its instructions: H.264 C is +5.5 % instructions, +6.7 % cycles at
N = 1, +4.9 % at N = 6 against A. Aggregate fps at N = 6 is C below A for H.264 (271 against
285) and AV1 (73 against 80), equal for HEVC. In the input-path pair the in-place file costs
2-2.6 % more user cycles than stdin alone and nothing at 6 encodes (within noise), with equal
throughput. The owner's expectation (C degrades less with N than A) holds only in the small
sense above on this machine: a 1-2 point smaller rise for H.264 and AV1, none for HEVC, never
enough to turn a per-frame or throughput loss into a win. Causes are not measured here.

### PC (5950X): no valid result yet

The PC cells (150 frames, cores 2 / 2-5 / 0,2-8 / 0,2-12, events cycles, instructions,
`l2_dc_miss`, `l2pf_l3miss`, `dram_fill`) ran 15:47-15:54 with no local screen, but at load
6-7 beside other agents' GPU scoring (`pool_ab.py`, a VMAF server) and remote-job syncs.
They are not reported: the same cell repeated moved by far more than the effects asked
about (H.264 veryfast N = 8, cycles per frame A 28.71 then 21.96, C 25.61 then 21.07; the
same main binary at N = 1 gave 22.9 and 35.2 M cycles per frame in two cells; one 1080p
encode ranged 41-66 M cycles per frame across builds). A rerun needs the PC quiet: no
`nceval.quick`, `devscreen.py`, `pool_ab.py` or busy VMAF server and load below about 2
before each cell. Instruction counts (exact) from those cells agree with the Jetson's per
clip and are used below.

### Why AV1 medium executes more instructions on main (asked by the coordinator)

Instructions per frame per clip, from the counters above (deterministic per binary and
clip; Jetson 90 frames / PC 150 frames from frame 0), v0.12.0 against main:

| Clip | AV1 medium B -> C | H.264 veryfast B -> C (Jetson) |
| --- | --- | --- |
| vc1k darklight 720x1280 | +12.0 % / +11.1 % | +3.7 % |
| ducks 1280x720 | +3.6 % / +2.2 % | 0.0 % |
| crowd_mot20_04 772x540 | +2.4 % / +3.6 % | +8.8 % |
| drone c004 1280x720 | +14.4 % / +8.5 % | -12.3 % |
| crowd_pp22_189 1080p | +22.6 % / +22.1 % | +2.2 % |

Quality: the local screen `nceval.quick --local --stage1-only --codec av1 --preset medium`,
main `d7b60ff64` against v0.12.0 `bc39d6fb2`, the day's 16-clip draw: dJ -2.23 %, dCPU
+11.66 %, score -0.58 [-1.98, +0.61] (stage 1 passes; local CPU check: time +5.86 %,
instructions +5.61 % on its 3-pair subset). Main codes better at the same rate and costs
more CPU; at k = 0.141 the stage-1 score is a gain whose upper bound is above 0.

Where (`tools/dev/frame_cost.py --labels`, build box, 30 frames, a DIAGNOSTIC on one clip):
on `hires:crowd_pp22_189_1080p` the inter-frame (T0) instructions per frame are v0.12.0
252.7 M, `81c79b7a3` (one analysis path) 318.4 M (+26.0 %), `7a7882b7d` 317.5 M,
`0195463b8` (level-unit Scene) 325.0 M (+2.3 %), `92e929b30` 325.0 M, main 325.0 M (streams
identical from `92e929b30` to main). The key frame is within 0.6 % throughout. The step is
`81c79b7a3`: its decision shares of the coded area move from the static search (38.4 % ->
6.3 %; static-offered 56.6 % -> 14.1 %) to the hierarchical search (61.5 % -> 88.2 %), and
the added instructions are spread over coding (forward transforms 64/32/16 +3.4 / +2.3 /
+1.1 M, trellis +2.5 M, quantize +2.5 M, `code_block` +2.4 M, `code_plane` +2.6 M,
variance kernels +2.7 M) plus new analysis work (`Measurer::new` +1.2 M, `ScenePass::strip`
+1.2 M, `compensable_share` +1.0 M); T0 bytes 7,873 -> 7,681, luma PSNR 35.55 -> 35.50 on
this clip. On `pool:pool_drone_rounda_roundabouthd_c004` (the pool's rotated start, 30
frames) the same step goes the other way (T0 181.5 -> 175.7 M, static search 24 -> 75 %),
so the per-clip direction depends on the content. H.264 veryfast: `frame_cost.py` refuses
v0.11.0 (its rate log predates the `temporal_layer` column), so the v0.11.0 -> v0.12.0
step was not attributed; v0.12.0 -> main on the drone clip is T0 -8.5 % instructions.

## Proof

What shows that no input is kept, and what each part does and does not show.

- **The frame is read during the call only.** `crates/nc-cli/tests/input_not_read_after_call.rs`
  (every codec and structure) and `crates/nc-capi/src/ffi/input_poison_tests.rs` (the C ABI,
  the one interface handed raw pointers): the same stream from one buffer overwritten with
  garbage after every `encode_raw` / `look_ahead` as from untouched buffers. A copy made
  during the call would pass these.
- **The encoder's own account.** `Encoder::retained_samples()` (`nc-encoder`
  `encoder/retained.rs`) adds up, from the buffers themselves, the allocated bytes of every
  picture, plane and level the engine and the analysis hold between frames, by category:
  reference reconstructions, other reconstructions (visible crops, a switched picture, spatial
  layers' visible pictures, proxy upscaler rows), downscaled input levels (analyzer, phase
  levels, the look-ahead's pair), resampled input (a scaled or lower spatial layer's own
  smaller picture and the resamplers' rows), the fetch's work buffers, the adaptive-resolution
  probe's halved source and its 16-row display band (AV1 only), and `full_resolution_input`,
  which must be 0. A buffer added to either crate belongs in one category.
  `crates/nc-cli/tests/retained_samples.rs` checks each category against its formula
  (`tests/retained/model.rs`, sizes from real planes of the same geometry) at 1280x720: flat,
  L1T3, AV1 with a source scaler and with two spatial layers, and the look-ahead held.
- **Outside the account:** the codec backends' own buffers (mode grids, syntax stores, filter
  scratch). They are covered by the heap census below, not by a test.
- **The heap census** (`tools/dev/heap_census.py`, valgrind dhat; docs/PROCEDURES.md "Measure
  speed"): every allocation site of the whole process whose blocks are 64 kB or more, with
  its call stack, block size, count and lifetime, and a `FULL-RES` mark on blocks the size
  of a plane of the clip's own size. It covers the backends and anything the account
  missed; a full-resolution copy of the input would be a marked site whose stack is not a
  reconstruction's. Run it after a change to what an encoder holds:

      python3 tools/dev/heap_census.py run --clip quick:crowd_mot17_09 --frames 8 --rung 800 \
          --config h264@veryfast --config hevc@faster --config av1@medium --config vp9@fast \
          --config av2@fast --config vvc@fast --config av1@medium,spatial.layers=2 \
          --config h264@veryfast:nv12 --remote --expect-minutes 14 --out remote-out/heap-census
      python3 tools/dev/heap_census.py report remote-out/heap-census [--config av1@medium]

## Step 2b2.3 (engine)

- `Encoder::encode_raw` codes from the caller's `RawFrame` in place (`CodedSource::Raw`,
  unless a source scaler resamples it): the coding pass fetches each superblock with
  the reach its readers need (`CodecBackend::source_reach`: 2 luma lines above/left,
  `ESTIMATE_MAX_SIDE` right for the engine's directional intra estimate; VVC also 64
  below and right for its key-planner neighbourhood). Inside the input that is the
  caller's planes; an edge superblock (coded size past the input) and NV12 chroma
  are copied into the encoder's small `SourceBuffers` (since 2026-12-03: only the
  edge blocks, once per frame; "The types" above).
- Fetch cost (timed 2026-12-02, PC and Jetson): chroma is fetched only with the
  2-line `before` reach (luma alone takes `right`/`below`); the directional intra
  estimate's 64-column reach right is added only where it runs
  (`decision.intra_directional`); NV12 chroma is split a 32-row band at a time across
  the coded width and reused by the fetches inside it (H.264 fetches every
  macroblock); a planar frame's fetch inside the input returns the resident planes
  at once. Before these, step 3 cost H.264 +1.6 % (I420), +9.7 % (NV12) and +2.9 %
  (padded) user instructions; after, +0.6 / +2.0 / +1.3 %. NV12 still splits its
  chroma twice (the analyzer's copy, then the coding bands) until 2b2.4.
- A padded coded size no longer copies the whole source (`Padding::source` is gone):
  the analysis buffer's extended borders are coded in place where they cover the
  coded size, else the visible picture is fetched with edge superblocks padded.
- Frame-level luma measurements read through `SourceFetch::fetch_luma` (luma is planar
  in every layout, so it converts no chroma): `luma_mse` band by band, the row
  filter's error, the reuse term's cell rows, the resolution evidence and HQ error
  (visible area), the first key's luma (`plan_rate`).
- Engine block reads go through `SourcePlane::block`/`region` (psy-RD, shape
  gradient, intra estimate window); `source_picture` and `Source::picture` are gone.
- Proof: `crates/nc-cli/tests/raw_input.rs` codes every rung of every codec from an
  NV12 frame with padded strides at 100x58 (every codec pads both edges) and gets the
  stream of the same picture handed over whole; a read outside a fetched area panics.
- **Still copied (2b2.4):** see "Step 2b2.4" below.

## Step 2b2.4 (analyzer)

- `encode_raw` no longer writes the frame into the analyzer's buffer (`write_raw`)
  unless a source scaler or spatial SVC is active; `Analyzer::begin_input` starts the
  input instead. Pre-analysis (`PrePass::run_to`), the source change and the motion
  search (`motion::search_fetch`, `RowMotion::search_by_rows`) read the current frame
  strip by strip / superblock row by row through `SourceFetch`; the pyramid's half
  level is filled from those strips.
- Since the one-path bundle (81c79b7a3, 2026-12-03) no source picture is a reference:
  every frame is matched against the encoder's reconstruction in its reference slot, and
  the scene's own change reads the half level of the reference's source, kept per slot
  (`SlotLevels`). Frame hold's exact repeat test compares each 8x8 block's sum and
  spread and the marks of the marked luma rows (a 64-bit hash of one 8-line block row
  in four, `nc_analysis::row_marks`) with the last coded frame's; no pixels of an input
  are kept for it. Blind spot (owner accepts as pathological): a block-preserving
  change confined to the rows between marked rows.
- Open (the auditor's Phase 2 list, `docs/handoff/static-detect.md`): the analyzer
  still owns two full-resolution input buffers (`INPUT_FRAMES`) and `SourceChain`
  keeps a bordered copy of each slot's picture.

### Measurements before the one-path bundle (2026-12-02)

> Historical (before the one-path bundle, 81c79b7a3, 2026-12-03): names removed options.

- 2b2.4 with the copy made while reading (`4a8ed26ef` vs `425afc54c`, streams
  identical): x86 callgrind, crowd_mot17_09 720p 30 frames 800 kbps, H.264 veryfast
  -0.04 % Ir, AV1 medium -0.07 %. Jetson `concurrency_counters.py` (4 encodes at once on
  cores 0-3, 60 frames, 3 rounds; 720p crowd/pan/lowlight at rung 800, 1080p
  crowd_pp22_189/static_above_meeting at rung 500), cycles / L3 refills: 720p H.264
  veryfast -1.8 % / -13.2 %, medium -0.3 % / -8.6 %, AV1 medium -0.4 % / -4.6 %; 1080p
  -3.9 % / -14.6 %, -1.6 % / -11.0 %, -0.9 % / -6.1 %.
- Hold on kept rows (`430e1865f` vs `d46f0956c`, same Jetson set), cycles / L2 refills:
  720p H.264 veryfast -0.6 % / -3.7 %, medium +1.1 % / +7.9 %, AV1 medium -0.3 % /
  +1.2 %; 1080p +0.2 % / -3.3 %, +1.2 % / +9.0 %, -0.6 % / -0.2 %. H.264 medium (source
  path, references copied anyway) pays for the new kept rows (a quarter of luma read
  and written per input) where the exact test is rarely consulted (only when the next
  frame does not reference the last input): open, a gate on that is the next step.
- Staggered kept rows (row offset per 128-column band in the order 0, 2, 1, 3; owner
  idea, 2026-12-02), AV1 fast loop against `430e1865f`: medium dJ +0.12 %, instructions
  +0.97 %, score +0.25 [+0.12, +0.43]; fast dJ -0.04 %, +0.92 %, score +0.10 [-0.02,
  +0.21]: worse, not adopted (branch `kept-rows-stagger`, `6ffb7351b`).
- Review fixes (2026-12-02): the HME block of a superblock overhanging the bottom or
  right edge must slide back inside the picture (`Level::from_plane` gives the
  quarter/half level its plane's own size, not the bordered one: 178 of 387
  `preset_identity` streams had changed at 720p); permuted-block inputs read in place
  were held (both hold buffers stale; `frame_hold.rs` now runs both input paths).

## Known engine reads to settle in 2b2

- `labels.rs` `cell_grid`: one sample of margin around a superblock (outside the
  picture at the left and top edges); label dump only, never streams.
- `decision/intra_choice.rs` -> `intra_estimate::estimate` takes `&Plane` (reads
  above and left of the block, inside the picture).
- `psy_rd.rs` `penalty`, `row_filter.rs`, `frame_end.rs` / `reconfigure.rs`
  (`visible_source_luma`): luma views of the visible area; fine in place, but
  they read whole luma planes and need `block` reads for a padded coded size.
