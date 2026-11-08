//! A7 preparation: packed-byte CDEF on AVX2 and SIMD128.

# A7 status

Prepared on integration `1572970` (2026-11-08). The u8 scalar reference and
signature have **not landed**. No kernel or dispatch code has been changed.
The task explicitly requires coordinator confirmation of that prerequisite;
implementation waits for that confirmation. Ownership is AVX2 and SIMD128 only.
The separate owner supplies the u8 reference, signature, NEON and codec switch.
Worktree/branch: `~/nanocodec-data/worktrees/astra-a7`, `astra-a7`.

## External implementation review

Reviewed the saved upstream dav1d `src/x86/cdef_avx2.asm` snapshot at
`~/nanocodec-data/work/astra-simd/dav1d-cdef-avx2.asm`, especially
`ACCUMULATE_TAP_BYTE` and its 4×4/4×8/8×8 packing paths. It computes absolute
byte differences with two unsigned saturating subtracts and OR. It interleaves
opposite taps, forms signed tap weights, and uses `pmaddubsw` for paired weighted
sums. This widens the accumulation without unpacking each pixel into words.
A word right shift plus a byte mask emulates a logical byte right shift.

Reviewed SVT-AV1 commit `e3d63405f9ba8219913a7276c2c47d10e5d022fe`,
`Source/Lib/ASM_NEON/cdef_filter_block_neon.c`, including `constrain8x16` and
the native-byte bounded filter. Its unavailable taps contribute zero to the
sum and maximum, and 255 to the minimum. It hoists column masks and distinguishes
interior taps from row-dependent boundary taps. These are useful strategies;
no external implementation is the numerical oracle for this task.

For AVX2, evaluate 32 packed pixels with two i16 accumulators and paired
`maddubs` operations. Signed constraints are bounded by primary strength 15 or
secondary strength 4. The conservative total weighted magnitude is
`12*15 + 12*4 = 228`: a signed-byte total is insufficient, whereas i16 is exact.
For SIMD128, native byte shifts are available but `pmaddubsw` is not. Evaluate
adding opposite signed-byte constraints before widening: primary pairs are
bounded by 30 and the four secondary constraints by 16, so these byte additions
are exact. Widen only these combined values for weighting and accumulation.

The final signed rounding remains `(8 + sum - (sum < 0)) >> 4`; the neighbor
range clamp applies only when both primary and secondary strengths are nonzero.
A disabled primary or secondary direction must not affect that range. All-zero
strengths must preserve the original pixels. The landed u8 oracle will define
its legal damping range and unavailable-pixel contract; do not infer these from
an unchecked cast or from behavior outside the old reference's valid range.

## Verification and measurement once ready

- Compare the new u8 scalar with the unchanged i16 scalar, and each ISA with
  the u8 scalar. Include full-range random pixels, constant 0/255, alternating
  extremes, and low-amplitude noise that activates constraints.
- Cover every direction, all primary/secondary strengths, each supported
  damping, interior/edge/corner availability, small planes, non-vector strides,
  unaligned starts, and exact final-row lengths. Check whole destination buffers
  to detect writes outside the block. Include 4×8 only if the landed API has it.
- Bench u8 and existing i16 paths separately with identical pixel values,
  strength/direction parameters, block sizes and edge cases. Include masked
  boundaries as well as interior blocks; do not hide mask construction costs.
- Compare generated AVX2 instructions to dav1d's paired accumulation. Benchmark
  SIMD128 under Node rather than assuming an intrinsic is fast after JIT lowering.
- Use an isolated target and a quiet machine. The parent currently runs four
  host fuzz workers; no host wall-clock timing claims are valid during that run.
- Run all-three-ISA checkasm/clippy and the twelve H.264/HEVC/AV1 identity encodes.
  Keep one measured kernel per commit and land only via `tools/dev/land.sh`.

The parent's archived i16-input byte-filter experiment is not this new u8 API
and is not a substitute for the prerequisite. Existing scalar references,
expected values and tolerances remain untouched.
