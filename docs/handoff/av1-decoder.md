# AV1 decoder conformance (Main profile, 8- and 10-bit 4:2:0) — handoff

10-bit and the shared high-bit-depth design: `docs/handoff/high-bit-depth.md`
(libaom's 242 Main vectors, 66 of them 10-bit, all MD5-exact since
2026-11-16).

Goal (Mark, 2026-11-09; not yet met): the AV1 decoder
(`crates/nc-av1/src/decoder/`, also the WASM browser decode path) decodes
any AV1 Main-profile stream. Today it passes the 242 libaom test vectors (not
an official suite; Argon not run) but rejects quantizer matrices, block
loop-filter deltas, segment features other than the quantizer, lossless
segments in mixed frames, odd frame sizes and switch frames
(`decoder/subset.rs`). (H.264 is at 110/190 official streams, interlace
missing; VP9 at 305/305 libvpx vectors.) No 10-bit, no 4:4:4/4:2:2; monochrome only if cheap.
Hard constraint: decoding our own streams must not get slower (native
callgrind and WASM), so new tools sit behind per-frame/per-block flags.

## Conformance suite

`tools/ci/av1_conformance.sh [runner arguments]`: the generic runner
(`tools/ci/conformance.py --suite av1-libaom`) over the libaom v3.15.3
Main-profile vectors (`test/test_vectors.cc`: 176 `av1-1-b8-*`, 66
`av1-1-b10-*`; list with both SHA-1s from `test/test-data.sha1` in
`tools/conformance/av1_manifest.txt`). `tools/dev/conformance_fetch.py
--suite av1-libaom` downloads them from the libaom test-data bucket into
`~/nanocodec-data/conformance/av1/streams` (untrusted data, never in the
repo); `tools/dev/conformance_manifest.py --suite av1-libaom` records
aomdec's output MD5s (`--i420`: monochrome with grey chroma, as libaom's
shipped per-frame MD5s, which they agree with) in
`tools/ci/av1_conformance_libaom.json`. A failing vector names its first
wrong picture. Argon was not used in
this pass (a far larger corner-case suite, much of it 10-bit or other
profiles); whether it is freely available is still to be checked.

| Date | Commit | Vectors bit-exact | First blocker (vectors) |
|---|---|---:|---|
| 2026-11-09 | 4f1b8d31 (suite) | 0 / 176 | subset header check: 174, spatial layers: 2 |
| 2026-11-09 | e99fc54e (full headers) | 0 / 176 | 128x128 superblocks: 172, intra edge filter: 3, monochrome: 1 |
| 2026-11-09 | partition walk | 0 / 176 | loop filter deltas: 167 (frame gate); with the frame gates lifted the walk reaches blocks in 128x128 SBs: 169, rectangular/4x4 blocks: 1 |
| 2026-11-09 | 92c51f0d (loop filters) | 0 / 176 | loop restoration: 136, 128x128 superblocks: 31 |
| 2026-11-09 | 41db64cf (intra blocks) | 0 / 176 | loop restoration: 136, filter intra on rectangular transforms: 24, OBMC/warp: 7 |
| 2026-11-09 | loop restoration wiring | 0 / 176 (first frame right: 9) | filter intra on rectangular transforms: 158, OBMC/warp: 9, multiple tiles: 3 |
| 2026-11-09 | rectangular filter intra | 1 / 176 (first frame right: 163) | OBMC/warp: 166, multiple tiles: 3, no frame-end CDF update: 2 |
| 2026-11-09 | single-reference inter, temporal MVs | 160 / 176 | multiple tiles: 3, compound: 2, no frame-end CDF update: 2, 5 mismatches (widths 196, 66x18) |

## Structure

- `decoder/obu.rs`: OBU framing with layer ids, tile group header (§5.3,
  §5.11.1). Operating point 0 is decoded (§7.18); OBUs of other layers are
  dropped; temporal delimiters, metadata, padding and reserved OBUs ignored.
- `decoder/sequence.rs`: every sequence header field (§5.5), including
  timing/decoder model, operating points, frame ids, all tool flags,
  order hints, colour config (8 or 10 bits; 4:4:4 rejected).
- `decoder/frame_header/`: every frame header field (§5.9): show-existing,
  frame ids, buffer removal times, error resilience, `ref_order_hint`,
  short reference signalling (`set_frame_refs`, §7.8), frame size with
  references, superres, render size, `tile_info`, quantiser (incl. matrices),
  segmentation (with `load_previous`), delta q/lf, loop filter deltas,
  CDEF sets, loop restoration, tx mode, reference select, skip mode frames,
  warped motion, reduced tx set, global motion (subexponential coding with
  the primary reference's parameters), film grain parameters.
- `decoder/mod.rs`: temporal units (`OBU_FRAME`, or `OBU_FRAME_HEADER` +
  `OBU_TILE_GROUP`, redundant headers), `show_existing_frame` (a shown key
  frame refreshes every slot), hidden frames, reference slots keeping the
  picture, CDFs and the header state later headers inherit (§7.20).
  CDFs load from `ref_frame_idx[primary_ref_frame]` or the defaults.
- `decoder/subset.rs`: the gate between full headers and the block layer.
  Each tool the block layer lacks is rejected with its own name; the
  conformance runner's failure lines are therefore the live gap list.
- `decoder/block_size.rs`: the 22 block sizes and `Partition_Subsize`.
- `decoder/block_info.rs`: decoder-owned block state, kept dav1d-style only
  along the above row and left column (`BlockContexts`, reused across
  frames): a 4-byte cell (`BlockSize`, both `RefFrame`s as nibbles, `YMode`
  and skip) written with fixed-size splats, and the §8.3.2 contexts read
  from it: partition (width and height separately), skip, intra/inter,
  key-frame y mode, `tx_depth` and all six `single_ref_p*` bits (the
  neighbours' references are counted once per block as nibbles, so a
  group count is a mask and a multiply). `tile.rs` reads every context
  from it. The encoder-layout `ModeInfoGrid` is still filled, reused
  across frames, for the shared loop filter, CDEF and MV stack; it goes
  when those move onto decoder-owned state (below).
- `decoder/tile.rs`: `decode_partition()` (§5.11.4) for 64x64 and 128x128
  superblocks, all ten partition types and the frame-edge folding
  (`split_or_horz`/`split_or_vert`); leaves other than squares of 8x8 and up
  in 64x64 superblocks are rejected until the decoder-owned mode info
  lands. The intra edge filter is now gated per block (directional modes
  only), so non-directional blocks of such streams decode.

## Gap survey (2026-11-09)

What the vectors use: header census over all 176 first frames (each count
is vectors) plus `aom-inspect` block census over the first 10 frames of 10
representative vectors (quantizer 00/20/40/63, size 66x66, allintra,
sizeup, cdfupdate, mv, mfmv).

| Tool (spec) | Use in vectors | Block layer today | Effort |
|---|---|---|---|
| 128x128 superblocks, all 10 partition types, rectangular and 4:1 blocks, 4xN (§5.11.4, §9.3) | 172 vectors; every block size occurs | 64x64 SB, square splits only | L: generalises mode info, contexts, block walk |
| Intra edge filter and upsampling (§7.11.2.11–12) | 176 | none | M |
| Chroma intra modes beyond DC/CfL, CfL for all sizes, rectangular intra (§7.11.2) | all key frames | DC, CfL ≤ 32 square | M (kernels exist for luma) |
| All 16 transform types, all 19 sizes (rect, 64 zero-out), tx-type sets incl. reduced, intra tx depth, var-tx on rect blocks (§7.13, §5.11.47–48) | 16 types, every size | DCT_DCT square only | L: scalar kernels in nc-dsp + syntax |
| Loop filter ref/mode deltas, rectangular tx edges, delta-lf (§7.14) | 174 | levels only | M |
| CDEF with up to 8 strength sets, 128-SB index (§7.15) | 140 | 1 set or our 2-set layout | S |
| Loop restoration: Wiener, self-guided, switchable, unit coefficients (§5.11.57–58, §7.17) | 142 | none | L |
| Inter: 7 references, single/compound ref syntax and contexts (§5.11.25) | all inter frames | LAST only | M |
| Full MV stack (§7.10.2): spatial + temporal (motion field estimation §7.9), compound stacks, global candidates; high-precision and integer MVs | all inter frames; `06-mfmv` | single-ref spatial subset | L |
| Interpolation: regular/smooth/sharp/bilinear, dual filter, 4-tap ≤4 wide, switchable (§7.11.3.4) | 23% of blocks non-regular | regular 8-tap | M |
| Compound: average, distance (jnt), wedge, difference-weighted; inter-intra (smooth, wedge) (§7.11.3.11–15) | 9% of blocks | none | L |
| OBMC, local warped motion (warp estimation, shear), global motion warp (§7.11.3.5–10) | 6% / 5% of blocks | none | L |
| Skip mode (§5.11.10) | compound frames | none | S |
| Scaled references / frame size changes (§7.11.3.3) | `03-sizeup/sizedown` | same size only | M |
| Multiple tiles, tile groups, `context_update_tile_id` | 3 | one tile | M |
| Segmentation map/features, block delta q and delta lf | 1 (delta q) | none | M |
| Frame-end CDF update disabled while adapting | 5 | gated | S |
| Palette with colour cache, intra block copy | 2 | none | L |
| Lossless (WHT) | 1 | none | S |
| Film grain synthesis (§7.18.3) | 1 | none | M |
| Monochrome | 1 | none | S |
| Spatial layers (L2T1, L2T2): output the top layer | 2 | parsed, untested | S |

Because the libaom vectors switch nearly every tool on (even
`av1-1-b8-02-allintra` needs 128x128 superblocks, rectangular partitions,
all transform types, the edge filter, loop restoration and loop filter
deltas), the first whole vector passes only when the intra toolset, the
loop filters and the common inter tools are all in. Progress is therefore
also reported as matching leading frames per vector.

**Order:** (1) block-layer generalisation: 128x128 superblocks, all
partitions and rectangular blocks, own decoder mode-info; (2) all transform
types/sizes and their syntax; (3) intra completion (edge filter, upsampling,
chroma modes, CfL sizes); (4) loop filter deltas, general CDEF, loop
restoration: first key frames bit-exact; (5) inter: references, MV stack
with temporal MVs, filters, compound and masks, OBMC, warp/global, skip
mode: first full vectors; (6) segmentation and deltas; (7) tiles; (8)
scaled references; (9) palette/intrabc, lossless, film grain, monochrome,
spatial-layer output.

## Speed on our streams

Streams (`~/nanocodec-data/work/av1-dec/streams`, Default, CBR, 150
frames): crowd 720p 1200k, static 720p 300k, pan 360p 300k. Native:
callgrind instructions of `nanocodec decode --frame-md5`
(`decspeed.sh`-style A/B, outputs compared). WASM: `nanocodec` built for
wasm32-wasip1 + SIMD128 under Node's WASI, interleaved best-of-N wall time.

| Change | crowd720 | static720 | pan360 | WASM |
|---|---|---|---|---|
| partition walk | 12.652G → 12.614G (−0.3%) | 8.802G → 8.787G (−0.2%) | 3.790G → 3.777G (−0.3%) | −6.4% / −1.4% / −5.1% (load 16) |
| full headers | 12.640G → 12.618G (−0.2%) | 8.796G → 8.794G (−0.0%) | 3.779G → 3.779G (−0.0%) | +0.5% / −0.9% / +1.3% (load 16, noise) |
| reference pictures recycled (`--output /dev/null` from here) | 6.158G → 6.073G (−1.4%) | 3.337G → 3.150G (−5.6%) | 2.158G → 2.070G (−4.1%) | |
| block contexts (base: recycling + CLI output recycling) | 5.867G → 5.864G (−0.05%) | 2.993G → 2.984G (−0.3%) | 2.021G → 2.017G (−0.2%) | not resolved (load 18–20: spreads ±10%) |

Identical output on all three in every row. WASM best of 6 interleaved runs, ms: crowd
1453 → 1461, static 1007 → 999, pan 410 → 415. One Node process per
stream: many WASI instances in one process crashed Node 22 (segfault);
later rows run one Node process per decode, interleaved
(`~/nanocodec-data/work/av1-dec/wasi-decode.mjs`; native A/B script
`~/nanocodec-data/work/av1-dec/ab.sh BASE CAND`).

From the recycling row on, rows time `--output /dev/null` (`--frame-md5`
spends ~40% in MD5 and dilutes deltas; MD5s are compared in a separate
run). The decoder used to keep its hold on the LAST reference through the
slot refresh, so replaced pictures were freed, not recycled, and every
frame allocated and zeroed a reconstruction. The CLI's AV1 path now
returns written pictures to the decoder as nc-web does; before that the
output allocation's cost moved with unrelated heap layout (±20M on
static 720p).

## Next: the block layer (design for the next session)

The block layer (`decoder/tile.rs`) shares `ModeInfo`, `ModeInfoGrid`,
`find_mv_stack` and `CdfContext` with the encoder, whose 10-byte square
mode-info cell cannot describe rectangular blocks, two references or
per-block filters. Generalising it in place would slow the encoder, so the
decoder gets its own block layer, replacing `tile.rs` once it decodes our
streams bit-exactly at least as fast:

- `decoder/block/size.rs`: `BlockSize` (22 sizes) with the §9.3 tables
  (`Num_4x4_Blocks_Wide/High`, `Partition_Subsize`, `Max_Tx_Size_Rect`,
  `Split_Tx_Size`); `decoder/block/info.rs`: decoder-owned per-4x4 cell
  (size, skip, skip mode, segment, refs[2], mvs[2], y/uv mode, filters[2],
  motion mode, palette sizes, tx size), written once per block.
- `decoder/block/partition.rs`: §5.11.4 walk from 64 or 128 superblocks,
  all ten partition types, `has_rows`/`has_cols` CDF folding.
- `decoder/block/contexts.rs`: the §8.3.2 context derivations.
- `decoder/cdf.rs`: decoder-owned CDF set with every default table
  (extend `tools/codegen/gen_av1_tables.py`, which already extracts libaom's
  tables), per-tile init, frame-end save from `context_update_tile_id`.
- `decoder/residual.rs`: §5.11.34–39 transform walk for rectangular and
  64-point sizes, chroma tx sizes, tx-type sets; coefficient contexts per tx
  class (2-D/horizontal/vertical).
- nc-dsp scalar reference kernels (checkasm-tested): the §7.13.2 1-D
  inverse transforms (DCT4–64, ADST4/8/16, identity4–32, flips) with the
  §7.13.3 2-D wrapper; intra edge filter/upsample; the four interpolation
  filter families, scaled MC, masks, OBMC blend, warp filter; Wiener and
  self-guided restoration; superres; film grain. Our streams keep using
  today's DCT/regular-8tap SIMD kernels through the same dispatch (they are
  the special cases), so the common path stays as fast.

Parallelisable once `BlockSize`, the cell and the CDF set exist: transform
kernels, inter kernels, loop restoration, film grain and palette/intrabc are
independent of each other.

## Parallel pieces and their interfaces (2026-11-09)

Each piece below is a pure function of already-defined data, so it can be
built and checkasm-tested before the block layer calls it. Each owner works
in nc-dsp (scalar reference first, SIMD only where our streams are hot)
plus, where stated, one decoder module; none touches `decoder/tile.rs`.
Bit-exactness reference: libaom v3.15.3 C (BSD, local at
`~/nanocodec-data/anchors/x86_64/src/libaom-v3.15.3`), via a throwaway C
harness that produces golden vectors checked into the tests.

1. **Inverse transforms (§7.13.2–3)** — nc-dsp `av1_inverse`: the 1-D DCT4–64,
   ADST4/8/16, identity4–32 and flips; a 2-D entry
   `av1_inverse_add(tx: Av1TxSize { width_log2, height_log2 }, kind: Av1TxType /* 16 */,
   coeffs: &[i32] /* coded area ≤ 32x32 in libaom column-major order, c * min(h,32) + r */,
   eob: usize /* scan count */, dst: &mut PlaneViewMut)`
   with the §7.13.3 row/column rounding, clamping and 64-point zero-out.
   DCT_DCT on squares must dispatch to today's SIMD kernels (our streams).
   `Av1TxType`'s 16 values are in spec order (`DCT_DCT` = 0 …
   `H_FLIPADST` = 15). The lossless WHT is a separate, later entry.
2. **Inter kernels (§7.11.3)** — nc-dsp `av1_mc`: sub-pel prediction with
   the four filter families and dual filters (`Av1Filter { Regular, Smooth,
   Sharp, Bilinear }` per direction, 4-tap for sides ≤ 4) to the §7.11.3.4
   intermediate precision; the scaled-reference path (§7.11.3.3); compound
   blends: average, distance weights (§7.11.3.15), wedge masks (table
   generation §7.11.3.11) and difference-weighted masks (§7.11.3.12),
   inter-intra blending (§7.11.3.13); OBMC blending (§7.11.3.10); the warp
   filter plus the pure `warp_estimation` and `setup_shear` (§7.11.3.5–8).
   Today's regular 8-tap SIMD stays the special case.
   **Done (2026-11-09, 7614241e + warp slice):** `nc_dsp::av1_mc::{filter,
   convolve, scale, blend, mask, warp}`. Entry points:
   `Dsp::av1_predict` / `av1_predict_compound` (window 3 up/left of the
   integer position, `Av1McAxis::span`), `av1_scale_position`,
   `av1_blend_{average,distance,mask,interintra}`, `av1_distance_weights`,
   `av1_obmc_blend`, `Av1WedgeMasks`, `av1_difference_weight_mask`,
   `av1_interintra_smooth_mask`, `av1_setup_shear` (warpValid),
   `av1_warp_estimation` (LocalValid), `av1_warp[_compound]`. All scalar
   except the unscaled single-family 4..64 case, which reaches today's
   SIMD kernels; all bit-exact against libaom's C code
   (`nc-checkasm/tests/av1_mc_golden.rs`; the C harness is not kept).
   Not done: libaom also clamps scaled start positions to the extended
   border (`dec_calc_subpel_params`), a caller-side step; no SIMD for
   compound/dual/scaled paths, which our own streams never use.
