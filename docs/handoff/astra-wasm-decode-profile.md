# WASM own-stream decoder profiles

2026-11-14. Audit landed separately as `ba981fb2`; runtime baseline `a812a89e`. Release plain SIMD128 module uses the first `tools/web/build.sh` recipe with cargo-capped -j4, fat LTO. Node v22.21.1, CPU14, exclusive host-timing lock. Fresh crowd_mot17_09 1280x720,150frames,Default,CBR600,intra-period300,one stream per codec. Producer/scalar oracle frozen at `fea384fd`. All four WASM decoded I420 SHA256 values match native scalar exactly. Build/stream provenance and raw profiles: `/home/mark/nanocodec-data/work/astra-wasm-decode-audit/`.

V8 Inspector CPU profiler (same profiler as node --cpu-prof),100us sampling, enabled after a hash pass and three warmups. Twenty decode passes/codec; constructor/free included in profile window but outside timed decode loops. No RGBA/display/hash/compilation in measured loops. Percentages are sampled self time, weighted by corresponding timeDelta, divided by all window samples. Inlined work belongs to enclosing symbols. Profile times include profiling overhead and are not adoption evidence.

| Codec | Profiled minimum ms/frame | 1-minute load before → after |
|---|---:|---:|
| h264 | 1.533 | 32.11 → 29.26 |
| hevc | 1.777 | 29.26 → 30.28 |
| av1 | 3.058 | 30.28 → 32.15 |
| vp9 | 2.122 | 32.15 → 31.41 |

## H264

| Kernel symbol | Whole-window self % |
|---|---:|
| `nc_dsp::deblock::simd128::luma` | 7.07 |
| `nc_dsp::deblock::simd128::chroma_pair` | 4.02 |
| `nc_dsp::mc::simd128::h264_luma_phase::<nc_dsp::simd::simd128::I16x8, 16usize, 16usize, 0usize, 0usize>` | 3.07 |
| `nc_dsp::codec_txfm::simd128::wide::h264_add_scaled_8x8` | 2.57 |
| `nc_dsp::mc::simd128::h264_chroma_class::<nc_dsp::simd::simd128::I16x8, 8usize, 8usize, 0usize>` | 2.48 |
| `<nc_dsp::dispatch::Dsp>::h264_deblock_mb_luma` | 1.62 |
| `<nc_dsp::dispatch::Dsp>::h264_deblock_mb_chroma` | 1.02 |
| `nc_dsp::codec_txfm::simd128::wide::h264_add_scaled_4x4` | 0.74 |
| `nc_dsp::mc::simd128::h264_chroma_class::<nc_dsp::simd::simd128::I16x8, 8usize, 8usize, 5usize>` | 0.63 |
| `nc_dsp::codec_txfm::simd128::wide::h264_add_scaled_mb` | 0.62 |
| `nc_dsp::mc::simd128::h264_luma_phase::<nc_dsp::simd::simd128::I16x8, 16usize, 16usize, 2usize, 3usize>` | 0.49 |
| `nc_dsp::mc::simd128::h264_luma_phase::<nc_dsp::simd::simd128::I16x8, 16usize, 16usize, 0usize, 2usize>` | 0.47 |
| `nc_dsp::mc::simd128::h264_luma_phase::<nc_dsp::simd::simd128::I16x8, 16usize, 16usize, 2usize, 1usize>` | 0.46 |
| `nc_dsp::mc::simd128::h264_luma_phase::<nc_dsp::simd::simd128::I16x8, 16usize, 16usize, 3usize, 2usize>` | 0.41 |

Largest decoder/control symbols (not claimed as DSP): `<nc_h264::decoder::Decoder>::decode_slice_data` 9.53%; `<nc_h264::decoder::inter::InterContext>::block` 7.94%; `<nc_common::cabac::CabacReader>::decision` 7.00%; `nc_h264::decoder::recon::reconstruct` 5.50%; `<nc_h264::decoder::deblock::RowDeblocker>::filter_through` 5.22%; `nc_h264::decoder::mb::skip` 3.52%; `<nc_h264::decoder::cabac_syntax::CabacSyntax as nc_h264::decoder::syntax::MbSyntax>::mvd` 2.85%; `<nc_h264::decoder::intra::Edge>::gather` 2.46%; `nc_h264::decoder::deblock::mb_edges::<nc_h264::decoder::deblock::deblock_rows::{closure#3}::{closure#0}>` 2.33%; `nc_h264::decoder::intra::predict_nxn` 2.07%.

