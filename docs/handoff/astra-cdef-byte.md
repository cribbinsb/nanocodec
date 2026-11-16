# Shared byte CDEF: dav1d AVX2 / AVX512ICL (2026-11-16)

AV1 and AV2 use the same `nc-dsp/cdef` family. Baseline `a5ea5528f`
already has packed-byte AVX2, NEON and SIMD128 interior filtering, plus an
AVX-512 widening of the AVX2 graph. This change replaces that AVX-512
schedule with dav1d's register-table / GFNI / VNNI approach and imports its
AVX2 rounded-high pixel adjustment. The independent scalar reference,
padded 16-bit filters, high-bit-depth path and direction search remain.

## Port and bounds

References: dav1d 1.5.4 `src/x86/cdef_avx2.asm` (`ACCUMULATE_TAP_BYTE`,
`ADJUST_PIXEL`) and `src/x86/cdef_avx512.asm` (`cdef_filter_*_8bpc`), BSD-2.
Module docs and `THIRD_PARTY.md` carry the attribution and licence reference.

AVX512ICL filters one 4x4 output quarter from an 8x8 byte register table
including the two-sample halo. Each dword's four byte indices select the
positive and negative taps of the two distances. GFNI shifts their unsigned
absolute differences, a mask signs the tap weights, and `vpdpbusd` sums the
four constrained terms. The same quarter handles 4x4 chroma and all four
quarters of 8x8 luma. Paired chroma blocks retain independent directions.
Loads touch exactly eight bytes per table row; no speculative row overread
or new padding contract. The GFNI affine matrix builder is shared with
loop filters in `simd/gfni.rs`. The global Ice Lake tier contract applies.

Primary weights total 12 and secondary weights total 12. Constrained
magnitudes are bounded by 15 and 4 respectively, so the complete weighted
sum is within +/-228. Neighbour minima/maxima reduce across each pixel's
four tap bytes; signed dword rounding and clipping precede narrowing.
AVX2 keeps its four-row byte/pair layout and replaces explicit add-eight /
shift rounding with `pmulhrsw` by 2048 after subtracting one from negative
sums. With only one strength active the update is a convex combination
(weights total <=12/16), stays within [0,255], and can add its signed byte
correction directly. NEON and SIMD128 retain their native byte schedules;
they lack the Ice Lake GFNI/VNNI instructions used by the register-table port.

## Validation and adoption

Frozen runtime candidate `ec4b68ccb`, against baseline `a5ea5528f`, Rust
1.99.1 optimized gate profile (no global native CPU flags). Each checkasm
run uses seed 1 and 200 random iterations plus its deterministic corpus.

| Check | Cases | Result |
|---|---:|---|
| AWS Ice Lake native AVX2 | 2,717,109 | zero mismatches |
| AWS Ice Lake native AVX512ICL/GFNI | 2,717,109 | zero mismatches |
| SDE Ice Lake AVX2 | 2,717,109 | zero mismatches |
| SDE Ice Lake AVX512ICL/GFNI | 2,717,109 | zero mismatches |
| Jetson A78AE NEON | 2,872,122 | zero mismatches |
| Ordinary SIMD128, Node WASI on AWS | 2,717,109 | zero mismatches |

Strict all-target clippy passes for x86, NEON and SIMD128. NEON/SIMD128
checks used `da6968820`; the subsequent compile-time direction-table change
is confined to the x86-only module, so their runtime sources are unchanged.
The live AWS host reported Xeon Platinum 8375C / Ice Lake, 64 vCPUs.

`preset_identity.py` passed **198/198 stream comparisons**: 72 AV1 and
27 AV2 per tier, candidate native AVX2 and candidate SDE ICL AVX-512
against baseline native AVX2. Every Default/shipped preset (including AV1
Slow and L2/L3), three clips (crowd/static/pan), CBR 300/1200 and fixed QP.
Each encode covers 21 frames, including the recurring key at frame 20 in
the short-key CBR mode. Four low-priority workers, separate bounded codec
batches for the emulated tier, compressed streams hashed then removed;
no decoded/reconstructed YUV files. Logs and input-prefix hashes are in the
artifact manifest. Final source refers to the identical shared `SEC_TAPS`
constant instead of repeating its `[2, 1]` value.

The expanded checkasm corpus includes 1,920 deterministic paired-chroma
cases: every pair of directions, zero / primary-only / secondary-only /
combined strengths, low-amplitude and near-boundary samples, damping 0/4/8,
independent destination stride and guarded writes. Existing exhaustive
checks cover every strength/direction combination, byte offsets, odd
strides, minimum source windows and exact last-row lengths for 4x4 and 8x8.

Adoption follows the owner's exact-speedup rule (`CLAUDE.md`, `cd50b604b`):
identity/checkasm, without an SDE instruction-count or noisy timing gate.
The earlier coordinator's approximately 730-versus-460 instruction comparison
motivates the work; it is not a measurement of this port. No hardware
throughput or instruction-reduction percentage is claimed here.

Full commands, frozen binaries, source patch, hashes and validation logs:
`~/nanocodec-data/work/astra-cdef-byte/`. Private identity clips stay local.
Native builds/checks and SIMD128 run through `nc-remote`; SDE and
`preset_identity.py` run locally at nice 19. NEON checks run on the Jetson in
an isolated source/target directory. Landing uses local `tools/dev/land.sh`.
