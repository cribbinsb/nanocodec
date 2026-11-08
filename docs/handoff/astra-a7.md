//! A7 packed-byte CDEF implementation and verification.

# A7: SIMD128 interior CDEF

The 8×8 and 4×4 SIMD128 interior kernels read u8 directly. Edge handling remains
in the existing i16 path. Sixteen pixels are packed as two luma rows or four
chroma rows. Constraints and range clamps use bytes; opposite primary taps and
four secondary taps are combined before widening to i16 accumulation. Maximum
weighted magnitude is 228, so accumulating the entire filter in signed bytes
would be incorrect. Primary pairs are bounded by 30 and secondary groups by 16.
WASM byte-shift masking handles shift counts of eight correctly.

## External comparison

Reviewed dav1d's `src/x86/cdef_avx2.asm` (`ACCUMULATE_TAP_BYTE`) and SVT-AV1
commit `e3d63405f9ba8219913a7276c2c47d10e5d022fe`, both AVX2 and NEON CDEF.
The signed constraint uses SVT's two saturating unsigned differences followed
by subtracting their separately constrained magnitudes. This avoids the
compare/negate/select sequence seen in the first WASM lowering. No external
source is the numerical oracle. SIMD128 lacks AVX2's paired multiply-add, so
it combines bounded byte constraints before widening and multiplying.

An AVX2 draft uses paired `maddubs`, following the dav1d/SVT strategy. Its
Callgrind kernel instructions/call versus upstream SVT on identical pixels are:

| Block / strengths | Draft | SVT |
|---|---:|---:|
| 4×4 both | 391 | 465 |
| 4×4 primary | 201 | 301 |
| 4×4 secondary | 283 | 351 |
| 8×8 both | 737 | 752 |
| 8×8 primary | 359 | 424 |
| 8×8 secondary | 488 | 593 |

These are instruction counts, not timing evidence. Public DSP validation is
outside the measured kernel; internal source-window checks remain included.
SVT uses a fixed stride, our interface a runtime stride. The AVX2 draft remains
unlanded because quiet x86 wall-clock measurements were unavailable. Sources,
frozen binaries, assembly and comparison logs are archived under
`~/nanocodec-data/work/astra-a7`; `reference/cdef_svt.c` reproduces the native
byte external comparison without converting pixels to i16 first.

## Correctness

The added checkasm matrix covers 49,152 cases per ISA: both block sizes, all
primary and secondary strengths and directions, damping 0/2/4/8, six pixel
patterns including full-range random, constant extremes, alternating extremes
and constraint-active noise. Odd/tight strides, unaligned starts, exact final
row length and guarded destinations exercise access bounds. The original u8
scalar was checked against the old i16 reference before codec switch-over;
subsequent tests use the unchanged u8 scalar oracle.

Final SIMD128 checkasm passes 332,172 total cases. Twelve streamed WASI encodes
on the new u8 codec switch-over base compare byte-identically before/after:
H.264 QP42/47, HEVC QP42/47, AV1 QP220/245, each on crowd_mot17_09_360p and
bodycam_airport_360p, 30 frames. Reconstruction hashes also match and both
standard decoder gates pass. The external WASI wrapper forwards named FIFOs
into the shared point engine; no YUV output files are written.

Benchmark baseline is the new u8-to-i16-window SIMD fallback, not the earlier
scalar table entry. Timings and final landing results follow below.

## Quiet SIMD128 timings

Jetson, Node v20, core 3, `nc-checkasm --bench`; paired frozen before/after
binaries, no other heavy jobs. Nanoseconds include the public DSP call.

| Block / strengths | Before | After | Speedup |
|---|---:|---:|---:|
| 4×4 both | 367.10 | 134.01 | 2.74× |
| 4×4 primary | 124.30 | 79.92 | 1.56× |
| 4×4 secondary | 154.22 | 98.04 | 1.57× |
| 8×8 both | 606.58 | 354.45 | 1.71× |
| 8×8 primary | 295.06 | 169.27 | 1.74× |
| 8×8 secondary | 398.31 | 235.22 | 1.69× |

Logs: `~/nanocodec-data/work/astra-a7/final-{before,after}.log`.
The initial AVX2/SIMD128 scalar baseline was deliberately discarded when the
integration branch replaced it with the faster i16 SIMD fallback.

Final native AVX2, native NEON and Node SIMD128 checkasm each pass 332,172
cases; full all-target clippy passes on x86_64, aarch64 and wasm32-wasip1.