## HEVC

| Kernel symbol | Whole-window self % |
|---|---:|
| `nc_dsp::deblock::simd128::hevc_luma` | 8.55 |
| `nc_dsp::codec_txfm::simd128_inverse::hevc_add16` | 5.74 |
| `nc_dsp::sao::simd128::apply` | 2.47 |
| `nc_dsp::mc::separable_simd128::put::<nc_dsp::mc::HevcLumaTaps, 8usize, 4usize, 16usize, 8usize>` | 2.41 |
| `nc_dsp::mc::separable_simd128::put::<nc_dsp::mc::HevcLumaTaps, 8usize, 4usize, 64usize, 8usize>` | 2.27 |
| `nc_dsp::mc::separable_simd128::put::<nc_dsp::mc::HevcLumaTaps, 8usize, 4usize, 32usize, 8usize>` | 1.99 |
| `<nc_dsp::dispatch::Dsp>::predict` | 1.59 |
| `nc_dsp::codec_txfm::simd128_inverse::hevc_add32` | 1.55 |
| `nc_dsp::mc::separable_simd128::put::<nc_dsp::mc::HevcChromaTaps, 4usize, 2usize, 8usize, 8usize>` | 1.53 |
| `nc_dsp::codec_txfm::simd128_inverse::hevc_add8` | 1.40 |
| `nc_dsp::mc::separable_simd128::put::<nc_dsp::mc::HevcChromaTaps, 4usize, 2usize, 32usize, 8usize>` | 1.28 |
| `nc_dsp::deblock::simd128::hevc_chroma` | 1.08 |
| `nc_dsp::mc::separable_simd128::put::<nc_dsp::mc::HevcChromaTaps, 4usize, 2usize, 16usize, 8usize>` | 1.03 |
| `<nc_dsp::dispatch::Dsp>::hevc_deblock_luma_edge` | 0.79 |

Largest decoder/control symbols (not claimed as DSP): `<nc_hevc::dec::ctu::SegmentDecoder>::block` 18.50%; `<nc_hevc::dec::loop_filter::LoopFilter>::advance` 10.43%; `<nc_hevc::dec::ctu::SegmentDecoder>::quadtree` 7.09%; `<nc_hevc::dec::ctu::SegmentDecoder>::prediction_unit` 5.87%; `<nc_hevc::dec::picture::PictureState>::available` 3.93%; `<nc_common::cabac::CabacReader>::decision` 3.64%; `<nc_hevc::dec::picture::PictureState>::mark_edges` 3.45%; `<nc_hevc::dec::ctu::SegmentDecoder>::transform_tree` 2.06%.

## AV1

| Kernel symbol | Whole-window self % |
|---|---:|
| `nc_dsp::cdef::simd128_interior::block::<8usize>` | 12.27 |
| `nc_dsp::deblock::runs::simd128::av1` | 9.47 |
| `nc_dsp::cdef::simd128::find_dir` | 7.81 |
| `nc_dsp::cdef::simd128_interior::block::<4usize>` | 6.58 |
| `nc_dsp::txfm::simd128_inverse::inverse_16` | 3.22 |
| `nc_dsp::mc::av1_simd128::put_taps::<16usize, 8usize, 3usize, 6usize, nc_dsp::mc::av1_simd128::Raw<*mut u8>>` | 1.99 |
| `<nc_dsp::dispatch::Dsp>::cdef_filter_band` | 1.97 |
| `nc_dsp::mc::av1_simd128::put_taps::<8usize, 8usize, 3usize, 6usize, nc_dsp::mc::av1_simd128::Raw<*mut u8>>` | 1.55 |
| `<nc_dsp::cdef::CdefSource>::fill_rows_to` | 1.41 |
| `nc_dsp::mc::av1_simd128::put_taps::<32usize, 8usize, 3usize, 6usize, nc_dsp::mc::av1_simd128::Raw<*mut u8>>` | 1.31 |
| `<nc_dsp::dispatch::Dsp>::av1_put_samples` | 1.13 |
| `nc_dsp::mc::av1_simd128::put::<nc_dsp::mc::Regular, 64usize, 8usize>` | 0.94 |
| `<nc_dsp::intra_prediction::av1_block::BlockEdges>::read` | 0.93 |
| `nc_dsp::txfm::simd128_inverse::inverse_32_sparse` | 0.89 |

