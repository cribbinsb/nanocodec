# Absolute instruction profile of the fast and medium encoders (2026-12-02)

What every codec spends per 16x16 luma area, and where, read as absolute cost rather than
as an A/B difference. The question: which stages cost far more than a lean encoder would
spend, so that fixes can be assigned. Audit only: no encoder code changed.

## Conditions

- **Tool:** `tools/dev/frame_cost.py run` (callgrind, one dump per frame) and
  `report --by fn|file|line`, on the build box, profiling build of `4d7c31867`
  (release codegen plus line tables). Measured quantity: **instructions (Ir), user space,
  exact; not time, blind to cache and memory stalls.**
- **Encodes:** shipped preset at the codec's fastest rung (h264, av1, vp9 `veryfast`;
  hevc, av2, vvc `faster`) and at `medium`; the benchmark's CBR command
  (`nceval.fairness`) at the 800 kbps mid rung (720p30), plus
  `layers.count=2 layers.adaptive=0`; 16 frames: one key, 7 T0, 8 T1. No 300 kbps runs:
  the main profile is at the mid rung, as asked.
- **Clips:** the first 16 frames of `pool_wildtrack_cam1` (moving people, static
  background), `quick:pan_jaad_0117` (pan) and `pool_vidyo4` (video call, mostly static:
  the static-content yardstick). Pool clips are stored as MP4, so the raw frames came from
  the dev-screen clip cache, cut to 16 frames, uploaded with the job and deleted there.
