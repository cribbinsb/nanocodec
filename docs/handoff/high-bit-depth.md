# High bit depth in the decoders (shared pattern)

Owner decision 2026-11-15: the **decoders** take general 10-bit content so
they can pass the official conformance suites; the **encoders stay 8-bit**.
HEVC Main 10 was done first (`feature/hevc-10bit`) and owns the shared
design below; VVC, AV1, VP9, H.264 and AV2 plug into it without new
infrastructure.

## The idea

One source, two instances, as dav1d builds its `bitdepth` templates:
every piece of code that touches samples is generic over the sample type
and compiled twice:

- `u8`: 8-bit streams (and every encoder). This instance is the code the
  8-bit decoder had before: the same SIMD kernels, no depth parameter used.
- `u16`: streams deeper than 8 bits. The stream's actual depth (9, 10, …;
  luma and chroma may differ, HEVC `TSUNEQBD_A`) is a runtime
  [`BitDepth`] passed to every clip and shift.

The type is chosen once per coded video sequence, never per sample: there
is no runtime branching on depth inside a kernel or a block loop.

## Shared interfaces

### nc-common (samples, pictures, output)

| Item | What |
| --- | --- |
| `Sample` (sealed; `u8`, `u16`) | `MAX_BIT_DEPTH`, `BYTES`, `from_i32`, `to_i32`, `le_bytes` (raw LE output) |
| `BitDepth` | `new(8..=16)`, `bits`, `max` (`Clip1` bound), `mid` (`1 << (bd − 1)`), `above_eight` (`bd − 8`, the 8-bit-threshold scale), `clip`, `clip_to::<T>`; `EIGHT`, `TEN` |
| `BitDepths { luma, chroma }` | per-plane depth (`plane(i)`, `is_eight`) |
| `Plane<T = u8>`, `PlaneView<'a, T = u8>`, `PlaneViewMut<'a, T = u8>` | strides and borders in samples; rows aligned to 64 bytes for every `T` |
| `Picture<T = u8>`, `ShownPicture<'a, T = u8>`, `PictureRecycler<T = u8>`, `copy_row<T>` | as before, generic |
| `OutputPicture<T = u8>` | output-order picture shared with the DPB: `picture`, `origin`, `size`, `depths` |
| `DecodedPicture { Eight(OutputPicture<u8>), High(OutputPicture<u16>) }` | a decoder's output of either type: `size`, `depths`, `sample_bytes`, `write_yuv(writer, planes)` |
| `yuv::write_frame<T>`, `yuv::write_planes<T>` | `yuv420p`, or 16-bit little-endian (`yuv420p10le`) for `u16` |

The default type parameter keeps every 8-bit user unchanged: `Plane` still
means `Plane<u8>`.

### nc-dsp (kernels)

- `trait Pixel: Sample` (`u8`, `u16`): the routing behind
  `Dsp::at(depth) -> DepthKernels`. Generic decoder code calls
  `dsp.at(depth).kernel(...)`; for `u8` that is the 8-bit `Dsp` method
  (with its AVX2 / AVX-512 / NEON / SIMD128 tiers), for `u16` the
  `HighFns` table (`crates/nc-dsp/src/high_depth/`), validated exactly like
  the 8-bit method.
- `DepthKernels` methods today:

| Method | Codecs | `u16` reference |
| --- | --- | --- |
| `predict` (uni, rounded to samples) | HEVC, VVC (luma, affine luma, chroma) | `mc::scalar::separable_at` |
| `predict_compound` (14-bit `predSamples − 8192`) | HEVC, VVC | `mc::scalar::hevc_prep_at` |
| `hevc_predict_bi` (default bi) | HEVC, VVC | `mc::scalar::hevc_bi_at` |
| `hevc_weighted_prediction_centered` | HEVC | `hevc_weight::reference::weight_at` |
| `hevc_weighted_prediction` (uncentred: default, BCW, explicit; the codec folds `shift = 14/15 − BitDepth` and offsets `<< (BitDepth − 8)` into `HevcWeights`) | VVC | `hevc_weight::reference::weight_at` |
| `predict_sub_blocks` (affine sub-blocks, rounded to samples) | VVC | the `predict` table per sub-block |
| `predict_high_precision` (uncentred 14-bit `predSamplesLX`, 1..=64 sides, alternate half filter; H.266 §8.5.6.3.2) | VVC | `mc::precision::high_precision_at` |
| `vvc_predict_scaled` (32-phase 1/1024-sample RPR luma, affine luma and chroma; H.266 §8.5.6.3.2) | VVC | `mc::rpr::vvc_predict_scaled_at` |
| `vvc_geometric_blend` (`shift1 = Max(5, 17 − BitDepth)`, §8.5.7.3) | VVC | `vvc_geo::blend_at` |
| `vvc_dmvr_bilinear` (`shift1 = BitDepth − 6`, 10-bit output at every depth, §8.5.3.2.2; a whole-sample column phase is one vertical pass, which above 10 bits differs from two and so takes the scalar reference) | VVC | `vvc_dmvr::bilinear_at` |
| `vvc_bdof` (`shift4 = Max(3, 15 − BitDepth)`, §8.5.6.5) | VVC | `vvc_bdof::scalar_at` |
| `vvc_intra`, `vvc_intra_rectangular`, `vvc_cclm_predict` (square and rectangular Planar, DC, Horizontal, Vertical, Angular 2..=66 with wide-angle & PDPC, and CCLM; table `HighFns::vvc_recon`) | VVC | `vvc_intra::{predict_at, rectangular::predict_at, cclm::predict_at}` |
| `vvc_add_residual`, `vvc_lmcs_map` (clipped residual add and 16-bin piecewise-linear LMCS forward/inverse reshape; table `HighFns::vvc_recon`) | VVC | `vvc_recon::add_residual_at`, `vvc_lmcs::map_at` |

  Depth-independent, called on `Dsp` directly at every depth: `vvc_dmvr`
  (searches the 10-bit bilinear output), `vvc_prof_refine` (14-bit in and
  out; `dILimit = 1 << Max(13, BitDepth + 1)` is 8192 up to 12 bits, H.266
  §8.5.6.4), and the `i32` VVC transform/scaling kernels (`vvc_dequantize`,
  `vvc_lfnst`, `vvc_inverse_mts`, `vvc_inverse_primary`). `nc_dsp::emulate_edges`
  is generic over the sample type (copies only). The VVC 14-bit `i16`
  intermediates hold depths up to 12.
| `hevc_intra_angular`, `hevc_intra_planar` | HEVC | `hevc_intra::reference::{angular, planar}` (no depth: no clip) |
| `hevc_inverse_add` | HEVC, VVC (DCT-II) | `high_depth::inverse` (shared butterflies, second shift `20 − BitDepth`) + `high_depth::add_residual` |
| `hevc_deblock_luma_edge`, `hevc_deblock_chroma_edge` (`tC`, `β` as `i16`, already scaled) | HEVC | `deblock::scalar::{hevc_luma_edge_at, hevc_chroma_edge_at}` |
| `sao_edge_apply`, `sao_band_apply_masked` (`SaoOffsetVal` as `i16`) | HEVC, VVC | `sao::scalar::{apply_at, band_at}` |
| `predict` with `Filter::H264Luma` / `H264Chroma` (6-tap and bilinear, `Clip1` to the depth) | H.264 | `mc::scalar::{h264_luma_at, h264_chroma_at}` (table `HighFns::h264`) |
| `h264_deblock_mb_luma`, `h264_deblock_mb_chroma`, `h264_deblock_mb_chroma_plane` (`H264MbEdges` with the 8-bit α, β, `tC0`; scaled by `2^(BitDepth − 8)` inside, eqs. 8-463/8-464/8-466) | H.264 | `deblock::scalar::{luma_edge_at, chroma_edge_at}` |
| `h264_inverse_add_4x4`, `h264_inverse_add_8x8` (scaled coefficients in `i32`: `±2^(7 + BitDepth)`, §8.5.12.1) | H.264 | the `i32` inverse transforms (`Dsp::h264_inverse_4x4` / `_8x8`, SIMD) + a clipped add |
| `vvc_deblock_luma_edge`, `vvc_deblock_luma_segment`, `vvc_deblock_luma`, `vvc_deblock_chroma_edge`, `vvc_deblock_chroma` (`beta`, `tc` as `i32` at the depth: `vvc_deblock_beta(β′, depth)`, `vvc_deblock_tc(tC′, depth)`, H.266 §8.8.3.6.2) | VVC | `vvc_deblock::{luma_edge_at, luma_at, chroma_edge_at, chroma_at}` |
| `vvc_alf_filter_block_row`, `vvc_alf_laplacians`, `vvc_alf_classify::<T>` (activity shift `BitDepth + 4`), `vvc_alf_filter_clipped_block_row`, `vvc_alf_filter_clipped_row`, `vvc_alf_filter_chroma_row` (`limits` = `vvc_alf_clip_value(idx, depth)`, §7.4.3.18), `vvc_alf_cross_row` (correction clip `±2^(BitDepth − 1)`, §8.8.5.7); SIMD tiers and 16-bit Laplacian sums up to `VVC_ALF_MAX_BIT_DEPTH` = 10, deeper samples the scalar references (`VVC_ALF_MAX_SCALAR_BIT_DEPTH` = 14) and `vvc_alf_laplacians_wide` / `vvc_alf_classify_wide` (32-bit sums) | VVC | `vvc_alf::{filter_block_row_at, laplacians_at, classify_at, clipped_block_row_at, clipped_row_at, chroma_row_at, cross_row_at}` |

- A family with many kernels keeps its routing in a supertrait of `Pixel`
  beside it (VVC filters: `high_depth/vvc_filter.rs`, `VvcFilterPixel`,
  with its `u16` table `VvcFilterFns` inside `HighFns`).
- **One source.** Each `u16` reference is the family's existing scalar
  reference made generic (`fn kernel_at<T: Sample>(…, depth)`); the 8-bit
  scalar table calls the same function at `u8` with `BitDepth::EIGHT`
  (thin `u8` wrappers keep the old names where SIMD tails call them). No
  parallel 16-bit copies.
