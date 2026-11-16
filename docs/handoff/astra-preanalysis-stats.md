# Shared preanalysis block statistics (2026-11-16)

Candidate runtime `f28e49ca3` against baseline `b7bdce7f6`. The user assigned
this after the narrow-variance count follow-up, which retained `2975ad0fa`:
its matched release counts were AV1 -0.326%, HEVC -0.243%, VVC -0.073%,
with identical streams. That report landed as `a225ac7da`.

## Kernel boundary

The remaining per-block loop in `nc-analysis::preanalysis::analyze` now calls
`Dsp::analysis_stats_row`, shared by all six codecs. Pixel moments and
quadrant SADs were already row kernels; this change finishes their results:
rounded mean, exact sum and variance, previous-frame SAD, inclusive
whole-block/quadrant static tests, static count and sum of rounded means.
The frame mean preserves the existing mean-of-rounded-block-means behavior.

The scalar reference is the former loop. AVX2 runs eight independent blocks,
AVX512ICL sixteen, NEON and ordinary SIMD128 four. ISA files only supply
contiguous loads/deinterleaving and primitive arithmetic; `generic.rs` owns
one calculation graph. Full ICL/GFNI dispatch remains the tier contract.

The caller still computes noise limits, scales even-row moments/SADs and
handles the final unmatched chroma strip. Chroma quadrants retain their
pair-of-luma-blocks layout; a row selects either the top or bottom pair.
Key rows read no changes and keep `sad_prev: None` / `is_static: false`.
Tails use the scalar reference, with no read past a row buffer's extent.
No new pixel read, temporary plane, heap allocation or codec-specific copy.

`AnalysisBlock` moves the existing record to DSP and is re-exported as
`preanalysis::BlockStats`; fields and `sum_sq()` retain their meanings.
SIMD stores through ordinary Rust fields, without assuming the representation
of `Option<u16>` or `bool`. Moments have explicit `repr(C)` so contiguous
vector loads can deinterleave the two u32 fields. Dsp validates all extents
once before entering the ISA function. Three unit tests guard that boundary.

Sum/SAD stay u16 and mean u8 in the output. The vector arithmetic needs i32
for the squared sum: sum <= 16320, sum^2 + 63 < 2^28, quadrant SAD <= 4080
and block SAD <= 16320, including doubled even-row estimates. Exact variance
is `sum_sq - ((sum*sum + 63) >> 6)`; mean is `(sum + 32) >> 6`.

## Matched release instruction counts

Both builds use release/fat LTO/one codegen unit on AWS, fetched to the PC.
Callgrind 3.26 runs locally through `nceval.point.encode_unscored` and CPU
slots, three nice-19 workers, forced AVX2, Default, 720p, 30 frames, intra
period 300, one temporal layer. Crowd uses chart QPs; lowlight AV1 also
uses QP 214 and its source FPS 29970/1000. No private clips leave the PC.

| Codec / clip / QP | Baseline instructions | Candidate | Change |
|---|---:|---:|---:|
| AV1 crowd / 214 | 3,923,480,563 | 3,902,538,024 | -0.534% |
| HEVC crowd / 46 | 3,134,185,436 | 3,113,243,104 | -0.668% |
| VVC crowd / 44 | 5,836,482,552 | 5,815,539,634 | -0.359% |
| AV1 lowlight / 214 | 3,249,921,644 | 3,228,978,090 | -0.644% |

All five profiled stream pairs (the rows above plus lowlight key-only) are
byte-identical. The key-only versus 30-frame lowlight difference estimates
mean P-frame cost across the 29 P frames:

| Work | Baseline Ir/P | Candidate Ir/P |
|---|---:|---:|
| `preanalysis::analyze` self | 1,049,121 | 63,379 |
| New DSP kernel, scalar tail and dispatch self | 0 | 270,315 |
| Caller + finishing kernel | 1,049,121 | 333,694 |
| Whole encoder | 49,526,448 | 48,811,002 |

The finishing loop including moved work falls **68.193%**, about 715k
instructions/P. This is one bounded execution-count comparison, not a
wall-clock or AVX-512 throughput measurement. Raw profiles, self/inclusive
annotations, exact commands and binary/source/input hashes are under
`~/nanocodec-data/work/astra-preanalysis-stats/measure/`.

## Validation

The deterministic checkasm corpus adds 1,296 configurations: lengths 0..5,
7/8/9, 15/16/17, 31/32/33, 159/160/161; all-zero/maximal/alternating and
nonuniform moments/SADs; top/bottom chroma pairs; inclusive/excess limits;
key rows; exact input lengths and guarded output windows. The three API
unit tests reject short moments, luma changes and odd-pair chroma extents.

Checkasm seed 1 / 200 iterations plus the deterministic corpus:

| Environment / tier | Cases | Result |
|---|---:|---|
| AWS native AVX2 | 2,718,945 | zero mismatches |
| AWS native AVX512ICL | 2,718,945 | zero mismatches |
| SDE ICL AVX2 | 2,718,945 | zero mismatches |
| SDE ICL AVX512ICL | 2,718,945 | zero mismatches |
| Ordinary SIMD128, Node WASI | 2,718,945 | zero mismatches |
| Jetson A78AE native NEON | 2,873,958 | zero mismatches |

Strict all-target clippy passed native x86, native NEON and ordinary SIMD128
(cross ARM also passed). SIMD128 uses the repository's `tools/ci/wasi-run.mjs`
with its documented Node fast-API workaround. The first minimal runner hit
that known Node crash; no kernel was changed or test skipped to get the pass.

Native AVX512ICL public preset identity passed **288/288** comparisons:
all six codecs, every Default/shipped preset, three existing public 720p CTC
sources (FourPeople/ControlledBurn/WestWindEasy), CBRx2/fixed QP, 21 frames
including recurring key frame 20, four nice-19 workers, baseline forced
AVX2. This uses the canonical `preset_identity.py`, overriding only its
source list; no quality screen/tuning on sealed CTC sources. Local native
AVX2 private-clip identity also passed **288/288**, for **576/576** total
comparisons across all six codecs and every shipped preset.

Runtime source remains exactly `f28e49ca3`; subsequent task edits are docs.
The task manifest also records an optional build probe with SIMD128 disabled:
it failed on pre-existing imports outside this change, after the required
SIMD128 and public identity checks passed. That probe is separate from the required SIMD128 check and is not counted
as a passed platform check. Landing and final identity results are recorded in
`work/inbox/from-astra.md` and `work/astra-preanalysis-stats/manifest.json`.

All heavy x86/SDE/WASM builds and validation use nc-remote; native NEON uses
an isolated Jetson tree/target under its shared non-timing lock. Private
clip identity and instruction profiles, landing and verify stay local.
