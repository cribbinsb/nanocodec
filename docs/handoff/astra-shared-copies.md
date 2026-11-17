# Shared prediction and reconstruction copies — 2026-11-17

Selected runtime: `22f9a3b44bada0849f0ffe497fa9a04c36281406`, on
`feature/astra-shared-copies-20261117`. This receipt supersedes the intermediate
`ba64e5596` measurements. Artifacts are in
`~/nanocodec-data/work/astra-shared-copies-20261117/`; intermediate results
are retained there. Compiler artifacts are under its
`remote-out/astra-shared-copies-20261117/`; native run data is at its root.
The kernel is landed and fully verified; receipts follow below.

## Implementation and callers

One per-instance `BlockCopy` family provides plain copies, rounded byte
averages and byte-to-i16 prep, `(sample << shift) - bias`. The common row
driver specializes codec widths and exact unpadded tails. Prediction reuses
its existing width class to enter the same loop directly. Arbitrary rectangles
use the width dispatcher. This adds no second kernel graph or CPU detection
per block. Width-specific entries keep generic-width register frames out of
tiny blocks. AArch64 uses four-row groups; x86/WASM use a smaller row schedule
that avoids excessive register saves/locals. All tiers keep the same row
operations and narrow byte/word arithmetic.

| Tier | Plain-copy span | Prep input span |
|---|---:|---:|
|Scalar reference|16 bytes|8 bytes|
|AVX2|32 bytes|16 bytes|
|Ice Lake AVX-512|64 bytes|32 bytes|
|NEON|16 bytes|16 bytes|
|SIMD128|16 bytes|16 bytes|

AV1 public prediction and compound APIs bypass filtering for whole-pel inputs.
HEVC/VVC whole-pel predictions use the family with centered prep precision.
Private AV1 NEON/AVX2/SIMD128 and VP9 row copies are removed. AV2's general
8-bit decoder owns its table in `InterScratch`; generic high-depth AV2 keeps
its sample type and shares the typed scalar reference. VP9 compound buffers
are bytes and use the rounded average, rather than AV1's i16 representation.

Encoder callers include AV1 cached prediction and AV1/HEVC zero-vector reuse,
VP9 trial prediction save/restore, and AV2 residual-free reconstruction and
trial snapshots. AV2 subset decoder reconstruction snapshots use the same
table. Static `copy_square` callers share the portable row driver without
per-call CPU detection. Contiguous coefficient/metadata buffers retain slice
copies. See [the family](../../crates/nc-dsp/src/block_copy.rs) and the caller
audit in the source diff.

Two existing stride checks could overflow while adding the final row width.
The complete exclusive tail is now checked before raw access. Extents use
u64 on 32-bit targets and u128 on 64-bit targets: with N-bit inputs,
`(h - 1) * stride + w <= (2^N - 1)^2`. This avoids software u128 multiplies
on WASM without introducing extra native overflow branches. Overflow unit
cases and an independent per-pixel copy/average/prep oracle cover the boundary.

## Final component measurements

Jetson Cortex-A78AE core 3, fixed 1.728 GHz, three alternating rounds; median
ns/call, with each underlying bench taking the best of five 20 ms intervals.
Both sides use the identical gate-profile public-API fixture, source stride
width+7 and packed output. Release fixed-work instruction counts and whole
encodes/decodes are separate measurements below.

| Side | Put baseline → selected ns | Prep baseline → selected ns | Reconstruction baseline → selected ns |
|---|---:|---:|---:|
|4|18.52 →16.85|21.03 →20.22|20.81 →6.96|
|8|26.10 →20.73|27.42 →22.13|34.52 →9.73|
|16|41.09 →25.50|59.26 →31.00|62.68 →16.22|
|32|77.13 →55.99|177.39 →85.23|127.43 →47.77|
|64|169.83 →164.17|722.79 →307.43|257.39 →164.38|

All raw baseline/intermediate/selected rounds are in `native-selected-final/`.
The linked NEON loops use paired Q moves and immediate `ushll #4` / `ushll2 #4`
for unbiased prep. The first candidate's generic-width frame saved ten
registers even on tiny blocks; width-specific entries removed that cost.

PC gate-profile controls, three alternating rounds on core 3, remain descriptive
rather than release whole-encode evidence. All sizes and losing cases are in
`host-components-native-extent/summary.json`.

| Tier, 32x32 | Put baseline → selected ns | Prep baseline → selected ns | Reconstruction baseline → selected ns |
|---|---:|---:|---:|
|AVX2|18.09 →17.32|22.58 →24.12|73.02 →13.25|
|SIMD128|36.94 →36.16|53.91 →57.82|173.34 →22.34|

Small AVX2 put/prep calls retain about 1 / 2–3 ns extra public-API cost. These are
recorded, alongside the reconstruction gains. The first cross-tier candidate
was held because it had larger losses. Static WASM analysis found two extra
`__multi3` calls per prediction/prep from blanket u128 extent arithmetic;
using the native double-width extent removed them and restored plain-copy
parity. A checked-usize alternative was measured and rejected for extra native
branches. These trials remain in `row-one/`, `direct-width/`, `checked-bounds/`,
`native-extent/`, and the corresponding host comparison directories.