Largest decoder/control symbols (not claimed as DSP): `<nc_av1::backend::decoder::tile::FrameDecoder>::inter_modes` 7.93%; `nc_av1::backend::decoder::coefficients::read` 7.71%; `<nc_av1::backend::decoder::tile::FrameDecoder>::deblock_until` 3.62%; `<nc_av1::backend::decoder::tile::FrameDecoder>::partition` 3.60%; `<nc_av1::backend::decoder::tile::FrameDecoder>::inter_block` 2.87%.

## VP9

| Kernel symbol | Whole-window self % |
|---|---:|
| `nc_dsp::vp9_mc_simd::driver::by_width::<nc_dsp::vp9_mc_simd::simd128::widening::Simd128, 195u8, false>` | 18.07 |
| `nc_dsp::vp9_loop_filter::packed::run::<nc_dsp::lpf_bytes::simd128::B, 16usize>` | 17.95 |
| `nc_dsp::vp9_inverse::packed::simd128::inverse_add` | 5.32 |
| `nc_dsp::vp9_loop_filter::packed::run::<nc_dsp::lpf_bytes::simd128::B, 8usize>` | 4.96 |
| `nc_dsp::vp9_mc_simd::driver::by_width::<nc_dsp::vp9_mc_simd::simd128::widening::Simd128, 165u8, false>` | 3.62 |
| `nc_dsp::vp9_intra::simd128::predict` | 1.43 |
| `<nc_dsp::dispatch::Dsp>::vp9_filter_edge` | 1.10 |
| `<nc_dsp::dispatch::Dsp>::vp9_convolve_mode` | 0.68 |
| `nc_dsp::vp9_loop_filter::packed::run::<nc_dsp::lpf_bytes::simd128::B, 4usize>` | 0.62 |
| `<nc_dsp::dispatch::Dsp>::vp9_inverse_add` | 0.56 |
| `<nc_dsp::dispatch::Dsp>::vp9_convolve_into` | 0.46 |
| `<nc_dsp::dispatch::Dsp>::vp9_intra_predict` | 0.32 |
| `nc_dsp::vp9_loop_filter::packed::simd128::filter` | 0.30 |
| `nc_dsp::vp9_mc_simd::simd128::convolve` | 0.28 |

Largest decoder/control symbols (not claimed as DSP): `<nc_vp9::decoder::frame::FrameDecoder>::decode_block` 16.14%; `<nc_vp9::decoder::frame::FrameDecoder>::reconstruct_inter_plane` 8.29%; `<nc_vp9::decoder::loopfilter::FilterContext>::plane::<<nc_vp9::decoder::loopfilter::Deblocker>::filter_row::{closure#1}>` 6.20%.

## Decisions

Largest priorities: AV1 CDEF (block8 12.27%,block4 6.58%,direction7.81%) and VP9 loop filtering (16-tap17.95%,8-tap4.96%) / MC (main specialization18.07%). HEVC luma deblock8.55%; H264 luma/chroma deblock7.07/4.02%. Small scalar gaps are not automatically leading opportunities: VP9 intra1.43%; AV1 restoration is insignificant on this stream.

Trials reuse packed lane/tile infrastructure for VP9 filtering, examine WASM CDEF/HEVC deblock, and wire existing H264 intra8x8 where applicable. Decide each separately with scalar/checkasm exactness and >=1% whole-decode improvement using minima of seven interleaved unprofiled Node rounds, reporting load. No runtime speedup claimed here.
