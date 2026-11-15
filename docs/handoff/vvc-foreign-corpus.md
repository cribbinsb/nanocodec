# VVC decoder: coverage on foreign 8-bit streams

Owner direction (2026-11-15): the VVC decoder is to be a compliant Main 10
profile decoder except for 10-bit (8-bit 4:2:0 and 4:0:0 only). The nine
official 8-bit conformance streams do not show that: most tools are exercised
only by the 10-bit vectors. This note records what is measured on 8-bit streams
that use the whole tool set, and what is still missing. **No "compliant" claim
until every row below passes.**

Worktree `~/nanocodec-data/worktrees/vvc-dec3`, branch `feature/vvc-dec3`,
target `~/nanocodec-data/targets/vvc-dec3` (the steps before: `vvc-dec2`).

## Corpus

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

## Result (2026-11-15)

**133 of 138 streams bit-exact; the nine official streams still pass.**

Passing (133):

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
  (`vtm-ldp-subpics`).

`vtm-ra-ltr` (VTM's composite-reference configuration) passes but signals no
long-term entry, so it shows nothing about long-term references.

Failing (5), by the tool the decoder rejects:

| Missing | Streams | Result |
| --- | --- | --- |
| RPR (several PPSs, scaled references) | `vtm-ldp-rpr`, `vtm-ldp-rpr-1p5` | rejected at the first switch |
| SAO and ALF with filtering across slice edges off | `vtm-ldp-rect-slices-nolf` | rejected (deblocking honours the flag) |
| SAO and ALF with filtering across tile edges off | `vtm-ldp-tiles-nolf` | rejected (deblocking honours the flag) |
| SAO and ALF at virtual boundaries | `vtm-ldp-virtual-boundaries` | rejected (deblocking skips the boundaries, so `vtm-ldp-gdr`, deblocking only, passes) |

Beyond the corpus, six tiny VTM streams (128x64, CTU 32, every default tool
including LMCS, SAO, ALF and CC-ALF, filtering across slices) decode
bit-exact against VTM: four rectangular slices (low-delay B; low-delay P with
WPP), four raster-scan slices, two subpictures, and three rectangular slices
of which two split one tile by CTU rows (low-delay B; all intra with WPP).
They are seeds of the fuzz session below.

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

1. **RPR** (two streams): parameter sets kept by id (one SPS and one PPS are
   stored today), references of another size, scaling windows, the RPR
   interpolation filters, and the switch-offs (TMVP, DMVR, BDOF, PROF,
   wrap-around) for scaled references. Large: two days.
2. **SAO and ALF at boundaries they must not cross** (three streams): tile,
   slice, subpicture and virtual boundaries (ALF needs clip positions in
   classification and filtering, in the shared ALF code). Medium: about a
   day. Each CTU's slice is known (`Assembly::owners`), so the closed edges
   follow from the slice and tile of each CTU.
3. **No stream yet:** long-term reference marking, a stream starting at a GDR
   picture, non-output pictures, EOS/EOB NAL units, several SPS/PPS/APS ids
   without RPR, sublayer switching, CRA with leading pictures at a
   random-access start, mixed NAL unit types in a picture.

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
