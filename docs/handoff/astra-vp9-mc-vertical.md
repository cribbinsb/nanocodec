# VP9 vertical NEON trial: rejected (2026-11-13)

**Do not adopt `98b841b0`.** It is exact but slower on the Jetson Cortex-A78AE than the existing vertical kernel. Keep the trial on `feature/astra-vp9-mc-vertical-final`; no runtime code from it landed. No further variant or whole-decoder build was justified.

## Change and reference

The trial follows libvpx v1.16.0 `convolve_8tap_vert_neon_dotprod` and `transpose_concat_s8_8x4` (BSD-3-Clause). Four transposed sliding windows retain seven input rows, loading four new rows per step. Four-wide blocks read exactly four bytes. Signed dot products restore unsigned bias, preserve seven-bit rounding and byte clipping, then average if requested. Existing NEON handles tails, bilinear and CPUs without dot-product support. Public signatures stay unchanged.

A whole-block hook takes raw taps and prepares magnitude vectors only for fallback or trailing rows, after the outlined dot-product call. Other ISAs retain their existing column graph. Other codecs have different interpolation/rounding graphs, so this schedule was not ported without separate evidence.

## Exactness and generated code

Native and ARM strict `nc-dsp`/`nc-checkasm` clippy passed, as did the native arithmetic/layout tests and ARM plain-NEON fallback test. AVX2, NEON and ordinary WASM each passed **1,338,134** checkasm cases; relaxed WASM passed **1,600,278**, including its extra relaxed-dot tests. Coverage includes all phases and filters, adversarial samples, exact input windows, strided/averaged destinations and four-row groups followed by every tail length. Final native-equivalent checks used `b2631c5f`; its only difference from final source is the ARM horizontal width-four guard. ARM and WASM checked final `98b841b0` directly.

All four vertical specializations have inline dot products and no calls or stack accesses in the four-row loop. Avoiding spills did not produce a cycle gain.

## Matched Jetson measurements

Baseline **`82e2a6ae`** contains the separately measured narrow horizontal change. Candidate **`98b841b0`** adds vertical filtering and defers its fallback coefficient preparation. Both probe commit stamps and hashes were recorded. Official libvpx dot-product dispatch was checked. All 160 probe checksums matched; scalar agreement is covered separately by checkasm.

Measurements used the exclusive Jetson timing lock, core 3, three rounds with reversed variant order on alternate rounds, and two call counts. Slopes use the difference of minimum instruction/cycle counts at C and 2C. Calls at C were 400,000 / 200,000 / 80,000 / 20,000 / 8,000 for sides 4 / 8 / 16 / 32 / 64. These are square, non-averaged public-call probes: vertical phase 7, and 2-D phases 7/9. They are not whole-decoder measurements.

Across regular, smooth and sharp filters:

| Side | Vertical-only cycle change | 2-D cycle change |
| --- | ---: | ---: |
| 4 | -1.31% to +0.34% | +4.83% to +5.26% |
| 8 | +4.69% to +8.43% | +4.12% to +5.20% |
| 16 | +5.65% to +7.05% | +1.87% to +6.66% |
| 32 | +3.47% to +3.65% | +1.54% to +2.05% |
| 64 | +1.23% to +1.59% | +0.74% to +1.04% |

Regular-filter cycles per call, showing the reference scale:

| Side | Vertical baseline | Vertical trial | Vertical libvpx | 2-D baseline | 2-D trial | 2-D libvpx |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 4 | 59.92 | 60.12 | 42.44 | 122.92 | 129.26 | 106.76 |
| 8 | 90.79 | 97.68 | 100.70 | 215.88 | 227.10 | 228.26 |
| 16 | 282.25 | 302.14 | 354.66 | 665.34 | 677.80 | 738.79 |
| 32 | 1052.75 | 1091.16 | 1342.93 | 2329.11 | 2369.00 | 2640.59 |
| 64 | 4150.11 | 4201.20 | 5255.80 | 8714.19 | 8778.86 | 9980.19 |

At 64-wide, vertical instructions fell about 32% and 2-D instructions about 17%, yet cycles increased. The existing wide kernel already beats the measured libvpx vertical reference. This rejects the trial on the requested hardware despite attractive instruction counts. Whole-decoder timing was deliberately not run for this losing candidate.

Artifacts: `~/nanocodec-data/work/astra-vp9-mc-vertical/` contains `counts.json`, `summary.json`, `summary.txt`, `REPORT.md`, build/check logs and generated assembly. Final probe SHA-256: `90ecb6086e53c10b984575ba02d8acff5e2c26a186a0d7c770f9cc623a0aa1cd`.
