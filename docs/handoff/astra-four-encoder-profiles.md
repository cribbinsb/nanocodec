# Jetson Default encoder kernel profiles

Verified source `a54cb042`; private commit-stamped profiling build, fat LTO / one codegen unit, final CLI debuginfo 0, dependency debuginfo 2. Each codec uses three 1280×720 chart clips, 150 frames, CBR 600 kb/s, buffer 1000 ms, intra period 300, core 3. Lowlight/bodycam use 30000/1001 fps; crowd uses 30 fps. No preset override: Default.

Samples are user cycles at 4000 Hz under the exclusive Jetson lock. Tables use self cost, not inclusive call-stack cost. Percentages derive from raw sample periods; the aggregate weights each clip by a separate unprofiled cycle count. M cycles/frame estimates apply those shares to the unprofiled counts. Every observed named `nc-dsp` symbol is listed; any symbol above 2% in **any** clip is marked for comparison. This is a cycle profile, not a block-size or call-count histogram. Inlined helper costs remain charged to their containing compiled symbol. Library copies are shown separately without assigning every copy to prediction.

Raw profiles, complete symbol JSON and command/binary manifests: `~/nanocodec-data/work/astra-four-encoder-profiles/`. HEVC reference availability and representation limits: [reference map](astra-hevc-reference-map.md).

## HEVC Default

Unprofiled M cycles/frame (lowlight / crowd / bodycam): 28.701 / 30.726 / 40.167.

