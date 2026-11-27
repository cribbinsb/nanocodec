# Chroma formats other than 4:2:0 in the decoders (shared pattern)

Owner decision 2026-11-27: the decoders implement every chroma format their
standards define (4:2:2, 4:4:4, VP9's 4:4:0; monochrome where missing). The
encoders stay 4:2:0. One design in shared code, used by every decoder; it
sits beside the sample-type design of `docs/handoff/high-bit-depth.md`
(depth is a type chosen per sequence, chroma format a runtime value of the
picture).

## Shared interfaces (nc-common)

| Item | What |
| --- | --- |
| `ChromaFormat { Yuv420, Yuv422, Yuv440, Yuv444 }` | `subsampling() -> (x, y)` (log2 `SubWidthC`, `SubHeightC`), `from_subsampling`, `chroma_size(luma)`, `plane_size(plane, luma)`, `plane_subsampling(plane)` |
| `Picture::with_format(w, h, format, luma_border)` | the picture of a format; 4:2:0 chroma gets half the luma border, the others all of it. `Picture::new` stays 4:2:0 (every encoder). |
| `Picture::chroma_format()` | the picture's format; every consumer sizes chroma from it (`can_extend_to`, `extended`, `replicate_beyond`, `ShownPicture::window`, the CLI's writers). |
| `PictureRecycler::take_with_format` | reuse only pictures of the same format and geometry. |
| `ShownPicture::chroma_format()` | carried by the borrowed view, so copies (`copy_to`, the CLI's `to_picture`) keep the format. |

Monochrome stays as each codec already has it: a 4:2:0 picture whose
chroma the decoder fills with mid-grey (H.264 JM, AV1) or that the output
omits (HEVC, VVC write one plane).

Output: raw planes in their own sizes (`yuv422p`, `yuv444p`, `yuv440p`, and
their `10le`/`12le` forms), which is what vpxdec `--rawvideo`, HM, VTM and
JM write and what libvpx's `.md5` files hash.

The browser module shows 4:2:0 pictures only: a frame of another format
counts as none shown (`nc-web` `shown`).

## Speed of the 4:2:0 path

The subsampling is read per plane per block (it was already a runtime
`plane > 0` shift); kernels are unchanged, as every kernel already takes
its block size. Callgrind per codec in its section below.

## VP9 (profiles 1 and 3)

- Header: `ColorConfig { depth, format }` from `read_bitdepth_colorspace_sampling`
  (sRGB means 4:4:4; profile 3's reserved bit; a 9-bit `show_existing_frame`
  header in profile 3). The format is the stream's state beside the depth;
  references of another format are refused (libvpx "incompatible colour
  format").
- Blocks: `BlockPosition` holds each plane kind's subsampling;
  `BlockSize::uv_tx(tx, ss)` is libvpx's `dec_get_uv_tx_size`;
  `has_chroma_block` refuses 4:2:2 / 4:4:0 block sizes that
  `ss_size_lookup` marks invalid (libvpx: corrupt frame).
- Sub-8x8 inter chroma: one vector per 4x4 chroma block (`sub8x8_mv`,
  libvpx `average_split_mvs`), including libvpx's 4:2:2 pairing of blocks
  1 and 2 for the lower block, which the specification keeps.
- Deblocking: libvpx's three paths: 4:2:0 its own masks; 4:4:4 the luma
  masks on each chroma plane (`_ss00`); 4:2:2 and 4:4:0 masks built per
  superblock from the block modes (`subsampled_masks`, a port of
  `vp9_filter_block_plane_non420`), filtered by the same run-walking
  `FilterContext::plane::<_, _, SX, SY>`.
- Checks (2026-11-27): libvpx's vectors 314/314 MD5-exact (Profile 0 303/303,
  1 3/3, 2 2/2, 3 6/6). 26 more profile 1/3 streams made with ffmpeg's
  libvpx-vp9 from `MOT20-01` (4:2:2, 4:4:0, 4:4:4 and sRGB at 8/10/12 bits,
  realtime with 2 tile columns and good quality with alt-refs, 352x200 and
  odd 351x199, lossless 4:4:4 and 4:2:2 10-bit) match `vpxdec-hbd
  --rawvideo` 26/26. Generator: `ffmpeg -i SRC -frames:v 24 -vf
  scale=WxH,format=FMT -c:v libvpx-vp9 [-deadline realtime -cpu-used 8 -b:v
  400k -g 12 -tile-columns 1 | -deadline good -cpu-used 2 -b:v 300k
  -auto-alt-ref 1 -lag-in-frames 8 -g 24 | -lossless 1] -f ivf OUT.ivf`.
- 4:2:0 8-bit speed (callgrind, release, build box; base b7553b166 against
  the landed change plus the table follow-up): our `cbr779` 720p VP9
  stream 951.28M → 955.30M (+0.42 %), `vp90-2-08-tile-4x4` 315.74M →
  316.51M (+0.24 %). The first landing measured +0.65 % / +0.56 %: the
  per-block chroma transform cap computed from the block's sides (`record`
  +1.2M) and the format read per block (`decode_block` +4.2M) went back to
  tables (`UV_MAX_TX`, `HAS_CHROMA_BLOCK` per block size and subsampling)
  and a per-frame `FrameDecoder::chroma_subsampling`.

