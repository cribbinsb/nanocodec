//! B1 inverse-transform SIMD validation and external comparison.

# VP9 inverse transforms

Scope: 8×8 and 16×16 inverse DCT/ADST combinations and 32×32 inverse DCT.
Forward transforms remain separate work. The scalar `vp9_txfm` functions are
unchanged; the new `Dsp::vp9_inverse_transform` validates sizes/passes and
selects the ISA kernel. Codec callers are owned by the VP9 agent.

The coordinator supplied the implementation; A7's worker took over validation
and landing after completing CDEF. The DCT graph is shared with the existing
transform module, with wrapping i16 lane arithmetic. ADST keeps products wide
until each specified round/wrap. Final rounding widens before adding its bias,
so arbitrary i16 extremes do not overflow. Two separable passes process eight
transforms together with 8×8 transpose tiles.

## External review

Reviewed libvpx v1.16.0, commit
`1024874c5919305883187e2953de8fcb4c3d7fa6`:
`vp9/common/arm/neon/vp9_iht8x8_add_neon.c`,
`vp9_iht16x16_add_neon.c`, `vp9_iht_neon.h`,
`vpx_dsp/arm/idct_neon.h`, `idct32x32_add_neon.c`, and the x86 inverse files.
The implementation follows the same separable eight-lane structure and
widening multiply/round/narrow rotations. Our output is an unclipped i32
residual block; libvpx adds residuals to prediction and clips/stores u8.
This API difference matters when comparing timing and memory traffic.

`crates/nc-checkasm/reference/vp9_inverse_bench.c` supplies the exact same
SplitMix64 seed and coefficient fixture as the Rust benchmark. Its libvpx
pass order is explicitly mapped to our column/row names. Repeated calls use
unchanged coefficient values; destination clipping does not skip transforms.
External code is a performance comparison, never the numerical oracle.

## Verification

The added 21,600-case matrix covers all nine size/pass combinations, random
full i32 and i16 inputs, scaled residual-like values, signed extremes, all
ones, alternating extremes, sparse first/last coefficients and zero. Offset
input and guarded output slices exercise access bounds and unexpected writes.
The combined suite passes 430,003 cases on AVX2, NEON and Node SIMD128.

Twelve native before/after encodes (two clips, two QPs, H.264/HEVC/AV1) preserve
both bitstream and reconstruction hashes, with standard decoder gates passing.
These codecs do not call the new VP9 entry point; kernel checkasm is the direct
correctness proof until the VP9 owner wires the dispatched function.
Evidence is under `~/nanocodec-data/work/astra-vp9-txfm`.

The AVX2 draft is archived rather than dispatched without quiet x86 timing.
Restore it from `work/astra-vp9-txfm/candidate/vp9_inverse/avx2.rs`, place it in
`packed/`, and add the x86 cfg/dispatch only after measurement. Its original
parent draft and complete patch are also retained there. Scalar remains the
x86 entry for this new transform API.

Disassembly inspection found an avoidable 2048-byte temporary clear in the
16×16 path. Scratch now uses `[[i16; N]; N]`, limiting initialization to the
actual transform size. The 8×8 path already eliminates its scratch clear.
The 32×32 path still clears its correctly sized temporary; it does not use
uninitialized storage or weaken access checks to avoid that small cost.

## Quiet NEON comparison

Jetson core 3, nanoseconds from `nc-checkasm --bench`. Libvpx uses the same
input values and pass combinations on the same core immediately afterward.

| Size / column-row pass | Scalar | NEON | Libvpx NEON |
|---|---:|---:|---:|
| 8 DD | 444.91 | 96.70 | 92.02 |
| 8 DA | 459.00 | 117.31 | 118.17 |
| 8 AD | 477.58 | 118.49 | 117.48 |
| 8 AA | 492.61 | 139.27 | 142.37 |
| 16 DD | 1716.17 | 527.54 | 470.77 |
| 16 DA | 1822.39 | 637.81 | 579.08 |
| 16 AD | 1853.04 | 644.08 | 584.80 |
| 16 AA | 1956.31 | 755.83 | 693.82 |
| 32 DD | 8685.67 | 2690.40 | 2480.38 |

All nine cases improve over the existing scalar. Eight-point performance is
close to libvpx; larger transforms remain about 8–12% slower. Our i32 input
and residual output transfer more bytes than this low-bit-depth libvpx build;
the remaining gap has not been fully apportioned between that API difference,
bounds checks and register spills. The scratch correction removed an observed
avoidable cost (about 12 ns on 16×16), rather than claiming scalar speedup
alone proves parity with the external implementation.

## Quiet SIMD128 comparison

Jetson core 3, Node v20.20.2, `--no-liftoff` on both frozen baseline and final
candidate, `nc-checkasm --bench`. This measures optimized steady-state code:
the ordinary Node run tiered up midway through the first two inverse cases.
Ordinary Node correctness also passes. Native libvpx timings above are not
presented as directly comparable to a different WASM runtime.

| Size / column-row pass | Before | SIMD128 |
|---|---:|---:|
| 8 DD | 775.66 | 216.00 |
| 8 DA | 801.62 | 245.31 |
| 8 AD | 804.20 | 247.41 |
| 8 AA | 830.92 | 305.37 |
| 16 DD | 3155.21 | 1126.21 |
| 16 DA | 4594.84 | 1374.80 |
| 16 AD | 4580.12 | 1425.92 |
| 16 AA | 5848.83 | 1675.36 |
| 32 DD | 14011.50 | 5074.94 |

Final all-target clippy passes on all three architectures; final checkasm
passes 430,003 cases per ISA, and twelve final encoder identities match.
An unrelated Jetson build interrupted one timing attempt; that attempt was
discarded and the complete quiet sequence repeated before recording numbers.