| Named kernel (nc_dsp prefix omitted) | Lowlight % | Crowd % | Bodycam % | Weighted % | Est. M cycles/frame | >2% any clip |
|---|---:|---:|---:|---:|---:|:---:|
| `codec_txfm::neon::staged16_bounded` | 5.568 | 4.984 | 3.338 | 4.489 | 1.490 | yes |
| `codec_txfm::neon::staged32_bounded` | 0.766 | 2.955 | 6.143 | 3.610 | 1.198 | yes |
| `diff::neon_dotprod::variance::<32>` | 2.414 | 2.501 | 3.690 | 2.955 | 0.981 | yes |
| `sao::neon::stats` | 3.177 | 2.565 | 1.717 | 2.400 | 0.797 | yes |
| `codec_txfm::neon::wide::hevc_quantize_from` | 1.887 | 2.131 | 2.834 | 2.344 | 0.778 | yes |
| `diff::neon_dotprod::subpel::<32>` | 1.608 | 1.358 | 3.182 | 2.166 | 0.719 | yes |
| `mc::neon_dotprod::predict::<32>` | 1.522 | 1.465 | 2.867 | 2.047 | 0.679 | yes |
| `mc::neon_dotprod::predict::<16>` | 1.922 | 2.201 | 1.796 | 1.957 | 0.650 | yes |
| `diff::neon_dotprod::variance::<16>` | 1.743 | 2.280 | 1.698 | 1.890 | 0.628 | yes |
| `diff::neon_dotprod::subpel::<16>` | 1.793 | 2.020 | 1.766 | 1.852 | 0.615 | yes |
| `pixel::neon_dotprod::sad_grid_best_x4::<2>` | 0.758 | 1.689 | 2.662 | 1.813 | 0.602 | yes |
| `deblock::neon::hevc_luma` | 0.840 | 1.578 | 1.891 | 1.492 | 0.495 |  |
| `diff::neon_dotprod::variance::<64>` | 2.146 | 2.071 | 0.573 | 1.489 | 0.494 | yes |
| `pixel::neon_dotprod::sad_scan_16x16_even_rows` | 0.478 | 1.281 | 2.088 | 1.375 | 0.456 | yes |
| `pixel::neon::sad_quads_8x8_row` | 1.528 | 1.302 | 1.059 | 1.269 | 0.421 |  |
| `mc::neon_dotprod::predict::<64>` | 1.434 | 1.269 | 0.795 | 1.125 | 0.374 |  |
| `diff::neon_dotprod::subpel::<64>` | 1.498 | 1.029 | 0.690 | 1.027 | 0.341 |  |
| `codec_txfm::neon::hevc_dequantize` | 0.645 | 1.011 | 0.950 | 0.881 | 0.292 |  |
| `mc::neon::separable_w16::<mc::HevcChromaTaps, 4>` | 0.472 | 0.498 | 1.287 | 0.809 | 0.269 |  |
| `codec_txfm::neon::wide::hevc_idct16_bounded` | 0.858 | 0.925 | 0.500 | 0.734 | 0.244 |  |
| `pixel::neon::keep_min` | 0.312 | 0.486 | 1.068 | 0.671 | 0.223 |  |
| `mc::neon::separable_w32::<mc::HevcChromaTaps, 4>` | 0.771 | 0.715 | 0.488 | 0.640 | 0.212 |  |
| `pixel::neon::satd_8x8_tiles` | 0.261 | 0.704 | 0.809 | 0.618 | 0.205 |  |
| `mc::neon::separable_w8::<mc::HevcChromaTaps, 4>` | 0.482 | 0.718 | 0.515 | 0.568 | 0.189 |  |
| `pixel::neon_dotprod::sad_grid_best_64x64::<2>` | 0.123 | 0.427 | 0.915 | 0.536 | 0.178 |  |
| `codec_txfm::neon::wide::hevc_fdct8` | 0.846 | 0.550 | 0.280 | 0.526 | 0.175 |  |
| `pixel::neon::sad_wide::<64>` | 0.477 | 0.532 | 0.555 | 0.525 | 0.174 |  |
| `sao::neon::apply` | 0.793 | 0.566 | 0.238 | 0.499 | 0.166 |  |
| `sample::neon_dotprod::moments_row::<8>` | 0.511 | 0.569 | 0.429 | 0.496 | 0.165 |  |
| `pixel::neon::sad_w8` | 0.645 | 0.598 | 0.306 | 0.494 | 0.164 |  |
| `codec_txfm::neon::wide::hevc_idct32_bounded` | 0.155 | 0.272 | 0.728 | 0.422 | 0.140 |  |
| `<dispatch::Dsp>::sad` | 0.599 | 0.439 | 0.235 | 0.403 | 0.134 |  |
| `hevc_intra::neon::angular` | 0.308 | 0.432 | 0.448 | 0.403 | 0.134 |  |
| `pixel::neon::sad_wide::<16>` | 0.477 | 0.424 | 0.313 | 0.395 | 0.131 |  |
| `sample::neon::downscale_2x` | 0.364 | 0.425 | 0.347 | 0.376 | 0.125 |  |
| `<dispatch::Dsp>::variance` | 0.417 | 0.341 | 0.299 | 0.346 | 0.115 |  |
| `hevc_intra::neon::planar` | 0.137 | 0.325 | 0.409 | 0.305 | 0.101 |  |
| `diff::neon_dotprod::variance_w8` | 0.398 | 0.333 | 0.188 | 0.293 | 0.097 |  |
| `codec_txfm::neon::wide::hevc_fdct32` | 0.288 | 0.283 | 0.202 | 0.252 | 0.084 |  |
| `codec_txfm::neon::wide::hevc_idct8_bounded` | 0.374 | 0.297 | 0.111 | 0.244 | 0.081 |  |
| `<dispatch::Dsp>::predict` | 0.235 | 0.271 | 0.201 | 0.233 | 0.077 |  |
| `diff::neon::sse_8x8_row` | 0.277 | 0.164 | 0.231 | 0.224 | 0.074 |  |
| `diff::neon::residual_w16::<false>` | 0.264 | 0.253 | 0.132 | 0.207 | 0.069 |  |
| `deblock::neon::hevc_chroma` | 0.098 | 0.164 | 0.307 | 0.203 | 0.067 |  |
| `<dispatch::Dsp>::hevc_forward_staged_unless_zero` | 0.127 | 0.207 | 0.131 | 0.154 | 0.051 |  |
| `pixel::neon::sad_wide::<32>` | 0.067 | 0.145 | 0.209 | 0.148 | 0.049 |  |
| `<dispatch::Dsp>::residual` | 0.107 | 0.126 | 0.084 | 0.104 | 0.034 |  |
| `codec_txfm::neon::wide::hevc_fdct16` | 0.106 | 0.113 | 0.061 | 0.090 | 0.030 |  |
| `<dispatch::Dsp>::hevc_forward` | 0.128 | 0.099 | 0.041 | 0.084 | 0.028 |  |
| `diff::neon::residual_w32::<false>` | 0.010 | 0.072 | 0.146 | 0.084 | 0.028 |  |
| `<dispatch::Dsp>::sao_edge_stats_sampled` | 0.079 | 0.055 | 0.084 | 0.074 | 0.024 |  |
| `diff::neon::residual_w8::<false>` | 0.108 | 0.099 | 0.028 | 0.073 | 0.024 |  |
| `dispatch::block_slice` | 0.017 | 0.066 | 0.064 | 0.051 | 0.017 |  |
| `<dispatch::Dsp>::sad_scan_16x16_even_rows_at` | 0.017 | 0.024 | 0.084 | 0.046 | 0.015 |  |
| `pixel::neon::sad_w4` | 0.019 | 0.062 | 0.021 | 0.033 | 0.011 |  |
| `<dispatch::Dsp>::new` | 0.030 | 0.009 | 0.028 | 0.023 | 0.008 |  |
| `diff::neon::residual_w32::<true>` | 0.038 | 0.009 | 0.020 | 0.022 | 0.007 |  |
| `codec_txfm::neon::wide::hevc_fdst4` | 0.038 | 0.009 | 0.020 | 0.022 | 0.007 |  |
| `diff::neon::variance_w4` | 0.049 | 0.000 | 0.000 | 0.014 | 0.005 |  |
| `codec_txfm::neon::wide::hevc_fdct4` | 0.019 | 0.018 | 0.007 | 0.014 | 0.005 |  |
| `border_store::fill` | 0.008 | 0.009 | 0.020 | 0.013 | 0.004 |  |
| `<dispatch::Dsp>::sad_grid_best_64x64_at` | 0.000 | 0.024 | 0.013 | 0.013 | 0.004 |  |
| `<dispatch::Dsp>::hevc_deblock_chroma_edge` | 0.000 | 0.018 | 0.014 | 0.011 | 0.004 |  |
| `codec_txfm::neon::wide::hevc_idst4` | 0.029 | 0.000 | 0.006 | 0.011 | 0.004 |  |
| `<dispatch::Dsp>::sse_8x8_row` | 0.010 | 0.018 | 0.000 | 0.008 | 0.003 |  |
| `diff::neon::residual_w8::<true>` | 0.000 | 0.018 | 0.007 | 0.008 | 0.003 |  |
| `pixel::neon::satd_4x4_tiles` | 0.019 | 0.000 | 0.000 | 0.006 | 0.002 |  |
| `codec_txfm::neon::wide::hevc_idct4` | 0.010 | 0.000 | 0.000 | 0.003 | 0.001 |  |
| `diff::neon::residual_w4::<false>` | 0.010 | 0.000 | 0.000 | 0.003 | 0.001 |  |
| `<dispatch::Dsp>::residual_sad` | 0.010 | 0.000 | 0.000 | 0.003 | 0.001 |  |
| `<dispatch::Dsp>::sad_quads_8x8_row` | 0.010 | 0.000 | 0.000 | 0.003 | 0.001 |  |
| `diff::neon::residual_w16::<true>` | 0.010 | 0.000 | 0.000 | 0.003 | 0.001 |  |
| `sample::scalar::downscale_2x_row` | 0.000 | 0.008 | 0.000 | 0.003 | 0.001 |  |
| **Total named DSP self cost** | 43.747 | 48.613 | 52.368 | 48.725 | 16.176 | |
| Library: `__memcpy_generic` | 1.582 | 1.689 | 1.720 | 1.671 | 0.555 | context |

## VVC Default

Unprofiled M cycles/frame (lowlight / crowd / bodycam): 55.673 / 54.135 / 67.976.

