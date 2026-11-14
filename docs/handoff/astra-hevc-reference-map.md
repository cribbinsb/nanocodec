# HEVC MC and prediction-copy reference map — 2026-11-14

Source preparation only, based on integration `90174de5`. No kernel changes, build, timing, or performance claim. Wait for the new Jetson Default profile tables and the coordinator's >2% kernel shortlist. The >=0.5% whole-encoder adoption threshold and one-attempt limit remain in force.

## Reference availability

Pinned kvazaar: `tools/anchors/versions.env`, v2.3.2, commit `6040962bed5cc68c5ad01234c38c08b8b2822068`, BSD-3-Clause. On Jetson:

- Source: `~/nanocodec-data/anchors/aarch64/src/kvazaar-v2.3.2`.
- Archive: `~/nanocodec-data/anchors/aarch64/lib/libkvazaar.a`, SHA256 `5813d3701f2c208f8497c1ade628a60fab06ef4c10840752bce88a0411730b9f`.
- Exported symbols confirmed with nm: `kvz_sample_quarterpel_luma_generic`, `kvz_sample_octpel_chroma_generic`, both `_hi_generic` variants, and `kvz_pixels_blit`.
- Interpolation registration (`src/strategies/strategies-ipol.c`) installs generic C and optional AVX2 only. There is no native NEON interpolation implementation in this pin. Generic C compiled on ARM must be labelled **generic C on ARM**, even if the compiler auto-vectorizes parts.