3. **Loop restoration and superres (§7.16, §7.17)** — nc-dsp kernels plus
   `decoder/restoration.rs`: `apply(dsp, frame: &mut Picture, boundaries:
   &StripeBoundaries /* deblocked rows saved before CDEF, §7.17 */,
   units: &RestorationUnits /* per plane: LrType + Wiener taps or SgrProj
   set and xqd */, size)`, in place, and `superres_upscale` (§7.16).
   Since 2026-11-12 (av1-lr-speed) the restoration is dav1d's design: per
   64-row stripe one padded window copy holding what `get_source_sample`
   returns, then Wiener (7-row ring of 16-bit horizontal rows) and
   self-guided (box-sum / A,B / filtered-row rings) row kernels behind
   `Dsp` (scalar, AVX2, NEON, SIMD128; checkasm `check_av1_restoration`).
   The per-unit syntax (§5.11.57–58) is read later by the block layer into
   `RestorationUnits`.
4. **Film grain (§7.18.3)** — `decoder/film_grain.rs`:
   `apply(params: &FilmGrainParams, input: &Picture, output: &mut Picture)`
   with `FilmGrainParams` exactly as `frame_header` parses it today. Output
   only, so it never touches references. One vector (`23-film_grain-50`).
   **Done (2026-11-09):** pieces 3 and 4 landed. Kernels in
   `nc_dsp::av1_restoration` (Wiener, self-guided, stripes with deblocked
   boundary rows, `Av1Superres`) and `nc_dsp::av1_film_grain`; Picture-level
   wrappers `decoder/restoration.rs` (`StripeBoundaries::save` after
   deblocking, `superres_upscale` after CDEF, `RestorationUnits` filled by
   the block layer, `apply`) and `decoder/film_grain.rs` (`apply`), both
   under `cfg_attr(not(test), expect(dead_code))` in `decoder/mod.rs` until
   wired (remove the attribute then). Golden tests against libaom:
   `nc-checkasm/tests/av1_restoration_golden.rs` (60 frames, a third with
   superres over 1–3 tile columns) and `av1_film_grain_golden.rs` (80
   frames). Superres reads the coded planes up to `MiCols * 4` luma
   columns, so reconstruction must keep those samples (in the border).
5. **Palette and intra block copy** — not yet: they need the decoder-owned
   mode info (colour cache from neighbours) and CDF set. Next to staff once
   those land.

The critical path stays with this agent: decoder-owned mode-info cell and
CDF set, then rectangular blocks through the block layer (contexts,
transform walk, intra, loop filter, CDEF), then the inter syntax and MV
stack that call piece 2.

## Inverse transforms: landed (2026-11-09)

`Dsp::av1_inverse_add(tx: Av1TxSize, kind: Av1TxType, coeffs, eob, dst)`
(nc-dsp `av1_inverse/`) covers all 19 sizes × every type that fits them
(193 pairs; `Av1TxType::fits`). Layout is libaom's **column-major** coded
area: coefficient (row `r`, col `c`) at `c * tx.coded_height() + r`, each
side capped at 32 (not row-major as item 1 above first said). `eob == 0`
adds nothing. Square `DCT_DCT` goes to the existing tuned kernels (32/64 via
`av1_dct_nonzero_side(eob)`), so our streams' path is unchanged; everything
else runs one lane-generic 2-D driver on AVX2 (8 lanes; 4 where a side is
4), NEON and SIMD128 (4 lanes), the scalar reference being the same driver
on one `i32` lane. Bit-exact with libaom's `av1_inv_txfm2d_add_*_c`:
`crates/nc-checkasm/tests/av1_inverse_golden.rs` (seeded generator +
FNV hashes over 12 trials per pair: full-range, small, sparse, DC-only,
low-triangle eob 36, ±32768 extremes), on every ISA; nc-checkasm compares
every ISA with scalar. Lossless: `Dsp::av1_inverse_wht_add(&[i32; 16], dst)`
(same layout; scalar, golden-tested against `av1_highbd_iwht4x4_16_add_c`).
Our streams (callgrind, `decode --frame-md5`, identical MD5s): crowd720
12.613347G → 12.613296G, static720 8.786402G → 8.786379G, pan360
3.777242G → 3.777248G (all ±0.0004%).

## Intra prediction of every block shape: landed (2026-11-09)

`nc_dsp::intra_prediction::av1_block` (scalar, all 19 transform shapes):
`BlockEdges::read(plane, x, y, w, h, EdgeAvail { have_above, have_left,
have_above_right, have_below_left })` forms `AboveRow` / `LeftCol` per
§7.11.2 (the spec's booleans; reads clamped to the plane, which must be
the `MiCols` x `MiRows` area of that plane), then `edges.predict(kind,
dst)` with `IntraKind::{Dc, Smooth, SmoothVertical, SmoothHorizontal,
Paeth, Directional { angle: pAngle, edge_filter:
Option<EdgeFilterCtx { smooth_above, smooth_left }> }}` (`V_PRED` /
`H_PRED` are `Directional` at 90 / 180 plus delta). The directional path
does the corner filter, edge filters (strength §7.11.2.9), upsampling
(§7.11.2.10–11) and zones 1–3 with upsampled edges. Square blocks with a
non-directional mode, or directional with `edge_filter: None` (our
streams), run the existing square `IntraEdges` kernels on the same storage
(no copy). Chroma from luma: `cfl::CflAc::from_luma(luma_view,
luma_w, luma_h, w, h)` (4:2:0, any chroma size to 32x32, padding where the
decoded luma is smaller) and `ac.predict(alpha_q3, dst)` on top of the DC
prediction. Golden-tested against libaom's `reconintra.c` builders (19
sizes x 400 cases: modes, deltas, availability, picture edges, edge filter
on/off, filter type) and `cfl.c` (14 sizes x 200 cases):
`crates/nc-checkasm/tests/av1_block_intra_golden.rs`. Filter intra stays
square (`IntraEdges::predict_filter`); palette is not done.

Filter intra of every shape up to 32x32 (2026-11-09):
`Dsp::av1_intra_predict_filter_block(&BlockEdges, FilterIntraMode, dst)`
(the ISA's patch kernel; scalar reference `BlockEdges::predict_filter`).
The patch kernels and grid now take `(width, height)`; square callers are
unchanged. Golden-tested against libaom's filter-intra builder (14 shapes
x 200 cases, every ISA); nc-checkasm compares the rectangles too.

## Next steps (critical path, 2026-11-09)

1. Rectangular and 4x4 blocks through the block layer: decoder-owned
   transform-size state, coefficient contexts per tx class, chroma for
   4xN; then the call sites for `av1_inverse_add` (landed 0addbd9d).
2. Move the loop filter, CDEF and MV stack onto decoder-owned state and
   drop the encoder `ModeInfoGrid` fill (~24M instructions on pan 360p,
   the budget for the new tools): the loop filter as per-edge masks and
   levels written per transform (dav1d), CDEF from a per-8x8 skip mask,
   the MV stack (§7.10.2, 7 references, compound, temporal) from a
   decoder refmvs grid written only in inter frames.
3. Intra completion (`av1_block` above, d0e387db: `BlockEdges::read`
   with the §7.11.2 availability from the block layer), loop
   filter deltas, CDEF sets, loop restoration (`decoder/restoration.rs`,
   landed by the inter agent; call it after deblocking/CDEF as its module
   doc says), then the inter toolset.

## Session 2026-11-09 (afternoon): coefficients, loop filters, intra blocks

Landed: f031a272 (coefficient syntax of every transform size and type),
92c51f0d (decoder-owned deblocking and CDEF state), 41db64cf (intra blocks
of every size, 128x128 superblocks).

| Change | crowd720 | static720 | pan360 |
|---|---|---|---|
| coefficients (base 1b3dcf0f) | 5.865G → 5.775G (−1.5%) | 2.984G → 2.945G (−1.3%) | 2.017G → 1.989G (−1.4%) |
| loop filters (base 1b3dcf0f) | 5.865G → 5.693G (−2.9%) | 2.984G → 2.819G (−5.5%) | 2.017G → 1.949G (−3.4%) |
| intra blocks (base 92c51f0d) | 5.693G → 5.744G (+0.9%) | 2.819G → 2.851G (+1.1%) | 1.949G → 1.965G (+0.9%) |

Net against the session start: −2.1% / −4.5% / −2.6%, MD5s identical
throughout. WASM not re-measured this session.

What is where now:
- `decoder/transform.rs`: `TxSize` (19 sizes, `largest`, `chroma`,
  `split`), `TxSet`, `TxClass`, `intra_mode_tx_type`.
- `decoder/coefficients.rs`: every size and class; dequantises while
  reading into a buffer kept zero between blocks; `CoefficientCdfs`.
- `decoder/cdf.rs`: the decoder's CDF set (`Cdfs`), saved per slot.
- `decoder/deblock.rs`: one record per block (plus luma leaves of inter
  transform trees); neighbour records only in each area's right column
  (column-major) and bottom row; pending runs merged along each edge line
  before the kernel is called (this merge is what made deblocking cheaper
  than the encoder-shared filter). Reference/mode deltas supported.
- `decoder/cdef.rs`: `cdef_idx` per 64x64, any `cdef_bits`.
- `decoder/availability.rs`: decoded-unit bitmap per superblock and
  chunk order inside a block, for `haveAboveRt` / `haveBelowLft`.
- `decoder/tile.rs` + `tile/intra.rs` + `tile/residual.rs`: intra blocks
  of every size (all modes, angle deltas, CfL, edge filter contexts,
  tx_depth); inter blocks still square 8x8+, LAST only, 64x64 SBs.
- `ModeInfoGrid` is filled only in inter frames and only in the bottom
  and right five rows/columns (`find_mv_stack`'s reach).

Conformance: 0/176. First blockers (vectors): loop restoration 136,
filter intra on rectangular transforms 24, OBMC/warped motion 7, multiple
tiles 3, frame-end CDF update 2, palette, monochrome, lossless, delta q.

Next, in order:
1. Loop restoration wiring (136): `read_lr` per superblock into
   `RestorationUnits`, `StripeBoundaries::save` after deblocking, apply
   after CDEF (superres between). Then the first key frames can match.
2. Rectangular filter intra: nc-dsp's filter intra (`IntraEdges`,
   `predict_filter_with`, the SIMD patch kernels) is square only; it needs
   a w x h grid (patches are 4x2, so every AV1 shape works). Ask the
   nc-dsp/intra owner or do it there.
3. Decoder MV stack (§7.10.2, 7 refs, compound, temporal) on a decoder
   refmvs store; then inter blocks of every size and the inter toolset.
   The encoder `ModeInfoGrid` goes with it.
4. Speed: `TxSplit::leaves` allocates a Vec per inter block; the CDF set
   carries the encoder's cost caches (`Cdf<N>` is twice its size), so
   per-frame CDF copies and `adapt` cost more than needed.

## Session 2026-11-09 (evening): loop restoration wired

Landed: loop restoration and superres in the frame pipeline.
- `decoder/tile/lr_units.rs`: `read_lr` / `read_lr_unit` (§5.11.57–58)
  per superblock before its partition, with the subexponential
  reference coding; `RefLrWiener` / `RefSgrXqd` reset per frame (= per
  tile while frames are one tile: move the reset to the tile start with
  multiple tiles). Restoration CDFs (`use_wiener`, `use_sgrproj`,
  `restoration_type`) are in `Cdfs`.
- `decoder/mod.rs` `decode_frame`: deblock, `StripeBoundaries::save`
  (only when a plane is restored), CDEF, `upscale` (superres, a new
  picture from the recycler), `restoration::apply`, then edge
  replication at the upscaled size. Superres frames whose references
  would need scaled prediction are rejected as "AV1 scaled references"
  (the reference's upscaled size must equal this frame's coded size).
- nc-dsp: `Av1SgrProj::passes(set)` tells the syntax which projection
  weights are coded.

Speed (callgrind, base 9cc9895c): crowd720 5.724G → 5.741G (+0.3%),
static720 −0.1%, pan360 −0.1%; MD5s identical. Our streams use no
restoration; the delta is layout noise.

Conformance: 0/176; first frames now match in 9 vectors (the two new
ones, size-32x32 and 34x66, use restoration). 158 vectors now stop at
rectangular filter intra (being built in nc-dsp by the SIMD agent, who
sends the entry point), 9 at OBMC/warp, 3 at multiple tiles.

Then rectangular filter intra: `Dsp::av1_intra_predict_filter_block`
(47df10c1, every shape up to 32x32) for every filter intra transform.
Conformance 1/176 (02-allintra, 39 frames); the first frame matches in
163 vectors, and every vector that gets past the frame gate has a
matching key frame. Callgrind: crowd720 +0.35% (all of it valgrind's
realloc memcpy from a different heap pattern, no decoder function
changed), static720 0.00%, pan360 −0.05%; MD5s identical.

Next, in order:
1. (done: rectangular filter intra)
2. Decoder MV stack (§7.10.2) on a decoder refmvs store, then inter
   blocks of every size and the inter toolset (nc_dsp::av1_mc).
3. Speed debts: `TxSplit::leaves` allocates a Vec per inter block;
   `Cdf<N>` carries the encoder cost caches (twice its size: per-frame
   CDF copies and `adapt`); `EdgeMap::block` is the largest new
   per-block cost of 41db64cf (96M Ir on crowd720, 66M static720, 34M
   pan360); splitting the old `FrameDecoder::block` into `leaf` +
   `transform_block` lost some inlining (coordinator's callgrind diff
   92c51f0d→41db64cf).
4. `restoration::apply` copies each restored plane per frame (a Vec);
   reuse a buffer when restoration matters for speed.

## Session 2026-11-09 (night): inter blocks of every size, 160/176

Landed (one land.sh run): the decoder MV stack, inter blocks of every
size with the single-reference toolset, temporal MVs, and a binary
symbol fast path.

What is where now:
- `decoder/motion.rs`: `MotionGrid` of `MotionCell` (refs, vectors,
  packed size/mode/filters, 12 bytes), written only within 5 units of a
  block's bottom/right edge (all the MV stack, filter contexts, OBMC and
  warp samples read). `InterMode` has the four single modes; add the
  compound ones with compound prediction (the stack already handles
  compound refs: `add_compound`, `extra_compound`).
- `decoder/mv_stack.rs`: §7.10.2 after libaom `setup_ref_mv_list`, incl.
  global-motion candidates, temporal candidates, extra search, clamping.
  The top-right test uses the decoded-unit bitmap
  (`DecodedUnits::luma_decoded`), the spec's "has been written".
- `decoder/motion_field.rs`: `SavedMotion` (§7.19, per 8x8, kept in
  `SavedFrame.motion` when `enable_ref_frame_mvs`) and `MotionField`
  (§7.9 projection, in `Decoder.field`).
- `decoder/tile/inter.rs`: single-reference mode info: refs, modes/drl,
  MV precision (`MvPrecision`, `decoder_mv.rs` now reads hp bits),
  inter-intra, motion mode (OBMC / local warp with `av1_findSamples`
  samples), interp filters (dual; none for warped blocks — that one cost
  120 vectors: libaom `av1_is_interp_needed`).
- `decoder/tile/inter_pred.rs`: translation (fast path for simple
  blocks), warp (local, global), 4xN chroma per covered block, OBMC,
  inter-intra. `decoder/tile/inter_residual.rs`: var-tx trees of every
  size (leaves in `FrameMaps.tx_leaves`, no allocation), residual per
  64x64 chunk, chroma tx type from the luma leaf.
- Inter CDF defaults are generated (`tools/codegen/gen_av1_tables.py`
  now also emits interp/inter-intra/wedge/motion-mode/compound/segment/
  delta/restoration CDFs).

Conformance 160/176. Remaining:
- unsupported: multiple tiles 3, compound 2 (and skip mode), frame-end
  CDF update off 2, palette/intrabc 1, monochrome 1, lossless 1, block
  quantizer deltas 1 (film_grain-50).
- mismatches: 01-size-66x18 and 196x198/196x200 (first frame: one pixel
  at the bottom row, (33,17) in 66x18 — a key-frame edge case), and
  196x224/196x226 (inter frame, last two columns x=194..195 of 4x8
  blocks next to the frame edge; prediction there is an integer copy,
  CDEF luma strength 0, so suspect deblocking or the 4xN pair at the
  edge).

