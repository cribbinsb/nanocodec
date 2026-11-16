# VVC decoder: coverage on foreign 8-bit streams

Owner direction (2026-11-15): the VVC decoder is to be a compliant Main 10
profile decoder except for 10-bit (8-bit 4:2:0 and 4:0:0 only). The nine
official 8-bit conformance streams do not show that: most tools are exercised
only by the 10-bit vectors. This note records what is measured on 8-bit streams
that use the whole tool set, and what is still missing. **No "compliant" claim
until every row below passes.**

Worktree `~/nanocodec-data/worktrees/vvc-dec3`, branch `feature/vvc-dec3`,
target `~/nanocodec-data/targets/vvc-dec3` (the steps before: `vvc-dec2`).

## Official suite (Main 10, all depths)

`python3 -I tools/ci/conformance.py --suite vvc-v1 --bin $BIN` runs the
shared conformance harness over `tools/ci/vvc_conformance_v1.json`: the 226
first-edition (FDIS_r1) streams of the Main 10 and Main 10 Still Picture
profiles in 4:2:0 or 4:0:0 (9 of them 8-bit, 217 10-bit), with per-picture
MD5s from the VTM 24.0 decoder (`tools/dev/conformance_manifest.py --suite
vvc-v1 --profiles "Main 10,Main 10 Still Picture"`; the probe is ffprobe's
SPS parser). The VTM output agrees with the zips' official MD5 for 225 of
them; `STILL_B_1` differs (not yet looked at). VTM exits 1 on `GDR_D_1`
(its picture-hash SEI after a GDR start) but its output is recorded; it
fails `HRD_B_2` outright and `VPS_C_2` has no probe result, so both are left
out. Multilayer, 4:2:2 and 4:4:4 streams are outside Main 10.

Result 2026-11-15: **9 of 226** (the 8-bit streams); 214 are rejected as
10-bit, two for a NAL unit type, one for an 8K picture width.

Result 2026-11-16 (Main 10 general path, `feature/vvc10-dec`): **218 of
226** (8-bit 9/9, 10-bit 209/217).

Result 2026-11-16 with reference picture resampling (`feature/vvc-rpr`,
on top of the long-term reference fix ab82ff681): **224 of 226** (8-bit
9/9, 10-bit 215/217): `RPR_A_4`, `RPR_B_3`, `RPR_C_3` and `RPR_D_1` now
pass. Remaining, by cause:

| Cause | Streams |
| --- | --- |
| Field output: VTM writes each field pair interleaved into one frame; we output the fields as decoded (the fields themselves match) | `FIELD_A_4`, `FIELD_B_2` |

Parked 2026-11-16 (machine overloaded, RPR first): `feature/vvc10-ltrp`
at a4deda075 decodes `LTRP_A_3` and `QUANT_E_1` MD5-exact against VTM
(checked by stream with the debug build); clippy clean, nc-vvc tests
121/121, foreign corpus 136/136, official 8-bit 9/9, landing conformance
VVC 21/21; callgrind against a337dd9fb: our own stream +0.01 %,
`vvenc-ra-medium` +0.40 %, `vtm-ctc-ldb` −0.56 %. Landed as ab82ff681 (220/226 at that
head).
- Long-term entries resolve in `decoder_dpb.rs` (`References::entries`:
  POC with the MSB cycle, else by LSBs, §8.3.2); `SliceHeader::long_term`
  marks them; TMVP takes a long-term reference only from a long-term
  collocated one, unscaled (`temporal.rs`, the motion field keeps each
  slice's long-term flags); MMVD mirrors instead of scaling
  (`motion_refine.rs`); DMVR and BDOF are off; `NoBackwardPredFlag` comes
  from the resolved POCs (`parse_filtered` takes it).
- `IsCuChromaQpOffsetCoded` is one variable except in an I slice's dual
  tree (`quant_groups.rs` `offset_tree`; VTM shares its `CUCtx` with a
  local chroma tree). Found by comparing CABAC bins with the tracing VTM:
  VTM's context id 355 is `JointCbCrFlag[1]` (ids in
  `Contexts.cpp` order), where we read the offset flag again.