Official upstream was checked read-only on 2026-11-14: master `9cf31e73785fe796bd8d62a27315a82665eef8c7` (commit date 2026-11-12). Its recursive tree still has generic, AVX2, SSE2, SSE4.1 and Altivec strategy directories, with no ARM/NEON-named paths. Its interpolation registration is byte-identical to the pin, and the complete `BLIT_PIXELS_CASE`/`kvz_pixels_blit` implementation is also byte-identical. No newer native NEON interpolation/copy implementation was found in official upstream. References: [interpolation registration](https://github.com/ultravideo/kvazaar/blob/9cf31e73785fe796bd8d62a27315a82665eef8c7/src/strategies/strategies-ipol.c), [copy implementation](https://github.com/ultravideo/kvazaar/blob/9cf31e73785fe796bd8d62a27315a82665eef8c7/src/image.c). Saved API tree/commit evidence: `work/astra-hevc-reference-map/upstream-kvazaar.json`.

## Our interfaces and exact kvazaar contracts

| Operation | nc-dsp entry / implementation | Reference and comparison boundary |
|---|---|---|
| Luma uni-prediction | `Dsp::predict` / `predict_samples`, `Filter::HevcLuma`; `mc::ConvolveFn`, width-specific 4/8/16/32/64 | `kvz_sample_quarterpel_luma_generic`; same 8 taps, phases 0..3, 8-bit clipped output. Kvazaar supports width/height <=64. |
| Chroma uni-prediction | Same, `Filter::HevcChroma`; NEON `separable_family<HevcChromaTaps,4>` | `kvz_sample_octpel_chroma_generic`; same 4 taps, phases 0..7. Kvazaar local intermediate is chroma LCU-sized, so restrict reference width/height <=32, even though our generic table can address64. |
| Integer-position MC copy | `mc::generic::hevc`, `(0,0)` branch: strided row `copy_from_slice` | `kvz_pixels_blit`, used by kvazaar's integer-MV reconstruction. Do not force identity phases through its always-two-pass interpolation function as the copy baseline. |
| Prediction-to-reconstruction square copy | `nc_dsp::copy_square<N>` / `copy_square_view<N>`; caller `nc-hevc/backend.rs::copy_prediction<N>` | `kvz_pixels_blit`; disjoint buffers, same strides, N=4/8/16/32/64. Both contain fixed-size square row copies; kvazaar also collapses fully contiguous rectangles to one memcpy. |
| Dynamic plane copy | `Dsp::copy_plane`, `block_copy::CopyFn` | `kvz_pixels_blit` only for identical strided rectangles. Keep ingest/border/SAO copies separate from prediction copies. |
| Centered high-precision prediction | `Dsp::predict_compound`, `PrepFn`, `mc::generic::hevc_prep` | `_hi_generic` returns uncentered six-fractional-bit values; not directly identical to our centered i16 representation. Explicit centering and extreme-value proof required. No exactness claim yet. |

`ConvolveFn` is `unsafe fn(src:&[u8], src_stride:usize, dst:&mut[u8], dst_stride:usize, h:usize, frac_x:usize, frac_y:usize)`; width is fixed in the table. Our source starts at the top-left **padded window**. Kvazaar's source pointer starts at the nominal output sample: add `3*src_stride+3` for luma or `src_stride+1` for chroma. Both must see the identical padded samples. Our window covers `(w+taps-1) × (h+taps-1)`. Keep border extension/gather outside a kernel-only comparison; `nc-hevc/inter.rs::with_window` handles reference placement and fallback gathering before DSP dispatch.

Kvazaar signature is `void fn(const encoder_control_t*, kvz_pixel* src, int16_t src_stride, int width, int height, kvz_pixel* dst, int16_t dst_stride, int8_t hor_flag, int8_t ver_flag, const int16_t mv[2])`. Source functions do not dereference the encoder or use the horizontal/vertical flags. They select phase from the low two/three MV bits and always perform both passes, including identity taps. Therefore their output contract is comparable for 1-D phases but their work is larger; disclose this, do not call it a matched optimized 1-D kernel. Normal strides must fit positive int16. Confirm the existing archive's 8-bit build when constructing the eventual probe; source defaults `KVZ_BIT_DEPTH=8` and `kvz_pixel=u8`.

Both coefficient tables match `mc/mod.rs::HEVC_LUMA/HEVC_CHROMA`. At 8 bits the first pass has shift0, then kvazaar's `((vertical_sum >> 6)+32)>>6` equals our `(vertical_sum+2048)>>12`, followed by clipping. The `_hi` path omits final rounding/clipping and uses `vertical_sum>>6`. Our prep subtracts8192 to keep overshoot representable. The uncentered value can exceed i16 (documented maximum33150); do not treat an ordinary signed subtraction of an already narrowed `_hi` result as a proven oracle. A wide scalar reference or explicit modular-centering proof and extreme fixtures are needed.

## Actual current NEON paths

`mc/neon.rs::mc_fns` installs ordinary NEON luma/chroma and, after dotprod detection, replaces luma with `mc/neon_dotprod.rs::hevc_luma_fns` for all five widths. Its `predict<W>` routes `fx==0` to generic NEON; nonzero horizontal phase uses signed dot products, and 2-D uses `vertical_2d<W,8>` with an eight-row sliding window and widening vertical multiply-adds. Chroma remains generic NEON. Preserve this actual dispatch in a probe; benchmarking only the fallback would misrepresent the A78AE production path.

The existing dotprod luma optimization is already adopted: module docs record five-pair 300-frame HEVC bodycam/crowd CPU savings2.04%/1.51%, exact streams. It is not a new candidate. `copy_square<N>` already performs one block bounds check and fixed-size unaligned row moves. Integer MC's separate dynamic row-copy branch must not be conflated with those already-specialized reconstruction copies.

## Permitted native-NEON alternative: VVdeC with explicit HEVC coefficients

Pinned VVdeC source is local at `anchors/x86_64/src/vvdec-d261469`, commit `d2614690cf13ceee1631dd6d30141755b8a689de`, Clear BSD. `source/Lib/CommonLib/arm/neon/InterpolationFilter_neon.cpp` provides genuine NEON `simdFilter_neon<N,isVertical,isFirst,isLast>` with an explicit `TFilterCoeff*` and `ClpRng`. This can be a **VVdeC NEON arithmetic reference using HEVC coefficients**, never labelled kvazaar. Use N=8 or4, exact HEVC tables, bitdepth8, clipping0..255, and disable DMVR/bilinear/small-block VVC mode selection.

Normalization is source-derived, not assumed: `IF_FILTER_PREC=6`, `IF_INTERNAL_PREC=14`, `IF_INTERNAL_OFFS=8192`. At bitdepth8:

- Single-pass final: `isFirst=true,isLast=true`, shift6, offset32.
- First horizontal pass of 2-D: first=true,last=false, shift0, offset-8192; retain centered intermediate.
- Final vertical pass: first=false,last=true, shift12, offset2048+(8192*64). The centering cancels because HEVC taps sum64, leaving the same rounded result as ours.
- A non-final vertical pass uses shift6, offset0 and retains the centered prep convention.

The source pointer is nominal output origin and the function subtracts `(N/2-1)` taps along its filtering axis. A two-pass adapter must position both source and intermediate origins correctly. Use the generic coefficient-taking interface first; do not assume all fused VVC-specific small-block paths accept HEVC's full eight-tap support.

**Material contract difference:** VVdeC `Pel` is i16 in this build, including source and final destination. Our HEVC source/destination are u8. A whole-call comparison must include widening/narrowing and workspace costs; an isolated arithmetic comparison may prepare Pel outside timing only if explicitly labelled as such. VVdeC `simdFilterCopy_noDMVR_neon<true,true>` copies16-bit pixels, so it is not an equivalent u8 prediction-copy baseline. No reference adapter has been built or exactness-tested yet; no VVenC availability claim is needed because this pinned permitted NEON implementation is already present.

## Earlier trials to avoid repeating

- `hevc-faster.md`: Jetson non-temporal `stnp` border stores passed NEON checkasm but were not landed: paired ratio0.999 overall (lowlight1.002,crowd0.992,bodycam1.003). This was border storage, not interpolation; do not reopen as an unmeasured generic copy idea.
- `hevc.md`: copying only rows read by SAO-filtered CTBs cost about+1% instructions; most CTBs needed filtering. Not a prediction-copy baseline.
- `hevc-faster.md`: fused `Dsp::reconstruct_i32` replacing HEVC reconstruct was not landed (+0.2%); AVX2 packed staged rows gave about-0.5% instructions with wall time in noise. Different kernels, not evidence for a NEON MC change.
- Exact ARM zero-residual TU prediction copies are already specialized (prototype5d4b881 evidence in `work/overnight/hevc-copy-fixed-native/`, old Fast CPU reductions0.70–0.98%). Preserve that improvement.
- The prior shared HEVC prep compatibility trials were superseded by centered-predictor correctness fixes (`762c0c66` family). Keep8192 centering and extreme overshoot semantics; do not revive an uncentered narrowed interface.

Artifacts: `work/astra-hevc-reference-map/kvazaar-src` is a read-only source copy from the pinned Jetson tree; upstream source/commit evidence is alongside. No native or remote jobs were started. Profile-driven shapes, call counts, baseline cycles and targets remain pending.
