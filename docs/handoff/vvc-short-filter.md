# VVC compact short-edge SIMD

The `[3,3]` eight-line VVC luma path keeps only p3..q3, using the existing
HEVC/VVC sample access and transpose. The two segment decisions remain the
shared scalar decision, inlined beside the sample vectors. Short and long
paths share strong/weak filter arithmetic; no public signature or codec driver
changes. Four-line and other-reach edges retain their existing path.

Source trial `c2e7b061`, based on landed `2f7d3062`. The short/long layout
follows VVenC/VVdeC `LoopFilterX86.h` (BSD-3-Clause-Clear; `THIRD_PARTY.md`).
HEVC already uses this compact sample layout; AV1/VP9 have separate byte
filter graphs, so their arithmetic is not changed by this VVC specialization.

## Correctness

AVX2, real NEON, ordinary SIMD128 and relaxed SIMD128 each pass 966,973
checkasm cases (seed 1592594996, iterations 1), including 1,500 additional
threshold, mixed-segment and rough-interior cases. Native DSP tests: 189 passed,
five ignored. Native and NEON strict all-target clippy passes for nc-dsp and
nc-checkasm. No WASM speed claim.

Eight native Default/Fast × crowd/bodycam × 1/13-frame comparisons have
identical compressed bytes and streamed SHA256 reconstruction/our-decoder
output. Profile-produced streams also match. No decoded or reconstructed
YUV files were written.

## Host instructions

Matched profiling builds, source stamps checked before running, Callgrind on
reserved core 14 under the timing lock. 1280x720 CBR 600 kbps, buffer 1000 ms,
intra period 300; crowd 30 fps, bodycam 30000/1001 fps. P cost is
(13-frame total minus 1-frame total)/12. Per-edge counts include helpers;
call counts match between both builds.

| Preset | Clip | Whole 13f Ir change | P Ir change | P luma-edge Ir/call, base → trial |
|---|---|---:|---:|---:|
| Default | crowd_mot17_09 | -0.409% | -0.719% | 843.57 → 625.73 |
| Default | bodycam_bc1 | -0.390% | -0.655% | 881.47 → 719.81 |
| Fast | crowd_mot17_09 | -0.739% | -1.130% | 849.24 → 647.00 |
| Fast | bodycam_bc1 | -0.649% | -0.928% | 885.67 → 739.67 |

The <=450 Ir/edge target is not reached for these P-edge distributions.
Crowd key edges reach 435.46 (Default)/436.18 (Fast); bodycam key edges remain
515.15/509.97. The mixed checkasm distribution improves 920.91→795.80 Ir/call
(-13.585%); that is a different workload, not the real-stream edge average.

## Jetson kernel probe

Exclusive timing lock, core 3, three alternating rounds at 100k/200k calls.
Subtracting counters removes fixed startup. A smooth 24x24-plane probe includes
768-byte reset-copy/public-dispatch/checksum overhead in both arms:

| Path | Baseline cycles/call | Trial cycles/call | Change |
|---|---:|---:|---:|
| Short horizontal | 240.86 | 194.05 | -19.43% |
| Short vertical | 252.25 | 225.91 | -10.44% |
| Long horizontal control | 306.06 | 304.32 | -0.57% |
| Long vertical control | 336.03 | 340.73 | +1.40% |

Four-line instruction controls are unchanged. This isolated smooth-input
probe is not a whole-encoder result.

## Jetson whole encoder

Matched archived sources (baseline `2f7d3062`, trial `c2e7b061`), same profiling
settings and verified CLI source stamps. Four 150-frame cases use the same
720p CBR settings as above. The exclusive Jetson timing lock covers all runs;
three alternating rounds on core 3, reporting minimum hardware counters.
All four pairs have identical compressed, reconstruction and decoded hashes.

| Preset | Clip | Whole-encoder instructions | Whole-encoder cycles |
|---|---|---:|---:|
| Default | crowd_mot17_09 | -0.360% | -1.513% |
| Default | bodycam_bc1 | -0.248% | -0.573% |
| Fast | crowd_mot17_09 | -0.592% | -0.816% |
| Fast | bodycam_bc1 | -0.369% | -0.855% |

These are bounded two-clip measurements, not a general codec speed claim.
The short-edge cycle improvement and consistent whole-encoder gains support
adopting the compact path, while the full <=450 Ir/edge target remains open.
Raw counters and SHA256 manifests:
`~/nanocodec-data/work/vvc-short-final/jetson-encoder-results.json` and
`jetson-encoder.log`. Each reconstruction and decode was hashed through a pipe.

## Evidence

Host scripts, complete hashes and raw costs:
`~/nanocodec-data/work/vvc-short-final/host/REPORT.md`, `counts.json`,
`compare.sh`, `summarize.py`, `wasm-*.log`, `native-clippy.log`.
Kernel source/codegen/checkasm evidence:
`~/nanocodec-data/work/vvc-short-prototype/REPORT.md`, `matched-counts.json`,
`jetson-counts.json`. Jetson archived sources/builds and full-encoder results:
`~/nanocodec-data/work/vvc-short-resume/` on the board.
