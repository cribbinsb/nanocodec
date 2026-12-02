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
- Analysis against the reconstruction (`analysis.recon_reference`) keeps only the
  sampled rows of the previous input. Analysis against the source (every other
  preset) keeps **one** copy of the previous input, made while the current input
  is read.
- The CLI memory-maps a regular input file and passes pointers into the mapping
  (`nc-cli/src/input/mapped.rs`, the one documented `unsafe` call outside nc-dsp
  and nc-capi); a pipe is read once into the encoder's buffer.

## Steps

| Step | What | State |
| --- | --- | --- |
| 1 | CLI: mmap regular files, `RawFrame` per frame to `encode_raw`; NV12 from a pipe by superblock row | landed `09228fe07` |
| 2a | `nc_common::Source` / `SourceInput`: frame read in place, edge strips, NV12 chroma by window | landed `fca8a7e3e` |
| 2b1 | `CodecBackend` and the engine take `&Source<'_>`; codecs bridge to the owned picture | this step |
| 2c | each codec reads `Source`s and drops its bridge (one agent per codec, parallel) | open |
| 2b2 | engine and analyzer read the caller's frame in place; NV12 windows; bridge deleted | after 2c (all six codecs) |

Every step leaves streams identical (`tools/dev/preset_identity.py`).

## The types (nc-common `source.rs`)

- `Source<'a>`: the three planes at the **coded** size, in frame coordinates.
  `Source::from(&picture)` is free (no strips, the whole picture in place).
- `SourcePlane<'a>`:
  - `block(x, y, w, h)` / `region(...)` (`usize` coordinates): a `PlaneView` of
    the block, read in place or, where it overhangs the picture's right or bottom
    edge, from an edge strip. Strips are aligned to 64 luma (32 chroma): a block
    aligned to its own size and at most 64 never straddles a strip boundary.
    `region` returns `None` for a block past the strips, straddling a strip, or
    outside an NV12 chroma window.
  - `row_segments(y, h, width)`: whole rows as at most two blocks (left of the
    right strip, then the strip), for row passes.
  - `view()` / `whole()`: the whole coded plane as one view, only when it is read
    in place and covers the coded size (always true during the bridge; false for
    a caller frame whose coded size is larger than the input, and for NV12
    chroma). Code that reads a plane whole must move to `block`/`row_segments`.
  - `rows()`: the rows the plane answers for: every row, except NV12 chroma,
    which answers only for its window.
- `SourceInput`: one `RawFrame` for one encode call. `whole()` (planar input),
  `rows(range)` (a window: luma and planar chroma whole, NV12 chroma converted
  for `range` now).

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
| AV2 | "AV2 reads the coded source as &Source by block" (identical, all presets) | (1) Key-frame planner `intra_leaf_cost` (`block_coder/intra_search.rs`, with `key_plan_chroma` also chroma): its source DC reads the row above each transform block, so a block on a superblock's top row reads the last row of the superblock row above (luma, and chroma when planning chroma). (2) `filter_frame` is a whole-frame pass over all three planes: the CDEF strength search (`cdef.rs` `unit_errors`: 8x8 luma / 4x4 chroma units on sampled unit rows; luma runs scored up to 256 samples wide in one `block`, which would straddle a right edge strip) and the CCSO search (`ccso_search.rs` `class_sums`: one block per CCSO unit, 256 luma / 128 chroma square, larger than the 64/32 strip alignment, so it needs row reads or smaller blocks once strips exist). Bridged to shared helpers: `block_sse` (`node_trial.rs` `node_trial_terms`), `plane_error_ratio` (`filter_frame`). |
| AV1 | (this step; all presets identical) | Per-block reads are `block` views of the block being coded. Outside the block: the key-frame planner's DC (`residual.rs` `intra_plane_cost`, from `intra_leaf_cost`) reads the source row above and column left of each node, luma and chroma, so a node at the top of superblock row r reads chroma of row r-1, and its one window (`dc_value_of_window`, x-1, y-1, n+1) straddles the right/bottom edge strip at the partial last superblock. Whole-plane `view()` reads (frame passes, at the last row or row 0): `cdef.rs` `choose_luma` (Y), `choose_chroma` (U, V), `search_sets` (Y, U, V: key CDEF sets), `picture_variance` (Y, `band_cdef` at row 0), `BandCdef::filter_band` (Y, the band's rows only, through a whole view), `restoration.rs` `search` (`visible_source`, Y, U, V); `band_cdef` runs `choose_chroma` over the whole frame's U/V from `filter_superblock_row(0)` when the UV search is on. Bridged to `&Picture`: `zero_vector_residual_is_zero` (`try_static_skip`), `block_sse_rect` (`node_trial_split_price`), `plane_error_ratio` and `nc_analysis` grain `NoiseStats::measure` (whole Y, U, V; `finish_filters`). |
| H.264 | `d0e3afe5a` (54/54) | None outside the current superblock row; bridges only `block_sse` (`residual_rd.rs`, `backend/residual.rs`). |
| VP9 | `d780ace97` (90/90) | `recon::source_dc` (key-frame partition planning, `intra_leaf_cost`) reads the source line above the block: the first line of a superblock row reads chroma of the row above. The frame-end `plane_error_ratio` (a whole-frame pass) is now summed row by row as the loop filter settles rows (`nc_encoder::PlaneErrorSums`, `Vp9Backend::measure_settled_error`): row r-1 in `filter_superblock_row(r)`, the last row with it. |

So the NV12 chroma windows 2b2 hands out are:

- per-block methods while coding superblock row r: luma rows `r * 64 - 2..(r + 1) * 64`
  (the row plus the one chroma line above it, for intra DC estimates);
- `filter_superblock_row(r)`: rows `(r - 1) * 64..(r + 1) * 64` (SAO statistics and
  the error ratio of the row the filter just settled);

each clipped at the picture's top and bottom, converted again for each use: at most
two superblock rows of chroma.

A whole-frame measurement over the source (`plane_error_ratio`) is summed band by
band as rows settle (`PlaneErrorSums`) rather than handed a whole frame: AV1 and AV2
callers do the same where their filters settle rows; a whole-picture filter
(`filter_frame`) is to be reported.

## Known engine reads to settle in 2b2

- `labels.rs` `cell_grid`: one sample of margin around a superblock (outside the
  picture at the left and top edges); label dump only, never streams.
- `decision/intra_choice.rs` -> `intra_estimate::estimate` takes `&Plane` (reads
  above and left of the block, inside the picture).
- `psy_rd.rs` `penalty`, `row_filter.rs`, `frame_end.rs` / `reconfigure.rs`
  (`visible_source_luma`): luma views of the visible area; fine in place, but
  they read whole luma planes and need `block` reads for a padded coded size.
