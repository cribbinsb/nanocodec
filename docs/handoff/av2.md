# AV2 handoff

> Removed 2026-12-03 (dormant-parameter clean-up, `docs/handoff/uniform-settings.md`):
> `av2.estimate_adaptation`, `av2.large_tx_rounding_delta_q7`, `av2.deblock_delta`,
> `av2.intra_layouts_per_candidate` and `av2.key_plan_chroma`. `av2.dc_rounding_delta_q7`
> stays (the Default ships `key.av2.dc_rounding_delta_q7` 8). Mentions below are history.

Updated 2026-11-10. Owner: AV2 quality agent (worktree `av2-q4`).
Objective (STATUS): AV2 no worse than our own AV1 (BD ≤ 0 vs `nanocodec-av1`,
same preset class), CPU at AV1's bar (≤ SVT M12 `--rtc`).
Syntax: final AVM v1.0.0 (see [AV2 subset](../analysis/av2-subset.md)).
The earlier standalone picture encoder and its evidence are in
[vp9-av2.md](vp9-av2.md); its AV2 sections describe superseded code.

## Chroma from luma (2026-12-01, `av2-cfl`)

`av2.cfl` (default 0) enables `enable_cfl_intra` and an encoder search shared with AV1's CfL
kernels (`crates/nc-av2/src/cfl.rs`, `BlockCoder::choose_cfl`). The fast (subset) decoder
path decodes CfL streams (explicit and implicit, 2x2 mean filter). Numbers and status:
[key-frame-size.md](key-frame-size.md), "Chroma from luma on AV2".
kernels (`crates/nc-av2/src/cfl.rs`, `BlockCoder::choose_cfl`). The subset (fast-path) decoder
accepts `enable_cfl_intra = 1` (2x2 mean filter) and predicts CfL with
`nc_dsp::av2_dec::ipred::cfl_pred_420` (both explicit and implicit, including edge-crossing
blocks), bringing CfL decode instructions to −0.06%..+0.62% vs non-CfL (down from ×1.6 on the
general path). Numbers and status: [key-frame-size.md](key-frame-size.md), "Chroma from luma on AV2".

## RD partition search: node trials (2026-11-21, `rd-av2`)

The engine's RD partition search (`planner.rd_split`, `nc-encoder/src/rd_split.rs`) now runs on
AV2: `BlockCoder` implements the node-trial hooks (`block_coder/node_trial.rs`), AV1's design
(docs/handoff/av1.md top) over AV2's own writer and tile state.

- **Symbols.** From a frame's first trial the writer records its operations
  (`Writer::record`, the log CDEF-search and CCSO frames keep from their start); `replay` now
  codes the log after whatever was coded before recording began, so recording can start
  mid-tile. A trial is a mark in the log: undone by truncation, kept as a copy of the run,
  priced as estimates price symbols (`Writer::bits_since`: the coded interval's width,
  `interval_cost_q9`, which `coded_cost_q9` now calls; bypass bits one each; deferred symbols 0).
