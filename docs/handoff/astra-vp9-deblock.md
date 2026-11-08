//! B-1 VP9 deblocking SIMD status, external comparison and validation evidence.

# VP9 edge filtering

Worktree/branch `astra-vp9-deblock`, based on `8e06a04`. NEON and SIMD128 are the measured landing candidates; AVX2 remains deferred.

New public dispatch method: `Dsp::vp9_filter_edge`, with the same arguments as
`nc_dsp::vp9_filter_edge`. The free function remains the scalar oracle and the
VP9 caller is unchanged; its owner will adopt the dispatched method separately.
The method checks the complete selected footprint up front. Missing outer
taps fall back to the oracle, preserving its lazy access on rejected lines.
Zero lines do nothing. Overlapping or
unusual layouts, partial groups, and thresholds beyond the byte-mask envelope
retain scalar ordering and arithmetic.

The scalar file changes only three field visibilities to `pub(crate)` so that
SIMD kernels can read the exact same limits. No scalar equations, constants,
expected test values or tolerances change. The coordinator approved this
visibility-only support change.

## Implementation comparison

Reviewed pinned libvpx v1.16.0 (`1024874c5919305883187e2953de8fcb4c3d7fa6`):
`vpx_dsp/x86/loopfilter_sse2.c` and `vpx_dsp/arm/loopfilter_neon.c`.
The task's VP9 calls filter eight independent lines. The archived AVX2 draft uses VEX-encoded 128-bit operations, matching the
libvpx single-edge SSE2 shape. It remains outside the landed source until quiet
host timing is available. NEON uses eight-byte vectors and SIMD128
uses the low eight bytes. Longer edges iterate eight-line groups.

Masks and narrow filtering stay in packed bytes. Saturating byte boundary sums
are exact while the threshold is below 255; unusual constructor inputs beyond
that envelope use the oracle. The signed narrow filter starts with the clamped
outer difference and adds the same-sign centre difference three times with
saturation, preserving the reference's final signed clamp. Vertical layouts
transpose eight-by-eight byte tiles in registers; no scalar lane gather is used.
An all-rejected group returns before writes. Wide filtering is skipped unless
some lane is flat; only those positive smoothing sums widen to i16. A rolling
window replaces recomputing all 7/15 taps for each output. Their sums, including
rounding, are at most 4088. Unneeded horizontal rows are not stored.

`crates/nc-checkasm/reference/vp9_filter.c` compares libvpx on identical
32×32 inputs, eight-line calls, level 32, mutable-buffer reset, and rejected,
narrow, flat and mixed-lane cases in both orientations. The benchmark calibrates
to 20 ms and reports the best of five. Nanocodec includes safe `Dsp` validation;
the external kernel call does not. Preserve that API-cost distinction.

## Validation and evidence

Evidence directory: `~/nanocodec-data/work/astra-vp9-deblock` on host and Jetson.
Final AVX2-draft, NEON and Node SIMD128 checks pass 294611 cases. Added cases
cover all filter widths, both normal orientations, overlapping/irregular layouts,
0/1/4/7/8/9/16/24 lines, level boundaries through 255, full-range random data,
constant endpoints, checkerboards, mixed masks, flat8/non-flat16, near-endpoint
patterns, exact buffer footprints and lazy outer taps. Entire buffers, including
guards, are compared. Host dispatch remains scalar for this kernel.

Quiet Jetson core 3 measurements (`split-native-bench.log`,
`split-wasm-bench.log`), ns per call including buffer reset:

| Case | Native scalar | NEON | WASM scalar | SIMD128 |
|---|---:|---:|---:|---:|
| 4 horizontal narrow | 204.26 | 68.99 | 339.06 | 102.27 |
| 16 horizontal flat | 1704.34 | 156.74 | 3153.88 | 306.70 |

All 24 cases beat their scalar baseline on each ISA. Specializing the width
reduced the short path from 76.42 to 68.99 ns (NEON), and from 113.94 to
102.27 ns (SIMD128), by keeping wide-filter state out of that stack frame.

The standalone libvpx NEON comparator (`split-libvpx-bench.log`) measures
55.34 ns for 4 horizontal narrow and 144.36 ns for 16 horizontal flat.
Our remaining roughly 13/12 ns differences include safe footprint validation,
variable geometry and fallback handling absent from libvpx's unchecked
fixed-eight-line entry. This comparison does not isolate those costs and does
not establish that they explain the entire gap. Some rejected/mixed cases beat
libvpx; there is no universal superiority claim.

The AVX2 draft is saved outside the repository in
`~/nanocodec-data/work/astra-vp9-deblock/avx2-draft`, with restoration notes.
It passed correctness but lacks accepted quiet host timing and is not registered.

Host/aarch64/WASM clippy and final relocated-module checks are recorded in
`final-frozen.log`; native final checks in `relocated-arm.log`. Encoder identity
uses the streamed shared point engine, two 360p clips and two QPs for each of
H.264/HEVC/AV1, with own decoder and standard-decoder gates. Before/after records
are in `identity-before/identity.json` and `identity-after/identity.json`.

All 12 before/after stream and reconstruction hashes are identical; all own and
standard decoder gates passed. The final host and Node checks each pass 294611
cases, with the x86 VP9 edge dispatch deliberately left scalar.
