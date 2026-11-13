# AV2 forward32 NEON byte-plane trial: rejected

Final candidate `edd0c398` is not adopted. One bounded Jetson trial misses the agreed >=15% cycle-gain target and instead regresses 4.38–4.68%. No further variants, whole-CLI builds or broad validation runs are justified for this losing candidate. Runtime source remains on `feature/astra-av2-forward32`.

## Implementation and scope

Base `ca6ee2e5`, baseline probe-only commit `1cceef74`. The candidate keeps AV2 partial butterflies and exact final shifts (3/12), packing each level once into two signed-byte planes for columns and three for rows, then sharing SDOT packets between paired output accumulators. It changes only NEON forward32 when dotprod is available; no shared lane primitives or other ISA algorithms are changed. Plain NEON and other transform sizes retain the original kernels.

AVM v1.0.0 has no matching NEON forward32 DCT dispatch (only AVX2 specialization). Its original C implementation is the exact oracle. SVT/libaom AV1 NEON32 matrices and staged rounding are different and were not used as parity references. Current NEON is already faster than AVM C: ~8.3k versus 22.2k cycles/call.

## Paired cycles

Exclusive Jetson timing lock, core 3; three rounds with reversed variant order on alternate rounds. C/2C slopes subtract minimum process instruction/cycle counts. Stride 35, exact unaligned 32x32 residual; C=5,000 calls. Positive cycle changes are worse.

| Pattern | Baseline cycles | Trial cycles | Change |
| --- | ---: | ---: | ---: |
| zero | 8278.05 | 8642.06 | +4.40% |
| alternating ±255 | 8287.72 | 8652.63 | +4.40% |
| full-range deterministic noise | 8265.66 | 8652.64 | +4.68% |
| small deterministic noise | 8325.22 | 8690.01 | +4.38% |

Instruction slopes increase from 16,625 to 22,135 (+33.14%). Controls 16/64 are approximately flat (-0.71% to +0.35%). Despite inline SDOT and a smaller frame (~6.9 KiB vs ~9.7 KiB), added packing/address/loop work fails to produce a cycle gain.

## Exactness and limits

- Host baseline scalar/AVX2/original AVM C: all 80 full-coefficient hashes exact (five sizes, eight residual patterns, stride pads 0/3, unaligned starts).
- Jetson baseline scalar/NEON/AVM C and candidate/baseline/AVM C: all 80 full-coefficient cases exact.
- Native probe and ARM all-target nc-dsp strict clippy passed.
- Signed decomposition independently verified for all 4,177,921 bounded second-pass values, including 16,321 first-pass values. AVM 32-point maximum absolute row sum 2048 was read from original matrices; intermediate bounds 8160/65280/2088960 fit two/three planes.
- Added ARM extreme-basis and signed-plane unit tests were compiled by cross-ARM clippy but not executed: the per-call regression ended the trial before further ARM test builds. No claim of completed full checkasm or stream/whole-encoder validation for the candidate.

Frozen profiling probe SHA-256: baseline `77c85ff23f753dd57730b4a592feb1313ee77c1928aa28650064f859c590640d`; candidate `2b1c99045e8593a9e098987bbca96f00b21949627611dd024eb96a6308635e29`. Extracted AVM C probe SHA `426cbdca9bc67eae303d570a8e276ef47f82c1189cbda449238ea869f11f6f96`.

Artifacts: `baseline-counts.json`, `baseline-summary.json`, `candidate-counts.json`, `candidate-summary.json`, build/measure logs, `avm-reference.c`, `plane-proof.txt`, `trial-gate.s`. The same work directory exists on Jetson.
