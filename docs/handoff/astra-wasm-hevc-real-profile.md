# Real-camera HEVC WASM kernel profiles

Baseline `0690bd836382a27c09f104e1ffc7942c3c763dca` includes prior WASM landings. Release plain SIMD128, fat LTO, production web build recipe through cargo-capped -j4; module SHA256 `0158bc59e74e4619541424c9e48f782203ec59b7a0f1b947dc36e84bd7def35b`. Node v22.21.1, reserved CPU14, exclusive timing lock, 8 GiB/no swap. Original inputs were untrusted read-only data; demux outputs and all artifacts remain outside the repo.

All **901 / 754** pictures match supplied individual framehash entries over visible I420 rows. Complete access units use first-slice/prefix boundaries; actual streams have one slice per picture. Packet PTS and output PTS orders agree. Declared reorder depth3 on1080p does not mean actual output reorder. No raw decoded files.

V8 Inspector CPU profiler (same engine as node --cpu-prof),100us requested samples, five complete decode passes after separate hash pass and three warmups. No compilation/hash/display in profile window; decoder constructor/free between passes are included. Self samples weighted by timeDelta / whole window; inlined work belongs to enclosing symbols. Profile-on minima below are NOT adoption timings. Seven interleaved unprofiled complete-stream rounds will decide each candidate.

| Clip | Frames | Profile-on min ms/frame | 1-minute load before → after |
|---|---:|---:|---:|
| axis-m5074-720p | 901 | 1.826276 | 21.64 → 20.83 |
| axis-p1375e-1080p | 754 | 4.662923 | 20.83 → 18.13 |

## Kernel and dispatch ranking

| Symbol / path | 720p self % | 1080p self % |
|---|---:|---:|
| `nc_dsp::mc::separable_simd128::put::<nc_dsp::mc::HevcLumaTaps, 8usize, 4usize, 32usize, 8usize>` | 2.623 | 5.090 |
| `<nc_dsp::dispatch::Dsp>::predict` | 3.198 | 3.507 |
| `nc_hevc::predict::oriented` | 3.203 | 2.263 |
| `nc_dsp::mc::separable_simd128::put::<nc_dsp::mc::HevcChromaTaps, 4usize, 2usize, 16usize, 8usize>` | 1.569 | 2.961 |
| `nc_dsp::deblock::simd128::hevc_luma` | 1.412 | 1.189 |
| `nc_dsp::mc::separable_simd128::put::<nc_dsp::mc::HevcLumaTaps, 8usize, 4usize, 8usize, 8usize>` | 0.787 | 1.318 |
| `nc_dsp::codec_txfm::simd128_inverse::hevc_add8` | 1.218 | 1.188 |
| `nc_dsp::hevc_intra::simd128::angular` | 1.119 | 0.702 |
| `nc_dsp::codec_txfm::simd128::wide::hevc_add_dst4` | 1.014 | 0.824 |
| `nc_dsp::mc::separable_simd128::put::<nc_dsp::mc::HevcChromaTaps, 4usize, 2usize, 4usize, 4usize>` | 0.523 | 0.997 |
| `nc_dsp::codec_txfm::simd128_inverse::hevc_add16` | 0.956 | 0.794 |
| `nc_dsp::codec_txfm::simd128_inverse::hevc_add32` | 0.393 | 0.899 |
| `nc_dsp::mc::separable_simd128::put::<nc_dsp::mc::HevcLumaTaps, 8usize, 4usize, 16usize, 8usize>` | 0.625 | 0.382 |
| `nc_dsp::hevc_intra::simd128::planar` | 0.432 | 0.264 |
| `<nc_dsp::dispatch::Dsp>::hevc_intra_angular` | 0.425 | 0.339 |
| `nc_dsp::mc::separable_simd128::put::<nc_dsp::mc::HevcChromaTaps, 4usize, 2usize, 8usize, 8usize>` | 0.412 | 0.241 |
| `nc_dsp::deblock::simd128::hevc_chroma` | 0.371 | 0.309 |
| `<nc_dsp::dispatch::Dsp>::hevc_inverse_add` | 0.359 | 0.258 |
| `<nc_dsp::dispatch::Dsp>::hevc_deblock_luma_edge` | 0.194 | 0.352 |
| `<nc_dsp::dispatch::Dsp>::hevc_deblock_chroma_edge` | 0.100 | 0.285 |

## Decisions

- Main kernel target: separable SIMD128 MC luma32 (2.62/5.09%) and chroma16 (1.57/2.96%). Inspect pair-window stack storage/rotation; tap arithmetic already unrolled. Avoid prior rejected relaxed horizontal RowTaps trial.
- Dsp::predict dispatch3.20/3.51% and inter::predict_view2.68/4.27%: test existing checked sample-buffer interface, without changing interpolation or removing safety.
- Scalar intra oriented preparation3.20/2.26%; angular arithmetic already SIMD at1.12/0.70%. Inspect contiguous reference setup first.
- SAO, weighted prediction and bi-prediction absent; AMP,tiles,WPP disabled. Inverse32 below1%; individual inverse/deblock/intra arithmetic entries below2%. Do not port unused paths.
- Largest parent/control symbols: block25.36/23.61%,quadtree10.05/9.05%,loop-filter advance9.91/9.09%,prediction_unit9.55/10.52%. They are not claimed as SIMD costs; inlining limits finer attribution.