Fixed on the way (not 10-bit specific, missed by the 8-bit corpus): the
residual coding context-bin budget of SBT/MTS zero-out blocks, the
deblocking strength of SBT edges inside affine CUs off the 8-sample grid,
GDR and CRA sequence starts (generated references, withheld output, RASL
pictures skipped), end of sequence NAL units, non-output pictures,
pictures mixing IRAP and other NAL unit types, VPS NAL units, and a NAL
unit ending in `00 00 03` (nc-common).


`tools/dev/vvc_foreign_corpus.py build` encodes short 8-bit 4:2:0 clips
(640x360 and 1280x720, 3 to 33 pictures; `bodycam_bc1`, `pan_jaad_0117`,
`crowd_mot17_09` from the cached clips, every stream below half its source
bitrate) into `~/nanocodec-data/work/vvc-foreign/streams`:

- VTM 24.0 with the four CTC configurations at `InternalBitDepth=8`
  (all intra, low-delay P, low-delay B, random access), every default tool on;
- VTM with every optional tool switched off, then one stream per tool with
  that tool alone switched on (intra tools in all-intra and low-delay P; inter
  tools in low-delay P, low-delay B or random access as the tool needs);
- VVenC presets faster, fast, medium and slow in random access, low delay and
  all intra.

The reference is the VTM decoder (per-picture MD5s, pixels streamed through a
FIFO, no YUV files). VVdeC and ffmpeg are cross-checks: VVdeC agrees on every
stream except `vtm-ldp-gdr` (it drops three pictures after a mid-stream GDR
picture; VTM and ffmpeg output all 17); ffmpeg agrees except on the two RPR
streams, where it rescales the output.

Palette mode has no stream: H.266 A.3.1 requires `sps_palette_enabled_flag`
to be 0 in the Main 10 profiles, and the VTM decoder rejects such a stream
under that profile. It is not a Main 10 tool.

A per-tool stream shows that the syntax and reconstruction of that tool
decode correctly on that stream. It does not show every corner of the tool:
the streams are short and low-bitrate.

```sh
python3 tools/dev/vvc_foreign_corpus.py build            # encode + reference hashes (minutes)
python3 tools/dev/vvc_foreign_corpus.py run --bin $BIN   # table, by result
python3 tools/dev/vvc_foreign_corpus.py pin --bin $BIN   # re-pin the passing set
python3 tools/dev/vvc_foreign_corpus.py check --bin $BIN # regression: pinned set still passes
```

`tools/ci/vvc_foreign_main8.json` holds the pinned set (stream SHA-256 and
per-picture MD5s). `check` fails on a missing or changed stream.

## Result (2026-11-16, with RPR)

**138 of 138 streams bit-exact** (re-pinned); `vtm-ldp-rpr` (2x) and
`vtm-ldp-rpr-1p5` (1.5x, switching every four pictures) pass since the
resampling step.

## Result (2026-11-15)

**136 of 138 streams bit-exact; the nine official streams still pass.**

Passing (136):

- the six VTM CTC streams (AI, LDP, LDB, RA at 360p; RA and LDB at 720p);
- all 15 VVenC streams (faster, fast, medium, slow in random access, low
  delay and all intra; medium random access at 720p; two on screen content).
  Their SPS enables IBC and their PPS CU QP deltas. On camera content VVenC
  codes no IBC CU; on the screen-content streams it codes 185 and 432;
- the minimal baselines (AI, LDP, LDB, RA), quadtree-only, single-tree intra,
  CTU 32/64, 32-sample maximum transform, 4:0:0;
