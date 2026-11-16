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
| `BorderStores<T = u8>` | border extension stores |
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
| `predict_high_precision` (uncentred 14-bit `predSamplesLX`, 2..=64 sides, alternate half filter; H.266 §8.5.6.3.2) | VVC | `mc::precision::high_precision_at` |
| `vvc_geometric_blend` (`shift1 = Max(5, 17 − BitDepth)`, §8.5.7.3) | VVC | `vvc_geo::blend_at` |
| `vvc_dmvr_bilinear` (`shift1 = BitDepth − 6`, 10-bit output at every depth, §8.5.3.2.2) | VVC | `vvc_dmvr::bilinear_at` |
| `vvc_bdof` (`shift4 = Max(3, 15 − BitDepth)`, §8.5.6.5) | VVC | `vvc_bdof::scalar_at` |

  Depth-independent, called on `Dsp` directly at every depth: `vvc_dmvr`
  (searches the 10-bit bilinear output), `vvc_prof_refine` (14-bit in and
  out; `dILimit = 1 << Max(13, BitDepth + 1)` is 8192 up to 12 bits, H.266
  §8.5.6.4). `nc_dsp::emulate_edges` is generic over the sample type (copies
  only). The VVC 14-bit `i16` intermediates hold depths up to 12.
| `hevc_intra_angular`, `hevc_intra_planar` | HEVC | `hevc_intra::reference::{angular, planar}` (no depth: no clip) |
| `hevc_inverse_add` | HEVC | `high_depth::inverse` (shared butterflies, second shift `20 − BitDepth`) + `high_depth::add_residual` |
| `hevc_deblock_luma_edge`, `hevc_deblock_chroma_edge` (`tC`, `β` as `i16`, already scaled) | HEVC | `deblock::scalar::{hevc_luma_edge_at, hevc_chroma_edge_at}` |
| `sao_edge_apply`, `sao_band_apply_masked` (`SaoOffsetVal` as `i16`) | HEVC, VVC | `sao::scalar::{apply_at, band_at}` |
| `vvc_deblock_luma_segment`, `vvc_deblock_luma`, `vvc_deblock_chroma_edge`, `vvc_deblock_chroma` (`beta`, `tc` as `i32` at the depth: `vvc_deblock_beta(β′, depth)`, `vvc_deblock_tc(tC′, depth)`, H.266 §8.8.3.6.2) | VVC | `vvc_deblock::{luma_edge_at, luma_at, chroma_edge_at, chroma_at}` |
| `vvc_alf_filter_block_row`, `vvc_alf_laplacians`, `vvc_alf_classify::<T>` (activity shift `BitDepth + 4`), `vvc_alf_filter_clipped_row`, `vvc_alf_filter_chroma_row` (`limits` = `vvc_alf_clip_value(idx, depth)`, §7.4.3.18), `vvc_alf_cross_row` (correction clip `±2^(BitDepth − 1)`, §8.8.5.7); at most `VVC_ALF_MAX_BIT_DEPTH` = 10 | VVC | `vvc_alf::{filter_block_row_at, laplacians_at, classify_at, clipped_row_at, chroma_row_at, cross_row_at}` |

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
- `u16` vector tiers: inverse transforms, MC and weighting (above);
  deblocking, SAO and intra are still the scalar references.