Debugging recipe that found the warped-block filter bug in minutes:
`aom-inspect <ivf> -a` (accounting) lists, per block, which syntax
functions libaom called and how many symbols; compare with what our
decoder reads. `aom-inspect -bs -m -mm -r -mv -ts -s` gives per-4x4 block
sizes, modes, motion modes, refs, vectors ([col, row]?) and tx sizes.
Diff frames by decoding with `aomdec --rawvideo` and ours into the
scratchpad (tiny vectors; delete after).

Speed (callgrind vs 47df10c1+filter intra): crowd720 +4.0%, static720
+5.1%, pan360 +3.9%; MD5s identical. The generality costs ~200
instructions per inter block spread thin: prediction wrappers (+40M on
static), general MV stack (+20M), syntax/residual/motion store (+35M).
Tried and rejected (slower under callgrind): window-based and bulk
renormalisation of the symbol reader (single-bit renormalisation is
cheaper since most symbols shift 0-1 bits). Kept: direct two-symbol
`boolean` (-9M), inlined SIMD prediction case and branch-free nc-dsp
block edge classes. WASM (wasm32-wasip1 + SIMD128, Node WASI, best of
6-8 interleaved, load 13-20 so noisy; base f2f7ed68): crowd 833 → 906 /
924 → 968 ms (+5-9%), static 394 → 445 / 406 → 452 ms (+11-13%), pan 287
→ 297 / 294 → 301 ms (+2-4%): the per-block overhead weighs more in WASM
than in native instruction counts, static (many small skip blocks) most.
Jetson not measured yet.

Next, in order:
1. Recover our-stream speed (< 1%): the speed debts (EdgeMap::block,
   65M static / 96M crowd; decoder-own Cdf without the encoder's cost
   cache; the general `symbol::<N>` at ~100 instructions per call), and
   per-block overhead in prediction and the MV stack. Judge on Jetson
   time too.
2. Compound prediction (2 vectors) + skip mode: refs syntax and
   contexts, compound modes, masks (wedge, diff-weighted), distance
   weights — nc_dsp::av1_mc has the blends.
3. The 5 edge mismatches above; then multiple tiles, frame-end CDF
   update off, delta q/lf, segmentation, lossless, monochrome, palette
   and intrabc.

## Session 2026-11-09 (evening): our-stream speed recovered, slice 1

Exact (frame MD5s identical on crowd720/static720/pan360), conformance
160/176. Changes:
- Skipped inter blocks reset their coefficient contexts once
  (`reset_block_contexts`, §5.11.5 `reset_block_context`) instead of
  walking every transform block with `skip` set: -96M static, -100M crowd.