| Named kernel (nc_dsp prefix omitted) | Lowlight % | Crowd % | Bodycam % | Weighted % | Est. M cycles/frame | >2% any clip |
|---|---:|---:|---:|---:|---:|:---:|
| `codec_txfm::neon::staged32_bounded` | 8.518 | 5.348 | 5.519 | 6.406 | 3.796 | yes |
| `vvc_alf::neon_dotprod::filter_block_row` | 2.314 | 3.062 | 4.565 | 3.402 | 2.016 | yes |
| `mc::neon_dotprod::predict::<32>` | 0.523 | 1.578 | 5.055 | 2.577 | 1.527 | yes |
| `codec_txfm::neon::staged16_bounded` | 3.505 | 2.870 | 1.543 | 2.562 | 1.518 | yes |
| `codec_txfm::neon::wide::hevc_quantize_from` | 2.797 | 2.138 | 2.062 | 2.315 | 1.372 | yes |
| `diff::neon_dotprod::variance::<32>` | 1.776 | 1.771 | 2.831 | 2.178 | 1.291 | yes |
| `vvc_intra::neon::predict` | 1.391 | 2.654 | 2.313 | 2.128 | 1.261 | yes |
| `diff::neon_dotprod::subpel::<32>` | 1.288 | 1.037 | 2.733 | 1.764 | 1.045 | yes |
| `diff::neon_dotprod::variance::<64>` | 1.749 | 2.059 | 1.463 | 1.734 | 1.028 | yes |
| `vvc_deblock::neon::luma_edge` | 0.879 | 1.594 | 2.010 | 1.529 | 0.906 | yes |
| `mc::neon_dotprod::predict::<16>` | 0.818 | 1.953 | 1.133 | 1.284 | 0.761 |  |
| `mc::neon::separable_w64::<mc::VvcLumaTaps, 8>` | 3.062 | 0.994 | 0.012 | 1.266 | 0.751 | yes |
| `vvc_alf::neon::gram` | 1.113 | 0.906 | 1.549 | 1.217 | 0.721 |  |
| `diff::neon_dotprod::subpel::<16>` | 1.117 | 1.454 | 1.039 | 1.190 | 0.705 |  |
| `mc::neon_dotprod::predict::<64>` | 0.363 | 1.698 | 1.396 | 1.164 | 0.690 |  |
| `diff::neon_dotprod::subpel::<64>` | 1.615 | 1.311 | 0.563 | 1.120 | 0.664 |  |
| `pixel::neon::satd_8x8_tiles` | 1.934 | 0.922 | 0.523 | 1.086 | 0.644 |  |
| `pixel::neon_dotprod::sad_grid_best_x4::<2>` | 0.403 | 0.804 | 1.796 | 1.058 | 0.627 |  |
| `sao::neon::stats` | 0.973 | 0.897 | 0.859 | 0.906 | 0.537 |  |
| `codec_txfm::neon::wide::hevc_idct32_bounded` | 0.719 | 0.689 | 1.197 | 0.893 | 0.529 |  |
| `diff::neon_dotprod::variance::<16>` | 0.554 | 1.116 | 0.877 | 0.849 | 0.503 |  |
| `pixel::neon::sad_quads_8x8_row` | 0.887 | 0.914 | 0.690 | 0.820 | 0.486 |  |
| `pixel::neon_dotprod::sad_scan_16x16_even_rows` | 0.254 | 0.689 | 1.321 | 0.794 | 0.471 |  |
| `codec_txfm::neon::wide::hevc_idct16_bounded` | 0.739 | 0.933 | 0.664 | 0.769 | 0.456 |  |
| `codec_txfm::neon::hevc_dequantize` | 0.560 | 0.716 | 0.814 | 0.705 | 0.418 |  |
| `mc::neon::separable_w32::<mc::VvcLumaTaps, 8>` | 1.731 | 0.285 | 0.182 | 0.699 | 0.414 |  |
| `vvc_alf::neon::laplacians` | 0.468 | 0.558 | 0.907 | 0.663 | 0.393 |  |
| `vvc_alf::neon::samples` | 0.531 | 0.458 | 0.807 | 0.615 | 0.364 |  |
| `mc::neon::separable_w16::<mc::HevcChromaTaps, 4>` | 0.183 | 0.426 | 0.948 | 0.549 | 0.325 |  |
| `vvc_deblock::neon::chroma_edge` | 0.295 | 0.708 | 0.588 | 0.533 | 0.316 |  |
| `pixel::neon::sad_wide::<16>` | 0.474 | 0.511 | 0.397 | 0.456 | 0.270 |  |
| `pixel::neon::keep_min` | 0.190 | 0.347 | 0.672 | 0.422 | 0.250 |  |
| `sample::neon_dotprod::moments_row::<8>` | 0.404 | 0.369 | 0.431 | 0.404 | 0.239 |  |
| `mc::neon::separable_w8::<mc::HevcChromaTaps, 4>` | 0.300 | 0.545 | 0.327 | 0.385 | 0.228 |  |
| `mc::neon::separable_w16::<mc::VvcLumaTaps, 8>` | 0.965 | 0.130 | 0.091 | 0.376 | 0.223 |  |
| `vvc_alf::neon::classify` | 0.238 | 0.386 | 0.460 | 0.368 | 0.218 |  |
| `<dispatch::Dsp>::vvc_intra_predict_checked` | 0.297 | 0.351 | 0.338 | 0.329 | 0.195 |  |
| `pixel::neon::sad_wide::<64>` | 0.327 | 0.341 | 0.301 | 0.321 | 0.190 |  |
| `mc::neon::separable_w32::<mc::HevcChromaTaps, 4>` | 0.301 | 0.459 | 0.181 | 0.303 | 0.180 |  |
| `codec_txfm::neon::wide::hevc_forward8_bounded` | 0.373 | 0.398 | 0.116 | 0.282 | 0.167 |  |
| `pixel::neon_dotprod::sad_grid_best_64x64::<2>` | 0.070 | 0.233 | 0.433 | 0.258 | 0.153 |  |
| `<dispatch::Dsp>::predict` | 0.249 | 0.228 | 0.174 | 0.214 | 0.127 |  |
| `pixel::neon::sad_w8` | 0.177 | 0.332 | 0.145 | 0.212 | 0.126 |  |
| `<vvc_intra::angular::Angular>::new` | 0.207 | 0.201 | 0.193 | 0.200 | 0.118 |  |
| `sample::neon::downscale_2x` | 0.199 | 0.233 | 0.135 | 0.185 | 0.110 |  |
| `vvc_alf::neon::dot` | 0.168 | 0.114 | 0.249 | 0.183 | 0.108 |  |
| `codec_txfm::neon::wide::hevc_idct8_bounded` | 0.284 | 0.171 | 0.086 | 0.174 | 0.103 |  |
| `sao::neon::apply` | 0.311 | 0.157 | 0.058 | 0.167 | 0.099 |  |
| `pixel::neon::sad_wide::<32>` | 0.213 | 0.160 | 0.116 | 0.160 | 0.095 |  |
| `diff::neon::sse_8x8_row` | 0.178 | 0.135 | 0.145 | 0.152 | 0.090 |  |
| `diff::neon::residual_w32::<false>` | 0.192 | 0.078 | 0.120 | 0.130 | 0.077 |  |
| `diff::neon::residual_w16::<false>` | 0.172 | 0.135 | 0.083 | 0.127 | 0.075 |  |
| `<dispatch::Dsp>::vvc_luma_lines` | 0.101 | 0.099 | 0.116 | 0.106 | 0.063 |  |
| `<dispatch::Dsp>::hevc_forward_staged_unless_zero` | 0.132 | 0.077 | 0.108 | 0.106 | 0.063 |  |
| `codec_txfm::vvc_forward_simd::neon_wide` | 0.081 | 0.098 | 0.111 | 0.097 | 0.058 |  |
| `vvc_intra::rectangular::render` | 0.101 | 0.119 | 0.070 | 0.094 | 0.056 |  |
| `mc::neon::separable_w32::<mc::VvcChromaTaps, 4>` | 0.227 | 0.067 | 0.000 | 0.092 | 0.054 |  |
| `<dispatch::Dsp>::vvc_intra_predict_isp` | 0.076 | 0.092 | 0.053 | 0.072 | 0.043 |  |
| `<dispatch::Dsp>::sad` | 0.086 | 0.067 | 0.054 | 0.068 | 0.040 |  |
| `vvc_alf::samples` | 0.051 | 0.016 | 0.120 | 0.067 | 0.040 |  |
| `<dispatch::Dsp>::vvc_inverse_primary` | 0.076 | 0.072 | 0.053 | 0.066 | 0.039 |  |
| `<dispatch::Dsp>::residual` | 0.061 | 0.051 | 0.074 | 0.063 | 0.037 |  |
| `vvc_alf::laplacians` | 0.066 | 0.083 | 0.037 | 0.060 | 0.036 |  |
| `mc::neon::separable_w16::<mc::VvcChromaTaps, 4>` | 0.163 | 0.010 | 0.004 | 0.056 | 0.033 |  |
| `diff::neon::add_residual_w16` | 0.046 | 0.072 | 0.041 | 0.052 | 0.031 |  |
| `<dispatch::Dsp>::variance` | 0.030 | 0.062 | 0.049 | 0.047 | 0.028 |  |
| `<dispatch::Dsp>::hevc_forward_unless_zero` | 0.071 | 0.047 | 0.021 | 0.044 | 0.026 |  |
| `codec_txfm::vvc_forward_narrow::forward` | 0.066 | 0.041 | 0.021 | 0.041 | 0.024 |  |
| `mc::neon::separable_w8::<mc::VvcChromaTaps, 4>` | 0.107 | 0.000 | 0.004 | 0.035 | 0.021 |  |
| `diff::neon::residual_w8::<false>` | 0.061 | 0.036 | 0.012 | 0.035 | 0.021 |  |
| `diff::neon::add_residual_w32` | 0.020 | 0.046 | 0.037 | 0.035 | 0.021 |  |
| `<dispatch::Dsp>::sao_edge_stats_sampled` | 0.036 | 0.031 | 0.029 | 0.032 | 0.019 |  |
| `<dispatch::Dsp>::sad_scan_16x16_even_rows_at` | 0.005 | 0.019 | 0.040 | 0.022 | 0.013 |  |
| `<dispatch::Dsp>::vvc_deblock_chroma_edge` | 0.015 | 0.026 | 0.025 | 0.022 | 0.013 |  |
| `codec_txfm::neon::wide::hevc_forward4_bounded` | 0.036 | 0.021 | 0.008 | 0.021 | 0.012 |  |
| `<vvc_intra::rectangular::Projection>::new` | 0.045 | 0.016 | 0.004 | 0.021 | 0.012 |  |
| `dispatch::block_slice` | 0.009 | 0.019 | 0.027 | 0.019 | 0.011 |  |
| `pixel::neon::sad_w4` | 0.025 | 0.026 | 0.008 | 0.019 | 0.011 |  |
| `codec_txfm::vvc_forward_narrow::long_line` | 0.020 | 0.016 | 0.012 | 0.016 | 0.009 |  |
| `vvc_intra::rectangular::smooth` | 0.020 | 0.010 | 0.008 | 0.013 | 0.007 |  |
| `diff::neon::variance_w4` | 0.025 | 0.010 | 0.000 | 0.011 | 0.007 |  |
| `<dispatch::Dsp>::sse_8x8_row` | 0.015 | 0.010 | 0.004 | 0.010 | 0.006 |  |
| `diff::neon::residual_w4::<false>` | 0.010 | 0.005 | 0.008 | 0.008 | 0.005 |  |
| `vvc_alf::filter_block_row_from` | 0.010 | 0.010 | 0.000 | 0.006 | 0.004 |  |
| `diff::neon_dotprod::variance_w8` | 0.015 | 0.005 | 0.000 | 0.006 | 0.004 |  |
| `diff::neon::add_residual_w4` | 0.000 | 0.010 | 0.008 | 0.006 | 0.004 |  |
| `<dispatch::Dsp>::sad_grid_best_64x64_at` | 0.000 | 0.005 | 0.012 | 0.006 | 0.004 |  |
| `diff::neon::add_residual_w8` | 0.010 | 0.000 | 0.004 | 0.005 | 0.003 |  |
| `vvc_intra::rectangular::wide_angle` | 0.005 | 0.000 | 0.007 | 0.004 | 0.003 |  |
| `border_store::fill` | 0.004 | 0.005 | 0.000 | 0.003 | 0.002 |  |
| `codec_txfm::vvc_forward_simd::neon` | 0.005 | 0.000 | 0.000 | 0.002 | 0.001 |  |
| `<dispatch::Dsp>::sad_quads_8x8_row` | 0.000 | 0.005 | 0.000 | 0.002 | 0.001 |  |
| `vvc_deblock::decision` | 0.000 | 0.005 | 0.000 | 0.002 | 0.001 |  |
| `vvc_deblock::vvc_deblock_luma` | 0.005 | 0.000 | 0.000 | 0.002 | 0.001 |  |
| `sample::scalar::downscale_2x_row` | 0.000 | 0.000 | 0.004 | 0.001 | 0.001 |  |
| **Total named DSP self cost** | 51.286 | 49.972 | 54.405 | 52.078 | 30.862 | |
| Library: `__memcpy_generic` | 3.013 | 3.540 | 2.874 | 3.120 | 1.849 | context |
| Library: `memmove@plt` | 0.005 | 0.000 | 0.004 | 0.003 | 0.002 | context |

