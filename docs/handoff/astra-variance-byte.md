# Shared narrow variance: SVT byte-pair rows (2026-11-16)

The 4/8-wide variance, prediction-energy and block-sum entries in `nc-dsp/diff`
share one packed-row graph on AVX2 and AVX512ICL. All six codecs use the family.
Baseline `d01ffb4b1`; frozen runtime candidate `a7303d5a6`. Scalar references,
NEON/SIMD128 implementations, other widths, residual/reconstruction and
sub-pixel variance remain unchanged.

Selection was recorded in `work/inbox/from-astra.md` before implementation.
The audit's existing bodycam profiles put `variance_w8` at about 2.8% of AV1
and 3.6% of AV2 whole instructions; these are historical prioritisation data,
not a new runtime profile or speedup claim. The kernel-sharing agent retains
HEVC/AV2 butterfly and VP9 inverse ownership.

## Reference and layout

SVT-AV1 v4.3.0 `Source/Lib/ASM_AVX2/variance_avx2.c`
(`variance8_kernel_avx2`, combined sum/SSE reduction) and
`ASM_AVX512/variance_avx512.c` (`variance_kernel_avx512`), BSD-2 and AOM
patent licence, Copyright 2016 AOM / 2021 Intel. Module docs and
`THIRD_PARTY.md` carry attribution. No GPL implementation was used.

Each 128-bit quarter holds eight source bytes in its low half: one 8-wide
row or two 4-wide rows. Interleaving source/prediction creates byte pairs;
`pmaddubsw` weights (1,-1) yield the exact signed difference in one operation
instead of separately widening both inputs. AVX2 processes 16 pixels per
step, ICL 32. Source-only statistics skip the second load and subtraction;
prediction energy shares the same pass and reduction. ICL VNNI fuses the
paired square multiplication and accumulation.

At most 32 samples visit one word lane: |sum| <= 8160. A paired square is
at most 2*255^2, and the whole 8x64 block is at most 33,292,800, so only
square products/totals and final reductions need i32. Sum/SSE fields are
interleaved as dwords for one combined horizontal reduction, without
cross-field packed carries. Dsp already validates the slices and block size;
internal raw-load kernels retain debug assertions for that contract.

Loads access exactly four/eight bytes per row. Four-wide ICL blocks of
height four zero the unused two quarters in registers. The previous generic
row-gather widening trial is not reinstated. Generated AVX2 code confirms
`vmovd` / memory `vpinsrd` at width four and `vmovq` / vector inserts at
width eight, followed by `vpmaddubsw`; ICL emits `vpdpwssd`. No intermediate
GPR row gathering, temporary pixel planes, heap allocation or codec copies.

## Validation

The new deterministic corpus covers all ten 4/8-wide height classes through
64, exact final-row lengths, independently aligned and strided planes,
positive/negative maximal sums, checkerboards, row identities and last-row
impulses. Its 540 configurations each compare four results against scalar:
variance, variance with prediction energy, and source/prediction block sums.

Every checkasm run uses seed 1 / 200 random iterations plus the fixed corpus:

| Environment / tier | Cases | Result |
|---|---:|---|
| AWS native AVX2 | 2,717,649 | zero mismatches |
| AWS native AVX512ICL | 2,717,649 | zero mismatches |
| SDE ICL AVX2 on AWS | 2,717,649 | zero mismatches |
| SDE ICL AVX512ICL on AWS | 2,717,649 | zero mismatches |
| Ordinary SIMD128, Node WASI on AWS | 2,717,649 | zero mismatches |
| Jetson A78AE NEON | 2,872,662 | zero mismatches |

Strict all-target clippy passed on x86, NEON and SIMD128. The native
AVX512ICL public preset matrix passed **288/288** comparisons against baseline
AVX2; local native AVX2 private-clip identity also passed **288/288**, for
**576/576 comparisons** total. Logs, frozen binaries, input hashes and full
provenance are under `~/nanocodec-data/work/astra-variance-byte/`; landing
results are reported in `work/inbox/from-astra.md`.

The full preset identity matrix covers all six codecs, every shipped preset,
three clips, CBRx2 and fixed QP, 21 frames including a recurring key at frame 20,
four low-priority workers. Native AVX2 uses private chart clips locally.
Native AVX512ICL uses three existing public 720p CTC sequences on AWS through
the same canonical `preset_identity.py` implementation: FourPeople,
ControlledBurn and WestWindEasy, with common 30-fps identity arguments.
No private clips are transferred; source prefixes and binary versions/hashes
are recorded, temporary compressed streams removed after hashing. This is
exactness testing, not a quality screen on the sealed CTC sources.

Adoption uses the owner's exact-speedup rule (`CLAUDE.md`, `cd50b604b`).
There is no instruction-count or noisy timing gate and no hardware speedup
claim. Heavy builds/platform checks/public identity use `nc-remote`, NEON uses
an isolated Jetson tree/target and its non-timing lock, private identity and
landing stay local. All heavy work runs at nice 19 through `cargo-capped`.

## Follow-up: matched release instruction counts

The coordinator requested a count because the older generic row-packing
attempt regressed. This port was already landed when that request arrived.
Compare the exact landed commit `2975ad0fa` with its immediate parent
`d77fd2d57`, using release/fat LTO/one codegen unit builds made on AWS and
fetched locally. Callgrind 3.26 runs through `nceval.point.encode_unscored`
and its CPU slots, at nice 19, on the private crowd 720p clip, 30 frames,
Default, intra period 300, one temporal layer and forced AVX2. No private
clips leave the PC.

| Codec / chart QP | Parent instructions | Port instructions | Change |
|---|---:|---:|---:|
| AV1 / 214 | 3,935,484,460 | 3,922,660,481 | -0.326% |
| HEVC / 46 | 3,141,830,298 | 3,134,184,938 | -0.243% |
| VVC / 44 | 5,875,539,982 | 5,871,260,330 | -0.073% |

All three compressed streams are byte-identical. The instruction-count
result supports retaining the port; it is one bounded whole-encoder
comparison, not a wall-clock or AVX-512 throughput claim. The earlier
scalar-load/gather widening trial remains rejected. Frozen binaries,
versions, source/input hashes, commands, raw Callgrind profiles, annotations
and `comparison.json` are in `work/astra-variance-byte/measure/`.
