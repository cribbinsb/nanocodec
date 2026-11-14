# HEVC WASM contiguous intra preparation: shelved

Candidate `f763aeba8945eb3cdd9007d3186748a93a7b8e6b` remains unlanded. The single whole-decoder trial missed the required 1% minimum-time improvement on both external camera clips. No runtime change is adopted and no further variant or retiming is proposed.

## Scope and correctness

Baseline `0690bd836382a27c09f104e1ffc7942c3c763dca`; candidate changes only HEVC intra reference preparation in `crates/nc-hevc/src/predict.rs` plus a test-only independent copy of the old elementwise implementation in `predict_reference.rs`. It borrows contiguous planar top samples, sums contiguous DC edges, and chooses/copies the angular main edge once. Filtering, negative-angle extension arithmetic, prediction kernels, horizontal output transpose, MC and DSP dispatch remain unchanged.

Seven focused native tests and strict crate clippy passed. The retained scalar preparation oracle covers 4,480 comparisons: all 35 modes, sizes 4/8/16/32, eight reference patterns, luma/chroma, both strong-smoothing settings, and guarded strided output. This is preparation reuse, with no new SIMD kernel. The plain SIMD128 release WASM build passed. All 28 whole-decoder invocations matched every supplied per-picture SHA256: 901 frames at 1280×720 and 754 at 1920×1080.

## Whole-decoder evidence

Node v22.21.1, plain `+simd128` release, 8 MiB WASM stack; `host-timed.sh`, CPU 14, exclusive timing lock, 8 GiB/no-swap scope. Seven pairs per clip alternate baseline/candidate order. Each invocation verifies all hashes, warms up three complete passes, then times one complete decode-only pass. Values below are milliseconds/frame; positive time change is slower. These are host wall times, not retired-cycle measurements or confidence bounds.

| Clip | Baseline minimum | Candidate minimum | Minimum time change | Median paired time change | Pre-run load1 range |
|---|---:|---:|---:|---:|---:|
| axis-m5074-720p | 1.540856 | 1.577085 | +2.351% | +1.041% | 20.31–23.93 |
| axis-p1375e-1080p | 3.660805 | 3.769070 | +2.957% | -0.073% | 5.95–28.17 |

The 1080p timings varied substantially with host load. Mixed paired results do not establish a speedup, and neither minimum meets the adoption gate. The profile ranked `oriented` at 3.20%/2.26% self, but did not isolate preparation cost; that ranking alone did not predict a whole-decoder gain.

### All seven pairs

| Clip | Pair | Baseline ms/frame | Candidate ms/frame | Change |
|---|---:|---:|---:|---:|
| axis-m5074-720p | 1 | 1.540856 | 1.577085 | +2.351% |
| axis-m5074-720p | 2 | 1.624376 | 1.613791 | -0.652% |
| axis-m5074-720p | 3 | 1.600691 | 1.617346 | +1.041% |
| axis-m5074-720p | 4 | 1.586490 | 1.596851 | +0.653% |
| axis-m5074-720p | 5 | 1.598243 | 1.684332 | +5.386% |
| axis-m5074-720p | 6 | 1.587309 | 1.605217 | +1.128% |
| axis-m5074-720p | 7 | 1.605175 | 1.596077 | -0.567% |
| axis-p1375e-1080p | 1 | 4.354134 | 5.186046 | +19.106% |
| axis-p1375e-1080p | 2 | 5.121521 | 4.864429 | -5.020% |
| axis-p1375e-1080p | 3 | 4.363657 | 4.427249 | +1.457% |
| axis-p1375e-1080p | 4 | 3.921649 | 3.859633 | -1.581% |
| axis-p1375e-1080p | 5 | 3.660805 | 3.836782 | +4.807% |
| axis-p1375e-1080p | 6 | 3.771810 | 3.769070 | -0.073% |
| axis-p1375e-1080p | 7 | 3.818191 | 3.782182 | -0.943% |

## Provenance and artifacts

Baseline WASM SHA256 `0158bc59e74e4619541424c9e48f782203ec59b7a0f1b947dc36e84bd7def35b`; candidate `091d3de5755569d684337741c499ef5ba01e6a6c639d81cb6d0cc0b4d0044a35`. Candidate source and module hashes are recorded in `work/astra-wasm-hevc-real/intra-prep-source.json`.

Under `/home/mark/nanocodec-data/work/astra-wasm-hevc-real/`:

- `build-intra-prep.sh`, `build-intra-prep.log`, `intra-prep-recheck.log`: exact build recipe, build and native validation.
- `gate.py intra-prep`, `decode.mjs`, `intra-prep-gate.json`, `intra-prep-gate.log`, `intra-prep-summary.json`: timing procedure and all raw results/load values. The gate exited 0; timing lock held 396 seconds.
- `streams.json`, `prepare.py`, `check-output-order.py`: stream-copy AU packetization and source/hash provenance. Original MP4/hash files remained read-only; no decoded YUV files were written. Both clips have proven packet/output PTS agreement; 1080p declares reorder depth 3 but has no observed reordered output.
- `intra-oriented-baseline.asm`, `intra-prep-oriented.asm`: static disassembly only. A smaller emitted function and fewer static byte-load sites were not a speed guarantee.

The rejected candidate is preserved on `feature/astra-wasm-hevc-intra`. This report is documentation only.