- **Units:** Ir per MB-equivalent = Ir per frame / 3600 (1280x720 / 256).
- **Caveats:** the `key` row includes process start-up (frame 0's dump), and frame 0 has
  no per-function attribution, so key frames are compared by total only. Function
  attribution is *self* cost with inlined code counted in the function it was inlined
  into. The stage grouping below is a classification of function names; a function that
  inlines work from several stages is counted under one. VP9's `code_residuals`, for
  example, inlines the trellis. Where that matters, the flags give the `--by file|line`
  split. `memcpy`/`memset` have no caller in a self-cost profile: `frame_cost.py` keeps
  no call edges, so their callers need `tools/dev/hotpath_audit.py` on a call-graph
  profile.
- **Size:** 36 callgrind runs in two box jobs of 9 min and 0.5 min, about $0.05 of box time.
  Outputs are in the git-ignored `remote-out/abs/runs` of worktree `abs-profile`.

## Instructions per MB-equivalent

| codec@preset | clip | key | T0 | T1 | T1/T0 | static fraction T1 |
|---|---|--:|--:|--:|--:|--:|
| h264@veryfast | pool_wildtrack_cam1 | 39,328 | 8,417 | 4,013 | 0.48 | 0.90 |
| h264@veryfast | pan_jaad_0117 | 36,645 | 12,172 | 7,537 | 0.62 | 0.35 |
| h264@veryfast | pool_vidyo4 | 32,533 | 9,974 | 5,111 | 0.51 | 0.72 |
| h264@medium | pool_wildtrack_cam1 | 72,866 | 23,958 | 6,275 | 0.26 | 0.88 |
| h264@medium | pan_jaad_0117 | 64,861 | 27,094 | 12,593 | 0.46 | 0.32 |
| h264@medium | pool_vidyo4 | 52,704 | 27,901 | 8,412 | 0.30 | 0.66 |
| hevc@faster | pool_wildtrack_cam1 | 37,009 | 19,192 | 4,688 | 0.24 | 0.88 |
| hevc@faster | pan_jaad_0117 | 36,145 | 14,775 | 8,154 | 0.55 | 0.32 |
| hevc@faster | pool_vidyo4 | 34,306 | 20,620 | 5,838 | 0.28 | 0.66 |
| hevc@medium | pool_wildtrack_cam1 | 310,208 | 41,911 | 11,356 | 0.27 | 0.88 |
| hevc@medium | pan_jaad_0117 | 292,611 | 34,218 | 16,073 | 0.47 | 0.32 |
| hevc@medium | pool_vidyo4 | 218,756 | 43,685 | 12,846 | 0.29 | 0.66 |
| av1@veryfast | pool_wildtrack_cam1 | 80,879 | 9,257 | 4,740 | 0.51 | 0.88 |
| av1@veryfast | pan_jaad_0117 | 74,514 | 16,542 | 7,106 | 0.43 | 0.32 |
| av1@veryfast | pool_vidyo4 | 68,345 | 15,519 | 6,306 | 0.41 | 0.66 |
| av1@medium | pool_wildtrack_cam1 | 409,548 | 66,259 | 9,409 | 0.14 | 0.88 |
| av1@medium | pan_jaad_0117 | 361,130 | 34,266 | 14,006 | 0.41 | 0.32 |
| av1@medium | pool_vidyo4 | 291,687 | 48,738 | 11,064 | 0.23 | 0.66 |
| vp9@veryfast | pool_wildtrack_cam1 | 67,503 | 10,527 | 6,725 | 0.64 | 0.88 |
| vp9@veryfast | pan_jaad_0117 | 64,557 | 15,779 | 9,302 | 0.59 | 0.32 |
| vp9@veryfast | pool_vidyo4 | 63,028 | 14,977 | 8,111 | 0.54 | 0.66 |
| vp9@medium | pool_wildtrack_cam1 | 275,806 | 80,643 | 13,177 | 0.16 | 0.88 |
| vp9@medium | pan_jaad_0117 | 240,205 | 42,318 | 18,210 | 0.43 | 0.32 |
| vp9@medium | pool_vidyo4 | 192,239 | 70,645 | 16,776 | 0.24 | 0.66 |
| av2@faster | pool_wildtrack_cam1 | 149,229 | 40,876 | 6,799 | 0.17 | 0.88 |
| av2@faster | pan_jaad_0117 | 129,488 | 31,908 | 9,302 | 0.29 | 0.32 |
| av2@faster | pool_vidyo4 | 109,896 | 48,141 | 8,060 | 0.17 | 0.66 |
| av2@medium | pool_wildtrack_cam1 | 385,600 | 65,408 | 12,232 | 0.19 | 0.88 |
| av2@medium | pan_jaad_0117 | 358,471 | 48,441 | 16,377 | 0.34 | 0.32 |
| av2@medium | pool_vidyo4 | 256,682 | 66,962 | 17,204 | 0.26 | 0.66 |
| vvc@faster | pool_wildtrack_cam1 | 281,485 | 40,377 | 8,906 | 0.22 | 0.88 |
| vvc@faster | pan_jaad_0117 | 248,835 | 30,533 | 13,380 | 0.44 | 0.32 |
| vvc@faster | pool_vidyo4 | 198,286 | 50,659 | 12,511 | 0.25 | 0.66 |
| vvc@medium | pool_wildtrack_cam1 | 601,626 | 78,156 | 15,523 | 0.20 | 0.88 |
| vvc@medium | pan_jaad_0117 | 535,793 | 78,903 | 23,778 | 0.30 | 0.32 |
| vvc@medium | pool_vidyo4 | 423,358 | 95,432 | 20,132 | 0.21 | 0.66 |

`static fraction` is the encoder's own `static_fraction` in the rate log: the T1 mean.
Bytes per frame (wildtrack): key about 40-70 KB, T0 5-13 KB, T1 0.5-1.1 KB.

## Stage shares (mean of the three clips, % of the class's self Ir)

| codec@preset | class | Ir/MB | analysis/ME | mode decision | transform/quant/recon | entropy | MC | loop filters | copies/memset | alloc/once-init | engine/block driver | other |
|---|---|--:|--:|--:|--:|--:|--:|--:|--:|--:|--:|--:|
| h264@veryfast | T0 | 10,188 | 17.3 | 24.0 | 10.1 | 10.2 | 4.8 | 10.6 | 7.4 | 0.1 | 10.7 | 4.8 |
| h264@veryfast | T1 | 5,554 | 24.7 | 28.5 | 0.7 | 6.2 | 5.7 | 6.7 | 11.0 | 0.1 | 12.7 | 3.6 |
| h264@medium | T0 | 26,318 | 16.0 | 30.8 | 19.2 | 6.2 | 7.6 | 5.2 | 3.8 | 0.0 | 6.2 | 5.0 |
| h264@medium | T1 | 9,093 | 23.0 | 36.1 | 3.0 | 4.1 | 7.1 | 4.3 | 7.0 | 0.1 | 9.6 | 5.7 |
| hevc@faster | T0 | 18,196 | 12.6 | 11.5 | 19.4 | 25.0 | 2.3 | 10.4 | 5.1 | 0.3 | 3.7 | 9.7 |
| hevc@faster | T1 | 6,227 | 26.8 | 21.0 | 5.0 | 6.1 | 4.4 | 12.2 | 7.8 | 0.6 | 4.7 | 11.5 |
| hevc@medium | T0 | 39,938 | 15.8 | 17.3 | 17.4 | 22.1 | 3.1 | 7.7 | 3.1 | 0.3 | 4.3 | 8.9 |
| hevc@medium | T1 | 13,425 | 27.0 | 25.3 | 9.2 | 5.7 | 8.0 | 7.4 | 4.7 | 0.4 | 4.3 | 8.0 |
| av1@veryfast | T0 | 13,773 | 13.2 | 19.0 | 10.2 | 13.9 | 5.1 | 20.3 | 4.8 | 0.6 | 7.8 | 5.1 |
| av1@veryfast | T1 | 6,051 | 26.7 | 21.6 | 6.2 | 3.1 | 6.4 | 8.9 | 7.4 | 1.3 | 10.7 | 7.6 |
| av1@medium | T0 | 49,754 | 8.7 | 20.7 | 26.5 | 10.1 | 3.6 | 9.4 | 3.3 | 0.4 | 10.7 | 6.6 |
| av1@medium | T1 | 11,493 | 20.4 | 28.1 | 5.9 | 1.9 | 8.4 | 12.3 | 4.8 | 0.9 | 9.4 | 7.7 |
| vp9@veryfast | T0 | 13,761 | 16.7 | 14.2 | 11.2 | 6.8 | 6.4 | 20.8 | 5.2 | 0.1 | 12.5 | 6.0 |
| vp9@veryfast | T1 | 8,046 | 20.8 | 18.0 | 5.9 | 6.5 | 8.4 | 21.1 | 6.8 | 0.2 | 6.6 | 5.7 |
| vp9@medium | T0 | 64,535 | 8.5 | 16.8 | 17.3 | 24.8 | 7.0 | 7.7 | 4.3 | 0.0 | 8.5 | 5.0 |
| vp9@medium | T1 | 16,054 | 21.7 | 19.4 | 14.2 | 5.8 | 12.3 | 13.7 | 4.8 | 0.1 | 4.1 | 3.8 |
| av2@faster | T0 | 40,309 | 12.0 | 15.3 | 18.0 | 22.0 | 2.9 | 10.5 | 6.5 | 0.2 | 6.4 | 6.2 |
| av2@faster | T1 | 8,054 | 27.2 | 26.6 | 2.1 | 3.8 | 5.4 | 11.9 | 8.3 | 0.8 | 7.5 | 6.3 |
| av2@medium | T0 | 60,270 | 11.5 | 12.4 | 29.6 | 15.5 | 3.3 | 12.6 | 4.2 | 0.2 | 4.9 | 5.7 |
| av2@medium | T1 | 15,271 | 21.5 | 22.6 | 11.7 | 3.6 | 8.4 | 13.5 | 7.7 | 0.4 | 5.9 | 4.6 |
| vvc@faster | T0 | 40,523 | 13.3 | 16.4 | 19.7 | 21.9 | 3.4 | 7.4 | 4.1 | 0.6 | 6.2 | 6.9 |
| vvc@faster | T1 | 11,599 | 23.0 | 26.4 | 9.7 | 6.9 | 4.5 | 9.0 | 6.6 | 1.4 | 6.0 | 6.7 |
| vvc@medium | T0 | 84,164 | 11.5 | 11.6 | 21.2 | 10.2 | 3.9 | 28.6 | 2.9 | 0.3 | 3.3 | 6.4 |
| vvc@medium | T1 | 19,811 | 20.7 | 23.1 | 12.5 | 4.8 | 10.9 | 8.9 | 5.0 | 0.8 | 5.1 | 8.3 |

Stage definitions are name patterns in function names. **Analysis/ME:** `nc_analysis`,
SAD, sub-pel variance, pre-analysis, AQ and reuse. **Mode decision:** `decision`,
`Measurer`, choose_*, partition, SATD, variance, skip tests and costs. **Transform/quant/
recon:** forward and inverse transforms, quantisers, trellis, residual. **Entropy:** CABAC,
range and bool coders, syntax writers, and the coefficient coders used as rate estimators
inside RD. **MC.** **Loop filters:** deblock, CDEF, SAO, ALF and their mask building.
**Copies/memset:** libc memcpy and memset, block copies and skip-run copies. **Alloc/once-init:**
malloc and free, `OnceCell` init. **Engine/block driver:** `Encoder::code_picture` and
`code_leaf`, backends' `encode_block`, and core iterator bodies left out of line.

## Static content against the memcpy yardstick (pool_vidyo4, absolute Ir/MB per stage)

The owner's yardstick: on a mostly static picture an encoder should look like a memcpy.
A static MB needs its 384 bytes (4:2:0) copied, about 24 AVX2 loads and stores, so
**about 50 Ir/MB** with the loop. Deblocking should cost almost nothing on such MBs: a
skipped MB with the same reference and MV as its neighbours has boundary strength 0 in
every codec here. Everything else is overhead.

| codec@preset | class | Ir/MB | analysis/ME | mode decision | transform/quant/recon | entropy | MC | loop filters | copies/memset | alloc/once-init | engine/block driver | other |
|---|---|--:|--:|--:|--:|--:|--:|--:|--:|--:|--:|--:|
| h264@veryfast | T0 | 9,974 | 1,524 | 2,016 | 1,264 | 1,249 | 320 | 1,220 | 821 | 6 | 1,054 | 498 |
| h264@veryfast | T1 | 5,111 | 1,242 | 1,381 | 43 | 342 | 234 | 361 | 644 | 7 | 671 | 187 |
| h264@medium | T0 | 27,901 | 4,488 | 8,294 | 5,473 | 1,875 | 1,929 | 1,579 | 1,137 | 8 | 1,656 | 1,463 |
| h264@medium | T1 | 8,412 | 1,984 | 2,933 | 266 | 370 | 503 | 387 | 669 | 7 | 822 | 471 |
| hevc@faster | T0 | 20,620 | 2,392 | 2,227 | 4,380 | 4,901 | 466 | 2,183 | 1,137 | 69 | 820 | 2,044 |
| hevc@faster | T1 | 5,838 | 1,611 | 1,102 | 272 | 443 | 185 | 769 | 471 | 37 | 255 | 694 |
| hevc@medium | T0 | 43,685 | 6,710 | 7,546 | 7,836 | 9,413 | 1,098 | 3,619 | 1,433 | 143 | 1,935 | 3,953 |
| hevc@medium | T1 | 12,846 | 3,267 | 3,224 | 1,368 | 912 | 813 | 1,038 | 636 | 52 | 521 | 1,015 |
| av1@veryfast | T0 | 15,519 | 1,801 | 2,633 | 2,130 | 2,502 | 647 | 3,082 | 813 | 86 | 1,134 | 691 |
| av1@veryfast | T1 | 6,306 | 1,540 | 1,268 | 397 | 208 | 346 | 917 | 455 | 80 | 642 | 453 |
| av1@medium | T0 | 48,738 | 4,714 | 10,177 | 12,818 | 4,276 | 1,874 | 5,210 | 1,744 | 200 | 4,778 | 2,948 |
| av1@medium | T1 | 11,064 | 2,273 | 3,032 | 645 | 216 | 859 | 1,632 | 569 | 97 | 974 | 767 |
| vp9@veryfast | T0 | 14,977 | 2,387 | 1,912 | 1,931 | 970 | 1,030 | 3,093 | 822 | 18 | 1,915 | 899 |
| vp9@veryfast | T1 | 8,111 | 1,676 | 1,344 | 421 | 490 | 736 | 1,811 | 538 | 15 | 574 | 505 |
| vp9@medium | T0 | 70,645 | 6,299 | 13,027 | 12,337 | 15,873 | 5,434 | 4,141 | 3,750 | 31 | 5,780 | 3,971 |
| vp9@medium | T1 | 16,776 | 3,533 | 3,184 | 2,804 | 955 | 1,753 | 2,272 | 834 | 16 | 715 | 709 |
| av2@faster | T0 | 48,141 | 5,732 | 7,678 | 9,109 | 9,508 | 1,355 | 4,617 | 3,591 | 83 | 3,311 | 3,157 |
| av2@faster | T1 | 8,060 | 2,175 | 2,244 | 102 | 278 | 414 | 928 | 698 | 68 | 618 | 537 |
| av2@medium | T0 | 66,962 | 7,365 | 8,118 | 20,504 | 10,342 | 2,104 | 8,380 | 2,998 | 100 | 3,258 | 3,794 |
| av2@medium | T1 | 17,204 | 3,346 | 3,509 | 2,513 | 698 | 1,235 | 2,847 | 1,284 | 70 | 946 | 755 |
| vvc@faster | T0 | 50,659 | 6,374 | 8,321 | 11,043 | 9,699 | 1,708 | 3,799 | 2,234 | 375 | 3,396 | 3,710 |
| vvc@faster | T1 | 12,511 | 2,711 | 3,222 | 1,496 | 921 | 432 | 1,152 | 834 | 203 | 699 | 841 |
| vvc@medium | T0 | 95,432 | 10,449 | 10,954 | 21,579 | 9,852 | 3,637 | 26,424 | 2,962 | 355 | 2,998 | 6,221 |
| vvc@medium | T1 | 20,132 | 3,937 | 4,549 | 2,988 | 992 | 2,003 | 1,913 | 1,102 | 193 | 905 | 1,549 |

The cheapest inter frame measured, H.264 veryfast T1 on wildtrack (90 % static), costs
**4,013 Ir/MB: about 80x a memcpy.** Even if every non-static MB cost a full T0 MB
(about 20,000 Ir), static MBs would still average about 2,200 Ir, about 45x the yardstick.
Every stage on the static clip goes over the yardstick. Ordered by excess at the fastest
rungs (vidyo4 T1, Ir/MB):

| stage over the yardstick | h264 vf | hevc fr | av1 vf | vp9 vf | av2 fr | vvc fr | where (function, line) |
|---|--:|--:|--:|--:|--:|--:|---|
| analysis/ME | 1,242 | 1,611 | 1,540 | 1,676 | 2,175 | 2,711 | `SbSearchContext::run`, `sad_grid_best_64x64`, `sub_pixel_variance_w16`, `halfpel_cross`, `macroblock_sad`. Likely cause (not verified): the grid search and sub-pel refinement still run where the zero or predicted MV is already exact; no static early exit appears in the profile |
| mode decision | 1,381 | 1,102 | 1,268 | 1,344 | 2,244 | 3,222 | `choose_inter_mode`, `variance_w16`, `residual_skip_views`, `chroma_skip`, `mode_bits`. Likely cause (not verified): skip is decided only after candidate measurement, not first |
| loop filters (should be ~0) | 361 | 769 | 917 | 1,811 | 928 | 1,152 | VP9: scalar per-8x8 edge-mask build (`nc-vp9/src/loopfilter.rs:216-236`, `unit_edges` 86-120); HEVC: per-4x4 scalar edge scan and boundary-strength derivation (`nc-hevc/src/deblock.rs:174-209`) |
| copies/memset | 644 | 471 | 455 | 538 | 698 | 834 | memcpy and memset (3-9 % of T1), `copy_skip_run`, `Plane::padded_view` and its checked `offset_of` (`nc-common/src/plane.rs:325`), `SourceFetch::fetch_split` |
| engine/block driver | 671 | 255 | 642 | 574 | 618 | 699 | `Encoder::code_leaf` and `code_picture`, backends' `encode_block`, H.264 `write_coded` (`nc-h264/src/backend.rs:1227-1245`, the per-MB CABAC closure and neighbour record) |
| entropy | 342 | 443 | 208 | 490 | 278 | 921 | per-MB skip and mode syntax, plus RD pricing (below) |
| MC | 234 | 185 | 346 | 736 | 414 | 432 | `whole_sample_macroblock` and predict paths: a zero-MV whole-sample prediction is itself a copy |

## Top 25 functions by absolute self cost (mean of the three clips)

T0 order; T1 shown beside each. Generic arguments are dropped from names.

#### h264@veryfast (T0 10,188 Ir/MB, T1 5,554 Ir/MB)

| # | function (self) | stage | T0 Ir/MB | T0 % | T1 Ir/MB | T1 % |
|--:|---|---|--:|--:|--:|--:|
| 1 | `nc_encoder::decision::choose_inter_mode` | mode decision | 447 | 4.4 | 299 | 5.4 |
| 2 | `nc_h264::syntax::write_residual` | entropy | 402 | 3.9 | 22 | 0.4 |
| 3 | `nc_h264::backend::write_coded` | entropy | 395 | 3.9 | 292 | 5.3 |
| 4 | `nc_encoder::encoder::Encoder::code_leaf` | engine/block driver | 379 | 3.7 | 221 | 4.0 |
| 5 | `nc_h264::backend::H264Backend::filter_superblock_row` | loop filters | 348 | 3.4 | 197 | 3.5 |
| 6 | `nc_dsp::diff::avx2::variance_w16` | mode decision | 330 | 3.2 | 240 | 4.3 |
| 7 | `nc_h264::backend::H264Backend::encode_block` | engine/block driver | 272 | 2.7 | 135 | 2.4 |
| 8 | `nc_dsp::diff::avx2::sub_pixel_variance_w16` | analysis/ME | 262 | 2.6 | 110 | 2.0 |
| 9 | `nc_encoder::encoder::Encoder::code_picture` | engine/block driver | 250 | 2.5 | 213 | 3.8 |
| 10 | `nc_dsp::codec_txfm::avx2_h264::h264_forward_8x8` | transform/quant/recon | 233 | 2.3 | 4 | 0.1 |
| 11 | `nc_h264::macroblock::residual_skip::residual_skip_views` | mode decision | 219 | 2.2 | 178 | 3.2 |
| 12 | `nc_dsp::pixel::avx2::macroblock_sad` | analysis/ME | 207 | 2.0 | 168 | 3.0 |
| 13 | `nc_dsp::pixel::avx2::sad_grid_best_64x64` | analysis/ME | 197 | 1.9 | 103 | 1.9 |
| 14 | `nc_analysis::motion::SbSearchContext::run` | analysis/ME | 182 | 1.8 | 171 | 3.1 |
| 15 | `__memcpy_avx_unaligned_erms` | copies/memset | 162 | 1.6 | 150 | 2.7 |
| 16 | `nc_dsp::pixel::avx2::chroma_skip` | mode decision | 155 | 1.5 | 126 | 2.3 |
| 17 | `nc_dsp::deblock::h264_runs::pair_avx2` | loop filters | 155 | 1.5 | 10 | 0.2 |
| 18 | `nc_h264::mc::whole_sample_macroblock` | MC | 153 | 1.5 | 120 | 2.2 |
| 19 | `nc_h264::backend::H264Backend::mode_bits` | mode decision | 152 | 1.5 | 103 | 1.9 |
| 20 | `nc_h264::backend::H264Backend::choose_macroblock` | mode decision | 151 | 1.5 | 42 | 0.7 |
| 21 | `nc_h264::macroblock::transform_chroma` | transform/quant/recon | 146 | 1.4 | 7 | 0.1 |
| 22 | `nc_dsp::deblock::avx2::luma` | loop filters | 139 | 1.4 | 39 | 0.7 |
| 23 | `__memset_avx2_unaligned_erms` | copies/memset | 138 | 1.4 | 101 | 1.8 |
| 24 | `nc_dsp::deblock::avx2::chroma_pair` | loop filters | 132 | 1.3 | 27 | 0.5 |
| 25 | `nc_dsp::codec_txfm::avx2_h264::h264_forward_quantize_mb` | transform/quant/recon | 126 | 1.2 | 3 | 0.0 |

#### h264@medium (T0 26,318 Ir/MB, T1 9,093 Ir/MB)

| # | function (self) | stage | T0 Ir/MB | T0 % | T1 Ir/MB | T1 % |
|--:|---|---|--:|--:|--:|--:|
| 1 | `nc_h264::residual::trellis::TrellisQuantizer::quantize` | transform/quant/recon | 2,419 | 9.2 | 58 | 0.6 |
| 2 | `nc_dsp::diff::avx2::variance_w16` | mode decision | 1,314 | 5.0 | 717 | 7.9 |
| 3 | `nc_encoder::decision::choose_inter_mode` | mode decision | 1,108 | 4.2 | 651 | 7.2 |
| 4 | `nc_h264::partition::choose_partition::{closure#1}` | mode decision | 1,050 | 4.0 | 90 | 1.0 |
| 5 | `nc_dsp::diff::avx2::sub_pixel_variance_w16` | analysis/ME | 1,014 | 3.9 | 243 | 2.7 |
| 6 | `nc_dsp::pixel::avx2::satd_8x8_tiles` | mode decision | 740 | 2.8 | 99 | 1.1 |
| 7 | `nc_dsp::pixel::avx2::sad_grid_best_64x64` | analysis/ME | 627 | 2.4 | 133 | 1.5 |
| 8 | `nc_h264::syntax::write_residual` | entropy | 593 | 2.3 | 18 | 0.2 |
| 9 | `nc_encoder::decision::refine::refine_codec_seed` | analysis/ME | 479 | 1.8 | 145 | 1.6 |
| 10 | `nc_encoder::decision::measurer::Measurer::measure` | mode decision | 470 | 1.8 | 231 | 2.5 |
| 11 | `nc_h264::backend::write_coded` | entropy | 469 | 1.8 | 300 | 3.3 |
| 12 | `nc_dsp::codec_txfm::avx2_h264::h264_forward_8x8` | transform/quant/recon | 468 | 1.8 | 66 | 0.7 |
| 13 | `nc_h264::residual::trellis::RateModel::level_rates` | transform/quant/recon | 455 | 1.7 | 12 | 0.1 |
| 14 | `nc_encoder::encoder::Encoder::code_leaf` | engine/block driver | 446 | 1.7 | 215 | 2.4 |
| 15 | `nc_h264::backend::H264Backend::choose_predicted_inter` | mode decision | 393 | 1.5 | 52 | 0.6 |
| 16 | `nc_h264::backend::H264Backend::filter_superblock_row` | loop filters | 392 | 1.5 | 204 | 2.2 |
| 17 | `nc_h264::backend::H264Backend::encode_block` | engine/block driver | 351 | 1.3 | 139 | 1.5 |
| 18 | `nc_h264::backend::H264Backend::mode_bits` | mode decision | 316 | 1.2 | 162 | 1.8 |
| 19 | `__memcpy_avx_unaligned_erms` | copies/memset | 316 | 1.2 | 166 | 1.8 |
| 20 | `nc_analysis::motion::SbSearchContext::run` | analysis/ME | 276 | 1.0 | 207 | 2.3 |
| 21 | `nc_dsp::diff::avx2::halfpel_cross` | loop filters | 273 | 1.0 | 57 | 0.6 |
| 22 | `nc_encoder::encoder::Encoder::code_picture` | engine/block driver | 250 | 0.9 | 213 | 2.3 |
| 23 | `nc_h264::macroblock::residual_skip::residual_skip_views` | mode decision | 246 | 0.9 | 179 | 2.0 |
| 24 | `nc_h264::macroblock::transform_chroma` | transform/quant/recon | 238 | 0.9 | 10 | 0.1 |
| 25 | `nc_dsp::pixel::avx2::macroblock_sad` | analysis/ME | 232 | 0.9 | 169 | 1.9 |

#### hevc@faster (T0 18,196 Ir/MB, T1 6,227 Ir/MB)

| # | function (self) | stage | T0 Ir/MB | T0 % | T1 Ir/MB | T1 % |
|--:|---|---|--:|--:|--:|--:|
| 1 | `nc_hevc::backend::HevcBackend::code_residual` | entropy | 1,427 | 7.8 | 212 | 3.4 |
| 2 | `nc_hevc::residual::write_residual` | entropy | 1,356 | 7.4 | 0 | 0.0 |
| 3 | `nc_hevc::syntax::write_transform_node'2` | entropy | 936 | 5.1 | 33 | 0.5 |
| 4 | `nc_dsp::codec_txfm::avx2::staged16_bounded` | transform/quant/recon | 662 | 3.6 | 67 | 1.1 |
| 5 | `nc_dsp::deblock::runs::avx2::luma` | loop filters | 515 | 2.8 | 158 | 2.5 |
| 6 | `nc_hevc::syntax::write_transform_node` | entropy | 478 | 2.6 | 40 | 0.6 |
| 7 | `nc_dsp::txfm::avx2_forward::hevc_rows` | transform/quant/recon | 478 | 2.6 | 39 | 0.6 |
| 8 | `__memcpy_avx_unaligned_erms` | copies/memset | 412 | 2.3 | 186 | 3.0 |
| 9 | `nc_dsp::codec_txfm::avx2_paired::forward` | transform/quant/recon | 381 | 2.1 | 40 | 0.6 |
| 10 | `nc_dsp::pixel::avx2::sad_grid_best_64x64` | analysis/ME | 364 | 2.0 | 314 | 5.0 |
| 11 | `nc_encoder::decision::choose_inter_mode` | mode decision | 346 | 1.9 | 160 | 2.6 |
| 12 | `nc_dsp::codec_txfm::avx2::wide::hevc_quantize_scaled_from` | transform/quant/recon | 334 | 1.8 | 36 | 0.6 |
| 13 | `nc_dsp::diff::avx2::variance_w32` | mode decision | 296 | 1.6 | 240 | 3.9 |
| 14 | `nc_hevc::backend::HevcBackend::filter_superblock_row` | loop filters | 289 | 1.6 | 224 | 3.6 |
| 15 | `nc_dsp::codec_txfm::avx2::hevc_idct16_bounded` | transform/quant/recon | 271 | 1.5 | 19 | 0.3 |
| 16 | `nc_dsp::codec_txfm::avx2::staged32_bounded` | transform/quant/recon | 253 | 1.4 | 46 | 0.7 |
| 17 | `nc_dsp::sao::avx2_stats::stats` | loop filters | 225 | 1.2 | 56 | 0.9 |
| 18 | `nc_analysis::motion::SbSearchContext::run` | analysis/ME | 210 | 1.2 | 197 | 3.2 |
| 19 | `__memset_avx2_unaligned_erms` | copies/memset | 201 | 1.1 | 107 | 1.7 |
| 20 | `nc_dsp::codec_txfm::avx2::wide::h264_dequantize` | transform/quant/recon | 200 | 1.1 | 12 | 0.2 |
| 21 | `nc_encoder::encoder::Encoder::code_leaf` | engine/block driver | 195 | 1.1 | 101 | 1.6 |
| 22 | `nc_dsp::mc::av1_avx2::put_taps` | MC | 180 | 1.0 | 89 | 1.4 |
| 23 | `nc_hevc::backend::HevcBackend::code_inter_residual` | other | 173 | 1.0 | 83 | 1.3 |
| 24 | `nc_dsp::codec_txfm::avx2::wide::hevc_idct32_bounded` | transform/quant/recon | 168 | 0.9 | 6 | 0.1 |
| 25 | `nc_hevc::deblock::EdgeStrengths::set` | loop filters | 167 | 0.9 | 121 | 1.9 |

#### hevc@medium (T0 39,938 Ir/MB, T1 13,425 Ir/MB)

| # | function (self) | stage | T0 Ir/MB | T0 % | T1 Ir/MB | T1 % |
|--:|---|---|--:|--:|--:|--:|
| 1 | `nc_hevc::backend::HevcBackend::code_residual` | entropy | 6,226 | 15.6 | 577 | 4.3 |
| 2 | `nc_encoder::decision::choose_inter_mode` | mode decision | 1,448 | 3.6 | 578 | 4.3 |
| 3 | `nc_hevc::syntax::write_transform_node` | entropy | 1,111 | 2.8 | 40 | 0.3 |
| 4 | `nc_dsp::diff::avx2::sub_pixel_variance_w16` | analysis/ME | 1,039 | 2.6 | 283 | 2.1 |
| 5 | `nc_hevc::residual_trellis::RateModel::code_level` | transform/quant/recon | 1,008 | 2.5 | 27 | 0.2 |
| 6 | `nc_hevc::residual_trellis::RateModel::enter` | transform/quant/recon | 891 | 2.2 | 30 | 0.2 |
| 7 | `nc_dsp::codec_txfm::avx2::staged32_bounded` | transform/quant/recon | 860 | 2.2 | 658 | 4.9 |
| 8 | `nc_hevc::residual::write_residual` | entropy | 855 | 2.1 | 16 | 0.1 |
| 9 | `nc_encoder::decision::measurer::Measurer::measure_four` | mode decision | 754 | 1.9 | 248 | 1.8 |
| 10 | `nc_dsp::diff::avx2::variance_w16` | mode decision | 736 | 1.8 | 250 | 1.9 |
| 11 | `nc_dsp::sao::avx2_stats::stats` | loop filters | 695 | 1.7 | 77 | 0.6 |
| 12 | `nc_dsp::diff::avx2::sub_pixel_variance_w8` | analysis/ME | 621 | 1.6 | 217 | 1.6 |
| 13 | `nc_dsp::pixel::avx2::sad_grid_best_64x64` | analysis/ME | 589 | 1.5 | 417 | 3.1 |
| 14 | `nc_dsp::diff::avx2::sub_pixel_variance_w32` | analysis/ME | 556 | 1.4 | 486 | 3.6 |
| 15 | `nc_dsp::deblock::runs::avx2::luma` | loop filters | 534 | 1.3 | 144 | 1.1 |
| 16 | `nc_dsp::mc::av1_avx2::put_taps` | MC | 499 | 1.2 | 176 | 1.3 |
| 17 | `nc_dsp::codec_txfm::avx2::staged16_bounded` | transform/quant/recon | 476 | 1.2 | 66 | 0.5 |
| 18 | `nc_dsp::diff::avx2::sub_pixel_variance_w64` | analysis/ME | 438 | 1.1 | 560 | 4.2 |
| 19 | `nc_dsp::diff::avx2::variance_w32` | mode decision | 436 | 1.1 | 362 | 2.7 |
| 20 | `nc_encoder::partition_plan::Planner::plan_node'2` | mode decision | 426 | 1.1 | 254 | 1.9 |
| 21 | `nc_hevc::residual_trellis::RateModel::advance` | transform/quant/recon | 425 | 1.1 | 11 | 0.1 |
| 22 | `nc_dsp::codec_txfm::avx2::wide::hevc_quantize_scaled_from` | transform/quant/recon | 412 | 1.0 | 87 | 0.6 |
| 23 | `__memcpy_avx_unaligned_erms` | copies/memset | 408 | 1.0 | 210 | 1.6 |
| 24 | `nc_dsp::codec_txfm::avx2_paired::forward` | transform/quant/recon | 384 | 1.0 | 101 | 0.8 |
| 25 | `nc_encoder::encoder::Encoder::code_leaf` | engine/block driver | 380 | 1.0 | 143 | 1.1 |

#### av1@veryfast (T0 13,773 Ir/MB, T1 6,051 Ir/MB)

| # | function (self) | stage | T0 Ir/MB | T0 % | T1 Ir/MB | T1 % |
|--:|---|---|--:|--:|--:|--:|
| 1 | `nc_av1::coeff::CoeffCdfs::write` | entropy | 1,188 | 8.6 | 73 | 1.2 |
| 2 | `nc_dsp::cdef::avx2_interior::block` | loop filters | 890 | 6.5 | 184 | 3.0 |
| 3 | `nc_av1::range_coder::RangeEncoder::encode_run` | entropy | 631 | 4.6 | 93 | 1.5 |
| 4 | `nc_dsp::diff::avx2::variance_w32` | mode decision | 595 | 4.3 | 247 | 4.1 |
| 5 | `nc_dsp::mc::av1_avx2::put_taps` | MC | 466 | 3.4 | 231 | 3.8 |
| 6 | `nc_dsp::deblock::avx2::av1_lanes` | loop filters | 417 | 3.0 | 0 | 0.0 |
| 7 | `nc_av1::backend::Av1Backend::code_plane` | engine/block driver | 412 | 3.0 | 195 | 3.2 |
| 8 | `nc_dsp::pixel::avx2::sad_grid_best_64x64` | analysis/ME | 364 | 2.6 | 314 | 5.2 |
| 9 | `nc_av1::backend::Av1Backend::code_block` | engine/block driver | 333 | 2.4 | 194 | 3.2 |
| 10 | `__memcpy_avx_unaligned_erms` | copies/memset | 297 | 2.2 | 206 | 3.4 |
| 11 | `nc_encoder::decision::choose_inter_mode` | mode decision | 294 | 2.1 | 130 | 2.2 |
| 12 | `nc_dsp::txfm::avx2_inverse::inverse_32_sparse` | transform/quant/recon | 292 | 2.1 | 30 | 0.5 |
| 13 | `__memset_avx2_unaligned_erms` | copies/memset | 266 | 1.9 | 156 | 2.6 |
| 14 | `nc_dsp::diff::avx2::variance_w64` | mode decision | 248 | 1.8 | 48 | 0.8 |
| 15 | `nc_dsp::cdef::avx2_interior::block4_pair` | loop filters | 237 | 1.7 | 76 | 1.3 |
| 16 | `nc_analysis::motion::SbSearchContext::run` | analysis/ME | 210 | 1.5 | 197 | 3.3 |
| 17 | `nc_dsp::diff::avx2::halfpel_cross` | loop filters | 202 | 1.5 | 74 | 1.2 |
| 18 | `u8::cdef_filter_band` | loop filters | 200 | 1.5 | 49 | 0.8 |
| 19 | `nc_dsp::txfm::avx2::quantize_words` | transform/quant/recon | 200 | 1.5 | 53 | 0.9 |
| 20 | `nc_dsp::txfm::avx2_forward::forward_32` | transform/quant/recon | 198 | 1.4 | 0 | 0.0 |
| 21 | `nc_dsp::diff::avx2::sub_pixel_variance_w32` | analysis/ME | 193 | 1.4 | 101 | 1.7 |
| 22 | `nc_dsp::cdef::direction_avx2::find_dir` | loop filters | 190 | 1.4 | 43 | 0.7 |
| 23 | `nc_av1::coeff::CoeffCdfs::cost` | mode decision | 186 | 1.4 | 16 | 0.3 |
| 24 | `nc_dsp::txfm::avx2_forward::forward_32_low` | transform/quant/recon | 172 | 1.2 | 111 | 1.8 |
| 25 | `nc_dsp::diff::avx2::variance_w16` | mode decision | 152 | 1.1 | 77 | 1.3 |

#### av1@medium (T0 49,754 Ir/MB, T1 11,493 Ir/MB)

| # | function (self) | stage | T0 Ir/MB | T0 % | T1 Ir/MB | T1 % |
|--:|---|---|--:|--:|--:|--:|
| 1 | `nc_av1::backend::quantizer::trellis_quantize` | transform/quant/recon | 7,617 | 15.3 | 232 | 2.0 |
| 2 | `nc_av1::coeff::CoeffCdfs::cost` | mode decision | 2,319 | 4.7 | 76 | 0.7 |
| 3 | `nc_av1::coeff::trellis::RateModel::level_rates` | transform/quant/recon | 1,519 | 3.1 | 29 | 0.2 |
| 4 | `nc_av1::backend::Av1Backend::code_block` | engine/block driver | 1,517 | 3.0 | 351 | 3.1 |
| 5 | `nc_av1::range_coder::RangeEncoder::encode_run` | entropy | 1,160 | 2.3 | 133 | 1.2 |
| 6 | `nc_dsp::cdef::avx2_interior::block` | loop filters | 1,119 | 2.2 | 201 | 1.8 |
| 7 | `nc_encoder::decision::choose_inter_mode` | mode decision | 1,098 | 2.2 | 376 | 3.3 |
| 8 | `__memcpy_avx_unaligned_erms` | copies/memset | 1,008 | 2.0 | 287 | 2.5 |
| 9 | `nc_av1::cdf::CdfContext::swap_at` | engine/block driver | 956 | 1.9 | 0 | 0.0 |
| 10 | `nc_av1::coeff::CoeffCdfs::write` | entropy | 897 | 1.8 | 48 | 0.4 |
| 11 | `nc_av1::coeff::Magnitudes::cost` | mode decision | 854 | 1.7 | 3 | 0.0 |
| 12 | `nc_av1::backend::Av1Backend::code_plane` | engine/block driver | 831 | 1.7 | 266 | 2.3 |
| 13 | `nc_av1::backend::loop_filters::CdefPass::filter_band` | loop filters | 787 | 1.6 | 130 | 1.1 |
| 14 | `nc_av1::coeff::CoeffCdfs::write` | entropy | 778 | 1.6 | 0 | 0.0 |
| 15 | `nc_dsp::diff::avx2::variance_w16` | mode decision | 728 | 1.5 | 302 | 2.6 |
| 16 | `nc_dsp::diff::avx2::sub_pixel_variance_w16` | analysis/ME | 713 | 1.4 | 152 | 1.3 |
| 17 | `nc_dsp::deblock::avx2::av1_lanes` | loop filters | 645 | 1.3 | 400 | 3.5 |
| 18 | `nc_dsp::txfm::avx2::quantize_words` | transform/quant/recon | 612 | 1.2 | 64 | 0.6 |
| 19 | `nc_dsp::mc::av1_avx2::put_taps` | MC | 608 | 1.2 | 176 | 1.5 |
| 20 | `nc_dsp::pixel::avx2::sad_grid_best_64x64` | analysis/ME | 555 | 1.1 | 387 | 3.4 |
| 21 | `nc_dsp::diff::avx2::variance_w32` | mode decision | 475 | 1.0 | 332 | 2.9 |
| 22 | `nc_av1::range_coder::SymbolWriter::bits_since` | entropy | 471 | 0.9 | 0 | 0.0 |
| 23 | `nc_dsp::diff::avx2::sub_pixel_variance_w32` | analysis/ME | 457 | 0.9 | 255 | 2.2 |
| 24 | `nc_av1::backend::Av1Backend::filter_superblock_row` | loop filters | 456 | 0.9 | 163 | 1.4 |
| 25 | `nc_av1::backend::Av1Backend::price_tx_quarters` | other | 450 | 0.9 | 20 | 0.2 |

#### vp9@veryfast (T0 13,761 Ir/MB, T1 8,046 Ir/MB)

| # | function (self) | stage | T0 Ir/MB | T0 % | T1 Ir/MB | T1 % |
|--:|---|---|--:|--:|--:|--:|
| 1 | `nc_vp9::backend::Vp9Backend::encode_block` | engine/block driver | 1,416 | 10.3 | 311 | 3.9 |
| 2 | `nc_vp9::backend::Vp9Backend::code_residuals` | entropy | 920 | 6.7 | 523 | 6.5 |
| 3 | `nc_vp9::backend::Vp9Backend::end_frame` | loop filters | 875 | 6.4 | 179 | 2.2 |
| 4 | `nc_vp9::backend::Vp9Backend::filter_superblock_row` | loop filters | 830 | 6.0 | 787 | 9.8 |
| 5 | `nc_dsp::vp9_loop_filter::packed::run_paired` | loop filters | 774 | 5.6 | 561 | 7.0 |
| 6 | `nc_dsp::pixel::avx2::sad_grid_best_64x64` | analysis/ME | 595 | 4.3 | 154 | 1.9 |
| 7 | `nc_dsp::txfm::avx2_forward::forward_16_bounded` | transform/quant/recon | 503 | 3.7 | 226 | 2.8 |
| 8 | `nc_dsp::vp9_mc_simd::driver::by_width` | MC | 382 | 2.8 | 298 | 3.7 |
| 9 | `nc_dsp::diff::avx2::variance_w32` | mode decision | 336 | 2.4 | 231 | 2.9 |
| 10 | `nc_dsp::vp9_inverse::packed::avx2::inverse` | transform/quant/recon | 334 | 2.4 | 40 | 0.5 |
| 11 | `nc_analysis::motion::SbSearchContext::run` | analysis/ME | 308 | 2.2 | 273 | 3.4 |
| 12 | `nc_dsp::vp9_mc_simd::driver::by_width` | MC | 248 | 1.8 | 193 | 2.4 |
| 13 | `nc_dsp::diff::avx2::variance_w16` | mode decision | 226 | 1.6 | 161 | 2.0 |
| 14 | `nc_dsp::diff::avx2::sub_pixel_variance_w32` | analysis/ME | 221 | 1.6 | 113 | 1.4 |
| 15 | `__memset_avx2_unaligned_erms` | copies/memset | 213 | 1.5 | 140 | 1.7 |
| 16 | `nc_dsp::txfm::avx2::quantize_from_words` | transform/quant/recon | 199 | 1.4 | 60 | 0.7 |
| 17 | `nc_vp9::backend::inter::cheapest_inter_mode` | mode decision | 191 | 1.4 | 111 | 1.4 |
| 18 | `__memcpy_avx_unaligned_erms` | copies/memset | 189 | 1.4 | 161 | 2.0 |
| 19 | `nc_vp9::probs::best_pivot_update{closure}` | other | 162 | 1.2 | 75 | 0.9 |
| 20 | `nc_dsp::diff::avx2::halfpel_cross` | loop filters | 154 | 1.1 | 71 | 0.9 |
| 21 | `nc_encoder::decision::choose_inter_mode` | mode decision | 151 | 1.1 | 101 | 1.3 |
| 22 | `nc_vp9::recon::ResidualBuffers::residual_of` | transform/quant/recon | 145 | 1.1 | 17 | 0.2 |
| 23 | `nc_dsp::diff::avx2::halfpel_cross` | loop filters | 141 | 1.0 | 41 | 0.5 |
| 24 | `nc_encoder::encoder::Encoder::code_leaf` | engine/block driver | 136 | 1.0 | 92 | 1.1 |
| 25 | `nc_vp9::inter_pred::predict` | MC | 135 | 1.0 | 99 | 1.2 |

#### vp9@medium (T0 64,535 Ir/MB, T1 16,054 Ir/MB)

| # | function (self) | stage | T0 Ir/MB | T0 % | T1 Ir/MB | T1 % |
|--:|---|---|--:|--:|--:|--:|
| 1 | `nc_vp9::backend::Vp9Backend::code_residuals` | entropy | 15,958 | 24.7 | 934 | 5.8 |
| 2 | `nc_vp9::backend::Vp9Backend::encode_block` | engine/block driver | 4,531 | 7.0 | 365 | 2.3 |
| 3 | `nc_dsp::vp9_mc_simd::driver::by_width` | MC | 3,232 | 5.0 | 1,414 | 8.8 |
| 4 | `nc_vp9::coeff::cost` | mode decision | 2,560 | 4.0 | 46 | 0.3 |
| 5 | `nc_vp9::coeff::trellis::RateModel::level_rates` | transform/quant/recon | 2,488 | 3.9 | 58 | 0.4 |
| 6 | `nc_vp9::backend::Vp9Backend::end_frame` | loop filters | 2,177 | 3.4 | 212 | 1.3 |
| 7 | `nc_dsp::txfm::avx2_forward::forward_32_bounded` | transform/quant/recon | 1,672 | 2.6 | 1,471 | 9.2 |
| 8 | `nc_dsp::vp9_inverse::packed::avx2::inverse` | transform/quant/recon | 1,113 | 1.7 | 61 | 0.4 |
| 9 | `__memcpy_avx_unaligned_erms` | copies/memset | 1,087 | 1.7 | 227 | 1.4 |
| 10 | `nc_dsp::diff::avx2::variance_w16` | mode decision | 1,070 | 1.7 | 339 | 2.1 |
| 11 | `nc_vp9::backend::Vp9Backend::filter_superblock_row` | loop filters | 1,052 | 1.6 | 795 | 4.9 |
| 12 | `nc_dsp::txfm::avx2::quantize_from_words` | transform/quant/recon | 1,017 | 1.6 | 169 | 1.0 |
| 13 | `nc_dsp::diff::avx2::sub_pixel_variance_w16` | analysis/ME | 983 | 1.5 | 246 | 1.5 |
| 14 | `nc_vp9::transform::forward` | transform/quant/recon | 868 | 1.3 | 37 | 0.2 |
| 15 | `nc_encoder::decision::choose_inter_mode` | mode decision | 833 | 1.3 | 254 | 1.6 |
| 16 | `nc_vp9::recon::ResidualBuffers::residual_of` | transform/quant/recon | 817 | 1.3 | 31 | 0.2 |
| 17 | `nc_vp9::backend::inter::cheapest_inter_mode` | mode decision | 762 | 1.2 | 159 | 1.0 |
| 18 | `nc_dsp::vp9_loop_filter::packed::run_paired` | loop filters | 646 | 1.0 | 527 | 3.3 |
| 19 | `nc_dsp::pixel::avx2::sad_grid_best_64x64` | analysis/ME | 617 | 1.0 | 512 | 3.2 |
| 20 | `nc_dsp::diff::avx2::sub_pixel_variance_w64` | analysis/ME | 578 | 0.9 | 882 | 5.5 |
| 21 | `nc_dsp::diff::avx2::variance_w32` | mode decision | 570 | 0.9 | 339 | 2.1 |
| 22 | `nc_dsp::txfm::avx2_forward::forward_16_bounded` | transform/quant/recon | 559 | 0.9 | 110 | 0.7 |
| 23 | `nc_dsp::txfm::avx2::forward_8_raster` | transform/quant/recon | 551 | 0.9 | 41 | 0.3 |
| 24 | `nc_encoder::decision::measurer::Measurer::measure_four` | mode decision | 549 | 0.9 | 155 | 1.0 |
| 25 | `nc_dsp::diff::avx2::sub_pixel_variance_w32` | analysis/ME | 541 | 0.8 | 333 | 2.1 |

#### av2@faster (T0 40,309 Ir/MB, T1 8,054 Ir/MB)

| # | function (self) | stage | T0 Ir/MB | T0 % | T1 Ir/MB | T1 % |
|--:|---|---|--:|--:|--:|--:|
| 1 | `nc_av2::coeff::code` | entropy | 2,626 | 6.5 | 71 | 0.9 |
| 2 | `__memcpy_avx_unaligned_erms` | copies/memset | 1,327 | 3.3 | 233 | 2.9 |
| 3 | `nc_av2::coeff::write_typed_with_stats` | entropy | 1,263 | 3.1 | 25 | 0.3 |
| 4 | `nc_av2::entropy::Writer::code_model` | entropy | 1,189 | 2.9 | 41 | 0.5 |
| 5 | `nc_av2::block_coder::quantizer::Quantizer::code` | transform/quant/recon | 1,184 | 2.9 | 31 | 0.4 |
| 6 | `nc_dsp::txfm::avx2::quantize_from` | transform/quant/recon | 1,114 | 2.8 | 29 | 0.4 |
| 7 | `nc_dsp::cdef::avx2_interior::block` | loop filters | 1,027 | 2.5 | 108 | 1.3 |
| 8 | `nc_encoder::decision::choose_inter_mode` | mode decision | 953 | 2.4 | 240 | 3.0 |
| 9 | `nc_av2::block_coder::quantizer::conform_parity` | transform/quant/recon | 891 | 2.2 | 0 | 0.0 |
| 10 | `__memset_avx2_unaligned_erms` | copies/memset | 852 | 2.1 | 271 | 3.4 |
| 11 | `nc_dsp::av2_txfm::avx2::forward` | transform/quant/recon | 768 | 1.9 | 35 | 0.4 |
| 12 | `nc_av2::block_coder::BlockCoder::code_inter_plane` | engine/block driver | 753 | 1.9 | 26 | 0.3 |
| 13 | `nc_dsp::diff::avx2::variance_w16` | mode decision | 748 | 1.9 | 216 | 2.7 |
| 14 | `nc_dsp::av2_txfm::avx2::forward` | transform/quant/recon | 684 | 1.7 | 1 | 0.0 |
| 15 | `nc_dsp::diff::avx2::sub_pixel_variance_w16` | analysis/ME | 657 | 1.6 | 43 | 0.5 |
| 16 | `nc_av2::block_state::BlockState::coeff_context` | entropy | 594 | 1.5 | 16 | 0.2 |
| 17 | `nc_av2::block_coder::BlockCoder::write_coefficients` | entropy | 572 | 1.4 | 15 | 0.2 |
| 18 | `nc_dsp::mc::av1_avx2::put_taps` | MC | 522 | 1.3 | 118 | 1.5 |
| 19 | `nc_av2::backend::Av2Backend::encode_block` | engine/block driver | 511 | 1.3 | 101 | 1.3 |
| 20 | `nc_dsp::av2_txfm::avx2::forward` | transform/quant/recon | 507 | 1.3 | 16 | 0.2 |
| 21 | `nc_av2::entropy::Writer::bits_since` | entropy | 501 | 1.2 | 0 | 0.0 |
| 22 | `nc_encoder::decision::refine::refine_codec_seed` | analysis/ME | 454 | 1.1 | 64 | 0.8 |
| 23 | `nc_av2::mv_refs::ReferenceGrid::candidates_for` | analysis/ME | 452 | 1.1 | 151 | 1.9 |
| 24 | `nc_dsp::pixel::avx2::sad_grid_best_64x64` | analysis/ME | 447 | 1.1 | 395 | 4.9 |
| 25 | `nc_dsp::diff::avx2::variance_w32` | mode decision | 441 | 1.1 | 364 | 4.5 |

#### av2@medium (T0 60,270 Ir/MB, T1 15,271 Ir/MB)

| # | function (self) | stage | T0 Ir/MB | T0 % | T1 Ir/MB | T1 % |
|--:|---|---|--:|--:|--:|--:|
| 1 | `nc_av2::block_coder::quantizer::Quantizer::code` | transform/quant/recon | 6,204 | 10.3 | 320 | 2.1 |
| 2 | `nc_av2::coeff::code` | entropy | 2,378 | 3.9 | 56 | 0.4 |
| 3 | `nc_dsp::cdef::avx2_interior::block` | loop filters | 2,277 | 3.8 | 257 | 1.7 |
| 4 | `nc_av2::coeff::trellis::RateModel::level_rates` | transform/quant/recon | 1,922 | 3.2 | 55 | 0.4 |
| 5 | `nc_av2::coeff::trellis::RateModel::zero_step` | transform/quant/recon | 1,822 | 3.0 | 61 | 0.4 |
| 6 | `nc_dsp::txfm::avx2::quantize_from` | transform/quant/recon | 1,475 | 2.4 | 283 | 1.9 |
| 7 | `nc_av2::block_coder::quantizer::conform_parity` | transform/quant/recon | 1,250 | 2.1 | 42 | 0.3 |
| 8 | `nc_av2::coeff::write_typed_with_stats` | entropy | 1,243 | 2.1 | 53 | 0.3 |
| 9 | `__memcpy_avx_unaligned_erms` | copies/memset | 1,136 | 1.9 | 304 | 2.0 |
| 10 | `nc_encoder::decision::choose_inter_mode` | mode decision | 1,136 | 1.9 | 369 | 2.4 |
| 11 | `nc_av2::entropy::Writer::code_model` | entropy | 982 | 1.6 | 15 | 0.1 |
| 12 | `__memset_avx2_unaligned_erms` | copies/memset | 969 | 1.6 | 669 | 4.4 |
| 13 | `nc_av2::block_coder::BlockCoder::code_inter_plane` | engine/block driver | 934 | 1.6 | 189 | 1.2 |
| 14 | `nc_av2::entropy::Writer::code_interval` | entropy | 903 | 1.5 | 100 | 0.7 |
| 15 | `nc_encoder::aq::BlockAq::plan_layer` | analysis/ME | 900 | 1.5 | 13 | 0.1 |
| 16 | `nc_dsp::av2_txfm::avx2::forward` | transform/quant/recon | 878 | 1.5 | 309 | 2.0 |
| 17 | `nc_dsp::diff::avx2::sub_pixel_variance_w16` | analysis/ME | 855 | 1.4 | 164 | 1.1 |
| 18 | `nc_av2::deblock::edges::filter_picture` | loop filters | 838 | 1.4 | 367 | 2.4 |
| 19 | `nc_dsp::diff::avx2::variance_w16` | mode decision | 827 | 1.4 | 287 | 1.9 |
| 20 | `nc_dsp::mc::av1_avx2::put_taps` | MC | 762 | 1.3 | 210 | 1.4 |
| 21 | `nc_dsp::deblock::avx2::av2_chunk` | loop filters | 652 | 1.1 | 518 | 3.4 |
| 22 | `nc_av2::block_state::BlockState::coeff_context` | entropy | 651 | 1.1 | 55 | 0.4 |
| 23 | `nc_dsp::av2_txfm::avx2::forward` | transform/quant/recon | 642 | 1.1 | 428 | 2.8 |
| 24 | `nc_dsp::pixel::avx2::sad_grid_best_64x64` | analysis/ME | 617 | 1.0 | 512 | 3.4 |
| 25 | `nc_dsp::cdef::avx2_interior::block4_pair` | loop filters | 610 | 1.0 | 84 | 0.5 |

#### vvc@faster (T0 40,523 Ir/MB, T1 11,599 Ir/MB)

| # | function (self) | stage | T0 Ir/MB | T0 % | T1 Ir/MB | T1 % |
|--:|---|---|--:|--:|--:|--:|
| 1 | `nc_vvc::coeff::walk_sized` | entropy | 3,233 | 8.0 | 25 | 0.2 |
| 2 | `nc_vvc::coeff::walk_sized` | entropy | 1,965 | 4.8 | 54 | 0.5 |
| 3 | `nc_vvc::recon::quantize_view` | transform/quant/recon | 1,932 | 4.8 | 160 | 1.4 |
| 4 | `nc_vvc::syntax::amvp_coding` | entropy | 1,660 | 4.1 | 381 | 3.3 |
| 5 | `nc_vvc::backend::VvcBackend::encode_block` | engine/block driver | 1,336 | 3.3 | 412 | 3.5 |
| 6 | `nc_vvc::cabac::CabacWriter::encode_bin` | entropy | 1,249 | 3.1 | 78 | 0.7 |
| 7 | `nc_dsp::pixel::avx2::satd_8x8_tiles` | mode decision | 1,093 | 2.7 | 662 | 5.7 |
| 8 | `nc_encoder::decision::choose_inter_mode` | mode decision | 883 | 2.2 | 272 | 2.3 |
| 9 | `nc_dsp::deblock::runs::avx2::vvc` | loop filters | 726 | 1.8 | 319 | 2.8 |
| 10 | `nc_vvc::filter::edge` | loop filters | 627 | 1.5 | 315 | 2.7 |
| 11 | `nc_dsp::pixel::avx2::sad_grid_best_64x64` | analysis/ME | 617 | 1.5 | 512 | 4.4 |
| 12 | `nc_dsp::codec_txfm::avx2::staged32_bounded` | transform/quant/recon | 603 | 1.5 | 267 | 2.3 |
| 13 | `nc_dsp::diff::avx2::variance_w16` | mode decision | 594 | 1.5 | 207 | 1.8 |
| 14 | `nc_vvc::recon::coded_groups` | transform/quant/recon | 566 | 1.4 | 47 | 0.4 |
| 15 | `__memset_avx2_unaligned_erms` | copies/memset | 561 | 1.4 | 331 | 2.9 |
| 16 | `nc_vvc::inter::predict_with` | MC | 534 | 1.3 | 155 | 1.3 |
| 17 | `nc_vvc::motion::MotionGrid::split_contexts` | entropy | 513 | 1.3 | 232 | 2.0 |
| 18 | `nc_vvc::affine_search::Frame::satd` | analysis/ME | 485 | 1.2 | 136 | 1.2 |
| 19 | `__memcpy_avx_unaligned_erms` | copies/memset | 480 | 1.2 | 177 | 1.5 |
| 20 | `nc_dsp::codec_txfm::avx2::staged16_bounded` | transform/quant/recon | 458 | 1.1 | 66 | 0.6 |
| 21 | `nc_vvc::motion::MotionGrid::predictors` | analysis/ME | 421 | 1.0 | 138 | 1.2 |
| 22 | `nc_dsp::diff::avx2::variance_w32` | mode decision | 419 | 1.0 | 335 | 2.9 |
| 23 | `nc_dsp::mc::av1_avx2::put_taps` | MC | 381 | 0.9 | 87 | 0.7 |
| 24 | `nc_dsp::codec_txfm::avx2::wide::hevc_idct32_bounded` | transform/quant/recon | 370 | 0.9 | 12 | 0.1 |
| 25 | `nc_dsp::codec_txfm::avx2_paired::forward` | transform/quant/recon | 366 | 0.9 | 67 | 0.6 |

#### vvc@medium (T0 84,164 Ir/MB, T1 19,811 Ir/MB)

| # | function (self) | stage | T0 Ir/MB | T0 % | T1 Ir/MB | T1 % |
|--:|---|---|--:|--:|--:|--:|
| 1 | `nc_dsp::vvc_alf::samples` | loop filters | 13,222 | 15.7 | 0 | 0.0 |
| 2 | `nc_vvc::recon::quantize_view` | transform/quant/recon | 7,325 | 8.7 | 348 | 1.8 |
| 3 | `nc_vvc::coeff::walk_sized` | entropy | 3,058 | 3.6 | 90 | 0.5 |
| 4 | `nc_vvc::alf::Analysis::decide::nc_vvc::backend::alf_search::AlfSearch::filter::{closure#3}` | loop filters | 2,156 | 2.6 | 2 | 0.0 |
| 5 | `nc_vvc::coeff::walk_sized` | entropy | 1,878 | 2.2 | 40 | 0.2 |
| 6 | `nc_dsp::vvc_alf::avx2::gram` | loop filters | 1,792 | 2.1 | 0 | 0.0 |
| 7 | `nc_vvc::syntax::amvp_coding` | entropy | 1,673 | 2.0 | 452 | 2.3 |
| 8 | `nc_dsp::vvc_alf::avx2::filter_block_row` | loop filters | 1,480 | 1.8 | 357 | 1.8 |
| 9 | `nc_vvc::backend::VvcBackend::encode_block` | engine/block driver | 1,466 | 1.7 | 533 | 2.7 |
| 10 | `nc_encoder::decision::choose_inter_mode` | mode decision | 1,454 | 1.7 | 490 | 2.5 |
| 11 | `nc_vvc::cabac::CabacWriter::encode_bin` | entropy | 1,227 | 1.5 | 74 | 0.4 |
| 12 | `nc_dsp::codec_txfm::avx2::staged32_bounded` | transform/quant/recon | 1,187 | 1.4 | 872 | 4.4 |
| 13 | `nc_dsp::diff::avx2::sub_pixel_variance_w16` | analysis/ME | 1,154 | 1.4 | 207 | 1.0 |
| 14 | `nc_dsp::pixel::avx2::satd_8x8_tiles` | mode decision | 1,129 | 1.3 | 743 | 3.8 |
| 15 | `nc_dsp::mc::av1_avx2::put_taps` | MC | 1,123 | 1.3 | 253 | 1.3 |
| 16 | `nc_dsp::vvc_intra::avx2::predict` | other | 1,059 | 1.3 | 296 | 1.5 |
| 17 | `__memcpy_avx_unaligned_erms` | copies/memset | 976 | 1.2 | 272 | 1.4 |
| 18 | `nc_dsp::diff::avx2::variance_w16` | mode decision | 954 | 1.1 | 254 | 1.3 |
| 19 | `nc_vvc::trellis::RateModel::enter` | transform/quant/recon | 941 | 1.1 | 16 | 0.1 |
| 20 | `__memset_avx2_unaligned_erms` | copies/memset | 902 | 1.1 | 474 | 2.4 |
| 21 | `nc_encoder::aq::BlockAq::plan_layer` | analysis/ME | 890 | 1.1 | 13 | 0.1 |
| 22 | `nc_dsp::diff::avx2::sub_pixel_variance_w32` | analysis/ME | 760 | 0.9 | 476 | 2.4 |
| 23 | `nc_vvc::trellis::RateModel::price_level` | transform/quant/recon | 720 | 0.9 | 13 | 0.1 |
| 24 | `nc_dsp::deblock::runs::avx2::vvc` | loop filters | 714 | 0.8 | 307 | 1.6 |
| 25 | `nc_encoder::decision::measurer::Measurer::measure_four` | mode decision | 700 | 0.8 | 165 | 0.8 |

## Flags

Each flag gives the measured share, the call path from `report --by file|line`, and a
one-line likely cause. A likely cause is read from the code at the cited lines and is not
verified by an experiment.

1. **VVC medium: ALF is 28.6 % of T0** (loop-filter stage; ALF files 11.7-21.7 % of T0;
   16,500-26,400 Ir/MB). T1 is under 1 %. The single hottest spot is
   `nc-dsp/src/vvc_alf/mod.rs:713-718` (`samples`, the encoder's ALF statistics gather),
   with 23.6 M Ir per frame, **8.4 % of a wildtrack T0 frame**, from a scalar per-sample
   closure loop. `vvc_alf::avx2` holds only 0.3 M. Likely cause: the Wiener-statistics
   sample gather has no SIMD kernel, and every T0 frame runs full ALF estimation.
2. **Entropy and RD rate pricing are 22-25 % of T0 at HEVC faster, VVC faster, AV2 faster,
   HEVC medium and VP9 medium,** against 6-10 % for H.264. Per output bit, the stage costs
   H.264 and VP9 veryfast 70-100 Ir/bit, HEVC faster 130-275, VVC faster 305-455,
   AV2 faster 295-545, HEVC medium 370-465, VP9 medium 515-840. A coder that writes each
   bin once costs tens of Ir/bit. Call paths:
   VVC `contexts.rs:110-133` (`price_and_update` / `encode_bin`: contexts priced *and
   adapted* during RD), `coeff.rs:396,464,946`;
   HEVC `residual.rs:215-224` (sig_coeff_flag loop), `cabac.rs:176`, `rate.rs:58,88`;
   AV2 `entropy.rs:270` (CDF adaptation), `entropy.rs:680` (recording writer log),
   `coeff/symbols.rs:251-259`, `coeff/models.rs:230`.
   Likely cause: coefficients are coded or priced with adaptive contexts once per RD
   candidate, and AV2 also codes the tile again from the log.

   **Correction (2026-12-02, entropy-cost follow-up; same runs, re-split by function).**
   The stage classifier matched `code_residual` as entropy. HEVC's
   `HevcBackend::code_residual` (`nc-hevc/src/backend/residual.rs:75`) and VP9's
   `Vp9Backend::code_residuals` are the transform, quantiser (trellis inlined) and
   reconstruction drivers; neither prices nor writes bins. Moved to transform/quant/recon,
   the entropy share of T0 (mean of the three clips) is:

   | codec@preset | entropy % of T0 (was) | pricing % | final write % | entropy Ir/bit | write Ir/bit |
   |---|--:|--:|--:|--:|--:|
   | h264@veryfast | 10.3 (10.3) | 0 | 10.3 | 73-85 | 73-85 |
   | hevc@faster | 16.6 (24.2) | 7.3 | 9.2 | 87-187 | 80-93 |
   | hevc@medium | 6.4 (21.7) | 2.2 | 4.2 | 100-134 | 78-86 |
   | vvc@faster | 23.9 (23.9) | 8.5 | 15.4 | 342-492 | 222-318 |
   | vvc@medium | 11.4 (11.4) | 4.1 | 7.3 | 389-432 | 237-312 |
   | av2@faster | 21.6 (21.6) | 3.7 | 17.9 | 294-546 | 237-450 |
   | av2@medium | 15.1 (15.1) | 2.7 | 12.4 | 371-526 | 301-433 |
   | vp9@medium | 3.8 (27.4) | 3.6 | 0.2 | 57-156 | not separable |

   Pricing = functions of the rate estimators (`BitEstimator`, `BitCost`, AV2's frozen
   pricer in `write_typed_with_stats`, `rate_model`, VP9 `coeff::cost`); write = the rest
   of the entropy stage. VVC's `syntax::amvp_coding` (3.1 M Ir per wildtrack T0 frame) is
   an MV rate used in motion choice and is counted under write here, so VVC pricing is
   understated by about 2 points. VP9's real coder is inlined into `code_residuals`, so
   its write share cannot be split out of a self-cost profile.

   What follows for this defect:
   - **HEVC is not an outlier.** Its final write costs 78-93 Ir/bit, about H.264's. Most
     of the old HEVC medium share was the trellis inside `code_residual`.
   - **VP9 medium's share is its trellis** (defect 4), not entropy coding.
   - **AV2 does not code the tile twice.** The recording writer only logs intervals, and
     `Writer::replay` runs the range coder on them once, with no second syntax walk
     (`entropy.rs:674-700`, `816-847`). AV2 RD pricing is already frozen and modelled
     (`av2.estimate_adaptation` 0, `av2.coeff_rate_model` 1). Its cost is the single
     final write, 237-450 Ir/bit: CDF adaptation (`entropy.rs:262-272`), the coefficient
     walk (`coeff.rs`, `coeff/models.rs:230`) and pricing the log again for in-frame rate
     control (`Writer::bits_since`, 3.1 M Ir per wildtrack T0 frame).
   - **VVC is the one codec where pricing dominates:** `walk_sized::<BitCost>` is 24.0 M
     Ir per wildtrack T0 frame (16.5 %), against 8.7 M for the final walk. The pricing is
     already table-driven (`Context::price_and_update`, `contexts.rs:117-124`); its
     per-bin cost is the context update (`contexts.rs:109-112`) and a 1.7 KB
     `CoeffContexts` copy per priced unit (`inter_cost.rs:131-134`). The open lever is
     AV2's: price from contexts frozen for the trial. It changes decisions, so it needs
     the fast loop and a screen.
3. **VP9 medium: trellis is 9.6-19.1 % of T0** (files `coeff_trellis.rs` and
   `nc-encoder/src/trellis.rs`), plus `coeff.rs` at about 10 %. That makes VP9 medium's
   T0 the most expensive outside VVC medium (64,500 Ir/MB, against HEVC medium 39,900).
   Hot lines: `coeff_trellis.rs:138-145` (`probs_at`, the neighbour context per scan
   position), `coeff_trellis.rs:293-321` (per-coefficient candidate distortion in `f64`),
   `nc-encoder/src/trellis.rs:953-964`. Likely cause: the exact-context trellis with an
   `f64` distortion per candidate, run on every coded block. AV1 medium (7.7-13.6 %) and
   HEVC medium (7.3-14.4 %) are the same pattern, smaller.
4. **VP9 veryfast: loop filter is 21 % of T0 and T1** (1,600-2,660 Ir/MB, against H.264
   veryfast at 300-650). In wildtrack T1 the SIMD filter (`vp9_loop_filter/packed.rs`)
   costs 127 k Ir per frame. The scalar mask build in `nc-vp9/src/loopfilter.rs` costs
   about 1.1 M: line 0 (inlined), lines 216-236 (per-8x8 mode-info loop) and `unit_edges`
   at 86-120. Likely cause: per-8x8 scalar edge-mask construction over every superblock,
   even where every block is skip with no edges to filter.
5. **Static content is 45-80x the memcpy yardstick at every codec** (table above). ME
   plus mode decision is 39-54 % of T1 at the fastest rungs: 2,600-5,900 Ir/MB on
   vidyo4 T1 against a budget of about 50. Call path: `SbSearchContext::run`,
   `sad_grid_best_64x64`, `sub_pixel_variance_w16/32`, `halfpel_cross`, then
   `choose_inter_mode`, `variance_w16`, `residual_skip_views`, `chroma_skip`. Likely
   cause: no early static or zero-MV exit before the search and candidate measurement.
6. **Copies and memset are 6.6-11 % of T1 at the fastest rungs** (H.264 veryfast 11.0 %,
   AV2 faster 8.3 %, HEVC faster 7.8 %). libc `memcpy` plus `memset` alone are 3-9 % of
   T1 (file share), rising to 8.8 % at AV2 medium wildtrack T1, where `memset` is
   6.5 %. Other contributors: `copy_skip_run`, `Plane::padded_view` with its checked
   `offset_of` (`nc-common/src/plane.rs:325`), `nc-common/src/aligned.rs:44` and
   `SourceFetch::fetch_split`. Callers of the libc calls need a call-graph profile
   (`hotpath_audit.py`). Likely cause: per-block scratch buffers cleared or copied
   whole, which `memset` growing on the more static T1 frames suggests.
7. **H.264 veryfast: the engine and block driver are 10.7 % of T0 and 12.7 % of T1**
   (`Encoder::code_leaf`, `Encoder::code_picture`, `H264Backend::encode_block`, plus
   `write_coded` at 3.9 % and 5.3 % classed as entropy). The sibling HEVC faster spends
   3.7 % and 4.7 %. Lines: `nc-h264/src/backend.rs:1227-1245` (`write_coded`: the
   per-MB CABAC closure, the neighbour gather and the `MbInfo` record),
   `backend/codec_backend.rs:445`, `backend/inter.rs:610`. Likely cause: per-MB work
   done 3600 times per frame (neighbour structs, `Option<MbInfo>` records) where the
   larger-block codecs do it per CU.
8. **H.264 chroma** (another agent is fixing it): functions named chroma are 4.6-7.3 % of
   T0 and T1 at veryfast, under 0.8 % in every other codec.
9. **Key frames, sibling gap: VVC faster's key costs 198,000-281,000 Ir/MB, against
   34,000-37,000 for HEVC faster (about 7x).** AV2 faster's is 110,000-149,000. AV1
   medium's is 290,000-410,000, against 68,000-81,000 at AV1 veryfast. Frame 0 has no
   function attribution in `frame_cost.py` (start-up shares its dump), so the cause needs
   a run with a second key frame (`--keyframe`).
10. **T1 close to T0 at the fastest rungs: VP9 veryfast T1/T0 is 0.54-0.64 and H.264
    veryfast 0.48-0.62,** while T1 frames carry about a tenth of T0's bytes. Their T1 is
    dominated by fixed per-MB costs: ME, mode decision, VP9's loop-filter mask build
    (flag 4) and H.264's driver (flag 7).
11. **AV2 faster T0 is 3x AV1 veryfast** (40,300 against 13,800 Ir/MB) and above HEVC
    faster (18,200). Its entropy stage alone is 12,300 Ir/MB on wildtrack, against 1,300
    for AV1 veryfast (flag 2). AV2 has no veryfast rung.
12. **Small, but not lean-encoder costs** (each 0.4-1.7 % of T1):
    - `core::slice::sort::select::partition_at_index::<u32>` takes 0.5-1.7 % of T1. These
      are per-frame medians: `nc-analysis/src/noise.rs:132-159`,
      `nc-encoder/src/quality_cap.rs:193` and `layer_propagation.rs:358`.
    - `OnceCell<f32>::try_init` in AV1 takes 0.4-0.9 % of T1 (`nc-av1/src/mvcoding.rs:86-93`,
      `MvCdfs` bit tables rebuilt each time the cell is recreated).
    - `FlattenCompat` iterator bodies take 0.4-0.9 %.
    - In HEVC, an out-of-line `Range<usize>` iterator `next` takes 0.4-1.3 % of T0 and T1: an
      iterator that should have been inlined.
    - glibc `_int_free` in VVC faster takes 0.5 % of T1.

**Not found:** `ParamOverrides::value`, `from_overrides`, `malloc` and hashing are each
under 0.3 % in every run. Allocation in total is under 1 % except VVC faster T1 (1.4 %).
`Measurer::with_setup::<HevcBackend>` in H.264 profiles is the linker folding identical
code: the H.264 instance shares that symbol.

## Ranked defects (to assign)

| rank | defect | share | where |
|--:|---|---|---|
| 1 | ME + mode decision on static or skip MBs: no early exit | 39-54 % of T1 at every fastest rung; 2,600-5,900 Ir/MB on static content against about 50 | nc-analysis motion search, `nc_encoder::decision` (flag 5) |
| 2 | Entropy and RD pricing per bit (corrected, flag 2): VVC pricing and VVC and AV2 final writes at 3-5x H.264's Ir/bit; HEVC and VP9 not outliers | VVC faster 23.9 %, AV2 faster 21.6 % of T0 | VVC `walk_sized::<BitCost>` (`coeff.rs:917-960`, `contexts.rs:109-112`), AV2 `entropy.rs:262-272`, `coeff/models.rs:230`, `Writer::bits_since` (flag 2) |
| 3 | VVC medium ALF statistics gather in scalar code | 28.6 % of T0 (loop-filter stage); `samples` alone 8.4 % | `nc-dsp/src/vvc_alf/mod.rs:713-718` (flag 1) |
| 4 | VP9 medium trellis | 9.6-19.1 % of T0 (+ about 10 % `coeff.rs`) | `nc-vp9/src/coeff_trellis.rs:138-145,293-321` (flag 3) |
| 5 | VP9 loop-filter mask build in scalar code | 21 % of T0 and T1 at veryfast; 13.7 % of T1 at medium | `nc-vp9/src/loopfilter.rs:86-120,216-236` (flag 4) |
| 6 | Copies and memset | 6.6-11 % of T1 at the fastest rungs; libc calls 3-9 % | callers unresolved; `plane.rs:325`, `copy_skip_run` (flag 6) |
| 7 | H.264 per-MB driver overhead | 10.7-12.7 % against 3.7-4.7 % in HEVC | `nc-h264/src/backend.rs:1227-1245` (flag 7) |
| 8 | VVC faster key frame, 7x HEVC faster | 198,000-281,000 Ir/MB | needs a second-key run (flag 9) |
| 9 | H.264 chroma (assigned) | 4.6-7.3 % | (flag 8) |
| 10 | HEVC loop filters (deblock edge scan, SAO) on mostly static T1 | 12.2 % of HEVC faster T1 (loop-filter stage) | `nc-hevc/src/deblock.rs:174-209` |
| 11 | Small items: selection medians, AV1 `OnceCell`, HEVC out-of-line `Range::next`, `FlattenCompat` | 0.4-1.7 % each | flag 12 |