## AV1 (High and Professional profiles)

- Header (`decoder/sequence.rs`): `color_config` of every profile: `twelve_bit`
  (Professional), the subsampling (High 4:4:4, Professional 4:2:2 at 8/10 bits
  or coded at 12), sRGB (BT.709 / sRGB / identity: full-range 4:4:4) and the
  identity matrix, which must be 4:4:4. `Sequence::chroma_format` is stream
  state beside the depth; 12 bits decode in the `u16` instance with the
  12-bit `Dc_Qlookup` / `Ac_Qlookup` (generated from libaom). Monochrome stays
  a 4:2:0 picture with mid-grey chroma.
- Blocks (`decoder/tile.rs` and `tile/`): `BlockPos` carries the subsampling;
  `HasChroma`, `AvailUChroma`/`AvailLChroma`, the chroma plane block and the
  sub-8x8 chroma pieces (`plane_block`, `sub8x8_chroma`) only along subsampled
  axes; `chroma_block` / `TxSize::chroma` take the subsampling
  (`get_plane_residual_size`, `get_tx_size`); 4:2:2 refuses the vertical
  partitions whose chroma has no size (dav1d). Coefficient contexts, the
  decoded-unit corners (`availability.rs`), the intra edge filter's chroma
  neighbours, inter chroma transform types, OBMC (per-axis overlap, the
  above-skip rule as `w + h < 16`), masks, intra block copy and palette chroma
  maps are per axis.
- `CfL` (nc-dsp `intra_prediction/av1_block/cfl.rs`): the scalar reference
  subsamples per axis (`t << (3 - subX - subY)`); `DepthKernels::av1_cfl_predict`
  takes the subsampling and runs the SIMD kernels for 4:2:0 only.
- Loop filters: deblocking chroma areas per axis (`deblock.rs`); CDEF chroma
  blocks are 4x4, two 4x4 (4:2:2, each output sample depends only on its own
  neighbourhood) or 8x8 (4:4:4, the luma kernels), with 4:2:2's `Cdef_Uv_Dir`
  (nc-dsp `cdef/band.rs`); loop restoration unit grids, `lr_uv_shift` (4:2:0
  only) and the stripes' vertical subsampling; superres per plane width.
- Film grain (nc-dsp `av1_film_grain`): chroma templates (`chromaW/H`), the AR
  filter's luma average, blocks, overlaps and offsets per axis; 4:4:4 feeds
  the pair-averaging row kernels each luma sample twice. The chroma points
  are coded unless 4:2:0 without luma points; `mc_identity` clips chroma to
  luma's restricted range.
- Checks (2026-11-27): libaom's vectors are Main only (242/242, unchanged);
  27 High/Professional streams from `tools/dev/av1_profile_streams.sh`
  (aomenc v3.15.3, and ffmpeg's libaom for 12-bit 4:2:2/4:4:4, which aomenc
  refuses) from `MOT20-01` and ffmpeg's `testsrc2` (screen content), 20
  frames at 352x200 / 351x199, match `aomdec --rawvideo` 27/27 (suite
  `av1-profiles`: High 11/11, Professional 16/16; 8-bit 14/14, 10-bit 5/5,
  12-bit 8/8); dav1d agrees on all but monochrome (it writes luma only).
  The Main supplementary suite stays 28/28.