Adopt only exact scalar/checkasm candidates at1% whole decode, min7interleaved, each stream separately with load. No other decoder was measured and no comparison claim is made. Artifacts/runners: `/home/mark/nanocodec-data/work/astra-wasm-hevc-real/`, including rankings.json,profiles,stream manifest,decode.mjs,profile.py,gate.py.

## Stream tool inventory

Full-stream `nanocodec stat --codec hevc` at clean **0690bd836382a27c09f104e1ffc7942c3c763dca**, built with `--profile gate --features analysis -j4` through cargo-capped (8 GiB/no swap). Binary SHA256 `c1574041216524ee5a63f713fcf3c4072dd12ccaaef806b0c46b0d8dd3ab8375`. Complete FFmpeg 8.0.1 `trace_headers` supplements header fields omitted by the analysis schema. This is a tool inventory, not a performance measurement.

The download directory remained untrusted read-only data: no file there was executed or written. Stream-copy demux/provenance reused from `work/astra-wasm-hevc-real/streams.json`. All analysis artifacts are in `work/astra-hevc-real-tools/`; no runtime changes or raw YUV files.

| Tool / distinction | Axis M5074 720p | Axis P1375-E 1080p |
|---|---:|---:|
| Pictures / visible size | 901 / 1280×720 | 754 / 1920×1080 |
| Actual I / P / B slices | 29 / 872 / 0 | 24 / 730 / 0 |
| Reorder allowance / actual reorder | 0 / none | 3 / none |
| CTB size signalled | 32×32 | 32×32 |
| CU sizes permitted / used | 8–32 / 8,16,32 | 8–32 / 8,16,32 |
| TU sizes permitted / hierarchy depths intra,inter | 4–32 / 1,1 | 4–32 / 1,1 |
| Actual TU sizes intra / inter | 4,8,16,32 / 8,16,32 | 4,8,16,32 / 8,16,32 |
| SAO SPS / slice luma,chroma / actual | disabled / 0,0 throughout / none | disabled / 0,0 throughout / none |
| AMP enable / actual asymmetric partitions | disabled / zero | disabled / zero |
| Non-skip inter CU whole / horizontal-half / vertical-half | 62,950 / 264 / 291 | 146,018 / 548 / 730 |
| Weighted P / weighted B enabled | no / no | no / no |
| Actual weighted prediction | none: disabled in every PPS | none: disabled in every PPS |
| Actual inter PB uni / bi counts | 1,709,339 / 0 | 3,597,317 / 0 |
| Tiles / WPP | disabled / disabled | disabled / disabled |
| Actual intra CUs, all pictures | 300,787 | 490,144 |
| Intra CUs in P pictures | 8,209 | 35,206 |
| Intra share of P-picture recorded CU area | 0.078969% | 0.161819% |
| Actual luma intra modes | all 0–34 | all 0–34 |
| Intra PB planar / DC / angular counts | 119,202 / 61,646 / 490,469 | 137,752 / 89,407 / 865,847 |
| Scaling lists enabled / custom matrices transmitted | yes / no: default matrices | yes / no: default matrices |
| Transform skip enable / actual | no / none | no / none |
| Sign-data hiding | disabled | disabled |
| Temporal MVP / strong intra smoothing enables | yes / yes | yes / yes |

Temporal MVP and strong intra smoothing are **enable facts only**, not counted actual uses. CTB geometry comes from SPS; actual CU/TU/prediction choices come from block records. SAO records are absent because SAO is disabled. Weighted flags, tiles and WPP are zero in all 30/25 PPS trace occurrences (including repeated extradata); these are not picture counts. Reorder allowance 3 does not imply B pictures: the independent stream manifest confirms packet/frame PTS order agrees.

Area shares use recorded coding-block areas, not visible cropping. P1375-E bottom blocks extend to 1088: P-picture recorded area is 1,524,940,800, intra area 2,467,648. M5074 P-picture area is 803,635,200, intra area 634,624. Transform counts are parsed leaves, not only nonzero blocks; skip CUs do not imply parsed transform leaves. Inter shape counts exclude skips; bi counts include all inter prediction blocks. NxN intra CUs have four PBs.

| Parsed transform leaves | 4×4 | 8×8 | 16×16 | 32×32 |
|---|---:|---:|---:|---:|
| M5074 intra | 494,040 | 146,342 | 28,108 | 2,827 |
| M5074 inter | 0 | 18,080 | 4,449 | 550 |
| P1375-E intra | 803,816 | 234,123 | 41,186 | 13,881 |
| P1375-E inter | 0 | 65,480 | 10,110 | 1,229 |

## Evidence

`build.sh`, `build.log`, `analyse.py`, `analyse.log` and `manifest.json` record build and argv provenance. Each stream has `*-stats.json` (every picture), `*-summary.json` (aggregate counts and full header-field distributions), `*-headers.log` (complete FFmpeg trace) and `*-stat.log`. Both complete analyses succeeded under a 600-second per-stream timeout, yielding 901/754 pictures.

Interpretation sources: `nc-hevc/src/dec/stats.rs`, `dec/ctu/analysis.rs`, and `nc-common/src/stream_stats.rs`. Shape values 4–7 are AMP and never occur; size code is width×1000+height; `bi_pred=1` never occurs. Both header traces show scaling lists enabled but SPS/PPS custom-list data absent. Inputs were passed as argv and only trusted installed FFmpeg and the clean analysis binary were executed.

