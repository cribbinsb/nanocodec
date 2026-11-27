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