- the per-tool streams for ISP, MIP, MRL, CCLM, LFNST, explicit and implicit
  MTS, SBT, affine, affine AMVR, PROF, SbTMVP, MMVD (and full-pel MMVD), GPM,
  CIIP, BCW, BDOF, DMVR, AMVR, SMVD, dependent quantisation, sign data hiding,
  JCCR, LMCS, ALF, CCALF, SAO, deblocking off, LADF, transform skip, BDPCM,
  default scaling lists, PPS and slice chroma QP offsets, no temporal MVP,
  separate picture header NAL, AUD and hash SEI;
- CU QP delta (single and dual tree, subdivisions 2 to 6, with all tools) and
  CU chroma QP offsets (single and dual tree);
- weighted prediction (P and B; both streams signal weights);
- intra block copy: two camera-content streams (about 70 IBC CUs each) and
  seven VTM screen-content streams (341 to 964 IBC CUs each: dual and single
  tree, with LMCS, AMVR and CU QP delta, CTC all-intra, low-delay B and random
  access);
- wavefront (WPP): minimal, CTC all-intra and random access, CTU 32 with CU QP
  delta, with IBC;
- tiles in one slice, loop filters across the tile edges: minimal, CTC
  all-intra and random access, with WPP in CTU 64, with IBC;
- explicit scaling lists: minimal all-intra and low-delay P, CTC all-intra
  and random access, and applied to LFNST blocks;
- wrap-around motion compensation: minimal, CTC random access, and CTC
  low-delay B with an offset below the picture width (all three mismatch
  when the wrap is ignored);
- several slices per picture: four rectangular slices of one tile each
  (`vtm-ldp-rect-slices`) and raster-scan slices of four one-CTU tiles each
  (`vtm-ldp-raster-slices`);
- subpictures: two, treated as pictures, loop filters not across them
  (`vtm-ldp-subpics`);
- SAO and ALF that may not cross an edge: rectangular slices with filtering
  across slices off (`vtm-ldp-rect-slices-nolf`), tiles with filtering across
  tiles off (`vtm-ldp-tiles-nolf`), virtual boundaries
  (`vtm-ldp-virtual-boundaries`).