- **Adding a kernel** (codec X): make the family's scalar reference
  generic over `T: Sample` with a `depth`; add its `u16` entry to
  `HighFns::for_isa`; add the routing method to `Pixel` (u8: the 8-bit
  `Dsp` method; u16: validate, then the table) and the public method to
  `DepthKernels`. A `u8` test proves the generic reference equals the
  8-bit kernels (`high_depth/tests.rs`).
- **SIMD for `u16`:** an ISA installs its kernel in `HighFns::for_isa`
  where profiling shows the path is hot; `nc-checkasm`
  (`check_high_depth`) compares every ISA's `u16` table with the scalar
  one at 10 bits. Installed (AVX2 and AVX-512 tiers share them, NEON):
  the HEVC inverse transforms on the shared butterfly lanes, bounded by
  the coefficients' extent (`high_depth::inverse`); MC (uni, centred,
  bi, every separable family) and weighted prediction as the generic
  references compiled under the ISA's target features
  (`high_depth::vector`: the references are written as whole-row
  multiply-adds so the compiler vectorises them, bit-exact by
  construction). Main 10 decode of `WP_A_MAIN10_Toshiba_3` (416x240):
  2.02 G → 0.84 G instructions (callgrind). Next by profile: HEVC luma
  deblocking (18 %), weighting, the 64-wide luma prep.

### Codec (the decoding process)

- Everything below the public decoder is generic over `T: Pixel`
  (HEVC: `dec::core::Core<T>`, `PictureState<T>`, `SliceContext<T>`,
  `Refs<T>`, `mc::Source<T>`, `sao::Work<T>`, `LoopFilter<T>`, …).
- The public decoder holds `enum Instance { Eight(Box<Core<u8>>),
  High(Box<Core<u16>>) }` and a `with_core!` macro that runs a call on the
  current one. Before a NAL unit of an IRAP picture whose SPS needs the
  other type it flushes the instance (its pictures are output first) and
  continues in a new one (`Core::succeed`: parameter sets and sequence
  state carry over).
- 8-bit-only API (decoding-order `decode`, `decode_shown`, `shown`)
  returns `Unsupported` for deep streams; `next_output()` returns
  `DecodedPicture`.
- Codec-specific depth arithmetic stays in the codec, with its spec
  reference. HEVC's list (each `grep`-able): `QpBdOffset` (`params::
  qp_bd_offset`, QP ranges and wrap §7.4.9.14 / eq. 8-283, `Qp′`, chroma
  `qPi` clip at `−QpBdOffsetC`), scaling `bdShift = BitDepth + log2 − 5`,
  transform-skip and inverse `bdShift = 20 − BitDepth`, PCM `<< (BitDepth
  − PcmBitDepth)`, SAO `cMax` and offset scale (`sao::offset_limits`),
  deblocking `β`, `tC` `× 2^(BitDepth − 8)` and negative `QpL`, weighted
  prediction `shift1 = 14 − BitDepth` and offsets `<< (BitDepth − 8)`,
  intra mid value and strong-smoothing threshold `1 << (BitDepth − 5)`.

### Output

- CLI (`nanocodec decode`): 16-bit little-endian samples for deep
  pictures (`yuv420p10le`, what HM `-d 0` and ffmpeg write), bytes for
  8-bit; `--frame-md5` hashes the same bytes.
- WASM (`nc-web`): 8-bit only for now; a deep HEVC stream is rejected by
  `decode_shown` (`Unsupported`), not shown wrongly.

### Conformance harness (every codec)

- `tools/ci/conformance.py --suite S [--profiles …] [--max-bit-depth N]
  [--only …]`: decodes each manifest stream with our CLI through a pipe
  into a whole-output MD5 and one MD5 per picture; a mismatch names the
  first wrong picture. Reports `n/m`.
- `tools/dev/conformance_manifest.py --suite S`: probes each fetched
  stream (profile, chroma format, bit depths, cropped size), keeps the
  selection, runs the suite's reference decoder into a FIFO and records
  both hashes plus whether the zip's shipped MD5 agrees.
- A suite is one entry in each script's `SUITES` table: our codec name,
  manifest, stream directory; the probe and the reference decoder's
  command. HEVC: `hevc-v1` (JCT-VC HEVC_v1, HM `TAppDecoder -d 0`). AV1:
  `av1-libaom` (libaom's 176 `av1-1-b8` and 66 `av1-1-b10` vectors, a
  "listed" suite: files and SHA-1s from `tools/conformance/av1_manifest.txt`;
  `aomdec --i420`). VP9: `vp9-libvpx` (libvpx's 303 `vp90-2` and 2 `vp92-2`
vectors, listed in `tools/conformance/vp9_manifest.txt`; `vpxdec-hbd --i420`,
a vpxdec built with high bit depth, `build_anchors.sh vpxhbd`). H.264: `h264` (ITU-T H.264.1 AVCv1 + FRExt + the
  High 10 professional streams, JM 19 `ldecod`, ffmpeg cross-check) and
  `h264-x264`. The runner's summary splits the count by bit depth (and,
  where the manifest has `scan` / `features`, by profile and scan with the
  failures grouped by tool); `--must-pass FILE` checks only the listed
  streams, for a decoder still short of the whole suite.

## Keeping the 8-bit instance as fast (lessons, HEVC)

Callgrind, one 720p stream of ours (`axis720.cam.hevc`, release builds,
base 8d77284d9): +1.67 % at first, **+0.48 %** after three fixes:

- **Fold the depth in the `u8` instance:** `BitDepths::of::<T>()` returns
  the constant 8-bit depths for `u8`, so shifts like `14 − BitDepth` are
  constants again. Read depths through it (HEVC: `SliceContext::depths`,
  `PictureState::depths`), never straight from the SPS in hot code.
- **Don't narrow per call:** the `u8` route of a kernel whose `u16` form
  takes wider thresholds calls an internal 8-bit entry taking the wide
  type (`Dsp::hevc_deblock_luma_edge_i16`), not a `try_from` per edge.
- **Two instances double the call sites** of every non-generic helper the
  generic code calls, and LLVM stops inlining single-caller functions:
  HEVC's residual parser left the block decoder (+0.85 %). Forcing
  `#[inline(always)]` only pushed other helpers out. The fix that held:
  make the helper chain generic over `T` (unused) so each instance keeps
  its own single-caller copy (`dec::residual::read::<T>`), and move rare
  paths out of line (`#[cold]` transform-skip / lossless reconstruction).

VVC (`feature/vvc10-perf`, base f02c58fae, callgrind on three foreign
8-bit streams): +0.77..+1.04 % at first, **−0.02..+0.05 %** after two
fixes, both in code that stayed scalar at 8 bits:

- **Call generic instances directly, never through a chosen `fn`
  pointer:** `high_precision_at` picked `interpolate::<S, Taps, N>` into a
  pointer, which kept six out-of-line copies (MC up to +1 %); a `match`
  with direct calls inlines them again.
- **Hoist depth-derived tables out of per-element checks:** a per-limit
  `any` over `vvc_alf_clip_value(index, depth)` did not fold back into
  four compares; one `[i16; 4]` per row and `contains` did (ALF checks
  up to +1 %).

## Status (HEVC)

- JCT-VC HEVC_v1: **147/147** MD5-exact (136 Main / Main Still Picture,
  11 Main 10 incl. `TSUNEQBD_A` with 10-bit luma, 9-bit chroma). The v1
  set has no 4:0:0 stream (4:0:0 is a range-extension format in HEVC).
- Our streams: landing conformance HEVC 27/27 bit-exact (HM, ffmpeg, ours);
  8-bit decode +0.48 % instructions (above).
- `u16` vector tiers: inverse transforms, MC, weighting, SAO
  (`sao::high_simd`, shared with VVC) and intra (`hevc_intra::lanes`,
  `intra_runs::high`, across AVX2, AVX-512, NEON and SIMD128); HEVC
  deblocking (`deblock::hevc_high`, shared `batch::filter` + `short_luma`).
- Fuzzing: `decode_hevc` (ASan), seeded with the existing HEVC corpus and
  the Main 10 conformance streams (`fuzz/build_seeds.py`), 15 min, 3
  workers, 35k runs: no crash, OOM or timeout.