- Decoder-own adaptive CDF (`decoder_range::Cdf`, no symbol-cost cache;
  `DecoderDefaults`; decoder MV CDFs in `decoder_mv.rs` with the hp bits,
  which the encoder's `MvCdfs` no longer carry). The §8.2.6 update is one
  shared function (`cdf::adapt`). -16M static, -11M crowd, -18M pan.
- `MotionCell` padded to 16 bytes and `SavedMv` to 8 (vector stores per
  unit), motion grid fill split into inner rows (right 5 columns) and
  bottom rows: -20M static, -16M crowd.
- MV stack: whether each reference's global model warps is checked once
  per block, not per candidate: -5M static, -7M crowd.

Callgrind vs f2f7ed68 (d25ca45b in brackets): crowd 5.721G → 5.821G
+1.7% (+4.0%), static 2.849G → 2.857G +0.3% (+5.1%), pan 1.965G →
1.970G +0.3% (+3.9%). Jetson (core 3, jetson-timed, best of 7,
interleaved): crowd 1253.3 → 1253.0 ms (-0.0%; d25ca45b +3.0%), static
590.2 → 593.4 ms (+0.5%; +3.6%), pan 391.1 → 391.1 ms (0.0%; +2.7%).

Tried and rejected: hoisting the candidate row slice in `Scan::row`
(+5M static, +8M crowd). Remaining crowd excess is diffuse per inter
block (~380 instructions): prediction set-up (~40 per plane over the old
shared `inter::predict`: region checks, `Av1McAxis`, `simd_case`), the
var-tx tree reader (+18M over `TxSplit::leaves`), MV row/column scans.
Jetson timing helper: `~/nanocodec-data/work/av1-dec/jtime.py` on the
Jetson (bins in its `work/av1-dec/bins`).

Slice 2 (exact, 160/176): `AlignedBuf::as_slice`/`as_mut_slice` inlined
(every plane region went through an out-of-line call: -23M static, -35M
crowd), `EdgeBlock` carries its `BlockSize` (no re-validation for the
chroma sizes), the 4xN chroma check is an inline test with the neighbour
scan out of line, and the var-tx reader takes the visible units once.
Callgrind vs f2f7ed68: crowd 5.774G (+0.9%), static 2.827G (-0.8%), pan
1.954G (-0.6%). Jetson best of 7: crowd -0.7%, static +0.2% (median
+0.0%), pan -0.6%. WASM after slice 1 (load 17, best of 6): crowd +4.8%,
static +2.6%, pan +0.3% vs f2f7ed68: per-block overhead still weighs more
there (`~/nanocodec-data/work/av1-dec/wasm-ab.sh`).

## Session 2026-11-09 (late): compound + skip mode, edge fix, 167/176

WASM at 68aadd77 (load ~15, best of 15, one node process per decode,
interleaved) vs f2f7ed68: crowd -6%, static -3%, pan -4% (best), medians
-5/-2/-5%; part of it is the SIMD128 CDEF work (6d78dad4) in between. At
or below baseline, so no further per-block cuts were needed for slice 1.

Landed:
- Compound prediction and skip mode (from the stopped agent's
  uncommitted work, kept as it was sound): compound references and
  contexts (`block_info.rs`: `comp_mode`, `comp_ref_type`, uni/bi
  reference bits, `comp_group_idx`, `compound_idx`; `InterFlags` packed
  into `BlockInfo::mode`), compound modes and drl, `compound_type`
  (average, distance, wedge, difference-weighted via nc_dsp::av1_mc
  blends, `av1_warp_compound`), skip mode. Compound/skip-mode syntax is
  `#[cold]` out of line. 160 -> 162/176.
- The 5 edge mismatches were one bug: deblocking filtered the left/top
  edge of an area that starts at or beyond the frame's last sample
  (decoded because MiCols/MiRows are 8-aligned), changing up to 3 visible
  samples (§7.14.2 `onScreen`). Not a key-frame or 4xN issue: the
  handoff's earlier guesses were wrong; diffing aomdec vs our frames
  showed the last 3 columns/rows. -> 167/176.
- `PlanePass::run` `#[inline]` (was out of line already at head).

Speed (MD5s identical): callgrind vs 68aadd77 crowd -0.1%, static
+0.3%, pan +0.3%; vs f2f7ed68 crowd +0.7%, static -0.3%, pan -0.3%.
Jetson (core 3, best of 9, vs f2f7ed68): crowd +0.6%, static +0.6%,
pan +0.1% (68aadd77 itself -0.4/-0.0/-0.4%). The compound cost is diffuse
(~30 instructions per inter block: larger `InterModes` built and moved,
the skip-mode/reference_select checks, `is_global` match); `#[inline]`
on `mv_stack` changed nothing (already inlined).

Note for the encoder agents: MiCols/MiRows are 8-aligned (spec
`2 * ((FrameWidth + 7) >> 3)`), so CDEF/intra edges beyond the frame size
are correct as is; only deblocking stops at the true frame size.

Next, in order:
1. Recover the ~0.5% (Jetson) compound overhead on our streams: shrink
   `InterModes` (single-reference fields only on the hot path), or offset
   in deblock bookkeeping (`FrameDecoder::deblock` 164M exclusive on
   static, the run coalescing around the nc-dsp kernel).
2. Multiple tiles (3 svc vectors), frame-end CDF update off (sizeup/down),
   monochrome, lossless (quantizer-00), block delta q (film_grain-50),
   palette/intrabc.

Slice 4a (170/176): frame-end CDF update off (the slots keep the CDFs
the frame started from: sizeup, sizedown pass), lossless (`TX_4X4` only,
`DCT_DCT` types reconstructed by nc-dsp's WHT, lossless CfL rule;
quantizer-00 passes), monochrome (`HasChroma` 0, grey chroma output; the
monochrome vector itself also needs palette). Verified beyond the vectors
with aomenc streams (352x288, 12 frames, inter): `--monochrome` and
`--lossless=1` decode identical to aomdec; recipe in the scratchpad
style: synthetic y4m, `aomenc --cpu-used=6 --end-usage=q --cq-level=40
--enable-palette=0 --enable-intrabc=0 --deltaq-mode=0 [--tile-columns=1
| --deltaq-mode=1 --enable-tpl-model=1]`, compare with `aomdec
--rawvideo` (luma-only output for monochrome). Our streams: callgrind
+0.1% (the lossless transform-size choice per block, `HasChroma`'s mono
test), MD5s identical.

Slice 4b (171/176): block quantizer deltas (`read_delta_qindex`,
§5.11.12, `#[cold]`; `CurrentQIndex` re-derives the dequantiser steps;
an aomenc `--deltaq-mode=1` stream matches aomdec) and film grain on
the shown output (`Decoder::grain`, `film_grain::apply` from the saved
header's parameters, references stay grain-free; `decode` copies the
grain picture, `decode_shown`/`shown` show it): film_grain-50 passes.
Loop filter deltas (`delta_lf_present`) are still rejected ("AV1 block
loop filter deltas"; no vector uses them). Our streams: callgrind
+0.1% (the per-block `ReadDeltas` test), MD5s identical.

Remaining 5: multiple tiles (svc-L1T2, L2T1-2, L2T2-2; the L2 ones are
two spatial layers, so they may also need scaled references), palette
(monochrome) and intra-only frames + palette + intrabc
(intra_only-intrabc-extreme-dv). Tiles need: per-tile symbol readers
(`tile_size_minus_1`), each tile starting from the frame's CDFs with
`context_update_tile_id`'s kept, above contexts cleared per tile, and
tile bounds (not frame bounds) in every availability test (AvailU/L,
corners, MV stack `is_inside`, OBMC/warp neighbours, CfL/edge filter
contexts), LR reference coefficients and delta state reset per tile.

Speed at 2c314573 (all slices above; rebased on f946985a, the SIMD intra
routing, which changes nothing on our streams: callgrind identical, MD5s
identical). Callgrind vs f2f7ed68: crowd 5.769G (+0.8%), static 2.846G
(-0.1%), pan 1.961G (-0.2%). Jetson (core 3, best of 9, interleaved, load
~1.2) vs f2f7ed68: crowd -0.1%, static +1.1%, pan +0.0% (68aadd77 was
-0.6 / +0.1 / -0.4%). WASM (load ~16, best of 15) vs f2f7ed68: crowd -5%,
static +5% best / -19% median (noise), pan -5%; vs 68aadd77 -0.2 / -3.6 /
+1.8%. So static on Jetson is ~1% above baseline: FIRST next step.
Line profile (static, vs 68aadd77): the growth is diffuse in inlined code
of `leaf`/`inter_block` (+14M unattributed in tile.rs, +12.6M in
inter_pred.rs), `InterModes` built and returned (+3.5M: it grew with the
second vector, `compound`, `flags`), `skip_mode`/`intra_inter` reads
(+0.4M), the lossless test per coded transform (+1M). Ideas: a single
per-frame "rare block syntax" flag gating skip mode, deltas and compound
references in one branch; keep the second vector and compound blend out
of `InterModes` on the single-reference path (e.g. a separate cold
compound record); lossless as its own transform-block entry chosen once
per frame.

## Session 2026-11-09 (night 2): speed recovery

Jetson measurement: `tools/dev/jperf.py` (shared tool since fcbde978;
usage and counts-vs-cycles-vs-wall guidance in PROCEDURES "Measure
speed") counts user-space instructions
and cycles of each decode through `perf_event_open` (ctypes; no perf or
valgrind there). Instruction counts are exact run to run, cycles within
~0.5%; wall time (jtime.py) moved by ~1% between runs while other agents
used the board, which is what showed static +1.1% before.

Kept: the AV1 MC kernel (`nc-dsp/src/mc/generic.rs`, every ISA) copies
whole-sample blocks before setting up any filter taps: static720
callgrind -0.9%, crowd -0.3%, pan -0.1% (MD5s identical; on the A78
-0.04% instructions only: the tap set-up was cheap there).

Tried and rejected: a const-generic `EXTENDED` block walk (skip mode,
compound refs, deltas compiled out of the common walk): +0.6-0.8%
callgrind, because two instantiations split the inlined block walk into
out-of-line functions. Shift-based (`leading_zeros`) renormalisation of
the symbol reader: +3% callgrind, Jetson time +0.5%. `#[inline]` removed
from `PlanePass::run`: +0.1% ARM instructions.

ARM bisect (instructions, static): compound +0.59%, deblock edge fix
+0.32%, lossless/mono/deltas +0.13%.

At this head vs f2f7ed68 on the Jetson (min of 6): instructions crowd
+0.74%, static -0.02%, pan +0.34%; cycles crowd -0.3%, static +0.2%,
pan +0.9%. Callgrind (x86): crowd +0.5%, static -1.0%, pan -0.3%.
The ARM crowd/pan instruction excess is the general inter-block path
(MV stack scans, motion store, mode info); see the ideas above.
Deblock edge test as one range check (`(1..across_limit).contains`):
callgrind -0.08% on all three, ARM instructions unchanged. Not done
(speed rule not yet met on ARM crowd/pan instructions): multiple tiles,
palette, intrabc. Next: cut ~0.8% ARM instructions on crowd (the
inter-block path: `Scan::row/col/corner`, `record_motion`, mode info),
verified with jperf.py, then tiles.


## Session 2026-11-09 (night 3): inter-block path below baseline on ARM

Exact (frame MD5s identical on crowd720/static720/pan360), conformance
171/176. MV stack (`mv_stack.rs`) changes, each measured alone on x86
callgrind crowd: candidates are clamped when read (`MvStack::vector`
with the block's `MvBounds`; the spec clamps all of them when building,
a block reads at most a few): -22M; scan spans computed once per block
and candidates stepped by index (`MotionGrid::index`/`stride`/`cell`),
`add` without the redundant `is_inter` test: -5M; stable insertion sort
instead of the bubble sort (same order): -5M; `Scan` builds the stack in
place through `&mut MvStack` (no 100-byte copy out): -13M;
`Scan::row/col/corner` `#[inline(always)]` (a scan line holds ~1
candidate, so the call set-up dominated): -30M.

Measured (instructions exact; cycles min of 3, ~0.5% noise), vs f2f7ed68:
Jetson instructions crowd -0.54%, pan -0.95%, static -1.26% (head was
+0.75 / +0.34 / -0.02%); cycles crowd -0.4%, pan -0.9%, static +0.3%.
Callgrind (x86): crowd -0.85%, static -2.3%, pan -1.7%. WASM (load 15,
best of 9): crowd -6.3%, static -4.5%, pan -1.3%.

Profiling helpers in `~/nanocodec-data/work/av1-dec`: `fnsum.py`
(exclusive Ir per function over inlined files, two outputs diffed),
`instrcount.py` (per-instruction Ir of one function from a
`--dump-instr=yes` run), `instrincl.py` (Ir per source line inclusive of
inlined callees, via `addr2line -i`; shows what an inlined call costs).
Remaining per-block costs seen on crowd: motion store fill ~38M
(`MotionGrid::fill`, already below the old `fill_mv_candidates`), global
vectors ~12M, `Scan` initialisation ~8M.

Slice 2a (172/176): multiple tiles and tile groups. `FrameDecoder::tiles`
decodes each tile (`TileInfo::bounds`) from the frame's start CDFs (a
copy only when there are several tiles) and keeps
`context_update_tile_id`'s; `tile()` resets above coefficient and
transform contexts, LR references (`LrUnitReader::start_tile`) and
`CurrentQIndex` per tile. Availability is tile-bounded everywhere through
`TileBounds` (`availability.rs`): `BlockPos::available` (luma/chroma
`AvailU/L`), `BlockContexts::neighbours`, `DecodedUnits` (tile ends),
MV stack row/column reach, corners and temporal `is_inside`, OBMC, warp
samples, filter contexts. `PendingFrame` collects tile groups (in
order) and the frame decodes when its last tile arrives
(`TileGroup::tiles` splits `tile_size_minus_1`). svc-L1T2 passes;
aomenc streams with 2-4 column/row tiles, 3 tile groups, 128x128
superblocks, delta q, LR, warp/OBMC/global motion, `--cdf-update-mode=2`
all match aomdec. `FrameDecoder::deblock` is `#[inline(never)]`
(inlined into the frame decode it un-inlined its kernel dispatch, +10M).
Our streams (MD5s identical): Jetson instructions vs f2f7ed68 crowd
-0.42%, pan -0.81%, static -1.09% (the tile availability costs
+0.12-0.17% over slice 1); callgrind vs be1353b0 +0.06/+0.12/+0.16%.
Note: `tools/dev/land_guard.py` refuses any edit inside the
`ChromaSmooth`/`TxContexts` block of `block_info.rs` until ~2026-11-30
(41db64cf added it as one hunk whose context also ends the file), so the
per-tile transform-context reset re-creates `TxContexts` instead. The
same happens for edits inside `predict_compound`/`predict_one_of_two`
(`tile/inter_pred.rs`, 1dbf0fc3): put new tests in the functions they
call (here `global_warp`) until ~2026-11-30.

Slice 2b (174/176): scaled references. A reference of another size
than the frame (`InterTools::scales`: the `Av1ScaleSizes` of each
reference whose `xScale`/`yScale` is not one, from
`tile/reference.rs::scale_sizes`; within 2x down / 16x up, else
malformed) is read at
§7.11.3.3 positions and steps (nc-dsp `av1_scale_position`, through
`PlaneReference::window`; the MC kernels already took `Av1McAxis`
steps, scalar for scaled), clamped at its own size, and is never warped
(local or global; `read_motion_mode` drops `WARPED_CAUSAL` for it, as
the spec's `is_scaled` test). The translation fast path sends scaled
references to the general per-plane path (`predict_scaled`), so the
common case keeps its unscaled window set-up. svc-L2T1-2 and L2T2-2
pass (a 640x360 base layer predicts the 1280x720 one); aomenc streams
with `--resize-mode=1` (inter frames at 1/2 and 4/5 of the key frame,
and larger than it), `--superres-mode=1` (denominators 10, 16) and
OBMC/warp enabled match aomdec. Odd frame sizes are still rejected
(`subset.rs`, "AV1 odd frame size"; random resize hits them).
Our streams (MD5s identical): Jetson instructions vs f2f7ed68 crowd
-0.30%, pan -0.72%, static -0.94% (+0.13-0.15% over 2a: the `is_scaled`
tests); cycles (min of 3, ~0.5% noise) crowd +0.0%, pan -0.5%, static
+0.4 to +0.8% (static cycles have read +0.1 to +0.8% since slice 1
while its instructions are ~1% below: worth a closer look with more
rounds). Callgrind overstates 2b on x86 (+0.1-0.2%): about half is a
16 KiB per-frame `memcpy` (the larger `InterTools` moved with the frame
state; callgrind counts `rep movsb` bytes).

Next: palette (av1-1-b8-24-monochrome) and palette + intrabc
(av1-1-b8-16-intra_only-intrabc-extreme-dv): `allow_screen_content_tools`
is rejected in `subset.rs`. Needs: palette syntax (§5.11.46
`palette_mode_info` with the above/left colour cache, §5.11.49
`palette_tokens` in wavefront order with the colour contexts of
§7.11.4), palette prediction; intrabc (§5.11.24: `use_intrabc`, DV
prediction from the MV stack with `INTRA_FRAME`, DV coding, prediction
from the current frame's pre-filter samples with the §7.11.2.? delay
constraints; loop filters, CDEF and LR are off in intrabc frames).

## Session 2026-11-10: palette, intra block copy, intra-only frames: 176/176

Every AV1 Main 8-bit conformance vector decodes bit-exact.

- Palette (`tile/palette.rs`, §5.11.46/49/50, §7.11.4): `PaletteState`
  exists only in frames with `allow_screen_content_tools`; it keeps the
  luma and U palettes of the 4x4 units above and left (the
  `has_palette_y` context and the colour caches; the above block is
  skipped across a 64-sample row), the current block's palettes and its
  colour maps (wavefront order, contexts by neighbour score hash).
  Prediction replaces intra prediction per transform block. Filter intra
  is not read for palette blocks. 4x16 / 16x4 blocks qualify (`MiSize`
  order) with the `+ 2` chroma map. CDF tables are generated
  (`tools/codegen/gen_av1_tables.py`: palette and `intrabc` CDFs).
- Intra block copy (`tile/intrabc.rs`): `use_intrabc` blocks are decoded
  through `inter_block` (one call site for the MV stack, transform and
  residual helpers, which matters for inlining, see below) with the
  frame's `allow_intrabc` flag selecting the DV modes: the stack of
  `INTRA_FRAME`, the reference DV as libaom `read_intrabc_info` (nearest
  or near at quarter precision, else `av1_find_ref_dv`'s default, then
  whole samples), the difference with its own MV CDFs (`Cdfs::dv`,
  integer precision), bilinear prediction from the frame's own samples
  (copied out first), `BlockInfo::intrabc` (counts as inter for
  contexts). Plain intra blocks of such frames go into the motion store
  as `MotionCell::no_reference` so the DV stacks skip them.
- Intra-only frames decode as key frames in the block layer (`subset.rs`).
- Verified beyond the vectors: aomenc `--tune-content=screen` streams on a
  synthetic screen clip with palette (Y and UV, incl. 4x16, tiles, 128x128
  superblocks) and with `--enable-intrabc=1` (incl. 2x2 tiles) match
  aomdec. (Debug counts: the intrabc vector codes 17050 intrabc blocks.)

Speed on our streams (MD5s identical). Joining intra block copy to the
inter path upset the inliner (each fix moved the next function out of
line: `mv_stack`, `find_mv_stack`, `Scan::run`, `inter_modes`,
`extra_single`/`scan_edges`); now `inter_block` is `#[inline(never)]`
and its single-call-site helpers are `#[inline(always)]`. Palette
bookkeeping lives in the block functions (a `Result` epilogue in `leaf`
cost ~25 instructions per block). Found on the way: CDEF grew three
`Vec`s push by push every frame (`decoder/cdef.rs`); the reallocations'
copies moved with heap layout (the larger `Cdfs` shifted it, +10M on
crowd) and are now sized up front: callgrind vs 65873680 crowd -0.59%,
static -0.57%, pan -0.52%.
Jetson vs f2f7ed68 (min of 7): instructions crowd -0.61%, pan -1.12%,
static -1.32%; cycles crowd -0.58%, pan -0.77%, static -0.11%. Static
cycles, which read +0.1 to +0.8% over slice 1-2 runs, settle at the
baseline here (9 rounds at 65873680 gave +0.14%; 7 rounds at this head
-0.06% for 65873680 and -0.11% for this candidate): within noise, no
regression to chase. WASM: wall time at load 15-20 is too noisy to
settle 1-3%, so `~/nanocodec-data/work/av1-dec/wasm-cg.sh` counts
instructions deterministically (callgrind on node, TurboFan only, no
tier-up; module compile included): vs f2f7ed68 crowd -3.2%, static
-0.8%, pan -1.6%.

Remaining AV1 decoder gaps beyond conformance: closed on 2026-11-27 (see
"Main profile complete" below), except large-scale tile / tile list OBUs.

## Session 2026-11-12: decode speed against dav1d (av1-dec-speed)

Goal (Mark): native AV1 decode at parity with `dav1d --threads 1` on our own streams, and
WASM within ~1.35x of our native. Worktree `~/nanocodec-data/worktrees/av1-dec-speed`; tools and
evidence are in `~/nanocodec-data/work/av1-dec-speed/`:
- `tools/ab.sh`: interleaved wall time against dav1d.
- `tools/cg.sh`: callgrind Ir, conditional mispredicts, I1 and D1 misses.
- `tools/ident.sh`: per-frame MD5s against a base binary.
- `tools/wasmident.sh`: WASM I420 hashes against native.
- `tools/wasmab.sh`: WASM wall-time A/B.
- `wasi/` with `~/nanocodec-data/work/av1-dec/wasm-cg.sh`: deterministic WASM instruction counts.

**Measuring.** The perf tools are blocked here (`perf_event_paranoid` 4), so the measures are
callgrind instructions plus branch/cache simulation. Wall time is useful only at load ≤ 12: at
load 30 our decoder loses far more than dav1d, because our I-cache footprint is about 4x dav1d's
(I1 misses 51M vs 13M on crowd720). The "2.05x dav1d" starting figure was mostly contention; at
load ~12 the base was 1.44x (crowd720) / 1.63x (1080p 3M).

Landed (all bit-exact: our 7 streams, libaom 176/176, landing conformance, WASM hashes):

| Commit | Change | Callgrind Ir, crowd720 / 1080p 3M |
|---|---|---|
| 0f941167 | Windowed symbol reader, dav1d msac design: 64-bit window, renormalisation by one shift, no per-symbol `Result`, overrun checked per tile | -3.1% / -4.3%; mispredicts -19% |
| (same series) | Nonzero-coefficient list for the sign pass and `clear()` | Ir flat; mispredicts -5 to -7% |
| a5b4153e | `nc_dsp::av1_symbol`: interval search and CDF adaptation in 16-bit lanes. SSE2/NEON/SIMD128 are baseline, compile-time selected (an indirect call per symbol costs more than it saves); scalar reference plus `check_av1_symbol` | -2.0% / -2.6%; I1 -9% / -7% |
| 0cfe5080 | `inter_block` phases out of line: it was 42 KB, larger than the 32 KB L1I | I1 -4% / -15% |
| c35a186a | Packed level-map bytes: the level, plus the level saturated at 3 in bits 6-7; one sum gives both context magnitudes | -0.3% / -0.8% |
| 765243b6 | nc-av2: the same windowed reader | AV2 -1.1% / -2.2% |
| 28f09a12 | `mc/av1_avx2`: dav1d put_8tap structure (vpmaddubsw horizontal, vpmaddwd vertical over interleaved row pairs, vpmulhrsw roundings, two rows per vector for 4/8-wide blocks); CDF rate as `count >> 4` | -4.5% / -9.9% |
| bbb1c255 | `mc/av1_simd128`: the same structure with `i32x4.dot_i16x8_s` and `q15mulr` | WASM MC kernels -27% (node profile, 1080p) |

Base abcf696b to now: native Ir 4.16G → 3.79G (crowd720), 14.46G → 12.03G (1080p). dav1d is
2.61G / 8.32G. WASM (callgrind on node, TurboFan) -9.4% crowd720, -3.5% static720.

**Tried and not kept** (cost model Ir + 15·mispredicts + 10·I1 misses):
- Branch-free scalar CDF adaptation: +250M Ir for -0.9M mispredicts.
- MV-stack scan lines out of line: I1 -5%, Ir +0.5%, neutral.
- Fixed-size splat writes in place of small memsets: mispredicts -9%, but I1 +13%.
- The dense deblocking grid with Astra's `av1_loop_filter_grid`: +11.5% / +7.9% Ir. Real grids
  are sparse. A run-list interface is next (`work/runtraces/av1/`, mean 104 lines per run).
- A 32-px picture border: equal Ir, RSS -1 MB at 1080p, but 24 libaom vectors fail. Predictions
  of blocks reaching past the coded picture write into the border ("AV1 prediction rectangle"),
  so a smaller border first needs prediction writes clipped to the coded area (dav1d does that).
  Peak heap at 1080p is 25 MB: 3 decoder pictures (current plus 2 references, already shared
  by `Rc` across slots), the CLI's output copy, the 2 MB motion grid, and buffers. dav1d's
  RSS is 13 MB.

**Where the gap is now** (1080p 3M, Ir, ours vs dav1d):
- deblocking kernel: 1.9G vs 1.0G (about 100 instructions per line; dav1d filters many lines per
  vector op; Astra's run-list kernel);
- MC: kernels 1.4G plus wrappers 0.75G vs 1.1G;
- CDEF: 1.78G vs 1.33G;
- coefficients: about 2.2G vs 1.47G.

The MC wrappers are `predict_inter`, `av1_predict` and `predict`, and the PlaneView/region
construction, at about 200 instructions per call: a lean unscaled-put path from the decoder is
the next cheap win.

## Coefficient reading against dav1d (2026-11-12, av1-coeff-speed)

`decoder/coefficients.rs` + `decoder/coefficients/levels.rs` follow dav1d 1.5.4 `decode_coefs`
(BSD-2, attributed): end of block as a scan index; an unpadded 2-D level map (index = storage
position, two zero columns) and a transposed 16-stride map for the 1-D classes; DC read after
the AC loop; each AC token chained to the next nonzero position inside the coefficient buffer
(`token << 11 | next`), so the sign pass walks only nonzero coefficients; DC sign context only
when DC is nonzero. A test proves the unpadded maps read exactly libaom's padded neighbours for
every size and class (wrapped reads land on coefficients still zero in reverse scan order).
Departures from dav1d, each measured: libaom's per-size context-offset tables indexed by
position (zero-extended to 1024 and masked) instead of dav1d's 5x5 corner table (fewer
instructions and spills than computing row and column); masked map indices and strides so the
loop has no bounds checks.

Evidence and tools: `~/nanocodec-data/work/av1-coeff-speed/` (`measure.sh TAG`: identity on our
8 AV1 streams + callgrind with the `coefficients::read` inclusive cost; `read*.ann`: per-instruction
counts of the hot loop from `--dump-instr`, parser in the session scratchpad).

Comparison (callgrind, 1080p 3M): dav1d's coefficient cost is `decode_coefs.constprop.0`
(1291M) plus `.constprop.1` (178M) = 1.47G, including its msac calls and contexts.

Remaining gap, per AC coefficient (crowd 720p, `read3.ann`): our level loop ~55 instructions
(about 10 of them spills) plus the inlined 4-symbol decode and adaptation ~70; dav1d's
`msac_decode_symbol_adapt4` is ~59 per call. The symbol reader (`decoder_range.rs`,
`nc_dsp::av1_symbol`, owned by av1-dec-speed) stores the scaled CDF vector to the stack and
reloads two lanes after the `tzcnt`, and tests the adapt flag per symbol.

| Step | x86 callgrind 1080p 3M (decode / coefficient read) | Jetson (jperf min of 7, 1080p / 720p instr, cycles) | WASM (node TurboFan, crowd720) |
|---|---|---|---|
| base 4b75de37 | 11.77G / 1854M | 11.86G, 4.99G / 3.58G, 1.54G | 11.293G |
| dav1d port (step 1) | 11.44G / 1655M | -1.9%, -2.0% / -1.1%, -0.7% | -0.77% |
| lazy DC sign (step 2) | 11.40G / (skip context now inside `read`) | -2.4%, -2.1% / -1.6%, -0.7% | -0.90% |

**Jetson hot spot (pcsample, step 1, 1080p).** `coefficients::read` is 9.2% of decode
(`read_last` 1.2% more); 48% of its samples sit on one `ldrh` in the inlined NEON symbol
search, where the bounds are stored (`stur q0`) and two halfwords reloaded at the symbol's
index. That is **not** a store-forwarding stall: a register-only version (dav1d `msac.S`
style: `ext` for the upper bounds, `umaxv`/`uminv` of the masked bounds for the interval, and
a SIMD128 twin by `i8x16.swizzle`) was bit-exact (checkasm NEON and SIMD128, 3 streams) but
measured Jetson cycles -0.00% / +0.20% / -0.11% (crowd 720p / 1080p / static 720p, jperf min
of 7) with +0.2-0.3% instructions, and x86 WASM instructions +-0.06%. The samples are skid at
the end of the symbol decode's serial dependency chain (each symbol needs the previous range
and value), so the lever is fewer symbols or a shorter chain, not the reload. Kept for
reference on branch `av1-symbol-neon-exp`; not landed.

## Inter prediction and MV stack against dav1d (av1-inter-speed, 2026-11-13)

Owner: av1-inter-speed (`mv_stack.rs`, `motion_field.rs`, `tile/inter*.rs`, the AV1 MC kernels
`nc-dsp/src/mc/av1_*.rs` and their dispatch in `av1_mc/convolve.rs`). Work dir
`~/nanocodec-data/work/av1-inter-speed/` (`cg.sh`, `ident.sh`, `fdiff.py`: per-function Ir diff of
two callgrind outputs).

- **Mixed filter families and 128-sample compound on the SIMD kernels.** Blocks whose two
  directions use different families (`dual_filter`, common in libaom streams) and compound
  blocks with a 128-sample edge fell to the scaled generic kernel (171M Ir over a few hundred
  calls on libaom 720p). The AV1 kernels now take the horizontal and vertical taps separately
  (`mc::Av1MixedFn`, all eight taps; dav1d's `put_8tap`/`prep_8tap` do the same), and 128 edges
  tile the 64-sample kernels for `prep` as for `put`. libaom good-quality 720p: 2.65G -> 2.47G
  Ir (-6.8%); SVT preset 8 and our streams within +0.1%. checkasm: every family pair, phases and
  sizes 4..128 through `av1_predict`, `av1_put` and `av1_predict_compound` (AVX2, NEON,
  SIMD128).


## Astra decoder handoff to av1-dec-parity — 2026-11-13

No AV1 decoder change remains in flight. MotionCell direct dimension storage
landed as `d726bb7e` in stack `202ed3d3`, fully verified including 240/240
landing streams (111 AV1). It uses two padding bytes, retaining 16-byte cell
size/alignment and vector grid stores. Native 144 tests and strict Clippy pass;
SVT/our crowd streamed hashes match dav1d on x86 and Jetson. Whole-decode
instructions fall 0.222%/0.352% on x86 and 0.12%/0.19% on Jetson. Three-round
Jetson cycle minima fall 1.55%/0.29%; these are limited samples, not a broad
wall-clock claim. Reports with hashes and commands:
`work/av1-mv-dim-candidate/REPORT.md`, `work/av1-mv-dim-jetson/REPORT.md`.

Fresh baseline attribution: `work/av1-mv-baseline/REPORT.md`. Frame-global
translation caching was shelved: both measured streams use identity models,
and the entire identity setup plus warped-kind checks is only 0.159%/0.204%
of decode, including unavoidable work. Existing temporal row walks, packed
candidate comparisons and reference/sample resolution already landed; do not
repeat salvage patches. Old `im.asm` 222.31M inter_modes is OUR stream, not
SVT; fresh matched-stream cost agrees. Remaining spatial traversal costs are
mostly required work, not demonstrated removable overhead. CDEF byte/pair
trials and SIMD128 warp-row trial were shelved after regressions/no material
whole-encoder benefit; details in wasm-perf.md, no trial code adopted.

Ownership now belongs to `av1-dec-parity`; Astra is moving solely to the
coordinator's VVC kernel queue. No new AV1/VP9 decoder work is planned here.

## Parity with dav1d (av1-dec-parity, 2026-11-13)

Owner: `av1-dec-parity` (the AV1 decoder and its nc-dsp decode kernels). Work dir
`~/nanocodec-data/work/av1-dec-parity/` (`ident.sh`: per-frame MD5s of two builds;
`streams/`: SVT-AV1 M12 `--rtc` CBR 720p 1M and libaom good `--denoise-noise-level=20`
film-grain 720p streams; `cg-*`: kept profiles). Jetson copies under
`~/nanocodec-data/work/av1-dec-parity-*` on the board.

**Yardstick:** `tools/dev/av1_dec_yardstick.py` (landed e1c3d232). One command per stream
set: output identity with dav1d (streamed MD5), then ours and dav1d instructions per
frame. On x86 it uses callgrind with a per-stage table (`--stages`): self cost per function,
mapped to a stage by name, with dav1d's asm resolved through `nm`. On the Jetson it uses
`--mode perf` (instructions and cycles, min of `--rounds`). Read the stage table with care:
- our symbol decode is inlined into its callers, while dav1d's msac is out of line. Compare
  the syntax stages together (the tool prints that row).
- our `transform_block` is the per-transform wrapper (contexts, the coefficient clear), not
  the inverse transform. Inclusive costs (`callgrind_annotate --inclusive=yes`) settle such
  questions.

**Baseline** (c47e12ee; ours ÷ dav1d; x86 callgrind instructions; Jetson cycles, min of 3):

| Stream | x86 instr | Jetson instr | Jetson cycles |
|---|---:|---:|---:|
| ours 720p 600k | 1.184 | 1.146 | 1.093 |
| ours 1080p 3M | 1.228 | 1.235 | 1.191 |
| SVT M10 1080p 3M | 1.287 | 1.520 | 1.292 |
| SVT p8 720p 1M | 1.405 | 1.437 | 1.332 |
| SVT M12 rtc 720p 1M | 1.307 | 1.285 | 1.266 |
| libaom good 720p 1M | 1.642 | 1.560 | 1.361 |
| libaom film grain 720p 1M | 2.268 | 1.956 | 1.467 |

**Where the gap is** (x86 inclusive, ours 1080p 3M: ours 10.08G vs dav1d 8.20G instructions):
- MC: 1.66G vs about 1.37G (dav1d `mc` plus the MC part of `recon_b_inter`);
- coefficient read: 1.73G vs 1.47G (`decode_coefs`, msac included);
- deblocking: 2.2G vs 1.85G (dav1d's mask build in `decode_b` included);
- inverse transforms and dispatch: 298M vs about 143M;
- the per-transform wrapper and per-block bookkeeping make up most of the rest.
- CDEF is level with dav1d.

Ours 720p: the whole gap (0.45G) is in block decode (1.47G vs 1.04G without dav1d's mask
build); deblocking, CDEF and MC kernels are level there.

On the Jetson (pcsample, 1080p 3M): deblocking 20.6% of our time (kernel 15.4%) vs about
16.6% for dav1d; the hottest kernel lines are the 16-row loads of vertical edges, which
miss cache when the whole frame is deblocked after decoding. Coefficients are 11.9% vs about
10%. libc memcpy/memset is 3.0% vs 1.0%, mostly CDEF's row copies (1.7%; CDEF including them
is still cheaper than dav1d's).

**Landed:**
- c47e12ee: no deblocking edge records in frames whose luma levels are zero (SVT rtc).
  x86 ratio: SVT M12 rtc 1.333 to 1.307.
- 7e90f040: NEON MC vertical taps as `[i16; N]`. The slice gave the tap loops a dynamic
  trip count. Jetson 1080p: -2.6% instructions, -1.4% cycles.
- fc9a8f9f: `mc::slide` moves each AV1 MC row window by register moves. `copy_within`,
  or a move loop that LLVM turns back into a memmove, kept the window on the stack: four
  vector stores and four reloads per row. Jetson cycles: 720p -1.1%, 1080p -1.1%, p8 -1.4%.
- Deblocking in groups of 128 luma rows while the frame decodes, lagging one group so that
  intra prediction still reads unfiltered samples (single-tile-column frames). Jetson
  cycles: 1080p -1.8 to -2.7%, 720p -0.6 to -0.8%, SVT 1080p -0.4%. Groups of 64 lines cut
  the long vertical-edge runs (+1% instructions); 256 lines lose the cache effect.

- fea384fd: intra edges by run. `BlockEdges::read` copies the above row and walks the
  left column by stride. Square blocks of side 16 and up that use the edge filter (every
  third-party stream) now run the square SIMD kernels on the prepared edges. At full
  resolution, the scalar zones run as interpolation runs. x86 instructions: libaom -2.1%,
  SVT p8 -0.5%. Jetson cycles: within ±0.2%.
- 782a4273: motion-field projection fills one span per column band, and the kept vectors
  are packed into a `u64`. SVT p8: x86 -3.3% instructions, Jetson -1.8% cycles. libaom:
  -1.75% / -1.3%.
- bf301e0b: predictions with a 2-sample edge (sub-8x8 chroma pieces) run the 4-sample
  kernels on a zero-padded window; before, they used the scaled generic kernel at 3.5K
  instructions per call. libaom: x86 -1.2%; Jetson unchanged.
- `tools/dev/av1_dec_yardstick.py --discard`: our decoder writes nothing, as with
  dav1d's null muxer, so the comparison is like for like.

**Tried, not kept:**
- A ring-buffer row window for the NEON MC kernels (slot `k % N`, `N` rows per
  iteration). LLVM did not unroll the inner loop, so the window stayed in memory:
  +2.2% instructions, although cycles fell 2.2%.
- `SymbolReader` state in registers through the coefficient level loop. The refill took
  its state by value and the loop read through a local copy, which removed the per-symbol
  stores and reloads of range and window. Instructions rose 0.5–0.8% and cycles did not
  move (+0.5% / 0.0%). As av1-coeff-speed found, the chain from one symbol to the next is
  the limit, not memory.
- Deblocking by single 64-row superblock rows: it breaks the long vertical-edge runs
  (+1% instructions at 720p). 128 rows was the best group size.

**After** (head bf301e0b; the same method, tables in
[competitor-yardsticks.md §2.1](../results/competitor-yardsticks.md)):

| Stream | x86 instr | Jetson cycles | Jetson cycles, `--discard` |
|---|---:|---:|---:|
| ours 720p 600k | 1.182 | 1.071 | 1.056 |
| ours 1080p 3M | 1.221 | 1.144 | 1.132 |
| SVT M10 1080p 3M | 1.273 | 1.230 | 1.227 |
| SVT p8 720p 1M | 1.348 | 1.296 | 1.293 |
| SVT M12 rtc 720p 1M | 1.294 | 1.231 | 1.210 |
| libaom good 720p 1M | 1.558 | 1.323 | 1.313 |
| libaom film grain 720p 1M | 2.219 | 1.436 | 1.424 |

WASM: node callgrind (TurboFan only), whole process, pkg at 7e90f040 against head: ours 720p -1.3%, SVT p8
-2.3%. I420 hashes equal native for simd128 and relaxed.

**Second round (coordinator's order: deblock in dav1d's design, coefficients, film grain).**
- **Deblocking.** Measured first, on the Jetson at 1080p: our NEON kernel takes 4.16M cycles/frame
  against about 3.8M for dav1d's lpf asm. The driver plus edge records take 1.5M against about 1.4M for
  dav1d's masks and sbrow loops. That is about 2.5% of our time on one stream, and level at 720p. The
  traces show runs of 130–170 lines, mostly 14-tap and 6-tap. Loading the 14-tap tiles once rather than
  three times was exact but moved cycles by under 0.1%. Not kept, and the full port was not attempted.
- **Film grain** (d950f623, f6ef89c5):
  - a Q15 i16 scaling table built per frame, with chroma indexed in one pass;
  - the AR filter row-wise, the rows above vectorisable;
  - NEON: dav1d-style `tbl`/`tbx` lookup in a byte table, with vector chroma indices;
  - AVX2: a `vpgatherdd` lookup (`I16Lanes::lookup`);
  - fixed-size stripe row copies.
  On the grain stream, Jetson cycles fell about 19% (ours/dav1d 1.42 to 1.15). What remains on NEON is
  the store-bound row loop (about 2.4 instructions per pixel) and the stripe driver.
- **Coefficients** (070de669): the bound search for alphabets of at most four symbols now runs in scalar
  registers, which takes the store and reload out of the per-symbol chain. Jetson cycles: 1080p -0.6 to
  -1.8%, rtc -0.5 to -0.8%. x86 instructions rose 0.3–2.3%, and x86 wall time was within noise.
  A scalar adaptation measured worse on both platforms, and the x86 hot loop still spends about 131
  instructions per AC coefficient against about 90 for dav1d.
- **Tried, not kept:**
  - per-row grain chunk iterators (worse);
  - two-chain NEON lane-load gathers (LLVM merged them; no change);
  - scalar CDF adaptation for small alphabets.

**Jetson build trap.** An `rsync -a` of a worktree keeps file mtimes. Files that a rebase changed can then be
older than the board's last build, so cargo keeps the stale objects. The relative A/Bs here differed only in
freshly edited files, but before quoting absolute numbers, `touch` the sources on the board, as the final
table's build did.

**Next, by size of gap** (Jetson first; on our streams every category is now within a few
percent of dav1d, so the rest is many small items):
- deblocking kernel: our NEON kernel is about 1.2x dav1d's lpf on 1080p. dav1d's design would
  help: thresholds per 4-line unit inside one 16-line vector, so that runs do not break at level
  or length changes;
- coefficient read: 11.5% of our 1080p time on the Jetson, against about 9–10% for dav1d.
  Register-held reader state did not help (above);
- CDEF's row copy (`CdefSource::fill_rows_to`): 1.7–3.5% of Jetson time. CDEF including the copy
  is cheaper than dav1d's, but dav1d's in-place filter with line backups would remove the copy;
- x86-only gaps: the wiener filter is 2x dav1d's instructions, because dav1d fuses its
  `wiener_filter5/7 hv` with a row ring; warp 1.9x; the itx kernels and dispatch 2x (dav1d's
  packed ymm 8x8/16x16 layout and a cheaper DC path);
- the remaining scalar directional prediction: rectangular blocks, and squares below 16 with
  the edge filter. The zones now run as runs; SIMD runs for rectangles would follow the square
  kernels;
- film grain: scalar, about 9x dav1d's instructions on the grain stream. Our encoder has it off
  by default; it matters for third-party streams only.

### Astra restoration and CDEF follow-up, 2026-11-13

The AVX2 restoration follow-up removes repeated Wiener row setup/dispatch and SGR neighbor bounds checks; exact output is retained. Full-stripe Wiener time falls 22.65–23.55%; combined whole-decoder instructions fall 1.192% on the 150-frame SVT preset-8 fixture and 1.305% on the 40-frame libaom good-4 fixture. These do not establish dav1d parity or a whole-decoder time gain. Source, validation and timing caveats: [restoration report](astra-av1-restoration.md).

The measured CDEF direct-edge/delayed-output trial is rejected: Jetson interior calls regress 57–70% and 64-row bands 73–99%, despite exact output. Keep the current copy driver; [CDEF report](astra-av1-cdef-inplace.md) records the storage proof and emitted-code cost.

The subsequent [five-tap Wiener specialization](astra-av1-wiener-five.md) selects horizontal and vertical zero outer taps independently. Against the already-landed stripe implementation, five-tap stripe time falls 9.99%, with an additional 0.20–0.28% reduction in whole-decoder instructions on the same two streams. All decoded and forced-restoration encoder hashes match. Whole-decoder timing remains inconclusive; reference parity is not claimed.

The [ordinary NEON warp baseline](astra-av1-warp-neon.md) is within the 1.3x per-call investigation threshold on the Jetson: five phase fixtures measure 1.129–1.147x dav1d cycles for single prediction and 1.212–1.223x for compound, with exact outputs. Keep the current NEON kernel. The report records output normalization and excluded window/model setup; no whole-decoder or general parity claim follows.

### Fused AVX2 warp follow-up (2026-11-13)

The [complete dav1d-structure port](astra-av1-warp-fused.md) supersedes the earlier rejected schedule-only trials: compound calls are 1.20–1.26× dav1d and 45–48% faster than the old kernel; all tested modes meet the 1.3× target. Native 994,272-case checkasm and scalar/dav1d oracles pass. Matched release whole-decoder instructions fall 0.036% on SVT p8 and 1.459% on aom good4 with identical decoded hashes. Whole wall time remains inconclusive. Jetson [ordinary NEON already meets the target](astra-av1-warp-neon.md), so no NEON rewrite is made.

## Segmentation (persistence agent, 2026-11-14)

Segment ids with quantizer offsets (`SEG_LVL_ALT_Q`) decode, so libaom's
cyclic-refresh streams and, next, our own per-8x8 quantizers play in the
native and WASM decoders. `segment_id.rs` (crate root, shared with the
encoder) holds the per-4x4 map, the spatial prediction and context
(libaom `av1_get_spatial_seg_pred`) and the id interleaving
(`av1_neg_deinterleave` / `av1_neg_interleave`, BSD-2-Clause). The tile
decoder reads the id after `skip` (no pre-skip features are accepted),
before `cdef_idx` and the superblock delta (§5.11.8, §5.11.19), and codes
each block at `get_qindex(0, segment_id)` (§7.12.2). A frame may keep its
primary reference's map (`segmentation_update_map` 0) or predict ids from
it (`segmentation_temporal_update`, `seg_id_predicted` with its
above/left context): each saved frame keeps its map (`SavedFrame::segments`,
`None` when segmentation was off: every id 0), used only when it covers
the frame's size (`load_previous_segment_ids`, §7.20).

Checks: 7 aomenc `--rt --aq-mode=3` streams (720p, 64 and 128 superblocks,
tiles, error resilient; kept and temporally predicted maps) and 3 small
ones decode bit-exact against aomdec and dav1d (`~/nanocodec-data/work/
persistence/segcheck.py`); the 176 conformance vectors stay bit-exact.
Fuzz seeds of the small streams: `~/nanocodec-data/fuzz/av1-seg/corpus`
(12 seeds; a 15-minute ASan session, 3 workers, 94,851 runs: no crash,
OOM or timeout; corpus grew to 2,357). The WASM modules (SIMD128 and
relaxed) decode four of the streams to the native decoder's I420 hashes.

## Fresh symbol-kernel baseline (Astra, 2026-11-14)

Full-symbol Jetson comparison at `7f1ecc82`: N3 is already 0.79–0.84× dav1d, N4 0.98–1.11×, N8 1.28–1.29× and N16 1.14–1.15×. These are synthetic arithmetic-stream measurements including adaptation, normalization and refill, not whole-decoder gains. Protocol, exactness coverage and raw artifact paths: [Astra msac baseline](astra-av1-msac.md). N3 remains a regression control; no runtime change accompanies this baseline.

Astra item 1 decision: fused N5–N8 NEON **intrinsics** retain the lookup index in SIMD and save 0.44–0.63% whole Jetson decode minima (paired medians 0.52–0.66%) on own720p/1080p and SVT rtc720p, seven interleaved rounds, exact dav1d hashes. N3/N4 remain original. The one-instruction ADDV asm trial was faster per call but slower than intrinsics on all three whole streams, so it is shelved. Per-call N8 parity is still not reached (~1.20× dav1d); [full measurements and limits](astra-av1-msac.md).

### Encoder: segment-id block quantizers (`av1.segment_qp`, stage 2)

`av1.segment_qp=1` (stream-fixed, off by default) codes the engine's block
offsets as 8x8 segment ids instead of one `delta_qindex` per superblock
(`nc-av1/src/backend/segments.rs`). Segments 1..7 always carry
`SEG_LVL_ALT_Q` (0 when unused), so `LastActiveSegId` is 7. A frame with
offsets codes a fresh, spatially predicted map; a skipped block takes the
prediction. The engine asks the backend for its grid
(`CodecBackend::block_qp_grid`: (3, 7) with segment ids), and the offset
snapping is shared with VP9 (`nc_encoder::segment_quantizers`, moved from
`nc-vp9`). Checks:
- off: 56/56 Default and preset streams byte-identical;
- the landing check with two scratch presets (segment ids with the hold and
  variance AQ; with planned refinement and the held key): AV1 211/211 and
  VP9 202/202 streams bit-exact in aomdec, dav1d, vpxdec, ffmpeg and ours;
- 300-frame still streams (hold, refinement, variance AQ): bit-exact.

### 16-bit coefficients and dav1d's NEON inverse transforms (kernels-q, 2026-11-14)

The decoder stores dequantised coefficients as i16 (§7.12.3 clamps them to
16 bits at 8-bit depth), and `Dsp::av1_inverse_add_i16` is its entry. On
NEON it calls dav1d 1.5.4's arm64 `itx.S`, vendored unchanged as
`nc-dsp/src/av1_inverse/dav1d_itx_neon.s`. Regenerate it with
`tools/dev/vendor_dav1d_itx.sh`, never by hand. The wrapper is
`dav1d_neon.rs`. This covers 155 (size, type) pairs, including dav1d's DC
shortcut and end-of-block thresholds; the 1-D ADSTs at 16x16 stay on our
kernels.

Its scalar reference is `dav1d_model.rs`. On the Jetson it matches the
assembly on arbitrary inputs in 1.86M cases, and checkasm checks NEON
against it. On conformant blocks it equals libaom.
- Non-conformant streams (outside §7.13.3) may decode differently from
  libaom on NEON, exactly as dav1d does.
- x86 and WASM keep the guarded libaom-exact kernels, which now read i16.

Measured, exact decoded MD5 on every stream:
- Jetson cycles: own 1080p 3M -0.15%, SVT 1080p -1.53%, SVT M12 720p
  -0.25%.
- Jetson instructions: -1.3% / -3.3% / -2.7%.
- x86 callgrind instructions: -0.05% / -0.36% (720p streams).
- SIMD128 on dav1d semantics: exact, but shelved on `feature/kq-s3` at 9437d1e2. WASM decode is neutral (Ir per pass +0.03/+0.24/-0.02/-0.04 %, median wall within noise). The DCTs of 16 points and more lose to the guarded sparse kernels, and the inverse transform is about 5 % of decode. Landed from it: the checkasm conformant-block check (dav1d style, every ISA vs libaom scalar), `--bench-av1-inverse` and `nc_av1::scan_positions`.

## Block parsing against dav1d (av1-dec-parse, 2026-11-19)

Scope: the parse side of the decoder (entropy decoder, coefficients, MV
stack, temporal MVs, mode decode, block contexts); the kernels were the
`av1-dec-vs-dav1d` agent's. Stream: `aom720_good4_1000k.av1.ivf` (libaom
good, 720p, 1 Mbps, 40 frames, SHA256 `5d6ce758…`), 1514 blocks a frame
(1117 inter), 2075 transform blocks a frame. Callgrind self instructions,
M per frame; ours from a profiling build (release + debug info, line-level
attribution of inlined code), dav1d 1.5.4 from the anchor build. Tools and
outputs: `~/nanocodec-data/work/av1-dec-parse/` (`cg.sh LABEL` on the build
box: profiling build, frame MD5s, callgrind; the parsers `cgfn.py`
(per-function self/inclusive), `cglines.py`/`cgfnlines.py` (per source
line), `cgasm.py` (per instruction), `cmpfn.py` (per-function A/B) are
copied there).

| Area | ours | dav1d | gap |
|---|---:|---:|---:|
| Mode/block parse and block contexts (`leaf`, `inter_block`, `partition`, `inter_modes` incl. the spatial MV scan; dav1d `decode_b`, `decode_sb`, `refmvs_find`, `add_spatial_candidate`, `scan_*`) | 3.84 | 2.72 | 1.1 |
| Motion store writes (`record_motion` + `SavedMotion::record`; dav1d `splat_mv` + `save_tmvs`) | 0.75 | 0.16 | 0.6 |
| Temporal candidates (`Scan::temporal` + `add_temporal`; dav1d `add_temporal_candidate`) | 1.08 | 0.78 | 0.3 |
| Coefficients incl. their symbol reads (`coefficients::read` + `read_last` + `read_tx_type`; dav1d `decode_coefs` incl. msac) | 2.38 | 1.90 | 0.5 |
| Motion-field projection (`project_rows`; dav1d `load_tmvs`) | 0.85 | 0.77 | 0.1 |
| Entropy decoder, all calls (`SymbolReader`, `av1_symbol`; dav1d `msac_*`) | 2.02 | 1.87 | 0.15 |

Findings:
- The symbol decoder is at parity on x86 (and the Jetson N3/N8 work above
  closed most of its NEON gap), so a new SIMD msac kernel is not the lever.
- The mode/block gap is straight-line code: `inter_modes` runs ~990
  distinct instructions a call, no loop above 3% of it; `leaf` and
  `inter_block` likewise. It is ~730 instructions a block over dav1d,
  spread over neighbour/context reads (`Option<BlockInfo>`), several
  separate per-block fills (block info, transform contexts, chroma smooth,
  decoded mask, coefficient contexts, motion store), `Result` plumbing and
  bounds checks. Closing it needs dav1d's structure (one `case_set` per
  block over flattened per-attribute context arrays), not local edits.
- `memset`/`memcpy` counts from frame set-up (`FrameDecoder::new`: the
  `SavedMotion` zeroing; `finish_reference`) are `rep stosb` byte counts
  in callgrind, not real cost.
- The motion store's per-cell stores are inherent (28 cells a block on
  this stream); dav1d writes 12-byte cells with AVX2 `splat_mv`.

Landed (exact, frame MD5s identical; callgrind whole decode):
- `1291629a5`: `strided` iterator instead of `step_by` in the residual
  walks (-0.08M/frame), `MotionGrid::fill` rows as plain store loops
  (-0.04M), byte contexts by word stores (`splat_bytes`; `splat_slice` on
  bytes had been folded into one libc `memset` per run: -0.09M). aom720
  1368.28M -> 1359.95M (-0.61%), our crowd_mot17_09 -0.93%, SVT 720p p8
  -0.71%; I1 misses -6% / -3%, mispredicts -0.1% / -0.8%. (The 2026-11-12
  "fixed-size splat writes" trial raised I1 13%; this one, bytes only, lowers it.)

- Second change (this commit): the motion store and the saved-motion
  map slice a block's area once and walk it by rows (-0.10M/frame), and
  `read_skip_mode` / `read_compound_frame_references` are no longer
  `#[cold]` out-of-line calls (libaom streams call them in most blocks of
  compound frames: -0.08M/frame net). Callgrind against the landed head:
  aom720 1334.77M -> 1327.58M (-0.54%), crowd_mot17_09 -0.18%, SVT 720p
  p8 -0.25%; mispredicts -2.4% / -0.7% / -1.0%; I1 misses +4.2% / +6.4% /
  +0.3%. The I1 change is layout: the row-walk change alone gave +7.2% /
  +4.8%. Under the 2026-11-12 cost model (Ir + 15 mispredicts + 10 I1
  misses) that is -0.1% on aom720 and SVT and +0.02% on our stream. Wall
  time on timing core 14 (41 shuffled rounds, profiling builds) cannot
  resolve it: medians -0.6% / -0.5% / +0.1%, minima +3.9% / -1.1% / -0.8%.

Tried and not kept: `add_temporal` marked `#[inline]`: no change (not
inlined).

## Motion-store writes against dav1d (av1-dec-restructure, 2026-11-19)

Owner scope (2026-11-19): only the motion-store port; the `decode_b`
restructure (mode/block parse and block contexts, 3.84 vs 2.72 M/frame) is
deferred and recorded in the ideas ledger
(`av1-decoder-dav1d-decode-b-restructure-per-attribute-block-contexts`).

Design. dav1d (`src/refmvs.c`) keeps a 12-byte `refmvs_block` per 4x4 unit
in rows padded past the frame edge, writes each block unclipped with
`splat_mv` (AVX2: one jump into unrolled stores per row), and fills the
temporal store (`rp`, one entry per 8x8 unit) per superblock row
(`save_tmvs`, 0.07 M/frame on `aom720_good4_1000k`; `splat_mv` 0.085).
Mapping to ours:
- `refmvs_block` -> `MotionCell` (16 bytes, one 128-bit store). We keep
  writing only the units within `CANDIDATE_REACH` of a block's bottom and
  right edges (fewer stores than dav1d's whole area for blocks over 20x20).
- dav1d's padded rows -> `MotionGrid` rows carry 32 spare units past the
  right edge (`stride`), and blocks below the bottom edge stay in their
  superblock's half of the ring, so a block is written unclipped: no
  per-block clipping to the frame.
- `rp` / `save_tmvs` -> `SavedMotion`, padded by 16 units right and below
  and written per block (not per superblock row: our grid does not hold a
  block's interior, which `save_tmvs` reads), one constant-width run of
  64-bit stores per row, chosen once per block by its width.

Not kept: one constant-width row store per block width for `MotionGrid`
too. With a constant length the 16-byte cell was split into five stores,
one per field (record_motion +7% instructions on aom720, +20% on SVT
720p p8); runtime-length fills keep one 128-bit store per cell.

Result (exact: frame MD5s identical on aom720, SVT 720p p8 and our
crowd_mot17_09; callgrind whole decode, profiling builds): motion store
(`record_motion` + `SavedMotion::record`) on aom720 0.609 -> 0.498 M/frame
(`SavedMotion::record` 0.200 -> 0.142); whole decode aom720 1324.65M ->
1321.92M (-0.21%), SVT 720p p8 3205.45M -> 3200.55M (-0.15%), crowd
2124.56M -> 2122.12M (-0.12%). Mispredicts +0.2% / +0.7% / -0.6%, I1
misses +0.4% / +0.8% / +1.1% (layout: the per-function I1 changes are in
unrelated functions); under the cost model (Ir + 15 mispredicts + 10 I1
misses) -0.09% / +0.04% / +0.01%. The remaining gap to dav1d (0.50 vs
0.16 M/frame) is per-row loop overhead (~7.4k rows a frame) and the
per-block call; dav1d's AVX2 `splat_mv` stores 32 bytes at a time.

## Kernels against dav1d on a libaom "good" stream (av1-dec-vs-dav1d, 2026-11-19)

Stream: `aom720_good4_1000k.av1.ivf` (libaom good, 720p, 1 Mbit/s, 40 frames; the
decoder page's "libaom good 720p 1M" row, 1.55x dav1d on 0.4.0, x86 at load ~45).
Reproduced on the page's machine and command (Ryzen 9 5950X, Zen 3, AVX2, core 14,
`decoder_speed.py`, 0.4.0 PGO): ours 200.7 ms, dav1d 130.7 ms (1.54x). Callgrind
instruction counts track it (ours 1410M, dav1d 909M: 1.55x), so areas were ranked
by instructions (`perf` is blocked on the PC). dav1d's asm symbols are unnamed in
callgrind's output: map addresses with `nm` (only `T`/`t` symbols without dots).

Gap by area at the start (M instructions a frame, ours / dav1d): block parsing,
modes, MV stack and coefficients ~12.0 / ~7.8 (the av1-dec-parse agent's area,
above); compound blend 2.13 / 0.17; warp 2.80 / 1.49; deblock 4.69 / 3.67;
memcpy/memset 1.29 / 0.23; restoration 1.41 / 0.73; inverse transforms 1.08 / 0.45;
intra ~1.4-2.2 / 0.83; CDEF 4.39 / 4.44 (level).

Landed (each byte-identical, AV1 conformance 242/242):

| Commit | Change | Instructions |
|---|---|---|
| bb4876afc | 8-bit compound average of 128-edge blocks on 64-sample kernel tiles (was the scalar blend); `pair_sum_u8` lane op for 4:2:0/4:2:2 mask weights | scalar path was 58.8M; masks -9.0M |
| 760a04c01 | warp rows stored through fixed-size arrays (vectorised) | -4.4M |
| 96bc3e71e | intra edge filter on a padded copy (no per-tap clamp); zone-2 left part as column runs; warp edge-window column table | -20.2M |
| f1ff561c8 | `BitDepth::clip` as `max(0).min(max)`: rustc compiles `clamp` in vector loops to a compare/select chain (~28 instr per 8 samples) even at a constant depth, `max/min` to two packs | -14.2M |

Rejected (ideas ledger): `[i32; 8]::map` for the warp store (+10.7M, stays scalar);
a second fixed path for 4-wide warp rows (+18.2M).

End state (head 4e2431fb1, with the parse agent's landings; plain release builds,
outputs identical): x86 instructions 1364.0M (0.4.0 plain) -> 1301.0M (-4.6%).
Wall time, interleaved best/median of 25 rounds on core 14 (PC load ~20):
0.4.0 PGO 169.9/176.8 ms, 0.4.0 plain 167.1/176.8, head 166.1/173.4, dav1d
115.2/118.6 (head/dav1d 1.46 median). Jetson (core 3, jetson-timed, 9 rounds,
medians): 0.4.0 PGO 397.1 ms, plain 393.4, head 389.2, dav1d 315.5 (1.23). The
removed instructions were mostly cheap ones: time fell ~2 % (x86) and ~1 % (Jetson)
for -4.6 % instructions.

What is left on the kernel side is our Rust intrinsics against dav1d's hand-scheduled
AVX2 asm: deblock kernel 2.68 / 1.89 (our shared byte-SIMD runs, 8 lines a vector),
self-guided 0.76 / 0.19 (dav1d fuses box sums, A/B and the neighbourhood in one
schedule; the 2026-11-13 packed trial reached -17 % on one stage), inverse transforms
~0.9 / 0.45 (scheduling, `av1-inverse-fixed-extent.md`), directional/edge intra ~1.5 /
~0.5, warp driver 0.41 / 0.14, deblock driver ~2.1 / ~1.8. Linking dav1d's x86 asm
(nasm via build.rs, as its NEON itx is linked through `global_asm!`) was estimated at
2.5-3M a frame and is held by the owner's decision (2026-11-19, ideas ledger). The
remaining Rust-level items each looked under ~0.1M a frame except the self-guided
fused schedule (at most 0.57).

## Deblocking in dav1d's lane layout (av1-dec-gap-why, 2026-11-19)

Question (Mark): the kernel gaps against dav1d are instruction counts, which
scheduling does not change, so why does our code execute more instructions?

**Experiment: literal translation.** dav1d 1.5.4 `lpf_h_sb_y_8bpc_avx2`
(luma vertical edges), preprocessed with `nasm -E` and translated by a script
into one intrinsic statement per asm instruction (ymm registers as variables,
its stack slots as an array; `~/nanocodec-data/work/av1-dec-gap-why/lit/`,
not landed), fed dav1d's inputs from our run lists. Frame MD5s identical.
Callgrind on `aom720_good4_1000k` (M instructions a frame, this pass only):
our runs kernel 0.885, the literal translation 0.780, dav1d's asm 0.767.
Both execute the same groups (28,527 16-wide, 11,493 8-wide, 3,577 4-wide);
per group the translation runs 836 / 456 / 222 instructions against dav1d's
740 / 393 / 209. Every extra instruction of the 16-wide group is register
allocation: 33 more stack stores and 30 more reloads than dav1d's own 41/41
stack slots (spills), 12 register copies (asm renames for free), 18 constant
broadcasts (dav1d folds 134 constants as memory operands; LLVM hoists them
into registers and then spills those). The arithmetic matched dav1d's to
within 1–3 instructions per mnemonic. So intrinsics reach the asm's count
within 2 % (9 % per group); our old kernel's gap was layout, not codegen.

**What our old kernels did differently.** Runs of one filter per call: an
edge line's 4-line units of different lengths or levels were separate calls,
8 or 16 lines a vector (half of each AVX2 byte vector empty), so the many
short runs of a libaom stream filled few lanes. On this pass that cost 15 %;
on the other three passes (luma horizontal edges, chroma both ways) ours was
1.80 M a frame against dav1d's 1.12.

**Landed: the AV1 passes in dav1d's lane layout**
(`nc-dsp/src/deblock/lanes.rs`, `lanes/kernel.rs`, `lpf_bytes/avx2_full.rs`):
32 lines a vector, each 4-line unit's `limit`/`blimit`/`thresh`/width in a
4-byte entry (one vector load per group, unpacked by `pshufb`), a group
branching on its widest unit with narrower units masked per lane, dav1d's
4/8/16-column transposes of 32 rows, running smoothing sums updated by byte
pair `pmaddubsw` and `pmulhrsw` rounding; luma and chroma differ in a
`LanePolicy` (8/14 taps, or 6). Callers fill `LoopFilterLanes`, an entry
table kept between passes and frames, which the kernel clears as it filters
(no per-pass reset): the AV1 decoder and encoder from their run lists
(`Dsp::av1_loop_filter_runs`, now one call per plane and direction in the
encoder too). Groups whose tile would leave the plane slice take the scalar
reference per unit; the decoder and encoder pass a view running on into the
border (`Plane::view_mut_to_end`) so the last group of a column stays
vectorised. AVX2 uses it; AVX-512 keeps its ICL grouped kernels until the two
are compared under SDE (callgrind cannot run AVX-512; the owner keeps that
tier); NEON and SIMD128 keep the eight-line kernels (no lane implementation
yet).

VP9 (same family: its 4/8 filters are AV1's, its wide filter 15 taps over
p7..q7, its narrow mask libvpx `filter4`'s on p3..q3) was run through the
same kernel with a VP9 policy, queued per superblock pass in VP9's edge order:
exact (VP9 conformance 305/305, preset identity), but on
`vp90-2-02-size-lf-1920x1080` its filter kernels cost the same as the packed
VP9 kernels (2.13 G instructions both; VP9 edges already come as long 8-line
runs) and queueing added 0.41 G: whole decode 18.04 G -> 18.46 G (+2.3 %).
Not kept (commit after e33fc3efd); the AV2 deblock is other arithmetic
(curvature decisions, asymmetric ramps) and `av2_decide` already batches a
chunk's segments one lane each.

Result (callgrind, profiling builds, AVX2, frame MD5s identical): AV1
`aom720_good4_1000k` whole decode 1301.6M -> 1287.8M (-1.06 %), the four
deblocking passes' kernel 2.68 -> 1.82 M a frame (dav1d's four `lpf_*`
functions 1.89). AV1 conformance 242/242, VP9 305/305, checkasm AVX2 and
AVX-512 (new `check_lane_filters`: decoder-shaped tilings, per-unit levels,
planes whose last group leaves the allocation), preset identity AV1 + VP9
162/162 streams (against the parent of the landing as well). Still spilled in the lane kernel: 0.17 M a frame of stack
moves (9 % of it), the lesson of the literal translation; constants as
memory operands and fewer live widened taps are the next levers.

## Lane layout on the other ISA tiers (av1-lpf-tiers, 2026-11-19)

The AVX2 lane kernels (above) were tried on AVX-512 and NEON. Neither is
kept: every variant was exact (frame MD5s, checkasm `check_lane_filters`,
AV1 conformance 242/242 with the tier forced), none was faster where it
runs. Streams: `aom720_good4_1000k` and `svt720_p8_1000k`
(`~/nanocodec-data/work/av1-dec-vs-dav1d/streams/`), whole decode.

| Tier, variant | instructions (aom720 / svt720) | time |
|---|---|---|
| AVX-512 ICL grouped kernels (kept) | 1186.8 M / 2952.5 M | |
| AVX-512, lane kernels at 64 lines (zmm) | 1227.9 M (+3.5 %) | |
| AVX-512, AVX2 lane kernels compiled with AVX-512 enabled (32 lines, 32 registers) | 1180.5 M / 2951.8 M | Zen 5 +1.0 % / +0.7 % |
| AVX-512, 32 lines + `vpternlogd` selects, `vpcmpub` masks, GFNI shifts | 1179.1 M (−0.64 %) / 2951.3 M (−0.04 %) | Zen 5 +0.3 % / +0.6 % (9 rounds), +1.0 % / +0.9 % (12 rounds) |
| dav1d 1.5.4 avx512icl (whole decoder) | 709.9 M / 2022.7 M | |
| NEON runs kernels (kept) | 1.3596 G / 3.2251 G | 0.6375 G / 1.5724 G cycles |
| NEON lane kernels, 16 lines | +0.40 % / +0.07 % | +1.47 % / +0.51 % cycles |

Instructions: Ice Lake build box (`perf stat -e instructions:u`, exact run
to run); Jetson `jperf.py` (5 rounds). Zen 5 time: c8a.large, CPU 1,
median over rounds of the per-round ratio of the minimum of 3 runs.

- **64 lines a vector** lost twice: the 16-vector `p`/`q` tiles and
  transposes were compiled as loops over stack arrays with a `memcpy` of
  the tile (the 32-line code is fully unrolled), and a group takes the
  filter of its widest unit over 64 lines instead of 32.
- **32 lines with AVX-512 instructions** saves instructions on Ice Lake but
  is slower on Zen 5 in both sessions; the grouped kernels it would replace
  already cost about what dav1d's avx512icl functions do (perf samples:
  ours 7.6 % of 1186.8 M, dav1d's `lpf_*` 7.6 % of 709.9 M).
- **NEON**: the lane kernel costs what the sixteen-line runs kernel costs
  (pcsample: 9.90 % against 9.77 % of decode); filling the entry table from
  the run list adds 1.1 %. The code is on branch `av1-lpf-neon-experiment`
  (`lpf_bytes/neon_full.rs`: `uabd`, `bsl`, `uaddl`/`usubl` pairs,
  `sqrshrun` rounding narrows, zip transposes).
- **SIMD128** was not tried: its runs kernels are sixteen-line, as NEON's.
- **Entries straight from the edge walk** (landed 2026-11-20): on a lane
  pass (`Dsp::av1_lane_pass`: the ISA has lane kernels, the plane is whole
  units) the decoder's `PlanePass` writes each finished run into the
  entry table (`LoopFilterLanes::set_av1`) instead of a run list for
  `fill_av1` to convert; a const-generic `DIRECT` instance, so the runs
  path compiles unchanged. Writing every segment as it is found (no run
  merging) was worse: AVX2 +0.21 %, and the runs path +0.55 % from the
  extra branch. Landed form, whole decode instructions (aom720 / svt720):
  AVX2 1251.9 M → 1241.5 M (−0.83 %) / 3064.6 M → 3060.0 M (−0.15 %);
  AVX-512 (runs path) +0.03 % / +0.01 %. NEON lanes with it: −0.31 % /
  −0.07 % instructions, still +1.52 % / +0.80 % Jetson cycles, so NEON
  keeps its runs kernels. The encoder's loop filter
  (`nc-av1/src/loopfilter.rs`) still hands over runs.

## Self-guided, filter intra and directional against dav1d (av1-dec-lit2, 2026-11-20)

The deblocking method (dav1d's layout, translated by hand into intrinsics)
applied to the next kernels. Stream `aom720_good4_1000k`, 40 frames;
callgrind on our profiling build (AVX2); dav1d 1.5.4 (`--cpumask avx2`,
one thread) under callgrind with its unnamed asm addresses mapped to the
enclosing `nm` symbol (`perf report` splits them at local labels, which is
why the earlier rough perf numbers disagreed). Whole decode at the start:
ours 1258.99 M, dav1d 908.66 M.

Gap per kernel (M instructions a frame, ours / dav1d):

| Kernel | ours | dav1d | gap |
|---|---|---|---|
| Self-guided (box sums, A/B, neighbourhoods, blend) | 0.756 | 0.186 (`sgr_filter_mix`) | 0.57 |
| Wiener | 0.645 | 0.516 | 0.13 (skipped) |
| Inverse transforms (`av1_inverse_add` inclusive) | 1.121 | 0.504 (all `inv_txfm_add_*` + internals) | 0.62 |
| Directional, rectangular blocks (zones 1–3, edge prep) | ~0.50 | 0.085 (`ipred_z1/z2/z3`, all shapes) | ~0.42 |
| Directional, squares (`predict_angle`) | 0.127 | (in the above) | |
| Edge read (`BlockEdges::read` inclusive) | 0.609 | 0.211 (`prepare_intra_edges`) | 0.40 |
| Filter intra patches | 0.313 | 0.043 (`ipred_filter`) | 0.27 |
| DC / smooth / Paeth / CfL | ~0.31 | ~0.06 | ~0.25 |

Of the rectangular directional cost, the upsampled small blocks
(`w + h ≤ 16`) ran sample by sample: `zone2_samples` 0.150, `zone3_samples`
0.076, `zone1_samples` 0.045 (measured with those functions kept out of
line).

**Landed** (frame MD5s identical; AV1 conformance 242/242 with
`NC_DSP_ISA=avx2`; checkasm AVX2 and AVX-512; preset identity AV1 81/81;
0 outlined SIMD functions; clippy x86, aarch64, wasm32):

| Commit | Change | Whole decode | Kernel |
|---|---|---|---|
| 34d2fcc72 | Self-guided: `av1_restoration/sgr_avx2.rs`, a complete-stripe AVX2 kernel porting `sgr_filter_{5x5,3x3,mix}_8bpc` (16 columns a row pass, running vertical sums, `x \| B << 12` packed, 565 and 222 + 343 packed neighbourhoods, projection on the difference) | 1258.99 → 1237.30 M (−1.72 %) | 0.756 → 0.223 (dav1d 0.186) |
| 735a2d21c | Filter intra: AVX2 patches by byte-pair `pmaddubsw` (`FILTER_XMM`, `FILTER_TAP_PAIRS`) | 1237.30 → 1229.05 M (−0.67 %) | 0.313 → 0.107 (dav1d 0.043) |

The self-guided stripe is a `Kernels::sgr_stripe` entry beside
`wiener_stripe`; the row kernels stay for the other tiers and high bit
depth. AVX-512 sets it to `None` (its sixteen-lane rows) until measured;
NEON and SIMD128 keep the row kernels (ideas ledger: held). What is left
of the self-guided gap (0.037) was not examined.

**Rejected:** the upsampled zones through the shared run kernel (an
upsampled line's pairs are the even outputs of a full run, so one run per
row or column and a pick of every other output, replacing the
sample-by-sample paths): exact (frame MD5s, zone tests extended to
upsampled lines), but whole decode 1229.05 → 1233.87 M with the run
inlined, 1230.92 M (+0.15 %) with the upsampled run out of line: rows of
at most 8 outputs cost more in call, scratch and pick than the scalar
loop saved (0.169 M for 1097 runs). A gain here needs dav1d's dedicated
`ipred_z1/z2/z3` (whole small blocks in registers), not per-row runs.

Next, by gap: inverse transforms (0.62, spread over every size: the
16x16 instance 0.355 for 208 calls, the dispatch 0.134 self), directional
rectangles (zone 2 dominant; dav1d's `ipred_z2` gathers the left edge with
`pshufb`), edge reading (dav1d reads only the edges each mode uses; ours
reads `2w` above and `2h` left for every mode, plus 0.12 of memcpy/memset).

## Edge reading and inverse transforms against dav1d (av1-dec-lit3, 2026-11-20)

Stream `aom720_good4_1000k`, callgrind on the profiling build (AVX2),
dav1d 1.5.4 mapped to `nm` symbols (its `*_internal_8bpc_avx2` functions
are `T` symbols, so the per-size internals map by name). Whole decode at
the start 1229.05 M, dav1d 908.67 M. Kit: `~/nanocodec-data/work/av1-dec-lit3/`
(`mnem.py`: per-mnemonic cost of one function from a `--dump-instr`
callgrind file and `objdump`; `annot.py`: the annotated disassembly).

**Landed** (frame MD5s identical; checkasm AVX2 and AVX-512, with the new
`check_av1_edge_needs`; AV1 conformance 242/242 with `NC_DSP_ISA=avx2`;
0 outlined SIMD functions; clippy x86, aarch64, wasm32; preset identity
306/306 streams, every codec, against the parent):

| Commit | Change | Kernel (M instr/frame) |
|---|---|---|
| edges | `EdgeNeeds::of(kind)` + `BlockEdges::read_into`: only the samples a prediction reads (dav1d `prepare_intra_edges`), in place in a decoder-owned `BlockEdges` (no zeroing, no 272-byte return copy), direct indexing of the view's data | read inclusive 0.609 -> 0.481 (dav1d 0.211) |
| inverse | ADST8/16 rotations written out (the angle loop ran with runtime weights and `half_btf` weight tests); 8x8 and 16x16 whole-block in registers (one row batch, register transpose with `join_groups` = `vperm2i128`, one column batch); `Av1TxSize::index` by table (was a search, per block); `fits` inlined; shared constant add straight-line per width | `av1_inverse_add` inclusive 1.121 -> 0.942 (dav1d 0.504); 16x16 0.355 -> 0.258, DC 0.064 -> 0.032 |

Whole decode 1229.05 M -> 1218.69 M (-0.84 %).

Findings:

- Reading fewer edge samples alone was worth 0.57 M of the whole decode
  (blocks average ~9 left samples): the cost was per call (~300
  straight-line instructions of view and bounds checks, a zeroed 256-byte
  array, the struct returned by `memcpy`), not per sample. What is left
  (0.43 self, ~340 instructions a call) is still mostly that.
- The edge reader is AV1's only: AV2 already reads per mode
  (`nc-av2/src/intra_edges.rs` `Needs`), VP9 reads the side and the 4x4
  above-right only.
- Inverse transforms per size now (ours / dav1d, M instr/frame): 16x16
  0.258 / ~0.23 (idct+iadst internals and entries), 32x32 0.116, 64x64
  0.063 (dav1d 32/64 together ~0.13), 8x8 0.108 / ~0.04, the dispatch
  (`av1_inverse_add_i16` self) 0.140 / small. The 16x16 is now arithmetic
  (pmaddwd/paddd/psrad/packssdw rotations as dav1d's `ITX_MULSUB_2W`) plus
  12 % stack moves; the 8x8 still pays the L1 guard of both passes, eight
  spills across the runtime kind match (dav1d has one function per type
  pair) and a bounds check per destination row. A per-kind monomorphised
  table (dav1d's layout) is the next lever for the small sizes.
- Rejected: per-column `chunks_exact` loads and per-row `chunks_mut`
  stores in the drivers (to drop bounds checks): 8x8 +4 %, 16x16 +1 %.

Follow-ups the same day:

- **Rejected: one function per transform type for the small sizes**
  (dav1d's `inv_txfm_add_<type>_<size>` layout: the decoder's 16-bit
  table `[size][type]` with const-type instances for 4x4 to 16x8, 4x16 and
  16x4). Exact, but whole decode only 1218.67 -> 1217.65 M (-0.08 %;
  inverse 0.942 -> 0.915) for +767 KB of `.text` (+3.3 %): each of the
  128 instances inlines the whole driver, where dav1d's share their 1-D
  internals by `call`. A version worth retrying would monomorphise only
  the 1-D kernel calls, not the driver. Diff:
  `~/nanocodec-data/work/av1-dec-lit3/typed-table.diff`.
- **Landed:** the dav1d-NEON direct-table lookup compiled on AArch64 only
  (it ran for every block elsewhere): dispatch self 0.140 -> 0.115.
- **Not started: small non-square directional as whole-block kernels.**
  The rectangular directional and upsampled paths are 0.496 M/frame self
  inside `Dsp::av1_intra_predict_block`, mostly the sample-by-sample
  `Line::interpolate` (bounds-checked `at`). For upsampled zone 1 / 3 a
  row is `pmaddubsw` of 16 contiguous line bytes against `(32 - s, s)`
  pairs when the line is padded past `max_base` with its last sample (no
  clamp); zone 2 needs dav1d's `pshufb` left-edge gather (`ipred_z2`).
  Also `tile::intra::region` costs 0.101 (82 instructions a block to build
  the destination view).

## Directional blocks, plane windows and CfL against dav1d (av1-dec-lit4, 2026-11-20)

Stream `aom720_good4_1000k`, 40 frames, callgrind on the profiling build
(`NC_DSP_ISA=avx2`). Whole decode at the start 1217.64 M (dav1d 908.67 M).
Kit: `~/nanocodec-data/work/av1-dec-lit4/` (`try.sh`, `all.sh`, `verify.sh`,
the lit3 analysis scripts; `fnlines2.py` takes `SRC=` for the tree).

**Landed** (frame MD5s identical; checkasm AVX2 and AVX-512; AV1
conformance 242/242 with `NC_DSP_ISA=avx2`; 0 outlined SIMD; clippy x86,
aarch64, wasm32; preset identity against the parent):

| Change | Whole decode | Kernel (M instr/frame) |
|---|---|---|
| Whole-block directional (`av1_intra/zones_avx2.rs`, dav1d `ipred_z1/z2/z3`) | 1217.64 -> 1207.11 M (-0.86 %) | `av1_intra_predict_block` self 0.496 -> 0.204, kernel 0.060 (217 calls) |
| Plane windows built without re-validation (`Plane::region{,_mut}` -> `from_validated`) | 1207.11 -> 1199.69 M (-0.61 %) | AV1 intra `region` 0.101 -> inlined; every `region_mut` caller gains |
| CfL 4:2:0 luma sums by lane pair sums; `PlaneViewMut::fill` constant-width rows | 1199.69 -> 1196.82 M (-0.24 %) | `cfl_u8` 0.064 -> 0.037; predict_block self 0.204 -> 0.143 (DC fill) |

Follow-ups the same day (base moved to 2011219af underneath; the h4 -> h5
difference matches the two kernels' own drop, 0.078 M/frame):

| Change | Whole decode | Kernel (M instr/frame) |
|---|---|---|
| No `memset` for an empty edge tail in `read_into`; filter intra rows by `PlaneViewMut::copy_from_rows` (const widths inline) | 1196.82 -> 1193.68 M (-0.26 %) | `read_into` inclusive 0.453 -> 0.397; filter intra block 0.190 -> 0.168 |
| Smooth: one inlined copy per mode (square AVX2 and rectangular lanes) | 1193.68 -> 1193.13 M (-0.05 %) | square 0.074 -> 0.065, rectangular 0.047 -> 0.042 |

Whole decode 1217.64 -> 1193.13 M (-2.01 %) over the session.

How the directional kernel works: after the scalar edge preparation
(filter, upsampling) a `ZoneBlock` (the lines from index `-margin`, the
zone's `dx`/`dy`, upsampling and `max_base`) goes whole to
`zones_avx2::zones` when the block is at most 16x16 and its lines fit 32
samples. Each 16-bit lane computes its sample's edge index and weight, the
pair is gathered by `pshufb` from the line held in two registers, one
`pmaddubsw` + `pmulhrsw` blends: zone 1/3 clamp the index at `max_base`
(the line repeats that sample once past it), zone 3 swaps row and column
in the lanes (no transpose), zone 2 gathers both lines and blends per lane.
Upsampled lines are just indices two apart, so one path serves both
resolutions. `ZoneBlock::predict` is the scalar reference (it replaced the
per-sample zone functions; the run paths remain for larger blocks and for
ISAs without the kernel). The per-width monomorphisation mattered: with a
run-time width the kernel was 0.104 (a `memcpy` per row, `div`s), 0.060
with const widths and direct 4/8/16-byte stores.

Not done / next:

- NEON and SIMD128 have no zone kernel yet (`zones_u8: None`: runs and
  the scalar reference as before). NEON's `tbl` on two registers is the
  32-byte gather; held in the ideas ledger.
- Directional is still above dav1d: edge filter `filter_edge` 0.082 (281
  calls) and `upsample` 0.050 (163 calls) are scalar; `line()` zeroes a
  145-sample array per line.
- `BlockEdges::read_into` 0.402 self (dav1d `prepare_intra_edges` 0.211).
- 4x4 smooth runs the scalar code (`smooth_paeth`'s `narrow` case).
- AV2's directional predictor is square-only with the edge filter and
  upsampling off (luma 4-tap), so the zone kernel does not apply there;
  VVC's rectangular chroma angular (2-tap) could use the same gather.

## NEON tiers of the 2026-11-20 kernels, and the Jetson gap to dav1d (av1-dec-neon, 2026-11-20)

Jetson Orin Nano (Cortex-A78AE, core 3, `jetson-timed.sh`). Streams
`aom720_good4_1000k` and `svt720_p8_1000k`
(`~/nanocodec-data/work/av1-dec-vs-dav1d/streams/`); profiles by
`pcsample.py` over the aom stream repeated ten times (`ivfrep.py`, 400
frames: ~11k samples), ours and dav1d 1.5.4 (`--threads 1`) alike. Kit:
`~/nanocodec-data/work/av1-dec-neon/` (`jsync.sh` syncs the worktree to
the board's tree `~/nanocodec-data/work/av1-dec-neon/src`, `jprof.sh`,
`jpair.py`: interleaved paired rounds, order alternating, min and median
of per-round ratios; `dav1dwrap.sh`; `group.py` sums a profile by area).
The board has 7.6 GB: a fat-LTO `--profile profiling` link (debug info)
was killed by the OOM killer twice; the release build keeps its symbols
(`strip = debuginfo`), enough for `pcsample`.

**Shares before porting** (percent of our Jetson decode, head 6760c5590):
self-guided 1.64 (`box_ab3/5` 0.78: a `vdivq_f32` per column; dav1d's
`sgr_*` 1.32 of its own time); directional 1.76 (predict_block 0.73,
predict_angle 0.37, whole_block 0.22, filter_edge 0.21, upsample 0.11, run
0.12); filter intra 0.37 (dav1d `ipred_filter` 0.32 of its time, about 0.26
of ours: gap ~0.1, skipped: our NEON patch is already dav1d's `mla` by
element form); CfL 0.05 (its lane pair sums, c0c6ba429, are shared code
that NEON already runs). Whole decode, cycles: dav1d 0.824x ours (aom),
0.861x (svt).

**Landed** (each frame-MD5 identical on the Jetson with `NC_DSP_ISA=neon`
and on x86 with AVX2, Jetson == x86; AV1 conformance 242/242 with NEON
forced on the Jetson; checkasm on the Jetson; 0 outlined SIMD in the
Jetson CLI and checkasm; clippy x86, aarch64, wasm32). Jetson, 7 paired
rounds:

| Change | aom720 instr | aom720 cycles (min / paired median, rounds < 0) | svt720 |
|---|---|---|---|
| NEON whole-block directional (`av1_intra/zones_neon.rs`: `zones_avx2`'s layout, 16 samples a step in two 8-lane registers, `tbl` on a two-register table, `umull`/`umlal` + `rshrn`) | -0.69 % | -0.57 % / -0.68 % (7/7) | instr -0.04 %, cycles -0.04 % / -0.32 % |
| Self-guided stripe on NEON: the AVX2 stripe's schedule moved to `av1_restoration/sgr_stripe.rs` (generic over `StripeLanes`), AVX2 (`sgr_avx2.rs`) and NEON (`sgr_neon.rs`: `ext` taps, `uaddl`/`uaddw` sums, `umull` squares, `x` from a 256-byte table by `tbl`/`tbx` after a saturating `z`, as dav1d's arm64 `sgr_box5_vert`, no division) supply the arithmetic | -1.81 % | -0.75 % / -0.55 % (7/7) | instr 0.00 % (no self-guided units), cycles +0.23 % / -0.13 % (noise) |

On x86 the AVX2 stripe behind the shared schedule executes the same
instructions (callgrind, profiling build: aom720 1,193,128,308 ->
1,193,128,579; svt720 3,064,814,953 -> 3,064,806,699), frame MD5s
identical.

Not done here: SIMD128 could take the shared stripe schedule with its own
`StripeLanes` (NEON's form maps onto `i8x16_swizzle` for the table);
AVX-512 still sets `sgr_stripe: None` (16-lane rows) and could run the
AVX2 lanes; the zone kernel on SIMD128 (`i8x16_swizzle` on two halves).

**What is left against dav1d on the Jetson** (after both landings; aom720
x10 profiles, ours 14.5k samples, dav1d 14.2k; dav1d's shares scaled by
its cycles, 0.835 of ours; `group.py`'s areas, so where the two decoders
split work differently the area sums are what compare). Gap in percent of
our decode cycles, largest first:

1. **Block parsing, symbols, coefficients, MV stack: +5.8** (ours 27.6,
   dav1d 21.8). Ours: `inter_modes` 5.49, coefficient `read` 5.03,
   `partition` 3.99, MV stack and temporal projection 6.7; dav1d's
   `decode_b` 4.16 + msac 7.2 + `refmvs`/tmvs ~11. The block-parsing
   agent's area (above, 2026-11-19).
2. **`memcpy`/`memset`: +3.6** (ours 5.08, dav1d 1.72 of its time). By
   caller: `CdefSource::fill_rows_to` 1.12, `Av1LoopRestoration::apply`
   0.59, `finish_reference` 0.56, output YUV writing 0.52 (harness: our
   CLI writes to `/dev/null`, dav1d's null muxer writes nothing),
   `put_narrow` 0.23. dav1d keeps CDEF and LR edges in small line
   buffers instead of copying rows.
3. **Motion compensation: +3.1** (ours 20.5 with the block copies, the
   compound averages and masks; dav1d 17.4). dav1d's `put_8tap` and
   `prep_8tap` dotprod alone are 12.8 of its time; ours spreads over the
   `both_rows`/`prep`/`put` instances and `block_copy` (`prep_unbiased`,
   `copy_width`, ~2.2).
4. **Warp: +2.3** (ours 6.49: `warp8x8` 4.79, `av1_warp` 0.73,
   `warp_samples` 0.64; dav1d 4.17: `warp_affine_8x8` + `warp_filter_horz`).
5. **Inverse transforms: +1.3** (ours 4.03, dav1d 2.76), then **Wiener:
   +1.0** (ours 4.17, dav1d 3.15: NEON has no `wiener_stripe`, AVX2 has
   one; the next AVX2-only gap of this kind) and deblocking +0.5.

CDEF is ahead of dav1d's (ours 12.8, dav1d 16.2 scaled), as is intra
after the zone kernel (+0.5 left) and the self-guided filter (+0.04).

### Follow-up: the next Jetson gaps (av1-dec-neon, 2026-11-20, later)

Coordinator's list, biggest cheap ones first, each measured on the Jetson
(7 paired rounds) before landing:

- **Wiener on NEON, landed (5358ab606).** The AVX2 Wiener stripe's
  schedule moved to `av1_restoration/wiener_stripe.rs` (generic over
  `WienerLanes`, as `sgr_stripe.rs`); NEON gets the stripe (it had none:
  a function-pointer call and ring modulo per row, always seven taps) and
  five-tap row forms. aom720 instructions -1.26 %, cycles -0.71 % /
  -0.75 % (7/7); svt720 -1.63 %, -0.98 % / -1.09 % (7/7). Wiener 4.17 ->
  3.56 % of Jetson decode (dav1d 3.17 scaled). x86 callgrind +0.019 % /
  +0.023 % (5 k instructions a frame of pointer arithmetic in the
  inlined generic stripe), accepted for one schedule.
- **Border fills as inline stores, rejected.** `finish_reference`'s libc
  time (0.56 %) looked like a `memset` call per border row (two per row of
  every plane). Fixed 16-sample stores (a `black_box` pattern: LLVM turns
  a loop storing a known splat back into `memset`) were exact but flat:
  aom720 cycles -0.16 % / -0.04 %, svt720 +0.13 % / +0.05 %, instructions
  +0.07 / +0.11 %. The cost is the bytes (64 border rows above and below
  every plane), not the calls.
- **Not cheap, not done:** the CDEF line buffer (`fill_rows_to`, 1.12 %)
  and the loop-restoration stripe window (`apply`, 0.59 %) each copy about
  one byte per filtered sample by design (module docs of `cdef/band.rs`
  and `av1_restoration/mod.rs`); removing them is dav1d's design of saved
  edge rows and columns with kernels reading the picture, a restructure of
  both drivers and their kernels. A smaller reference border
  (`RECON_BORDER` 64) would cut `finish_reference`'s copies but sends more
  blocks to the edge path; unmeasured.
- **MC block copies: no gap.** Ours `copy_width` 1.95 % + `prep_unbiased`
  1.22 % against dav1d's `put_neon` + `prep_neon` 2.94 % scaled (+0.2):
  under the 0.3 % bar. (Averages +0.3, masks +0.35 likewise small.)

Top 5 after these landings (dav1d's shares scaled by 0.841, its cycles
over ours on aom720; percent of our decode):

1. Block parsing, symbols, coefficients, MV stack: +5.4 (27.3 / 21.9).
2. Motion compensation including copies, averages and masks: +3.6
   (21.1 / 17.5); spread over many small instances, none above ~1.5 %.
3. `memcpy`/`memset`: +3.4 (4.9 / 1.45); the CDEF and LR copies above,
   `finish_reference`, and 0.5 of output writing that dav1d's null muxer
   does not do.
4. Warp: +2.2 (6.4 / 4.2; `warp8x8` 4.9 alone).
5. Inverse transforms: +1.2 (4.0 / 2.8), then deblocking +0.6, intra +0.5,
   Wiener +0.4. CDEF stays ahead (-3.2), self-guided level.

## Main profile complete (2026-11-27, 1be2a18b5)

`subset.rs` no longer rejects any frame tool; it only maps the header onto
the block layer's `FrameParameters`. Added in one landing:

- **Quantizer matrices** (§7.12.3): `FrameParameters::qm` (per-plane
  level, `None` when all flat); `residual.rs::quantizer_matrix` picks the
  table, `coefficients::read` applies it to 2-D types only (`< IDTX`) with
  `read_signs::<_, WEIGHTED>` (every weighted coefficient takes the 24-bit
  wrap and clamp; the unweighted fast path is unchanged). Tables and the
  weighting are shared with AV2 in `nc_dsp::quantizer_matrix` (dav2d's set
  equals dav1d's AV1 tables for all 420 AV1 shapes).
- **Delta LF** (§5.11.13): `read_delta_lf` beside `read_delta_qindex`,
  `DeltaLF` reset per tile; `block_levels` computes a block's levels when a
  delta is nonzero, else the per-segment `LevelTable`.
- **Segment features** (§5.9.14): `Segments` keeps the whole feature table;
  `SegIdPreSkip` ids are read before `skip`; `ForcedSyntax` (reference,
  skip, global motion) infers skip mode, skip, `is_inter`, the reference and
  `GLOBALMV`; per-segment loop filter offsets go into `LevelTable`.
- **Lossless segments**: `block_lossless` / `block_tx_types_coded` per
  block (`LosslessArray`, `get_qindex(1, ..) > 0`).
- **Odd sizes**: only `Picture::replicate_beyond` needed `(w + 1) >> 1`
  chroma; everything else already worked on the 8-aligned coded size.
- **Switch frames** map to inter frames; the level 6.3 guard moved from the
  sequence maximum to each frame's size (SVT-AV1 writes 65536x65536 maxima
  with `--sframe-dist`).

Tests: libaom vectors 242/242; `tools/dev/av1_conformance_supplement.sh`
(28 aomenc / svc_encoder_rtc ROI / SVT-AV1 streams, kept only where aomdec
== dav1d; main's decoder refused 16 of them) 28/28 against aomdec;
`tools/dev/av1_argon.py` runs the AOM Argon streams (fetched from the
published zip by range requests, Annex B rewritten as IVF, compared with
aomdec on the same file): 790/889 at d489618bb (record:
`docs/results/conformance-2026-11-27-av1/`). Follow-up fix d489618bb:
`Picture` allocates odd sizes again (124deac4b had made film-grain and
layer outputs of odd-size frames fail) and `MAX_OBUS` is 65536.

**Resolved** (next section): 61 Argon streams decoded but differed from aomdec
(`argon.json` in the record lists them). Locating a difference: rewrite the
stream as IVF (`av1_argon.py`'s functions), write aomdec's frames one file
each (`aomdec --i420 -o f_%w_%h_%4.yuv`) and compare our decode frame by
frame. Examined: test3359 (17x1152 10-bit, 20
samples in columns 14-15), test1583 (140x836, columns 135-139 and chroma
column 67), test9482, test8010 (right edge, widths not multiples of 8);
test5274, test7374, test7568, test1717, test4208, test42 (interior). One
hypothesis tested and dropped: deblocking every 4x4 unit that straddles
the frame's bottom/right edge whole (§7.14.2 `onScreen`) changed none of
them. 38 Argon streams exceed the level 6.3 picture-size bound
(`sequence.rs::check_frame_size`, now per frame). Not covered by the
supplementary streams: `delta_lf_multi` (libaom never sets it) and lossless
segments in lossy frames (no encoder here makes one); Argon covers both.

## Argon profile 0 complete: 889/889 (2026-11-27)

The 61 Argon streams that decoded to the wrong output had two causes, both
in paths our encoder never codes and the libaom vectors never reach; the 38
refused ones are decoded with an explicit option. Every stream was identical
in the scalar and AVX2 tiers (`NC_DSP_ISA=scalar`), so no kernel was at
fault.

- **Lossless chroma in the loop filter (22 of the 43 smaller streams).** §5.11.34 `residual`
  codes a lossless block's chroma as TX_4X4 and stores that in
  `LoopfilterTxSizes`, which §7.14.3 reads; the edge map recorded
  `get_tx_size`'s chroma size. Lossless segments in lossy frames hit it.
  `EdgeMap::block` takes the block's chroma transform
  (`FrameDecoder::recorded_chroma_tx`).
- **Intra block copy past the frame edge (the other 21; the 18 streams
  with over 20 MB of output were only checked with both fixes).** A DV may point into the 8x8 units beyond the right or
  bottom edge (MiCols/MiRows round up to 8). Their samples are decoded and
  libaom (`extend_mc_border` skips intrabc) and dav1d (`mc` bounds intrabc by
  the 8-aligned `bw`/`bh`) read them; we clamped at the last visible column.
  `intrabc.rs::decoded_size` bounds the copy and window by the coded size.
  This was the "right edge of a width not a multiple of 8" lead; the rest
  were later blocks copying from such samples.
- **`--unbounded 1`** (`Decoder::set_size_limit(false)`): the level 6.3
  size check moved from header parsing to the core and can be lifted for
  trusted conformance input; the default still refuses.

How the causes were found (reusable): dav1d matches aomdec on most Argon
streams and has `--inloopfilters none|deblock|cdef|restoration`; a local
patch with the same switches in our decoder (env checks in
`FrameDecoder::deblock_until`, `cdef`, and the LR call in `mod.rs`, not
landed) shows which stage first diverges. Deblock-only divergence pointed
at the edge map; streams still differing with every filter off were all
intrabc + palette frames (`aom-inspect -A` lists the tools per block; its
JSON arrays are indexed [column][row]).

Record: `docs/results/conformance-2026-11-27-av1/` (Argon 889/889, libaom
242/242, supplementary 28/28). The nightly verifier now runs Argon
(`conformance-av1-argon` in `tools/ci/nightly_checks.sh`; under 10 minutes).
Not run: profile 0 large-scale-tile (exception), error and stress sets, and
the profile 1/2 sets (High/Professional not supported).

## Argon profiles 0-2, stress and error sets: 3343/3343 (2026-11-27, ec8cd468b)

All 18 Argon sets except large scale tile pass, with no decoder change after
the profile 0 fixes: core, core special, not-Annex-B, not-Annex-B special
and stress of profiles 0, 1 and 2 (3008 streams) match `aomdec --rawvideo`;
the 335 invalid streams of the three error sets end without a panic,
signal or timeout.

- Reference: `--i420` refuses 4:2:2/4:4:4 and streams whose sequences
  switch format (e.g. profile2 test17359: 4:2:2, monochrome and 4:4:4
  frames), so av1_argon.py uses `--rawvideo`, and our CLI writes the same
  form with `--monochrome-chroma 0` (monochrome as luma only; the default
  keeps mid-grey chroma, the libaom-vector and runner form).
- Error sets: what our decoder reports (about 140 decode to the end, the
  rest stop with a malformed-bitstream or missing-reference error) is not
  compared with aomdec.
- Cost: the default sets (all but stress) fetch 2.3 GB and decode in 123 s
  at 24 jobs; the nightly runs them. The stress sets (`--stress`, 3.6 GB of
  streams, 0.9 TB of output hashed) take about 14 minutes more and the
  full fetch 15.5 minutes on a fresh box, so they run on demand only.