## AV2 Default

Unprofiled M cycles/frame (lowlight / crowd / bodycam): 49.652 / 50.583 / 62.898.

| Named kernel (nc_dsp prefix omitted) | Lowlight % | Crowd % | Bodycam % | Weighted % | Est. M cycles/frame | >2% any clip |
|---|---:|---:|---:|---:|---:|:---:|
| `av2_txfm::neon::forward32` | 5.838 | 3.327 | 5.698 | 5.005 | 2.722 | yes |
| `av2_txfm::neon::forward64` | 4.143 | 4.299 | 4.222 | 4.222 | 2.296 | yes |
| `cdef::neon::block8_interior` | 2.838 | 4.075 | 4.291 | 3.782 | 2.056 | yes |
| `deblock::neon::av2_chunk` | 2.791 | 3.426 | 2.521 | 2.884 | 1.568 | yes |
| `diff::neon_dotprod::variance::<32>` | 3.092 | 2.393 | 2.886 | 2.796 | 1.520 | yes |
| `av2_txfm::neon::inverse32` | 2.242 | 1.379 | 2.513 | 2.079 | 1.130 | yes |
| `txfm::neon::quantize_levels` | 2.256 | 1.855 | 1.990 | 2.029 | 1.103 | yes |
| `av2_txfm::neon::forward16` | 1.835 | 1.607 | 1.425 | 1.606 | 0.873 |  |
| `diff::neon_dotprod::variance::<64>` | 1.436 | 1.716 | 1.033 | 1.368 | 0.744 |  |
| `diff::neon_dotprod::variance::<16>` | 1.143 | 1.374 | 1.298 | 1.274 | 0.693 |  |
| `pixel::neon_dotprod::sad_grid_best_x4::<2>` | 0.381 | 1.054 | 1.910 | 1.179 | 0.641 |  |
| `cdef::neon::block4_interior` | 0.794 | 1.276 | 1.372 | 1.166 | 0.634 |  |
| `av2_txfm::neon::inverse16` | 1.620 | 1.105 | 0.746 | 1.123 | 0.611 |  |
| `mc::av1_neon::both::<32, 6, mc::av1_neon::Put<32>>` | 0.232 | 0.848 | 1.934 | 1.079 | 0.587 |  |
| `diff::neon_dotprod::variance_w8` | 0.812 | 1.144 | 1.019 | 0.994 | 0.541 |  |
| `diff::neon_dotprod::subpel::<32>` | 1.123 | 0.691 | 1.111 | 0.984 | 0.535 |  |
| `diff::neon_dotprod::subpel::<64>` | 1.232 | 0.931 | 0.825 | 0.982 | 0.534 |  |
| `cdef::neon::find_dir` | 0.647 | 0.941 | 1.177 | 0.942 | 0.512 |  |
| `pixel::neon_dotprod::sad_scan_16x16_even_rows` | 0.314 | 0.716 | 1.524 | 0.905 | 0.492 |  |
| `pixel::neon::sad_quads_8x8_row` | 0.884 | 0.938 | 0.799 | 0.868 | 0.472 |  |
| `<dispatch::Dsp>::cdef_filter_block_at` | 0.380 | 0.722 | 1.007 | 0.728 | 0.396 |  |
| `mc::av1_neon::both::<64, 6, mc::av1_neon::Put<64>>` | 0.108 | 0.457 | 1.276 | 0.667 | 0.363 |  |
| `mc::av1_neon::both::<16, 6, mc::av1_neon::Put<16>>` | 0.255 | 0.882 | 0.778 | 0.651 | 0.354 |  |
| `av2_txfm::neon::inverse64` | 0.316 | 0.367 | 0.742 | 0.496 | 0.270 |  |
| `mc::av1_neon::put::<mc::Regular, 32>` | 0.435 | 0.289 | 0.503 | 0.416 | 0.226 |  |
| `diff::neon_dotprod::subpel::<16>` | 0.221 | 0.676 | 0.359 | 0.415 | 0.226 |  |
| `cdef::neon::block8` | 0.153 | 0.267 | 0.717 | 0.406 | 0.221 |  |
| `pixel::neon::keep_min` | 0.193 | 0.345 | 0.589 | 0.393 | 0.214 |  |
| `<dispatch::Dsp>::cdef_filter_each_block` | 0.289 | 0.324 | 0.432 | 0.355 | 0.193 |  |
| `sample::neon_dotprod::moments_row::<8>` | 0.360 | 0.382 | 0.285 | 0.338 | 0.184 |  |
| `pixel::neon::sad_wide::<64>` | 0.373 | 0.371 | 0.280 | 0.336 | 0.183 |  |
| `mc::av1_neon::put::<mc::Regular, 64>` | 0.275 | 0.349 | 0.307 | 0.310 | 0.169 |  |
| `pixel::neon_dotprod::sad_grid_best_64x64::<2>` | 0.120 | 0.290 | 0.423 | 0.289 | 0.157 |  |
| `av2_txfm::neon::forward8` | 0.260 | 0.502 | 0.115 | 0.279 | 0.152 |  |
| `mc::av1_neon::vertical::<32, 6, mc::av1_neon::Put<32>>` | 0.175 | 0.156 | 0.413 | 0.261 | 0.142 |  |
| `mc::av1_neon::put::<mc::Regular, 16>` | 0.158 | 0.268 | 0.200 | 0.208 | 0.113 |  |
| `pixel::neon::satd_8x8_tiles` | 0.146 | 0.248 | 0.220 | 0.206 | 0.112 |  |
| `sample::neon::downscale_2x` | 0.227 | 0.204 | 0.182 | 0.202 | 0.110 |  |
| `<dispatch::Dsp>::variance` | 0.113 | 0.201 | 0.248 | 0.192 | 0.105 |  |
| `diff::neon::sse_8x8_row` | 0.198 | 0.213 | 0.138 | 0.180 | 0.098 |  |
| `mc::av1_neon::vertical::<64, 6, mc::av1_neon::Put<64>>` | 0.106 | 0.127 | 0.267 | 0.175 | 0.095 |  |
| `av2_txfm::neon::inverse8` | 0.197 | 0.245 | 0.075 | 0.165 | 0.090 |  |
| `mc::av1_neon::both::<8, 6, mc::av1_neon::Put<8>>` | 0.062 | 0.285 | 0.147 | 0.164 | 0.089 |  |
| `av2_intra::neon::run4` | 0.179 | 0.144 | 0.124 | 0.147 | 0.080 |  |
| `av2_intra::neon::smooth` | 0.191 | 0.164 | 0.093 | 0.145 | 0.079 |  |
| `<dispatch::Dsp>::predict` | 0.090 | 0.128 | 0.155 | 0.127 | 0.069 |  |
| `mc::av1_neon::vertical::<16, 6, mc::av1_neon::Put<16>>` | 0.119 | 0.095 | 0.115 | 0.110 | 0.060 |  |
| `diff::neon::variance_w4` | 0.061 | 0.129 | 0.134 | 0.110 | 0.060 |  |
| `diff::neon::residual_w16::<false>` | 0.096 | 0.089 | 0.089 | 0.091 | 0.050 |  |
| `diff::neon::residual_w64::<false>` | 0.078 | 0.095 | 0.093 | 0.089 | 0.049 |  |
| `diff::neon::residual_w32::<false>` | 0.101 | 0.078 | 0.076 | 0.084 | 0.046 |  |
| `<dispatch::Dsp>::residual` | 0.073 | 0.106 | 0.062 | 0.079 | 0.043 |  |
| `cdef::neon::block4` | 0.023 | 0.067 | 0.129 | 0.078 | 0.042 |  |
| `mc::av1_neon::put::<mc::Regular, 8>` | 0.040 | 0.117 | 0.058 | 0.070 | 0.038 |  |
| `edge::emulate_edges` | 0.033 | 0.072 | 0.080 | 0.064 | 0.035 |  |
| `diff::neon::residual_w8::<false>` | 0.034 | 0.106 | 0.035 | 0.057 | 0.031 |  |
| `av2_txfm::neon::av2_typed_fns::forward::<simd::neon::I32x4, 16>` | 0.062 | 0.039 | 0.035 | 0.044 | 0.024 |  |
| `av2_txfm::neon::av2_typed_fns::inverse::<simd::neon::I32x4, 16>` | 0.034 | 0.061 | 0.040 | 0.044 | 0.024 |  |
| `intra_prediction::av2::interpolate_run::<av2_intra::Av2IntraFns>` | 0.039 | 0.044 | 0.035 | 0.039 | 0.021 |  |
| `<cdef::CdefSource>::fill_rows_to` | 0.034 | 0.039 | 0.040 | 0.038 | 0.021 |  |
| `<dispatch::Dsp>::sad_scan_16x16_even_rows_at` | 0.016 | 0.016 | 0.051 | 0.029 | 0.016 |  |
| `mc::av1_neon::vertical::<8, 6, mc::av1_neon::Put<8>>` | 0.011 | 0.050 | 0.022 | 0.028 | 0.015 |  |
| `dispatch::block_slice` | 0.000 | 0.031 | 0.043 | 0.026 | 0.014 |  |
| `av2_txfm::neon::av2_typed_fns::forward::<simd::neon::I32x4, 8>` | 0.039 | 0.022 | 0.013 | 0.024 | 0.013 |  |
| `intra_prediction::dc_value` | 0.021 | 0.027 | 0.004 | 0.016 | 0.009 |  |
| `<dispatch::Dsp>::new` | 0.015 | 0.022 | 0.009 | 0.015 | 0.008 |  |
| `av2_txfm::neon::av2_typed_fns::inverse::<simd::neon::I32x4, 8>` | 0.022 | 0.017 | 0.000 | 0.012 | 0.007 |  |
| `diff::neon::residual_w4::<false>` | 0.011 | 0.006 | 0.009 | 0.009 | 0.005 |  |
| `<dispatch::Dsp>::sad_grid_best_64x64_at` | 0.000 | 0.011 | 0.013 | 0.008 | 0.005 |  |
| `<dispatch::Dsp>::sse_8x8_row` | 0.000 | 0.022 | 0.000 | 0.007 | 0.004 |  |
| `av2_txfm::neon::inverse4` | 0.011 | 0.006 | 0.004 | 0.007 | 0.004 |  |
| `sample::scalar::downscale_2x_row` | 0.000 | 0.005 | 0.013 | 0.007 | 0.004 |  |
| `av2_txfm::neon::forward4` | 0.011 | 0.006 | 0.000 | 0.005 | 0.003 |  |
| `border_store::fill` | 0.000 | 0.002 | 0.009 | 0.004 | 0.002 |  |
| `<dispatch::Dsp>::sad_quads_8x8_row` | 0.011 | 0.000 | 0.000 | 0.003 | 0.002 |  |
| `pixel::neon::satd_4x4_tiles` | 0.006 | 0.000 | 0.004 | 0.003 | 0.002 |  |
| `av2_intra::neon::run2` | 0.011 | 0.000 | 0.000 | 0.003 | 0.002 |  |
| `av2_txfm::neon::av2_typed_fns::inverse::<simd::neon::I32x4, 4>` | 0.000 | 0.005 | 0.004 | 0.003 | 0.002 |  |
| `border_store::copy` | 0.000 | 0.005 | 0.004 | 0.003 | 0.002 |  |
| `txfm::neon::quantize_from` | 0.000 | 0.006 | 0.000 | 0.002 | 0.001 |  |
| **Total named DSP self cost** | 42.248 | 45.095 | 51.592 | 46.733 | 25.412 | |
| Library: `__memcpy_generic` | 3.780 | 3.633 | 3.893 | 3.778 | 2.054 | context |
| Library: `memcpy` | 0.000 | 0.000 | 0.000 | 0.000 | 0.000 | context |