- **CDFs.** `TileCdfs` (about 8 KiB, plus TCQ's models) cloned per trial level and back at each
  undo; a kept coding's box swapped into the trial's second buffer and back if it wins;
  priced-only trials (`begin_node_pricing`) copy nothing.
- **Snapshot** (everything later blocks and the filters read): reconstruction of the three
  planes; `BlockState::save_square` (8x8 mode info, coefficient contexts, motion cells, the
  MV bank whole, the deblocking records after a mark: `EdgeGrid::restore_after` truncates the
  block list, clears the square's units and records the kept blocks again);
  `PartitionWriter::save_square` (above/left partition contexts and the pending halves of
  binary splits); `SuperblockQindex` and the block qindex (quantizers re-pointed); the 64x64
  filter block's CDEF index slot; the deferred CDEF/CCSO symbol list (truncated / kept with
  the log). Dropped on undo: the engine's cached luma, the final intra screen, the ranked
  intra luma. CCSO flags, loop restoration and segments are not set during block coding in
  our encoder; TCQ and parity hiding carry no state across transform blocks.
- **Price:** SSE of the three planes over the node, chroma times `CoderOptions::chroma_weight`
  (as the block decisions weigh it), plus the frame λ times the bits. **Skip exit:** the last
  block an inter block without residual (`skip_txfm`).

Test: `backend::tests::rd_split_streams_roundtrip_and_differ` (72x40 and 192x136; delta-q AQ;
TCQ + skip mode + MV bank + DRL 5 + CCSO; second reference; CDEF probe (recording starts at the
first trial); CDEF off + switchable filters; parity hiding + P-frame intra): our decoder ==
reconstruction, search on != off. `landing_conformance --codecs av2 --param
planner.rd_split=1`: 29/29 bit-exact (avmdec, dav2d, ours; every preset incl. still cases).
`preset_identity` with the search default off: 306/306.

Fixed QP (draw fixedqp-2026-11-21, 24 clips, J [interval], cloud) / x86 callgrind P
instructions (`nceval.fixedqp cost`):

| candidate | Slow J | Slow P instr | Default J | Default P instr |
|---|---|---|---|---|
| `rd_split` 1 | -5.2 % [-5.6, -4.8] | +77 % | -5.4 % [-5.9, -5.0] | +64 % |
| + `inter_min_log2` 3 | -6.6 % [-7.1, -6.2] | +108 % | -6.7 % [-7.2, -6.2] | +97 % |
| + `rd_split_margin` 1.5 | -5.0 % [-5.4, -4.6] | +64 % | -5.3 % [-5.8, -4.8] | +54 % |
| + `rd_split_deeper` 0 | -3.0 % [-3.5, -2.6] | +51 % | -3.1 % [-3.6, -2.6] | +39 % |
| + `rd_split_shallower` 0 | -2.0 % [-2.3, -1.7] | +24 % | -2.1 % [-2.4, -1.9] | +28 % |

Default adoption rule J + 0.1 dCPU: +1.0 (rd), +0.1 (margin 1.5), +0.7 (no larger leaf): none
pays at the Default. **Shipped in AV2 Slow** (`planner.rd_split` 1, the AV1 Slow configuration;
8x8 blocks -1.4 J more for a second +31 %). Pool, draw 2026-11-21, k 0: L1 -6.10 % [-6.52, -5.71]
n24 (probe -6.05 % [-7.05, -4.98] n6); L3 -5.68 % [-6.32, -5.05] n108 BETTER; final-check (34
clips, 600 f, keys every 10 s, ladder) -5.71 % [-6.40, -4.68], 31 of 34 clips better (static
chirla_seq_024 +2.5 %, meva_hospital_g301 +1.2 %, meva_admin +0.1 %). The periodic-key pulse
guard tripped on one clip (long pulse +0.56 > +0.50, chad_3_086; balanced -0.10 / +0.05 dB) and
was overridden on judgement as for AV1, HEVC and VVC Slow: over the 32 clip-rungs whose later key
falls on the same frame (`rc-key-budget/keydist.py` on the cloud points), keys +0.08 dB mean,
median +0.01, bits +2.0 %; 11 better beyond 0.1 dB (chad_3_086 1199 k +0.91, the pulse clip;
static_london_bus 97 k +1.06), 4 worse: meva_admin 194 k -0.44 (P before +0.46),
otw_homes_00323 97 k -0.38 (+0.45), chirla_seq_024 93 k -0.36 (+0.01), meva_hospital_g301 212 k
-0.28 (P before -0.20, all frames -0.35: the one clip-rung worse throughout). `static_recovery`
13/13 with the preset change.

## Other encoders' streams

Branches `feature/av2-dec`, `feature/av2-dec2`, `feature/av2-intra`,
`feature/av2-intrabc`, `feature/av2-lf` (2026-11-15/16). Goal (owner): the AV2 decoder becomes a general 8-bit 4:2:0 decoder for AV2
as AVM v1.0.0 implements it, bit-exact with avmdec and dav2d. Measured by
the 30 foreign streams below: **30 of 30 bit-exact** (0 of 30 at
c5efe555d, where every one was rejected at the sequence header; 9 of 30
before the in-loop filters, step 4 below; segmentation added
`partial_lossless`).

**Corpus** (`~/nanocodec-data/work/av2-foreign/`, or `$NC_AV2_FOREIGN`;
not in the repository). avmdec v1.0.0 and dav2d 237229e agree bit-exactly
on all 30.
- `vectors/dav2d-test-data` (`git clone
  https://code.videolan.org/videolan/dav2d-test-data`, ca310042): 12 8-bit
  4:2:0 avmenc-made `.obu` streams, 64×64 to 352×288, 1–17 frames (a 13th
  is 10-bit: out of scope).
- `streams/`: 18 avmenc v1.0.0 streams (`tools/dev/av2_foreign/encode.sh`):
  three quick360 clips, 640×360, QP 210, speed 9, 9–10 frames: default
  tools all-intra (`ai`), low delay (`ldp`), random access (`ra`); "fewest
  tools" (every tool avmenc has a switch for turned off) with one key frame
  (`min`), all key frames (`minai`) and a single picture (`minai.f1`).
- Tile streams (2026-11-27, same script with `TAG=` and extra avmenc
  options): 360p `ai --tile-columns=1` (`t2x1`), `ra` 2x2, `ldp
  --tile-rows=1`, `ldp --tile-columns=2 --num-tile-groups=2`, `ldp` 2x2
  `--avg-cdf-type=0` (frame CDFs from `context_update_tile_id`), `ra`
  2x1 `--enable-avg-cdf=0`, `min` and `minai` 2x2; 720p (`Johnny`, a
  6-frame aomctc_bp3 cut, `NC_AV2_CLIPS`) `ra` 4x2, `ai` 4x4
  `--mtu-size=3000` and `ldp` 2x2 `--num-tile-groups=3`. `ldp`
  `--disable-loopfilters-across-tiles=1` streams (`t2x1nolfx`,
  `t2x2nolfx`): avmdec applies the flag, dav2d does not; we follow
  avmdec. `ra --sb-size=256`, 8- and 10-bit (`sb256`, `sb256.10bit`; the
  8-bit one is also checked in, `crates/nc-cli/tests/data/av2-sb256`). The
  corpus was lost before 2026-11-27 (undeclared) and remade; it is now
  declared in `tools/dev/retention.toml`.
- The newer dav2d-test-data vectors (ca. 2026-11) are decoded differently
  by the pinned dav2d 237229e and by avmdec; avmdec matches the md5s in
  their meson.build, so it is the reference there: compare.py marks them
  "(avmdec only)" and `--write-hashes` lists them under a `#` note. Their
  fixes came from upstream dav2d (a clone at
  `~/nanocodec-data/anchors/vp9-av2/src/dav2d-upstream-20261127`, d5c6a57f;
  `git log 237229e..` there), each checked against AVM v1.0.0 (2026-11-27:
  89 of 128 with both, 19 more with avmdec alone). For block-level bisects
  build a `DEBUG_BLOCK_INFO` copy of either dav2d in a job tree (set
  `BLOCK_TO_DEBUG_S` to 1; `DEBUG_REFMV` in `src/refmvs.c` adds the
  candidate sources) and run `block_trace.py` with `DAV2D_BLOCKS` and
  `TRACE_BLOCKS` pointing at it and at `examples/trace_blocks`.
- No AV2 conformance suite was found (searched 2026-11-15: AVM v1.0.0,
  upstream `main` and `av2-normative`, the `aom-test-data` bucket, the
  AOMediaCodec projects, dav2d). The bucket's two AV2 files fail in avmdec
  v1.0.0 itself.

**Procedure.** `tools/dev/av2_foreign/compare.py` decodes every stream with
avmdec, dav2d and `$NC_NANOCODEC_BIN` and prints the table below (per-frame
MD5; nothing is written); `--write-hashes` rewrites
`crates/nc-cli/tests/data/av2-foreign.md5`, which the CLI integration test
`av2_foreign` checks when the corpus is present. `nanocodec decode --codec
av2` reads IVF or a raw OBU stream. Syntax is debugged against dav2d's own
traces: a copy of its source built with `DEBUG_SEQ_HDR`, `DEBUG_FRAME_HDR`
(`src/obu.c`) and `DEBUG_BLOCK_INFO` (`src/debug.h`, with
`BLOCK_TO_DEBUG_S` set to 1) prints every header field with its bit offset
and every block symbol with the range coder state
(`~/nanocodec-data/work/av2-dec/dav2d-debug/build-hdr`, `build-blk`).
`cargo run -p nanocodec-av2 --example dump_headers -- FILE` prints our
parse of the sequence headers to hold against it.

**Frame headers, checked field by field.** `tools/dev/av2_foreign/header_trace.py`
runs the `build-hdr` dav2d and `dump_headers --trace` (a built example
binary, `DUMP_HEADERS`) on every stream and diffs, line by line, each OBU
type, every `DEBUG_FRAME_HDR` checkpoint with its bit offset (`post-ids` to
`post-filmgrain`, 15 to 372 per stream) and each inter frame's reference
slot per rank: **30 of 30 agree** (8e4cfdaf2). `dump_headers --trace` also
prints `OUTPUT:` with the display order of every picture output (from the
headers alone, through `general::output`): every stream gives 0, 1, 2, ...
with avmdec's frame count (all-intra streams: ten key frames of order 0).

| stream | result | first error |
|---|---|---|
| avm-v15.0.0-bus.352x288.l1.partial_lossless.obu | bit-exact (1 frames) |  |
| avm-v15.0.0-bus.352x288.l10.deltaq1.obu | bit-exact (10 frames) |  |
| avm-v15.0.0-bus.352x288.l5.seg1.obu | bit-exact (5 frames) |  |
| avm-v15.0.0-bus.64x64.l1.sdp0.obu | bit-exact (1 frames) |  |
| avm-v15.0.0-bus.64x64.l1.sdp1.obu | bit-exact (1 frames) |  |
| avm-v15.0.0-bus.64x64.l5.lossless.obu | bit-exact (5 frames) |  |
| avm-v15.0.0-bus.64x64.l5.obu | bit-exact (5 frames) |  |
| avm-v15.0.0-bus.64x64.l5.opfl0-refinemv0.obu | bit-exact (5 frames) |  |
| avm-v15.0.0-hm.64x64.l5.filmgrain.obu | MISMATCH at frame 0 of 5 |  |
| avm.bus.128x96.l5.qm1.obu | bit-exact (5 frames) |  |
| avm.bus.64x64.l17.qm1.obu | bit-exact (17 frames) |  |
| avm.bus.96x64.l5.qm1-cctx.obu | bit-exact (5 frames) |  |
| bodycam_airport_360p.ai.f10.ivf | bit-exact (10 frames) |  |
| bodycam_airport_360p.ldp.f10.ivf | bit-exact (10 frames) |  |
| bodycam_airport_360p.min.f10.ivf | bit-exact (10 frames) |  |
| bodycam_airport_360p.minai.f1.ivf | bit-exact (1 frames) |  |
| bodycam_airport_360p.minai.f10.ivf | bit-exact (10 frames) |  |
| bodycam_airport_360p.ra.f9.ivf | bit-exact (9 frames) |  |
| crowd_mot17_09_360p.ai.f10.ivf | bit-exact (10 frames) |  |
| crowd_mot17_09_360p.ldp.f10.ivf | bit-exact (10 frames) |  |
| crowd_mot17_09_360p.min.f10.ivf | bit-exact (10 frames) |  |
| crowd_mot17_09_360p.minai.f1.ivf | bit-exact (1 frames) |  |
| crowd_mot17_09_360p.minai.f10.ivf | bit-exact (10 frames) |  |
| crowd_mot17_09_360p.ra.f9.ivf | bit-exact (9 frames) |  |
| pan_jaad_0117_360p.ai.f10.ivf | bit-exact (10 frames) |  |
| pan_jaad_0117_360p.ldp.f10.ivf | bit-exact (10 frames) |  |
| pan_jaad_0117_360p.min.f10.ivf | bit-exact (10 frames) |  |
| pan_jaad_0117_360p.minai.f1.ivf | bit-exact (1 frames) |  |
| pan_jaad_0117_360p.minai.f10.ivf | bit-exact (10 frames) |  |
| pan_jaad_0117_360p.ra.f9.ivf | bit-exact (9 frames) |  |

Table at `feature/av2-seg` (segmentation on the inter step's 497895718):
`partial_lossless` exact; `seg1`'s key frame exact and its parse agrees
with dav2d on every line, but its first inter frame, like `deltaq1`'s
(no segmentation), leaves parts of large inter blocks unpredicted (zero
samples, e.g. the right 64x64 of a skipped 128x64 block): the inter
group's. The notes below are of the earlier steps.

Table at `feature/av2-lf` (step 4: deblocking, CDEF, CCSO, GDF, loop
restoration). The first errors: inter blocks (14 streams; every frame
shown before them is bit-exact except the film-grain stream's key frame,
which needs film grain synthesis; `deltaq1`'s first unit holds its hidden
key frame with inter frames, and that key frame, output with
`trace_blocks --filtered --invisible`, is identical to dav2d
`--outputinvisible 1`'s), segment ids (2). At `feature/av2-intrabc`: loop
filters in the general path (15 streams: their pixels before the filters
match dav2d's on every frame ours reaches), loop restoration units (5), inter blocks (1, lossless, after its
bit-exact key frame). At `feature/av2-intra` (step 3): intra block copy
(10), loop filters (6), loop restoration units (5). The step 2 note: every first error was then a tool of the general block
layer (below): the intra group (15 streams) or loop restoration units (6).

**Landed so far** (each step: our own streams bit-exact, landing
conformance av2 18/18):
- Raw OBU input (`obu::temporal_units`, split as AVM's `obudec.c`).
- `general::sequence`: the complete sequence header, ported from dav2d
  `parse_seq_hdr` (AVM's layer dependency syntax where the two differ); all
  30 streams parse to the trailing bit. It is the start of the general
  decoder's headers; the subset decoder below does not use it yet.
- The subset decoder (`stream.rs`, `tile_decoder.rs`) takes, beyond what
  our encoder writes: deblocking offsets of any width (`df_par_bits`),
  CDEF on skipped transforms, frames of largest transforms
  (`TX_MODE_LARGEST`), blocks crossing the right or bottom picture edge
  (intra), the screen-content flags with the palette flag (a palette itself
  is rejected), and the sequence fields avmenc always writes (segment data,
  `num_same_ref_compound`, the screen-content choice, a one-tile sequence
  layout): `sequence::Variants`.
- **Headers and output order (step 1, `feature/av2-dec2`):** one
  top-level decoder, `general::decoder::Decoder` (re-exported as
  `nc_av2::Decoder`; `stream.rs` is gone): OBU dispatch for every frame OBU
  type, 16 reference slots of headers (`frame_header::SlotHeader`) and
  pictures, and an output queue (`decode_unit`, then `next_output` until
  false; `flush` at the end of the stream; `decode_shown` / `decode_ref`
  keep the one-picture-per-unit API our own streams use). A temporal unit
  that fails restores the state (sequence, slots, output order) as before
  it. `general::frame_header` (with `filters`, `restoration`,
  `global_motion`) is dav2d's `parse_frame_hdr` complete: TIP, intra block
  copy, segmentation, quantizer matrices, GDF, CCSO with reuse, the
  non-separable Wiener dictionary, global motion; `general::output` is
  dav2d's output queue (hidden frames, show-existing frames, implicitly
  shown frames), except that a repeated output order is an error as in
  AVM. The CLI, the browser module and the fuzz driver drain the queue.
  Frames whose blocks go to the subset tile decoder pass through
  `general::subset`, which maps the general headers onto `TileParams` and
  names each frame-level tool the subset lacks (intra-only and switch
  frames, size override, TIP, intra block copy, several tiles,
  segmentation, quantizer matrices, separate U/V deltas, sub-PU deblocking,
  GDF, restoration, film grain, MV precision other than quarter, compound
  selection, BAWP, warp delta, motion fields, CCSO reuse); sequence-level
  tools are still rejected by the subset sequence parse of the same OBU
  (which now takes reordered output as a `Variants` field). TIP and bridge
  frames, film grain synthesis and QM OBUs are rejected; FGM, metadata,
  content-interpretation, multi-frame header and layer OBUs are read or
  skipped ("Multi-frame headers and layers" below).
- Inter frames of other encoders (single-reference blocks): implicit
  references ranked as AVM ranks them and the primary reference chosen by
  the decoder (`general::references`, from dav2d `get_ref_frames` and
  `derive_pri_sec_ref`), up to seven references (`single_ref` models for
  every rank, `BlockState::reference_contexts`, the motion grid's lists
  per rank), slot refresh by any flags, inter blocks crossing the picture
  edge, and odd eighth-sample vectors (a predictor projected from another
  reference, selected as is, keeps that precision: dav2d `recon_b`).
  Known gap: the bilinear filter's kernel has eight phases, so an odd
  vector's chroma phase would be truncated (not met in the corpus).

**Why the fewest-tools streams were close:** at QP 210 and speed 9 avmenc
codes them as 64×64 blocks only, with one 64×64 luma transform
(`dav2d-debug` traces), which the subset already had.

**Two decode paths, and when one goes** (decided 2026-11-15, coordinator
agreed). The streams still failing need a block layer beyond square 8..64
blocks in 64×64 superblocks, and today's block layer (`BlockState`,
`partition`, `ReferenceGrid`, the deblocking edge grid) is shared with the
encoder's hot paths. So the general block layer is built as decoder-only
modules under `nc_av2::general` (structure from dav2d: 4×4-unit above/left
contexts, one block record), sharing the leaves: the entropy reader, the
CDF codegen and models, the coefficient reader, the transforms, the nc-dsp
kernels and the loop-filter kernels. Until it exists, `stream.rs` /
`tile_decoder.rs` (the subset path) decode everything.
- End state: ONE decoder, the general one. The subset path
  (`tile_decoder.rs` and the decoder halves of the modules it alone uses)
  is deleted.
- Deletion trigger: the general path decodes our own streams bit-exactly
  (landing conformance av2, every preset) at no more than about 1% more
  decode instructions than the subset path on the callgrind clip below.
  Whoever lands the change that meets it deletes the subset path in the
  same landing or the next.
- Until then: no new feature goes into the subset path once the general
  block layer decodes key frames; foreign-only cases already in it stay
  compiled apart (below).

**Decode speed of our own streams** (callgrind, release-profile
`profiling` build of `examples/decode_cost`, one round of
`~/nanocodec-data/work/av2-dec/own.ivf`: 60 frames of crowd_mot17_09 360p
at 300 kbit/s, against 9fd0e9bbe at 724.54M instructions): 728.88M,
+0.60%, at 9 of 30; encode -0.17%, encoder output byte-identical. Step 1
(general headers, output queue, transactional units) against its base
2745932a1 on the same build: 725.87M vs 725.60M, +0.04%. Two things kept
it there: the unit's saved state shares the sequence (`Rc`) and keeps
the slots in arrays (no allocation per unit), and pictures the slots let
go of are handed to the recycler only after the saved state is dropped
(while it holds them they cannot be reused: +0.31% until fixed). What kept it there: the paths only
other encoders' streams take are compiled apart from the paths ours take
and chosen once per block (`residual_planes::<CROSSING>`, `#[cold]
predict_crossing`). With the edge handling inline in the shared loops the
same changes measured +0.9% (intra) and +1.6% (inter): one more call site
or a wider destination type stops the kernels inlining.

### The general block layer (step 2, `feature/av2-dec2`)

`nc_av2::general::block` decodes a tile as dav2d does (`decode.c`:
`dav2d_decode_tile_sbrow`, `decode_sb`, `decode_b`), decoder-only, beside
the encoder's block layer. Frames our encoder writes still take the subset
tile decoder (`general::decoder::Decoder::decode_frame`: the subset gate
first); every other frame goes to `decode_general`, which parses blocks up
to the first tool not built and names it (it reconstructs nothing yet).

**Built:** 64/128/256 superblocks; every partition (binary, three-way,
uneven four-way, the 128/256 four-way square split, sizes implied at the
frame edge); separate trees (key and intra-only frames from 64x64 with
luma's split inferred for chroma (dav2d F164), inter frames' intra regions
(`region_type`) whose chroma block follows their luma tree); 4xN blocks;
above/left contexts per 4x4 unit; per block: skip mode, intra/inter,
intra block copy, `skip_txfm`, the GDF/CDEF/CCSO block flags (stored per
64x64 filter block for the loop filters), the superblock quantizer delta.
Models: `general::cdfs` (decoder-only, generated from AVM v1.0.0's
defaults with their adaptation rates by
`tools/codegen/gen_av2_general_cdfs.py --source
~/nanocodec-data/anchors/vp9-av2/src/avm-v1.0.0 --build
~/nanocodec-data/anchors/vp9-av2/build/avm-v1.0.0 --write`, which also
replays 65 AVM `update_cdf` steps per model in a unit test).

**Checked:** `tools/dev/av2_foreign/block_trace.py` runs dav2d's
`build-blk` (`--threads 1`) and `examples/trace_blocks` (our layer's trace
in dav2d's `DEBUG_BLOCK_INFO` format, `Decoder::trace_blocks`) and compares
every line kind ours prints (`decode_tile`, `decode_sb`,
`read_partition`, `is_mixed_region`, `decode_b`, `Post-skip_mode`,
`Post-is_inter`, `Post-intrabc`, `Post-skip_txfm`, `Post-gdf`,
`Post-cdef_idx`, `Post-ccso`, `Post-delta_q`) with the range decoder's
state: on all 21 failing streams ours agrees with dav2d up to where it
stops: 15 at the first block's intra tool (7 to 23 lines each), 6 at loop
restoration units (read before the first superblock). The trace only
reaches the first block of each stream until the intra group exists; the
tool agents extend the check as they go.

**Interfaces for the tool groups** (each replaces one `Unsupported`; all
in `crates/nc-av2/src/general/block/`):
- Every group: `Tile` (`block.rs`) holds the reader and models
  (`Tile::bool`, `Tile::symbol` adapt or not as the frame says;
  `Tile::bypass`, `reader.literal`), the contexts, the position
  (`row`, `column`, `chroma_row`, `chroma_column` in luma 4x4 units),
  `geometry` and `bounds`, and `trace!(self, depth, ...)` for dav2d-format
  trace lines (add the line kinds to `block_trace.py` by printing them).
  Add model families to `SPECS` in the generator; add context fields to
  `context::Edge` (and its `reset`).
- Intra (modes, MRL, edge filter, CfL/MHCCP, IBP, DIP, palette, DPCM,
  intra block copy): `intra.rs` `Tile::intra_block(depth, &BlockRecord)`
  and `intrabc.rs` `Tile::intrabc_block`; neighbours for mode contexts via
  `Tile::spatial_neighbours`; `Tile::sdp_cfl_disallowed` for CfL.
- Residual (transform partition, types, secondary transforms, CCTX,
  forward skip coding, coefficients, quantizer matrices, TCQ/parity
  hiding): called from the intra and inter groups with the
  `BlockRecord`; `Tile::qindex` is the superblock quantizer; the
  coefficient reader, transforms and nc-dsp kernels are the leaves to share.
- Inter (references, modes, MVs and DRL, MV bank, warps, compound,
  OPFL/refine-MV, BAWP, TIP, temporal motion fields, global motion):
  `Tile::inter_block(depth, &BlockRecord)`; the spatial motion store, MV
  bank and candidate list to extend are `motion.rs` (intra block copy's
  part of dav2d `refmvs.c`); reference slots and their
  pictures are in `Decoder::state` (pass what is needed into
  `block::decode_tile`).
- Loop filters (deblocking incl. sub-PU, CDEF, CCSO, GDF, restoration):
  the per-64x64 maps `Tile::cdef_index`, `ccso_flags`, `gdf_flags` are
  read; restoration units are rejected in `Tile::decode` (dav2d
  `read_sb_restoration` goes there, and between the trees of a 64x64 root,
  marked in `partition.rs`); the filters run on the reconstruction after
  the tile.
- Segmentation, tiles, film grain, CDF inheritance/averaging:
  segment ids are `segmentation.rs` (below, `feature/av2-seg`),
  several tiles and tile groups: below ("Several tiles"),
  `decode_general` inherited CDFs; film grain is rejected in
  `general::subset`/`show_existing`.
- Reconstruction: `decode_general` returns "reconstruction in the general
  block layer" after a whole tile parses; it should then return the
  picture and final models like `tile_decoder::decode`.
- Deletion trigger of the subset path unchanged (above).

### Several tiles and tile groups (2026-11-27)
`block::decode_tiles` decodes a frame's tiles in raster order (dav2d decodes
tile rows superblock row by row across the tile columns; the result is the
same): each tile restarts its symbol reader, models (from the frame's
initial ones), quantizer, restoration filter banks and contexts, and the
motion store takes its bounds. The frame's final models are the average
of the first (up to 8) tiles' when `avg_cdf_type`, else tile
`context_update_tile_id`'s (`FinalModels`; `Cdf::scale_down` and
`add_scaled`, generated per family). `decoder.rs` collects tile groups
(`tile_start_and_end_present_flag`, the repeated frame header of later
groups, the tile size fields) until the frame has every tile; a temporal
unit ending short of tiles is rejected. Tile-dependent filtering, all as
dav2d: deblocking caps the levels of edges on a tile's left and top sides
by the neighbour's (`tx_db_right_edge`, the above contexts of the tile
row before), and a vertical edge on a tile's left side reaches at most 6
(chroma 2) samples to its left; restoration and GDF stripes restart at
each tile row, reading the frame after CDEF across tile-row boundaries;
restoration units are looked up by dav2d's column walk (`unit_columns`).
Found on the way: CfL on 64x64 chroma (128x128 blocks) overran nc-dsp's
32x32 buffer (fixed). Not applied: `disable_loopfilters_across_tiles`
(dav2d ignores it, avmdec does not; they disagree on such streams).

### Multi-frame headers and layers (2026-11-27, gaps 15 and 17)
**Multi-frame header OBUs** (`general::multi_frame_header`, AVM
`av2_read_multi_frame_header`): sequence id, frame size, the four
deblocking switches and segment features, by id 1..15. A frame header
naming one takes its sequence id from it, its size when it codes none,
its deblocking switches, and its segment features (reused in place of the
sequence's when of the sequence's segment count, AVM
`find_effective_seg_params`). avmenc sends one with each key frame under
`--enable-mfh-obu-signaling=1` (size only when the frame is not the
sequence's maximum; never deblocking or segments). dav2d 237229e parses no
segment features in the OBU and uses only the sequence id; avmenc never
sends either. Streams: `ra.mfh` of two clips (dav2d agrees) and
`avm.testsrc.176x144.l2.mfh-resize-kf` (a resized key frame: avmdec, and
the dav2d test-data MD5 of the newer dav2d; the pinned dav2d rejects it).

**Layers.** Layer configuration records, operating point sets, atlas
segments and buffer-removal timing OBUs are skipped: avmdec and dav2d
decode every layer by default and output every shown frame (avmdec
ignores `--all-layers`). Embedded layers decode as frames: the sequence
header's `seq_max_mlayer_cnt_minus_1` is read, each embedded layer has its
own temporal dependency map, references rank over the layers the frame's
layers depend on with the layer difference added to the display distance
(AVM `av2_get_ref_frames`), key frames of layered sequences code their
refresh flags (dav2d 237229e read them for every frame of such sequences;
fixed after it), a closed-loop key frame starting a temporal unit outputs
the hidden frames still due and empties the slots it does not refresh,
and output order sorts by display order then layer (dav2d
`get_output_order_diff`). Extended layers (several streams multiplexed,
`xlayer_id`) stay unsupported: avmenc cannot make them. Streams:
`avm.bus.64x64.l5.lcr1` and an avmenc `ldp --enable-lcr=1
--enable-operating-point-sets=1` stream (`lcrops`) bit-exact with both.
The two dav2d `layers-t1m2` vectors (2 embedded layers, TIP frames)
parse header for header as dav2d after 237229e (`header_trace.py` with
`DAV2D_TRACE` set to such a build) but differ from the fourth frame on:
the temporal motion candidates of a frame whose reference is the lower
layer's frame of the same display order (order difference 0). dav2d
after 237229e changed its projection for that case (`refmvs.c`:
`is_overlay`, `INVALID_REF2REF`, `den >= 0`, `dir = pocdiff > 0`,
per-reference `refcnt`); porting it is the remaining step. The pinned
dav2d rejects both vectors; avmdec and the newer dav2d agree.

### Bridge frames (2026-11-27, gap 15)
A bridge frame (`OBU_BRIDGE_FRAME`, AVM `bridge_frame_info`; dav2d
237229e and later do not decode them) copies one slot at a new, no larger
size: its header codes the slot, a `bridge_frame_overwrite_flag` (else it
refreshes the copied slot) and a size limit; it takes the slot's display
order and quantizer, is never shown, codes no symbols (no tile data) and
no filters, and keeps its primary reference's models unadapted
(`general::frame_header` `bridge_frame`). Its only reference is the copied
slot (AVM `init_ref_map_pair`). Every block predicts from it at zero motion
with the sharp filter, through the scaled prediction of gap 13; the
partition takes only the splits the frame edge forces (AVM `read_partition`
sets `do_split` false), and each block's zero vector goes into the motion
field. Found on the way, and needed by these streams: a key or switch
frame refreshing several slots is held in the first only and empties the
others (AVM `update_frame_buffers`, `av2_frame_clears_multiple_inserted_in_one`;
dav2d fills them all, which no stream before told apart). avmenc makes
bridge frames only under `--resize-mode=5` (its bridge-frame test pattern:
the second frame a half-size bridge, then quarter-size frames). Streams:
`crowd ldp.bridge` and `bodycam ra.bridge`, bit-exact with avmdec.

### Monochrome (4:0:0) (2026-11-27)

`chroma_format_idc` 1 (dav2d `DAV2D_PIXEL_LAYOUT_I400`) is decoded, at every
depth: **9 of 9** avmenc v1.0.0 `--monochrome` streams bit-exact with avmdec
and dav2d (`dav2d-hbd` for 10-bit), now in `av2-foreign.md5`: `ra.mono` and
`ra.monograin` (`--film-grain-test=1`), `ai.mono`, `min.mono` (8-bit);
`ldp.mono10bit`, `ai.mono10bit`, `minai.mono10bit` (`--bit-depth=10`).

- **Headers** (`SequenceHeader::monochrome`, `planes()`): the sequence
  header leaves out `enable_sdp`/`enable_extended_sdp`, `cfl_ds_filter_index`,
  `enable_chroma_dctonly`, `enable_cctx`, `separate_uv_delta_q` and the
  chroma base quantizer deltas; the frame header the chroma quantizer and
  QM levels, `filter_level_u/v`, the CDEF chroma strengths, and the chroma
  planes of restoration and CCSO; the FGM OBU must name the sequence's
  layout and codes luma's points alone.
- **Blocks:** as dav2d, partitioning runs the shared tree (`decode_sb`
  with `root_bs` twice) and `decode_b` drops the chroma block
  (`BlockRecord::chroma` `None`), keeping only whether the trees are shared
  (`BlockRecord::shared_tree`, dav2d `lbs == cbs_tree`) for `is_inter` and
  `is_tip`. One trap: dav2d's frame subsampling (`f->ss_hor`, `f->ss_ver`) is
  0 in monochrome, so the shared tree's three-way and uneven four-way
  chroma conditions (`bwh4ss2`) reduce to luma's (`extended_partition`);
  taking 4:2:0's halving there desynchronised the 360p streams at the
  bottom edge. Nor does AVM's `is_chroma_ref_within_boundary` stop a split
  at the frame edge in monochrome (`chroma_reference_outside`). TIP and
  bridge blocks carry no chroma.
- **Pictures and output:** pictures stay 4:2:0 with mid-grey chroma
  (`copy_tile_planes`; nothing chroma is reconstructed, the filters leave it
  alone: no chroma deblocking, zero CDEF strengths, no CCSO/restoration
  chroma), so library and browser consumers see grey. avmdec and dav2d
  write luma alone (`Cmono`/`Cmono10` Y4M); `Decoder::is_monochrome` tells
  the CLI to write and hash one plane, as VVC's monochrome path does
  (AV1's writes the grey chroma, as aomdec does).
- **Speed:** 8-bit 4:2:0 decode unchanged: release callgrind,
  `crowd_mot17_09_360p.ra.f9` (9 frames), 941,014,466 instructions at
  d2b7c1cca, 941,277,102 with monochrome (+0.03 %). The monochrome `ra.mono`
  stream of the same clip takes 757,758,166.

### Intra reconstruction and the residual (step 3, `feature/av2-intra`, 2026-11-15)

Still **9 of 30** bit-exact (also after intra block copy, below): every
remaining stream needs a tool of another group or of this one still open
(below), and every key frame needs loop filters. What is built is held against dav2d two ways:
- the parse: `block_trace.py` (now also the intra, transform-partition and
  coefficient lines) agrees with dav2d on all 15 intra-stopping streams up to
  the first unbuilt tool (intra block copy, inter blocks, loop restoration);
- the pixels before the loop filters: `examples/trace_blocks FILE OUT.yuv`
  writes the general path's output unfiltered (`Decoder::skip_loop_filters`,
  a diagnosis knob), held against the debug dav2d's `--inloopfilters none`
  (`~/nanocodec-data/work/av2-dec/dav2d-debug/build-hdr/tools/dav2d --threads 1
  --inloopfilters none -i FILE -o THEIRS.yuv`). **Identical on every frame
  ours reaches**: bus 64x64 sdp0 and sdp1, bodycam_airport and pan_jaad
  `ai` (all 10 frames each), bus 64x64 l5 / opfl0 (the key frame).

**Built** (`crates/nc-av2/src/general/block/`):
- `intra.rs`: every intra mode syntax (luma set/index with the neighbour
  reordered directional list, DPCM, forward skip coding, MRL and multi-line,
  chroma modes with the luma direction first and the separate trees' luma
  map, chroma from luma explicit / implicit / MHCCP, DIP).
- `palette.rs` (`feature/av2-palette-qm`): luma palettes (AV2 has no chroma
  palette): size, reuse flags over the above (same 64-row band) and left
  palettes in AVM's cache order (interleaved, no deduplication), new colours
  as shrinking deltas, the colour index map (row or column direction,
  identity-row symbols, the five neighbour contexts), `pal_idx_finish`
  packing and `ipred::pal_pred`; palette size and colours per unit in
  `context::Edge` (inter and block-copy blocks clear the size).
- `transform.rs`: transform sizes by rule (dav2d's tables are each a rule of
  the side logs), the luma partition (`read_tx_part`, the lossless size).
- `coefficients.rs`: dav2d `decode_coefs` for every size, class (2D, H, V)
  and forward skip coding's IDTX walk, intra luma types (long, extended,
  reduced sets), chroma types, secondary transform and cross-chroma syntax,
  TCQ and parity hiding, dequantization with the predefined quantizer
  matrices (shared with AV1 in `nc_dsp::quantizer_matrix`, generated from dav2d `quantizer.c` by
  `tools/codegen/gen_av2_qm_tables.py DAV2D_SRC --write`: untriangle,
  subsample, transpose as `dav2d_init_predefined_qm_tables`; the first
  set's levels as dav2d; IDTX, WHT and the 1-D classes unweighted).
- `reconstruction.rs`, `pixels.rs`: dav2d `recon_b` intra paths: 64x64 pieces
  of larger blocks with the chroma stages, partition order with edge skips,
  wide-angle remap, coded-unit masks for above-right / below-left, edge
  preparation and prediction, CfL and MHCCP, secondary, cross-chroma and
  inverse transforms on superblock-padded planes; `decode_general` returns
  the picture (loop filters: `Unsupported("AV2 loop filters in the general
  block layer")`).
- Kernels in `nc_dsp::av2_dec` (scalar, ported from dav2d, each held against
  dav2d's C in throwaway differential harnesses: 2.45M transform cases, 3.1M
  prediction cases, 0 mismatches): `itx` (every size and type incl. DDT,
  IDTX_INV, WHT and DPCM), `stx`, CCTX, `ipred` (every predictor, edge
  preparation, IBP, DIP, CfL, MHCCP, palette prediction). The square
  transforms agree with `av2_txfm` (the encoder's); unifying them is open.
- Models: 61 new families in `gen_av2_general_cdfs.py` (81 in all); the
  palettes add 9 (90).
- Fuzz: `decode_av2`, ASAN, 10 min, 3 workers, seeded with the dec-fuzz
  corpus plus seeds of the `ai` and `ldp` foreign streams: 24,395
  executions, 0 crashes / timeouts / OOMs.

**Intra block copy** (`feature/av2-intrabc`): `intrabc.rs` is dav2d
`decode_b`'s intrabc branch (predictor-only flag, DRL index, precision, the
vector residual on the `ndvc` models, `morph_pred`), its vector (the list,
the nonzero-predictor rule, whole-sample rounding; dav2d's clip to decoded
areas is `#if 0` and not ported), the bilinear copy of luma and shared-tree
chroma from the frame being decoded (edges repeat the 8x8-rounded frame's),
the block-adaptive scale of luma (`bawp` for a block copy), then the
residual through `reconstruct` with inter transform types
(`coefficients.rs` `inter_luma_type`: every reduced set, long and 16x16
sets). `motion.rs` is the decoder's motion store for the inter group to
extend: `Motion` per 4x4 unit (intra or a block copy; add the inter
variant), dav2d's 64x128 unit ring, the 8x8 above-row backup and
`above_left`, the MV bank's block-copy class (add the others) with its
superblock/unit limits and inter frames' refill, and
`block_copy_candidates` (`dav2d_refmvs_find` for the "none" pair: spatial,
reorder, bank, clip, defaults). Shared additions: `Tile::motion`
(`Option<MotionStore>`, present in inter frames and frames allowing block
copies; intra blocks record `Motion::Intra` and update the bank),
`Tile::window`, `Tile::uniform`, `context::Edge::morph_pred`,
`record_intra_contexts(.., morph_pred)`, `reconstruct_intra` renamed
`reconstruct`; the luma type map is no longer written for skipped residuals
(as dav2d). Kernels: `nc_dsp::av2_dec::mc` (`put_bilinear`, `morph`, held
against dav2d's C over 400,000 random blocks: identical), and
`ipred::derive_alpha(num, den, fallback)` shared by chroma from luma and
`bawp`. Models: 20 families (block copy syntax, the `ndvc` shell classes
per precision, inter transform types), 110 in all with the palettes'. Checked: `block_trace.py`
(now with `Post-mvdiff`, `Post-intrabc_info` and the candidate `mv` lines)
agrees with dav2d over every line ours prints on all ten streams that
stopped at intra block copy (to the end of their first frame, or all ten
frames of crowd `ai`); unfiltered pixels identical on crowd `ai` (10
frames), the three `ldp` key frames (bodycam's with 6 scaled copies),
lossless and filmgrain (`--filmgrain 0`) key frames, and l17.qm1's key
frame (with the quantizer matrices of `feature/av2-palette-qm`). Fuzz:
`decode_av2`, ASAN, 10 min, 3 workers, the dec-fuzz corpus plus seeds of
the `ai`, `ldp` and `ra` foreign streams: 20,329 executions, 0 crashes /
timeouts / OOMs.

**Open in this group, by streams blocked:**
1. Intra block copy: done (above). Not met in the corpus: block copies in
   inter frames beside inter blocks (the store and bank hold no inter
   motion yet), several tiles.
2. Palettes and quantizer matrices: done (`feature/av2-palette-qm`). No
   corpus stream uses palettes; of the three qm1 streams two stop at loop
   restoration units before any frame with matrices, and l17's key frame
   (reached since intra block copy) uses them: its unfiltered key frame is
   identical to dav2d's. Both are held
   against dav2d on avmenc v1.0.0 streams kept outside the repository in
   `$NC_AV2_FOREIGN/streams-extra/`: `screen.pal.q{120,200}.ivf` (a
   synthetic few-colour 192x128 clip, `--tune-content=screen
   --enable-palette=1 --enable-intrabc=0 --enable-restoration=0`,
   all-intra, 3 frames, 83/84 palette blocks with one- and two-sided
   caches) and `crowd.qm.{lo,def}.f3.ivf` (crowd 360p, all-intra, 3 frames,
   `--enable-qm=1 --enable-intrabc=0 --enable-restoration=0`, `lo` with
   `--qm-min=0 --qm-max=6 --qp=160`, `def` at QP 210): `block_trace.py`
   agrees on every line of the first frame (it stops at the loop filters)
   and `tools/dev/av2_foreign/unfiltered.py` (the unfiltered pixel check as
   a script; also runs the corpus) finds all 3 frames of each identical
   before the loop filters (with the matrices switched off, every frame of
   the qm streams differs).
3. Inter transform types: done with intra block copy (`inter_luma_type`;
   the DDT remap `inter_ddt` of true inter blocks is the inter group's).
4. General frames keep no models for later frames: done in step 4
   (`FrameContext::General`; averaging two references' models is still
   rejected).

**What the remaining 21 need, in the order the first errors arrive:**
1. Done for single-reference low-delay streams (above), and any
   signalled primary reference (step 1). Still open in this group:
   references in the future (distances below 1), compound reference
   selection, CDF averaging (`enable_avg_cdf`).
2. Output order: done (step 1). TIP frames (OBU types 13, 14: the
   whole frame is the TIP prediction) are parsed but not decoded.
3. The block layer beyond squares of 8..64 in 64×64 superblocks: 128 and
   256 superblocks, rectangular, extended and uneven four-way partitions,
   separate luma and chroma trees, 4×N blocks: it reaches every context,
   prediction and transform path.
4. Intra tools: edge filter, multiple reference lines, CfL, MHCCP, IBP,
   DIP, palette, intra block copy, DPCM.
5. Transforms: rectangular sizes, the full type sets, secondary transforms,
   cross-chroma transforms, forward skip coding, quantizer matrices.
6. Inter tools: compound with masks and weights, warps, TIP, optical flow
   and MV refinement, BAWP, adaptive MVD and the MV precisions, temporal
   motion fields, the MV bank and DRL reordering, global motion.
7. Loop filters: sub-PU deblocking, CCSO's other modes, loop restoration
   (non-separable and PC Wiener), GDF.
8. Segmentation, delta-LF, several tiles, CDF averaging, film grain.

### In-loop filters (step 4, `feature/av2-lf`, 2026-11-16)

**14 of 30** bit-exact (9 before): the deblocking filter, CDEF and CCSO
made the two `sdp` single pictures exact, GDF the three `ai` streams (10
key frames each); every key frame of the `ldp`, `l5`, `qm1` and `deltaq1`
streams before their first inter frame is exact too, with the loop
restoration filters on the last three. Every remaining stream but the two
segmentation ones now stops at inter blocks.

dav2d runs its filters in 64-row bands behind the block layer; each stage
reads only what the stage before left for the whole frame, so
`general::filters` runs each stage over the whole frame in turn
(`Decoder::decode_general`): deblocking on the superblock-padded planes,
then CDEF and CCSO on the picture, then loop restoration and GDF.
- What the block layer leaves: `filters::FilterMaps` (per 64x64 filter
  block: superblock quantizer, CDEF set, CCSO and GDF flags, restoration
  units; per 4x4 unit: luma residual coded; the deblocking edges),
  filled by `block/loop_filters.rs` after each block (dav2d `decode_b`'s
  mask updates) and `record_qindex` at each superblock's first luma block.
- Deblocking: `filters/edges.rs` is dav2d `lf_mask.c` (outer edges at the
  smaller of the two sides' transform levels through the above/left
  `deblock_luma`/`deblock_chroma` contexts, inner transform edges, the
  H5/V5 partitions, sub-PU edges and their threshold flag; a unit's
  levels as a bit set, the filter takes the highest);
  `filters/deblock.rs` is `db_apply`: thresholds per 64x64 block from the
  quantizer plus the channel offset (shared `deblock::thresholds`),
  averaged across blocks, sub-PU edges scaled by 1/8, p sides on each
  64-row band's top row limited to 6 luma / 2 chroma samples, the bottom
  crop of 32-long edges; filtered by nc-dsp's AV2 edge kernel
  (`Dsp::av2_deblock_line`, the encoder's). Chroma is filtered only when a
  luma direction is (dav2d builds no masks otherwise). Sub-PU levels of
  inter blocks (`subpu_flt_lvl`: TIP, compound refinement) are the inter
  group's: `record_filters` passes `NO_SUB_PU` for intra and block-copy
  blocks.
- CDEF and CCSO: the encoder's picture filters (`cdef::filter_picture`
  now takes a unit selector, `ccso::filter_picture` a flag function),
  with the header mapped by `filters::cdef_params` / `ccso_params` (moved
  from `subset`); CDEF skips 8x8 units without a coded luma residual unless
  the frame filters skipped blocks.
- GDF: `filters/gdf.rs` builds each 64x64 block's window by dav2d's
  stripe rules (`filters/stripes.rs`: stripes of 64 rows starting 8 above
  each band; two deblocked rows beyond a stripe boundary, then repeats;
  the stripe's edge row at the frame's top and bottom; edge columns
  repeat) and calls `nc_dsp::av2_dec::gdf` (`gdf_error`, `gdf_add`, generic
  over the sample type), with dav2d's trained tables
  (`av2_dec/gdf_tables.rs`, generated by
  `tools/codegen/gen_av2_gdf_tables.py DAV2D_SRC --write`); inter frames
  pick the table by their first two references' distance. Held against
  dav2d's C (`gdf_prep_c`, `gdf_add_c` compiled from its source, with the
  window its row pointers read): 12,000 random blocks of 8..64 x 8..64,
  every parameter set and edge combination, 0 mismatches.
- Restoration units: `block/restoration.rs` is `read_sb_restoration`
  (unit types, the per-class luma and per-plane chroma filter banks, the
  four-part tap code), at each superblock (and between the trees of a
  64x64 root); 6 model families (116 in all).
- Restoration filters: `filters/restoration.rs` is `lr_apply`'s stripe
  and column walk (the unit covering each 64-wide column of a stripe's
  band, the last unit of a row or column absorbing a remainder below half
  a unit), with windows built by the stripe rules and, for chroma's
  cross-component part, the co-located luma downsampled by the
  sequence's CfL filter (deblocked rows next to the stripe, the second one
  paired with itself); the kernels are `nc_dsp::av2_dec::wiener`
  (`luma_block`: non-separable Wiener and PC-Wiener; `chroma_sample`;
  `ClassModel` and `skip_counts`: the per-4x4 class from second-derivative
  features and the no-residual flags of the 3x3 blocks around it, dav2d
  `setup_wiener_qval_approx_data` and `wiener_multi`), generic over the
  sample type, with the class and pretrained tables generated by
  `tools/codegen/gen_av2_wiener_tables.py DAV2D_SRC --write`. The block
  layer records which 4x4 units' luma transforms have coefficients
  (`FilterMaps::residual`, dav2d `lr_noskip_mask`). GDF corrects the
  restored luma from the frame before restoration. Held against dav2d's C
  (`ns_wiener_single_y_c`, `ns_wiener_multi_c`, `pc_wiener_c`,
  `wiener_uv_luma_420_c` + `wiener_uv_chroma_c`, compiled from its source
  with the windows their row pointers read): 20,000 random blocks of the
  four kinds, every edge combination, quantizer class and class count, 0
  mismatches. Streams: besides the corpus key frames above,
  `$NC_AV2_FOREIGN/streams-extra/crowd.lr.{ns,pc}.q180.ivf` (avmenc
  v1.0.0, crowd 360p, all-intra, 3 frames, speed 4,
  `--enable-restoration=1` with only non-separable Wiener or only
  PC-Wiener) and `crowd.lr.sw.q120.ivf` (both allowed, QP 120: avmenc
  chose non-separable Wiener on all three planes) are bit-exact.
- Diagnosis: `Decoder::output_invisible_frames` (dav2d
  `--outputinvisible 1`), and `examples/trace_blocks FILE OUT.yuv
  [--filtered] [--invisible]` writes filtered output and hidden frames to
  hold against dav2d.
- Two fixes in the block layer, found once the restoration units let
  `deltaq1` decode further: the all-zero context of a 64x64 piece of a
  larger block uses the whole block's size (dav2d `get_skip_ctx`), and a
  block reconstructed in pieces restores the current position for its
  siblings.

Costs and checks: our own streams' decode (callgrind, `decode_cost`, the
60-frame `own.ivf`): 725.98M instructions at af12e6726, 728.82M here (+0.39%: our
streams' CDEF unit selection now goes through a closure and the shared
deblocking line entry gained a caller; a `#[inline]` hint on
`Dsp::av2_deblock_line` won back half of the deblocking part,
`#[inline(always)]` measured worse).
Encoder output byte-identical (`tools/dev/preset_identity.py`, AV2, 27
streams). Fuzz: `decode_av2`, ASAN, 10 min, 3 workers, the dec-fuzz
corpus: 9,904 executions, 0 crashes / timeouts / OOMs. With the restoration
filters: 728.85M instructions (unchanged); fuzz again 10 min with seeds of
the `crowd.lr` streams added: 5,800 executions, 0 crashes / timeouts /
OOMs.

**Open in this group:**
1. Corpus streams exercise non-separable Wiener (luma frame filters,
   chroma) and the extra streams PC-Wiener; the switchable type and
   multi-class frame filters are covered by the kernel check only until a
   stream codes them.
2. Lossless sides: done with segmentation (below). Several tiles (the
   tile-edge level fix-ups and tile-row restoration rows), frame sizes not
   a multiple of 8.
3. Inherited CDFs: done (general frames keep their final models, counts
   scaled back, `Decoder::initial_models`); a general frame inheriting from
   a subset-decoded frame (or the reverse) is rejected, and so is
   `use_pri_sec_cdf` (averaging two references' models).

### Inter blocks (step 5, `feature/av2-inter`, 2026-11-16, in progress)

**30 of 30** bit-exact (14 before inter blocks; 25 with segmentation from
`feature/av2-seg`; 29 with the inter fixes; 30 with film grain synthesis,
`feature/av2-fg`, 784f9b670). Built:
- Syntax: `block/inter_syntax.rs`, `inter.rs`, the shared `inter_record.rs`,
  per-frame reference values `frame_refs.rs` (TIP flag, single and compound
  references, modes incl. optical-flow ones, adaptive MVD, joint scale,
  compound causal warps, DRL, flexible precision, residuals with derived
  signs (`shell_vector` shared with intra block copy), refine-MV, compound
  blends and weights, block-adaptive weights, inter-intra, warp syntax and
  deltas, the filter); 56 model families (186); the inter contexts in
  `context::Edge` and the superblock-top cache (`AboveCache`, AVM #1091);
  averaged CDFs of two references (`Cdfs::average_with`); CCSO block flags
  reuse (flags kept per slot); the inter DDT remap.
- Motion (`block/motion*`, `motion_resolution.rs`, `general/warp.rs`; the
  refmvs port, see the motion helper's notes below if present).
- Prediction (`block/inter_pred`: `mc.rs` translational and warped MC with
  edge windows, `refine.rs` TIP / optical flow / refine-MV and their chroma,
  `blend.rs` compound blends, implicit masks, block-adaptive weights,
  inter-intra; `kernels.rs` the nc-dsp calls); 4:2:0 chroma blocks covering
  several luma blocks; sub-PU deblocking levels of inter blocks
  (`inter.rs sub_pu_level`); TIP frames (header-only OBUs predicted whole,
  `Tile::tip_superblock`).
Checked: the symbol trace including the `mv`/`warp` lines agrees with dav2d
on the exact streams; pictures before the loop filters identical on every
frame they reach (`unfiltered.py`).
Two fixes found by the corpus: pieces of blocks above 64x64 predict at
their own position (`reconstruction.rs`); a TIP frame passes on the models
it started from, without restarting their adaptation (dav2d `in_cdf`).
Costs: own-stream decode (callgrind, `decode_cost`, `own.ivf`) 729.21M
(728.85M before, +0.05%); landing conformance av2 18/18; encoder output
byte-identical (`preset_identity.py`, AV2, 27 streams).
Fuzz: `decode_av2`, ASAN, 10 min, 3 workers, the dec-fuzz corpus (with the
`ldp`/`ra` seeds, 1,180 inputs): 1,796 executions, 0 crashes / OOMs; two
inputs over the 10 s ASAN timeout (13-16 s ASAN, 0.5 s each in a release
replay: slow, not hung; kept in `~/nanocodec-data/work/av2-inter/fuzz/artifacts`).
Helpers' notes and harnesses: motion `~/nanocodec-data/work/av2-inter-motion/`
(`mt.py` motion-line trace compare, warp harness 30,000 cases 0 mismatches),
kernels `~/nanocodec-data/work/av2-inter-mc/harness` (1.16M checks 0
mismatches), TIP vector debug dav2d `~/nanocodec-data/work/av2-inter/dav2d-dbg`
(`TIPDBG=1`).
Open: several tiles (motion store per tile), averaged CDFs of several tiles
(`avg_cdf_type`), bridge frames, scaled references; no corpus stream has
them.

`block/segmentation.rs` is dav2d `decode_b`'s segment id (before the
skip flag when a segment skips or forces global motion, else after it;
from the primary reference's map without a map update or with temporal
prediction, `seg_pred` contexts per unit; otherwise a difference from the
above/left/above-left prediction, `neg_deinterleave`, the extended
alphabet's upper eight), and `SegmentMaps`: a segment per luma 4x4 unit
(predicted from by later frames: `SlotData::segments`, the reference's own
map when a frame does not update it, dav2d `refs[].segmap`) and per chroma
4x4 unit (the chroma filters), held in `FilterMaps::segments`. A block's
segment (`Tile::segment`) picks its dequantizers (`Tile::dequantizer`,
per segment at each superblock quantizer, dav2d `init_quant_tables`) and
its lossless flag (`Tile::lossless`). A skipping segment forces
`skip_txfm`; skipping or global-motion segments turn off skip mode and
compound, and force reference 0 with GLOBALMV (`inter_syntax.rs`, not met
in the corpus: both streams code quantizer deltas only). Models: 4
families (`seg_pred`, `seg_id_ext`, `seg_id`, `seg_id_upper`; 190 in all).

Filters: deblocking thresholds per filter block and segment
(`segment_qindex`, dav2d `setup_thr_sb_seg`), a lossless side left as it
is (`Dsp::av2_deblock_edge_keeping`: the ramps with that side's steps
zeroed); CCSO skips lossless units; CDEF (whole 8x8 luma units),
restoration and GDF read only copies made before them, so
`filters::keep_lossless` puts lossless units back from that copy
afterwards, which equals dav2d skipping them.

### Inter kernels (feature/av2-inter-mc, 2026-11-16)

Scalar ports of dav2d's (237229e) inter prediction kernels for the general
decoder's block layer, in `crates/nc-dsp/src/av2_dec/`, every one generic
over the sample type (`T: Sample` + `BitDepth`; dav2d's 8-bit intermediate
bits 4 and `PREP_BIAS` 0, `14 - depth` and 8192 above: `mc::Precision`).
Contract as dav2d's with pointer + stride become slice + offset + stride;
compound buffers (`int16_t *tmp`) and masks are contiguous, stride `w`.

| Rust (`nc_dsp::av2_dec::…`) | dav2d |
| --- | --- |
| `mc_8tap::{put_8tap, prep_8tap}` (`InterpFilter` = dav2d `Dav2dFilterMode`, `from_index(u8)`: regular/smooth/sharp with the 4-tap variants for sides ≤ 4, and bilinear, which goes to the `mc` kernels) | `mc[filter]`, `mct[filter]`: `put_8tap_*_c`, `prep_8tap_*_c`, `put_bilin_c`, `prep_bilin_c` |
| `mc_8tap::{ext_warp4x4, ext_warp4x4t}` | `ext_warp4x4_c`, `ext_warp4x4t_c` |
| `mc::{put_bilinear_at, prep_bilinear}` (`put_bilinear` stays the u8 wrapper; height 24 allowed) | `put_bilin_c`, `prep_bilin_c` |
| `compound::{avg, w_avg, mask, blend}` | `avg_c`, `w_avg_c`, `mask_c`, `blend_c` |
| `compound::w_mask` (`MaskLayout` 444/422/420, `sign`) | `w_mask_{444,422,420}_c` |
| `warp::{warp_affine_8x8, warp_affine_8x8t}` (`Shear` = `u.abcd`) | `warp_affine_8x8_c`, `warp_affine_8x8t_c` |
| `nc_dsp::emulate_edges` (existing, shared; same output) | `emu_edge_c` |
| `opfl::{sad_refine_mv, opfl_refine_mv, sad8x8}`, `OpflOffset`, `OpflRegressionData` | `sad_refine_mv_c`, `opfl_refine_mv_c`, `sad8x8_c` |
| `bacp::bacp_mask` | `bacp.c` `bacp_mask_c` |
| `wedge::InterMasks` (`wedge`, `wedge_tmvp`, `interintra`), `WEDGE_TYPES` | `wedge.c` / `wedge.h` `WEDGE_MASK`, `WEDGE_TMVP`, `II_MASK` |

Sharing: the interpolation taps are the shared AV1 tables of `crate::mc`
halved at compile time (dav2d's `dav2d_mc_subpel_filters` equals libaom's
taps / 2); the inter-intra masks are AV1's `av1_interintra_smooth_mask`;
`emu_edge` is `emulate_edges`. The warp tables (`dav2d_ext_warp_filter`,
the 449-phase `dav2d_mc_warp_filter`) are generated into
`av2_dec/mc_tables.rs` by `tools/codegen/gen_av2_mc_tables.py DAV2D_SRC
--write`. `InterMasks` is built once by the decoder (`InterMasks::new()`,
about 1.6 MB, no global state, as `Av1WedgeMasks`). Callers: wedge masks
take the luma block size and the layout (dav2d `WEDGE_MASK(bs, …, ss)`);
inter-intra masks the plane block size (`II_MASK(ss_bs, …)`).

Check: a differential harness outside the repo
(`~/nanocodec-data/work/av2-inter-mc/harness`: `c/` compiles dav2d's
`mc_tmpl.c` at BITDEPTH 8 and 16 through a shim exporting the static
`*_c` functions, plus `tables.c`, `wedge.c`, `warpmv.c`, `bacp.c`, asserts
on; a Rust binary links it and the worktree's nc-dsp) runs every kernel on
the same random inputs: 20,000 blocks per kernel at each of 8, 10 and 12
bits (every allowed w×h, filter, phase 0..15 or 0..63, weight 0..16, mask
0..64 incl. 0/64, sign, layout; sources uniform, all-extreme or smooth;
compound inputs over dav2d's documented output intervals; warp matrices
drawn around identity that pass `dav2d_get_shear_params` as affine, with
the recon's `mx`/`my` derivation; mirrored-shift predictions for the SAD
search), BACP 20,000 blocks, and every wedge (16 sizes × 68 × 3 layouts +
temporal summaries) and inter-intra mask exhaustively: 1,164,452 checks,
**0 mismatches**. A fault injected into the C call (wrong filter, swapped
predictions) is caught. In-repo: fixed cases captured from the C in each
module's tests (`cargo test -p nanocodec-dsp --lib av2_dec`).

Left out: no SIMD (`morph` stays u8-only, unchanged). The `_scaled`
variants came later (`mc_scaled`, below).

### References of another size (2026-11-27)
A reference whose frame size differs from the frame's (avmenc
`--resize-mode`, at most twice its size and at least a sixteenth) is read
through its scale (`frame_refs::ReferenceScale`, dav2d `svc`): translational
prediction steps through it with nc-dsp's `av2_dec::mc_scaled` (dav2d
`put/prep_8tap_scaled_c`, `*_bilin_scaled_c`; scalar), and warps go through
the scaled extended warp (`ext_warp_scaled`). As dav2d, such references
turn off global warp, optical flow, MV refinement, BAWP and the implicit
masked blend (syntax and reconstruction), and their motion fields and
segment maps are used only when their 8-rounded size matches. Streams: the
four avmenc `resize1`/`resize2` streams and dav2d's `resize-mode2`,
`resize9` and 10-bit `resize9-fwdkf` vectors. `compare.py` now hashes
dav2d's per-frame files (frames change size) and checks avmdec by its MD5
of all frames.
### Inter motion (step 5, motion part, `feature/av2-inter-motion`, 2026-11-16)

Everything between "the inter syntax is parsed" and "final vectors and warp
models are known and recorded", ported from dav2d (`refmvs.c` whole minus
threading, `warpmv.c`, `decode.c` `recon_b`'s motion block, `derive_warpmv`,
`extend_warpmv`, the `splat_*` functions, `env.h` helpers):
- `general/warp.rs`: `WarpModel` (dav2d `Dav2dWarpedMotionParams`: kind,
  matrix, shear, affine), `shear`/`finish` (`get_shear_params` +
  `warp_type`), `set_translation` (`set_affine_mv2d`), `fit`
  (`find_affine_int`), `resolve_divisor` (also used by global motion
  rescaling now), `model_vector` (`get_warpmv_2d`), `global_vector`
  (`get_gmv_2d`).
- `block/motion.rs` (`MotionStore`, one store for block copies and inter):
  `MotionUnit` is dav2d `refmvs_block` (vectors, pair, size, global/warp
  flags, cwp, position, warp vectors and matrix); dav2d's write footprint
  (bottom row, right three columns); `record_intra`, `record_block_copy`,
  `record_inter` (all splats incl. warp, compound warp and wedge splits of
  the temporal field), `add_to_bank`, `add_warp`, `update_temporal`,
  `tip_vector`/`tip_scaled`, `reference_flip`, `global_warp`.
  Sub-modules: `vector` (`Mv`, `RefPair`, temporal/quantized vectors,
  projections), `bank` (9-class MV bank, warp bank), `candidates`
  (`MotionStore::find` = `dav2d_refmvs_find`: temporal, spatial incl. TIP,
  trajectory and cross-reference derived candidates, DRL reorder, bank,
  clip, global and extra candidates, warp corner/neighbour/bank/global/
  default models, block copy defaults), `frame` (`FrameMotion` =
  `refmvs_frame` + `dav2d_refmvs_init_frame`: per-rank sign and distance,
  ref flip, TIP factors, the projection ("mfmv") list, `gmv_warp_allowed`,
  the frame's own `TemporalField`), `temporal` (`FrameMotion::load` =
  `load_tmvs` + `load_tmvs_refs_c`, trajectories and their maps,
  `check_traj_intersect`, gap filling), `tip` (TIP projection, hole fill,
  smoothing). The projected field is kept whole-frame (dav2d's
  frame-threading layout, equivalent to its single-thread one).
- `block/motion_resolution.rs`: `Tile::resolve_motion(depth, record,
  &mut inter, wedge_mask) -> ResolvedMotion { mv, warp }` (called from
  `inter.rs`), with dav2d's `find_mv_refs`/`mv[`/`warp[`/`final 2dmv`/
  warp-matrix trace lines; `block/warp_motion.rs`: causal and extended
  warps.
- Decoder plumbing: `decode_tile` takes each rank's `ReferenceMotion`
  (orders, its references' orders and count, its `TemporalField` when of
  the frame's size) and returns the frame's `motion_field`, kept in
  `SlotData::motion_field` (`Decoder::reference_motion`).

Checks: `~/nanocodec-data/work/av2-inter-motion/mt.py STREAM...` (the
coordinator's trace compare with the motion line kinds added;
`TRACE_BLOCKS` = this build's `examples/trace_blocks`) agrees with dav2d on
every line ours prints on all 22 inter streams up to where each stops
(averaged CDFs, TIP frames, CCSO reuse, segment ids, wedge masks), e.g.
crowd/pan `ldp` 48,567/46,304 lines, bodycam `ra` all 29,108, `qm1`
128x96 51,159. `warp_harness/` there: dav2d's `warpmv.c` compiled from
source against `general::warp` on 30,000 random cases (shear, translation,
least-squares fit): 0 mismatches. A dav2d copy printing the causal warp
samples (`dav2d-src/`, `WPTS` lines) found the one fit-input bug.

Open: wedge compounds need the luma wedge mask passed to `resolve_motion`
(it derives dav2d `WEDGE_TMVP` itself; without a mask and with a kept
temporal field it is `Unsupported`); multiple tiles (the store is per
tile, the frame part would be shared); TIP frame mode 2 drives `load` per
superblock row through `start_row` but its block reconstruction is the
prediction's.

### Film grain (`feature/av2-fg`, 2026-11-16)

Output only: `general::film_grain` parses FGM OBUs (type 23, dav2d
`parse_fgm_hdr`: up to 8 models by id, 4:2:0 only) into the decoder's
transactional state (`State::grain_models`, cleared by a new sequence
header, restored when a unit fails). A shown frame's `film_grain.{id,seed}`
becomes an `OutputGrain` carried by its output-queue entry and its slot
(for a later implicit output); a show-existing frame uses its own header's
grain, not the frame's (dav2d `obu.c` ~2985). `Decoder::next_output` lays
the grain over a fresh workspace picture; references never see it. A model
id no FGM OBU set is rejected (dav2d silently skips grain on a frame and
dereferences null on a show-existing frame).

Synthesis is AV1's, shared (`nc_dsp::av1_film_grain`,
`Dsp::av2_add_film_grain`, 8-bit with the ISA row kernels): only the block
layout differs (`GrainBlocks::Av2 { large }`: 16x16 or 32x32 blocks, two
9-bit offsets scaled by `(3 - block_size)` with three 16-bit draws
discarded after each, stripe seeds counted in 16-row units). AV2 allows 14
chroma points, so `Av1FilmGrainParams`'s chroma arrays hold 14 (AV1 fills
at most 10); `mc_identity` clips restricted-range chroma to 235 as AVM
does (dav2d ignores it). AV1's output is unchanged (checkasm
`film_grain_matches_libaom`).

Checked: 30 of 30 foreign streams bit-exact at this head;
`avm-v15.0.0-hm.64x64.l5.filmgrain.obu` bit-exact (5 of 5
frames) with avmdec and dav2d. A throwaway differential harness (outside
the repository) links dav2d 237229e's HAVE_ASM=0 `libdav2d.a`
(`dav2d_apply_grain_8bpc`) through a small C driver and compares
`av2_add_film_grain` on every ISA tier: random parameters (all point
counts, chroma from luma, AR lag 0-3 with 5-8-bit coefficients, every
shift, overlap, clip, both block sizes), odd and even sizes up to 300x200,
8-bit 4:2:0; 20 000 cases (9 929 with 16x16 blocks, 10 071 with 32x32),
scalar and AVX2: 0 mismatches. `mc_identity` is not covered by it (dav2d
lacks it).

## MV bank and DRL 3 at the Default (unused-tools, 2026-11-21)

The Default takes Slow's reference MV bank (`av2.ref_mv_bank` 1) and a four-entry DRL
(`av2.max_drl_bits` 3; Slow has 5). Found by the unused-tools review
(`docs/analysis/unused-tools-2026-11-21.md`). Anchor build 1ea4bd5b, candidate 5a2964f3.

- Fixed QP (draw fixedqp-2026-11-21, 24 clips): J -1.7 % [-2.4, -1.2] (bank alone -0.9 %,
  DRL 3 alone -0.8 %); P instructions +4.8 %.
- Whole encode (the main chart's three timing commands, callgrind): +4.6 %.
- Pool screen, k 0.1, dCPU 4.6: L1 -0.56 % [-1.16, +0.08], L2 -0.42 % [-0.88, -0.04],
  L3 (108 clips, single point) -1.00 % [-1.26, -0.74] BETTER.
- Final-check (600 f, keys every 10 s, ladder, 34 clips): J -0.68 % [-1.09, -0.54] BETTER,
  no guard; every class better except drone (+0.6 %, one clip family); worst-1 % luma
  bodycam +3.8 % (balanced +0.3 %), key quality -0.01 / -0.02 dB.
- `preset_identity`: 297/306 identical, only AV2 Default changes; AV2 Fast and Faster pin
  0 / 1 (screened separately below), Slow sets its own values. `static_recovery` 13/13;
  landing conformance AV2 23/23 bit-exact.
- AV2 Fast and Faster (k 0.6, the same pair against each rung, dCPU from the chart timing
  commands): Fast L1 +0.95 % [+0.56, +1.33] at +4.7 % (quality alone about -1.9 %), Faster
  L1 +2.07 % [+1.67, +2.50] at +5.5 % (about -1.2 %): WORSE, both keep the pins. A cheaper
  form (DRL 2, or the bank alone at +0.7 % P instructions) is the next thing to try there.

## AV2 Fast speed, stage by stage (branch `av2-fast-speed`, 2026-11-13)

Goal (coordinator): AV2 Fast -15% Jetson cycles / x86 instructions at
<= +1% J, off HEVC Default's shadow and to >= 1.5x Default/Fast. Scripts and
data `~/nanocodec-data/work/av2-fast-speed/` (`cg.sh`/`cg3.sh` callgrind of
the chart's three timing clips bodycam_bc1 / lowlight_city_night /
crowd_mot17_09, 720p CBR 600, 1 s buffer, one key; `incl.py`, `selfp.py`,
`stages.py`: P frame = (60 f - key-only run) / 59; `scr.sh` pool screens;
`longgop.sh`, `longguard.py`; Jetson `~/nanocodec-data/work/av2-fast-speed/`
`jbins.py` (150 f, 3 rounds, core 3) and `prof.sh` (pcsample)).

**Stage table at f763673c** (x86 instructions, M per P frame, mean of the
three clips; inclusive, so rows overlap):

| P frame | AV2 Fast | AV2 Default | AV1 Fast | HEVC Default |
|---|---|---|---|---|
| total | 95.3 | 139 | 59.6 | 91.8 |
| analysis (shared) | 6.5 | 6.5 | 6.5 | 6.5 |
| planner | 4.4 | 4.1 | 3.4 | 4.9 |
| inter mode decision (engine) | 13.0 | 15.9 | 10.7 | 24.4 |
| block coding | 47.1 | 76.3 | 20.8 | 40.8 |
| of it, AV2 coefficient pricing + writing | 12.5 | 14.5 | | |
| loop filters | 14.9 | 22.6 | 10.5 | 5.8 |
| key frame (M, once per 150 f) | 1469 | 1534 | 419 | 733 |
| per frame at 150 f, one key | 104.4 | 148.7 | 62.0 | 96.0 |

Against HEVC Default, AV2 Fast spends less on mode decision (-11) and
more on block coding (+6), loop filters (+9: deblock 6.0, CDEF 8.5) and the
key frame (2x, ~5 M per frame at 150 f). Blocks (AV2 Fast, per P frame):
755-1076 inter blocks, 6-13% settled by `skip_estimate`; of the rest about
half quantize to nothing (516 / 970 on crowd), ~5% are coded but lose to
skip by RD (cost ratio < 1.1), the rest are coded. Lowlight codes dense
residuals: its split-layout competitions price ~262 codings per frame at
~44 K instructions each (10% of its run).

Jetson (pcsample, bodycam / crowd, 60 f): `forward32` 4.5 / 2.4%, CDEF
`block8_interior` 4.1 / 4.0% (+ `find_dir` 1.7, `block4_interior` 1.7 / 1.3),
deblock `av2_chunk` 3.5 / 4.3% + `filter_picture` 1.9 / 2.1%, variance
kernels (`variance::<32/16/64>`, `variance_w8`) ~7%, the FrozenPricer walk
2.4%, libc memcpy (shown as `strerrordesc_np`) 5.3% (input read 1.1%,
`encode_inter` 1.2%, `CdefSource::fill_rows_to` 1.0%, `copy_from` 0.7%),
input `read` 2.8-3.4%. Every hot kernel has a NEON version; none is
missing.

**Landed / adopted** (x86 instructions vs f763673c, 60 f; Jetson time 150 f):

| change | x86 | Jetson | J |
|---|---|---|---|
| exact: skip syntax priced only once a coding competes with it (3e7af662) | -0.5% (Default too) | ~-1% (within noise) | identical streams (12 AV2 settings) |
| `av2.deblock_chroma` 0 in AV2 Fast (ff0bd0fa) | -2.8% | -2.7% | L2+L3 -1.14% [-1.49, -0.81] BETTER at k 0.6 |
| `av2.cdef_check_row_period` 16 in AV2 Fast (model CDEF's per-plane check on 1/16 of the unit rows, not 1/4) | -1.4% | -1.6% | L2 quality 0.0%; L2+L3 -0.95% [-1.16, -0.76] BETTER at k 0.6 (dCPU -1.3) |
| all three together | about -4.6% (sum) | -5.7% (measured, 3 rounds) | |

Chart refresh at a566db89 (`chart_refresh.py`): AV2 Fast -46.5% @ 42.0 /
107.4 fps -> **-46.2% @ 44.1 / 125.4 fps** (Jetson / x86; BD-PSNR-YUV
-49.6 -> -48.4, BD-VMAF -51.2 -> -51.8). Now on the x86 Pareto front
(HEVC Default -49.3% @ 121.0); on the Jetson still behind HEVC Default
(51.0 fps). Separation Default / Fast: Jetson 31.5 / 44.1 = 1.40x (was
1.33x), x86 1.47x (x86 fps moved more than the -4.6% instructions: loaded
session). x86 instructions per frame at 150 f (estimate from the cuts):
104.4 -> ~99.6 M; Default / Fast 1.42x -> ~1.48x.

**What remains** (none of it exact; ranked by size):
- Key frame 2x HEVC Default's (9.4% of a 150-frame run): milder key
  levers for the tuner (tuning.md).
- Split-layout pricing on dense residuals (lowlight: ~44 K instructions per
  priced coding, 10% of the run): a cheaper layout decision (rate from
  `LevelStats`) needs a screen; up to `av2.p_tx_split` 0's -3.7%.
- Kernels (Astra, below): NEON `forward32` (4.5% bodycam), deblock
  `av2_chunk` vertical gathers (3.5-4.3%), CDEF (shared with AV1), the
  dot-product variance kernels (~7% together).

Luma-only deblocking: PSNR-YUV +2.0%, VMAF v1 -1.4%, MS-SSIM 0.0%, no
guard (L2). Long single-key runs (600 / 300 f, Fast with vs without):
luma identical; chroma crowd -0.3..-0.4 dB and pan -0.4..-0.6 dB flat, but
bodycam_airport (fine quantizer) -0.67 / -0.93 / -1.25 dB U/V per 200
frames (YUV -0.32 dB at the end): chroma loses more the longer the chain on
that clip. Non-base frames only (`nonbase.av2.deblock_chroma` 0) keeps
70% of that airport loss, so it is not the fix. The calibrated long guard
(tune_pool, crowd / pan / static, 720 f, chroma on vs off) passes: J
-0.56% for keeping chroma deblocking, z at most +0.8, no guard.

**Tried and dropped:**
- Key-frame cut (DC only, one chroma candidate, one RD candidate,
  `planner.intra_min_log2` 4): key -46% (x86 -4.3% per frame at 150 f), but
  L2 quality +2.0%, static +3.8 / drone +3.4 class guards, worst-1% VMAF
  +4.3: WORSE. Milder key levers sized for the tuner (key-only x86):
  `av2.intra_rd_candidates` 1 -17%, `planner.intra_min_log2` 4 -24% (with
  the cut), `av2.intra_modes` 0 -27%, `av2.intra_tx_types` 0 -11% more.
  `intra_modes` 1 and 2 cost more than 3 (+14%, +25%).
- No RD skip decision (code every block whose trial keeps a level, as AV1
  Fast; prototype `rdskip-lever.patch`): -1.1% x86, L1 quality +1.44%,
  drone class guard. The RD skip choice is worth keeping.
- Engine luma SSE reused for the cached exact prediction (exact,
  `sse-reuse.patch`): -0.06% (few cache hits in Fast).

## AV2 Fast against AV1 Fast (vvc-enc-speed, 2026-11-13)

x86 callgrind, crowd_mot17_09 720p CBR 600, P frames: AV2 Fast 90.8 M vs AV1 Fast 58.5 M.
The block coding is the excess (`encode_inter` 36.9 vs AV1's `code_block` 20.6): residual
trials written through the entropy writer (1424 trial writes for 1098 blocks), each
plane's trial quantisation, prediction stores and buffer clears spread over many small
items; deblocking 6.9 (AV1 Fast runs none: `av2.deblock` is a lever); CDEF and the
engine's inter decision cost the same. Landed (exact, streams identical on 12 Default /
Fast clip-mode pairs): the residual trials of one inter block omit its motion signalling,
which every trial shares (`MotionSyntax`): tune cost P -0.3% on both presets; frozen
estimates already made those symbols cheap. Second (exact, AV1 and AV2): the
pre-transform skip's zero test (8x8 variances over the whole block, 2.7 M per P frame)
ran for every inter block, also those `av2.skip_estimate` settles as skipped, and
whether or not it could change the score: it now runs only before the residual trials and
only where it decides (`nc_encoder::pre_tx_skips`): tune cost P AV2 Fast -2.6%
(60.74 -> 59.19 M), AV1 Default -0.9%, AV1 Fast -0.2%, AV2 Default 0 (no pre-transform
skip). The rest is lever values (tuning.md).

## Gap to our AV1 by stage (branch `av2-gap`, 2026-11-10/11)

Scripts and results: `~/nanocodec-data/work/av2-gap/` (`tools/fqp.py` one
point with per-frame bits and per-plane SSE, recon through a FIFO;
`tools/batch.py` job lists; `tools/ana.py` per-plane BD between result tags;
`tools/planes.py` per-plane BD of cached board points; `board.sh`).

**Board at a654b8de** (VAL 11, full gate, AV2 cascade in;
`reports/realboard-2026-11-10-2109.md`): J_real **-3.9%** vs our AV1 (full
-3.3 / low -4.4). Per class J full: bodycam -9.0, crowd -0.9, lowlight
**+1.7**, pan -1.2, static -7.2. PSNR-YUV -2.0% (crowd +5.3, lowlight +5.8,
pan +2.6), NEG -3.3%, MS-SSIM -4.6%.

**Stage split.**
- *Luma vs chroma on the board points* (BD vs total rate): luma is level or
  better everywhere but `lowlight_pp22_049` (+2.9%): crowd -4.8%, pan
  -4.2%, static -8.2%, lowlight +1.6%. Chroma is +72% / +42% / +37% / +9%
  (crowd / lowlight / pan / static). The PSNR-YUV loss is chroma.
- *Chroma is allocation, not efficiency.* Fixed QP (AV2 q140 / AV1 q160,
  flat, 60 f, 5 clips) sweeping chroma_delta_q: a chroma dB costs about the
  same total bits in both (AV1 66-129 kbps/dB, AV2 75-95). AV2 at -16 sits
  1.0-1.3 dB below AV1 at -32 (the "matched" step); AV2 -28 matches AV1's
  chroma at AV1's rate. AV2's P rounding 32/128 vs AV1's 48 is part of it
  (`av2.inter_rounding_q7` 48: YUV -2.5%, Y +2.0% at fixed QP). Handed to the
  chroma-policy agent; no AV2-only chroma change.
- *Loop filters* are worth the same in both (deblock off: AV2 Y +4.1%, AV1
  +5.2%). CDEF off: AV2 +39%. `cdef_search_row_period` 1: -1.4% (CPU, see
  above).
- *Residual coding*: no luma lever. Trellis λ 0.6 -0.2%, trim off +0.8%, λ
  0.10 -1.4% Y / +2.1% YUV, DRL 2 -0.2%, `inter_tx_types` 1 -1.9% (all on
  `static_cam29`, -6.4%; +7.1% x86 instructions, +3.8% with
  `inter_tx_min_nonzero` 8: not worth it at k 0.1).
- *Decisions*: the planner. AV2 alone keeps `planner.depth_removal_min_quantizer`
  0 (removal at every quantizer); AV1 0.8, HEVC 0.86, VVC 0.8. At fixed QP
  (q126-168, 4 moving/noisy clips) 0.8 gives Y -9.7% (crowd -5.5,
  lowlight_bdd -11.8, pan_bdd -7.6, cam29 -14.0) for +0.8..1.3% x86
  instructions, Jetson cycles level. It is also the whole lowlight luma loss:
  `lowlight_pp22_049` CBR 508 kbps Y 41.00 -> 41.45 dB (AV1 41.20); at fixed
  QP AV2's P-frame luma there is already 3.1% better than AV1's.
- AVM (`avmenc --cpu-used=9 --lag-in-frames=0`) wrote no frame of 720p in 5
  minutes: not usable as a real-time reference.

**Depth-removal gate: not adopted (VAL guard).** J_real k 0.1, dCPU +0.3:

| candidate | TRAIN | VAL |
|---|---|---|
| gate 0.8 | +0.2% WORSE (full -1.0 / low +1.3; texture low +7.1 guard) | - |
| gate 0.6 | -0.4% WORSE (texture low +3.6 guard; lowlight -3.4 full) | - |
| gate 0.5 | **-0.5% BETTER** (full -0.8 / low -0.1, no clip worse) | val-proxy-5 **+0.6% WORSE**: bodycam_airport +4.0 / +4.3 (class guard), homes390 +1.2, lowlight -3.2, crowd -2.2 |
| gate 0.8 + `planner.leaf_bits` 4 | proxy-6 -0.4% (stopped) | - |
| gate 0.5 + still-leaf bits 6 (prototype) | proxy-6 +0.3% (cam22 +1.1, crowd_mot20_02 +0.9) | - |
| AV1-step relative quantizer + gate 0.8 | proxy-4 -0.2% (low +0.6; stopped) | - |

Why it trades clips: small blocks pay at fine quantizers on noisy and
detailed moving content, and lose on easy or still content whose leaves
would be skipped anyway (airport at q84-120: gate +4.3% Y at fixed QP;
homes390 at q126-168 +8.9%, yet -8.2% at q84-120) and on fine texture at low
rates (texture_aerial3200 600 kbps, q~135: -0.26 dB). Neither the quantizer
nor a per-superblock motion-error ratio (texture 0.14-0.20 √λ vs lowlight
0.03) separates them: the ratio also trips on lowlight at 508 kbps.
Leads, all unbuilt: a per-leaf cost of AV2's skipped-block syntax that the
planner can see (charging a fixed 6 bits to still leaves fixed airport and
homes390 at fixed QP but cost cam22 at CBR); a split decision checked by
actual block RD on the 16x16 level only where the SB is not still.
Patches: `work/av2-gap/wip-depth-removal-still-leaf.patch` (AV2 default 0.5,
Fast pinned 0, still-leaf prototype), `wip-relq-mapping.patch`
(`transform::av1_equivalent_qindex`, a quadratic in log2 step fitted to
AV1's `ac_qlookup`, max error 3.6 qindex; alone +0.4% at fixed QP because
the split bias and SVT weighting were tuned on the raw scale).

### Per-leaf cost for the planner, then the gate again (2026-11-11)

AV2 reported no per-leaf cost to the planner (as AV1 before 6e20dae5).
Built and **landed alone in 36765963** (the gate stays 0; TRAIN -0.5%, VAL +0.0% with no guard, -0.5% instructions; AV2 Fast takes it too):
`BlockCoder::cheapest_leaf_bits` = `is_inter` 1 + `skip_txfm` 1 (non-skip-
mode contexts) + `mv_refs::cheapest_reuse_bits` (GLOBALMV, or NEARMV with
DRL 0), each at its cheapest context under the live CDFs, returned by
`planner_leaf_bits`. x86 callgrind (crowd_mot17_09 CBR 600, 31 f) -0.5%.
J_real k 0.1 against a654b8de:

| candidate | TRAIN | VAL |
|---|---|---|
| leaf cost alone | **-0.5% BETTER** (full -0.3 / low -0.7, bodycam -1.3/-1.6) | val-proxy-5 -0.5%; all 11: **+0.0% WORSE** (static +1.5, lowlight +0.5, crowd +0.4; pan -0.7) |
| leaf cost + gate 0.8 | -0.5% WORSE (texture low +5.8 guard; proxy-6 -1.6) | - |
| leaf cost + gate 0.5 | **-0.8% BETTER** (full -1.0 / low -0.7, every class better, pulse -0.08 dB) | val-proxy-5 **-0.2% WORSE**: bodycam_airport +3.8 / +4.0 (guard); pan -2.6, lowlight -2.5, crowd -1.7 |

The leaf cost fixes homes390 (fixed QP with gate 0.8: +8.9% -> -1.8%)
but not bodycam_airport. Airport sits at very fine quantizers on every rung
(P qindex 73-110 at 600-150 kbps) and loses 0.06-0.09 dB Y with the gate at
each, with or without the leaf cost; keeping removal on superblocks with a
small 32x32 motion error (SAD per sample < 0.25 or 0.4; airport's median is
0.14, lowlight's 0.42) did not help, so the loss is in its moving
superblocks. Meanwhile lowlight_pp22_049 gains +0.70 dB Y at 1015 kbps from
the gate (q ~105). Neither the quantizer nor the motion statistics the
planner has separate the two. The remaining lead is what the planner does
not price: four children reuse no vector of their parent, so each would pay
a NEWMV in real coding, while the leaf cost assumes the cheapest reuse.

On AV2 Fast (fast-catchup, k 0.6, 36765963 vs its parent, both AV2 `fast`):
staged TRAIN **WORSE, J_real +0.3%** (quality -0.1% full / -0.3% low, no
guard); the cost is CPU, not quality: x86 tune cost +0.8% (fixed QP; the
-0.5% above was CBR 600), Jetson instructions +1.1% / +1.9%, cycles +0.5% /
+1.0% (crowd / bodycam, CBR 300). A marginal loss, so it stays on (one
backend path); if AV2 Fast needs the CPU back, gate it per preset.

### Depth removal scale (branch `av2-ahead`, 2026-11-11)

Chart5 per clip, AV2 vs AV1 Default (paired, BD %, PSNR-YUV / VMAF v1 /
MS-SSIM): AV2 wins MS-SSIM on 10 of 11 VAL clips but loses PSNR-YUV and
VMAF on crowd (+4.7/+6.6, +8.6/+10.4), pan_bdd (+10.2/+8.0), lowlight
PSNR-YUV (+5.4, +9.2) and homes390 VMAF (+24.1, low rungs).

Landed: `planner.depth_removal_qp_scale` 1 (engine 2) in the AV2 Default;
AV2 Fast pins 2. SVT's thresholds scale with the headroom below the top
quantizer; on AV2's qindex scale that headroom is larger than AV1's at
the same step, so removal fired too often. J_real k 0.1 vs 2:

| stage | J_real | PSNR-YUV | VMAF v1 | MS-SSIM | notes |
|---|---|---|---|---|---|
| proxy-6 | -0.8% | | | | ambiguous |
| TRAIN 18 | **-0.7% BETTER** (full -0.9 / low -0.5) | -1.2% | -1.2% | -0.3% | crowd -2.0, lowlight -1.9; worst clip static_meva_hospital +1.2/+1.9 |
| VAL 11 (full gate) | **-1.2%** (full -1.4 / low -0.9), no guard | -1.4% | -2.5% | -0.3% | worst static_london_bus +1.9/+1.5; airport -1.1/-1.3 |

x86 callgrind 31 f CBR 600: crowd +0.59%, bodycam_bc1 +0.38%, static_cam22
-0.86%. Long GOP (one key, 600 f, Y per 200 f): long_crowd_mot20_02 300
kbps +0.07/+0.05/+0.04 dB; long_static_chirla 150 kbps +0.01/-0.14/+0.03.

Probes (proxy-4 60 f, J_real; "VAL4" = airport, lowlight_pp22_049,
homes390, crowd_mot20_06 at 150 f; both vs the Default):
- the gate `depth_removal_min_quantizer` 1 (removal off): proxy-4 -1.5%,
  VAL4 -0.4% with the static guard (homes390 MS-SSIM +7.7%, low +3.9);
  0.7 and 0.8 are the same streams on VAL4 (no rung reaches qindex 179).
- scale 0.5: proxy-4 -1.3%, VAL4 -1.3% (airport worst-1% VMAF +10%);
  0.25: VAL4 -0.4%. Scale 1 is the safe middle.
- a per-child new-vector charge in the planner (children whose vector
  differs from the parent's pay N extra bits; prototype, removed): with
  the gate off, 6 bits -0.1%, 12 bits +1.6%; alone 8 bits +1.6%. The AV2
  planner under-splits, it does not over-split.
- `av2.lambda_per_step_squared` 0.115: proxy-4 -0.6%, VAL4 +0.6% (homes390
  +6.0/+5.2, the static guard again); with the gate off +0.2%.
- no gain: `av2.coeff_trim` 0 (+1.3%, VMAF v1 worse too), inter rounding
  48 (-0.3%, worst-1% Y guard), `decision.intra_directional` 1 (+0.5%; with
  `p_intra_modes` 3 +0.5%), `decision.intra_test_dc` 0 (+0.1%),
  `chroma_delta_gap_slope` 0 (+2.4%, pan guard), trellis λ 0.8 (+0.8%).
- CPU arms (quality only): `decision.refine_cheap_vector` 0 +0.4%,
  `decision.exact_rank_margin` 1.1 +0.1%.

### Chroma rounding and speed arms (branch `av2-ahead`, 2026-11-11)

AV2 rounded every plane's P-frame coefficients at 32/128 where AV1 rounds
chroma at 48/128 (the av2-gap finding above). New
`av2.inter_chroma_rounding_delta_q7` (P-frame chroma only;
`block_coder::PlaneRounding` carries luma and chroma rounding separately;
default 0 is byte-identical). The AV2 Default takes it at 16 (chroma at
48/128) and spends the quality on two AV2 Fast speed arms:
`decision.exact_rank_margin` 1.1 and `decision.refine_cheap_vector` 0.
AV2 Fast pins the rounding delta to 0 (it already had both arms).

x86 callgrind (31 f, CBR 600): crowd_mot17_09 -4.9%, bodycam_bc1 -5.7%,
static_cam22 -1.7%, mean -4.1%. Adopt screen vs the Default (J_real k
0.1, dCPU -4.1, `work/av2-ahead/screens/ad2-crc.log`):

| stage | J_real | PSNR-YUV | VMAF v1 | MS-SSIM | notes |
|---|---|---|---|---|---|
| proxy-6 | -1.9% (full -1.4 / low -1.6) | -1.8% | -3.9% | +1.5% | no guard; w1% Y +1.3% |
| val-proxy-5 | -1.8% (full -1.2 / low -1.6) | -1.3% | -5.2% | +2.9% | no guard; airport w1% VMAF +8.9%, lowlight J-full +0.5% |
| TRAIN 18 | -1.8% (full -1.2 / low -1.6), w1% Y guard +2.39 > 2.00 | -1.4% | -4.4% | +2.3% | 17/18 clips better on J; worst static_otw_homes432 +1.4/+2.0; w1% VMAF -4.5% |
| VAL 11 | **-1.8% BETTER** (full -1.2 / low -1.5), no guard | -1.6% | -4.2% | +2.3% | worst lowlight_pp22_049 +0.5/-0.1; airport w1% VMAF +8.9% |

Adopted over the TRAIN worst-1% Y guard (missed by 0.4): it is the same
small luma loss MS-SSIM shows (+2.3%), spread evenly over the clips (17 of
18 slightly worse, none far), while the worst-1% VMAF improves 4.5% and
every class gains on J; VAL passes with no guard.

The trade is visible in the terms: chroma gains PSNR-YUV and VMAF v1
(which has a chroma feature), luma loses a little (MS-SSIM is luma-only).
Long GOP (one key, 600 f, Y / YUV per 200 f, base -> candidate):
long_crowd_mot20_02 300 kbps Y -0.06/-0.07/-0.07, YUV
+0.08/+0.15/+0.14; long_static_chirla 150 kbps Y -0.22/-0.29/-0.17,
YUV -0.10/-0.18/-0.13. No drift (flat differences); chirla's luma loss
is the rounding's bit shift plus the arms.

Probes (proxy-4, J_real, vs the Default at the time):
- `av2.chroma_delta_q` -20/-24/-28: -1.5/-2.1/-3.0% (PSNR-YUV and VMAF v1
  better, MS-SSIM and worst-1% Y worse), but the bodycam class (airport,
  bc1; MS-SSIM +7..+16%) loses every time, with any pairing. -28 with the
  depth-removal gate off and the CPU arms: proxy-6 -3.2% BETTER,
  val-proxy-5 WORSE (airport +6.1%). Bodycam codes at qindex 85-120,
  crowd/pan/static at 140-205 on the ladder, so the next lever is a chroma
  offset ramped by qindex.
- `chroma.policy` 1 was screened by the chroma-policy agent (proxy-6
  +2.2%, pan guard): its target is coarser than -16 at fine quantizers.

### Chroma finer at coarse quantizers (branch `av2-ramp`, 2026-11-11)

`av2.chroma_delta_q_coarse` adds an extra chroma qindex offset ramped in
linearly by the frame's qindex from `_start` 120 (none) to `_end` 180 (all):
bodycam_airport (qindex 85-120 on the ladder) keeps -16, crowd / pan /
static (140-205) go towards -28, AV1's matched step. Default -12 (Fast pins
0, not screened there). x86 callgrind 31 f CBR 600: crowd +0.5%, bodycam
-0.2%, static -0.9%. Screen vs the Default at a2cb17ea (J_real k 0.1, dCPU
0, `work/av2-ahead/screens/ad-ramp12.log`, GPU metrics):

| stage | J_real | PSNR-YUV | VMAF v1 | MS-SSIM | notes |
|---|---|---|---|---|---|
| proxy-6 | -1.5% | -3.1% | -2.5% | +1.8% | every clip better |
| val-proxy-5 | -1.1% | -1.8% | -2.5% | +1.2% | airport 0.0 (ramp idle there) |
| TRAIN 18 | -1.2% (full -1.1 / low -1.3), w1% Y guard +2.08 > 2.00 | -2.7% | -2.4% | +1.9% | worst bodycam_bc1 +1.7/+2.0 (w1% Y +8.6%) |
| VAL 11 | **-1.2% BETTER**, no guard | -2.5% | -2.5% | +1.6% | worst static_london_bus +5.2/+5.2; pulse +0.04 dB |

Adopted over the w1% Y guard (missed by 0.08) for the same reason as the
rounding: an even luma give-back for chroma. Note for the bundle: the two
steps together cost about +4% worst-1% Y and MS-SSIM, which J_real (PSNR-YUV
6:1:1 and VMAF v1 both weigh chroma) pays for; bc1 is the clip to watch.
Long GOP (one key, 600 f, Y / YUV per 200 f): long_crowd_mot20_02 Y
-0.07/-0.08/-0.08, YUV +0.11/+0.21/+0.19; long_static_chirla Y
+0.01/+0.03/+0.11, YUV +0.09/+0.04/+0.10. No drift.
Probe (6 clips incl. airport and bc1, 60 f): -12 over 120-180 -0.7%,
over 140-200 -0.7%, -8 -0.6%.

### Luma give-back (2026-11-11)

Where AV2 Default stood at 136afa50 (paired J_real vs our AV1 Default,
quality only, GPU metrics, `work/av2-ahead/vsav1.py`): proxy-6 -4.0%,
val-proxy-5 -5.5%, the 11 adopt clips -4.7% (pan_bdd_00cef86b the only
loss, +0.8). Jetson jperf cycles of the two chroma steps together (61 f,
CBR 300): crowd -5.2%, bodycam_bc1 -7.0%, static_cam22 -1.6%.

The chroma steps cost luma (MS-SSIM, worst-1% Y). The AV2 Default now
also takes P-frame luma rounding 36/128 (`av2.inter_rounding_q7`; chroma
delta 12 keeps chroma at 48) and `av2.lambda_per_step_squared` 0.125
(was 0.135); Fast pins both back. Screen vs head 136afa50 (J_real k 0.1,
`screens/ad-lamrnd.log`):

| stage | J_real | PSNR-YUV | VMAF v1 | MS-SSIM | w1% Y | notes |
|---|---|---|---|---|---|---|
| proxy-6 | -0.3% | -0.1% | +0.0% | -0.8% | -0.3% | |
| val-proxy-5 | +0.1%, static guard +4.3 / +3.2 | +0.7% | +0.1% | -0.5% | -0.7% | homes390 only |
| TRAIN 18 | **-0.7% BETTER** | -0.4% | -0.3% | -1.0% | -1.0% | no guard |
| VAL 11 | **-0.2% BETTER** | +0.2% | -0.1% | -0.6% | -0.4% | no guard; homes390 +4.3, pan_jaad_0101 +2.1 |

static_otw_homes390 (the guard at val-proxy-5) checked frame by frame
(`work/av2-ahead/worstframes.py`, 150 f, CBR 150 / 300): its worst frames
are the frames right after the key and are identical (28.25-28.50 dB at
150, 30.71-31.05 at 300); 30-frame means move -0.2..+0.3 dB. Nothing
visibly wrong. The loss is rate: on this nearly static clip the finer
rounding makes the tiny P frames bigger (luma rounding 36 alone overshot
the 150 kbps rung by 10%, 180 vs 163 kbps). x86 callgrind 31 f CBR 600:
crowd -0.3%, bodycam +0.1%, static +0.5%. Long GOP (one key, 600 f, Y per
200 f): long_crowd_mot20_02 +0.06/+0.06/+0.07; long_static_chirla
-0.16/-0.04/-0.10 at 1.3% fewer bits (153 vs 155 kbps). No drift.
Probes (6 clips, 60 f): `av2.chroma_weight_adapt` 0.5 +0.2%.

## In-loop luma filters (branch `av2-ccso`, 2026-11-11)

Goal (coordinator): close the gap to our VVC Default (AV2 vs VVC paired
J_real at 9974717c, adopt clips: proxy-6 +6.3%, val-proxy-5 -0.1%, all
+2.6%; VVC wins MS-SSIM by 5-27% per clip, AV2 wins PSNR-YUV) with an AV2
in-loop luma filter. Our AV1 loop restoration does not carry over: AVM
v1.0.0 has no self-guided or separable Wiener filter, only PC-Wiener,
Wiener-NS, CCSO and GDF.

AVM oracle (`work/av2-ahead/lr/oracle.py`: avmenc low delay, one key,
6 f, 4 QPs, each tool alone against all four off, PSNR-Y BD; avmdec into a
FIFO): crowd_pp22_051 / pan_jaad_0223 at speed 6: CCSO -0.66 / -0.55%,
GDF -0.92 / -1.22%; restoration is disabled at speed 5 and up, so at speed
4 (crowd_pp22_051, QP 150-210): Wiener-NS -0.52%, PC-Wiener -0.07%. AVM
takes ~40 s per 720p frame at speed 6.

**Landed (off by default): CCSO** (`ccso.rs`, `ccso_search.rs`,
`av2.ccso`): sequence flag (`enable_ccso`, units not matched to
superblocks, so 256×256 units in our one-tile frames), frame syntax
(`setup_ccso`, no reuse), unit flags after the CDEF index (deferred like
CDEF's indices; context: the left unit's flag, since a unit's first block
has its left and bottom-left neighbours in the left unit), the picture
filter (classifies on the deblocked luma, after CDEF), our decoder, and
random filters and flags under `debug.random_decisions`
(`work/av2-ahead/ccso/stress.py`: 120 random streams, five sizes incl.
1884×64 and 600×320, bit-exact in avmdec, dav2d and ours). Default and Fast
streams are byte-identical. The encoder search fits each class's offset
and each unit's flag from per-unit class sums of four classifiers
(threshold 8 or 16, vertical or horizontal pair; one band), one pass per
plane. Result: proxy-4 60 f J_real +0.5% (PSNR-YUV -0.2%, VMAF v1 +0.5%,
MS-SSIM +1.0%; static_cam22 +1.2%); crowd 720p CBR 600 30 f +0.01 dB Y,
+0.04 dB U. Trying all 56 scale-0/1 classifiers moves luma only +0.02 dB.
So CCSO stays off: it is an MSE tool worth about what the oracle says, and
MS-SSIM pays for it. The filter is scalar (no nc-dsp kernel) until a
default uses it.

**Oracle with the J_real metrics** (`work/av2-ahead/lr/oracle_j.py`:
avmenc speed 6, 4 f, QP 150/170/190/210, each tool alone vs all off; the
shared gate decodes with avmdec + dav2d into a MetricSession, PSNR-YUV,
VMAF v1, MS-SSIM on every frame; points cached in `lr/pts/`; log
`lr/oraclej1.log`), six clips, one per class, class-balanced BD:

| tool | J | PSNR-YUV | VMAF v1 | MS-SSIM | per clip J |
|---|---|---|---|---|---|
| CCSO | **-2.84%** | -3.04% | -5.11% | -0.37% | crowd -1.8, pan -3.9, static -1.5, bodycam -1.0, lowlight -1.5, texture -7.3 |
| GDF | -1.73% | -0.91% | -3.43% | -0.85% | -1.3, -1.8, -2.3, -2.0, -1.1, -2.0 |

(Wiener-NS -0.5% and PC-Wiener -0.1% PSNR-Y at speed 4, above; not rerun.)

Reading: AVM's CCSO gain is mostly chroma (PSNR-YUV and VMAF v1, whose
chroma feature responds; MS-SSIM is luma and barely moves), and AVM's
baseline codes chroma at luma's qindex, where our Default already codes it
16-28 finer, so part of it overlaps what our chroma offsets took. Still,
our search reaches +0.5% where AVM's reaches -2.8%: AVM searches bands,
band-only mode, all supports and scales per plane, and refilters. GDF
passes the 1.5% bar only just, its MS-SSIM gain is small, and it costs
about 100 multiply-adds per luma sample (22 inputs × 3 weights from
trained tables, plus classification): roughly 10% of our encoder's
instructions even with SIMD, which nothing in sight wins back. Not built.

Decision (coordinator, 2026-11-11): AV2 Default is close enough to VVC on
the chart (-53.0% vs -53.4% BD-J vs x264); stop here. If the AV2 gap
reopens, the cheap lever is CCSO's search (bands and band-only chroma,
scale 1-3 offsets, all seven supports), measured against our tuned chroma,
not GDF.

## Diagnosis (2026-11-08)

Mark reported AV2 "comically bad" in the demo. There was no drift and no rate
control bug: wasm-encoded demo streams decode identically in our decoder,
avmdec and dav2d, and CBR held 300 kb/s. The gap was structural. The old
backend was a standalone picture encoder (`OWN_PICTURE_PIPELINE`) with:

- zero-motion prediction by default;
- uniform 8×8 blocks;
- no loop filters;
- no shared motion search, mode decision or partitioning.

Fixed-qindex comparisons with AV1 mislead, because AV2's qindex scale is much
coarser: the step doubles every 24 qindex, so AV2 q160 is roughly AV1 q230.

Native CLI, CBR 300 kb/s, 90 frames at 15 fps, PSNR-YUV (dB):

| Clip | AV1 Default | AV2 old (zero motion) | AV2 motion (1c65dfa) | AV2 engine, 8×8 (I1a) |
|---|---:|---:|---:|---:|
| demo scene 640×360 | 30.56 | 25.55 | 29.35 | 30.60 |
| crowd_mot17_09 | 31.41 | 25.31 | 27.36 | 30.59 |
| pan_jaad_0117 | 29.36 | 22.28 | 27.35 | 28.74 |
| static_chirla | 44.14 | 42.82 | 42.84 | 44.94 |

Reproduction scripts (scene re-render, wasm driver, quick encode/PSNR, three-decoder md5 gate)
are in the session scratchpad `av2q/`; the decoder gate is `nceval` (`conformance.py`).

## Increments

Each increment lands through `tools/dev/land.sh`, with streams bit-exact in
avmdec, dav2d and our decoder.

- **I0 (landed 1c65dfa):** `av2.motion_search=1` default. Proxy-4: PSNR −12.75%, VMAF −6.14%.
- **I1a (this branch):** AV2 on the engine's block path (`OWN_PICTURE_PIPELINE`
  off). The pieces:
  - `backend.rs`: CodecBackend hooks;
  - `block_coder.rs`: block syntax, residual RD skip and reconstruction;
  - `block_state.rs`: neighbour contexts;
  - `tile_decoder.rs`: the matching decoder;
  - `packet.rs`: OBU packaging;
  - `partition.rs` `PartitionWriter`/`PartitionReader`: engine quadtree to
    AV2 binary partitions.

  New syntax: NEARMV, intra blocks in inter pictures, all four `intra_inter`
  contexts. Leaves are 8×8 only (`max_leaf_log2 = 3`, a new nc-encoder hook)
  until 16×16 has chroma TX8. Proxy-4 screen vs 1c65dfa (60 frames, sample
  gate): PSNR −15.30%, VMAF −13.48%. Per clip (PSNR/VMAF): crowd_mot20
  −10.0/−0.7, crowd_pp22 −21.9/−17.2, pan −27.4/−41.0, static −1.9/+5.0.
  Callgrind: −9% instructions (crowd 360p, q180, 10 frames). `mode_bits`
  must price `intra_inter` and the DC modes: with intra priced at zero bits,
  47% of P blocks went intra and BD was +25..+99%.
- **I1b+I2 (branch `av2-leaves`):** square leaves 8×8..64×64 on the engine path.
  - `tx_partition.rs`: luma one transform per block (TX8..TX64) or the 4-way
    split (AVM `read_tx_partition`, all `do_partition`/4-way groups; CDFs
    extracted by `gen_coeff_tables.py`/`check_av2_cdf_models.py`); chroma one
    transform at the chroma block size (≤ TX32); lossless TX4 everywhere.
    `av2.tx_split` (0 never, 1 RD, 2 always; default 1: RD on D + λ·bits).
  - `mv_refs.rs`: AVM `setup_ref_mv_list` scan for any size (left bottom/top,
    above last/first column, bottom-left, top-right, top-left, non-adjacent
    column with `is_valid_candidate`), mode context per `av2_find_mode_ctx`.
  - intra at tx granularity (every mode since I5a).
  - `partition_bits` from the partition CDFs; `debug.random_decisions` also
    randomises the transform split and skip.
  - Deblocking (I3) records each block's real layout: luma tx per block
    (half side after the split), chroma at the chroma block size, a skipped
    inter block its largest transforms (4×4 when lossless). The TX16+ luma and
    chroma TX8+ long filters match avmdec and dav2d (leaf 4 and 6, 640x360,
    72x40, 128x136, q60..255, CBR, random seeds: 48/48 streams).
  - `av2.max_leaf_log2` default 4 (16×16). Every size passes the three-decoder
    gate (6 geometries × q0/1/60/120/200/255, CBR, 6 random seeds, all sizes
    to 64×64). Quick CBR 300 kb/s, 90 f at 15 fps, PSNR-YUV vs 22e0315:
    crowd_mot17_09_360p 27.19 → 27.94 (leaf 32/64: 27.67), pan_jaad_0117_360p
    27.02 → 27.44 (leaf 64: 27.01). At q120 (crowd 360p, 30 f) leaves above
    16×16 cost +20..45% bytes at equal PSNR: the engine's inter partition
    planner over-picks large blocks on AV2's quantizer scale. Tune it (or map
    `relative_quantizer`) before raising the default.
- **I1b (superseded plan):** 16×16 leaves, with:
  - chroma TX8, through the general coefficient coder (branch `av2-coeff`, 3ce189b);
  - the inter transform partition at 16×16;
  - the general MV-reference scan (AVM `setup_ref_mv_list` positions for larger blocks);
  - intra restricted to DC/Paeth at 16×16, whose mode index does not depend on
    the large-block derived-mode list.
- **I2:** TX16/32/64 (branch `av2-tx`, helper), 32×32 and 64×64 leaves.
- **I3 (branch `av2-deblock`):** AVM deblocking, normative, in the encoder
  reconstruction and our decoder.
  - Pieces: `nc-dsp/src/deblock/av2.rs` (scalar per-segment kernel:
    `filt_choice_highbd` + `filt_generic_asym_highbd`, `Dsp::av2_deblock_edge`);
    `nc-av2/src/deblock.rs` (header syntax `DeblockParams`, encoder choice),
    `deblock/thresholds.rs` (`df_quant/side_from_qindex`), `deblock/edges.rs`
    (`EdgeGrid` per 4×4 + `filter_picture`).
  - Encoder: AVM `LPF_PICK_FROM_Q` (all four channels on, zero offsets), off
    where thresholds vanish (qindex < 89) and on lossless frames;
    `av2.deblock=0` disables it.
  - Gates: recon, our decoder, avmdec and dav2d md5-identical on q0 (recon ==
    source), 1/60/100/120/180/200/230/255, CBR 300/1500 kb/s,
    `debug.random_decisions` 1..7, `av2.tx8=0`, and 8×8/16×16/72×40/128×136/
    640×360/1280×720.
  - Proxy-4 screen vs 22e0315 (60 frames, sample gate): PSNR −9.39%, VMAF
    −4.34% (crowd_mot20 −12.0/−7.1, crowd_pp22 −8.4/−3.7, pan −8.9/−3.0,
    static −8.2/−3.6). BETTER.
  - Callgrind (crowd_mot17_09 360p, q180, 10 frames, CLI encode, which also
    decodes to verify): 275.0M → 293.5M instructions/frame (+6.7%);
    `filter_picture` is 21M/frame of that (encoder + verify decoder).
  - Larger blocks: record each block with `block_coder::block_edges` (or a
    `BlockEdges` with the block's real luma/chroma `TxSize`; a skipped inter
    block records its largest transform). `edges.rs` already implements the
    14/18-tap luma, 6/8/10-tap chroma, superblock-row asymmetric lengths and
    border clipping, but only TX4/TX8 luma and TX4 chroma have been checked
    against AVM so far: the first 16×16+ stream must pass the three-decoder
    gate. Non-square or HORZ5/VERT5 transform partitions need per-transform
    origins in the grid.
  - Next: SIMD kernel (batch segments; needs a checkasm test), and a
    per-frame offset search (`delta` −2..1 per channel, SSE on a subsample).
- **I4 (branch `av2-cdef`):** AVM CDEF, normative, after deblocking in the
  encoder reconstruction and our decoder.
  - Pieces: `nc-av2/src/cdef.rs` (header syntax `CdefParams`/`Strength`,
    unit list from `BlockState::skips_transform`, `filter_picture`, encoder
    `choose_and_filter`, `random_params`). Kernels are nc-dsp's AV1
    `cdef_find_dir`/`cdef_filter`: AVM's 8-bit block filter is AV1's (same
    directions, taps, constrain, damping, rounding, `adjust_strength`; its
    clamp-only-when-both-strengths-on cannot change a result; `CDEF_VERY_LARGE`
    0x4000 behaves like our `i16::MIN` padding). AVM reads only unfiltered
    samples (line/column buffers), so filtering from a padded copy matches.
  - Syntax: sequence `enable_cdef = 1`, CDEF-on-skipped-transform DISABLED
    (unchanged); per frame `cdef_frame_enable`, damping, `nb_cdef_strengths = 1`
    and one luma + one chroma strength (`less_4` short form). With one set
    `read_cdef` reads no block symbol; all-skipped 8×8s stay unfiltered.
    Lossless frames have no CDEF syntax. Single-picture headers infer
    `cdef_frame_enable = 1` and adaptive on-skip: we code zero strengths /
    on-skip 0 there (unit-tested only; no encoder path makes single pictures).
  - Encoder: SVT `svt_pick_cdef_from_qp` model (moved to
    `nc-encoder/src/cdef_model.rs`, shared with nc-av1) on the AV1-scale step
    `q3 / 8` saturated at 1828; luma and chroma strengths each kept only if
    they lower SSE on every 4th row of 8×8 units; damping 3..6 from AV1's
    `3 + (qindex >> 6)` re-expressed as AC-step thresholds. `av2.cdef=0`
    disables it. Random-decision streams code random strengths/damping.
  - Gates: recon, our decoder, avmdec and dav2d md5-identical on 640×360
    q0 (recon == source)/60/120/180/200, CBR 300, random seeds 1..3 (random
    CDEF), leaf 64 q160 + random; 72×40 and 128×136 q0/1/60/200/255, CBR,
    seeds 4..9. Header fixtures regenerated from the AVM oracles with CDEF
    enabled (`check_sequence_oracle.py`, `check_av2_inter_header.py`).
  - Quick check, CBR 300 kb/s, 90 f at 30 fps, PSNR-YUV at equal bytes vs
    `av2.cdef=0`: crowd_mot17_09_360p 28.291 → 28.466 (+0.18 dB),
    pan_jaad_0117_360p 27.489 → 27.551 (+0.06 dB). Fixed q (crowd, 30 f):
    q120 +0.22 dB at −1% bytes, q160 +0.15 dB, q200 +0.09 dB.
  - Callgrind (crowd_mot17_09 360p, q180, 10 frames, CLI encode):
    `av2.cdef=0` 371.4M → 372.7M instructions/frame (+0.35%); the choice
    filters a quarter of the units per kept-candidate trial, and skipped
    8×8s cost nothing. No SIMD work was needed (nc-dsp kernels reused).
  - Phase 2 (branch `av2-cdef2`): up to eight strength sets with the
    per-64×64 index (`read_cdef`/`write_cdef`): coded at the first
    non-skipped block of each filter block, right after `skip_txfm` (intra
    blocks: after `is_inter`, or first in key frames); "set 0" flag
    `cdef_strength_index0_cdf[ctx]` then, for 3+ sets, `cdef_cdf[n-3]`.
    Context: `av2_get_cdef_context` reduces to the left filter block
    (set 0 → 2, else 0) because our 64×64 superblocks are the filter blocks
    (the above neighbour only counts inside the same superblock; a const
    assert guards this). Filter blocks with no non-skipped block code
    nothing and stay unfiltered (AVM -1). CDFs come from the generator
    (`tools/codegen/check_av2_cdf_models.py` now also emits `cdef_index0`,
    `cdef_index3..8`, and the `Copy` `TileCdfs` it had drifted from).
    - Deferral: the encoder chooses strengths after reconstruction, so the
      tile writer records its committed operations (`Writer::record`,
      symbols keep the probabilities they were coded with; rate estimates
      record nothing) and `Writer::defer` reserves each index;
      `BlockCoder::finish` replays the record into a fresh coder, coding the
      indices with the final (untouched) index models. No block is coded
      twice; the live coder's rate estimate just omits the ~1 bit/64×64.
    - Search (`cdef::search_and_filter`, `av2.cdef=2`, the default): luma
      candidates {0,3,6,10,15}×{sec 0,2} + model, chroma {0,2,5,9} + model,
      SSE per filter block on every 8th row of 8×8 units
      (`av2.cdef_search_row_period`, default 8), joint (luma, chroma) pairs, sets and
      per-block choices by `nc_encoder::select_strength_sets` (new
      `cdef_search.rs`, codec-independent greedy + one refinement pass, after
      libaom `joint_strength_search`) with rate = header + index bits ×
      blocks at the coder's λ; up to `av2.cdef_max_sets` (default 4) sets.
      `av2.cdef=1` is the old single-set model mode, byte-identical to the
      previous build (checked on 642×362 q60/120/200/CBR/random7/q0/no-CDF
      adaptation). Random-decision streams code random set counts 1..8 and
      random indices (cdef=2).
    - Gates: recon, our decoder, avmdec and dav2d md5-identical on 640×360
      and 642×362 at q60/120/200, CBR 300, random seeds 3 and 7, q120 with
      fixed CDFs, q120 max 8 sets, q120 cdef=1, q0 (recon == source).
    - Proxy-4 screen vs the previous build (150 f requested, stage runs
      60 f): PSNR-YUV −4.00%, VMAF-v1 −1.48% (crowd_mot20_02 −3.23/+0.76,
      crowd_pp22_027 −4.36/−1.31, pan_jaad_0117 −5.36/−3.30, static_cam22
      −3.04/−2.06); AMBIGUOUS at 2σ, not taken further. Row period 8
      (adopted default): PSNR-YUV −4.36%, VMAF-v1 −1.75%
      (−3.13/−0.82, −4.63/−0.11, −6.21/−3.71, −3.49/−2.35).
    - Callgrind (crowd_mot17_09 360p, q180, 10 frames): previous build
      168.8M instr/frame; cdef=2 178.1M (+5.5%: trial filtering ≈3M,
      unit SSE, selection ≈0.7M, recording ≈0.6M/frame); cdef=1 169.6M
      (+0.5%: one branch per coded symbol for the record check);
      row period 8 (the default) 175.0M (+3.7%).
  - Next: cut the search cost further (fewer luma candidates, SIMD SSE
    over whole sampled rows); tune the candidate grid and max sets;
    long-GOP single-key check; trying ADAPTIVE on-skip.
- **I5a (branch `av2-intra`): every intra mode.**
  - Syntax (`intra_modes.rs`): the full 61-entry luma list
    (`get_y_intra_mode_set`: neighbour directions, large-block ±1..±4
    derived angles, default order), all three index paths (`y_mode_idx`,
    `y_mode_idx_offset_cdf` extracted by `check_av2_cdf_models.py`, mode
    sets 1..3 with a 4-bit literal) and the 13-entry chroma list
    (`get_uv_intra_mode_set`, 3-bit escape literal; same-direction chroma
    inherits the luma angle delta). `Mode` is DC/smooth×3/Paeth or
    `Directional { direction, delta }`.
  - Prediction: `intra_edges.rs` (AVM `has_top_right`/`has_bottom_left`
    from the coded-block map, edge build of
    `av2_build_intra_predictors_high_default`) and nc-dsp
    `intra_prediction/av2.rs` (AV2 smooth — not AV1's weight tables —,
    directional zones 1..3 with the 4-tap luma `*_idif` filter and 2-tap
    chroma; edge filter/IBP/MRL are off in our sequence header). Scalar.
  - Choice: 5 non-directional + 8 nominal directions ranked by block SATD +
    √λ·mode bits, the best direction's ±1..±3 deltas added, the best
    `av2.intra_rd_candidates` (default 2) lumas each with their best chroma
    (SATD + bits) go through full transform RD (× the layout choice).
    Random-decision blocks code a uniformly random luma/chroma pair.
  - Gates: recon, our decoder, avmdec, dav2d md5-identical on 640×360,
    136×72, 72×40 at q60/120/200, CBR 300, random seeds 3/5/7/11..16 (leaf
    16 and 64), q90 leaf 64, q0 (recon == source). The CLI here still
    requires multiples of 8 (any-size is on `av2-anysize`).
  - Quick (MOT20-05 640×360, PSNR-YUV, user CPU): all-intra 6 f q80/120/160/200
    bytes −7.6/−8.7/−10.4/−25.9% at +0.18/+0.16/−0.07/−0.56 dB (q200 is a
    lower point on a better curve); CPU 0.23 → 0.58 s (×2.5 on key frames:
    13..19 luma + 26 chroma scalar predictions per block, two RD trials).
    60 f P sequence (intra period 300): q120 −0.7% bytes +0.03 dB, CPU +14%;
    q170 −3.2% bytes −0.05 dB; CBR 300 +0.07 dB, CPU flat.
- **I5b (branch `av2-intra`): key-frame partition planning.**
  `BlockCoder::intra_leaf_cost` (the engine's `CodecBackend::intra_leaf_cost`,
  `planner.intra_plan = 2`, already the default): DC from the source
  neighbours, one transform per plane, exact quantize/reconstruct SSE plus
  λ × the estimated bits (DC modes, transform partition, coefficients
  with empty contexts; `Writer::start_estimate`, nothing coded). Key leaves go
  up to `av2.max_leaf_log2` (64×64 since 4f9f766).
  - Quick (MOT20-05 640×360, PSNR BD vs `planner.intra_plan=0`, i.e. the
    fixed key size): all-intra 6 f q80..200 YUV −7.26% / Y −4.16%, CPU
    −17% (leaf cap 16×16: −6.23%); 60 f, intra period 30, q120..210 YUV −3.00%
    / Y −0.55%, CPU −14%. Planning loses slightly at q80 (+0.7% bytes,
    −0.02 dB): `planner.intra_bias` / `split_rate_factor` are shared engine
    params, not yet tuned for AV2.
  - Gates: the I5a matrix plus intra period 2 at q40/160/230 (640×360,
    136×72).
- **I5d (branch `av2-intra-cpu`): intra CPU.** Key frame crowd_mot17_09
  720p q180, callgrind, CLI encode (with verify decode):
  - exact: directional zones as contiguous interpolation runs (zone 2
    split into its left-column and above-row parts per row, zone 3 one
    column at a time), smooth without per-sample closures over edge
    lookups: 1936M → 1567M instructions (−19%), streams byte-identical
    (24 configurations + the 720p key). The first implementation stays in
    the nc-dsp tests as the oracle.
  - exact: each chroma mode's coding is shared by every luma candidate and
    layout (chroma takes one layout and is predicted from chroma
    neighbours only): 1564M → 1492M (−4.6%), byte-identical.
  - registered speed params (defaults keep today's search; 720p key q180
    instructions vs PSNR-YUV BD on crowd_mot17_09 all-intra 3 f):
    `av2.intra_zero_exit=1` −2.0% / −0.19%; `av2.intra_chroma_candidates=7`
    −3.0% / +0.09%; `av2.key_plan_chroma=0` −7.0% / +0.10%;
    `av2.intra_layouts_per_candidate=0` −9.6% / +0.54%;
    `av2.intra_delta_search=1` −0.8% / +0.12%; `planner.intra_min_log2=4`
    −5.4% / +0.26%; `av2.intra_rd_candidates=1` −16% CPU / +2.85%.
    J_real proxy-4 of {zero exit, chroma 7, plan luma-only} (dCPU −0.5%, the
    150-frame ladder has one key frame): +0.2%, AMBIGUOUS. Key-frame-only
    savings barely register in J_real's whole-sequence dCPU.
  - `av2.intra_zero_exit=1` alone: J_real −0.1% (VMAF v1 +1.7%), AMBIGUOUS;
    not adopted.
  - P frames (264M/frame at 720p q180; about 100M of it intra blocks):
    `av2.inter_split_min_nonzero` (new, default 4): an inter block tries the
    split luma layout only when its unsplit luma coding has ≥ 4 nonzero
    levels. 10-frame instructions −8.4% (P frames −13%); J_real proxy-4 vs
    0: −7.4% BETTER (full +0.3%, low +0.2%, dCPU −12.8%). Value 1 (only
    when the unsplit luma is all zero): −3.0% / BD ±0.
    `av2.p_intra_{rd_candidates,delta_search,chroma_candidates}`: P-frame
    intra search. Default rd_candidates 1, chroma_candidates 7 (was 2 and
    13): P −5.0% instructions, J_real proxy-6 clips −2.5% (quality +0.3%,
    dCPU −4.7%, no guard). With `p_intra_modes=1` as well (−8.4%) J_real
    is −4.4% but bodycam's worst-1% VMAF NEG is +19.8% (guard); modes 0
    with chroma 1 saves 10.5%, unscreened. An early skip without residual trials when the prediction
    error is below k·λ saved under 1% and was dropped.
  - Shared intra candidates: `nc-encoder::IntraModeSet` (DC only,
    non-directional, extended; AV1's `av1.keyframe_intra_modes` now uses it,
    AV1 byte-identical) and `with_neighbours`. AV2 `av2.intra_modes` /
    `av2.p_intra_modes`: 0..2 rank that set plus the above/left neighbours'
    modes, 3 (default) every nominal direction and the best one's deltas.
    720p crowd 10 f q180 (3301M default): key `intra_modes=2` −3.9%
    instructions but +2.55% all-intra BD (AV2's directional modes matter);
    `p_intra_modes=0` (DC only, as AV1 P frames) −4.7%, BD −0.12% pan /
    +0.80% crowd; `p_intra_modes=2` −1.7%, −0.20% / +0.27%. Unscreened:
    waiting for the av2-rate estimator so candidates can be costed by
    transform rate like AV1's key search instead of SATD.
- **I5e (branch `av2-txtype`): transform types, coefficient trimming.**
  - AVM transform types (`av2_get_ext_tx_set_type`, `av2_read_tx_type`):
    the frame's `reduced_tx_set_used` picks the sets. 0: intra
    `EXT_NEW_TX_SET` (7 mode-dependent types, TX4..16), inter `ALL16`
    (TX4/8), `DTT9_IDTX_1DDCT` (TX16), `DCT_IDTX` (TX32). 1: intra
    {DCT, ADST_ADST} (flat CDF), inter {IDTX, DCT}. 2 (our old header):
    intra DCT, inter {IDTX, DCT}. 3: intra {DCT, ADST_ADST}, inter
    {DCT, V_DCT, H_DCT, IDTX} (1-D types need mrow/mcol scans and
    horizontal/vertical coefficient contexts). TX64 is DCT-only, intra TX32
    has no choice, chroma is DCT-only (`enable_chroma_dctonly`), intra
    blocks with a DC-only EOB infer DCT. All 2-D-class types (incl. IDTX)
    use the default scan and contexts. ADST is a tuned DST-VII table
    (`USE_TUNED_ADST*`), FLIPADST its own table (the sign rule differs by
    size); inter DDT replaces ADST only when enabled (off).
  - Implemented: nc-dsp `av2_txfm::typed` (scalar matrix products, every
    type 4..32, generated `adst_tables.rs`; `check_av2_tx_types.py` checks
    52 (size, type) pairs against AVM C), `tx_type.rs`, frame headers carry
    `TxSetMode` (1 or 2), decoder reconstructs any type of those sets.
    `av2.intra_tx_types=1` (default): `reduced_tx_set_used = 1`, the
    winning intra mode/layout is recoded with ADST_ADST luma and kept if
    cheaper. All-intra 640×360 q80..200 PSNR BD −0.45% at +9% CPU (ADST in
    every trial: −1.11% at +80%). J_real vs the previous build: proxy-4
    −0.1%, proxy-6 −0.1% (AMBIGUOUS; one key frame per ladder clip).
  - Trellis-lite (`coeff_trim.rs`, `av2.coeff_trim`, default 3 = P frames only): drop trailing ±1
    levels while exact added distortion < λ × a static rate estimate.
    640×360 60 f q100..210 PSNR-YUV BD: pan −3.18%, crowd −0.48%. J_real
    proxy-4 −2.4% (NEG −4.4%, PSNR −1.0%, key pulse −0.38 dB) but VMAF v1
    +1.7% (crowd_pp22 +11.3%, static +4.7%): trimming texture costs VMAF
    as wide deadzones do. Proxy-6: J_real −3.4% BETTER (every clip
    better on J), VMAF v1 +1.7% (crowd_pp22 +9.3%, pan_jaad_0223 +5.2%,
    crowd_mot20 +2.6%): the class guard (no clip worse than ~+3% VMAF)
    fails, so it lands off. Knobs: `coeff_trim_rate_scale` (2 is +3.7%
    PSNR), `coeff_trim_chroma_rate_scale`, and the scope `av2.coeff_trim` = 1 every frame,
    2 key frames only, 3 P frames only (key frames + P chroma, an
    earlier scope: proxy-4 J_real +1.1%, VMAF v1 +6.4%: the trimmed key
    frame costs VMAF across the GOP).
    P frames only (default since this landing): proxy-6 J_real −2.7%
    BETTER, every clip better on J, PSNR, NEG and MS-SSIM; VMAF v1 −0.9%
    (crowd_pp22 +1.4%, pan_jaad_0223 +1.7%, others ≤ 0).
    Long GOP (pan_jaad_0117 360p, 300 f, one key frame, CBR 300): PSNR-Y
    per 50 frames +0.15/+0.15/+0.15/+0.15/+0.12/+0.11 dB at equal bytes, no
    drift. A sparse-transform
    gate (≤ 6 nonzero levels) was worse (proxy-4 J_real −0.3%, crowd_pp22
    VMAF +13.1%): the VMAF loss is not from dense transforms; removed.
  - Rounding knobs (identity defaults): `av2.dc_rounding_delta_q7`,
    `av2.large_tx_rounding_delta_q7` (TX16+ AC). Quick PSNR: DC +16 and
    large +8 neutral, DC −8 +1.0%, large −8 +1.8%. Left for joint tuning.
  - Inter transform types (branch `av2-intertx`, `av2.inter_tx_types` and
    `av2.inter_tx_min_nonzero` removed 2026-12-02, param purge round 2; default 0 since the follow-up: the quality gain does not pay for the
    CPU at AV2's position, J_real with dCPU about +3.8%; 2 enables): P frames code `reduced_tx_set_used = 0` (`TxSetMode::Full`).
    Inter luma TX4/TX8 then signal `EXT_TX_SET_ALL16`, TX16
    `EXT_TX_SET_DTT9_IDTX_1DDCT` (AVM `av2_write_tx_type` eset 1/2: set flag
    `inter_tx_type_set`, then `inter_tx_type_idx` below 8 or
    `inter_tx_type_offset_1/2`, mapped by `av2_ext_tx_inv`); TX32 keeps
    `DCT_IDTX`. Intra blocks of those frames code `EXT_NEW_TX_SET` index 0
    (`intra_ext_tx_cdf[1]`, 7 symbols; `DCT_DCT` in every
    `av2_md_idx2type` row), so P-frame intra loses ADST_ADST. The five CDF
    families come from `gen_coeff_tables.py` / `check_av2_cdf_models.py`.
    Our decoder rejects the 1-D types (V_*/H_*: mrow/mcol scans) and other
    intra indices; the encoder never emits them (`TxType::is_two_dimensional`).
    - Cost caveat: under the full sets inter DCT is expensive (eob context
      0: ~2.8 bits; far context: IDTX favoured), so mode 2 needs the search.
    - Search (`refine_inter_types`): after the layout choice, each luma
      transform of the winning layout with >= `av2.inter_tx_min_nonzero`
      (2) DCT levels is recoded with ADST_ADST, ADST_DCT, DCT_ADST and
      priced alone (`coeff::write_typed` in a rate estimate, contexts of
      the earlier choices); the cheapest by λ·bits + SSE stays, then the
      block is repriced against skip. Random decisions draw any 2-D type.
    - Results (vs 0, same binary): J_real proxy-4 −0.7% (every clip
      better on J; VMAF v1 static_cam22 +1.3%), proxy-6 −0.7% (full −0.8%,
      low −0.5%; PSNR −0.5%, NEG −1.2%, MS-SSIM −0.7%, VMAF v1 +0.2%,
      worst bodycam_antare +0.8%; every clip better on J). P frame
      instructions +13% on the screened base (203M -> 229M), +7.5% after
      rebasing on f3acd77 (160M -> 172M; key 1380M).
    - With CPU weighed (follow-up): P instructions per gate (current base,
      mode 0 160.6M): min_nonzero 2 172.0M (+7.1%), 4 166.4M (+3.6%), 8
      161.3M (+0.4%); the typed kernels already run the beb6e5c SIMD
      (f3acd77 only changed the scalar table). Gate 8, J_real with dCPU:
      proxy-4 −0.3%, proxy-6 +0.1% (guard: worst VMAF NEG +2.36 >
      +2.00; bodycam_antare w1%NEG +8.9%). The full search gains only
      ~0.7% quality, below the CPU price of any gate that keeps it, so the
      default is 0. Making it pay needs a much cheaper decision (e.g. a
      residual-shape predictor choosing one candidate without trials).
    - Mode 1 (stay on set 1, search inter IDTX), proxy-4 vs 0: J_real
      +0.3% (static_cam22 +0.9%, VMAF v1 +4.9%): IDTX alone does not pay
      on camera content; kept as an option, not screened further.
    - The typed kernels (`nc-dsp av2_txfm::typed`) were made per-side
      monomorphic with zero-skipping inverses: key 2519M -> 2222M, P
      217M -> 203M, byte-identical. They are still scalar and are most of
      the search's cost; SIMD (generic over `I32Lanes`) is the next CPU cut,
      then FLIPADST/IDTX candidates or a cheaper gate.
  - Not done / next: TCQ and
    parity hiding: off; TCQ changes the dequantizer and coefficient
    contexts (a state machine), parity hiding drops one sign per block
    above `PHTHRESH` (cheap to decode, needs an encoder sign-hiding pass);
    neither looks clearly worthwhile before a real RDOQ.
- **I5:** decision refinements:
  - regular 8-tap luma interpolation instead of bilinear, if AVM's regular
    filter equals AV1's (likely a large, cheap gain);
  - CfL;
  - delta-q / block QP;
  - transform RD (intra ADST and trimming in I5e; inter types landed).
- **I6 (done 2026-11-15, shared-audit):** the standalone picture encoders
  (`intra.rs`, `inter.rs`, `search.rs`, `dc_tile.rs`, `stream::Encoder`, the
  `forward_frames` / `intra_frame` / `motion_rd` / `gray_keyframe` examples
  and their `check_*.py` gates) and the engine's `OWN_PICTURE_PIPELINE` hook
  are deleted; the decoder tests that used them code their streams through
  `Av2Backend`. `tools/ci/check_encode_paths.py` (in `check.sh`) fails if a
  codec crate exports an encoder beside its one `CodecBackend`.

## Key-frame guard (branch `av2-keyguard`, 2026-11-09)

The coordinator's guard is a key frame ≤ 10 P frames (crowd_mot17_09 720p,
q180, intra period 300, callgrind). At b7622be: key 2310M, P 202.8M
(11.4x). New defaults `av2.intra_chroma_candidates=7`,
`av2.key_plan_chroma=0`, `av2.intra_layouts_per_candidate=0`: key 1917M,
P 198.0M (9.7x); J_real proxy-4 vs the old defaults −2.1% (quality full
−0.0%, low −0.1%, dCPU −3.4%, no guard). Rejected: `planner.intra_min_log2=4`
+ chroma 7 (9.7x too) failed the class guard: static +4.2% (the key frame
carries a static sequence; 8×8 key leaves matter there).

## Shared intra candidates, transform-costed (branch `av2-shared-intra`, 2026-11-09)

`av2.intra_modes` / `p_intra_modes` 0..2 now rank the shared set plus the
neighbours' modes as AV1's key search does: each candidate's luma
prediction transformed, quantized and priced with the rate estimator
(`luma_transform_cost`), plus mode bits. Key frames (crowd_mot17_09 720p
q180, default 1398M): `intra_modes=2` 1843M (+32%) at all-intra BD crowd
+2.28% / pan −0.68%; `=1` 1655M, +2.76% / −0.26%: costing 7–9 candidates
by transform is dearer than SATD-ranking 19 directions, and AV2 needs its
directional modes. The key default stays 3 (every direction). P frames:
`p_intra_modes=0` (DC-only intra, AV1's P policy) is the new default. Vs
the old P search (two candidates, 13 chroma): P −6.6% instructions, J_real
proxy-4 −3.4% (quality +0.3% / +0.4%). Vs f06dd10's one-candidate,
7-chroma P search: P 167.6M → 160.1M (−4.4%), J_real proxy-4 −2.7%
(quality full −0.1%, low −0.2%, dCPU −4.2%, no guard). `=2` costs +3.7%
per P frame.

## Real-use features (branch `av2-layers`, 2026-11-09)

- **Temporal layers L1T2/L1T3.** The sequence header carries
  `max_tlayer_id` (no dependency map: the default lets each layer reference
  itself and lower layers) and, for layered sequences, enables the explicit
  reference map. Each P frame then names its one reference slot
  (`explicit_ref_frame_map = 1`, `num_total_refs = 1`, slot) and refreshes
  the engine's slot mask; tile-group OBUs carry the frame's `temporal_id`.
  One explicit reference keeps the tile syntax single-reference: AVM's
  implicit ranking would see several distinct pictures in the slots and
  code per-block reference indices. Flat sequences are unchanged (implicit
  references, every slot refreshed; streams byte-identical). Our decoder
  keeps eight slots (`stream::Decoder`, shared `Rc` pictures);
  `nanocodec extract --codec av2` drops OBUs above a layer
  (`nc_av2::temporal_unit_layer`). AV2 streams carry no operating-point
  set, so lower layers are checked through extracted sub-streams.
  - Gates: `tools/ci/temporal_layers_conformance.sh av2` (L1T2/L1T3, fixed
    and adaptive, four shapes incl. a 262-frame order-hint wrap, every
    operating point: ours, avmdec, dav2d bit-exact); 642×362 layered,
    random decisions and CBR through the three-decoder gate; flat 24-config
    byte identity and the 36-run matrix.
  - J_real, L1T3 vs flat (CBR ladder, 150 f, `layers.adaptive=0`,
    static_cam22 + static_meva_hospital): quality −7.8% (full −8.2%, low
    −7.4%), but the guards fail: worst-1% PSNR-Y BD +50%, worst-1% VMAF NEG
    +12.5%, flicker +0.18 dB (the coarse top-layer frames). Layering is a
    real-use option here, not a default.
- **Long-term reference, loss recovery, resolution change.** `ltr.interval > 0`
  also enables explicit references (`backend::layering`), so the LTR slot
  beside the chain and recovery frames predicted from it are just other
  slots; `supports_long_term_reference` is on. Key frames on request were
  already supported (closed-loop keys refresh every slot). A resolution
  change is a key frame with a new sequence header: our decoder (also the
  WASM path, which uses `nc_av2::Decoder`) takes the new size from it.
  - Gates: `tools/ci/realuse_conformance.sh av2` (new AV2 rows: timing,
    rate changes, four `--resize` cases incl. layered and LTR, frame
    dropping flat/layered, loss recovery by key frame and by LTR flat,
    L1T2 and L1T3, scene cuts; every stream bit-exact in ours, avmdec and
    dav2d, whose output the script crops to the conformance window per
    frame size). Long-distance LTR (136×72, 300 frames, interval 100..200,
    losses at 250..290, past the 8-bit order-hint wrap, flat and L1T3)
    through the three-decoder gate. AV2 still lacks colour signalling and
    intra refresh.

## AV1 parity (branch `av2-parity`, 2026-11-09)

The gap list of what AV1 has and AV2 lacks, done in order, each screened by
J_real against the same binary with the item off.

- **Chroma delta-q (landed, identity default).** Engine sequences set
  `uv_ac_delta_q_enabled = 1`; every frame codes one chroma delta right after
  `base_qindex` (AVM `setup_quantization`/`read_delta_q`: present flag plus a
  7-bit two's complement value, −64..63; with `separate_uv_delta_q = 0` and
  `equal_ac_dc_q = 1` it is U's AC delta, which V and DC share). Each plane's
  qindex is `transform::PlaneQindex` (AVM `av2_q_clamped`: lossy planes clamp
  to 1..255); it drives the encoder quantizer, our decoder's dequantizer and
  the chroma deblocking thresholds (`final_qindex_ac[plane]`). Lossless
  frames code zero. Random-decision frames code random deltas half the
  time. Params: `av2.chroma_delta_q` (default 0) and `av2.chroma_noise_scale`
  (2, AV1's attenuation, shared as `nc_encoder::noise_attenuated_chroma_offset`;
  the noise estimate, now `FrameContext::noise_sigma`, is wired). AV1's `keyframe_chroma_scaled` has no
  counterpart: AV2's step doubles every 24 qindex, so the same offset keeps
  the chroma/luma step ratio at the finer key qindex. AV1's −32 is about
  −16 (q100) to −21 (q255) in AV2 units.
  - Gates: recon, our decoder, avmdec and dav2d md5-identical on 640×360 and
    642×362 at q60/120/200, CBR 300, random seeds 3 and 7, L1T3, q0 (recon ==
    source), at delta 0 and −20/−12 (32/32); recon identical to the base at
    the default (one more header bit per frame).
  - J_real, same binary vs delta 0 (base 644e8c1): −20 proxy-4 −1.8%, but
    `bd_worst_vmaf_neg` +2.87 trips; −12 proxy-4 −1.4%, proxy-6 −0.5%
    (PSNR-YUV −5.2%, VMAF v1 −7.3%, NEG +1.9%, MS-SSIM +1.6%), AMBIGUOUS.
    bodycam_airport alone (150 f): −6/−12/−18/−24 J_real
    +2.8/+8.6/+16.2/+27.4%, PSNR-YUV +1.0/+4.6/+10.1/+19.7%: chroma there is
    already finer than luma (CBR 600: Y 51.9 dB, U/V 53.7 dB), so a finer
    chroma step only takes luma bits. No nonzero default passes the class
    guards; a content-adaptive offset (chroma vs luma error) is the open idea.
    A coarser +6: bodycam_airport J_real −1.5% (BETTER alone), but proxy-4
    +0.9% (PSNR-YUV +3.9%, every clip worse on J): no uniform offset wins.
- **Luma pre-transform skip (`av2.pre_tx_skip`, default off).** AV1's
  Default policy (`av1.pre_tx_skip` with `pre_tx_skip_model = 1`) in
  `pre_tx_skip.rs`: SVT's `lpd1_should_perform_tx` score, now shared as
  `nc_encoder::pre_tx_skip_score` (AV1 byte-identical), with the
  low-quantizer bands found by AV1-scale step
  (`QuantizerBand::from_av1_step`) and the energy gate on AV2's qindex. A
  skipping inter block codes no luma residual and tries only the unsplit
  layout; chroma is still coded and the block still competes with
  `skip_txfm`. No NEARESTMV in AV2: the "both nearest" bonus counts false
  (never decisive at score 70). AV1's fixed-guess RD signal (model 0, AV1
  Fast) is not ported. Params: `pre_tx_skip`, `_energy` 15, `_score` 70,
  `pre_tx_texture_scale` 8, `pre_tx_luma_dominant` 1.
  - Gates: the 16-stream three-decoder matrix with `pre_tx_skip=1`.
  - Callgrind (crowd_mot17_09 720p, q180, CLI with verify decode): P frames
    204.6M → 190.0M instructions (−7.1%), 150-frame ladder ≈ −6.6%; bytes
    −0.8% at q180 (10 f).
  - J_real vs off (dCPU −6.6%): proxy-4 −2.7% (quality +1.3%), proxy-6
    −1.4% but WORSE: class bodycam quality +5.7% (bodycam_antare PSNR-YUV
    +6.1%, MS-SSIM +7.5%), every clip worse on quality. As in AV1, low-energy
    texture on clean video is lost. bodycam_antare alone at
    `pre_tx_texture_scale` 2/4/8: quality +2.7/+3.3/+5.7%, so the texture
    allowance is not the whole loss (the energy + neighbour path also
    skips there). Left off, for joint tuning with the score and energy.

## Pan content (branch `av2-pan`, 2026-11-09)

The J_real board (938eb78) had AV2 vs our AV1 at −2.2% overall, but with
pan J +5.0% / +4.4%, worst-1% PSNR-Y +2.8% and NEG +4.6%. The evidence is
per-frame QP, bytes and Y/U/V PSNR on the board's CBR ladder: pan_jaad_0101,
pan_bdd_00cef86b, pan_jaad_0117 and pan_jaad_0223, 150 frames.

- **PSNR-YUV is mostly chroma.** At equal rate AV2's luma is −0.25..+1.2 dB
  vs AV1, but U/V are 2.5–3.8 dB lower on every pan point (AV1 codes
  `av1.chroma_delta_q = −32`). Since PSNR-YUV = (6Y+U+V)/8, that is most
  of the +37% pan_jaad_0101 PSNR-YUV BD. See "AV1 parity" for why no fixed
  chroma offset passes the guards.
- **Sub-sample vectors (landed): AV1's motion-decision defaults.** AV2 had
  no `DEFAULT_PARAMS`, so it ran the engine's legacy values: 1.1 sub-pel
  move margins, no integer-neighbour probe, no cheap-vector refinement,
  no seed gate. Fixed-QP profile, pan_jaad_0101 P frames (AV2 q174 vs AV1
  q216, equal rate), shares by area:
  - mode mix: AV2 NEAR 81% / NEW 18%; AV1 NEAREST+NEAR 82% / NEW 17%.
    About 75–80% is skipped in both. MV syntax is 10% of AV2's bits, so a
    deeper DRL would not help;
  - integer vectors (both components): 45% in AV2 against 37% in AV1.
    With AV1's values AV2 goes to 33%;
  - block sizes: AV2 16×16 / 32×32 / 64×64 = 4 / 60 / 36%; AV1 33 / 13 / 54%.
    `planner.lambda_scale = 1` (more splits) lost 0.1–0.3 dB.

  CBR ladder, 4 pans × 4 rates: luma +0.10..+0.30 dB at equal rate on every
  point, and the worst frame up as much. The biases alone give about half;
  the seed gate (0.03) costs nothing measurable. Long GOP (pan_jaad_0117,
  300 f, one key, CBR 300/600): +0.09..+0.17 dB per 50 frames at equal
  bytes, no drift. Callgrind, 10 frames 720p q180 (key + 9 P):
  crowd_mot17_09 +1.7%, pan_jaad_0117 +2.4% instructions.
  J_real proxy-4 vs f6880a5: −2.5% (full −2.7%, low −2.3%), every clip and
  every metric better, no guard (pan_jaad_0117 J −5.1%, PSNR −7.1%).
  Proxy-6 (150 f): J_real −3.1% (full −3.1%, low −3.0%) BETTER, every
  clip better on J (pan_jaad_0223 −7.7%, static_cam22 −0.7%), VMAF v1
  −2.1%, worst-1% Y −3.4%, no guard. Not counted in that: about +3% P-frame
  instructions, which at 0.6·dCPU is about +2% J.
- **Flicker: the cadence and a period-2 rate-control loop (handed to
  rate control).** At fixed qindex, AV2's per-frame bytes are as steady
  as AV1's. Under CBR, a frame coded coarser than its fine reference
  collapses to near-skip: about 400 B where the fixed-QP curve says about
  2000 B, and Y drops about 1 dB. So AV2 responds to the cadence's base/leaf
  offsets much more strongly than AV1 does (pan_jaad_0101 at 600k: flicker
  0.49 against AV1's 0.36). With `rate.cadence_period = 1` the loop still
  alternates QP 174/182 with bytes 3900/400 (flicker 0.54, while AV1 with
  the same setting is stable at 0.23). The rate-control agent's
  `rate.level_step_scale` 0.25 damps the loop with the cadence off
  (0.54 → 0.40) and does nothing with it on. A per-codec or
  response-aware cadence amplitude looks like the lever.

### Proposal: engine motion defaults in nc-encoder

**Done (engine-cpu agent, 2026-11-09):** these are now the engine defaults
in `params.rs`; AV1 and AV2 dropped their copies, HEVC keeps its 0.05 seed
gate and pins the legacy 1.1 margins, H.264 and VP9 pin every legacy value,
and HEVC `fast` pins the margins itself. `nanocodec params --codec X` is
unchanged for all five codecs and streams are byte-identical (5 codecs x 2
clips x 2 QPs + CBR; AV1 Fast, HEVC Fast, hevc-better, h264-balanced).

AV2 (until this landing) and VP9 drifted from AV1 because each codec copies
AV1's engine-parameter values into its own `DEFAULT_PARAMS`, and a codec
without the copy silently runs the legacy values. The fix: make the
measured quality point the engine's own default in `nc-encoder`
(`params.rs`: `subpel_move_bias`, `subpel_move_bias_nonzero` and
`subpel_fractional_bias` 1.0, `codec_fullpel_probe` 1,
`refine_cheap_vector` 1 with `refine_cheap_min_lambdas` 0.05, and
`codec_subpel_seed_lambdas` 0.03). Each codec then overrides only what it
has measured: H.264 keeps 1.1 margins if its screen says so, and HEVC its
0.05 seed gate. The AV1 and AV2 `DEFAULT_PARAMS` lose these entries
(byte-identical streams). Fast presets that pin the legacy values keep
pinning them explicitly. Each codec's change needs a byte-identity check,
or a J_real screen where its effective value changes (H.264, VP9).

## Quality vs our AV1: board status and next levers (2026-11-09, handover)

The objective "AV2 <= our AV1" (J_real board row) is failing again since
AV1 gained its P-frame trellis (cdd7bfba) and other Default changes the
same day. Board history (VAL 11 clips, 150 f, CBR ladder 150-1200;
`python3 -m nceval.realuse board --rows nanocodec-av2` with a private
NC_WORK, 4 parts plus a final pass; script pattern in
~/nanocodec-data/work/av2-quality/board.sh):

| AV2 build | J_real vs AV1 | Notes |
|---|---|---|
| b34173d (morning) | -9.3% full | only flicker failed |
| d0e3304 (cadence 0.7) | -6.9% | every guard passed |
| 8c3c2cc1 | +6.9% | AV1 +0.2..0.9 dB per point; AV2 unchanged (per-point check) |
| f5bad49d | +3.9% (full +3.9 / low +3.8) | page reports/realboard-2026-11-09-1507.md |
| 1ef2e867 (chroma RD by step, key DC −16) | +2.4% (full +2.6 / low +2.2) | page reports/realboard-2026-11-09-1634.md; PSNR-YUV +6.1% (was +12.3), NEG +0.4, MS-SSIM +1.4; bodycam +5.3/+6.4 (NEG +11%, MS-SSIM +14%: chroma over-weighted there), static −5.3; periodic pulse +0.32 dB |
| bb2e8022 (+ adaptive chroma weight 26491a59, exact CPU cuts) | +0.9% (full +1.1 / low +0.6) | page reports/realboard-2026-11-09-1754.md; PSNR-YUV +3.5%, NEG −0.4%, MS-SSIM +0.3%; bodycam +0.4/+2.0 (was +5.3/+6.4), lowlight +5.6/+2.7, static −6.3; guards left: periodic-key pulse (lowlight +0.91, crowd +0.63, bodycam +0.43 dB), static worst-1% (NEG +9.0%, Y +7.3%), pan worst-1% NEG +5.0%, lowlight class quality +5.6% |
| 962cb1d9 (+ key_level_offset 3, first-key boost 3) | −0.0% (full +0.5 / low −0.5) | page reports/realboard-2026-11-09-1939.md; PSNR-YUV +2.8%, NEG −0.6%, MS-SSIM −0.7%, worst-1% Y −3.1% / NEG +0.7%; periodic pulse −0.27 dB (was +0.36), first key +0.79 dB (report); static −9.1/−10.0 (worst-1% Y −3.4%, was +7.3), bodycam +0.9/+2.3, crowd +0.6/−0.5, pan +3.9/+2.3, lowlight +6.1/+3.3; guards left: lowlight quality +6.1%, pan worst-1% NEG +6.0%, lowlight worst-1% Y +4.4% / NEG +4.3%; buffer overrun frames 154 vs AV1 40, no non-compliant point |

Landed for quality since 8c3c2cc1: chroma_delta_q -16 (99852568), first-
key lookahead 0.5 (b00557f8, RC agent), frozen estimates (6eabb4af), P-
frame trellis on the coded block, lambda x1 (f5bad49d, see trellis.md).

At f5bad49d: NEG -0.8%, MS-SSIM +0.3% (level), PSNR-YUV +12.3%, worst-1%
Y -1.1%, worst-1% NEG +3.5%, first key +0.54 dB, periodic key +0.36 dB
behind; classes static -4.0%, bodycam +3.6%, crowd +5.3%, lowlight
+6.6%, pan +8.2%. The deficit is PSNR-YUV (chroma-weighted) and key
frames. Next levers, each J_real-screened with the 2:1 weighted dCPU:

1. Stronger chroma: chroma_delta_q -20/-24 and/or chroma_noise_scale 0
   (the -16 default is noise-attenuated, likely why lowlight and pan keep
   the chroma gap). Trades against NEG/MS-SSIM.
2. Key-frame quality: keyframe_step_permille (fixed-QP key boost 240) and
   how rate control picks AV2's key QP vs AV1's; AV1 also gained key
   directional tools today.
3. Per-plane PSNR on the board points (Y vs U/V) to size chroma vs luma.

CPU after the trellis (+12.8% weighted on AV2): re-measure the
rate-matched ratio (jratio2.sh pattern: AV2 vs AV1 Default and vs AV1
quant.trellis=0) after these; it was ~1.57x like for like at 8c3c2cc1.

## Chroma and DC quantizers (branch `av2-next`, 2026-11-09)

Tools (the session scratchpad was wiped; kept in
`~/nanocodec-data/work/av2-next/tools/`): `planes.py` (Y vs chroma split
of cached board points), `qp.py` (quick encode with per-plane PSNR through
a FIFO, `DUMP`/`SEG` for per-frame and long-GOP trends), `gate.sh` +
`crop.py` (recon / ours / avmdec / dav2d md5 gate), `cg2.sh` (x86 callgrind
rate-matched CPU). Screen logs and the board work dir sit beside them;
the Jetson ratio scripts are `~/nanocodec-scratch/jratio2.sh` and
`~/nanocodec-scratch/av2-next/jratio-nt.sh` on the Jetson.

**Per-plane split of the f5bad49d board** (cached points; chroma
C = (8·PSNR-YUV − 6·Y)/2 from the sequence means; script pattern in the
`~/nanocodec-data/work/av2-next/tools/planes.py`). At equal rate vs our AV1, AV2's luma is
level or better on 9/11 VAL clips (BD-Y static −11%, pan/crowd −3%;
bodycam +10%, lowlight +3%), but chroma is 0.6..3.8 dB lower on 10/11
(bodycam_airport is the exception: +3.4 dB, where AV2 over-spends chroma).
Luma's share of the dB gap in PSNR-YUV (6dY/8) is +0.1..+0.25 dB in AV2's
favour on crowd/pan/static/handheld; chroma's (2dC/8) is −0.4..−0.8 dB:
the PSNR-YUV deficit is chroma. Key frames: AV2 key Y is −0.5 dB on
crowd/static/bodycam, +1.7..2.1 dB on pan/handheld/lowlight_bdd.

**Why.** P-frame chroma decays much faster than AV1's (crowd_mot20_06 CBR
600, 60 f: key→frame 59 −7.0 dB vs AV1 −4.2), and AV2's chroma barely
responds to a finer chroma qindex (−40: +0.8 dB P chroma; fixed q160 with
−64: P chroma still ~44 dB against a 52 dB key). Not the cause (each
measured on crowd/pan): noise attenuation (sigma 0 there), skip estimate,
texture zero test, inter rounding 48, chroma deblock/CDEF, a chroma-only
inter candidate (removed), interpolation (AVM regular/4-tap = AV1's). AV1
at chroma delta 0 still has +1.5 dB chroma over AV2 at −16. Partly: the
block decisions and chroma trimming priced chroma at the luma λ, undoing
the finer step (fixed below); AV1 has much finer DC steps (its DC table
is 0.61× AC at q200; chroma DC 0.39× luma AC with −32), but uniform DC
deltas hurt bodycam (below). The rest is open: AV1 codes chroma whenever
it quantizes nonzero (no RD against skip), AV2's block RD drops it with
the luma decision; AV1's partitions are smaller on crowd.

- **`av2.chroma_rd_by_step` (default 1, 8ac57fed):** chroma SSE in inter
  block decisions (skip vs coded, layouts, skip estimate) and chroma
  trimming weighted by (luma step / chroma step)², as the chroma trellis λ
  already was. J_real proxy-6 −1.6% BETTER (PSNR-YUV −5.5%, NEG +0.6%,
  MS-SSIM +0.1%, every clip better on J), no guard, pulse +0.01 dB;
  callgrind −0.5%; long GOP +0.08..+0.19 dB YUV per 50 frames, no drift.
  `av2.chroma_distortion_weight` (1) scales it.
- **DC quantizer deltas (syntax, 8ac57fed):** engine sequences code
  `equal_ac_dc_q = 0` (zero base DC deltas) and per-frame `y_dc_delta_q` /
  `u_dc_delta_q` (`transform::QuantDeltas`, `Qindices` per plane; trellis
  and trimming use the per-position step). `av2.dc_delta_q` −16 on every
  frame: proxy-6 +0.5%, bodycam class guard (+3.2%): off (removed 2026-12-02, param purge round 2).
- **`av2.key_dc_delta_q` −16 (key frames only, default):** J_real TRAIN
  −0.6% BETTER (full −0.5 / low −0.7; PSNR-YUV −0.8%, NEG −0.5%, MS-SSIM
  −0.2%, worst-1% NEG −1.1%; every class better), periodic-key pulse
  +0.05 dB, first key +0.04 dB; key frame instructions −0.2%.
- **Board at 1ef2e867:** J_real +2.4% vs our AV1 (from +3.9%); the step
  weight fixed most of the PSNR-YUV gap (+12.3% → +6.1%) but costs
  bodycam (bodycam_airport's chroma is already near luma's error). Guards
  still tripped: bodycam class (+6.4% low), static worst-1% (Y +8.4%, NEG
  +9.6%), periodic-key pulse (lowlight +0.91, crowd +0.62, bodycam +0.49
  dB). The adaptive weight below targets bodycam directly.
- **`av2.chroma_weight_adapt` 0.67 (default):** the chroma weight from the
  previous frame's MSE_Y / MSE_C (row subsample after the loop filters) ×
  gain, clamped 0.25..16, in place of the step weight (`chroma_weight.rs`).
  J_real TRAIN vs 0: −0.4% BETTER (full −0.4 / low −0.5; PSNR-YUV −2.2%,
  NEG +0.7%, MS-SSIM +0.4%; pan −1.2%, lowlight +0.3%, texture +0.2%), no
  guard, periodic-key pulse −0.07 dB; callgrind +0.2%; long GOP (300 f
  one key, 360p CBR 300) +0.03..+0.08 dB YUV per 50 frames, no drift. It is
  aimed at bodycam_airport (VAL), where chroma is near luma's error; the
  next board shows whether it pulls that clip back. Gain 0.4 is untried.
- **Rejected:** `chroma_delta_q` −24 (with by-step): proxy-6 −0.5%
  AMBIGUOUS, NEG +1.6%, MS-SSIM +1.5%, worst-1% worse on every clip;
  stopped before TRAIN. The uniform offset trades luma metrics for
  PSNR-YUV almost one for one.
- **Rationale of the adaptive weight:** under PSNR-YUV the
  marginal value of chroma SSE relative to luma is about
  (4/6)·MSE_Y/MSE_C: ~10 on crowd/pan (chroma 12..18 dB above luma), ~0.7
  on bodycam_airport (chroma 3 dB above). A per-frame weight from the
  previous frame's plane errors pushes chroma where it is cheap and pulls
  it back on bodycam.

## Periodic-key pulse and lowlight (2026-11-09, av2-next)

**Pulse breakdown** (`~/nanocodec-data/work/av2-next/tools/pulse.py` on the
bb2e8022 board's periodic-key pass, `realwork6/realuse/f150-ip48|ip60`;
pulse = key PSNR-Y − median of the 8 P frames before it):

| Clip, rung | AV1 pulse / key:P bits | AV2 pulse / key:P bits |
|---|---|---|
| lowlight_pp22_049 127 / 254 | +1.98 / +2.39 dB, 12.4x / 11.4x | +2.73 / +3.48 dB, 14.2x / 13.6x |
| crowd_pp22_051 127 / 254 | +0.28 / +0.17 dB, 12.8x / 11.6x | +0.79 / +0.93 dB, 14.3x / 13.9x |
| bodycam_airport 150 / 300 / 600 | +2.86 / +2.29 / +2.31 dB, 21 / 16 / 12x | +2.87 / +2.86 / +2.99 dB, 21 / 21 / 18x |
| pan_bdd_00cef86b 150 / 300 | +4.43 / +4.38 dB | +4.01 / +4.27 dB |

AV2's periodic keys take ~15-50% more bits relative to its P frames, so they
stand further above them; the first P frame after a key drops about as
much as AV1's (−0.3..−1.4 dB). The knob is the rate controller's key floor
`rate.key_level_offset` (6 QP units: later keys never coarser than the
inter level minus 6, scaled by the static-block share). Quick 150 f runs
at 254 kbps, key every 48 (lowlight / crowd pulse, PSNR-YUV, kbps):

| key_level_offset | lowlight | crowd |
|---|---|---|
| 6 (default) | +3.48 dB, 40.888, 269.7 | +0.93 dB, 35.762, 271.8 |
| 4.5 | +2.59, 40.786, 266.8 | +0.76, 35.711, 270.7 |
| 3 | +1.88, 40.652, 264.4 | +0.52, 35.655, 269.5 |
| 0 | +1.35, 40.548, 262.9 | −0.46, 35.473, 266.9 |
| static scaling 0 | +4.02, 40.938, 271.8 | +3.01, 36.236, 287.3 |

Lower floors cut the pulse but give up some quality at equal rate on
2 s GOPs (the main J_real pass has no later key, so only the periodic pass
sees it). `key_dc_delta_q` is not the cause (0: +3.41 vs +3.48 dB).
J_real screen of 3 (TRAIN, k 0.1): main pass identical (+0.0%, no later
key in a 150-frame clip with a 10 s key period), periodic-key pulse −0.29 dB:
NEUTRAL by the screen rule. Against the board's +0.36 dB pulse vs AV1 that
would pass the 0.25 dB guard, but it costs quality on 2 s GOPs that J_real
does not score (the 150 f runs above: about −0.1..−0.2 dB at equal rate).
**Adopted (coordinator decision, av2-next3):** AV2 `DEFAULT_PARAMS`
`rate.key_level_offset` 3. Real use keys every ~10 s, where the pulse is
visible and the 2 s cost does not apply. Confirmation on the current code
(TRAIN periodic-key clips, 150 f, vs the same binary at 6): main pass
identical, periodic-key pulse −0.29 dB (crowd_mot17_09 −0.67, static_cam22
−0.82, texture_aerial −0.25 dB; bodycam, lowlight_bdd and pan unchanged:
the floor is not binding there). Long GOP, 600 f 720p CBR 600, 6 → 3:

| Clip, key period | PSNR-YUV | pulse |
|---|---|---|
| long_crowd_mot20_02, 2 s (50 f) | 36.545 → 36.434 (−0.11 dB) | +2.75 → +2.14 dB |
| long_crowd_mot20_02, 10 s (250 f) | 36.707 → 36.647 (−0.06 dB) | +4.03 → +2.96 dB |
| long_bodycam_airport_seg2, 2 s / 10 s | identical | identical |

No drift (per-100-frame means track within 0.17 dB). Three-decoder gate
(recon, ours, avmdec, dav2d md5): lowlight/crowd/static/pan CBR with keys
every second, q180, random decisions: 6/6.


**First-key boost (av2-next3, adopted):** at the engine's
`rate.first_key_boost_scale` 2.5 AV2's first key lands ~15% smaller than
AV1's on the same loan (board points, static_cam29 262: 26.9 vs 31.6 kB,
key Y −0.42 dB; lowlight_pp22_049 254: 19.3 vs 22.6 kB, −0.37 dB) and P
frames of still scenes inherit it: static_cam29's worst-1% frames (49, 99,
149) sit at the clip's mean luma deficit, so the static worst-1% guard is
the key's quality spread over a steep static RD curve. AV2 override 3.0:
J_real TRAIN 150 f vs 2.5 −1.4% BETTER (full −1.2 / low −1.6; static
−3.8%, lowlight −1.6%, texture −1.6%, bodycam +0.5%; worst-1% Y static
−6.5%, NEG −6.7%), no guard, periodic pulse −0.02 dB, first-key pulse
+0.40 dB (report only); buffer overrun frames 49 vs 13 (no non-compliant
point). 3.5: −2.7% (static −8.4%) but bodycam +1.1%, overrun frames 138:
kept at 3.0 since CBR is a ceiling; 3.5 is the coordinator's call. Long GOP
(600 f, one key, CBR 300): long_static_chirla 2.5/3.0/3.5 PSNR-YUV
39.60/39.59/39.52, long_crowd_mot20_02 33.71/33.76/33.78; no drift. Gate
(recon, ours, avmdec, dav2d) 4/4; default streams byte-identical to
`--param rate.first_key_boost_scale=3` on the previous build.

**Lowlight class (+5.6% / +2.7% vs AV1):** at bb2e8022, lowlight_pp22_049's
loss is luma (BD-Y +6.7%, −0.29 dB at equal rate; chroma level),
lowlight_bdd_00ce95b0 is chroma (−1.0 dB) plus key frames. AV2
`inter_rounding_q7` 44 and trellis λ 0.6 do nothing measurable on
lowlight_pp22_049 at 254 kbps.

Diagnosis at matched rate (av2-next3; quick 150 f CBR encodes with
`tools/qp.py`, per-plane PSNR; AV1 from the same binary):

- **Keys:** both clips' first keys differ from AV1's (pp22_049: 15%
  smaller, −0.4 dB; bdd: 35% larger under the 0.5 lookahead cap vs AV1's
  0.3). The first-key boost above covers the first.
- **lowlight_pp22_049 luma:** the gap grows with rate (254: −0.12 dB Y,
  1015: −0.66 dB Y with chroma +0.5 dB). Not the chroma weight (adapt 0.4:
  same), DC delta −16 (−0.03 dB), rounding 44 (0), trellis off (−0.10).
  Small gains: `inter_tx_types` 1 (+0.08 dB YUV), CDEF row period 2
  (+0.04..+0.09), λ 0.10 (+0.03), each with CPU. CDEF matters (off:
  −0.87 dB Y) but richer strength sets do not (luma secondary 3, eight
  luma primaries, chroma primaries 0..13 with secondary 2, eight sets:
  all within ±0.04 dB). Open; structural (partition / transform choice
  on grain at high rate).
- **lowlight_bdd_00ce95b0 chroma** (−1.2 dB on P frames at equal luma,
  300 kbps): insensitive to every RD weight (`chroma_distortion_weight` 4
  +0.06 dB YUV, chroma trim off, skip estimate off, chroma CDEF
  candidates: all ≤ +0.05), responsive only to the chroma quantizer
  (`chroma_delta_q` −24 with noise scale 0: chroma +0.7 dB, YUV +0.08;
  an extra chroma DC delta −12 / −24 (patch
  `work/av2-next3/wip-chroma-dc.patch`): chroma +0.3 / +0.4 dB, YUV +0.04
  / +0.06, bodycam_airport −0.03). At equal rate AV1 runs qindex
  200..217 on P frames, AV2 162..176. Steps (AV2's table / 8): luma AC
  AV1 639 vs AV2 528, luma DC 389 vs 528, chroma AC 408 vs 376, chroma DC
  280 vs 376: AV2 spends on fine AC where AV1 spends on fine DC. AV1's P
  chroma recovers over the GOP (frame 10 → 59: 43.0 → 44.5 dB), AV2's
  stays at 42.4..43.0. The same chroma deficit (−0.7..−2.9 dB, luma
  level or better) shows on 9/11 VAL clips; bodycam_airport is the
  reverse (+2..+4.6 dB chroma).
- **Pan worst-1% NEG** (pan_jaad_0101 600 kbps, worst frames 46/47): the
  QP cadence's leaf frames. AV2 leaves (+4 qindex) take 0.28x the base
  frame's bits where AV1's (+6..7) take 0.47x; frames 47/49/53 get
  0.55..0.65x AV1's bits. `rate.cadence_scale` 0.5 leaves the mean level
  (32.52 dB both); its worst-1% effect needs a J_real screen.

## Quality session, night of 2026-11-09 (branch `av2-quality2`)

Board at 2a44c10e (`reports/realboard-2026-11-09-2116.md`) is unchanged from
962cb1d9: J_real −0.0% vs our AV1 (full +0.5 / low −0.5); lowlight
+6.1/+3.3, pan +3.9/+2.3, static −9.1/−10.0; PSNR-YUV +2.8%, NEG −0.6%,
MS-SSIM −0.7%. Per clip, PSNR-YUV is +9..+13% on pan, crowd_mot20_06 and
both lowlight clips (chroma), bodycam_airport the reverse (PSNR-YUV −27%,
NEG +15%, MS-SSIM +30%), lowlight_pp22_049 worse on every metric (+8..9%).
Scripts: `~/nanocodec-data/work/av2-quality2/` (`board.sh`, `screen.sh`,
`tools/ccso_oracle.py`, `tools/wiener_oracle.py`).

**Session summary and next levers (2026-11-10, 02:30).** Landed: the
gap-adaptive chroma offset (d47c885f slope 1, c43fb055 slope 2; VAL −1.2%,
no CPU). Landed and reverted: λ 0.1 + chroma −20 (8b79b49e → d253ebeb,
VAL static_otw_homes390 +16.6%; homes390 at 600 kbps: Y −0.21 dB at −0.8%
rate). Board vs our AV1: −0.0% (2a44c10e) → −1.6% (c43fb055) → −1.25% at
86e78ee7, where the CPU agent's `av2.trial_distortion` 1 (d95e83ee) costs
bodycam_airport (NEG +15.9% vs AV1) and lowlight_pp22_049 (+10.8%); that
agent reverted it to 0 (ca37473c; a fixed variant still lost ~5% on
airport at val-proxy), so the board is back to c43fb055's −1.6%
(`reports/realboard-2026-11-10-0158.md` shows the regression).
Diagnosis for what is left:

- Intra is level or better than AV1 (pan_jaad_0101 all-key at fixed QP:
  AV2 q160 22.7 Mb/s Y 39.71 vs AV1 q185 23.1 Mb/s 39.81; q140 beats AV1
  q160 by 0.7 dB at +3% rate). Inter is not: fixed-QP P frames lose ~0.4 dB
  Y at equal rate on pan_jaad_0101 (~9% bits) and ~0.15 dB on
  lowlight_pp22_049 (~6%). Loop filters are not the cause (deblock off
  −0.03 dB, AV1 loop filter off −0.03 dB); neither are filter choice,
  sub-pel walk, NEW-vector pricing, split policy, max block size, rounding
  (all within ±0.05 dB at fixed QP).
- The structural candidates, each a larger job: (1) more MV predictors.
  Our sequence disables temporal, bank and derived candidates, so only two
  spatial vectors reach the DRL; AV1 has NEAREST/NEAR plus the DRL. A full
  AVM `setup_ref_mv_list` (extra search, derived candidates) with a larger
  `max_drl_bits`, conformance-gated, is the first thing to try for
  pan/lowlight. (2) AV2 skip mode is compound-only (NEAR_NEARMV, two refs),
  so it needs compound prediction first. (3) TCQ and parity hiding
  (coefficient coding: coordinate with the CPU agents, who own
  `coeff/*` and `block_coder.rs`).
- A static-aware λ could keep λ 0.1's gain on moving content (TRAIN quality
  −0.1%, worst-1% Y −0.8%) without homes390's loss; the backend would need a
  static-share signal (the engine has one for the cadence).
- Pan worst-1% NEG (+5.3% vs AV1 at head) is a hard segment (frames 38–55
  of pan_jaad_0101), where AV2 is 0.3–0.5 dB below AV1 at the same bits.
  It is the inter gap above, not a cadence collapse.

**Adopted: chroma offset from the luma/chroma error gap**
(`av2.chroma_delta_gap_slope` 1, `av2.chroma_delta_gap_pivot` 10 dB,
`chroma_weight::adaptive_offset`). Every uniform chroma lever trades
PSNR-YUV against NEG/MS-SSIM one for one under J_real (below), but the
per-class optimum differs: pans gain from finer chroma, bodycam_airport
from coarser (its chroma is only 4 dB cleaner than luma). The previous
frame's MSE_Y / MSE_C (already measured for `chroma_weight_adapt`) moves
the chroma AC offset by −1 qindex per dB of gap above 10 dB (±16 at most).
Probes, 150 f CBR: pan_jaad_0101 600 kbps chroma +0.45/+0.67 dB at equal
luma (YUV +0.14 dB); bodycam_airport 300 kbps luma +0.13 dB, chroma −0.2.
J_real TRAIN (k 0.1) vs 0: **−0.3% BETTER** (full −0.3 / low −0.3; PSNR-YUV
−0.7%, NEG −0.1%, MS-SSIM −0.2%; pan −1.2%, static −0.6%, texture −0.4%,
crowd +0.2%), worst-1% Y −0.3% / NEG −0.4%, no guard, periodic-key pulse
+0.05 dB; proxy-6 −0.3%. No extra work. Long GOP (one key, 600 f): long_pan_bdd_00c12bd0
600 kbps YUV per 200 f −0.04/+0.06/+0.09 dB, long_crowd_mot20_02 300 kbps
−0.03/−0.05/−0.04 dB, luma identical, no drift. Gate (recon, ours, avmdec,
dav2d): pan/airport CBR, crowd q160, lowlight keys every 10, random
decisions: 5/5 (landed d47c885f at slope 1).

**Slope 2 (default since the next landing):** J_real vs slope 1, TRAIN
**−0.4% BETTER** (full −0.4 / low −0.3; PSNR-YUV −0.8%, NEG −0.2%,
MS-SSIM −0.2%; pan −1.2%, static −1.0%, lowlight −0.4%, texture +0.4%),
worst-1% +0.1% / +0.1%, no guard, periodic-key pulse −0.07 dB; proxy-6
−0.5%. Long GOP (one key, 600 f), YUV per 200 f vs slope 1:
long_pan_bdd_00c12bd0 600 kbps −0.03/+0.05/+0.11 dB, long_crowd_mot20_02
300 kbps −0.06/−0.05/−0.06 dB (luma +0.00..+0.04), long_bodycam_airport_seg2
300 kbps +0.05/0.00/+0.04 dB; no drift. Slope 3 probes: crowd chroma keeps
falling with no luma gain (its gap sits just under the 10 dB pivot); pivot
8 is untried by screen (probes: crowd YUV +0.10 dB, airport −0.04 dB;
with slope 2 at 8b79b49e: crowd chroma +0.5 dB but luma −0.04, airport
luma −0.09: a trade, not screened).

**VAL confirmation of both gap landings** (c43fb055 vs 2a44c10e, `--clips
val`, full gate): val-proxy-5 −2.2%, all 11 natural VAL clips **J_real
−1.2% BETTER** (full −1.3 / low −1.1; PSNR-YUV −1.8%, NEG −0.8%, MS-SSIM
−1.1%; bodycam −4.7%, pan −1.7%, lowlight −0.4%, crowd +0.1%, static
+0.4%), worst-1% Y +0.3% / NEG +0.8% (pan_bdd_00cef86b +6.9% alone), no
guard, periodic-key pulse −0.00 dB. Board vs our AV1 at c43fb055: J_real
−1.6% (full −1.2 / low −1.9; `reports/realboard-2026-11-09-2348.md`): bodycam
−5.1/−2.9 (was +0.9/+2.3), pan +1.7/+0.2 (was +3.9/+2.3), lowlight
+5.7/+3.1, static −8.9/−9.6; PSNR-YUV +0.8% (was +2.8); open: pan worst-1%
NEG +8.0%, lowlight class and worst-1%.

**AV2 loop-filter tools AV1 lacks: oracles say no.** Both oracles stream
our CBR recon through a FIFO (nothing on disk) and fit the best case per
frame against the source, 12..20 frames, lowlight_bdd_00ce95b0 300,
lowlight_pp22_049 254, crowd_mot17_09 600, bodycam_airport / pan_jaad_0101
300 kbps:

- CCSO (cross-component sample offset, AVM `ccso.c`), every filter support,
  threshold, band count and offset scale per frame and plane, offsets
  quantized to AVM's set: +0.04..+0.06 dB Y, +0.00..+0.14 dB U/V, for
  ~230 bits/frame of offset table (1% of a 600 kbps frame, more at lower
  rates). Net about zero; not implemented.
- Wiener restoration (frame-level least-squares symmetric 7×7 luma / 5×5
  chroma, per-128 unit on/off for free): +0.07..+0.09 dB Y, +0.03..+0.14
  dB chroma before coefficient bits, with a full-frame 7×7 filter's CPU.
  Not worth AVM's restoration syntax.
- CDEF on skipped transforms (AVM `enable_cdef_on_skip_txfm` adaptive,
  `cdef_on_skip_txfm_frame_enable` on every frame; patch kept at
  `work/av2-quality2/wip-cdef-on-skip.patch`): lowlight_pp22_049 600 kbps
  Y −0.35 dB, crowd_mot17_09 −0.13 dB with the sampled search; with every
  row searched (`cdef_search_row_period` 1) still −0.10 dB vs off. Rejected.

**DC quantizer following AV1's DC/AC ratio** (P-frame `y_dc_delta_q` from
AV1's `Dc_Qlookup/Ac_Qlookup` ratio at the same AC step: about −6 at AV2
qindex 100, −15 at 160, −18 from 172): proxy-6 J_real +0.4%, PSNR-YUV
−1.9% but NEG +1.6%, MS-SSIM +1.3%, worst-1% NEG guard (+2.35; bodycam_antare
+6.9%). A finer luma DC costs AV2 luma AC detail. Code removed.

**λ 0.10 alone** (`av2.lambda_per_step_squared`, 0.135 = AV1's value,
never retuned for AV2): luma +0.08..+0.09 dB at equal rate on pan,
crowd and lowlight (fixed QP pan: +0.12 dB Y at equal rate), but chroma
−0.3 dB as the rate controller's coarser qindex reaches chroma. J_real
TRAIN vs 0.135: +0.0% (WORSE by the rule): NEG −1.1%, MS-SSIM −0.4%,
worst-1% Y −1.6% / NEG −1.2%, PSNR-YUV +1.8%; −0.8% instructions.

**Reverted: λ 0.10 with chroma offset −20** (landed 8b79b49e, reverted after VAL): the finer
chroma offset gives back what the lower λ costs chroma. Probes 150 f CBR:
Y and YUV up on pan, crowd, lowlight_bdd and bodycam_airport. J_real TRAIN
vs c43fb055: **−0.1% BETTER** (−0.2% with the −0.8% instructions at k
0.1; full −0.1 / low −0.1; PSNR-YUV −0.5%, NEG −0.1%, MS-SSIM +0.3%),
worst-1% Y −0.8% / NEG −0.4%, flicker 0, periodic-key pulse −0.18 dB, no
guard (proxy-4 −1.1%, proxy-6 −0.6%). Long GOP (one key, 600 f), YUV per
200 f: long_pan_bdd_00c12bd0 600 kbps +0.03/+0.05/+0.03 dB,
long_crowd_mot20_02 300 kbps +0.05/+0.05/+0.07, long_static_chirla 150
kbps +0.15/+0.13/+0.03; no drift. **VAL screen vs c43fb055: WORSE**,
J_real +2.3% at val-proxy-5: static_otw_homes390 +16.6% (PSNR-YUV +20.5%,
NEG +14.0%, MS-SSIM +15.2%; static class guard) while the other four
classes gained (−0.3..−1.5%). The board agreed (static −8.9 → −6.1 vs AV1).
A lower λ spends on a static low-rate scene's residual what its slow
refinement needs; a static-aware λ (or λ by quantizer) would be the way to
keep the moving-content gain. Reverted.

**Chroma rounding offset** (a chroma-only addition to the rounding offset,
+16 so P chroma rounds at 48/128 like AV1; key chroma at 64): J_real TRAIN
−0.1% (full −0.0 / low −0.2), BETTER by the rule but neutral: PSNR-YUV
−2.3%, NEG +1.2%, MS-SSIM +1.1%, worst-1% Y +1.3% (15/18 clips worse),
VMAF v1 −6.6% (reported only). Like every chroma lever so far (chroma
delta-q, DC deltas, chroma weights) it trades chroma bits for luma metrics
one for one under J_real. Not landed (it needs a block_coder hook for
−0.1%).

**Chroma DC delta −16** (the av2-next3 `wip-chroma-dc.patch`, extra
`u_dc_delta_q` on every frame; AV1's chroma DC sits ~30 qindex below AV2
luma at P-frame steps): proxy-6 J_real −0.3% (PSNR-YUV −2.9%, NEG +1.2%,
MS-SSIM +1.1%), worst-1% NEG guard +2.30: the same one-for-one trade.

**Switchable filters 2 + psy 0.25** (k 0.1 makes the earlier +0.3% at
k 0.6 worth a recheck): +6.0% instructions (crowd CBR 600, 30 f; psy
alone +1.1%); proxy-4 J_real −0.0% (crowd +1.8%, pan −1.8%). Stopped.

**Deeper QP cadence** (`rate.cadence_scale` 1.0 vs AV2's 0.7): +0.09 dB
YUV on lowlight_pp22_049 and crowd at 600 kbps, proxy-4 J_real −0.6%, but
worst-1% NEG +3.8 and flicker +0.07 dB trip their guards. AV1's deeper
cadence passes them; AV2's leaf frames collapse further (pan section above).

**CDEF search sampling** (`cdef_search_row_period`, crowd_mot17_09 CBR 600
30 f callgrind): 4 +3.8%, 2 +10.5%, 1 +25.6% instructions; period 4 gives
about +0.03 dB YUV on lowlight_pp22_049 and crowd (≈ −0.6% BD): J ≈ −0.2
at k 0.1, not screened.

**Lowlight_pp22_049 luma** (600 kbps, AV2 Y 41.41 vs AV1 41.87 dB at
equal rate): none of trellis λ 0.6, inter rounding 48, skip estimate and
zero test off, split always, planner λ 1, inter_tx_types 2, trellis off,
psy 0.25, deblock off, λ×0.75/0.5, decision λ 0.7 moves Y by more than
±0.09 dB. At fixed QP the gap is ~0.15 dB Y (6% bits); the rest is rate
allocation: AV1's CBR cadence is much deeper (P qindex 99..143, base frames
3.6x a leaf's bytes) than AV2's (108..129, 2.5x).

## CPU target (2026-11-09)

Target (Mark, via the coordinator): AV2 <= ~1.2x our AV1 Default's CPU,
rate-matched, with Jetson and x86 weighted 2:1. Rank CPU work by about 2:1
Jetson:x86, use that weighted dCPU in J_real screens, and do not land a
change that costs x86 more than ~1% unless the Jetson gain clearly
outweighs it. Rate-matched means the same CBR target, not the same QP: at
equal rate AV2 runs a finer quantizer than AV1, so its ratio is higher than
the fixed-QP one (P frames at q181: 1.43x x86).

How to measure:
- Jetson: `jratio.sh` style rotated rounds on core 3 under the exclusive
  lock (`~/nanocodec-data/jetson-timed.sh`), crowd_mot17_09 720p 150 f,
  `--bitrate 300|600|1200 --intra-period 300`, user+sys CPU per frame.
  Builds go through `jetson-build.sh` (shared lock); perf report and
  annotate run unlocked under `nice -n 19`.
- x86: callgrind, same clip and targets, 60 f.

| Build | Jetson 300 / 600 / 1200 | x86 300 / 600 / 1200 | Weighted |
|---|---|---|---|
| 6c8529bf | 1.71 / 1.70 / 1.67 | 1.80 / 1.78 / 1.68 | ~1.72x |
| 1227521a (narrow records cd3cbdd1, skip estimate) | 1.65 / 1.68 / 1.66 | 1.73 / 1.75 / 1.69 | ~1.69x |
| 8c3c2cc1 (luma cache 1022490f, MV memo d015894c, cheap P intra) vs AV1 without trellis | 1.56 / 1.58 / 1.58 | 1.57 / 1.61 / 1.57 | ~1.57x |
| 8c3c2cc1 vs AV1 Default (P-frame trellis since cdd7bfba) | 1.41 / 1.37 / 1.31 | 1.46 / 1.43 / 1.34 | ~1.38x |
| 1ef2e867 (AV2 trellis f5bad49d, chroma RD, key DC) vs AV1 Default | 1.59 / 1.61 / 1.59 | 1.60 / 1.62 / 1.60 | ~1.60x |
| 1ef2e867, both `quant.trellis=0` (engineering pair) | 1.55 / 1.57 / 1.55 | 1.57 / 1.60 / 1.55 | ~1.56x |

At 1ef2e867 (Jetson 150 f, 3 rotated rounds, `~/nanocodec-scratch/jratio2.sh`;
x86 callgrind 60 f, `~/nanocodec-data/work/av2-next/tools/cg2.sh`) the
ratio is far above the 1.2x target. Both codecs now run a P-frame trellis
in Default, so the like-for-like ratio is AV2 Default vs AV1 Default
(~1.60x; coordinator, 2026-11-09). "vs AV1 trellis=0" alone is no longer
fair; the engineering pair runs both with `quant.trellis=0` (~1.56x, flat
since 8c3c2cc1's ~1.57x). The chroma RD weight (−0.5%) and key DC delta
(−0.2% key) are CPU-neutral.
Stage profile at 1ef2e867 (callgrind self cost, crowd_mot17_09 720p CBR
600, 31 frames with one key, CLI encode incl. its verify decode): AV2
6.43G vs AV1 4.00G instructions. The biggest differences: coefficient
coding (AV2 `coeff::code` 431M + `write_coefficients` 173M + `write_typed`
165M + `base_context` 115M ≈ 0.88G vs AV1 `CoeffCdfs::cost` 289M + write
131M ≈ 0.42G: AV2 prices trials by walking the adaptive coder, AV1 by a
cost table); deblocking (AV2 `av2_chunk_ramps` 151M + `filter_picture`
149M + `av2_decide` 129M + `av2_deblock_line` 100M ≈ 0.53G vs AV1
`av1_edge` 162M: `filter_picture`'s traversal alone is AV1's whole
deblock); memset 162M + memcpy 181M vs AV1 65M; CDEF 286M vs 232M;
`Quantizer::code` 314M; intra edge prediction 129M vs 67M. Order of
attack: deblock traversal/bookkeeping, then trial coefficient pricing by
table (as AV1), then the copies.

Exact cuts after the stage profile (callgrind crowd_mot17_09 720p CBR 600,
P = (11 f − key) / 10): 44ff8a49 recycled codings taken by layout (no
zero-fill on resize) P 169.2M → 167.7M; bb2e8022 `write_typed` returns
the entropy context it gathers while coding (two fewer passes over every
written transform) 167.7M → 164.4M; together P −2.8%, key −1.9%. Jetson
(60 f CBR 600, 5 rotated rounds, `~/nanocodec-scratch/av2-next/ab.sh`):
−0.9% vs 1ef2e867. Trial pricing has no large exact lever left: per P
frame the trials and the final write walk the coefficients 2.5 times per
inter block (11.2K blocks, 28K `write_inter` calls in 10 P frames), and
with the trellis on the final coding cannot reuse a trial's walk. What
remains is approximate (a cheaper rate model for clearly-skipped
candidates), which needs a screen. Next copies: struct moves in
`code_picture` (~14M/11 f), an unattributed 3 KB copy (~14M/11 f),
`Quantizer::code`'s zero-fill of settled transforms (~16M/11 f).

Profile at 962cb1d9 (callgrind, crowd_mot17_09 720p CBR 600, 11 f, CLI
encode with verify decode: 3.04G instructions): trial and final
coefficient coding through the adaptive coder is the one large item
(`coeff::code` 380M + `base_context` 94M + `write_typed` 84M + `normalize`
39M ≈ 20%); `Quantizer::code` 135M, intra edges 131M + `run4` 85M, CDEF
~120M, deblock ~170M (wasm-perf3 owns its kernels). The copies listed above are
each ~0.5% now (`take_coded` memset 15.7M when the pool has no coding of
the layout, `Quantizer::code` zero-fill 15.2M, `code_picture` memcpy
14.2M), ~1.5% together: not a route to 1.2x. The route is trial pricing
by table (AV1's `CoeffCdfs::cost` pattern), which is approximate and needs
a J_real screen.

**Ratio and levers at 962cb1d9 (2026-11-09, evening).** Rate-matched vs
AV1 Default, crowd_mot17_09 720p: Jetson (150 f, 3 rotated rounds, core 3,
`~/nanocodec-scratch/jratio2.sh`) 1.52 / 1.56 / 1.55 at CBR 300 / 600 /
1200; x86 callgrind (60 f, `cg2.sh`) 1.43 / 1.47 / 1.48: **~1.52x
weighted** (from ~1.60x at 1ef2e867; AV1 got slower too). Per-frame
stage comparison (callgrind 31 f CBR 600, self cost, AV2 − AV1 in M
instructions/frame; AV2 204 vs AV1 146): coefficient walks +16, quantizer
and reconstruction +10.5, deblock +10.5 (wasm-perf3), copies/fills +14
(many small ones, no frame-sized one left), variance/SSE +6.4, CDEF +4.8.
AV1 prices trials the same way (`CoeffCdfs::cost` is its writer over a
bit counter, not a table), so "pricing by table" is not what separates
them; the AV2 walk is just longer per coefficient.

The profile is flat: no exact lever above ~1% is left. Single knobs at
CBR 600 (x86 callgrind, 60 f): `quant.trellis=0` −11.3% (rate-matched:
part of it is the finer quantizer the trellis's saved bits buy),
`av2.cdef=1` −5.9%, `skip_estimate` 8 −2.7% (6: −1.1%),
`zero_test_texture_scale` 8 −2.5% (6: −1.2%), `inter_split_min_nonzero`
8 −1.7% (6: −1.25%), `cdef_max_sets` 2 −0.6%, `quant.trellis_chroma=0`
−0.5%, `p_intra_delta_search` 0 0.0%, `estimate_adaptation` 1 +1.8%.
**Speed bundle rejected:** skip 8 + zero test 8 + split 8 (−6.2% x86)
J_real TRAIN proxy-6 +3.3% quality (full +3.3 / low +3.6; bodycam +6.3%,
pan +3.0%, crowd +2.7%, every clip worse), WORSE at k 0.1 and guards
tripped (bodycam/pan class, worst-1% Y): about 0.5% quality per 1% CPU.
1.2x is therefore not reachable by exact work or by these knobs at
k 0.1; it needs either a coordinator decision to trade quality at a
higher k, or a structurally cheaper coefficient walk (fewer walks per
block: the trials, the final trellis and the write each walk the levels).

Exact cuts (branch `av2-next3`, byte-identical on 8 settings including
random decisions, `inter_tx_types` 2 and trellis off): the final
(trellis) coding of the winning inter block requantizes the forward
transform its trial kept (`Forward`/`ForwardSlot` in `block_coder.rs`)
instead of forming the residual and transforming again, and skips the
plane SSE only the trials use; the CDEF search refreshes only the rows
it measures instead of copying the whole plane per candidate. Callgrind
−0.33 / −0.41 / −0.60% at CBR 300 / 600 / 1200.

**Cheaper coefficient walk (coordinator brief: structural, exact;
av2-next3, 2026-11-09 night).** What the walk costs now (counters, 60 f
crowd 720p CBR 600): 317K `write_typed` calls, 69% of them rate
estimates; 154K walk a nonzero block (2.95M positions, 0.99M nonzero).
Instruction-level profile: the estimate walks are ~88% of the walk's
cost, the real write ~12%; per P frame the walk is now only ~12% of
AV2's instructions (18.6M of 155M; AV1 13.5M), so it is not where most
of the 1.5x lives. Landed (exact, byte-identical on the 8-setting
identity check, debug asserts for the kept statistics):

- frozen estimates price coefficients straight from the live models
  (`FrozenPricer`, `models::base_cost_q9`), not symbol by symbol through
  the writer's mode dispatch: −0.3%;
- an inter block's trials price their shared chroma once
  (`BlockCoder::inter_chroma_q9`): −0.2%;
- each transform keeps its `LevelStats` (end of block, 20-bit check)
  from quantization; the trellis and trimming return the end of block
  they find; estimates and the write skip their raster passes: −2.5%;
- vectorizable `add_residual`, CDEF search buffer kept between planes,
  inter transforms quantize from and reconstruct into the block rasters
  in place (strided views, no per-transform copies): −0.8%.

Callgrind CBR 600 60 f: −3.1% before the in-place views (11.176G →
10.830G), −0.1% more after. Jetson (60 f CBR 600, 5 rounds, core 3):
the first three −1.1%; the branch head vs 6fe2e9c5 −4.0% (that span also
holds wasm-perf3's deblock walk, de32406b/d7ebb495).

**Ratio at the branch head (2026-11-09, 22:00), rate-matched vs AV1
Default:** Jetson (150 f, 3 rounds, core 3) 1.42 / 1.46 / 1.48 at CBR
300 / 600 / 1200 (was 1.52 / 1.56 / 1.55 at 962cb1d9); x86 callgrind
(60 f) 1.39 / 1.42 / 1.42 (was 1.43 / 1.47 / 1.48): **~1.44x weighted**
(from ~1.52x).

Tried and dropped (measured worse or flat in callgrind): a per-model
symbol-cost cache for estimates (stamped per model version, whole
alphabet or per symbol: +1.4% / +1.0%, the bookkeeping outweighs a
direct `cost_q9`); table-driven contexts by position family
(`BASE_CONTEXT[family][sum]`, exact, tested against the reference
derivation: +0.35%); per-position precomputed regions (0.0%); one bounds
check per neighbour window (+0.1%); two-pass level statistics (+0.04%).
Exact lower-bound pruning of coded trials against skip cannot fire: at
default settings only 26% of coded trials lose to skip, and signs alone
never bound them out.

Per P frame against AV1 (callgrind, 31 f minus the key frame, M
instructions): AV2 155 vs AV1 103. Differences: copies and fills +15
(memset is over-counted by callgrind), quantizer and reconstruction
+8.4 (trellis search and stats), deblock +7.3 (wasm-perf3), variance
and SSE +5.3, coefficient walk +5.0, CDEF +4.1, interpolation +3.5,
transforms +3.0, MV candidates +2.0; mode decision −2.5. The key frame
costs the same as AV1's (1.38G vs 1.33G incl. start-up). No single
remaining item is above ~5% of a P frame.

**Copies and inverse transforms (Jetson-first, 2026-11-09 late).** Jetson
`perf` (60 f CBR 600, `perf record` at
`~/nanocodec-tools/profiling/perf/extracted/usr/lib/linux-tools-5.15.0-203/perf`,
`--call-graph dwarf` for callers): `__memcpy_generic` is a real 4.8%
there (memset only 1.1%, so callgrind's memset is mostly an artefact).
memcpy callers: `encode_inter` 1.0% (moves of the ~400-byte `Coded`),
`Quantizer::code` 0.5% (prediction copied into zero transforms), plane
`copy_from` in inter prediction 0.3%, `CdefSource::fill_rows_to` 0.4%,
`take_coded` 0.4%. Landed (exact): `Coded` is boxed (x86 −0.8%), and
the AV2 inverse DCT skips the zero rows past the end of block's corner
(`Av2InverseFn` takes the corner side; generic NEON/SIMD128/scalar
kernels skip, the AVX2 paired kernel ignores it for now; checkasm
`av2_inverse_corner` passes on avx2 and neon). Jetson together −3.0%
(60 f CBR 600, 5 rounds). Next: the same skip in `avx2_paired::inverse`
for x86; the zero-transform prediction copy (`Quantizer::code`) could
leave the reconstruction aliased to the prediction; the trellis search
(`Quantizer::code` self 5% on the Jetson) and `level_rates` 2.5%;
`forward32` 2.9% / `forward64` 1.7% (dense input, no corner to skip).
Use `tools/dev/jperf.py` (deterministic Jetson instruction counts) for
small changes; wall-time A/B moves ~1%.

**Exact CPU cuts, branch `av2-cpu5` (2026-11-09/10 night).** Ratio at
c6f7cdf8 before them, rate-matched vs AV1 Default: Jetson (150 f, 3
rounds, core 3, `~/nanocodec-scratch/jratio2.sh`) 1.355 / 1.409 / 1.422
at CBR 300 / 600 / 1200; x86 callgrind (60 f) 1.388 / 1.417 / 1.418:
**~1.40x weighted**. Landed, each byte-identical on the 8-setting
identity set (`~/nanocodec-data/work/av2-cpu5/ident.sh`), x86 callgrind
CBR 600 60 f, Jetson `jperf` instructions (60 f CBR 600):

- AVX2 paired inverse skips the zero rows past the corner (x86 −0.6%);
  quantizer steps from a compile-time table (the step curve's `/ 24`
  and `% 24` per trellis distortion: x86 −0.55%); inter trial planes
  without levels take the prediction's known SSE (−0.6%); one
  end-of-block pass per quantized transform: the trellis and trimming
  start from the plain one and `LevelStats::quantized` drops the 20-bit
  OR pass (−0.75%). Jetson together −1.5%.
- Inverse DCT passes skip the products of zero inputs: both 1-D passes
  see zeros from the corner side on, so each butterfly level multiplies
  only the odd inputs below a bound compiled in three variants
  (quarter / half / full side; generic and AVX2 paired). Jetson −2.1%,
  x86 −0.4%. checkasm `av2_inverse_corner` on avx2 and neon.
- Small ones: `add_residual` in saturating 16-bit lanes (x86 −0.1%);
  trials copy only the chroma levels, the kept coding gets the samples
  and forward transforms (−0.15%); `store` by strided chunks (−0.05%);
  the trellis reuses its rounding distortions as candidates (−0.12%).
  Jetson for these four −0.75%.
- The coding pool keeps codings per layout (`take_coded` no longer
  repurposes and zero-fills another layout's coding; x86 −1.1%, mostly
  callgrind-counted memset; peak RSS +0.6 MB).
- `Dsp::variance_8x8_row`: the zero-residual test (AV2 texture zero
  test, AV1, still-skip) takes a row of 8x8 variances under one check
  (x86 −0.44%; AV1 gets it too).

- The CDEF search keeps its trial plane across frames (`CdefScratch`
  in the backend; it was zero-filled per plane per frame: x86 −0.67%).

Ratio after these (rate-matched vs AV1 Default, same binary): Jetson
(150 f, 3 rounds) 1.338 / 1.383 / 1.391 at CBR 300 / 600 / 1200; x86
callgrind (60 f) 1.325 / 1.359 / 1.363 (before the CDEF scratch):
**~1.37x weighted** (from ~1.40x; AV1 shares the zero-test cut).

Tried and dropped: chunked zero test in `end_of_block` (+0.17% x86),
`copy_row` in `PlaneViewMut::copy_from` (+0.1%), `add_residual` with
the residual truncated to i16 (+0.1%: per-row calls of 4..32 samples
do not reach the vector loop).

Where it stands (x86 31 f CBR 600 stage diff, AV2 − AV1 per frame,
`cat.py`): memset/memcpy +12 (before the pool fix), quantizer +11.5,
coefficient walk +10, deblock +7 (wasm-perf3), CDEF +5, variance +5,
intra +4. Jetson top (perf, 60 f): `Quantizer::code` 5.2%, CDEF
`block8_interior` 4.4%, memcpy 4.4% (CDEF `fill_rows_to` 1.2%, inter
prediction `copy_from` 0.5%), `write_typed_with_stats` 3.4%,
`forward32` 3.2%, `av2_decide` 3.1%, MC 5.5%, `inverse32` 3.0% (before
the input-bound cut). Next: `levels.fill(0)` of zero transforms in
`Quantizer::code` (x86 memset 41M / 31 f; its readers would have to
use the stats instead), the skipped-block prediction store (43M / 31 f),
`level_rates` 2.2% Jetson.

**Rate cadence 0.5 rejected (pan worst-1% NEG):** `rate.cadence_scale`
0.5 J_real TRAIN proxy-6 +1.5% WORSE (every clip worse, MS-SSIM +2.7%);
pan worst-1% NEG did not improve (+0.2%). The pan worst-1% guard stays
open: its leaf frames' bit share (0.28x vs AV1's 0.47x) is a cadence
shape question, not the scale.

Since cdd7bfba AV1 Default runs a P-frame trellis (+10..20% CPU), which
lowers the ratio without AV2 getting faster. The engineering figure is
the one against AV1 with `quant.trellis=0` (same tools on both sides);
both are reported. The stage table (CBR 600, 1227521a): AV2 P frames
168.7M vs AV1 94.1M instructions; the gap is mostly trial rate estimation
through the full adaptive coefficient coder, deblock kernels, and copies.
Search breadth cut to AV1's: P-frame intra (8c3c2cc1, BETTER); unsplit
P layouts (p_tx_split 0) screened WORSE (AV2 needs its split).

The skip estimate gave -2.3% Jetson / -5.2% x86 at q181 but moves the
rate-matched ratio less: at equal rate AV2 runs a finer quantizer, so the
lambda-relative threshold fires on fewer blocks (AV1 also gained about 1%
from f6d00fcb in between). Next lever: a cheaper residual estimate
(Hadamard or partial-frequency vs the dead zone) for trial coding of
blocks that do get coded, and for the blocks just above the skip
threshold (raw prediction error cannot tell texture: threshold 10 failed
the bodycam guard).

Today's cuts before the baseline (crowd 720p q181, 60 f, Jetson core 3):
de9ec951 edge grid indices -4.2%; f5a63a7e quantizer through the SIMD
kernel -0.9%; 9062c88f texture zero test before large transforms -1.2%;
6c8529bf zero test allowance 4 -4.8% (x86 -2.7%). Where the rest is, by
the AV2-vs-AV1 Jetson stage comparison at de9ec951 (Mcycles per 60 f):
transforms +397 (2.5x the samples: 32x32 and 64x64 forwards on blocks
that end up skipped), memcpy/memset +171 (many small copies, no
frame-sized ones), deblock about +150, coefficient coding +125, intra +88,
MV candidates about +60.

## Exact kernel cuts: deblocking, CDEF, MC (branch `av2-cpu6`, 2026-11-10)

Scripts: `~/nanocodec-data/work/av2-cpu6/tools/` (`jbuild.sh NAME` ships
the worktree to the Jetson and builds `nc-NAME` / `ca-NAME` (checkasm);
`ident6.sh A B` x86 stream identity, six codecs Default + Fast plus AV2
settings). On the Jetson, `~/nanocodec-scratch/av2-cpu6/jab.sh ROUNDS
BIN...` (jperf: AV2 encode Default crowd + bodycam, Fast crowd, 60 f CBR
600; decode of our CBR 600 / 1200 crowd streams `s600.ivf`, `s1200.ivf`)
and `jident.sh A B` (Jetson stream identity). Every landing below is
byte-identical (ident6 on x86, jident on the Jetson, checkasm AVX2 / NEON /
SIMD128 / relaxed, AV2 three-decoder gate ours / avmdec / dav2d 5/5).

| Commit | Change | Jetson cycles (jperf, min of 5) | x86 callgrind |
|---|---|---|---|
| 0d8d1eca | CDEF units go to `cdef_filter_blocks` in one call per secondary strength (was one call per 8x8 unit, ~600K per 31 f); `padded_window` by row runs | enc Default -0.9 / -1.4 %, Fast -0.7 %, decode -1.2 % | enc -1.27 % (`cdef_filter_blocks` self 142M -> 61M) |
| 115e04c4 | AV2 deblocking: one packed-byte kernel per chunk (`DeblockFns::av2_chunk`, `deblock/av2_decide.rs`) decides and ramps 8 segments in one vector of 16-bit lanes; filters by field (`Av2Segments` SoA); horizontal rows by one de-interleaving load (NEON `ld4`) and ramped in place; vertical octets by 8x8 byte transposes; one footprint assert, raw loads | enc Default -1.8 / -1.6 %, Fast -3.1 %, decode -6.7 / -5.7 % | decode -10.3 % (deblock 712M -> 411M), enc -2.9 % |
| d1fd9fb4 | `prediction::predict`: out-of-picture windows by row runs, in their own function | with cb070d9d: decode -2.3 / -1.6 %, enc -0.3..-0.9 % | decode -2.5 % |
| cb070d9d | NEON 8-bit CDEF (`cdef::narrow`): one checked window pointer, shift count once per block | (above) | NEON only |
| 60f37f33 | NEON 8-bit CDEF: taps of one weight summed as bytes before one multiply-accumulate (4 instead of 12 per vector of rows; exact, sums <= 30) | enc Default -0.4..-0.7 %, Fast -0.2..-0.65 %, decode -0.6..-0.8 % | NEON only |

**Rate-matched ratio, Jetson** (`jratio.sh`, crowd 720p 150 f, `--intra-period
300`, user+sys CPU, min of 3 rotated rounds, core 3; same script on both
binaries):

| Build | Default 300 / 600 / 1200 | Fast (AV2 Fast vs AV1 Fast) 300 / 600 / 1200 |
|---|---|---|
| 91c28b90 (session start) | 1.403 / 1.437 / 1.435 | 1.466 / 1.537 / 1.609 |
| 60f37f33 | 1.378 / 1.411 / 1.411 | 1.423 / 1.497 / 1.581 |

AV2 Default wall CPU -1.9..-2.6 %, Fast -2.6..-3.6 %; AV1 got ~0.5 % faster
from the shared CDEF kernels. This script reads ~0.03 higher than the
medians of `jratio2.sh` behind the brief's ~1.37. x86 callgrind
(`cgratio.sh`, 60 f, at d1fd9fb4 + NEON-only commits): Default 1.284 /
1.321 / 1.329, Fast 1.378 / 1.452 / 1.550 (Jetson:x86 2:1 weighted
Default ~1.38x).

**Upstream regressions found while measuring (identical streams, defaults
off):** aa2013a1 (`av2.parity_hiding`, default 0) costs AV2 Default encode
~+1.2 % x86 instructions (callgrind 31 f CBR 600: 5.791G -> 5.860G at
99ea47f9) and ~+0.9 % on the Jetson; de6f1841 (`planner.intra_flat_stop`,
default off) ~+0.4 % Jetson instructions. Both cut into the ratio above;
the quality agent was told and fixed the parity-hiding part in 2f9185e7
(the coefficient walk dispatches once per block; x86 crowd CBR 600 31 f
5.670G -> 5.658G), but on the Jetson that commit trades -0.4..-1.0 %
instructions for +0.3..+1.0 % cycles (jperf, 7 rounds, crowd / bodycam /
pan, 60 f CBR 600, against a80755dd): suspect the forced inlining over three
walk instances; the quality agent is bisecting it. de6f1841 turned out free
when measured against its parent (`tools/dev/offpath_ab.sh --jetson`: six
codecs, streams identical, x86 -0.02..+0.02 %, Jetson instructions ±0.01 %,
cycles within ±0.5 % spread), so its reported +0.4 % came from comparing
across other commits.

Also tried and dropped (Jetson jperf, 5 rounds): NEON `find_dir` lane
shifts by `ext` instead of `tbl` (-0.1..-0.5 % instructions but +0.1..+0.2 %
encode cycles); horizontal deblock ramps looping to the lanes' maximum
width instead of per-row `any()` checks (x86 instructions flat, Jetson
neutral). Bisect separately: two changes measured together hid that one
of them lost.

How the deblocking rewrite found its cost: the I32-lane decision spent
more on construction than arithmetic (two 4-lane groups, per-lane filter
inserts, scalar quad copies through the stack on vertical edges, then
scalar step clamps and per-line ramp arrays in the glue). In the fused
kernel the remaining x86 overhead was slice bounds checks (83M of 343M:
fixed by one assert per chunk) and closures (`from_fn`, `map`), which do
not inherit `#[target_feature(enable = "avx2")]` and were called out of
line (174M in a `try_from_fn`): write AVX2 kernels with plain loops.

Where it stands (Jetson perf, 60 f CBR 600, after 115e04c4): decode
`av2_chunk` 11.9 %, CDEF `block8_interior` 9.3 % + `find_dir` 4.1 % +
`block4_interior` 3.2 %, `residual_planes` 7.6 %, memcpy 7.1 %,
`filter_picture` (edge walk + glue) 5.3 %, MC 10.5 % (regular 8-tap
dotprod kernels, shared with AV1); encode: CDEF 7.3 %, MC ~6.5 %,
deblock 4.4 %. In `av2_chunk` on the Jetson the vertical gathers (8 rows
in different cache lines) and the per-segment vertical ramps (widths and
steps read back from the stack) are the hot spots; `filter_picture` is
the nc-av2 walk (`mark_block`) plus `Av2Segments::new`. MC: AV2 Default
uses only `EIGHTTAP_REGULAR`, the NEON dotprod kernel (smooth / sharp
keep the generic NEON kernels: they matter only with
`av2.interp_switchable`); AV2 calls MC more often than AV1 (decisions),
the kernel is the same.

Tried and dropped: NEON AV1 regular 2D blocks of 8+ columns through the
generic NEON kernel instead of the dot-product rows. The checkasm bench
favoured it (smooth 2D, the same six-tap shape in the generic kernel, ns:
16x8 286 vs regular 503, 32x32 1818 vs 2090, 64x64 6999 vs 8174), but in
real runs it cost +0.3..+0.9 % Jetson cycles (+2..+3 % instructions):
judge MC changes with jperf runs, not the synthetic bench.

## Approximate CPU levers and AV2 Fast (branch AV2 `fast`, 2026-11-10)

Scripts and logs: `~/nanocodec-data/work/av2-fast/` (`jlev.sh` Jetson
instruction counts per lever via `tools/dev/jperf.py`, `cg.sh` /
`cgbatch.sh` x86 callgrind, `screen.sh` J_real screens, `singles.sh`
proxy-4 lever ranking, `tools/xcheck.py` AV2 candidate vs AV1 Fast,
`longgop.sh`, `tools/gate.sh` recon/ours/avmdec/dav2d).

**`av2.trial_distortion` (adopted in d95e83ee, reverted to 0 after VAL; removed 2026-12-02, param purge round 2).** The inter RD trials
estimate each coded plane's squared error from its transform coefficients
(Parseval: prediction SSE plus, over the nonzero levels, `(c - dq)^2 - c^2`
times `coefficient_error_scale`; `transform::coefficient_error_change`)
instead of reconstructing it, and only the kept coding is reconstructed
(or re-coded by the final trellis). Estimate vs reconstruction: within
~1% on real-size transforms, within 12% at 64x64 on white noise (the
uncoded half). Jetson instructions (60 f CBR 600) crowd −2.9%, bodycam
−4.3%; x86 callgrind (31 f) −2.3% / −3.2% / static −1.6%; weighted
−3.2%. J_real TRAIN (k 0.1) −0.2% BETTER (quality full +0.2% / low
+0.1%, no guard; homes432 +3.1% the only clip over +1%), periodic-key
pulse +0.04 dB. Long GOP (one key, 600 f, YUV per 200 f vs off): pan 600
−0.01/+0.02/0.00, crowd 300 +0.02/−0.01/0.00, airport 300
0.00/+0.04/−0.01 dB. Gate 6/6 (CBR pan/bodycam, q160, keys every 10,
`inter_tx_types` 2, trellis off). With the trellis off (Fast) it saves
only ~0.5%: the winner must then be reconstructed anyway.

VAL (11 clips, k 0.1) passed overall (J −0.1, no guard) but
bodycam_airport lost +5.6% / +6.4% (NEG +12.8%; the board's AV2-vs-AV1
lead fell from −1.6% to −1.25%). Airport codes at ~50 dB, where the
estimate's bias is a large share of the coding error: the integer
kernels' rounding (measured per sample: TX4 −0.17, TX8 −0.05, TX16 +0.04,
TX32 +0.15) and the 64-point transforms (not an orthogonal projection:
~10% low). Value 1 now skips 64x64 and adds the rounding term
(`transform::estimated_error_change`; same CPU, Jetson −2.9% / −4.1%),
but flips airport to over-estimation (val-proxy +5.5% / +3.8%). The
default is back to 0 (streams identical to before d95e83ee). Next: gate
the estimate by quantizer (only where the step dwarfs the rounding), and
VAL-screen before any default change (coordinator rule).

**Other Default levers (k 0.1).** Ranking screens (proxy-4, 60 f, vs the
Default; quality %, Jetson instructions % at CBR 600 crowd/bodycam):
`decision.exact_rank_margin` 1.1 (AV1 Default's value) +0.1 / −2.5;
`av2.cdef_max_sets` 1..3 −0.5..−0.7% CPU (not screened);
`decision.intra_test_dc` 0 no CPU. rank 1.1 went on to the staged TRAIN
screen: proxy-6 quality +0.3% / +0.3% (5/6 clips worse) for weighted
dCPU −2.1% (x86 −1.3%): J ≈ +0.1, stopped before TRAIN. No Default lever
beyond `trial_distortion` reaches J < 0 at k 0.1; the rest of the
Default's cost is exact work (deblock +7 M, CDEF +4 M, coefficient walk
+7 M, copies per P frame over AV1, x86).

### AV2 Fast (`presets/av2/fast.toml`)

Single levers vs the Default (proxy-4 J_real quality %, Jetson
instruction % crowd / bodycam, 60 f CBR 600):

| lever | quality | CPU | worst-1% NEG |
|---|---|---|---|
| `decision.refine_cheap_vector` 0 | +0.5 | −5.3 / −6.6 | +0.8 |
| `codec_subpel_seed_lambdas` 0.1 | +0.5 | −4.8 / −4.8 | +1.2 |
| sub-pel move biases 1.1 | +0.5 | −3.6 / −4.7 | +0.7 |
| `exact_rank_margin` 1.1 | +0.1 | −2.3 / −1.9 | +0.1 |
| `av2.pre_tx_skip` 1 | +1.1 | −3.6 / −6.5 | +0.1 |
| `av2.zero_test_texture_scale` 8 | +1.5 | −3.6 / −5.6 | +1.2 |
| `av2.skip_estimate` 8 | +0.5 | −2.3 / −1.3 | +0.3 |
| `quant.trellis` 0 | +2.9 | −9.1 / −10.3 | +5.3 |
| `av2.cdef` 1 (model) | +2.2 | −5.8 / −6.7 | −1.6 (w1%Y +6.6) |
| `av2.p_tx_split` 0 | +1.7 | −3.1 / −3.8 | +3.2 |
| `av2.deblock` 0 | +3.2 | −5.8 / −4.0 | −0.7 (w1%Y +4.9) |
| quarter-needs-half + row step 2 | +2.0 | −1.2 / −0.6 | +2.3 |
| key intra cut to AV1 Fast breadth (K3) | key −37% | | +5.2 |

Bundles against AV1 Fast (proxy-6, 150 f; AV2 Default is −16.1 / −14.5
there; CPU = Jetson instructions vs AV1 Fast, 150 f, crowd / bodycam):

| bundle | quality full / low | CPU | guards |
|---|---|---|---|
| F3 (all of the above incl. deblock off, p_tx_split 0) | +9.6 / +7.3 | 1.27 / 1.26 (60 f) | many |
| F6 (F5 + deblock off) | +6.5 / +5.3 | 1.29 / 1.15 | classes |
| F5 (sub-pel gates on all frames, key K3, no deblock cut) | −1.9 / −2.9 | 1.47 / 1.29 | pan class, worst NEG +9.3 |
| F7 (F5 + trellis) | −5.3 / −5.6 | 1.70 / 1.48 | worst NEG +3.3 |
| F10 (F5 without sub-pel gates and key cuts) | −6.4 / −7.0 | 1.64 / 1.45 | worst NEG +4.0 |
| **F12 = AV2 Fast** (F10 + sub-pel gates on non-base frames) | −5.7 / −6.4 | 1.55 / 1.36 (cycles 1.44 / 1.31) | worst NEG +5.1 |
| F13 (F12 + key K1, skip 16, non-base window 2 and row step 2) | +0.1 / −0.5 | ~−4% | pan class +7.7 |
| F14 (F12 + non-base deblocking off, `nonbase.av2.deblock` 0) | −1.5 / −2.5 | −6.2% vs F12 | pan class +3.9, worst Y/NEG |
| F15 (F12 + non-base `p_tx_split` 0) | −4.4 / −5.9 | −3.5% vs F12 | pan class +3.5, worst NEG +8.1 |

Key-frame cuts cost static and worst-frame quality (≈3% J against AV1
Fast for ~3% CPU over 150 frames); deblocking off costs ~8% in the
bundle. x86 callgrind (61 f, crowd / bodycam / static) F12 vs AV1 Fast
1.51 / 1.50 / 1.60. Default / Fast (Jetson instructions, 150 f) 1.45 /
1.58. Long GOP (one key, 600 f, Fast vs Default YUV per 200 f): crowd 300
−0.33/−0.27/−0.28, pan 600 −0.63/−0.44/−0.42, airport 300
−0.41/−0.35/−0.27 dB: a steady gap, no drift. The worst-1% NEG term is
the open guard (pan_jaad_0117 +27%, bodycam_antare; the Default already
has +11% on pan_jaad_0117 against AV1 Fast).

**AV2 Fast confirmed against AV1 Fast:** TRAIN (18 clips, 150 f) quality
−5.7% full / −6.5% low, worst-1% Y −5.2% / NEG +1.6%, no guard, periodic
pulse −0.09 dB; VAL (11 natural clips, full gate) −6.1% / −8.3%, worst-1%
Y −8.7% / NEG −3.1%, no guard, pulse −0.11 dB (bodycam_airport has no
paired curve; pan_jaad_0101 +2.2% the one worse clip).

**The 1.2x target is not reachable with parameters at quality parity:**
AV2 Default costs 2.1-2.25x AV1 Fast, and every bundle that reaches
1.2-1.3x loses 6-10% J_real to AV1 Fast. Getting below ~1.4x needs
structural speed in exact work (deblock, CDEF apply, the coefficient
walk, the key-frame intra search) or a cheaper trellis-free quantiser.
Non-base effort works for AV2 since 8158f7a3 (the backend used to reject
`nonbase.*`), and every `av2.*` setting may take a non-base value since
4f4a3aa5 (`FRAME_PARAM_SPECS`; gate OK with non-base deblocking and CDEF).

## CPU (branch `av2-cpu`, 2026-11-08)

Bar: AV1 Default, 85.9M instructions per P frame and 1029.6M per key
frame. Measured with callgrind on crowd_mot17_09 at 720p, `--qp 180
--intra-period 300`. The key cost is the 1-frame run; the P cost is
(10-frame run − key) / 9. The CLI default intra period was 1 until
729213a, so always pass `--intra-period` when profiling.

| State | Key (M) | P (M) |
|---|---:|---:|
| 4f9f766 (before CPU work) | 1404 | 536 |
| batch 1 landed (25eaa54, after av2-intra raised the key cost) | 1936 | 322 |
| 4ff3343 (batches 2–4 plus helpers' work) | 1229 | 216 |
| e01a785 (sparse chunks; base rose with transform types) | 1334 | 223 |
| 6165bed (rate estimator by the av2-rate helper) | 2310 | 203 |
| 7860746 (coefficient walk, CDF, cost-table and deblock-line cuts; typed-transform SIMD) | 1762 | 181 |

The base moves with other agents' work (av2-intra raised the key frame;
transform types and recode raised P from 216M to 238M at b487f95), so
each commit message gives its own before/after on its base.

All cuts are byte-identical. Each one is gated by md5 of 8 streams (crowd
360p q60/120/200, CBR 300, random seeds 1/2, 642x362, 720p q180), with
recon, our decoder, avmdec and dav2d agreeing. Intra-kernel cuts also
check 11 all-intra streams. Kernel cuts pass nc-checkasm on AVX2 (PC),
NEON (Jetson: rsync to `~/nanocodec-scratch/av2cpu`, build checkasm
there) and SIMD128 (node).

Landed:
- residual from `Dsp::residual`, transform into the level buffer, quantize
  in place; block SSE through `Dsp::variance`; no clearing of overwritten
  buffers; inter chroma coded once per block for all luma layouts;
- end of block from one raster pass (inverse-scan table);
- AV2 DCT levels over constant odd matrices (`odd_matrix::<H>`): the old
  code indexed `DCT_BASIS` with a runtime level (~41K instructions per
  forward TX32);
- quantize zero test on the magnitude; dequantize in wrapping u32;
- AV2 intra runs and smooth behind dispatch (`nc-dsp/src/av2_intra`,
  `Dsp::av2_intra_predict`), zone 2's left part as column runs;
- AV2 deblocking: batched SIMD decisions per edge line
  (`DeblockFns::av2_decide`, scalar reference `segment_ramps`), SIMD
  ramps (`DeblockFns::av2_ramps`);
- per-transform summaries in baseline-x86-64 operations, and sparse
  quantize/dequantize by 16-level chunks.

Lesson: code outside nc-dsp is compiled for baseline x86-64 (SSE2). It
has no 32-bit or unsigned 16-bit min/max, so "vectorizable" folds must use
OR, signed 16-bit max, or compares. Chunked zero tests beat whole-block
ones, which a single nonzero level defeats.

Later exact cuts (2026-11-09): padded level map (99c5c64), adaptive CDF
symbols skip revalidation (d68e422), symbol cost by compile-time table
(ffce61e) and inlined (97f264f), coefficient walk over precomputed scan
positions (66dce17), deblock decision lines cache p2..q2 (d650e92),
`reconstruct_into` with the coder's scratch (7d34a91), signed zero-chunk
test (7860746). Each loop cut is now worth 0.3–0.5% of P; the 1.5× AV1
target (~129M/P) needs structural cuts (fewer RD trials/estimates per
block, a copy-on-write estimate scratch instead of an 8 KB `TileCdfs` copy
per estimate, fewer intra trials on P frames).

Batched deblock decisions (branch `av2-dbk`, on ea7d7a3): 720p crowd q180
P 176.6M → 168.3M (−8.3M, −4.7%), key 1386.7M → 1380.2M;
`filter_picture` per P frame 27.7M → 19.3M. Byte-identical (8-stream set, recon = ours = avmdec =
dav2d).
- Traversal (`edges.rs`): edge line by edge line (vertical edges column
  by column, horizontal edges row by row; AVM only orders edges along
  each line, and segments of one edge line share no sample). Each line's
  filters are derived once per run of segments between the same two
  blocks (`EdgeLines::filters`), not per 4×4 position: ~12M → ~4M/P.
- `Dsp::av2_deblock_line` takes one edge line's `Option<Av2EdgeFilter>`
  per segment. Lines with p8..q7 inside the plane go in batches of 8
  segments through `DeblockFns::av2_decide` (one lane per segment, kernel
  `deblock/av2_decide.rs` over `I32Lanes`; scalar reference
  `deblock::av2::decide_segments` = `choose_width` per segment); then
  `ramps_of_width` and the existing `av2_ramps` per filtered segment.
  Lines near the border and a short last batch go one by one
  (`av2_deblock_edge`). Each early return of `choose_width` is a "settle"
  mask; the kernel returns when every lane is settled, and loads p8..p5 /
  q4..q7 only for the 4- to 8-sample tests.
- `I32Lanes` gained `gt`, `eq`, `and`, `or`, `and_not`, `select` and
  `load_u8_quads` (agreed with the SIMD kernel agent; AV1 deblock uses
  packed bytes instead). `WIDE_TESTS` holds the 4/6/8-sample test table
  for both the scalar and the vector cascade.
- checkasm `av2 deblock line`: candidate line = scalar line = segments
  one by one, AVX2 / NEON (Jetson) / SIMD128 (node). A deliberately wrong
  settle width fails 304 of 643055 cases.
- Trap: a q-side length of 6 would let `choose_width` read q7 beyond
  `Av2EdgeFilter::reach` (the codec never makes one: only p sides are
  shortened); the checkasm cases now draw q lengths without 6.
- Remaining in `filter_picture` (~19M/P): `ramps_of_width` ~5.4M (scalar
  edge steps of ~25K filtered segments per frame; most filtered segments
  are modified, so the step could move into the decision kernel: a
  horizontal edge's quads at p1..q1 already hold all four lines),
  `av2_ramps` ~4.8M, `av2_decide` ~3M, traversal ~4M.

Where the cost was (e01a785, per P frame):
- deblock decision and traversal ~20M (`choose_width` per segment and
  `edges.rs` grid walk); the ramps are ~5M after SIMD. The batched
  decision kernel (one lane per segment) has since landed (above).
- `Quantizer::code`, `coeff::write` (the coefficient trial writes are
  replaced by the rate estimator, below);
- AV2 transforms (SIMD kernel agent, task B2): forward32 ~7M, forward16
  ~3.5M, inverse32 ~3.5M;
- memcpy/memset ~15M: `Coded` resizes, `reconstruct`'s zeroed stack
  scratch (the entropy checkpoint copies of `TileCdfs` go with the rate
  estimator);
- `LevelMap::base_context` ~3M: a padded level map would drop the
  per-neighbour bounds tests.

### Rate estimator (branch `av2-rate`)

RD trials no longer code. Between `Writer::start_estimate` and
`Writer::finish_estimate` every symbol adds its table cost and adaptive
models adapt in a scratch copy of `TileCdfs` (each model copied from the
live one on its first use in an estimate, tagged with the estimate's
number; the earlier whole-set 8 KiB copy per estimate cost 1.5M per P
and 7.5M per key frame), so nothing is coded, the tile's models and record are
untouched, and deferred CDEF indices are skipped. `BlockCoder::trial_bits`
(skip trial, layout trials, intra candidates), `intra_leaf_cost` (key
planning) and the legacy 8×8 coder in `inter.rs` price this way; only the
chosen coding is written. Writer checkpoints are gone. The coefficient
walk is unchanged (`coeff::code` over `SymbolCoder`), so estimates follow
exactly the symbols and contexts that `coeff::write` codes.

- Costs come from the coded interval, not the raw CDF
  (`entropy::coded_cost_q9`: AV2 keeps 8 bits of each edge and adds a
  minimum increment per symbol), through the shared table in
  `nc_encoder::symbol_cost` (`probability_bits`, `probability_cost_q9`,
  `symbol_bits`, `SymbolCosts`, `BitCounter`). nc-av1's `Cdf` cost cache
  and `BitCounter` moved there byte-identically (AV1 q120/q200/CBR 1000
  streams identical). AV2's fixed-CDF mode/partition ranking uses
  `symbol_bits` (it used a float `log2`).
- Why AV2 adapts within an estimate while AV1's `CoeffCdfs::cost` does
  not: AV2 tiles start every frame from the default CDFs, which adapt
  fast. A non-adapting estimate over-priced residual candidates by 2-4% in
  static P frames (skip looked cheaper) and cost J_real +0.8% on proxy-6
  clips, static_cam22 +2.3%. With adaptation, estimate/coded over every
  trial is 0.993..1.001 by size bucket, key and P, from the first
  superblock row (probe: a cloned writer codes each trial for real).
- Rejected variant: a per-CDF cost cache without in-estimate adaptation
  (key −5.6%, P −4.3% instructions), for the bias above.
- To price coefficients from new code, call `coeff::write` (or any syntax
  writer) between `start_estimate` and `finish_estimate`, or use
  `BlockCoder::trial_bits`.
- Instructions (crowd_mot17_09 720p, 11 frames, `--qp 180 --intra-period
  300`, callgrind per frame, vs d17a560): key 1334.4M → 1284.7M (−3.7%),
  P 221.8M → 214.3M (−3.4%). In the 11-frame profile (non-adapting
  variant, vs d458cd7) `coeff::write` went 600M → 478M and memcpy 171M →
  112M, and the entropy coder fell to ~1%. What remains in `coeff::write`
  is the level walk itself (`LevelMap` contexts, its 1 KiB clear).
- J_real (real-use CBR ladder, vs d17a560, proxy-6 clips, 150 frames, no
  CPU credit): −0.1% class-balanced (bodycam −0.3%, crowd +0.3%, pan
  −0.1%, static −0.4%; every clip within ±0.4%). Landed.

### Provably zero transforms (branch `av2-rate`)

P-frame `DCT_DCT` transforms are settled from one SSE pass when they
provably quantize to zero (`transform::dct_quantizes_to_zero`): each
coefficient is at most its basis row's norm times the residual's norm
(Cauchy–Schwarz) plus the kernels' rounding, so an SSE below
`(zero_below − slack)² / ‖row‖²` skips the residual, forward transform and
quantizer. Row norms and slack are constants checked against the integer
kernels by `dct_zero_test_bounds_every_coefficient` (impulse responses,
basis-aligned and random residuals). Byte-identical; P 168.33M → 159.79M
(−5.1%), key frames off (the SSE pass cost them +0.4%). Coverage
(crowd q180): about 80% of chroma transforms and 8–40% of luma TX4–TX16,
almost none of luma TX32/TX64, whose zeros come from spread energy the
norm bound cannot rule out.

- Coefficient trimming finds its last nonzero level with
  `coeff::end_of_block` (one raster pass over the inverse scan) instead of
  walking the scan backwards: P −3.2% instructions, byte-identical.
- Rejected (P frames, J_real proxy-6 clips with CPU credit): a relaxed zero
  test (bound up to 3× the zero bound; P −7.5%) is J_real +0.1/+3.7% with
  every class guard tripped (PSNR +8..28%: the bound zeroes real
  coefficients); `inter_split_min_nonzero` 16 (P −2.7%) is J_real +0.0%,
  quality +1.5%. SATD and residual-norm predictors of a zero large
  transform catch only 10–35% of the zero TX32/TX64 at a 1% false-zero
  rate, so a pre-transform layout prune cannot save much exactly or
  safely.

## Interpolation filters (branch `av2-interp2`, 2026-11-09)

Per-block switchable filters, landed off (`av2.interp_switchable` 0).

- **Syntax (`interp_filter.rs`).** Frame filter mode as AVM
  `read_frame_interp_filter` (switchable bit, else the two-bit filter);
  fixed SMOOTH and SHARP frames now decode and encode too
  (`av2.interp_filter` 0 bilinear, 1 regular, 2 smooth, 3 sharp). In a
  switchable frame each inter block codes `switchable_interp` right after its
  vector (`read_mb_interp_filter`), with the `xd->neighbors` context of
  `av2_get_pred_context_switchable_interp`: the first two of bottom-left,
  above-right, left, above, where above-right and above are unavailable on a
  superblock's top row (`fetch_spatial_neighbors`, not the line-buffer
  variant); intra neighbours count as "no filter". Contexts 0..3 only
  (single reference). CDFs from `check_av2_cdf_models.py`
  (`switchable_interp`). **Gotcha:** GLOBALMV blocks code no filter and take
  REGULAR (identity global motion counts as non-translational in
  `is_nontrans_global_motion`; dav2d: `inter_mode != GLOBALMV`).
- **Kernels.** nc-dsp `Filter::Av1Smooth` / `Av1Sharp` (AVM 8smooth,
  4smooth, 8sharp = libaom's; sharp's short edges take 4-tap regular), one
  generic kernel per `Av1Family` (sharp runs 8 taps, regular/smooth 6),
  scalar reference, AVX2/NEON/SIMD128 (NEON dot-product stays regular-only);
  checkasm avx2, simd128 (node) and neon (Jetson) pass.
  `check_av2_prediction.py` now builds AVM convolution goldens for all four
  filters (regular's pinned hashes confirmed independently).
- **Encoder (`BlockCoder::choose_filter`).** Regular prediction first; a
  vector whole-sample in chroma takes the cheapest symbol, whole-sample in
  luma only keeps regular; otherwise each candidate's luma is predicted only
  if `av2.interp_search_max_gain` × regular luma SSE exceeds its extra
  λ·bits, and the least SSE + λ·bits wins. Candidates by
  `av2.interp_switchable`: 1 smooth, 2 smooth+sharp, 3 sharp. Random-decision
  frames pick a random fixed filter or switchable with random per-block
  filters.
- **Gates.** recon/ours/avmdec/dav2d md5-identical on 640×360 and 642×362:
  q60/120/200 (switchable 2, and 1 at max_gain 1), q160 switchable 3, CBR
  (also without CDF adaptation), random seeds 3/7/11/13 and 5 without CDF
  adaptation, fixed smooth and sharp, q0 switchable (recon == source):
  34/34. Defaults byte-identical to b34173d. 300-frame single-key crowd
  q180 (switchable 1): no drift, +0.02 dB, −0.06% bytes.
- **CPU** (callgrind crowd_mot17_09 720p q180, P = (11 f − 1 f)/10): base
  149.99M; off 150.47M (+0.3%, code-layout/inlining cost of the new path);
  switchable 1 at max_gain 0.05 152.38M (+1.6%); 3 151.30M (+0.9%); 2 at
  0.05 +1.8%; 1 at 0.25 +2.0% (6-frame runs: max_gain 0.25/0.10/0.05 =
  +2.4/+1.6/+1.4%).
- **J_real** (proxy-4 clips, 60 f, vs b34173d; static_cam22 gave no values
  in this mode):
  - switchable 1 (max_gain 0.05): PSNR −2.8%, MS-SSIM −1.8%, but NEG +3.6%
    (pan +6.2%), J full −0.4% / low +0.2%, J_real +0.8% with dCPU 1.4;
    guard `bd_worst_vmaf_neg` +5.85. Smooth lowers prediction SSE but blurs:
    VMAF NEG punishes it.
  - switchable 2: same shape, J_real +0.9%, NEG guard +4.15: WORSE.
  - switchable 3 (sharp only): quality −0.1% (every metric within ±0.4%),
    J_real +0.4% with dCPU 0.8, no guard. Not worth its CPU.
  - Frame-level adaptive filter (next P frame takes the least-SSE filter of
    the previous P frame's samples, every 4th superblock row, +0.9% CPU):
    J_real +2.9%, pan class and NEG guards trip (+12.4%): WORSE; code removed.
  - Quick 360p fixed-QP (30 f): switchable gains −1..−2% bytes on pan/crowd
    at q120, ~0 at q170; fixed smooth loses 7..18% on pan/crowd.
- **With the shared psychovisual term** (`decision.psy_strength`, 6b4520c):
  `choose_filter` adds `psy_penalty` (source AC energy once per block) to
  each candidate's luma SSE, and to the regular cost the gate scales. Screen
  vs the same binary with psy 0.25 and switchable off (proxy-4 clips, 60 f;
  P frames with psy 0.25: off 141.84M, switchable 1 144.33M (+1.75%),
  2 144.84M (+2.1%)): the NEG guard is gone.
  - switchable 1: PSNR −1.0%, NEG +0.4%, quality J full −0.3% / low 0.0%,
    J_real +0.8% (dCPU 1.6): WORSE.
  - switchable 2: PSNR −0.8%, NEG −1.1%, VMAF v1 −1.3%, J full −0.8% / low
    −0.7%, J_real +0.3% (dCPU 1.8; +0.5% at the measured 2.1): WORSE, no
    guard. The quality gain is real but about half its CPU price.
- **Next:** make the search cheaper rather than smarter: e.g. evaluate
  candidates only on blocks the engine flags as textured or with large
  residual after the regular coding, or SIMD the per-candidate SSE + energy
  in one pass; sw2 needs about −1% P-frame CPU to break even.

## P-frame trellis (branch `av2-trellis`, 2026-11-09)

AV2 Default trellis-quantises the coded block of P frames (shared
nc-encoder trellis, `coeff/trellis.rs`; trials stay plain plus trim):
J_real TRAIN quality −3.3% / −3.0%, J −1.9 at k 0.1, for +14.9% host /
+10.8% Jetson P-frame CPU. Details, λ sweep and long-GOP numbers:
`docs/handoff/trellis.md` "AV2 Default".

## Reference MV lists and cross-frame CDFs (branch `av2-mvp`, 2026-11-10)

Session goal: the structural P-frame gap (pan_jaad_0101 ~9%, lowlight
~6% more inter bits than AV1 at fixed QP). Worktree `av2-mvp`, scripts in
`~/nanocodec-data/work/av2-mvp/` (`gatelist.sh` / `gatelist2.sh` three-decoder
gate lists, `probe2.sh` fixed-QP probes, `screen.sh`, `jbuild.sh` Jetson
build).

**Full AVM reference lists (`mv_refs.rs`; `av2.max_drl_bits` 1..5,
`av2.ref_mv_bank`).** The DRL list follows AVM `setup_ref_mv_list` beyond
its first two entries, in the encoder and our decoder:
- adjacent and non-adjacent spatial scan with AVM's duplicate-comparison
  budget (`MAX_PR_NUM` 16: once 16 comparisons are spent, later candidates
  are appended unpruned, duplicates included);
- the reference MV bank (`enable_refmvbank`): zeroed per superblock row,
  loaded at each superblock from up to four inter blocks of the row above,
  updated after each inter block, at most 64 updates per superblock;
- clamping, then global (zero), then for blocks larger than 32×32 (AVM
  tests `xd->width > 8` in 4×4 units) the row/column combinations of the
  first three entries;
- DRL symbols use all three `default_drl_cdf` types; indices past the
  derived entries are legal and name zero vectors.
- Trap: on a superblock's top row an 8-wide block has no second above
  position (`get_row_smvp_states`, `BLOCK_WIDTH_8`); scanning it costs a
  duplicate comparison and shifts the budget (found with random decisions
  and a debug dav2d build: `work/av2-mvp/dav2d-dbg`, `DEBUG_BLOCK_INFO` +
  `DEBUG_REFMV`, region set in `src/debug.h`).
- Oracle: `tools/codegen/check_av2_mv_refs.py` now also traces six entries
  with the bank (`FULL_LIST_HASHES`); the oracle needs `seq_params.mib_size`,
  `mi_grid_base` and `plane[0].dst.width` set or the bank silently does
  nothing.
- Gate (recon = ours = avmdec = dav2d): 19/19 (max_drl_bits 1..5 with and
  without the bank; 640×360, 642×362, 72×40, 136×128; q0 (recon == source),
  q1..q200, CBR 300; random decisions seeds 1..9). Defaults byte-identical.
- The engine prices every candidate vector of a block (`mode_bits`): mode
  and DRL-index bits are priced once per list (`Candidates::new`); pricing
  per call cost ~5M instructions per P frame at six entries.
- Where the gain comes from: the extra entries as motion-search seeds the
  engine measures, not cheaper signalling. With `decision.max_cheap_vectors`
  2 (the first two measured) the deeper list is +0.0..+0.6% bytes (the
  longer DRL code costs), and ranking NEW predictors by DRL + difference bits
  instead of the nearest vector changed nothing measurable.
- Fixed-QP probes (60 f 720p, q150/q180; pan_jaad_0101, lowlight_pp22_049,
  crowd_mot17_09): max_drl_bits 5 + bank -0.1..-0.7% bytes, +0.00..+0.04 dB;
  2 + bank about the same.
- CPU (crowd_mot17_09 720p CBR 600, P = (11 f - 1 f) / 10): x86 callgrind
  base 143.6M; bank only +1.8%, DRL 2 +1.5%, DRL 2 + bank +5.1%, 3 + bank
  +8.8%, 5 + bank +11.2%. Jetson instructions (jperf): bank +2.1%, 2 + bank
  +6.2%, 5 + bank +13.6% (cycles +2.5 / +5.8 / +12.3%).
- J_real TRAIN, DRL 2 + bank (k 0.1, x86 dCPU 5.1%): **-0.4% BETTER** (full
  -0.9% / low -0.9%; every class better except texture +0.0/+0.5; worst-1%
  Y -0.8%, NEG -0.3%), no guard. The periodic-key pass hit the 30-min
  timeout (not run).

**Cross-frame CDF context (`av2.cross_frame_cdf`).** Our AV2 coded every
frame from the default CDFs (`PRIMARY_REF_NONE`), while our AV1 loads
`LAST_FRAME`'s. Inter frames may now start from their reference picture's
final CDFs (`cross_frame_context` forward, signalled `primary_ref_frame`
0). Encoder backend and decoder keep one context per reference slot: the
frame's final models with every symbol count scaled by 3/4 (AVM
`reset_cdf_symbol_counters`, `(count * 3) >> 2`, not a reset to zero),
stored into the slots the frame refreshes.
- Trap (dav2d 237229e): it derives the primary reference only among inter
  pictures and, when none is found, decodes from the defaults even though
  `primary_ref_frame` is signalled (AVM inherits). So only inter pictures
  pass their CDFs on; the first P frame after a key starts from the
  defaults.
- Fixed-QP probes as above: bytes -0.8..-4.9% at equal PSNR (lowlight
  q180 -4.9%, crowd q180 -2.6%, pan q180 -2.0%); no CPU.
- Gate: 24/24 with the context on (the list set above with it, plus keys
  every 10 frames, three temporal layers, CBR, random decisions); defaults
  after the flip also with LTR (`--ltr-interval 4`).
- J_real TRAIN (k 0.1, no CPU): proxy-4 -2.2%, proxy-6 **-3.4% BETTER**
  (full -3.1% / low -3.7%; every clip better; bodycam -4.6%, crowd -2.9%,
  pan -2.5%, static -2.3%; worst-1% Y -2.6%, NEG -2.1%), periodic-key
  pulse -0.04 dB.
- VAL (all 11 natural clips, full gate): **J_real -2.6% BETTER** (full
  -2.3% / low -3.0%; PSNR-YUV -2.6%, NEG -1.8%, MS-SSIM -2.4%; worst-1% Y
  -2.7%, NEG -3.1%; lowlight -3.3%, pan -2.5%, bodycam -2.4%, crowd -2.1%,
  static -1.3% with static_otw_homes390 +3.0% the one worse clip), no
  guard, periodic-key pulse -0.14 dB.
- Long GOP (one key, 600 f, YUV per 200 f vs off): long_pan_bdd_00c12bd0
  600 kbps +0.07/+0.09/+0.09 dB, long_crowd_mot20_02 300 kbps
  +0.14/+0.14/+0.16, long_bodycam_airport_seg2 300 kbps +0.18/+0.20/+0.19;
  no drift. **Adopted: default 1.**
- Next on this axis: AVM would also inherit the key picture's CDFs (lost
  here for dav2d's sake: the first P frame after each key starts from the
  defaults); worth re-checking on a newer dav2d.

**Next levers.** DRL 2 + bank needs its VAL (TRAIN -0.4% with +5.8%
weighted CPU: a quality arm for Default if VAL agrees, rerun on top of the
cross-frame default); its CPU is the engine measuring every extra cheap
vector, so a cheaper measurement (bilinear only, or skip vectors within a
quarter sample of one already measured) would make it free-er. Then
compound (two past references) and skip mode; TCQ / parity hiding with the
CPU agent.

## Board at head, DRL VAL, skip mode (branch `av2-q3`, 2026-11-10 night)

Scripts: `~/nanocodec-data/work/av2-q3/` (`board.sh`, `screen.sh`,
`gatelist.sh` + `gatelist-small.sh` three-decoder gate lists, `tools/`
probes and callgrind `cg2.sh`).

**Board vs our AV1 at 7a4c6b0d** (cross-frame CDFs; VAL natural, full
gate; `reports/realboard-2026-11-10-0412.md`): **J_real -4.3%** (full -3.6%
/ low -4.9%; was -1.25% before cross-frame CDFs). Per class J full / low:
bodycam -7.5 / -6.2, crowd -1.5 / -3.2, lowlight **+2.6** / -0.6, pan -1.0
/ -3.2, static -10.6 / -11.5. PSNR-YUV -2.0%, NEG -3.7%, MS-SSIM -5.1%,
worst-1% Y -5.8%, NEG -1.7%. Guards: none. Open weak spots: lowlight
quality (+2.6% full), pan worst-1% NEG +3.4% (was +8.0%), periodic-key
pulse static/crowd +0.19/+0.18 dB, buffer overrun frames 107 vs AV1 40.

**DRL 2 + bank on the cross-frame default, VAL** (all 11 natural clips,
full gate, dCPU = 2:1 Jetson:x86 +6.7%): J_real **-0.2% BETTER** (quality
full -0.9% / low -0.9%; pan -1.8/-2.1, crowd -1.0/-1.1, static -0.7,
lowlight -0.5, bodycam -0.3; worst-1% Y -0.7%, NEG -0.9%), no guard,
periodic-key pulse -0.03 dB. The quality gain holds, but net of CPU it is
below the bar (+5% CPU wants ~0.5% J): not adopted at full cost.

**Refinement-only DRL seeds** (`nc_encoder` `mv_seeds`,
`av2.drl_ranked_entries`, landed default 6 = unchanged): the DRL 2 + bank
cost was mostly exact MC of the extra entries (`av1_w16/w32` +62M of +89M
per 10 P frames). Entries past `drl_ranked_entries` only compete with the
cheap vectors by bilinear distortion for refinement. P instructions
(crowd_mot17_09 720p CBR 600): ranked +6.0% x86 / +7.1% Jetson; seeds from
entry 2: +3.5% / +4.0%. TRAIN proxy-6 for seeds-from-2: quality -0.35%
only (J +0.1% with dCPU 3.8: AMBIGUOUS); the ranked entries carry most of
the gain.

**Skip mode (`av2.skip_mode`, default 0; encoder + our decoder).** Final
AV2 allows skip mode with one reference (AVM `av2_setup_skip_mode_allowed`:
both skip references slot 0, the restriction to compound frames is
commented out), so it needs no second reference: a block codes
`skip_mode` (before `is_inter`), `skip_txfm` in contexts 3..5, the CDEF
index, a skip-mode DRL index (`skip_drl_cdf`), then any residual; it
predicts with the same-reference compound `NEAR_NEARMV` of the skip-mode
list, `MULTITAP_SHARP` whatever the frame filter (dav2d `decode_b`).
- List (`mv_refs/compound.rs`): AVM `setup_ref_mv_list` for `{LAST, LAST}`:
  compound neighbours add their pair; single neighbours derive pairs (each
  after the first paired with the first single seen; `MAX_DR_STACK_SIZE` 4,
  `MAX_DR_PR_NUM` 2 comparison budgets); derived pairs, then the compound
  bank list (its own `rmb_buffer` list, sharing the superblock update
  count), clamping, the zero pair, row/column combinations for > 32x32.
- Single lists now see compound neighbours' two vectors (AVM scans
  `ref_frame[0]` and `[1]`), and compound blocks update the compound bank.
- Prediction: each vector at compound precision (`ROUND0` 3,
  `COMPOUND_ROUND1` 7) and `Round2(p0 + p1, 5)`: AV1's equal-weight
  compound, exactly. New nc-dsp kernels `Dsp::predict_compound` /
  `Dsp::average_compound` (generic over `I16Lanes`: AVX2, NEON, SIMD128,
  scalar reference), also behind `Dsp::av1_predict_compound`.
- Encoder: after the engine's single choice, the first
  `av2.skip_mode_candidates` (2) entries are ranked by prediction error +
  λ · bits without residual (approximate predictions: averaged 8-bit
  predictions, the single prediction reused when a vector repeats it);
  the winner is predicted exactly and coded through the normal residual
  path. Frames with switchable filters keep skip mode off (decoder:
  Unsupported), as do lossless frames.
- Gate (recon = ours = avmdec = dav2d): 22/22 (the DRL/bank list with
  skip mode, random decisions seeds 1..9 with skip-mode DRL indices past
  the list, 642x362, 72x40, 136x128, q0/q1, CBR, keys every 10, three
  temporal layers, LTR).
- Fixed-QP probes (60 f 720p): pan_jaad_0101 q150 -1.4% bytes +0.03 dB,
  q180 -0.7% +0.03; crowd q180 -0.1% +0.05 dB; lowlight_pp22_049 q180
  +0.2% -0.04 dB. 10-27% of ranked blocks pick it.
- CPU (P instructions, crowd 720p CBR 600): +12% with one ranked entry,
  +17% with two, after SIMD compound and ranking reuse (from +370% with the
  scalar reference compound). Costs left: ranking predictions (~30%), the
  exact compound of winners (~20%), the skip-mode list (~15%), trial bits.
- J_real TRAIN (k 0.1, quality only, dCPU 0): proxy-4 -0.1% (full -0.5% /
  low +0.2%; pan worst-1% NEG +6.4%), proxy-6 **-0.3%** (full -0.6% / low
  +0.0%), AMBIGUOUS; screen stopped there. CBR 300 probes: pan_jaad_0101
  +0.05 dB YUV at -0.4% rate, lowlight_pp22_049 +0.01 dB.
- **Not adopted**: about 0.3-0.5% quality against at least +12% CPU. In
  low delay with one reference it only averages two neighbouring vectors
  and saves a few mode bits; the low-rate end gains nothing. It stays
  (default 0) because our decoder now decodes skip-mode streams, which is
  part of decoder compliance. Real compound (LAST + LAST2, or NEW_NEWMV on
  one reference) needs a second reference in the engine and a joint
  search. SVT M12 `--rtc`, our bar, codes no compound either, so it is not
  a priority.

**Parity hiding (`av2.parity_hiding`, default 0; encoder + our decoder).**
Sequence `enable_parity_hiding` (with TCQ off, right after the TCQ flag)
and per-frame `allow_parity_hiding` (lossy frames, right after
`delta_q_present`: AVM reads TCQ and PH after the delta-Q flag, not after
the quantizer matrices). A luma transform other than IDTX with eob > 4
and at least four nonzero levels after DC codes its DC as a
`coeff_base_ph_cdf` index (`level >> 1`, 0..3; context from the five
template neighbours clipped at 3) plus, from index 3, a high range in
steps of two (context `hr_level_avg >> 1`); the parity is the sum of the
levels after DC, **each capped at `MAX_BASE_BR_RANGE` = 6** (not 15: the
first gate failed on exactly this; dav2d's `tok + (tok == 7)` shows it);
the DC sign uses `dc_sign_cdf[0][1]`. Shared walk (`coeff.rs`,
`coeff/parity.rs`), so writer and reader cannot drift.
- Encoder: `coeff::parity::conform` after the trellis or trimming moves
  one level by one where the parities disagree. AVM's trellis-off rule
  (toward the coefficient, least error) lost ~1% at fixed QP, because it
  raises levels; least squared error + λ · approximate rate
  (`level_bits`: 2.5 + magnitude for a nonzero level) gains instead.
  Zero levels under half the first reconstruction step are not
  candidates.
- Gate (recon = ours = avmdec = dav2d): 34/34 (random decisions, IDTX
  and the full inter set, skip mode, odd sizes, lossless).
- Fixed-QP probes (60 f 720p, q150/q180): lowlight_pp22_049 -0.6/-0.7%,
  crowd_mot17_09 -0.1/-1.0%, pan_jaad_0101 -0.3/-0.1% (bytes at equal
  PSNR-YUV, estimated).
- CPU (crowd 720p CBR 600): key frames +6.4% x86 / +5.0% Jetson
  (conform runs in every intra RD trial), P frames +0.8% / +1.2%;
  dCPU 1.1 for the screens.
- J_real TRAIN (k 0.1): proxy-6 -0.0%, train **-0.3% BETTER** (full -0.4%
  / low -0.4%; lowlight -0.9/-1.2, static -0.5/-0.8; worst-1% Y +0.0%,
  NEG +0.1%), no guard, periodic-key pulse -0.02 dB. Long GOP (one key,
  600 f, YUV per 200 f vs off): long_crowd_mot20_02 +0.02/0.00/-0.02 dB,
  long_bodycam_airport_seg2 +0.02/+0.02/+0.03, long_pan_bdd_00c12bd0
  0.00/+0.01/+0.01; no drift.
- **VAL does not confirm**: all 11 natural clips, full gate, J_real
  **+0.1% WORSE** (full -0.1% / low +0.0%; pan -0.8/-0.6, bodycam -0.4,
  but static +0.8/+0.9 and crowd +0.1/+0.4; worst-1% NEG +0.7%). Not
  adopted; default 0. It stays because our decoder now decodes
  parity-hidden streams (decoder compliance).
- Levers left: a trellis that prices the hidden DC (one bit less) and
  chooses the parity fix itself, instead of a fix after it; and skipping
  `conform` in estimate-only trials, to cut the key-frame cost.

**Next on quality.** TCQ: a state-dependent dequantiser in the decoder
and a 4- or 8-state trellis in the encoder. It is AVM's largest
coefficient tool, and parity hiding is off whenever TCQ is on, so it
replaces parity hiding rather than adding to it. The board's open spots
are the lowlight class (+2.6% J full) and pan worst-1% NEG (+3.4%).

## Buffer overruns: inter re-code ceiling (branch `av2-q4`, 2026-11-10)

Scripts: `~/nanocodec-data/work/av2-q4/tools/` (`probe.py`: CBR encode
with `--rate-log`, recon through a FIFO, per-plane PSNR, strict-bucket
overruns/peak, `TRACE=1` per-frame q/bits/occupancy; `batch.py`: a clip x
rate set, 4 at a time, overrun totals; `overruns.py`/`traj.py`: overrun
runs and bucket trajectories of cached board points).

**Where the 107 board overrun frames come from** (7a4c6b0d board, VAL):
`static_london_bus` 98 (AV1 39) and `static_otw_homes390` 9 (AV1 1); no
other clip overruns, no point is non-compliant (peak <= 1.37 buffers).
All are P frames: static refinement bursts (a base frame finer than every
reference, 15-17x its budget, 0.5-0.6 buffers) landing on a bucket that
the key loan keeps 0.6-0.9 full (the controller aims at the remaining
planned key debt, repaid over 10 s). AV1 bursts the same way but its
bursts happened to land on an emptier bucket (peak 1.12). On TRAIN the
static overruns are mostly `static_cam22`'s first key (1.18 buffers at
300 kbps; AV1's 1.11) draining.

Static set (6 static clips x 150/300/600/1200, 150 f) overrun frames:
AV2 149, AV1 65. Levers measured (`batch.py`):

| Lever | overrun frames | notes |
|---|---:|---|
| `rate.level_step_scale` 0.3 (AV1's per-frame octaves) | 166 | not the cause |
| `rate.first_key_boost_scale` 2.5 | london_bus 300/600: 32/58 | chaotic, not the cause |
| `rate.key_repay_seconds` 5 | 62 | TRAIN proxy-6 J_real +0.5% (stopped) |
| hold static refinement until the bucket has 0.5-1.0 buffers of room (prototype, removed) | 88-107 | the held refinement comes back as larger bursts (22x) |
| `rate.recode_overflow` 1.1 (keys too) | 37 | proxy-4 WORSE: cam22's key re-coded, +7.1% |
| inter-only ceiling 1.1, inter room floored at the drain | 42 | adopted |

**Adopted: `rate.recode_overflow_inter` (engine param, 0 = the
`rate.recode_overflow` ceiling), AV2 default 1.1.** Inter frames re-code
past 1.1 buffers, keys keep 1.4 (a planned loan the budget already
bounds). An inter frame may always take its drain (`strict_room`):
without the floor, the frames after a key that left the bucket above
1.1 were starved (cam22 worst-1% Y +22% at proxy-4). Other codecs are
byte-identical (default 0).
- TRAIN (k 0.1): identical on all 18 clips (NEUTRAL; no TRAIN clip
  bursts past 1.1), periodic-key pulse +0.00 dB.
- VAL (11 clips, full gate): overrun frames **66 -> 12**, J_real **+0.4%**
  (WORSE by the rule; `static_london_bus` +5.1%, homes390 +0.2%, the other
  9 clips byte-identical), no guard. Adopted as the price of compliance,
  like the 1.4 ceiling (+0.2..+0.4% VAL in every codec); revert = drop the
  one `DEFAULT_PARAMS` line. On the board AV2's static lead over AV1 on
  london_bus shrinks from -7.2% to about -2%.
- Long GOP (one key): `long_static_chirla_s024c2` 600 f 150 kbps YUV per
  200 f -0.39/-0.35/-0.15 dB at equal rate (overruns 43 -> 2), 300 kbps
  -0.04/-0.04/-0.08 (21 -> 4); `static_london_bus` 300 f 300 kbps per
  100 f -0.39/0.00/+0.02 dB (40 -> 11), 600 kbps -0.22/+0.01/-0.06 (41 ->
  1). The cost is early refinement; no drift.

## Lowlight, periodic-key pulse, TCQ scoping (branch `av2-q4`, 2026-11-10)

**Lowlight_pp22_049** (the lowlight class's +2.6% J full; 150 f CBR,
`tools/probe.py` at c4c787c4): AV2 trails AV1 on P-frame luma at the top
rungs only (508 kbps Y 40.90 vs 41.22, 1015 kbps 43.37 vs 43.91 dB at
equal rate; keys +0.5..+0.7 dB above AV1's with the same bits). One run
each at 1015 kbps, Y vs 43.37: `rate.cadence_scale` 1.0 +0.10 (worst-1%
and flicker guards failed before), `av2.cdef_search_row_period` 2 +0.11,
`av2.inter_tx_types` 1 +0.09, `av2.max_drl_bits` 2 +0.02, trellis λ 0.7
+0.07, `av2.coeff_trim` 0 -0.01, `av2.skip_estimate` 0 0.00,
`av2.p_tx_split` 2 -0.05, λ 0.17 -0.13, `decision.exact_rank_margin` 0.5
-1.37. CDEF search sampling is not specific to noise: period 4 gives
+0.03..+0.05 dB YUV on crowd, pan, static and both lowlight clips, period
2 +0.03..+0.09, for +2..+3.5% instructions (period 4, 11 f incl. key;
AV1 already samples every 4th row). J_real TRAIN for period 4 (k 0.1,
dCPU 4): proxy-4 +0.6%, proxy-6 +0.2% (quality full -0.4 / low -0.1):
the PSNR gain does not reach NEG/MS-SSIM; stopped, not adopted. What is
left is the structural P-frame gap at high rate on grain, where dense
residuals dominate: TCQ (below) is the AV2 tool aimed at it.

**Periodic-key pulse** (IP 2 s, two lowest rungs, `probe.py` pulse =
key Y - median of the 8 P frames before; AV1 / AV2):
`crowd_pp22_051` 127 kbps +0.28 / +0.41 dB, 254 +0.23 / +0.45;
`static_cam29` 131 -0.85 / -0.72, 262 -1.00 / -0.97 (static keys sit
*below* their P frames in both codecs; the term is |pulse|). An AV2
`rate.periodic_key_boost_scale` 0.7 (VVC's value) changes nothing (crowd
+0.38/+0.48, static -0.87/-0.96): the key floor (`rate.key_level_offset`
3) sets these keys, not the budget. Crowd wants a lower floor and static
a higher one, and `key_level_static_scaling` cannot tell them apart
(both have still cameras). A key aimed at the recent P frames' measured
quality would fix both, but the controller has no intra quality model.
Both classes are under the 0.25 dB guard on the board (+0.19 / +0.18 dB);
no change.

**TCQ: built, conformance-gated, off by default (`av2.tcq`, 0).** See
the section "Trellis-coded quantisation" below.

## Trellis-coded quantisation (branch `av2-q4`, 2026-11-10)

**Syntax (encoder and our decoder).** The sequence codes `enable_tcq`:
`sequence::TcqFrames` Off, Every (`TCQ_8ST`) or Signalled (`TCQ_8ST_FR`, a
per-frame `tcq_mode` bit after `delta_q_present`). `allow_parity_hiding`
follows only for frames without TCQ, and `enable_parity_hiding` only in
sequences that are not Every. Frame headers carry `levels:
coeff::LevelCoding` (Plain, ParityHiding, Tcq; they are exclusive), in
place of the old `parity_hiding` flag. TCQ applies to lossy luma: every type
we code is of the 2D class (AVM `tcq_enable`). `coeff/tcq.rs` has:
- the AVM 8-state machine;
- the base models of states 2/3/6/7 (`coeff_base*_cdf[..][1]`: generated
  `BASE_TCQ`, `BASE_LF_TCQ`, `TileCdfs::base_tcq` / `base_lf_tcq`; the
  last coefficient never uses them);
- remainders that count pairs from one below the region's saturation, so a
  coded low part keeps the level's parity;
- the dequantiser: `2L − [Q1]` half steps, masked to 24 bits, one more
  shift than plain (`transform::Dequantizer::Tcq`).
The coefficient walk is specialised per level coding (`code_levels::<WALK>`).

**Encoder.** Every luma transform of a TCQ frame, rate-distortion trials
included, is chosen by an exact Viterbi search (`TcqQuantizer`):
- eight states, each with its own coefficient contexts, which the cheaper
  path into the state keeps;
- per quantizer and coefficient, the levels at and above the magnitude,
  and zero when small;
- an all-zero tail from which any position of at least half a step may
  become the last level;
- pricing through the tile's models (`RateModel::tcq_level_rates`), each
  distinct (neighbours, quantizer) once per position;
- λ = mode-decision λ × `quant.trellis_lambda_scale`.
The final coding does not search TCQ luma again (it changed nothing). What
did not work, each at equal rate, 60 f CBR (crowd_mot17_09 600, pan_jaad_0101
600, lowlight_pp22_049 1015 kbps), luma vs TCQ off:

| Variant | Y vs off | P instructions vs off |
|---|---|---|
| exact search in trials (adopted form) | +0.15 / +0.23 / +0.18 dB | +75% |
| plain trials, exact search on the winner only (as the trellis) | −0.2 / −0.9 / −0.4 dB | +31% |
| context-free proxy rate in trials, exact winner | −0.2 / −0.8 / −0.4 dB | +55% |
| one shared (plain-level) context for every path | −0.0 / +0.0 / +0.1 dB | +32% |
| coefficients below a quarter step forced to zero | +0.07 / +0.03 / +0.08 dB | — |
| greedy TCQ for transforms with < 3 plain levels | +0.07 / +0.19 / +0.13 dB | +66% |

Mode decision must see the levels TCQ will code, small levels must stay
candidates (their parity steers the states), and the contexts must follow
each path.

**Results (adopted form, `av2.tcq` 2 = inter frames only).**
- J_real TRAIN, k 0.1, x86 dCPU +72%: proxy-4 quality full −2.6% / low −1.5%
  (every clip better; worst-1% Y −0.0..−5.4%), J +5.1% WORSE; proxy-6
  quality full −2.9% / low −2.3%, J +4.6% WORSE. Stopped there: the full
  TRAIN stage was 26 min at this CPU.
- Break-even at k 0.1 is about +26% P-frame instructions.
- Key frames with TCQ (`av2.tcq` 1) cost +239% key instructions (every
  intra trial is searched) and lost static_cam29 0.3 dB at 60 f.
- Default 0. Not screened on VAL or long GOP (not adopted); the gate below
  covers the syntax.
- Gate (recon = ours = avmdec = dav2d): 17/17
  (`work/av2-q4/tools/gatelist-tcq.sh`): q40..q220, CBR, random decisions
  at 642x362 / 72x40 / 136x128, q1, lossless (TCQ off there), keys every 5,
  three temporal layers, LTR, the full inter set with P intra modes, DRL 5 +
  bank + skip mode, `tcq=2` with parity hiding on key frames, fixed CDFs.

**Off path.** The coefficient walk now dispatches once per block (plain,
parity hiding, TCQ), and the per-position pricing helpers are inlined, so
TCQ off and parity hiding off add nothing per coefficient. Default streams
are byte-identical. crowd_mot17_09 720p CBR 600, callgrind:
- 31 f: 5.670G (c4c787c4) → 5.658G;
- 11 f: 2.813G → 2.785G (−1.0%);
- coefficient functions vs the pre-parity-hiding 0d8d1eca: about +0.2%,
  the rest of the gap being later engine speedups.

**Jetson cycles of the off path (2f9185e7 → follow-up).** 2f9185e7 cut
instructions but the off-path speed agent measured Jetson cycles up
(jperf, 60 f CBR 600, a80755dd → 2f9185e7: crowd +1.0%, bodycam +0.8%, pan
+0.3%). Bisected on the Jetson (min of 5-7 rounds; parent vs its own copy
reads −0.14%, the noise floor):
- the forced inlines are not the cause: dropping them all is +2.9% /
  +2.2% cycles (and +1.5% instructions); moving the parity-hiding and TCQ
  walks out of line (`#[cold]`) is +1.5% / +0.9%, worse than inlined;
- the TCQ CDF sets in `TileCdfs` are. Without them crowd reads +0.4..+0.6%,
  and with them generated last (`check_av2_cdf_models.py` sorts `_tcq`
  families to the end of `TileCdfs`) crowd reads +0.3..+0.5% and bodycam
  +0.3%. Splitting the trellis cost cache into a plain half and a TCQ half
  changed nothing measurable (kept: the plain half stays compact).
The off-path speed agent still read dc9cc899 at +0.8% cycles on crowd and
bodycam against a parent copy, so the TCQ models now live outside the hot
set: `TileCdfs` holds `tcq: Option<Box<TcqCdfs>>` (generated), built on
first use by TCQ frames at the defaults of the category the context started
from (as AVM's frame contexts carry them; unbuilt sets have nothing for
`restart_adaptation` to move). `TileCdfs` is `Clone` rather than `Copy`
(its users clone it where they copied). x86 31 f crowd 5.645G → 5.614G,
byte-identical; gate 19/19 (the TCQ list plus adaptive estimates and keys
every 6 with cross-frame contexts). Jetson cycles, three
quiet-gated jperf runs (load ≤ 1.22 at start, min of 5 rounds, all
binaries interleaved), mean vs a80755dd, crowd / bodycam: a80755dd copy
+0.63 / +0.23, dc9cc899 +1.26 / +0.71, a83c1b61's nc-av2 +0.60 / +0.22,
i.e. level with the parent copy. Single runs of the same binary move up to
±0.6% (±2% while other agents compile on the board), and the binary
listed first reads slightly faster: compare averages against a copy of
the base listed second.

**Next for TCQ.** It needs about a third of its trial cost to break even
at k 0.1. Ideas:
- price each state's context incrementally (the neighbours of a position
  change only in the path's last two diagonals);
- prune states whose cost trails the best by more than a margin;
- run the exact search only on transforms whose plain levels are dense,
  with a good cheap search for sparse ones (the greedy one above lost half
  the gain);
- tune the TCQ λ and rounding (untried; AVM's encoder offsets qindex for
  TCQ).

## TCQ cost (branch `av2-tcq`, 2026-11-10)

Goal: make `av2.tcq` 2 affordable (it was +74% P instructions for
quality full −2.9% / low −2.3%; break-even at k 0.1 is ~+25%). Not
reached: the best affordable form is still J > 0. Default unchanged
(`av2.tcq` 0). Scripts: `~/nanocodec-data/work/av2-tcq/tools/`
(`probe.py` CBR/`QP=` probe, `trio.sh` the three 60 f probe points,
`gatelist-tcq.sh` + `gate.sh` the three-decoder gate, `jbuild.sh` Jetson
build; Jetson `~/nanocodec-scratch/av2-tcq/jtcq.sh BIN params`).

**Exact speedups (landed; TCQ streams byte-identical, default streams
byte-identical).** x86 callgrind, crowd_mot17_09 720p CBR 600, 11 f,
P-frame instructions vs TCQ off: +74% → **+44%**. Default path (TCQ off)
−0.9% P (the plain trellis shares the cheaper neighbour reads and lazy
base pricing). Where the old cost went: 252k searched positions per 10
P frames (13k searches, ~3.6 searched positions per coded one), ~7 live
states each, ~4200 instructions per position. Changes:
- survivors as flat arrays swapped by reference (the old `Option<Node>`
  copies moved ~2.8 KB per position);
- one rate memo per position keyed by (quantizer, capped base magnitude,
  `levels::luma_base_magnitude`): the 8 paths read 1-3 distinct
  contexts; misses price by key without re-reading neighbours;
- candidate symbols prepared once per position (`TcqSymbols`), the
  half-step dequantizer looked up once (`HalfStepDequantizer`);
- neighbour reads via a slot table and the row stored in `ScanPosition`;
- base costs priced per symbol on first use (`CostCache`, `UNPRICED`).
Jetson (60 f crowd / bodycam incl. key, before lazy pricing): exact TCQ
instructions +33% / +42%, cycles +37% / +50%.

**Pruning (`av2.tcq_prune_bits`, landed, default 0 = exact).** Luma Y at
equal rate vs TCQ off, 60 f CBR crowd 600 / pan_jaad_0101 600 /
lowlight_pp22_049 1015 (`trio.sh`), and P instructions:

| prune bits | Y vs off (dB) | P instr vs off |
|---|---|---|
| exact | +0.15 / +0.23 / +0.18 | +44% |
| 8 | +0.13 / +0.23 / +0.17 | +39% |
| 5 | +0.12 / +0.20 / +0.16 | +32% |
| 3 | +0.12 / +0.13 / +0.10 | +25% |
| 0 (one survivor) | +0.02 / −0.01 / −0.09 | +22% |

J_real (prune 5, `--dcpu 35`, k 0.1): proxy-4 full −2.9% / low −2.0%,
proxy-6 full −2.8% / low −2.2%, J +1.0%; **full TRAIN full −3.2% / low
−2.6%, J +0.6% WORSE** (no guard; every class better: PSNR-YUV −2.6%,
NEG −4.4%, MS-SSIM −2.7%, worst-1% Y −3.0%, flicker +0.01 dB). Break-even
for that quality is dCPU ≈ 29%. Jetson at 9376a9ee (jperf, 60 f incl.
key, crowd / bodycam, vs TCQ off):

| setting | instructions | cycles |
|---|---|---|
| exact | +33% / +42% | +35% / +44% |
| prune 5 | +22% / +27% | +31% / +40% |
| prune 3 | +18% / +21% | +23% / +30% |

Pruning saves fewer cycles than instructions (the pruned loop is
branchy). With the 2:1 Jetson:x86 weight, prune 5 is dCPU ≈ 33-35% and
prune 3 ≈ 27% for about two thirds of the gain: neither reaches J < 0.

**What did not work** (all measured with `trio.sh`, Y vs TCQ off):
- plain trials, TCQ only on the final coding of the winner (idea 1;
  reproduced the handoff's result): −0.24 / −0.87 / −0.38 dB at +22% P.
  At fixed q200 on pan it codes 6% fewer bits at −0.45 dB: TCQ's union
  grid of half steps makes plain trial costs a poor proxy (it changes
  which layouts and skips win);
- a plain pre-trial screening skip before the TCQ trials (skip when the
  plain cost exceeds the skip cost by 5% / 20%): −0.24..−0.84 /
  −0.06..−0.55 dB;
- pruning against the all-zero tail (not just among states): loses all
  of the gain;
- TCQ λ × 0.7 / × 1.4: no better than 1.0 on YUV.

**Where the remaining cost is** (prune 5): fixed per-position work
(candidates, symbols, the tail's end-of-block pricing at every position
of at least half a step, ~35M of the remaining ~450M) is about half; the
rest is per live state (context key, relax, the 104-byte context copy and
advance). Next ideas, none tried: copy-on-write contexts (a level-0 child
can share its parent's context once diagonal entry clears in place, and
paths sharing a buffer share its key); an end-of-block cost memo by
(class, top extra bit, type context); a branch-light state loop for the
Jetson (all eight states, no INF tests). Even all of these together are
unlikely to reach the ~+10% the CPU target asks for; TCQ looks like a
Default-quality tool only if Mark accepts ~+25-30% P CPU.

## Exact CPU cuts, branch `av2-cpu2` (2026-11-10)

Scripts: `~/nanocodec-data/work/av2-cpu2/tools/` (`jbuild.sh NAME` Jetson
build of the worktree to `nc-NAME`/`ca-NAME`; `jab.sh ROUNDS CODEC BIN...`
jperf Default encode crowd / bodycam_bc1 / static_cam22 720p 60 f CBR 600
1000 ms; `jdec.sh` jperf decode; `jratio.sh BIN ROUNDS FRAMES KBPS...`
(`BUF=` buffer ms) rate-matched AV2/AV1 plus an AV2 + TCQ prune 5 arm;
`cgab.sh`, `cgratio.sh` x86 callgrind; `ident6.sh` six-codec identity;
`gatelist.sh` 15-point three-decoder gate; `jcat.py` per-stage perf diff).
Landed 316f5cb7, every commit byte-identical (ident6, gate recon = ours =
avmdec = dav2d 15/15, checkasm AVX2 and NEON):

| Commit | Change | x86 callgrind 31 f (crowd / bodycam / static) | Jetson cycles |
|---|---|---|---|
| 9f5abfe8 | `I32Lanes::mul_add4`: AV2 DCT dot products four constants at a time (NEON `mla` by element of one loaded constant vector instead of a broadcast load per product) | NEON only | instructions -2.3/-2.9/-3.8 %, cycles ~-0.5 % |
| b7ccccf6 | DC-only `DCT_DCT` transforms (a quarter of the reconstructions) add one constant residual (`Av2TxSize::inverse_dc_residual`), encoder and decoder | -0.88 / -1.17 / -0.61 % | with the above -1.3 / -2.2 / -1.8 % |
| b80d876f | CDEF filtering after the search reads the search's unfiltered plane copies (one copy per frame, not two) | ~0 | (below) |
| 796209be | `transform::quantize` via `quantize_from` (no copy), no end-of-block pass when nothing is nonzero | -0.30 / -0.29 / -0.45 % | (below) |
| d1119925 | a recording entropy writer (CDEF search, the Default) codes nothing live: `replay` codes the tile from the log | -1.30 / -1.08 / -1.53 % | the three together -1.7 / -1.8 / -1.9 % |
| 316f5cb7 | dequantize only the square the inverse DCT reads (`Av2TxSize::inverse_read_side`: the nonzero corner in whole 8-wide tiles; checkasm fills the rest with garbage) | -0.18 / -0.30 / -0.07 % | -0.6 / -0.95 / -0.5 % |

All together, Jetson jperf (60 f CBR 600 incl. the key): encode cycles
**-3.6 / -4.9 / -4.1 %** (instructions -4.9 / -5.9 / -6.3 %); decode of
our CBR 600 / 1200 streams -1.2 / -1.9 % (the DC path and the square
dequantization serve the decoder too).

**The NEON transforms are bound by the vector multiplier.** Microbenchmark
on the Orin (8 independent chains): `mla.4s`, `smlal` (16x16->32) and
`mla.8h` by element each issue one per cycle, `sdot` and `add` two. So
16-bit operands buy nothing for AV2's 32-bit products (`smlal` is no
faster than `mla.4s`); only fewer multiplies or `sdot` (i8 x i8, 16 MACs)
would. The integer DCT matrices are i8, but the residuals (9 bits) and the
second pass (17+ bits) are not: `sdot` would need two or three byte
planes per input and a full matrix product instead of the butterflies,
for at most ~25 % of the transform's time. Not attempted.

**Real-use regression found: the inter re-code ceiling at the CLI's
default buffer.** `rate.recode_overflow_inter` 1.1 (c4c787c4, AV2 only)
re-codes inter frames past 1.1 buffers. With the 1000 ms buffer of the
eval harness and `jab.sh` it never fires on crowd or bodycam (callgrind
identical to `=0`), but at the CLI default `--buffer-ms 500` it re-codes
26 of 150 crowd frames at CBR 600: x86 callgrind 31 f **+22 %**
(6.84G vs 5.62G with `=0`), Jetson 150 f crowd +22 % cycles against a
build without it. Ratios measured without `--buffer-ms` (`jratio.sh` of
`av2-cpu6`, the brief's ~1.38-1.41) are not comparable before and after
c4c787c4: at 500 ms the Jetson ratio is now ~1.70 at the base and 1.66
after these cuts. Owner of the rate-control decision: the coordinator /
AV2 quality agent (a cheaper re-code, a larger default buffer, or keeping
it as the price of compliance).

Tried and dropped: the CDEF search measuring units the candidate leaves
alone from one unfiltered error each, instead of refreshing the measured
rows of the trial plane per candidate (x86 +0.1 %, Jetson +0.0..+0.3 %:
the row copies are cheap next to the per-unit branch); a forward-transform
memo (the same residual is transformed again in 24 % of 4x4, 7 % of 8x8,
5 % of 16x16, 3 % of 32x32 and 1 % of 64x64 trials: too few large ones).

**Ratio after these cuts** (rate-matched vs AV1 Default, crowd_mot17_09
720p, `--intra-period 300 --buffer-ms 1000`; same binary for both codecs):

| Build | Jetson 150 f, 3 rounds, core 3: 300 / 600 / 1200 | x86 callgrind 60 f | AV2 + TCQ prune 5 vs AV2, Jetson |
|---|---|---|---|
| 0aab43bf (session start) | 1.367 / 1.422 / 1.414 | 1.284 / 1.320 / 1.324 | +28.6 / +51.8 / +87.2 % |
| 316f5cb7 | 1.318 / 1.375 / 1.367 | 1.250 / 1.284 / 1.290 | +30.0 / +54.7 / +91.5 % |

Weighted 2:1 **~1.33x** (from ~1.37x). TCQ's own cost did not shrink
(+17.9 -> +18.2 ms per frame at CBR 600: none of these cuts touch the TCQ
luma path), so against the cheaper base its share grew by ~3 %: the
prune-5 TRAIN J of +0.6 at `--dcpu 35` becomes ~+0.7 at the same quality.
Rate-matched over 150 frames TCQ costs far more on the Jetson than the
60-frame CBR 600 jperf figure (+31 / +40 %, key included) the TRAIN screen
was costed with: +30 % at 300, +55 % at 600, +92 % at 1200 kbps (it grows
with the coded coefficients). Costed that way (Jetson mean ~+59 %, x86
~+35 %, 2:1 weighted ~+51 %) prune 5 is J ~+2 at k 0.1: TCQ needs its
trial cost cut by well over half before a re-screen.

Where it stands (Jetson perf, bodycam_bc1 60 f CBR 600, AV2 at 316f5cb7
minus AV1, in % of AV1's samples): forward transforms +8.2 (forward32
alone 5.9 % of AV2: multiplier-bound, see above), coefficient walks +8.1,
quantizer and trellis +6.6, inverse transforms +5.1, MC +5.0 and memcpy
+4.9 (64x64 leaves and more trials), variance +3.8, CDEF +3.3, MV
candidates +3.2; mode decision -4.7. The remaining gap is the trial count
(more and larger transforms per block than AV1), not missing kernels:
exact levers above ~0.5 % are gone. Next: near-exact screens of fewer
trials (e.g. a trial-distortion estimate behind a quantizer gate; `av2.trial_distortion`
was removed 2026-12-02, param purge round 2), and the
re-code ceiling decision above.

## Gotchas

- Engine vectors are quarter-sample (x, y); AV2 vectors are eighth-sample (row, col): multiply by two.
- `luma_filter` is the frame filter's kernel (regular `Filter::Av1` by
  default; switchable frames rank with regular). AV2 bilinear quarter-pel
  luma equals H.264 chroma bilinear at eighth positions (`prediction.rs`).
- GLOBALMV blocks code no interpolation filter in switchable frames
  (`interp_filter::is_coded`).
- `relative_quantizer` is qindex/255 on AV2's coarser scale, so engine
  thresholds tuned on AV1 see a finer quantizer than intended. Tune or map it.
- The audit (2026-11-08) recommends rejecting engine params that do nothing.
  On the engine path, planner/motion params now take effect.
- dav2d is pinned to a main-branch commit; the conformance claim rests on avmdec.
  It ignores a signalled `primary_ref_frame` that points only at key
  pictures (see cross-frame CDFs): never inherit a key picture's CDFs.
- Any even picture size: the backend codes the size rounded up to whole 8x8
  blocks (`packet::coded_size`) and signals a right/bottom conformance window
  in the sequence header. avmdec `--rawvideo` crops to it; dav2d 237229e
  parses it but writes the coded frame, so `nceval.dav2d_crop` crops dav2d's
  output (manual gates must crop too). Our decoder outputs the visible size.

## Astra ordinary variance, 2026-11-13

Paired width-eight NEON dot products and audited removal of repeated extent
checks reduce whole Jetson Fast cycles 0.58–0.72% across the three chart clips;
Default improves 0.16–1.50%, with identical streams and reconstructions.
Forward32 and vertical-gate follow-up trials were not adopted from their whole
results. See [measurements and validation](astra-av2-variance.md), including
the common hardened-guard benchmark baseline and the remaining reference gap.

## Shared encoder CDF trial (2026-11-14)

The [shared CDF adaptation trial](astra-encoder-cdf.md) was exact but rejected:
whole Jetson AV1/AV2 encoding and the AV1 decoder guard regressed. Runtime unchanged.

## CDEF probe replaces the quantiser model in Fast and Faster (branch `cdef-model-fix`, 2026-11-18)

**Cause.** `av2.cdef = 1` (AV2 Fast and Faster) coded SVT-AV1's quantiser-only
CDEF model (`nc_encoder::cdef_strengths_from_q`), each plane kept only where a
sampled check found it better than off. Per-frame dumps (model vs the one-set
search, 60 frames at qp 120 and 90, AV1 steps ~66-392) on CTC FourPeople and
Johnny, MOT20-05 and four VC-1K phone clips: the model gives luma primary 1-2
with secondary 0 and chroma 0-1 (off below step ~100); the search picks luma
primary 3-15, usually with secondary 2, and chroma 2-9, on every clip. Agreement
was 3% (luma) / 11% (chroma) of frames. Two further reasons the model's luma
does nearly nothing: `cdef_adjust_strength` rounds a primary of 1 to 0 on 8x8
units of variance below 1024 (2 becomes 1), and the check could only turn the
model off, never strengthen it. The model's strength depends on the quantiser
alone while the search's best strength at one quantiser spans 3 (FourPeople) to
15 (dark phone video), so no quantiser-only curve can match it; dark video,
with the least texture, lost most (VC-1K matched QP: -29 to -47% for the search).

**Fix (shared).** `nc_encoder::cdef_probe_candidates` /
`cdef_probe_luma_refinement` / `CDEF_PROBE_LUMA` / `CDEF_PROBE_CHROMA`: per
plane type, measure off, the model's strength and a short ladder (luma 0/2, 3/2,
10/2, then the grid's next stronger primary with secondary 0 and 2; chroma 2, 5,
9) on the sampled unit rows, and code the least-error set. AV2's
`cdef::choose_and_filter` uses it; the sample keeps at least 256 units
(`probe_units`: on static content every 16th row of the few coded units left
the probe almost nothing). Agreement with the search: luma 45%, chroma 56%.
Like SVT-AV1 M8-M13 (`cdef_search_level` 7: luma measured on {0, 15} with
secondary, rows subsampled by 4), luma is measured; unlike it, chroma is
measured too (the search picks chroma 2-9 where the model gives 0-1) and no
filter set is reused across frames yet.

**Results (probe vs the old model, both at 65e860fb3; Fast / Faster).** VC-1K 12
clips, matched-rate fixed QP: BD-J -14.0% / -15.7%, every clip better (worst
-4.0% / -5.4%, dark up to -49%); the one-set search measured -14.1% / -15.8%.
CTC lens (aom-ld, 12 sequences): J -1.0 / -1.0, Weighted -2.5 / -2.7, worst
sequence +0.1 / +0.3 J (TouchdownPass MS-SSIM +9%: the search makes the same
strong choices there, 72% luma agreement). CBR pool L1 (rotation 2026-11-18):
J -3.4% / -4.5%; the search on the same draw -3.9% / -4.5%. CPU: callgrind
FourPeople 720p CBR 600 +1.4% / +3.1%; dark VC-1K +14.1% (the final filter, now
on, is most of it: `apply_searched` 10% of the encode there); c8a lens time
+3.8% / +3.9%. The 256-unit minimum sample cost +6.1% (as the search) and was
cut to 64.

**Open.** Per-clip CBR losses above 1% J are VMAF-only with PSNR gains
(L1: bodycam antare +2.5% VMAF +6.3%; Faster cevo_ukof static +2.0%, chad
+1.7%); the search shows the same scatter on the same draw (otw_lots +2.6% for
the search, +0.7% for the probe), so they look like the SSE criterion's VMAF
cost on static and low-motion clips, not probe errors. The periodic-key pulse
guard trips on static clips whose P frames improve most (meva_admin: key 300
+0.6/+0.7 dB absolute, P +0.4/+1.6 dB at 150/400 kbps). AV1 Faster/Veryfast
cap their strong luma candidate at 3x the model's primary
(`cdef_local_strong_model_scale`), the same model weakness in a milder form:
removing the cap is -1.1% J on VC-1K for Veryfast (dark up to -6.6%, one
clip +1.7%); the shared probe would replace the cap.

**Follow-ups (owner, 2026-11-18).**
- A VMAF-aware CDEF strength criterion: the probe and the search both pick by
  squared error, which costs VMAF on static and low-motion clips (the accepted
  per-clip losses above). Idea `cdef-vmaf-aware-strength`.
- AV1 Faster/Veryfast's strong luma candidate is capped at 3x the model's
  primary (`cdef_local_strong_model_scale`): -1.1% J on VC-1K without the cap
  for Veryfast. Replace the cap with the shared probe. Idea
  `av1-veryfast-capped-strong-cdef`.
  Tried 2026-11-18 (vp9-vf-retune) on AV1 Veryfast in CBR, pool L1 (n 24):
  the cap removed, quality J +0.37% [-0.87, +1.74] (x86 instructions
  +0.2%); the shared probe choosing the strong candidate on searched frames
  (every 16th unit row), quality -0.29% [-1.54, +1.17] for +4.4%
  instructions (Faster +2.0%). Both trip the videocall class guard on one
  dark VC-1K clip (android lowlight 3685591311, 300 kbps: +19.0 / +18.8%),
  while its darklight sibling gains (-2.4 / -5.8%). Not landed; the probe
  patch is in `~/nanocodec-data/work/vp9-vf-retune/av1-cdef-strong-probe.patch`.

## Deblocking and the AV1 lane layout (av1-lpf-tiers, 2026-11-20)

Question (Mark): can AV2's deblocking use the AV1 lane layout
(`nc-dsp/src/deblock/lanes.rs`)? Its filter cannot: AV2 decides in 16-bit
words (curvatures, Q15 ramps), the AV1 lane kernels in bytes. The driver
already has the layout's shape: an entry table per edge line (`EdgeMap`),
32-line chunks of 8 segments, each segment's thresholds loaded as vectors.
Measured on Johnny 720p, 60 frames, Default (`medium`) and Faster, AVX2
callgrind of decode (1304.8M): `filter_picture` 24.1 %, of which
`av2_deblock_line` 15.1 % (`av2_chunk` kernel 10.3 %, `Av2Segments::new`
3.6 %), the rest edge marking.

- Writing the segment filters straight into the kernels' layout (four
  `i16` tables, the AV1 entries' idea): exact, but decode +2.6 % (Default)
  / +0.9 % (Faster) instructions, encode +0.6 % / +0.3 %: four tables to
  fill and clear per line cost more than the per-chunk copy. Branch
  `av2-deblock-table-experiment`.
- Landed: `Av2Segments::new` branch-free (one range test per chunk):
  decode −0.10 % (Default) / −0.09 % (Faster), encode −0.02 / −0.03 %,
  streams identical, AVX2 and AVX-512 alike.
