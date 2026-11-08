//! B0 VP9 interpolation SIMD validation and external implementation comparison.

# B0 — VP9 motion compensation

Status: NEON and SIMD128 final validation; AVX2 archived pending quiet-host
nanosecond measurements. Worktree/branch `astra-vp9-mc`, initial base `ea82533`.

The new safe `Dsp::vp9_convolve` has the same arguments as the existing free
scalar function. It validates phases, block dimensions and the entire tap
window before calling an ISA kernel. The existing scalar function remains the
reference and remains exported unchanged. Its only changes expose the tap
accessor and precision constant inside nc-dsp. The VP9 owner switches callers;
this change does not edit codec code.

The shared driver bypasses identity passes, specializes bilinear filtering,
and stores byte-clipped intermediate rows. Arbitrary non-four-multiple widths
retain the reference; all codec widths including four-wide chroma use SIMD.
The temporary buffer is uninitialized storage, but every byte read by the
vertical pass is first written by the horizontal pass. Exact source and output
footprints are checked, including four-byte loads at short row boundaries.

## External review and arithmetic proof

Reviewed libvpx v1.16.0 commit
`1024874c5919305883187e2953de8fcb4c3d7fa6`:
`vpx_dsp/x86/convolve_avx2.h`, `vpx_subpixel_8t_intrin_avx2.c`, and ARM
`vpx_convolve8_neon.{c,h}` / `vpx_convolve_neon.c`. Existing BSD attribution
is in `THIRD_PARTY.md`; implementations are idiomatic Rust, not copied C.

- AVX2 pairs unsigned pixels and signed coefficients with `pmaddubsw`. Fixed
  horizontal shuffles reuse two loads. Unlike libvpx's padded ABI, the last
  load ends exactly at the final tap. Four/eight-wide rows combine overlapping
  eight-byte loads, avoiding a one-byte overread. Vertical pairs interleave
  corresponding row bytes.
- Paired positive bounds are 32130. The balanced four-tap groups, including
  the rounding bias, stay within signed i16 (maximum 32449). The final positive
  bound is 42904, so the final add saturates before shifting and clipping.
- NEON and SIMD128 use widening unsigned byte products, avoiding separate
  input unpacking, with coefficient magnitudes and proven fixed signs. They
  accumulate the outer taps first (range -10200..3060),
  then add the positive centre products with saturation. Any saturation is
  necessarily already in the final byte-clipped region. SIMD128 adds the
  rounding bias early; NEON uses its rounded saturating narrow instruction.
- A unit test proves these intermediate bounds directly from every reference
  table phase. Identity phase zero is bypassed, so AVX2 never casts coefficient
  128 to a signed byte.
- Assembly inspection found outlined AVX2 array-construction closures in the
  first draft. Explicit const tap helpers removed them. The resulting symbol
  list contains only the entry point, and paired multiply-adds/shuffles remain.

## Checks and reproducibility

`check_vp9_mc.rs` adds 61,440 comparisons: both filter families, every phase
pair, ten sizes (including 4×4, 4×8, 8×4, odd widths and 64×64), two exact
strides, unaligned input/output, random/zero/max/alternating/step patterns,
and full destination guard comparison. Initial full checkasm results:
AVX2, NEON and Node SIMD128 each pass 341,260 cases. The arithmetic proof passes
on ARM. Final refactoring checks and full workspace clippy are recorded in the
same evidence directory.

Evidence: `~/nanocodec-data/work/astra-vp9-mc/` on host and Jetson. The benchmark
module prints copy, horizontal, vertical and 2D paths at 4/8/16/32/64 sizes for
both regular and bilinear filters. Scalar timings come from the same binary.
The fixed-call example `vp9_mc_probe` is for callgrind; its usage is
`ISA SIDE KIND AXIS CALLS`, where kind 0 is regular and axes 0..3 are
copy/horizontal/vertical/2D. No timings under instrumentation are adoption data.