- 4:2:0 speed (callgrind instructions, release builds on the build box, base
  1be2a18b5): our 720p stream (`ind_base_clip1` cbr178, 150 frames) +0.31 %,
  `av1-1-b8-03-sizeup` +0.27 %, `av1-1-b10-00-quantizer-10` +0.42 %. What
  kept it there: a per-plane subsampling table, the intra residual walk
  generic over the subsampling (`intra_plane::<SX, SY>`: luma and 4:2:0
  fold their shifts), the chroma transform computed once per inter block,
  one context reset for U and V, and CDEF's 4:2:0 chroma inline with the
  other formats out of line.

## VVC (Main 10 4:4:4: 4:2:2, 4:4:4, palette, ACT)

Reference: VTM 24.0 (BSD; built from the JVET repository on the build box
by `~/nanocodec-data/scratch/vvc-chroma/ensure_vtm.sh`), whose output the
`vvc-v1` manifest records; the zips' MD5s agree except STILL444_B_1 (as
STILL_B_1, regenerated after the first edition).

- Headers: `Sequence::format` (`sps_chroma_format_idc`; monochrome keeps a
  4:2:0 picture with `chroma` false), `subsampling()`, `scaled()` (a luma
  size or position in a channel's samples) and `crop_units()`
  (`SubWidthC`, `SubHeightC` for the conformance and scaling windows).
  `sps_chroma_*_collocated_flag` only in 4:2:0 (1 otherwise),
  `sps_palette_enabled_flag`, `sps_act_enabled_flag` (4:4:4 without 64-sample
  transforms) and the ACT scaling-matrix colour-space flags. Profiles 1, 33,
  65 and 97.
- Partitioning: chroma-tree split limits in chroma samples
  (`tree::Limits::chroma` is the subsampling; VTM `canSplit`);
  `modeTypeCondition` is 0 in 4:4:4 and its BT-of-64 / TT-of-128 cases are
  4:2:0 only (§7.4.12.4).
- Intra: 4:2:2 chroma modes through Table 20 (`intra::CHROMA_422_MODES`,
  `reconstruct::chroma_direction`, also LFNST's mode except for CCLM, as VTM
  `xInvLfnst`); 4:4:4 single-tree chroma of a MIP CU takes MIP itself in DM
  (`Unit::chroma_mip`, no explicit-mode substitution); CCLM downsampling per
  format (4:2:2 the `[1 2 1]` row filter, which is the six-tap filter of one
  row taken twice; 4:4:4 none); availability per axis
  (`references::Availability`).
- Inter: chroma vectors in 1/32 chroma samples per axis
  (`Sources::plane_motion`, `mvCLX = mvLX · 2 / SubWidthC`) before every
  interpolation, DMVR refinement (refined in luma, then scaled), GPM and RPR
  (`resampling::Scaling::origin` takes the axis subsampling and the vector's
  fractional bits separately); affine chroma subblocks average the luma
  subblocks they cover (`affine_vector`, VTM `m_storedMv` pairing; 4:4:4
  takes the subblock's own); SbTMVP/DMVR subblock steps per axis; GPM blend
  weights at `(x << sx, y << sy)` (the shared `vvc_geometric_blend` family
  now takes the subsampling pair, every SIMD tier).
- Residual: chroma TB sizes per axis; 64-sample 4:4:4 chroma takes the
  32-sample chroma scaling matrices (Table 38, VTM `g_scalingListId`);
  joint-CbCr and CCLM buffers sized for 64x64 chroma.
- Loop filters: chroma deblocking on the 8-chroma-sample grid of each axis;
  where chroma is not subsampled along the edge a 4-luma cell holds 4
  chroma lines, decided on lines 0 and 3 (VTM `xEdgeFilterChroma`): the
  shared kernel gained 4-line segments (`vvc_deblock_chroma_edge_segments`,
  `chroma_at::<T, N>`; scalar, the 2-line SIMD tiers unchanged). SAO CTBs
  per axis (`nc_dsp::SaoCtb::size` is now a width/height pair, HEVC passes a
  square). Chroma ALF's virtual boundary 2 rows above the chroma CTB's
  bottom (`ctu >> SubHeightC`); CC-ALF reads luma at `(x << sx, y << sy)`,
  in 4:4:4 through the new scalar `vvc_alf_cross_row_unsubsampled`, and
  without vertical subsampling leaves the two chroma rows at the luma
  virtual boundary unfiltered (VTM/VVdeC `filterBlkCcAlf`).
- Palette (§7.3.11.13, §8.4.5.3; `decoder_blocks/palette.rs`): syntax,
  predictor (slice, tile and WPP resets), escapes at the plane's QP,
  subsampled chroma in single trees, dual and local dual trees, deblocking
  that leaves palette sides unfiltered and gives bS 1 against other modes.
- ACT (§8.7.4.6): `cu_act_enabled_flag` after the palette flag of an intra
  CU or the coded flag and SBT of another (single tree only), no ISP,
  derived chroma mode without syntax, luma coded flag inferred when no
  chroma is, QP offsets −5 / 1 / 3 / 1 (Y, Cb, Cr, joint; §8.7.1, not in
  deblocking), the scaling matrices of one colour space only, and the
  inverse YCgCo-R of the three residuals (`nc_dsp::vvc_act_inverse`,
  inputs clipped to `BitDepth + 1` bits) before LMCS chroma scaling and
  reconstruction (`reconstruct::prepare_act`).
- Checks (2026-11-27): `vvc-v1` 272/272 MD5-exact against VTM 24.0 (226
  before; 4:2:2 24/24, 4:4:4 21/21, PALETTE_E_2 the one 4:2:0 palette
  stream; 8-bit 11/11, 10-bit 261/261).
- 4:2:0 speed (callgrind, release with fat LTO, build box, base
  df89e9df5): QUANT_C_2 (720p 8-bit, the general path) 2505.8M → 2524.5M
  (+0.75 %), our `cbr24` VVC stream (own-stream path) 1409.50M → 1409.60M
  (+0.01 %). The gate profile (16 codegen units) first showed +2.2 % on
  QUANT_C_2: mostly inlining moved by the palette and ACT code in the CU
  parser, reconstruction and deblocking, which now sit out of line, and the
  palette deblocking guard, which now runs only under an SPS with palette
  (gate +1.35 % after that). What is left is in the per-CU parse and
  reconstruction (residual and plane-block functions inlined differently).

## H.264 (High 4:2:2, High 4:4:4 Predictive, their Intra profiles, CAVLC 4:4:4 Intra)

- SPS (`decoder/sps.rs`): `chroma_format_idc` 0..3, `separate_colour_plane_flag`,
  8 to 14 bits (`u16` above 8, the high-bit-depth design), `qpprime_y_zero_transform_bypass_flag`,
  the 12 scaling lists of 4:4:4 (six 8x8 lists, Table 7-2 fall-back from the previous
  component, `decoder/scaling.rs`), crop units by format (odd 4:4:4 sizes); the PPS's
  8x8 list count follows its SPS's `chroma_format_idc`. `decoder/chroma.rs` holds
  `ChromaArray` (`ChromaArrayType`: what the macroblock layer codes), the picture format
  and the 4:2:2 chroma DC transform.
- 4:2:2 (`ChromaArrayType` 2): chroma DC 2x4 (eqs. 8-329..8-332: `QP′c,DC = QP′c + 3`,
  the 4:2:2 scan of eq. 8-330), eight AC blocks per component, CAVLC `nC = −2` and
  Table 9-9b (`tables/cavlc_422.rs`), CABAC chroma DC significance `Min(i / NumC8x8, 2)`,
  8x16 intra chroma (the DC rules per 4x4 block; the shared `nc_dsp::h264_plane` now
  takes `W` x `H`, so 8x16 plane prediction is the same kernel with `yCF` 4), chroma MC
  at eighth samples across and quarter samples down (`Chroma422Grid`: `yFracC =
  (mvCLX[1] & 3) << 1`, the shared bilinear kernel at 8x16 .. 2x4), and deblocking of the
  four horizontal chroma edges (luma edges 1 and 3 get strengths even under the 8x8
  transform) as two 8x8 halves through the 4:2:0 kernel.
- 4:4:4 (`ChromaArrayType` 3): Cb and Cr coded, predicted and filtered like luma
  (`residual_luma` per plane, `MbState::chroma_total_coeff` widened to 16 blocks, CABAC
  `ctxBlockCat` 5..13 with contexts 460..1023 initialised from their luma twins
  (`decoder/cabac.rs` `CONTEXT_TWINS`; JM's tables repeat the luma values), the 8x8
  blocks' own `coded_block_flag`, Cb/Cr with the luma interpolation, the luma deblocking
  filter at the chroma QP); bS counts luma coefficients only, as JM.
- Separate colour planes: each slice's `colour_plane_id` plane is decoded as a
  monochrome picture into that plane (`planes` rotated so the plane is first), with its
  own macroblock states (one picture's worth per plane in `Core::mbs`, also the
  co-located states of direct prediction), deblocker and scaling lists (`iYCbCr`), and
  the luma QP and depth.
- Lossless (`decoder/lossless.rs`): `TransformBypassModeFlag` per macroblock (`QP′Y` 0),
  levels as residual (`dcY = c`, `dcC = c`), and the §8.5.15 DPCM of horizontal and
  vertical intra prediction (4x4 / 8x8 blocks, the 16x16 macroblock, the whole 4:2:0 /
  4:2:2 chroma block); out of line, so the 4:2:0 path is unchanged.
- Suites: `h264-chroma` (`conformance_fetch.py --suite h264-chroma`: the 38 Hi422,
  PPH422, PPH444, PPCV444 zips of H.264.1, manifest `tools/ci/h264_conformance_chroma.json`
  with JM 19; the six Hi422FR10..15 YUVs in the zips agree with JM) and `h264-x264-chroma`
  (`tools/dev/h264_chroma_supplement.sh`: ten x264 streams of what the suite lacks: 4:4:4
  with Cb/Cr coded like luma (every 4:4:4 stream of H.264.1 codes its planes separately),
  CAVLC and CABAC, B slices, temporal direct, weighted prediction, Cb/Cr 8x8 scaling
  lists, an odd 351x199 size, lossless 4:2:0 / 4:2:2 / 4:4:4 at 8 and 10 bits; JM ==
  ffmpeg on all ten). The three Sejong streams are GBR (`matrix_coefficients` 0), which
  JM writes in R, G, B plane order: the manifest tool puts them back in coded order
  (`reference_plane_order`).
- Checks (2026-11-27, natively on the build box): `h264-chroma` 34/38 against JM (8-bit 7/7,
  10-bit 14/18, 14-bit 13/13; High 4:2:2 16/18, High 4:2:2 Intra 5/7, High 4:4:4 Intra 3/3,
  High 4:4:4 Predictive 6/6, CAVLC 4:4:4 Intra 4/4; the 4 left are MBAFF), `h264-x264-chroma`
  10/10, and the 4:2:0 suites unchanged (`h264` 152/190, every stream but the 38 MBAFF ones;
  `h264-x264` 8/8; `h264-jm` 8/8). The two x264 `--qp 0` streams of
  `tools/ci/foreign_encoder_check.py --codecs h264 --only lossless` pass (High 4:4:4 Predictive
  profile, 4:2:0, transform bypass).
- 4:2:0 8-bit speed (callgrind, release, build box; base 7e8f9427e): our `cbr45` 720p
  P stream (`window-streams-040-f150/ind_base_clip1`) 911.15M → 896.93M (−1.56 %),
  `brcm_freh3` (CIF, intra 8x8 and B slices) 542.54M → 545.31M (+0.51 %). The component of a
  luma-like block is a const generic (`PLANE`) from the macroblock layer down to the
  dequantiser and reconstruction, so the luma instance is the 4:2:0 code; 4:2:2 / 4:4:4 chroma,
  lossless macroblocks and the 4:2:2 deblocking halves are out of line. The 8-bit `Intra_4x4`
  kernel keeps one caller (Cb / Cr and lossless blocks use the generic prediction), as
  `requantised` in `recon.rs` notes. Gate builds (16 codegen units) moved by inlining alone:
  `InterContext::predict` and `predict_mb` are `#[inline(always)]` (out of line they cost about
  2 % on the 720p stream there).


## HEVC (range extensions)

All of the format range extensions profiles (H.265 A.3.5, A.3.6): 4:0:0,
4:2:2, 4:4:4 at 8 to 16 bits with every range extension tool. Code:
`crates/nc-hevc/src/dec/` (`params`, `vui`, `ctu`, `residual`, `deblock`,
`sao`, `mc`, `slice`), `crates/nc-hevc/src/{inter,predict,transform}.rs`.

- Parameter sets: `chroma_format_idc` (`Sps::chroma`, `None` for 4:0:0;
  separate colour planes refused, HM asserts them off), conformance window
  in `SubWidthC`/`SubHeightC` units, depths 8..=16, the whole VUI and HRD
  (`dec/vui.rs`) to reach `sps_range_extension()` (`SpsRange`) and
  `pps_range_extension()` (`PpsRange`, checked against the SPS in
  `Pps::check`). The probe of `tools/dev/conformance_manifest.py` names
  RExt profiles from the constraint flags (Table A.2).
- Block syntax (`ctu.rs`, `ChromaLayout` resolved per slice): 4:2:2 chroma
  as two stacked square blocks with their own `cbf_cb`/`cbf_cr` (the second
  coded where the blocks are), Table 8-3 mode mapping
  (`predict::chroma_mode_422`); 4:4:4 4x4 chroma blocks, four chroma modes
  per NxN coding unit, luma's mode-dependent scans and reference filtering
  (`predict::IntraFilters`); chroma QP `Min(qPi, 51)` outside 4:2:0
  (`params::chroma_qp`); 32x32 chroma scaling lists from the 16x16 ones; PCM
  per plane size. A fix in the shared significance table: chroma 8x8 blocks
  take context offset 9 whatever the scan (only 4:4:4 scans them
  horizontally or vertically).
- RExt tools: transform skip up to `Log2MaxTransformSkipSize`
  (`tsShift = 5 + Log2(nTbS)`, flat scaling above 4x4), rotation, implicit
  and explicit RDPCM, the transform-skip significance context,
  persistent Rice adaptation (`StatCoeff`, saved with the contexts for WPP
  and dependent segments), bypass alignment (`CabacReader::align_bypass`),
  cross-component prediction, chroma QP offset lists, high precision
  weighted-prediction offsets, `intra_smoothing_disabled`, SAO offset
  scaling (`log2_sao_offset_scale_*`, which replaces version 1's implicit
  `BitDepth − 10` shift). The residual parser has a range-extension instance
  (`EXT`) so Main streams keep the version 1 code.
- Extended precision and samples above 12 bits (`ctu::WideRange`): `i32`
  levels (`CoeffMinY = −2^Max(15, BitDepth + 6)`), the limited-prefix
  remainder binarization, 64-bit scaling and the normative 64-bit inverse
  transform (`transform::inverse_extended`, formerly the test reference).
  The `u16` intra SIMD kernels are exact up to 12 bits; deeper samples take
  the scalar reference (`hevc_intra::HIGH_SIMD_MAX_BITS`). Inter prediction
  above 12 bits (Monochrome 16 allows it; no conformance stream codes it)
  is refused: open in `docs/decoder-compliance.md`.
- Chroma inter prediction: `inter::Component` addresses each chroma axis
  (`2 + s` fractional bits, phase `frac << (1 − s)`), shared with the
  encoder's 4:2:0; deblocking takes the chroma grid per axis
  (`deblock::ChromaGeometry`); SAO CTBs per axis (the shared
  `SaoCtb::size` is now a pair).
- Output: 4:0:0 pictures are 4:2:0 with mid-grey chroma; the CLI writes luma
  alone (`Decoder::is_monochrome`), as HM does.
- Checks (2026-11-27): JCT-VC RExt set (`hevc-rext` suite, 49 streams,
  `conformance_fetch.py --suite hevc-rext`) 49/49 MD5-exact against HM 19.0
  built with high bit depth (`build_anchors.sh hmhbd`, `TAppDecoder-hbd`; the
  default HM refuses extended precision and 16 bits) and every stream's
  shipped MD5: 8-bit 15/15, 10-bit 13/13, 12-bit 15/15, 16-bit 6/6; 4:0:0 3/3,
  4:2:0 8/8, 4:2:2 7/7, 4:4:4 31/31. `hevc-v1` stays 147/147.
- 4:2:0 8-bit speed (callgrind instructions, gate builds, base df89e9df5):
  our stream `ind_base_clip1` cbr45 772.68 M → 769.17 M (−0.45 %), JCT-VC
  `AMP_A_Samsung_7` 1678.73 M → 1690.46 M (+0.70 %). What it took: the
  deblocking tables built once per slice and picture (they were rebuilt per
  CTB row for every slice, and the chroma `tC` tables were copied per
  piece), the chroma geometry and intra filters resolved per slice
  (`ChromaLayout`), the range-extension residual options built only for
  their parser instance, and the 4:2:0 chroma vector split as a constant
  case (`inter::Component`). The rest of AMP_A's +0.70 % is in the
  transform tree and block decoder (the 4:2:2 second `cbf` and the
  cross-component and chroma QP offset checks per transform unit) and in
  the inter wrappers' component match.