## Correctness

Selected-source checkasm: PC AVX2, native AWS Zen 4 AVX-512, SDE Ice Lake,
SDE Sapphire Rapids and WASI SIMD128 each pass **2,782,204 cases**; native
Jetson NEON passes **2,937,199**. The copy-family oracle adds 4,032 cases with
odd widths/heights, offsets, minimal final rows, scaled words, averaging and
untouched output guards. Native x86, WASM and NEON gate outlined-intrinsic
guards report zero. Host/AArch64/SIMD128 clippy is clean. DSP unit tests:
**318 passed, 5 existing ignored**. Receipts: `final-checks/`,
`check-avx2-pc-final.log`, and `native-selected-final/`.

## Final release measurements

Baseline is `4121e2fb9` (landed CDEF, runtime identical to `0c6b1add8`).
Selected release runtime is `22f9a3b44`; binary hashes are in the artifact
metadata. Five alternating paired rounds after a discarded warmup, quiet
Jetson core 3 fixed at 1.728 GHz. Encodes use shipped Veryfast/Faster, two
chart clips (lowlight/crowd), 150 frames at 1280x720, chart QPs 165/198,
TL1, and intra period 300. Median paired ratios per clip are combined
geometrically. All 48 observations produce byte-identical streams. No raw
reconstruction files or preset/tool overrides are used.

| Preset | Whole-encode cycles | Retired instructions | Lowlight cycles | Crowd cycles |
|---|---:|---:|---:|---:|
|Veryfast|−0.6414%|−1.4659%|−0.8775%|−0.4048%|
|Faster|−0.6643%|−1.2462%|−0.8246%|−0.5038%|

The whole-encode gain is modest; it is not equated with the much larger
per-call improvements. Both final cost rows are in `eval/results/levers.jsonl`.
The earlier ba64 candidate's neutral Veryfast (+0.0802%) and Faster
−0.4521% cycle results remain in `whole-native/` and its separate ledger rows.
All final raw observations are retained in `whole-final/`.

One public 90-frame 720p AV1 stream (FourPeople, Veryfast, QP165) is decoded
in five alternating pairs. Median cycles **−2.5153%**, retired instructions
**−6.6629%**. All 90 decoded-frame hashes match. Timed decodes discard pixels;
the independent hash pass writes hashes only. Receipt: `decode-final/`.

Release Valgrind 3.24 ARM counts use identical public DSP API fixtures.
Subtracting 1000-call totals from 2000-call totals removes startup. All
reported output values match; candidate traces exercise the shared family.

| Case | Baseline → selected instructions/call | Change |
|---|---:|---:|
|8x8 put|219 →116|−47.03%|
|8x8 prep|221 →106|−52.04%|
|32x32 put|691 →228|−67.00%|
|32x32 prep|1966 →373|−81.03%|
|64x64 prep|8013 →1133|−85.86%|
|32x32 reconstruction|1181 →247|−79.09%|

Receipts: `callgrind-final/`, including complete traces, startup totals and
outputs; driver `driver/callgrind-final.py`. The release NEON outlined-intrinsic
guard reports zero (`outlined-final-neon.log`).

Final canonical preset identity passes **297/297**, all six codecs and all
shipped presets, three public CTC clips, 45 frames, two CBR rates and fixed QP.
Receipt: `identity-final.log`. Production code matches
the measured `22f9a3b44` snapshot. Full intermediate history is preserved on
`backup/astra-shared-copies-full-20261117`. Landing/conformance receipts follow below.

Pre-land all-target checks caught and fixed a missing DSP binding in the
updated still-skip unit test; production code is unchanged from the measured
runtime.


## Landing and conformance

Landed **`175e7c9c0`** on `variance-integration`. Pre-land dependency checks,
formatting, all-target clippy and all-feature checks pass; touched-crate unit
tests pass **1,018 tests**, with six existing ignored tests. Post-land
conformance passes **539/539 streams**, all required decoders bit-exact:
H.264 33, HEVC 27, VVC 21, AV1 225, VP9 215, AV2 18. Receipt: `conformance.log`
(107 seconds for conformance, 226 seconds including the landed-head build).
The repository's verified-streams head records the landed commit.

Full workspace verification passes (`workspace-verification.log`): host clippy,
workspace Rust tests with debug assertions/overflow checks, host checkasm,
layering and encode-path guards, 502 evaluation tests (one skipped), both
SIMD128/relaxed browser modules, 48 JavaScript tests and the 106-stream WASM
reference check. Chromium page tests are skipped because the page did not
change. Both repository verified-head records now include the kernel commit.

The verifier shell script initially bypassed the task's remote Cargo bridge.
The task-owned routing was corrected without changing repository scripts or
production code; heavy Cargo work then ran on AWS, serialized and memory
capped. Conformance stayed passed. The cfg(test) DSP binding repair above is
the only Rust-source difference from the measured runtime.

The copy phase is complete. CDEF and transforms remain closed; next is the
validated fractional NEON 8-tap MC gap, starting with AV1 regular H and sharp V
and sharing the corresponding 8-tap graph with HEVC/VVC where arithmetic allows.