`reference/vp9_mc_bench.c` calls libvpx's selected kernels with matching values,
phases and sizes. Compile against the installed libvpx build and source headers
and static library. The standalone ARM build uses the original NEON convolution
sources, original filter tables and a minimal generated config header in the
external evidence directory. Both external binaries return checksum 79 for
`16 0 3 1`. Libvpx receives additional physical row padding for its documented
SIMD overreads; our API does not require that padding. Public Dsp validation
and differing dispatch ABIs must be considered when comparing tiny blocks.

Twelve H.264/HEVC/AV1 before/after identity cases use the shared streamed point
engine and both standard decoders. All twelve stream and reconstruction SHA-256 pairs match; every point passed
both standard decoders and our decoder (`identity-before/identity.json` and
`identity-after/identity.json`). No reconstruction or decoded YUV files are written.

## Remaining external gap and AVX2 status

Load-independent callgrind fixed-call deltas (1,000 calls minus zero-call setup)
for regular 16×16 2D: scalar 32,218 instructions/call, AVX2 draft 1,671,
libvpx AVX2 1,089. At 64×64 these are 163,581 / 18,000 / 10,917. These
include caller and validation overhead and are not nanosecond acceptance.
Libvpx packs multiple short rows and reuses vertical sliding-window rows;
this implementation processes independent row batches. The remaining gap is
explicit, not evidence that a scalar speedup alone matches the reference.
Changing the row iterator to counted chunks did not improve instruction counts.

The AVX2 source, registration patch and frozen binaries are preserved outside
the landed tree in `work/astra-vp9-mc/avx2-draft/`. Host contention prevented
valid quiet-machine timing; AVX2 dispatch therefore remains scalar. Re-enable
only after its own measured acceptance commit. No codec callers were changed.

## Final quiet Jetson measurements

Frozen byte-product candidate, core 3, no competing compute process. Values
are ns/call from `nc-checkasm --bench`, scalar and NEON in the same binary:

| Regular 2D size | Scalar | NEON |
| --- | ---: | ---: |
| 4×4 | 496.44 | 99.75 |
| 8×8 | 1223.17 | 135.25 |
| 16×16 | 3757.63 | 421.13 |
| 32×32 | 8214.78 | 1502.39 |
| 64×64 | 22170.15 | 5660.24 |

Bilinear 16×16 2D: 3749.97 → 130.76 ns. The byte-product change also improves
our earlier widened-input candidate (regular 16×16: 545.93 → 421.13 ns;
64×64: 9938.89 → 5660.24 ns). Initial and final scalar timings differ for
some sizes because of generated-code layout, so use the same-binary comparisons
above for acceptance. Full results: `packed-bench-neon.log`.

SIMD128 under Node 20.20.2 on the same Jetson, regular 2D:

| Size | WASM scalar | SIMD128 |
| --- | ---: | ---: |
| 4×4 | 1008.17 | 202.74 |
| 8×8 | 2588.61 | 281.54 |
| 16×16 | 6141.50 | 824.43 |
| 32×32 | 15536.38 | 2881.54 |
| 64×64 | 46621.25 | 10785.99 |

Bilinear 16×16: 6070.37 → 382.88 ns. Compared with the initial SIMD128
candidate, byte products improve regular 64×64 (16601.61 → 10785.99 ns),
but small regular blocks are 4–14% slower (16×16: 778.91 → 824.43 ns).
The final candidate wins against the replaced scalar in every measured case;
no claim is made that it is universally faster than the earlier SIMD draft.

Final original libvpx NEON regular 2D timings, same data/phases/core: 4×4
120.90, 8×8 191.97, 16×16 562.69, 32×32 1910.08, 64×64 7058.75 ns.
Our final NEON is faster for all these 2D cases. Remaining deficits above 5%
are identity copies (our row-wise slice copies and safe-call overhead versus
libvpx's block copy), 4×4 bilinear horizontal/vertical (18.63/24.41 versus
17.17/16.17), and 8×8 regular vertical (54.47 versus 49.80). These are
recorded rather than hidden by the large scalar gains. Full paired evidence:
`packed-bench-{neon,wasm,libvpx}.log`.