## VP9 Default

Unprofiled M cycles/frame (lowlight / crowd / bodycam): 40.997 / 46.432 / 57.953.

| Named kernel (nc_dsp prefix omitted) | Lowlight % | Crowd % | Bodycam % | Weighted % | Est. M cycles/frame | >2% any clip |
|---|---:|---:|---:|---:|---:|:---:|
| `txfm::neon_forward::narrow_columns::<32, 32>` | 5.442 | 4.242 | 3.533 | 4.298 | 2.083 | yes |
| `txfm::neon_forward::narrow_rows::<32, true, 32>` | 4.901 | 3.889 | 3.575 | 4.049 | 1.962 | yes |
| `vp9_quant::neon::quantize` | 2.987 | 3.913 | 4.150 | 3.746 | 1.815 | yes |
| `vp9_mc_simd::driver::by_width::<vp9_mc_simd::neon::Neon, 165, false>` | 2.528 | 3.268 | 4.133 | 3.404 | 1.650 | yes |
| `diff::neon_dotprod::subpel::<64>` | 3.844 | 3.080 | 2.480 | 3.056 | 1.481 | yes |
| `vp9_loop_filter::packed::run_paired::<16>` | 2.785 | 2.844 | 2.684 | 2.764 | 1.339 | yes |
| `vp9_mc_simd::driver::by_width::<vp9_mc_simd::neon::Neon, 195, false>` | 0.801 | 1.872 | 3.401 | 2.180 | 1.056 | yes |
| `txfm::neon_forward::narrow_columns::<16, 16>` | 1.929 | 2.100 | 2.277 | 2.122 | 1.029 | yes |
| `vp9_inverse::packed::neon::inverse` | 1.629 | 1.909 | 2.493 | 2.062 | 0.999 | yes |
| `diff::neon_dotprod::variance::<32>` | 1.465 | 1.470 | 2.102 | 1.721 | 0.834 | yes |
| `txfm::neon_forward::narrow_rows::<16, true, 16>` | 1.386 | 1.605 | 1.606 | 1.544 | 0.748 |  |
| `vp9_quant::neon::largest_magnitude` | 1.601 | 1.386 | 1.505 | 1.494 | 0.724 |  |
| `pixel::neon_dotprod::sad_grid_best_x4::<2>` | 0.588 | 1.171 | 2.213 | 1.422 | 0.689 | yes |
| `txfm::neon_forward::forward_8_raster` | 1.187 | 1.258 | 1.141 | 1.191 | 0.577 |  |
| `diff::neon_dotprod::subpel::<32>` | 1.028 | 1.133 | 1.324 | 1.180 | 0.572 |  |
| `diff::neon::residual_w32::<true>` | 1.101 | 1.013 | 0.782 | 0.946 | 0.458 |  |
| `pixel::neon_dotprod::sad_scan_16x16_even_rows` | 0.368 | 0.693 | 1.524 | 0.933 | 0.452 |  |
| `diff::neon_dotprod::variance::<16>` | 0.694 | 0.881 | 0.928 | 0.847 | 0.410 |  |
| `diff::neon_dotprod::subpel::<16>` | 0.968 | 1.205 | 0.466 | 0.844 | 0.409 |  |
| `pixel::neon::sad_quads_8x8_row` | 0.922 | 0.920 | 0.678 | 0.824 | 0.399 |  |
| `vp9_intra::neon::predict` | 0.381 | 0.957 | 0.852 | 0.753 | 0.365 |  |
| `pixel::neon::satd_8x8_tiles` | 0.171 | 0.693 | 0.891 | 0.624 | 0.303 |  |
| `diff::neon_dotprod::variance::<64>` | 0.274 | 0.480 | 0.879 | 0.581 | 0.282 |  |
| `vp9_loop_filter::packed::run_paired::<8>` | 0.434 | 0.664 | 0.593 | 0.571 | 0.277 |  |
| `diff::neon::residual_w16::<true>` | 0.438 | 0.391 | 0.617 | 0.494 | 0.240 |  |
| `diff::neon::residual_w8::<true>` | 0.453 | 0.555 | 0.442 | 0.481 | 0.233 |  |
| `pixel::neon::keep_min` | 0.172 | 0.341 | 0.610 | 0.401 | 0.194 |  |
| `txfm::neon_forward::forward_32_bounded` | 0.449 | 0.342 | 0.355 | 0.377 | 0.183 |  |
| `<dispatch::Dsp>::residual_sad` | 0.253 | 0.402 | 0.393 | 0.356 | 0.173 |  |
| `sample::neon_dotprod::moments_row::<8>` | 0.398 | 0.338 | 0.312 | 0.345 | 0.167 |  |
| `txfm::neon_forward::forward_16_bounded` | 0.358 | 0.307 | 0.355 | 0.340 | 0.165 |  |
| `pixel::neon_dotprod::sad_grid_best_64x64::<2>` | 0.112 | 0.293 | 0.529 | 0.336 | 0.163 |  |
| `vp9_txfm::forward_line::<16>` | 0.109 | 0.386 | 0.401 | 0.314 | 0.152 |  |
| `pixel::neon::sad_wide::<64>` | 0.358 | 0.320 | 0.255 | 0.305 | 0.148 |  |
| `sample::neon::downscale_2x` | 0.237 | 0.251 | 0.145 | 0.205 | 0.099 |  |
| `diff::neon::sse_8x8_row` | 0.179 | 0.175 | 0.194 | 0.184 | 0.089 |  |
| `<dispatch::Dsp>::variance` | 0.144 | 0.181 | 0.189 | 0.174 | 0.084 |  |
| `vp9_txfm::forward_line::<8>` | 0.068 | 0.192 | 0.126 | 0.131 | 0.063 |  |
| `<dispatch::Dsp>::vp9_intra_predict` | 0.027 | 0.156 | 0.145 | 0.115 | 0.056 |  |
| `diff::neon::residual_w4::<true>` | 0.110 | 0.175 | 0.068 | 0.114 | 0.055 |  |
| `<dispatch::Dsp>::av1_forward_dct_raster` | 0.130 | 0.109 | 0.106 | 0.114 | 0.055 |  |
| `<dispatch::Dsp>::vp9_convolve_mode` | 0.096 | 0.096 | 0.083 | 0.091 | 0.044 |  |
| `vp9_loop_filter::packed::run::<lpf_bytes::neon::B, 8>` | 0.096 | 0.079 | 0.044 | 0.070 | 0.034 |  |
| `diff::neon_dotprod::variance_w8` | 0.110 | 0.096 | 0.019 | 0.069 | 0.034 |  |
| `vp9_loop_filter::packed::run_paired::<4>` | 0.096 | 0.030 | 0.015 | 0.043 | 0.021 |  |
| `vp9_intra::dc_value` | 0.021 | 0.048 | 0.049 | 0.041 | 0.020 |  |
| `vp9_loop_filter::packed::run::<lpf_bytes::neon::B, 4>` | 0.041 | 0.030 | 0.039 | 0.037 | 0.018 |  |
| `vp9_mc_simd::neon::convolve` | 0.034 | 0.030 | 0.029 | 0.031 | 0.015 |  |
| `vp9_loop_filter::packed::neon::filter` | 0.007 | 0.030 | 0.044 | 0.029 | 0.014 |  |
| `dispatch::block_slice` | 0.012 | 0.032 | 0.038 | 0.029 | 0.014 |  |
| `<dispatch::Dsp>::sad_scan_16x16_even_rows_at` | 0.000 | 0.011 | 0.046 | 0.022 | 0.011 |  |
| `border_store::fill` | 0.007 | 0.012 | 0.005 | 0.008 | 0.004 |  |
| `<dispatch::Dsp>::sad_grid_best_64x64_at` | 0.000 | 0.000 | 0.019 | 0.007 | 0.004 |  |
| `diff::neon::variance_w4` | 0.014 | 0.006 | 0.000 | 0.006 | 0.003 |  |
| `pixel::neon::satd_4x4_tiles` | 0.000 | 0.006 | 0.010 | 0.006 | 0.003 |  |
| `sample::scalar::downscale_2x_row` | 0.000 | 0.000 | 0.010 | 0.004 | 0.002 |  |
| `<dispatch::Dsp>::sse_8x8_row` | 0.007 | 0.006 | 0.000 | 0.004 | 0.002 |  |
| `border_store::copy` | 0.007 | 0.000 | 0.000 | 0.002 | 0.001 |  |
| `<dispatch::Dsp>::vp9_filter_edge` | 0.007 | 0.000 | 0.000 | 0.002 | 0.001 |  |
| `<dispatch::Dsp>::sad_quads_8x8_row` | 0.000 | 0.006 | 0.000 | 0.002 | 0.001 |  |
| `block_copy::copy` | 0.000 | 0.000 | 0.002 | 0.001 | 0.000 |  |
| **Total named DSP self cost** | 43.965 | 48.079 | 51.903 | 48.443 | 23.476 | |
| Library: `__memcpy_generic` | 4.846 | 4.647 | 4.920 | 4.812 | 2.332 | context |