- **2026-11-17 (`feature/ext-hevc-10bit-speed`):**
  - *4-tier `u16` & shared `u8`/`u16` kernels (`AVX2`, `AVX-512`, `NEON`,
    `SIMD128` + `relaxed-simd`, shared with VVC where H.265/H.266 equations
    match):*
    - **Separable MC** (`mc::separable_u16_simd` + `high_depth::vector`):
      4-tier `I16Pairs` `pair_dot` (`madd`) kernels across all 5 HEVC/VVC tap
      families for `predict` (uni), `prep` (14-bit compound), and `bi` (default
      bi-prediction).
    - **HEVC deblocking** (`deblock::hevc_high` + `deblock::batch` +
      `nc-hevc/src/dec/deblock.rs`): 4-tier `u16` `hevc_deblock_luma` and
      4/8-line `hevc_deblock_chroma` sharing `batch::filter` + `short_luma` +
      `samples::{load_u16, store_u16}` (exact up to 11 bits for luma, 12 bits
      for chroma, scalar fallback above), plus `DepthKernels::
      hevc_deblock_luma_pieces` batching validated disjoint 8x8 pieces (16
      lines / 2 pieces on AVX2 `I16x16`, 32 lines / 4 pieces on AVX-512
      `I16x32`) for **both `u8` and `u16`**, and skipping `tc == [0, 0] ||
      beta == 0` luma pieces.
    - **Fused inverse transforms & residual add** (`codec_txfm::inverse_add` +
      `high_depth::inverse` + `simd::{avx2, avx512, neon, simd128}`): 4-tier
      in-register `I32Lanes::add_transposed_u16` and `(1, 1)` DCT DC-only
      `dc_u16`, eliminating per-TU `[0i16; 1024]` (`2 KB`) stack zeroing and
      separate `add_residual_strided` passes.
    - **Weighted prediction & AMP bi-prediction** (`hevc_weight::lanes` +
      `nc-hevc/src/dec/mc.rs`): 4-tier width-specialized Q15 `hevc_weight` for
      `u8`/`u16`, plus `fast_bi` splitting AMP (`12, 24, 48`) default
      bi-predicted PUs into exact power-of-two `hevc_predict_bi` calls instead
      of rounding up both lists into `hevc_weight`.
    - **CABAC & CLI `--discard 1`** (`nc-common/src/{cabac.rs, recycle.rs}` +
      `nc-cli/src/decode.rs`): cold out-of-line `CabacReader::refill` with
      inlined bin/bypass/terminate paths, `MAX_SPARE_PICTURES = 16`, and
      zero-copy `Samples::HighShared` under `--discard 1`.
  - *Verification:*
    - `nc-checkasm --iterations 200`: local `AVX2` ok (`2,778,589` cases), AWS
      native `AVX-512` ok (`2,778,589` cases), Jetson `NEON` ok (`2,933,584`
      cases), Node WASI `+simd128` ok (`2,778,589` cases) and
      `+simd128,+relaxed-simd` ok (`3,040,733` cases); `check_outlined_simd.py`
      `0` outlined SIMD functions across `x86_64`, `aarch64`, and both `.wasm`
      builds.
    - Conformance & identity: `hevc-v1` **`147/147`** (8-bit `136/136`, 10-bit
      `11/11`), `landing_conformance --codecs hevc` **`27/27`**,
      `preset_identity` **`297/297`**, `crowd1080_main10.hevc` MD5
      `25da3fd0f25506be8325da77323c979d` (matches HM 19.0 and `ffmpeg-decode`).
    - Final seeded ASan fuzz of `decode_hevc` (`886` conformance + header seeds
      → `356` merged → `3,256` final corpus, `seed=20261117`, 8 workers,
      `648 s`): **`155,972`** executions (`17,895` edges, `98,425` features),
      `0` crashes, `0` OOMs, `0` timeouts.
  - *Speed (`crowd1080_main10.hevc`, 60 frames, 1080p Main 10 CRF 27 2.02 Mbps,
    single thread):*
    - **Whole-decode Callgrind Ir (`--discard 1`):** `6,666,682,739` →
      **`3,032,772,654`** (**−54.51 %**, **2.20x** faster; **`0.199x`** HM
      19.0's `15,243,836,613` Ir). `WP_A_MAIN10_Toshiba_3`: `768,172,730` →
      **`371,165,078`** (**−51.68 %**, **2.07x** faster).
    - **Per-kernel Callgrind Ir (`crowd1080_main10.hevc`):** separable MC
      `3,516.28M → 1,018.27M` (**−71.04 %**); deblocking `930.45M → 148.60M`
      (**−84.03 %**); weighted prediction `191.25M → 70.48M` (**−63.15 %**);
      inverse transforms + residual add `212.74M → 141.57M` (**−33.45 %**);
      `--discard 1` `memcpy` `206.38M → 35.38M` (**−82.86 %**).
    - **Paired single-thread wall time** (`host-timed.sh`, CPU 14, 7
      interleaved rounds): `--discard 1` `834.18 ms` → **`525.16 ms`** median
      (**−37.04 %**, **1.59x** faster; **`0.716x`** `ffmpeg-decode -threads 1`
      at `733.55 ms`, **`0.218x`** HM 19.0 at `2,403.65 ms`); writing
      `yuv420p10le` to `/dev/null` (`--output /dev/null`) `899.04 ms` →
      **`598.76 ms`** (**`0.825x`** `ffmpeg-decode`'s `725.73 ms`).
    - **8-bit guard (`crowd1080.3000k.ours.hevc.hevc`):** Callgrind
      `7,539,783,712` → **`7,426,571,647`** Ir (**−1.50 %** faster, deblocking
      `523.47M → 368.95M` **−29.52 %**); wall time `633.68 ms → 623.80 ms`
      (**−1.56 %** faster).

## Status (VVC)

- Decoder (`feature/vvc10-dec`, RPR, and 4-tier `u16` SIMD on
  `feature/ext-vvc10`): the general path (`decoder/general.rs`,
  `decoder_blocks`, `decoder_dpb.rs`, the shared `alf.rs` / `sao.rs` /
  `inter.rs` helpers) is generic over `T: Pixel` and takes `DepthKernels`
  instead of `&Dsp`; `decoder::general::Instance { Eight, High }` is chosen
  per coded video sequence (a new SPS flushes the old instance's output into
  `Decoder::earlier`); `next_output()` yields `DecodedPicture` backed by an
  `Arc<Picture<T>>` shared zero-copy with the DPB (`PictureRecycler<T>`
  reclaims buffers once dropped), and the CLI writes 16-bit LE samples for
  deep pictures. Our own streams' canonical path stays 8-bit; `decode` /
  `decode_shown` / `shown` return `Unsupported` / `None` for deep streams.
- Depth arithmetic (each `grep`-able): `Sequence::depth`, `qp_bd_offset`
  (PPS/PH/slice QP ranges, signed `QpY` and the CU QP wrap in
  `quant_groups.rs`, chroma QP tables over `−QpBdOffset..=63`
  (`ChromaQpMapping`), `Qp′` from `transform::qp`, deblocking `qP` less
  `QpBdOffset`), intra mid-grey (`References::gather`, CCLM, LMCS chroma
  scale), weighted prediction (`inter_prediction::combine`/`explicit`),
  BDOF/PROF padding shift, LADF thresholds, SAO `cMax`, ALF clip values.
- JVET conformance (`vvc-v1`: Main 10, Main 10 Still Picture, 4:2:0/4:0:0):
  **224/226** MD5-exact (8-bit 9/9, 10-bit 215/217; only the two field
  streams `FIELD_A_4` and `FIELD_B_2` differ on frame interleaving, see
  `docs/handoff/vvc-foreign-corpus.md`). Foreign 8-bit corpus: **138/138**
  bit-exact; landing conformance VVC **21/21** and HEVC **27/27** bit-exact;
  official `hevc-v1`: **147/147** MD5-exact.
- **4-tier `u16` SIMD (`nc-dsp`, AVX2, Ice Lake AVX-512, ARM64 NEON, WASM
  SIMD128 + relaxed-simd):**
  - *Shared with HEVC:* `HighFns::{predict, prep, bi}` uni/bi separable MC
    and `HighFns::weight` (`high_depth::vector` + `hevc_weight::avx2` /
    `avx512`, serving VVC default bi, BCW and explicit weighted prediction),
    4..32-point DCT-II inverse butterflies (`high_depth::inverse`, extended
    to AVX-512 and SIMD128 alongside AVX2 and NEON), `add_residual`
    (`high_depth::vvc_recon` / `HighFns::add_residual`), `sao::high_simd`
    (EO classes 0..=3 and masked BO), and `intra_runs::high` / `hevc_intra`
    DC/planar/angular building blocks;
  - *VVC-specific (where H.266 equations differ from HEVC):*
    `mc::precision_simd` (uncentred 14-bit `predSamplesLX` for arbitrary
    1..=64 widths including 6-tap luma outer-row elision, packed 4-/8-wide
    multi-row vectors, zero-stack register-sliding 16-/32-wide 2-D passes,
    and an 8-row L1 ring buffer), `mc::rpr` (per-sample 1/1024-pel 32-phase
    RPR scaling), `vvc_geo` (64-angle geometric partition blend),
    `vvc_refinement` (2-/3-vector register-sliding 10-bit DMVR bilinear,
    16-lane `vpmaddwd`/`vpadalq` DMVR SAD search, 16-lane interior-gradient
    BDOF with vectorized 6-tap flow sums, and 4-lane `i32` PROF),
    `vvc_mts` / `codec_txfm::vvc_primary` / `vvc_lfnst` / `vvc_inverse`
    (DST-VII / DCT-VIII up to 32-point, 64-point DCT-II with 32-coeff
    zero-out, LFNST 16x16/16x48, SIMD `vvc_dequantize`, and cached scan
    tables), `vvc_lmcs::high_simd` (16-bin piecewise-linear forward/inverse
    luma reshape), `vvc_deblock` (batched 8-line luma with H.266's 5-/7-sample
    long filter and asymmetrical `[maxP, maxQ]` reaches, plus 8-line CTU-aware
    chroma edges), `vvc_alf::{high_simd, high_classify}` (7x7 12-tap linear
    and clipped luma block-rows with 2-row register schedule and transposed
    25-class filter banks, 5x5 clipped chroma ALF, 7-tap deinterleaved
    CC-ALF, and SIMD Laplacian + 25-class direction/activity derivation), and
    `vvc_intra::high_simd` + `vvc_intra::cclm` (65-mode cubic/Gaussian
    4-tap luma & bilinear chroma angular with wide-angle mapping, PDPC, and
    branchless CCLM).
- **`nc-checkasm` (`check_high_depth` + `check_vvc_high`, 200 iterations):**
  - AWS `c6i.16xlarge` (`x86_64`): `scalar` ok (`2,749,782` cases), `avx2`
    ok (`2,749,782` cases), native `avx512` ok (`2,749,782` cases);
  - Jetson (`aarch64`): native `neon` ok (`2,904,795` cases);
  - Node WASI (`wasm32-wasip1`): `simd128` ok (`2,749,782` cases;
    `3,011,926` cases with `+relaxed-simd`).
- **8-bit decode speed** (callgrind `--discard 1`, release builds against
  `4a5b8dd1b`): `own-q30.266` `362.96M → 363.12M` (**+0.04 %**),
  `vtm-ctc-ldb.266` `2.978G → 2.319G` (**−22.15 %**), `vvenc-ra-medium.266`
  `2.046G → 1.183G` (**−42.18 %**, from zero-copy DPB output, `ReconScratch`
  reuse, 16-lane DMVR/BDOF/bilinear, and cached scan tables).
- **10-bit decode speed** (callgrind `--discard 1`, single thread, release
  builds, Valgrind 3.26 AVX2, MD5-exact to VTM/VVdeC):
  - `CCALF_A_3` (1920x1080 10-bit CTC RA, 33 frames, all Main 10 tools
    active): scalar `96.919G` → Step 1 ALF/CC-ALF `45.774G` → Step 2
    MC/DMVR/BDOF/GPM/RPR `37.420G` → Step 3 transforms/LMCS/scan `30.887G`
    → Step 4–5 SAO + batched deblock `23.91G` → Step 6–7 intra + zero-copy
    DPB + register-sliding MC/ALF/refinement **`18.026G`** (**−81.4 %**,
    **5.38x** speedup; **1.77x** VVdeC's `10.203G`, with CABAC syntax
    parsing now the top share and all `u16` pixel kernels under 30 %);
  - `DEBLOCKING_B_2` (1920x1080 10-bit, 65 frames): scalar `178.734G` →
    **`25.094G`** (**−86.0 %**, **7.12x** speedup; **1.84x** VVdeC's
    `13.617G`);
  - 1080p 10-bit VVenC `--preset medium -q 32` (33 frames, MD5-exact):
    **`12.032G`** vs VVdeC's `7.474G` (**1.61x** VVdeC).
- Fuzzing: `decode_vvc` (ASan), seed 20261117, 12 minutes, three workers,
  38,627 executions over the earlier tiny VVC seeds and 24 seeds from
  twelve small 10-bit conformance streams (`fuzz/build_seeds.py`): no crash,
  OOM or timeout (`~/nanocodec-data/work/vvc10-dec/fuzz`).
- **Next layer: CABAC, 4-tier kernels, and 226/226 conformance (2026-11-17, `feature/ext-vvc-10bit-next`, base `48c9a9e2f`):**
  - **Whole-decode speed (`--discard 1`, single thread, release builds, MD5-exact to VTM/VVdeC):**
    - `CCALF_A_3.bit` (1920x1080 10-bit CTC RA, 33f): Callgrind **`18,031,444,987` (`1.744×` VVdeC) → `13,173,277,283` (`−26.94 %`, `1.274×` VVdeC's `10,339,011,294`, `267.4M` below the `≤ 1.30×` target)**; paired single-thread wall time (`tools/dev/host-timed.sh`, CPU 14, median of 7 interleaved runs) **`2,996.66 ms` → `2,043.75 ms` (`−31.80 %`, `1.190×` VVdeC's `1,717.76 ms`; unloaded median `1,493.93 ms` vs `1,246.46 ms` = `1.199×`)**.
    - `DEBLOCKING_B_2.bit` (1920x1080 10-bit, 65f): Callgrind **`25,099,198,218` (`1.826×` VVdeC) → `17,765,648,613` (`−29.22 %`, `1.292×` VVdeC's `13,745,260,582`, `103.2M` below the `≤ 1.30×` target)**; paired single-thread wall time **`3,738.00 ms` → `2,710.50 ms` (`−27.49 %`, `1.180×` VVdeC's `2,296.78 ms`, min `2,184.50 ms` vs `2,216.72 ms`; unloaded median `1,952.26 ms` vs `1,544.60 ms` = `1.264×`)**.
    - 8-bit VVC guard (`--discard 1`): `crowd_mot17_09.600k.vvc.vvc` (720p8) Callgrind **`4,352,138,376` → `4,318,559,106` (`−0.77 %`)**, wall time `341.20 ms` → `340.11 ms` (`−0.32 %`, `0.333×` VVdeC); `vvenc-ra-medium.266` (720p8) Callgrind **`1,182,328,479` → `1,062,565,928` (`−10.13 %`)**, wall time `76.01 ms` → `68.71 ms` (`−9.61 %`).
  - **Per-category Callgrind breakdown (`base` → `cand` vs VVdeC):**
    - CABAC + syntax & residual parsing (`Parser::*`, `Reader::bin`, `CabacReader`): `CCALF_A_3` `3,068.74M` (`Parser::unit` `1,848.81M` + `Reader::bin` `983.57M` + `transform_selection` `236.37M`) → **`1,503.46M`** (`Parser::residual_unit`, **−51.0 %**, matching VVdeC's `residual_coding_subblock` + `residual_coding` + `last_sig_coeff` `1,791.52M`); `DEBLOCKING_B_2` `2,354.38M` → **`1,233.75M`** (**−47.6 %** vs VVdeC `1,332.46M`). Driven by out-of-line `#[cold] CabacReader::refill` + power-of-two `range == 256` bypass fast path, shifted `u16` dual-window `Context` state (`p0 << 5`, `p1 << 1`), and persistent `CoeffArena` (`entries`, padded `grid`/`pass1` with bounded `Drop` zeroing, `skip_vals`, and `u64` CG bitmasks).
    - High-precision MC & weighting (`mc::precision_simd`, `hevc_weight::lanes`, `inter_prediction`): `DEBLOCKING_B_2` `vvc_luma` `2,006.97M` → **`1,066.65M`** (**−46.9 %** vs VVdeC `1,000.88M`), `vvc_chroma` `1,195.30M` → **`612.90M`** (**−48.7 %**), `weight_u16` `808.96M` → **`467.52M`** (**−42.2 %**); `CCALF_A_3` `vvc_luma` `518.37M` → **`275.41M`** (**−46.9 %**), `vvc_chroma` `345.88M` → **`171.52M`** (**−50.4 %**), `weight_u16` `324.07M` → **`174.27M`** (**−46.2 %**). Driven by `I16Pairs` `pair_dot` (`vpmaddwd` / `i32x4.dot_i16x8_s`) horizontal/vertical passes, zero-phase/1-D shortcuts, direct destination view combination (`combine_into`), and 16-bit Q15 `hevc_weight::lanes` width-specialized (`4/8/16+`) fast paths.
    - DMVR & BDOF refinement (`vvc_refinement`, `refinement.rs`): `DEBLOCKING_B_2` `bdof_u16` + `bilinear_u16` + `dmvr` + `padding` `3,020.26M` → **`1,731.77M`** (`bdof_u16` `984.27M`, `dmvr` `424.40M`, `predict_direct` `323.10M`; **−42.7 %**). Driven by 4-tier SIMD `vvc_bdof_pad` (`8`-/`16`-wide specializations), 16-lane interior BDOF/DMVR, and passing `&[Option<Field>; 2]` by reference across motion/refinement/TMVP.
    - ALF & CC-ALF (`vvc_alf::high_simd`, `alf.rs`, `chroma_alf.rs`): `CCALF_A_3` `clipped_block_row` `1,435.21M` → **`1,003.34M`** (**−30.1 %**, faster than VVdeC's `simdFilter7x7Blk` `1,137.35M`); `DEBLOCKING_B_2` `2,731.72M` → **`1,906.94M`** (**−30.2 %**). Driven by hoisted filter/clip parameter expansion, immediate `shift == 7` narrowing, and persistent `FilterScratch`.
    - Reconstruction, intra, CCLM, deblocking & `libc` memory (`reconstruct.rs`, `vvc_intra::high_simd`, `cclm.rs`, `deblock.rs`, `nc-cli`): `CCALF_A_3` `memcpy` + `memset` `981.58M` → **`517.29M`** (**−47.3 %**), `predict_into` + `gather_into` `1,088.19M` → **`513.95M`** (**−52.8 %**); `DEBLOCKING_B_2` `memcpy` + `memset` `1,472.69M` → **`620.9M`** (**−57.8 %**). Driven by persistent `DecodeScratch<T>`, deferred `PendingMotion` (skipping `MotionField::new` on unreferenced leaf B-pictures), zero-copy `Samples::HighShared` in `nc-cli`, 4-tier `u16` SIMD `vvc_mrl_predict` & `vvc_intra_predict_isp`, `CclmScratch<T>` `Cb`/`Cr` luma template reuse, and run-batched `deblock::apply_luma_no_ladf` with `bs_invariant_along_run`.
  - **Field-pair frame interleaving (`FIELD_A_4`, `FIELD_B_2`):** `decoder_metadata.rs` parses picture-timing SEI `pt_display_elemental_periods_minus1` and `pt_pic_struct` (`FieldParity::{Top, Bottom}`), and `decoder_dpb.rs` (`interleave_fields`) pairs complementary top/bottom `OutputPicture<T>` fields at bump/flush when `sps_field_seq_flag` is set, advancing `vvc-v1` from `224/226` to **`226/226`**.
  - **Verification:** `nc-checkasm --iterations 200` (`0` outlined SIMD functions on ELF/WASM): `avx2` ok (`2,778,866` cases), native `avx512` ok (`2,778,866` cases), Jetson `neon` ok (`2,933,866` cases), Node WASI `simd128` ok (`2,778,866` plain; `3,041,010` `+relaxed-simd`); `vvc-v1` **`226/226`** (8-bit `9/9`, 10-bit `217/217`); `hevc-v1` **`147/147`**; foreign 8-bit VVC **`138/138`**; `landing_conformance --codecs vvc,hevc` **`48/48`**; `preset_identity` **`297/297`**; clippy `-D warnings` clean on `x86_64` (default + `analysis`), `aarch64-unknown-linux-gnu` and `wasm32-wasip1` (`+simd128`); `decode_vvc` ASan fuzz seeded from all 226 conformance vectors (`1,646` seeds, `seed=20261117`, `-fork=4`, `636 s`, **`390,243` execs**, `3,456` corpus entries): `0` crashes, OOMs or timeouts.

## Recipe for the next codec

1. Parse the depths; reject what the profile does not allow.
2. Make the decoding process generic over `T: Pixel` (mechanical: picture
   types gain `<T>`, sample arithmetic goes through `to_i32` /
   `depth.clip_to`), with the depths in the picture state.
3. Route every kernel call through `dsp.at(depth)`; add missing kernels as
   above (generic reference first).
4. Wrap the generic core in an `Instance` enum chosen per sequence.
5. Add the suite to the two `SUITES` tables, build the manifest, run.
6. Prove the 8-bit path unchanged: our streams bit-exact, the 8-bit suite,
   callgrind on one of our streams (≤ +0.5 %).

## AV1 (Main: 8- and 10-bit 4:2:0 and 4:0:0)

Status (2026-11-16): libaom's Main-profile vectors **242/242** MD5-exact
against aomdec (`tools/ci/av1_conformance.sh`, suite `av1-libaom`):
8-bit 176/176, 10-bit 66/66 (the 64 `av1-1-b10-00-quantizer-*`, film
grain `av1-1-b10-23-film_grain-50`, monochrome `av1-1-b10-24-monochrome`).
Argon was not used (its licence and availability were not checked).

- **Structure:** the decoding process is `decoder::Core<T: Pixel>`
  (`SavedFrame<T>`, `tile::FrameDecoder<'_, T>`, `FrameMaps<T>`, the
  prediction scratch, `CdefScratch<T>`, `StripeBoundaries<T>`); the
  public `Decoder` (`decoder/instance.rs`) holds `Instance::{Eight,
  High}` and, before a temporal unit whose sequence header needs the
  other sample type, continues in a new core of that type
  (`Core::successor`: operating point, film grain switch, analysis carry
  over). The scan reads only the OBU headers before the unit's first
  frame (`obu::sequence_header`).
- **API:** the picture-returning and browser calls (`decode`,
  `decode_with_layer`, `decode_all_layers`, `decode_shown`,
  `decode_and_show`, `shown`) stay 8-bit and return `Unsupported` in a
  10-bit sequence (so `nc-web` refuses it rather than showing garbage);
  `decode_any_depth` + `shown_frame` (`nc_common::ShownFrame`) decode and
  show either depth: the CLI and the fuzz driver's command-line path use
  them (16-bit little-endian output, as aomdec).
- **Codec-side depth arithmetic** (nc-av1, each `grep`-able): the
  10-bit dequantiser tables `DC_QLOOKUP_10` / `AC_QLOOKUP_10` (generated
  from libaom) and the coefficient clamp `(1 << (7 + BitDepth)) − 1`
  (`Steps::coefficient_max`; coefficients are `i16` at 8 bits, `i32`
  above: `Av1Pixel::Coefficient`); palette colours of `BitDepth` bits
  (`PaletteState::bits`, colours stored as `u16`); mid-grey monochrome
  chroma `1 << (BitDepth − 1)`.
- **Kernels** (`nc-dsp`, routing `high_depth::av1::Av1Pixel` behind
  `DepthKernels::av1_*`; 10- and 12-bit `u16` SIMD across AVX2, AVX-512,
  and NEON alongside shared `u8`/`u16` paths):
  - inverse transforms: `av1_inverse::high_simd` (`I32Lanes` 10- and 12-bit
    SIMD over `Clamped<V, BITS>` and `InverseSink`, DC-only `eob == 1` fast
    paths, EOB active-row elision and `low8`/`low16` column pruning) against
    `av1_inverse::high` scalar reference; lossless WHT clips at the depth;
  - intra: `IntraEdges<T>`, `BlockEdges<T>`, `av1_intra::high` (`u16`
    directional/transpose/filter-intra patches, plus shared `u8`/`u16`
    rectangular Paeth, 1-pass `pmaddwd` smooth and one-pass `CfL`
    `DepthKernels::av1_cfl_predict`);
  - inter: `av1_mc::high_mc` (`u16` unscaled and scaled 8-tap / bilinear MC
    and 8x8 affine warp) and `av1_mc::high_blend` (saturating `I16Lanes::add_sat`
    compound average, plus shared `u8`/`u16` distance, difference-weighted
    mask, wedge/mask, inter-intra and OBMC blends via `DepthKernels::
    {av1_blend_distance, av1_difference_weight_mask, av1_blend_interintra,
    av1_obmc_blend}`), compound values stored less `av1_compound_bias` (0 at
    8 bits, `1 << 13` above: dav1d's `PREP_BIAS`);
  - deblocking: `deblock::av1_high` (batched 4/6/8/14-tap `u16` SIMD with
    8x8 vertical-edge register transpose and modular `u16` 14-tap smoothing)
    against `deblock::av1::filter_edge_at`;
  - CDEF: `Dsp::cdef_filter_band_u16` (`cdef::{avx2,avx512,neon,direction_*}`:
    shared `CdefSink` interior, edge, dual-chroma 4x4 and `u16` `find_dir`);
  - loop restoration: `av1_restoration::high_lr` (10- and 12-bit 5/7-tap
    Wiener stripe SIMD and shared 8-/16-lane `SgrLanes` self-guided
    restoration, with 12-bit `InterRound0 = 5` and wide `i32` SGR filtered
    rows); superres `upscale_row_at`;
  - film grain: `av1_film_grain::high_simd` (`Dsp::av1_add_film_grain_u16`:
    pre-interpolated `u12` Q15 scaling lookup, SIMD luma/chroma/overlap rows)
    against `Dsp::av1_add_film_grain_at`.
- **Tests:** `high_depth::av1_tests` runs every `u16` route at 8 bits
  against the 8-bit kernels (inverse of every size and type, intra of
  every kind with and without edge filter, MC scaled and unscaled,
  blends, warps, deblocking, CDEF, Wiener and self-guided restoration,
  film grain) and checks 10-bit outputs stay inside the depth.
- **8-bit speed:** callgrind, decode only (`--discard 1`), release builds,
  base 8d2590dd9, outputs identical: crowd 720p of ours 4.070G → 4.018G
  (−1.3 %), crowd 1080p of ours 10.327G → 10.160G (−1.6 %), SVT M12 720p
  2.329G → 2.328G (−0.0 %). First cut +3.3 %: `deblock::PlanePass`'s run
  building and four block-record helpers (`MotionGrid::fill`,
  `EdgeMap::leaf`, `CdefMap::coded_block`, `levels::Walk::new`) left the
  hot paths when two instances called them; making each generic over the
  sample type (unused, `clippy::extra_unused_type_parameters` allowed with
  the reason) gave each instance its own inlined copy and recovered all of
  it, and more (the generic code also inlined differently).
- **Our streams:** landing conformance AV1 218/218 bit-exact (aomdec,
  dav1d, ours).
- **10-bit speed:** a 60-frame 1080p 10-bit SVT stream (crowd, CRF 40,
  2.7 Mbps; `~/nanocodec-data/work/av1-10bit/crowd1080_10bit_svt.ivf`)
  decodes MD5-exact to aomdec. Progression (callgrind `--discard 1`, single
  thread, release builds against dav1d 1.5.4 at **2.47G**):
  - all-scalar first cut: **59.3G** instructions (4.15 s vs dav1d 0.44 s);
  - autovectorised unscaled MC + interior CDEF (`c46743d4a`): **18.30G**
    instructions (2.11 s);
  - full `u16` SIMD across AVX2, AVX-512 and NEON (written by Gemini on
    `feature/gemini-av1-10bit`, on base c46743d4a:
    CDEF interior/edge/dual-chroma/`find_dir`, unscaled/scaled MC + warp +
    compound/OBMC/inter-intra blends, 10/12-bit inverse transforms, Wiener +
    SGR loop restoration, batched 4/6/8/14-tap deblocking, intra/filter-intra/
    `CfL`, and film grain): **4.061G** instructions (**−77.8 %** vs 18.30G,
    **1.64x** of dav1d's 2.47G) and **0.554 s** median wall time vs dav1d's
    **0.389 s** (**1.42x**, paired single-thread runs). All three 8-bit
    reference streams also improved slightly (crowd 720p −0.16 %, crowd 1080p
    −0.15 %, SVT M12 720p −0.51 %).
  `nc-checkasm` (`check_high_depth`) checks every `u16` AV1 kernel family at
  both 10 and 12 bits (plus shared 8-bit blends, rectangular intra and `CfL`)
  against the scalar reference: AVX2 ok (`2,678,020` cases), Intel SDE
  AVX-512 ok (`1,016,506` cases), Jetson ARM64 NEON ok (`2,833,019` cases,
  2026-11-16).
- **Integrated on variance-integration** (2026-11-16, base ccaf81056, the
  seven commits rebased): the `u16` CDEF interior and `HighAv1McFns`
  replace the target-feature-compiled scalar `cdef_interior` / `av1_put` /
  `av1_prep` tables; VP9 keeps its own `vp9_mc` / `vp9_filter`; the
  saturating add is the shared `I16Lanes::add_sat`; the AVX-512 entries are
  installed over the inherited AVX2 table (`HighFns::install_avx512`, called
  from `Dsp::avx512`, Ice Lake tier). Checked on the merged head:
  av1-libaom 242/242 (10-bit 66/66), vp9-libvpx 305/305 (profile 2 2/2),
  `preset_identity` 288/288 streams identical (every codec), checkasm ok
  natively on the build box (scalar, AVX2, AVX-512: 2,723,506 cases), under
  SDE `-icx` and `-spr` (AVX-512), on the Jetson (NEON 2,878,472 cases) and
  under node (SIMD128). Callgrind, release, `--discard 1`, AVX2 code (valgrind
  hides AVX-512), base → merged: crowd 720p 4.0235G → 4.0171G (−0.16 %),
  crowd 1080p 10.1926G → 10.1774G (−0.15 %), SVT M12 720p 2.3295G →
  2.3176G (−0.51 %); the 10-bit stream 18.301G → **4.064G**, 1.64x dav1d
  1.5.4's 2.476G (`--threads 1`, same box).
- **Fuzzing:** `decode_av1` (ASan), seeded with the 66 10-bit vectors
  (`fuzz/build_seeds.py`, 183 seeds) and the existing AV1 corpus
  (`~/nanocodec-data/fuzz/av1-10bit`), 10 min, 3 workers, 15,437 runs: no
  crash, OOM or timeout.
- **Closing the gap to dav1d 1.5.4 (2026-11-17, `feature/ext-av1-10bit-gap`, base `adfe4ebf0`):**
  - **Whole-decode speed (`crowd1080_10bit_svt.ivf`, 60f 1080p 10-bit SVT CRF 40, `--discard 1`, single thread, MD5 `08f7b4ce5d8275fb56f9bbe9988f40d9`):**
    - Callgrind (`release`, Valgrind 3.26 AVX2): **`4,063,606,739` (`4.064G`, `1.642×` dav1d) → `2,999,077,186` (`2.999G`, `1.212×` dav1d's `2,474,251,672`, `−1,064.53M` = `−26.20 %`)**, meeting the `≤ 1.25×` target with `93.7M` headroom.
    - Paired wall time (`tools/dev/host-timed.sh`, CPU 14, median of 7 interleaved single-thread runs): **`0.5498 s` (`1.397×` dav1d) → `0.5110 s` (`−7.06 %`, `1.298×` dav1d's `0.3936 s`; min `485.46 ms` vs `379.46 ms` = `1.279×`)**.
    - 8-bit AV1 (`ours-crowd_mot17_09.ivf`, `--discard 1`): Callgrind **`1,970,845,773` → `1,953,703,705` (`−0.87 %`)**; wall time `0.1790 s` → `0.1833 s` vs dav1d `0.1492 s`.
  - **Per-category Callgrind breakdown (`crowd1080_10bit_svt.ivf`):**
    - MC + compound blend (`av1_mc::high_mc`, `high_blend`, `inter_pred`): `1,314.66M` → **`699.07M`** (`−615.59M` self; `807.58M` incl. `inter_pred` vs dav1d `861.28M`): direct memory-offset even/odd `I16Pairs::pair_dot` (`vpmaddwd` / `i32x4.dot_i16x8_s`) + `interleave_pairs` horizontal convolution eliminating unpack shuffles and YMM register spills in single-pass `v_strip_{1..4}`, 2-rows-per-vector narrow blocks (`v_halves_{1..4}`), const-`R0`/`SHIFT` specialization, packed `average_u16_shift`, and fixed-size heap compound buffers in `PredictionScratch`.
    - `libc` `memcpy`/`memset`/`memmove`: `392.95M` → **`118.79M`** (`−274.17M` vs dav1d `43.29M`): borrowed zero-copy `Samples::{HighViews, HighShared}` in `nc-cli` for `--discard` / deep frames, `O(1)` `first_row` tracking in `CdefSource::drop_rows_before` eliminating `150.9M` superblock-row `memmove`s, `block_info::splat_slice` eliminating ~`1.3M` small PLT `memset` calls, and `PreparedSquare::Unchanged` bypassing redundant intra edge buffer copies.
    - Inverse transforms + recon (`txfm::narrow_inverse`, `av1_inverse`): `193.45M` → **`110.76M`** (`−82.69M` self; `175.61M` incl. `residual`): generalized `NarrowPixel` to guarded 10-bit `u16` (`ROW_BITS = 18`, proved L1 `narrow_row_limit_10` guard with exact 18-bit `wide_row_batch` fallback) plus `av1_dct_nonzero_side(eob)` `8x8`/`16x16` low-square pruning.
    - CDEF + band map (`cdef`): `269.86M` → **`239.21M`** (`−30.64M` self, plus `−150.9M` `memmove` above; faster than dav1d's `277.11M`): dual-chroma `block4_pair_u16` on AVX2/NEON/SIMD128 and 4-tier SIMD128 `HIGH_FNS`.
    - Loop restoration (`av1_restoration::high_lr`): `174.75M` → **`153.96M`** (`−20.79M`): register-sliding column-strip `wiener_stripe` and SIMD128 `HighLrFns`.
    - Intra prediction (`intra_prediction::av1_block`): `114.37M` → **`96.61M`** (`−17.77M` self): lazy `BlockEdges::dc()`, direct stride indexing in `BlockEdges::read`, `PreparedSquare::{Unchanged, Filtered, Upsampled}`, pure `90°`/`180°` fast routing, and zone-specific directional edge preparation.
    - Deblocking (`deblock::av1_high`): `138.26M` → **`126.25M`** (`−12.01M`): const-`SHIFT` specialization, wide 16-/32-row vertical `transpose_groups8` + `v_group_wide`, and SIMD128 tier.
    - Remaining non-kernel shares: Coefficients + MSAC `631.04M`, RefMVs + motion field `87.18M`, tile/mode syntax & other `736.21M`.
  - **Verification:** `nc-checkasm --iterations 200` (`0` outlined SIMD functions on ELF/WASM): `avx2` ok (`2,776,271` cases), native `avx512` ok (`2,776,271` cases, AWS Zen 4), Jetson `neon` ok (`2,931,269` cases), Node WASI `simd128` ok (`2,776,271` plain; `3,038,415` `+relaxed-simd`); `av1-libaom` **`242/242`** (8-bit `176/176`, 10-bit `66/66`); `landing_conformance --codecs av1` **`225/225`**; `preset_identity` **`297/297`**; clippy `-D warnings` clean on `x86_64`, `aarch64-unknown-linux-gnu` and `wasm32-wasip1` (`+simd128`); `decode_av1` ASan fuzz seeded from all 242 conformance vectors (`2,118` seeds, `-fork=4`): two >10-min runs — seed `20261117` (`623 s`, `37,899` execs) and seed `20261118` on exact final head (`626 s`, `18,901` execs; `56,800` total execs, `2,689` corpus entries): `0` crashes, OOMs or timeouts.

## VP9 (profiles 0 and 2: 8-, 10- and 12-bit 4:2:0)

Status (2026-11-16): libvpx v1.16.0's VP9 vectors **305/305** MD5-exact
against vpxdec (`tools/ci/vp9_conformance.sh`, suite `vp9-libvpx`):
profile 0 303/303 (`vp90-2-*`, 8-bit), profile 2 2/2
(`vp92-2-20-10bit-yuv420`, `vp92-2-20-12bit-yuv420`). Profiles 1 and 3
(`vp91-*`, `vp93-*`: 4:4:4, 4:2:2, 4:4:0, 8 of libvpx's vectors) are
unsupported and rejected at the header. The reference is a vpxdec built with
`--enable-vp9-highbitdepth` (`tools/anchors/build_anchors.sh vpxhbd` →
`anchors/x86_64/bin/vpxdec-hbd`; the plain anchor vpxdec rejects profile 2);
241 entries also agree with libvpx's shipped `.md5` files and FFmpeg (the
other 64 change picture size mid-stream, so those checks cannot split them).

- **Structure:** the decoding process is `decoder::Core<T: Pixel>` (the
  former `Decoder`: `StoredFrame<T>`, `FrameDecoder<'_, T>`,
  `BlockScratch<T>`, `Reference<'_, T>`, `InterScratch<T>`, the deblocker
  over `PlaneViewMut<T>`); the public `Decoder` (`decoder/instance.rs`)
  holds `Instance::{Eight, High}`. Before a packet whose first frame is a
  key or intra-only frame of the other sample type (`header::
  signalled_depth`) it continues in a new core (`Core::succeed`: layer
  settings, extractor, analysis, kernels carry over). The stream depth is
  the last key/intra-only frame's; a reference of another depth is
  rejected (libvpx does too).
- **API:** the picture-returning, SVC and browser calls stay 8-bit and
  return `Unsupported` in a deeper stream (`nc-web` refuses it);
  `decode_kept` + `shown_vp9_frame` (`ShownVp9Frame::{Eight, High}`: the
  decoder's picture and visible size, any parity) decode and show either
  depth. The CLI packs deep frames as 16-bit little-endian; the fuzz
  driver's CLI path reads both.
- **Codec-side depth arithmetic** (nc-vp9, each `grep`-able): the profile
  and `ten_or_twelve_bit` (`header::read_profile`, `read_color_config`;
  profile 0 intra-only frames are 8-bit); 10/12-bit dequantiser tables
  `DC_QUANT_10/12`, `AC_QUANT_10/12` (`Steps::at`, generated from libvpx by
  `tools/codegen/gen_vp9_tables.py`); category 6 token extra bits 14/16/18
  (`coeff::categories`, `CATEGORY6_HIGH12`); coefficients `i16` at 8 bits,
  `i32` above (`Vp9Pixel::Vp9Coefficient`), dequantised with a 64-bit
  product (`coeff::dequantize`); the unavailable intra edge values `mid ∓ 1`
  (`recon::BASE_OFFSET`); lossless WHT added at the depth
  (`recon::add_lossless`, residual stored in the depth's coefficient type).
- **Kernels** (`nc-dsp`, routing `high_depth::vp9::Vp9Pixel` behind
  `DepthKernels::vp9_*`; the `u16` side is each family's scalar reference
  made generic, the 8-bit wrappers call the same source at 8 bits):
  intra `vp9_intra::predict_at` (no-edge DC `mid`, TM clip at the depth;
  libvpx's `highbd_*_predictor`s are otherwise the 8-bit arithmetic);
  MC `vp9_mc::{vp9_convolve_into_at, vp9_convolve_scaled_at}` (each pass
  clipped to the depth, `vpx_highbd_convolve8`); inverse
  `vp9_txfm::vp9_inverse_add_high` over `InverseDepth::{Eight, High}`
  (16-bit stage wrap vs 32-bit stages with 64-bit products, the shared
  DCT graphs with a `Wide` lane, the ADST generated generic by
  `tools/codegen/gen_vp9_adst.py`; libvpx's zeroing of 1-D inputs of 2^25
  or more is not reproduced: valid streams never reach it); deblocking
  `vp9_deblock::vp9_filter_edge_at` (limits and flatness `<< (bd − 8)`,
  `filter4`'s signed range `±128 << (bd − 8)`). None of AV1's deeper
  kernels fits: AV1 rounds 2-D prediction at intermediate precision (VP9
  clips per pass), uses 12-bit cosines, and its 13-tap deblocking differs
  from VP9's 15-tap one.
- **Tests:** `high_depth::vp9_tests`: every `u16` route at 8 bits equals the
  8-bit kernel (intra all modes and sizes, MC every filter/phase/average,
  scaled MC, inverse every size and type, deblocking every width), and 10-
  and 12-bit outputs stay inside the depth.
- **8-bit speed:** callgrind, decode only (`--discard 1`), release builds,
  base 525303c1d, outputs identical: crowd 720p of ours 1.9699G → 1.9664G
  (−0.18 %), crowd 1080p of ours 7.4675G → 7.4654G (−0.03 %), vpxenc
  `--rt` 720p 3.0988G → 3.0887G (−0.33 %). No inlining fix was needed: the
  helpers the block decoder calls (`BlockPosition::new`) became generic with
  the frame decoder, so each instance keeps its own copy.
- **Our streams:** landing conformance VP9 215/215 bit-exact (vpxdec,
  ffmpeg, ours).
- **10-bit speed:** yardstick `~/nanocodec-data/work/vp9-p2/crowd720_10bit.ivf`
  (crowd 720p, 30 frames, vpxenc high-bit-depth `--good --cpu-used=4`
  1.5 Mbps, built from `build/vpxhbd-v1.16.0/vpxenc`; MD5-identical to
  vpxdec). The first all-scalar cut zeroed two whole-block buffers per
  call (a 71x64 MC intermediate, now an 8-row ring; a 32x32 inverse
  residual for every size, now per size): on `vp92-2-20-10bit` that halved
  the instructions. Vector tiers (`high_depth::vector`, AVX2 and NEON,
  `HighFns::{vp9_mc, vp9_filter}`): MC is `vp9_mc::rows_at`, whole-row
  multiply-adds per width class; deblocking is `vp9_deblock::
  filter_lines_at`, groups of 8 lines with every filter computed per lane
  and selected (the per-line form stays for footprints at the plane edge).
  Callgrind (gate build) 3.83G → 2.54G (−34 %): MC 1.39G → 0.89G,
  deblocking 1.35G → 0.94G (release numbers and the 8-bit release
  callgrind of this commit not taken: the machine was overloaded; the u8
  code is unchanged by it). Lessons: no closures and no
  `array::map` inside the generic references (each was compiled out of
  line, outside the ISA's target features: the first MC cut ran 10 %
  more instructions than scalar, the deblocking split into per-filter
  functions 23 % more). `nc-checkasm` (`check_high_depth`) compares the
  VP9 MC (every filter, width, zero and fractional phases, averaging) and
  deblocking (every width and direction) tables with the scalar ones at
  10 bits: AVX2 ok on the PC (2,673,629 cases), NEON ok on the Jetson
  (2,828,628 cases, 2026-11-16). Remaining by profile: deblocking 37 %
  (the vertical edges' gather/scatter and short runs), MC 33 %, block
  decode 5 %, coefficients 3 %; then the inverse transforms (scalar).
- **Fuzzing:** `decode_vp9` (ASan), seeded with the two profile 2 vectors
  (`fuzz/build_seeds.py`, 25 seeds incl. header-only ones) and the existing
  VP9 corpus (`work/dec-fuzz/corpus4k/vp9`; session corpus in
  `~/nanocodec-data/fuzz/vp9-p2`), 10 min, 3 workers, 37,877 runs: no
  crash, OOM or timeout.
- **2026-11-17 (`feature/ext-vp9-10bit-speed`):**
  - *Open fuzz item closed first:* unmodified `decode_vp9` (ASan) on base
    `f599d3867`, seeded from all 305 `vp9-libvpx` vectors (`1,766` raw seeds
    → `327` merged), `seed=20261117`, 4 workers, `648 s`: **`222,861`**
    executions (`9,810` edges), `0` crashes, `0` OOMs.
  - *4-tier `u16` SIMD (`AVX2`, `AVX-512`, `NEON`, `SIMD128` + `relaxed-simd`):*
    - **Deblocking** (`deblock::vp9_high` + `deblock::av1_high`, routed via
      `HighFns::vp9_filter`): shares `av1_high::{narrow_lanes, smooth_lanes,
      load_h, store_h, load_v_tile, store_v_tile}` (`I16x8Tiles` 8x8 transpose
      on vertical edges, contiguous 8/16/32-lane runs on horizontal edges),
      with early `any_nonzero` exit on `active`, `flat` and `hev` masks so
      inactive/non-flat 16-tap blocks skip `wide8`/`wide16` work entirely.
    - **8-tap & bilinear MC** (`vp9_mc_high` + `av1_mc::high_mc`, routed via
      `HighFns::vp9_mc`): shares `av1_mc::high_mc::{TapSpan, h_dot, v_dot_src}`
      (`I16Lanes::acc_mul_add2` `madd` tap pairs) with VP9's per-pass
      `(sum + 64) >> 7` rounding and `[0, (1 << bd) − 1]` saturation, plus
      `(0, 0)` copy/avg and 1-D horizontal-only / vertical-only fast paths and
      an 8-row L1 ring buffer for 2-D filters.
    - **Inverse transforms** (`vp9_inverse::high_simd` + `vp9_inverse::packed`,
      routed via `HighFns::vp9_inverse`): 4-tier `I32Lanes` 4x4..32x32
      DCT/ADST/WHT kernels sharing `packed::{adst, corner_dct}` and
      `HighAv1InverseFns::dc` (`eob == 1` `(1, 1)` DCT shortcut), with proved
      `i32` input bounds (`SAFE_BOUND = 12_000` for 32x32, `24_000` for
      4x4..16x16) falling back cleanly to 64-bit `vp9_inverse_add_high`.
    - **CLI `--discard 1`** (`nc-cli/src/decode.rs`): zero-copy
      `Samples::{HighViews, HighShared}` skips packing `u16` output planes to
      little-endian bytes when frames are discarded.
  - *Verification:*
    - `nc-checkasm --iterations 200`: local `AVX2` ok (`2,778,460` cases),
      AWS native `AVX-512` ok (`2,778,460` cases), Jetson `NEON` ok
      (`2,933,455` cases), Node WASI `+simd128` ok (`2,778,460` cases) and
      `+simd128,+relaxed-simd` ok (`3,040,604` cases); `check_outlined_simd.py`
      `0` outlined SIMD functions on `x86_64`, `aarch64`, and both `.wasm`
      builds.
    - Conformance & identity: `vp9-libvpx` **`305/305`** (8-bit `303/303`,
      10-bit `1/1`, 12-bit `1/1`), `landing_conformance --codecs vp9`
      **`215/215`**, `preset_identity` **`297/297`**, `crowd720_10bit.ivf`
      MD5 `6b07942f6a1208bf3f50d007ce069ea2` (matches `vpxdec-hbd`).
    - Final seeded ASan fuzz of `decode_vp9` over the new `u16` kernels
      (`2,313` conformance + header seeds → `516` merged → `1,493` corpus,
      `seed=20261118`, 3 workers, `651 s`): **`14,919`** executions
      (`10,981` edges, `57,941` features), `0` crashes, `0` OOMs, `0` timeouts.
  - *Speed (`crowd720_10bit.ivf`, 30 frames, 720p Profile 2 10-bit, single
    thread, `--discard 1`):*
    - **Whole-decode Callgrind Ir:** `2,614,654,857` → **`762,899,369`**
      (**−70.82 %**, **3.43x** faster; **`0.847x`** `vpxdec-hbd --noblit
      --threads=1` at `900,561,451` Ir).
    - **Per-kernel Callgrind Ir:** deblocking `953.71M` (`940.04M` kernel) →
      **`101.03M`** (**−89.41 %**, vs `vpxdec-hbd` `390.91M`); 8-tap/bilinear
      MC `1,056.54M` → **`192.83M`** (**−81.75 %**: `w4` `85.64M → 27.90M`,
      `w8` `208.63M → 51.58M`, `w16` `328.36M → 37.39M`, `w32`
      `285.39M → 40.29M`, `w64` `148.52M → 35.66M`); inverse transforms
      `81.81M` → **`16.50M`** (**−79.83 %**); `--discard 1` `memcpy`
      `78.27M` → `< 5M`.
    - **Paired single-thread wall time** (`host-timed.sh`, CPU 14, 9
      interleaved rounds × 5 loops): `221.05 ms` → **`82.50 ms`** median
      (**−62.68 %**, **2.68x** faster; **`1.010x`** `vpxdec-hbd`'s
      `81.69 ms`).
    - **8-bit guards:** Callgrind `crowd720.1000k.vpxrt.vp9.ivf`
      `3,070.44M → 3,070.44M` (**−0.0002 %**),
      `crowd720.1000k.svc-l2t1.vp9.ivf` `2,885.51M → 2,885.50M`
      (**−0.0004 %**); wall time `250.10 ms → 250.34 ms` (**+0.09 %**).
## AV2 (general decoder: 8-, 10- and 12-bit 4:2:0)

Status (2026-11-27): every 10-bit stream of the AV2 check corpus that avmdec
v1.0.0 and dav2d 237229e (its 16-bit build, `build_anchors.sh dav2dhbd` →
`dav2d-hbd`) agree on decodes bit-exact: 12 of 12 (2 dav2d test vectors,
10 avmenc v1.0.0 streams: ai/ldp/ra/min/minai of two clips,
`NC_AV2_TAG=10bit tools/dev/av2_foreign/encode.sh ... --bit-depth=10`);
`tools/dev/av2_foreign/compare.py` runs them with the 8-bit corpus. 12-bit
is decoded but not checked (avmdec v1.0.0 refuses it).

- **Structure:** the decoding process is `general::decoder::Core<T:
  Av2Sample>` (`general/sample.rs`: `Av2Sample: Pixel + Av2Pixel`), the
  block layer `Tile<'_, '_, T>` with `Planes<T>`, `InterScratch<T>` and
  coefficients `Coefficient<T>` (`i16` at 8 bits, `i32` above:
  `nc_dsp::av2_dec::coefficient`); the public `general::instance::Decoder`
  holds `Instance::{Eight, High}` and switches before a temporal unit whose
  sequence header needs the other type (`Core::successor`), showing what the
  old instance still had queued first. The subset tile decoder (our own
  8-bit streams) is reached only from the `u8` core
  (`tile_decoder::Workspace::as_eight`, `Av2Sample::as_eight`).
- **API:** `decode`, `decode_ref`, `decode_shown` and `shown` stay 8-bit and
  return `Unsupported` (or `None`) in a deeper sequence; `shown_frame`
  (`nc_common::ShownFrame`) shows either depth: the CLI uses it (16-bit
  little-endian output, as avmdec's).
- **Depth arithmetic** (dav2d's 16bpc template; each `grep`-able): sequence
  `bit_depth_idc` → `SequenceHeader::high_bit_depth` (dav2d `hbd`),
  `max_qindex` 255 + 48·hbd and `base_q_idx` of 8 + 1 bits; segment and
  delta-q clamps at `max_qindex`; coefficient clamp `(1 << (bd + 7)) − 1`
  (`coefficient_max`); deblocking thresholds `q_threshold_at` /
  `side_threshold_at`; CDEF through the shared u16 band driver (strengths
  and damping scaled inside); CCSO band shift `bd − max_band_log2`
  (`classifier_at`); GDF window normalised to 10 bits and `gdf_add` shift
  `12 − bd`; restoration class model step rounded by `bd − 8`; palette
  colours of `bd` bits (stored `u16`); film grain through
  `Dsp::av2_add_film_grain_u16`; intra (`ipred`) and transforms (`itx`,
  `stx`, CCTX) generic in nc-dsp; MC kernels were already generic.
- **Kernels for `u16`:** scalar generic references (deblocking
  `Dsp::av2_deblock_edge_at`, morph, block copy, warp, MC, GDF add); the
  8-bit instance keeps every SIMD route (`Av2Sample::eight` / `eight_mut`
  pick the 8-bit kernel where one exists, the other branch folds away).
  10-bit SIMD is not done yet.
- **8-bit speed** (release callgrind, `--discard 1`, base 5f2e7909a):
  our own 360p stream 861.55M → 862.69M (+0.13 %); avmenc 360p ldp
  353.39M → 353.05M (−0.10 %), ai 272.70M → 273.99M (+0.47 %), ra
  887.08M → 895.89M (+0.99 %: optical-flow refinement and the GDF error
  kernel compile differently in the generic instance; the regression sums
  now take a constant block side, `opfl::regressions`). 10-bit ra of the
  same clip: 1.37G (scalar `u16` kernels).
  **Restored (2026-11-27, `av2-8bit-speed`):** the cost was the optical-flow
  gradient loop (`opfl_refine_mv`): a closure per sample with clamped
  indices kept 3-4 bounds checks per sample, and the generic build added
  one more (+4.5M instructions on pan ra; the GDF part is +0.4M, a split of
  `gdf::filter` across `restore`, not a kernel change). The gradients now
  run per row on fixed-size spans (`gradient_span::<N>`) and zipped row
  slices, with no per-sample checks. Release callgrind, `--discard 1`, all
  builds re-measured on the build box (pre-generic 2b34561f0 / cdb901bec /
  main 36583de57 / fix): pan_jaad ra 914.32M / 922.70M / 926.96M /
  **819.05M**; crowd ra 837.93M / 843.96M / 846.82M / **760.44M**; bodycam
  ra 224.75M / 225.66M / 227.34M / **223.81M**; the ai and ldp streams use
  no optical flow and are unchanged by the fix (cdb901bec cost ai +0.21 to
  +0.39 %, ldp -0.03 to +0.46 %; main's ldp is 0.5 to 1.2 % above
  cdb901bec from later decoder features, not the sample type). Output
  identical: the corpus 98 of 128 with avmdec and dav2d, 19 more with
  avmdec, every 10-bit stream included; `av2_foreign` tests pass.
- **Corpus result** (`compare.py`, this branch): 74 of 116 bit-exact with
  avmdec and dav2d, 12 of them 10-bit.

## H.264 (High 10 and High 10 Intra, frames)

- ITU-T H.264.1: the 7 progressive High 10 / High 10 Intra streams
  (FREH10-1, FREH10-2, PPH10I1..5) MD5-exact against JM (ffmpeg agrees);
  PPH10I6/7 are MBAFF (interlace is out of scope). 8-bit: unchanged
  (every progressive Main and High stream, landing conformance h264).
- The codec pattern as above: `nc-h264/src/decoder/core.rs` is the
  decoding process over `T: H264Sample` (`sample.rs`: `Pixel` plus the
  coefficient type, `i16` / `i32`, and the routing of the kernels the 8-bit
  instance calls directly: the interpolation handles, the macroblock
  residual add, `Intra_8x8`); `Decoder` holds the parameter sets and an
  `Instance` (`Eight` / `High`) switched at an IDR picture of the other
  depth. `push_nal` / `next_output` (`DecodedPicture`) / `flush` decode any
  depth; `decode` / `decode_shown` are 8-bit only.
- H.264's depth arithmetic in the codec: `QpBdOffset` (QP′ for scaling,
  `QPY` wrap eq. 7-37, slice QP range, chroma `qPI` clip at
  `−QpBdOffsetC`), deblocking QPs down to −36 (`deblock.rs`, table biased by
  36), PCM samples of `BitDepth` bits, weighted-prediction offsets
  `<< (BitDepth − 8)`, intra mid value and `Clip1`, mid-grey 4:0:0 chroma.
- Since 2026-11-27 up to 14 bits (High 4:4:4 Predictive: `mb_qp_delta`
  ±44, levels up to 2^21) on the same `u16` instance, with 4:2:2 and 4:4:4:
  `docs/handoff/chroma-formats.md`.
- The `u16` kernels are the scalar references (no vector tier yet).

## Next (state 2026-11-17)

- **Landed (b14d78fc4) & completed on `feature/ext-vp9-10bit-speed`:** closed
  the pre-edit `decode_vp9` ASan fuzz (`222,861` runs, `0` crashes), added
  4-tier (`AVX2`, `AVX-512`, `NEON`, `SIMD128` + `relaxed-simd`) `u16` VP9
  deblocking (`I16x8Tiles` vertical transpose + horizontal runs), `madd`
  8-tap/bilinear MC, and vector-lane 4x4..32x32 inverse transforms, cutting
  `crowd720_10bit.ivf` decode from `2.615G` to **`762.90M`** Ir (**−70.82 %**,
  **`0.847x`** `vpxdec-hbd`) and `221.05 ms` to **`82.50 ms`** (**−62.68 %**,
  **`1.010x`** `vpxdec-hbd`), with post-edit `decode_vp9` ASan fuzz green.

## Browser WASM deep output (review branch, 2026-11-16)

`feature/ext-wasm10` adds nc-web native-depth metadata/word output and a
reused eight-bit display conversion, plus profile-led SIMD128 tiers in
the existing AV1, HEVC/VVC and VP9 u16 families. See
[the review handoff](ext-wasm10.md) for scope, exactness and performance
evidence; the branch is reserved for coordinator merge.

## VVC range extension (12 bits; 16 open)

Part 2 of the chroma-format brief (branch `vvc-rext`, merged by the VVC
chroma agent). H.266 2nd edition §7.3.2.22, A.3.5:

- Headers: the RExt profile ids (Main 12 2/10/66, Main 12 4:4:4 34/42/98,
  Main 16 4:4:4 35/43/99), GCI's additional bits (six range-extension
  constraint flags), `sps_range_extension()` (`Sequence::range`), and the
  slice header's `sh_ts_residual_coding_rice_idx_minus1` and
  `sh_reverse_last_sig_coeff_flag`. Chroma QP tables span `QpBdOffset` 48.
- Residual coding (`decoder_blocks/coeff.rs` `RiceContext`): the extended
  Rice derivation (`baseLevel` 5/10/15 by depth and slice type, the
  32/128/512/2048 shift ladder), persistent Rice adaptation (`StatCoeff`
  per component, reset with the contexts at slice, tile and WPP row
  starts; `HistValue` for template positions outside the block, VTM's
  count), reverse last position, the slice's TS Rice parameter, and the
  escape code's prefix limit `32 − log2TransformRange`.
- Extended precision: coefficients beyond 16 bits are stored as `i32`
  (`CoeffArena::wide`, spans flagged `WIDE_SPAN`; version 1 levels stay
  `i16`), the residual walk and the escape decode are monomorphised on the
  range-extension tools (`Walk<EXT>`, `remainder::<EXT>`), and
  blocks scale and transform through `nc_dsp::VvcExtendedBlock`
  (`codec_txfm/vvc_extended.rs`: scalar, i64 dequantisation clipped to
  `log2TransformRange` bits, first stage clipped likewise, second shift
  `range + 5 − BitDepth`, residual saturated to 16 bits as VTM's `Pel`).
  The 16-bit kernels take depths up to 12 without it (`bdShift` stays
  within the 32-bit product clamp).
- Filters: SAO `SaoOffsetVal << (BitDepth − 10)`; ALF at 12 bits through
  the scalar references and 32-bit Laplacian sums; LADF thresholds summed
  in 32 bits.
- Reference: VTM built with `ENABLE_HIGH_BITDEPTH` (the extended-precision
  streams make the default build fail) at
  `work/standards-eval/src/VTM-hbd/bin/DecoderAppStatic` on the build box;
  the suite is `vvc-rext` (`conformance_fetch.py --suite vvc-rext`, the
  2nd edition FDIS set, 118 streams, 116 in the manifest).
- 16 bits (`VVC bit depth above 12`): open. Residuals reach 17 bits and the
  high-precision inter samples 18 (`shift1 = Min(4, BitDepth − 8)`), past
  the `i16` buffers of reconstruction, BDOF/DMVR/PROF, GPM and weighting;
  ALF clipping values pass `i16`. The parse of the 16-bit streams also
  diverged before the refusal was added (not investigated).
- Checks (2026-11-27, landing head): `vvc-rext` 72/116 (12-bit 72/72: Main
  12 1/1, Main 12 Intra 1/1, Main 12 Still Picture 1/1, Main 12 4:4:4 28/28,
  Main 12 4:4:4 Intra 8/8, Main 12 4:4:4 Still Picture 14/14, and the 19
  12-bit streams of the Main 16 4:4:4 profile; 16-bit 0/44 refused),
  `vvc-v1` 272/272.
- 4:2:0 speed (callgrind, release with fat LTO, build box, base
  d9846cea4): QUANT_C_2 2524.5M → 2563.9M (+1.56 %), our `cbr24` VVC
  stream 1401.80M → 1401.63M (−0.01 %). Over the ~0.5 % budget on the
  general path: the regular residual parse (`read_into` + the walk) is
  +35M; it was +90M (+3.5 %) before the walk and escape decode were
  monomorphised and version 1 levels went back to `i16`. Open: find the
  rest (per-block Rice state, the `(pos, raster)` regular list, the
  reverse-last branch are the suspects, not measured one by one).
