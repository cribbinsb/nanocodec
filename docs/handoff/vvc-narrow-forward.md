# VVC narrow forward transforms — 2026-11-13

Source `84d346ae`, documentation fix `674041ff`, branch
`feature/vvc-narrow-forward`. This is an **incremental** change over the
PDPC/wide-rectangle bundle `3b6e87d2`, not a comparison against its earlier
`b8f93e74` baseline. It has not been independently landed by this agent.

## Implementation and bounds

`codec_txfm/vvc_forward_narrow.rs` is safe Rust with initialized scratch for
at most 64 samples, two 32-element line buffers and no new unsafe code. The
existing AVX2/NEON/SIMD128 routers use this helper for dimensions of 1/2 only.
Wide SIMD and the independent matrix scalar reference are unchanged.

Long 8/16/32 dimensions reuse exact `HevcFdct*::apply` through `Line<i32>`.
The short dimension retains its direct basis: width 1 gain 128; width 2
`64*(a+b)` and `64*(a-b)` with row shift 0. Long row results are rounded before
any column transform. Height 1 is identity after that row rounding; height 2
uses the same 64-weight basis followed by shift 7. No pass fusion, clipping,
new coefficient table, padded SIMD or ISA-specific arithmetic was introduced.

Legal narrow shapes are 1x16,1x32,2x8,2x16,2x32 and their transposes. Their area
is 16..64. For 8-bit residuals, short-row magnitude is at most 32640; even the
conservative long-column bound 32*90*32640=94,003,200 fits i32. Partial HEVC
butterflies reduce products but retain odd-frequency dot products: this is
not an asymptotic O(N log N) transform claim. Shared HEVC arithmetic is reused;
other codec narrow transforms do not have this VVC scaling contract.

## Jetson exactness and kernel cost

Candidate 674041ff passed strict clippy, both existing rectangular DCT unit
tests and 2,266,947 NEON checkasm cases. Four additional patterns across all 26
legal rectangle shapes add 104 checks: signed unit impulses, small ternary
values and alternating rows, with exact-length unaligned inputs/output guards.
The public scalar Dsp still supplies the independent dense matrix reference.
Native AVX2 and ordinary/relaxed WASM validation remain to be completed by the
coordinator before this narrow follow-up can land.

Existing `kernel_cost vvc-rect` probe, candidate versus 3b6e87d2 with identical
probe source, 100,000 calls, 3 interleaved `jperf.py` rounds/core 3 under the
exclusive Jetson timing lock:

- All 10 narrow shapes: instructions -33.91..-67.50%, cycles -35.77..-72.04%.
- Encoder ISP 2x8: -55.55% instructions, -58.88% cycles; 8x2: -39.17% and -38.46%.
- Wide controls 4x16,16x4,8x32,32x8: identical instruction counts; cycles
  -1.46..+0.45%. All 14 paired output checksums matched.

These are whole public-kernel costs, not whole-encoder speedups.

## Incremental whole-encoder result

Separate matched release builds on the Jetson. Same inputs as the preceding
bundle: crowd_mot17_09 and bodycam_bc1, 720p, CBR 600, buffer 1000ms, key period 300,
Default/Fast. All four 30-frame cases produced identical compressed SHA256
and every reconstructed frame hash via shared `nceval.point.encode_streamed`
and `FrameHashSink`; no raw video output was written.

Whole encoding used 150 frames and 3 interleaved jperf rounds, core 3, exclusive
lock (held 112 seconds):

| Case | Baseline Ir G | Narrow Ir G | Ir delta | Cycle delta |
|---|---:|---:|---:|---:|
| Crowd Default |21.6388|21.6200|-0.09%|+0.57%|
| Bodycam Default |28.1661|28.1542|-0.04%|+0.21%|
| Crowd Fast |12.4000|12.4000|+0.00%|-0.10%|
| Bodycam Fast |16.1204|16.1204|-0.00%|+0.19%|

This shows a small incremental Default instruction reduction, unchanged Fast
instructions and **no demonstrated whole-encoder cycle win**. Do not add
percentages from separately timed runs or present isolated-kernel gains as a
codec-wide gain. ISP is key-focused in Default and disabled in Fast; these
150-frame runs contain one key picture.

## Artifacts and provenance

`~/nanocodec-data/work/vvc-narrow-forward-neon/` contains scripts, `validate.log`,
`measure.log`, `build-cli.log`, `identity-cli.log`, `identity.json` and
`measure-cli.log`, with local copies of the Jetson logs. Source snapshot and
build target are isolated; baseline release binary was reused only after its
binary/source-archive hashes matched the prior validated bundle.

- Baseline 3b6e87d2 binary SHA256:
  `a023ff0c110f59cae9c9c430e3d6eb8f3af27b90e9830735a5bc51003ee55132`.
- Baseline archive SHA256:
  `a07989c3fb6a036573de608fd52bd181963a788202137baf7bd0951c7c8c0e4b`.
- Candidate 674041ff binary SHA256:
  `157b33ebb20ce532d4c27874b1bb14fe11bcda26879af9501d6c3c22a80da090`.

Build/validation stages used cargo-capped -j4, 6GiB/no-swap, shared build lock
and 1500-second bounds. Candidate release build took 4m13s. Identity was bounded
900 seconds, each encode 180 seconds; kernel measurements900 seconds and whole
encoder measurements 1200 seconds. All completed successfully. No job remained
active after the results were collected; no landing was attempted here.