- Fuzzing: `decode_hevc` (ASan), seeded with the existing HEVC corpus and
  the Main 10 conformance streams (`fuzz/build_seeds.py`), 15 min, 3
  workers, 35k runs: no crash, OOM or timeout.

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
  `DepthKernels::av1_*`; the `u16` side is each family's scalar
  reference made generic, with the depth):
  - inverse transforms: `av1_inverse::high` (libaom's high-bit-depth
    stage ranges: row `BitDepth + 8`, column `Max(BitDepth + 6, 16)`,
    on the shared 1-D graphs through a clamping lane type); lossless WHT
    clips at the depth;
  - intra: `IntraEdges<T>`, `BlockEdges<T>` (no-neighbour base, edge
    upsampling and filter intra clip at the depth), CfL at the depth;
  - inter: `av1_mc::convolve::predict_scalar` / `predict_compound_scalar`
    (every scaled and unscaled case), compound values stored less
    `av1_compound_bias` (0 at 8 bits, `1 << 13` above: dav1d's
    `PREP_BIAS`, so libaom's high-bit-depth compound range fits `i16`),
    every blend adds it back (`av1_blend_*_at`, `mask_kernels::blend_row_at`);
    difference-weighted masks round by `BitDepth − 8 + InterPostRound`;
    warp (`av1_warp_at`), OBMC and inter-intra blends are convex (no clip);
  - deblocking: `deblock::av1::filter_edge_at` (thresholds and the narrow
    filter's signed range scaled by `BitDepth − 8`, as libaom's
    `aom_highbd_lpf_*`);
  - CDEF: `Dsp::cdef_filter_band_at` (strengths `<< (BitDepth − 8)`,
    damping `+ (BitDepth − 8)`, direction search on samples shifted down
    to 8 bits, luma primary strength adjusted after scaling, the primary
    taps by the unscaled parity), padded 16-bit windows, scalar filter;
  - loop restoration: `Av1LoopRestoration::apply_at` (Wiener intermediate
    clamp at the depth, self-guided variance of the sums rounded to 8-bit
    precision, `B` from the full sum), one driver over `RowKernels`
    (`Kernels` at 8 bits, `DeepKernels` above); superres `upscale_row_at`;
  - film grain: `Dsp::av1_add_film_grain_at` (grain templates in `i16`
    with `GrainMin..=GrainMax` and the shift `12 − BitDepth + grain_scale_shift`,
    the interpolated scaling function, clips and offsets at the depth),
    one driver over `GrainRows`.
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
  decodes MD5-exact to aomdec. All-scalar first cut: 59.3G instructions
  (callgrind), 4.15 s against dav1d's 0.44 s (one thread, loaded PC); MC
  was 64 %, CDEF 12 %, `memset` 10 % (a 64x64 `i32` buffer zeroed for every
  inverse transform: the high-depth inverse is now instantiated per
  transform size). Vector tiers added, the generic references written as
  whole-row operations and compiled under AVX2 / NEON (`high_depth::
  vector`, as HEVC's MC): unscaled AV1 MC (`av1_mc::convolve::
  unscaled_put_at` / `unscaled_prep_at`, every kernel side, 128 tiled by
  64, dual filters; scaled and 2-sample blocks stay on the scalar
  reference) and the CDEF of interior blocks (`cdef::scalar::interior_rows`,
  on the line buffer; edge blocks keep the padded window). Now 18.3G
  instructions, 2.11 s; dav1d 2.47G. Remaining by profile: CDEF interior
  26 % (autovectorised per tap; intrinsics would pay), MC prep 20 %, loop
  restoration 9 %, the decoder's compound blends 7 % (scalar), inverse
  transforms 11 % (scalar), coefficients 3 %, deblocking 2 %.
  `nc-checkasm` (`check_high_depth`) compares every ISA's `u16` AV1 MC and
  CDEF with the scalar table at 10 bits: AVX2 ok on the PC, NEON ok on the
  Jetson (2,828,496 cases, 2026-11-16).
- **Fuzzing:** `decode_av1` (ASan), seeded with the 66 10-bit vectors
  (`fuzz/build_seeds.py`, 183 seeds) and the existing AV1 corpus
  (`~/nanocodec-data/fuzz/av1-10bit`), 10 min, 3 workers, 15,437 runs: no
  crash, OOM or timeout.

## Next (state 2026-11-16, after 645d67a44)

- **AV1 10-bit speed** (optional, by profile above): intrinsics for the
  CDEF interior filter and the AV1 MC prep/put (dav1d's 16 bpc asm is the
  model), then the decoder's compound blends, loop restoration and the
  inverse transforms on vector lanes.
- **VP9 profile 2** (owner scope step 2): libvpx's list has two vectors,
  `vp92-2-20-10bit-yuv420.webm` and `vp92-2-20-12bit-yuv420.webm` (12-bit is
  profile 2 too, so the `u16` instance must take 12 bits); `vp91-2-04-*`
  are profile 1 (8-bit 4:4:4 / 4:2:2 / 4:4:0), outside 4:2:0. Plan as the
  recipe: parse the depth (`bit_depth` in the uncompressed header for
  profiles 2/3), add a `vp9-libvpx` listed suite (as `av1-libaom`,
  `tools/conformance/vp9_manifest.txt`, reference `vpxdec --i420`), make
  `nc-vp9`'s decoder generic over `T: Pixel` (recon, loop filter; kernels
  `vp9_intra_predict`, `vp9_convolve_into` / `_avg_into` / `_scaled_into`,
  `vp9_inverse_add` (libvpx high-bit-depth transforms do not wrap to 16
  bits), `vp9_filter_edge` (thresholds `<< (bd − 8)`), `emulate_edges`
  (generic already)), the 10/12-bit dequantiser tables and the high-depth
  `cat6` token bits (14 + 2·(bd − 8)).