## Reference follow-up and disposition

The per-call screens below cover every symbol marked above 2% in any clip, with explicit source reuse or unavailable comparable native contracts where needed. Ratios describe the documented interfaces, not unconditional whole-program parity.

| Scope | Follow-up | Disposition |
|---|---|---|
| HEVC MC/copies | [Reference and whole trial](astra-hevc-mc-probe.md) | Integer-copy per-call winner failed whole gate: +0.020% cycles; shelved. |
| HEVC SAO | [SAO comparison](astra-hevc-sao-reference.md) | Faster than available kvazaar generic C; no native NEON counterpart, no trial. |
| Shared variance/SAD/sub-pel | [Source audit and libvpx comparison](astra-shared-pixel-four-encoder.md) | No stable measured >1.2 gap; existing landed sub-pel effect unchanged. |
| HEVC/VVC transforms, quant, VVC ALF/intra/deblock/MC64 | [VVC coverage ledger](astra-vvc-hot-reference.md) | No large applicable full-contract port lead; angular subset applicability assessed separately in that report. |
| AV2/VP9 forward/inverse/quant/CDEF/deblock/MC/loop-filter | [Complete coverage and provenance](astra-av2-vp9-default-references.md) | Reuse/fresh comparisons, incompatible contracts and closed trials explicit; AV2 fallback sampled budget below whole threshold. |

No runtime optimization was adopted from this screen. This conclusion does not claim every unmeasured mode matches the references.
