# VVC decoder: coverage on foreign 8-bit streams

Owner direction (2026-11-15): the VVC decoder is to be a compliant Main 10
profile decoder except for 10-bit (8-bit 4:2:0 and 4:0:0 only). The nine
official 8-bit conformance streams do not show that: most tools are exercised
only by the 10-bit vectors. This note records what is measured on 8-bit streams
that use the whole tool set, and what is still missing. **No "compliant" claim
until every row below passes.**

Worktree `~/nanocodec-data/worktrees/vvc-dec2`, branch `feature/vvc-dec2`,
target `~/nanocodec-data/targets/vvc-dec2`.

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

**130 of 138 streams bit-exact; the nine official streams still pass.**

Passing (130):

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
  when the wrap is ignored).

`vtm-ra-ltr` (VTM's composite-reference configuration) passes but signals no
long-term entry, so it shows nothing about long-term references.

Failing (8), by the tool the decoder rejects:

| Missing | Streams | Result |
| --- | --- | --- |
| Rectangular slices (several slices in a picture) | `vtm-ldp-rect-slices`, `vtm-ldp-rect-slices-nolf` | rejected |
| Raster-scan slices | `vtm-ldp-raster-slices` | rejected |
| Subpictures | `vtm-ldp-subpics` | rejected |
| RPR (several PPSs, scaled references) | `vtm-ldp-rpr`, `vtm-ldp-rpr-1p5` | rejected at the first switch |
| SAO and ALF with filtering across tile edges off | `vtm-ldp-tiles-nolf` | rejected (deblocking honours the flag) |
| SAO and ALF at virtual boundaries | `vtm-ldp-virtual-boundaries` | rejected (deblocking skips the boundaries, so `vtm-ldp-gdr`, deblocking only, passes) |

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

1. **Several slices per picture** (rectangular, raster, subpictures; four
   streams): the general path decodes one slice NAL as one picture. Needs the
   picture assembled across slice NALs until its CTUs are covered, the slice
   address syntax, per-slice headers in motion derivation, reconstruction,
   deblocking and SAO/ALF (reference lists, QP offsets, APS ids, LMCS use),
   collocated motion with per-slice reference lists, and
   `pps_loop_filter_across_slices_enabled_flag`. Subpictures add their
   geometry syntax, boundary padding of motion compensation
   (`sps_subpic_treated_as_pic_flag`) and their own loop-filter flag. Large:
   two to three days.
2. **RPR** (two streams): parameter sets kept by id, references of another
   size, scaling windows, the RPR interpolation filters, and the switch-offs
   (TMVP, DMVR, BDOF, PROF, wrap-around) for scaled references. Large: two
   days. The PPS id map alone is small and also needed for item 1.
3. **Loop filters at boundaries they must not cross** (two streams): SAO
   and ALF/CC-ALF at tile, slice, subpicture and virtual boundaries (ALF
   needs clip positions in classification and filtering, in the shared ALF
   code). Deblocking already honours both. Medium: about a day.
4. **No stream yet:** long-term reference marking, a stream starting at a GDR
   picture, non-output pictures, EOS/EOB NAL units, several SPS/PPS/APS ids
   without RPR, sublayer switching, CRA with leading pictures at a
   random-access start.