`vtm-ra-ltr` (VTM's composite-reference configuration) passes but signals no
long-term entry, so it shows nothing about long-term references.

Failing (2), by the tool the decoder rejects:

| Missing | Streams | Result |
| --- | --- | --- |
| RPR (several PPSs, scaled references) | `vtm-ldp-rpr`, `vtm-ldp-rpr-1p5` | rejected at the first switch |

Beyond the corpus, six tiny VTM streams (128x64, CTU 32, every default tool
including LMCS, SAO, ALF and CC-ALF, filtering across slices) decode
bit-exact against VTM: four rectangular slices (low-delay B; low-delay P with
WPP), four raster-scan slices, two subpictures, and three rectangular slices
of which two split one tile by CTU rows (low-delay B; all intra with WPP).
They are seeds of the fuzz session below. Six more, with SAO, ALF and
CC-ALF, close the loop filters at edges, each bit-exact against VTM:
rectangular slices and raster-scan slices of three one-CTU tiles (whose
steps close single corners) with filtering across slices off, tiles with
filtering across tiles off (all intra), two subpictures of which one is
closed to the filters and the other not, and virtual boundaries inside CTBs
(low-delay B; all intra with two vertical ones).

Not yet in the corpus: a stream that starts at a GDR picture (rejected by
design until generated references and withheld output exist), non-output
pictures, a stream with real long-term reference marking in the slice header
(`vtm-ra-ltr` passes but VTM's composite reference may not signal one),
multiple SPS/PPS/APS ids in general, sublayer switching, EOS/EOB NAL units,
CRA with leading pictures at a random-access start, 128-sample CTUs with every
partition constraint override, larger pictures and levels.

## Landed in this step

- `decoder_blocks/mod.rs`: single-tree I slices open a local dual tree
  (they started with an intra constraint, so small luma blocks kept their
  chroma and the first luma CBF was read from the chroma context); an I slice
  infers the intra mode constraint without reading `mode_constraint_flag`.
- `decoder_blocks/affine_motion.rs`: with affine prediction off in the SPS,
  the subblock merge list holds only the zero candidate after an unavailable
  SbTMVP candidate (constructed affine candidates were still added).
- `decoder_blocks/deblock.rs`: luma-adaptive deblocking QP offset (LADF).
- A GDR picture after the first picture decodes as an ordinary picture.
- `validate_tools` names the unsupported tool instead of one catch-all error.

Second step:

- `decoder_blocks/quant_groups.rs`: quantisation groups (CU QP delta, CU
  chroma QP offsets), QP prediction, per-CU QP in inverse quantisation and
  deblocking (`Unit::qp`, `Unit::chroma_offsets`).
- `decoder_blocks/inter_prediction.rs`: explicit weighted prediction through
  the shared `hevc_weighted_prediction` kernel (offsets folded into its
  rounding term); signalled weights switch BCW syntax, BDOF and DMVR off.

Third step:

- `decoder_blocks/ibc.rs`: intra block copy: mode syntax with IBC enabled
  (`cu_skip_flag`, `pred_mode_ibc_flag` in I, P and B slices and in local
  dual trees), block-vector merge and AMVP candidates with their history
  list, the copy from the picture's reconstruction before the loop filters
  (chroma with the halved vector), deblocking strength of IBC edges, DC as the
  derived chroma mode under an IBC luma CU. I slices initialise the skip,
  merge, MVD and MVP context variables.
- `decoder_blocks/wavefront.rs`: WPP: a CABAC substream per CTU row, context
  variables carried from the first CTU of the row above, QP predictor reset,
  and nothing available in CTU columns to the right of the current CTU.
- `decoder_blocks/layout.rs`: tiles within one slice: CTU order, a substream
  and fresh context variables per tile, neighbours of another tile
  unavailable (syntax contexts, motion candidates, intra references, IBC),
  `pps_loop_filter_across_tiles_enabled_flag` in deblocking.

Fourth step:

- wrap-around motion compensation: the four reference-sample fetches
  (prediction, DMVR search, PROF and BDOF padding) wrap positions left or
  right of the picture by the PPS offset (`refinement::clamp_position`); a
  block whose window leaves the picture takes the per-sample path, since the
  planes' replicated borders do not hold wrapped samples.
- explicit scaling lists: `decoder_blocks/scaling_lists.rs` derives each
  block's factors from the APS matrices; `Dsp::vvc_inverse_with_matrix`
  (nc-dsp, scalar, with the flat kernel's arithmetic and clamps) scales with
  them before the inverse LFNST and primary transforms. Transform-skip
  blocks, and LFNST blocks when the SPS says so, stay flat.

Fuzzing: a 12-minute seeded session of `decode_vvc` (libFuzzer, address
sanitizer, three workers, 93,400 executions) over eight tiny VTM streams
(128x64, CTU 32: IBC, WPP, tiles, CU QP delta and chroma offsets, weighted
prediction, LADF; each bit-exact against VTM) and eight corpus streams found
no crash, timeout or out-of-memory. It ran on the third step's code.
A second session on the code landed at `0cc24fe9c` (15 minutes, 133,682
executions, the same seeds plus tiny wrap-around and scaling-list streams,
each bit-exact against VTM) also found none.

Fifth step (slices and subpictures):

- `decoder_headers/subpictures.rs`: SPS subpicture layout (positions, sizes,
  same-size grids, treated-as-picture and loop-filter flags, IDs) and PPS
  subpicture IDs.
- `decoder_headers/slices.rs`: tile grid and slice layout (§6.5.1):
  rectangular slices of whole tiles or of CTU rows of one tile (explicit and
  repeated heights), tile index deltas, one slice per subpicture, coverage
  checks; raster-scan slices from `sh_slice_address` and
  `sh_num_tiles_in_slice_minus1`. Each slice header carries its CTU list
  and subpicture; the entry points count its substreams.
- `decoder/general.rs`: a picture is assembled slice by slice. Each slice is
  parsed (a fresh parser: other slices' CUs and CTUs are unavailable), its
  motion derived and refined, and its CUs reconstructed into the shared
  picture with its own header and reference lists, as it arrives. The
  picture-level stages run once every CTU is covered: inverse luma mapping
  per CTU of the slices using LMCS (as VTM), deblocking with each CU's slice
  header (offsets, disable flag, reference identity) and the slice and
  subpicture loop-filter flags beside the tile flag, then SAO and ALF (each
  CTU names its ALF APSs). A failed slice drops its picture; a picture
  header, SPS or PPS before the last slice is an error.
- `decoder_dpb.rs`: the first slice updates the DPB; later slices resolve
  their own lists. The collocated motion field keeps each slice's lists and a
  slice index per cell.
- Subpictures treated as pictures: reference samples clamp to the
  subpicture (`refinement::Edges`, which also carries wrap-around; a fetched
  window's clamps are worked out once in `Fetch`), and collocated positions
  stay inside it (`Temporal::within`).
- `reshape::ChromaScale`: VPDU origins from a grid of the slice's CUs (the
  old search over every CU per VPDU was quadratic, and panicked on VPDUs of
  other slices; found by the tiny LMCS slice streams).

Decode instructions (callgrind) against the landing head `a8f1650c0`: our own
stream −0.004 %; foreign `vvenc-ra-medium` −2.9 %, `vtm-ctc-ldb` −1.4 %,
`vtm-ldp-tiles` +0.4 %, `vtm-ldp-wrap` −0.6 %.

Fuzzing: a 12-minute seeded session (libFuzzer, address sanitizer, three
workers, seed 20261115, 177,661 executions) over the six tiny slice and
subpicture streams, the earlier tiny streams and the three corpus slice and
subpicture streams found no crash, timeout or out-of-memory
(`~/nanocodec-data/work/vvc-foreign/fuzz3`). It ran on this step's code
before the deblocking edge-order change (which only moves the slice checks
after the cheaper edge tests).

Sixth step (SAO and ALF at closed edges):

- `decoder_blocks/boundaries.rs` (`Closures`): per CTB, which of the 3x3
  CTBs around it SAO and ALF may read (VTM's rules: the PPS slice and tile
  flags, the current subpicture's flag), and the virtual boundaries.
- SAO: CTBs at closed edges or virtual boundaries take
  `nc_dsp::sao_edge_restricted`, the HEVC decoder's checked edge-offset
  path moved to nc-dsp and given virtual-boundary cuts; the HEVC decoder
  calls the same function (its 136 conformance streams still match HM).
- ALF: such CTBs are filtered region by region (split at virtual
  boundaries), each from a padded copy whose closed edges repeat the
  region's edge samples, and raster-slice corners as VTM pads them
  (`alf::Region`, shared ALF code: `Analysis::region` for luma
  classification and filtering, `Region::source` for chroma ALF and CC-ALF).
  Other CTBs keep the whole-picture analysis.

Fuzzing: a 12-minute seeded session (address sanitizer, three workers,
seed 20261116, 308,167 executions) over all twelve tiny slice, subpicture
and closed-filter streams and the three corpus closed-filter streams found
no crash, timeout or out-of-memory (`~/nanocodec-data/work/vvc-foreign/fuzz4`).

Decode instructions against `a8f1650c0`: our own stream −0.003 %; foreign
`vvenc-ra-medium` −2.9 %, `vtm-alf-ra` −1.3 %, `vtm-ldp-tiles` +0.4 %.

All of these are on the general path; our own streams use the canonical path
and decode the same.

## Debugging method

The VTM decoder built with `-DENABLE_TRACING=ON` writes every syntax element
and CABAC bin (`--TraceFile=t --TraceRule="D_SYNTAX,D_CABAC:poc==N"`). A
private instrumented copy is in `~/nanocodec-data/work/vvc-foreign/vtm-debug`
(`VTM_DBG=1` prints the SbTMVP derivation). Printing `range`, bin value and
LPS range from `decoder_cabac::Reader::bin` and comparing the sequences finds
the first diverging bin; when all bins of a picture match, the difference is
in motion derivation or reconstruction, and the first differing 8x8 block
names the CU.

## Estimate for the rest (largest first)

1. **RPR**: done (see below).
2. **10-bit (Main 10)** on the shared high-bit-depth layer
   (`docs/handoff/high-bit-depth.md`), then the official Main 10 streams.
3. **No stream yet:** long-term reference marking, a stream starting at a GDR
   picture, non-output pictures, EOS/EOB NAL units, several SPS/PPS/APS ids
   without RPR, sublayer switching, CRA with leading pictures at a
   random-access start, mixed NAL unit types in a picture.

## Reference picture resampling (landed on `feature/vvc-rpr`)

- `decoder_blocks/resampling.rs`: each picture's `Geometry` (size and
  scaling window in luma samples, from its PPS) is kept beside it in the DPB
  (`decoder_dpb.rs`); per slice and reference, `Scaling::between` gives the
  ratio when `RprConstraintsActiveFlag` is 1 (size or window differs; the
  subpicture count cannot differ within a CLVS), else `None`. A window more
  than twice or under an eighth of the current one is malformed.
- `inter_prediction::high_precision` sends a scaled reference through
  `resampling::predict` (positions as VTM `xPredInterBlkRPR`, then
  `nc_dsp::vvc_predict_scaled`): regular, SbTMVP subblocks, affine
  (6-tap affine set) and chroma, GPM and CIIP. A region of a larger block
  (a CU split into transform blocks) starts from the block's anchor plus
  whole steps, as a whole-block prediction would. The filter set follows
  the ratio per axis; the alternative half-sample filter only on an
  unscaled axis. Scaled references do not wrap around.
- DMVR and BDOF are off for blocks with a scaled reference
  (`refinement::derive`), PROF per list (`prof.rs`). A scaled collocated
  picture is rejected as malformed (§7.4.8 `sh_collocated_ref_idx`).
- Output: each picture is cropped by its own PPS conformance window, so a
  size change comes out at the new size (as the VTM decoder writes it).
- The unscaled path is unchanged: the per-slice `rescaled` flag keeps the
  direct one-list prediction for slices without scaled references.

Checks (2026-11-16): foreign corpus 138/138 (re-pinned), vvc-v1 224/226,
official 8-bit 9/9, landing conformance VVC 21/21, nc-vvc and nc-dsp tests
pass. Decode instructions (callgrind) against the starting commit
3d1092294: our own stream −0.001 %, `vvenc-ra-medium` +0.09 %. Fuzzing: a
12-minute seeded session (address sanitizer, two workers, seed 20261117,
44,292 executions) over 12 seeds from the two corpus RPR streams and
`RPR_A_4`..`RPR_D_1` plus the 30 earlier tiny-stream seeds found no
crash or out-of-memory (`~/nanocodec-data/work/vvc-foreign/fuzz5`). Its
two `slow-unit`/`timeout` artifacts are the unmutated seeds of `RPR_A_4`
(at most eight 832x480 pictures), about 10 s each under the sanitizer on
the loaded PC (fuzz/README: ~45 s for 49 such pictures); outside the
sanitizer the RPR corpus streams cost fewer instructions per picture than
`vtm-ldp-wrap` (callgrind).

The design notes it followed:

- `nc_dsp::vvc_predict_scaled` (`crates/nc-dsp/src/mc/rpr.rs`) predicts a
  block from a reference of another size: per-sample positions in 1/1024
  samples, the RPR filter sets (ratio above 1.25 and 1.75; luma, affine
  luma, chroma), 14-bit output as `predict_high_precision`. Equal to the
  unscaled kernel at ratio 1.
- Positions follow VTM `InterPrediction::xPredInterBlkRPR`: `RefPicScale =
  ((fRefWidth << 14) + (fCurWidth >> 1)) / fCurWidth` from the scaling
  windows (`pps_scaling_win_*`, chroma units), `x0Int = ((posX << (4 +
  scaleX)) + mv) · scale + addX` rounded by `8 + scaleX` bits plus the
  reference window's left offset `<< (10 − scaleX)`, `step = (scale + 8) >>
  4`, chroma `addX = (1 − sps_chroma_horizontal_collocated_flag) · 8 · (scale
  − 2^14)`; bounds are the picture's (or the subpicture's when treated as a
  picture).
- The DPB must keep each picture's size and scaling window (from its PPS);
  `RprConstraintsActiveFlag` (size or window differs) switches off DMVR,
  BDOF and PROF for blocks predicted from that reference, and selects
  `vvc_predict_scaled` in `inter_prediction::precision` and the affine path.
- Activation by id is done: `vtm-ldp-rpr` and `vtm-ldp-rpr-1p5` decode until
  their first picture predicted across the switch (picture 4).

## Design notes for the slice work (done in the fifth step; kept for reference)

What the code is today, and what several slices per picture need:

- `Decoder::push_unit` (decoder.rs) treats each slice NAL as a picture and
  `decode_general` runs the whole pipeline on it. Keep that path when the PPS
  has one slice per picture (`no_pic_partition`, or rectangular slices with
  one slice). Otherwise collect slices into a pending picture and finish it
  when its CTUs are all covered (slices never overlap, so no look-ahead to the
  next picture is needed); a new picture header before that is an error.
- `decoder_headers`: one SPS and one PPS are stored. Keep them by id (16 and
  64) and select by `ph_pic_parameter_set_id`; RPR needs the same.
  `pps.rs::partition` rejects more than one rectangular slice and
  `slice.rs` rejects raster slices that are not the whole picture: parse
  the slice layout (§7.3.2.5, §6.5.1) and `sh_slice_address` /
  `sh_num_tiles_in_slice_minus1`, giving each slice its CTU list.
- Parsing (`decoder_blocks::parse_filtered`) can run per slice as it does
  now: give `layout::scan` the slice's CTUs, a fresh `Parser` per slice (its
  neighbour grid then holds only that slice, which is exactly the
  availability rule), and write `Unit::tile` as a region id unique per
  (slice, tile). `filters` is already indexed by CTU address.
- `derive_motion`, `derive_refinement` and `inverse_residuals` take a unit
  slice and one header: call them per slice on that slice's units.
- `reconstruct`, `deblock` and `apply_filters` run once per picture and take
  one header. They need the header of the slice a unit (or CTU) belongs to:
  reference pictures and weights, LMCS use, deblocking offsets and disable
  flag, chroma QP offsets, the POC lists compared in `motion_strength`, ALF
  and CC-ALF APS ids. `references::Availability` and the deblocking tile test
  already compare `Unit::tile`, so a region id covers slices; add
  `pps_loop_filter_across_slices_enabled_flag` beside the tile flag.
- `temporal::Field` stores one pair of reference POC lists per picture; with
  slices it needs them per slice and a slice index per cell.
- `decoder_dpb::References::prepare` runs per picture, from the first slice.
- Subpictures: SPS geometry (`sps.rs` rejects it), `sps_subpic_treated_as_pic_flag`
  (motion compensation pads at the subpicture edge, TMVP positions clamp to
  it) and `sps_loop_filter_across_subpic_enabled_flag`.

Shared-first candidates noticed while working (owner, 2026-11-15):

- Scaling with explicit lists: `nc_hevc::dec::ctu::scale_levels` (sparse, in
  place) and `nc_dsp::codec_txfm::vvc_inverse::scale_with_matrix` (dense)
  are the same §8.6.3 / §8.7.3 equation; one nc-dsp kernel taking the level
  scale, shift and factors would serve both, best done with the high-bit-depth
  layer (the shift depends on the bit depth).
- Explicit weighted prediction already uses the shared
  `hevc_weighted_prediction` kernel; wrap-around reuses the existing
  per-sample fetch; nothing else added here duplicates an HEVC kernel.
