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
