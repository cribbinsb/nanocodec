# AV1 grain row SIMD

The grain controller supplies signed 16-bit grain rows (-128..127), byte
source pixels, and a 256-entry i32 scaling LUT (0..255). Dsp owns the three
row dispatch entries: luma scaling/add/clip, chroma luma-pair indexing plus
scaling/add/clip, and overlap blending. The controller retains random seed,
template synthesis, stripe order and overlap placement.

AVX2, NEON and SIMD128 instantiate shared I16Lanes/I32Lanes arithmetic.
Scaling converts LUT values to Q15 using `scale << (15-shift)`; the shared
rounded multiply is exactly AV1 signed round-shift for shifts 8..11. Chroma
index products remain i32 because two signed weighted bytes can overflow
i16. LUT gathers currently use scalar indexing. Overlap products fit i16.
Scalar tails preserve odd frame widths and partial final blocks. All kernels
have independent scalar references and per-instance ISA dispatch.

Checkasm adds 10,335 comparisons per ISA covering full/restricted clipping,
all four shifts, odd luma widths, coefficient extremes, scaling-from-luma,
three overlap weight pairs, unaligned slices, tails and guarded output.
Validation completed on frozen integration commit `92f2328d`:

- Host AVX2: 1,071,752 full checkasm comparisons passed; all 80 libaom
  full-frame grain fixtures passed on scalar and AVX2 (parent host gate).
- WASM SIMD128: all-target clippy for nc-dsp/nc-checkasm passed with
  `-D warnings`; all 80 full-frame fixtures passed on scalar and SIMD128
  under Node WASI; release checkasm passed 1,071,752 comparisons.
- AArch64: all-target cross clippy for nc-dsp/nc-checkasm passed with
  `-D warnings`. Native Jetson scalar/NEON passed all 80 full-frame fixtures
  and release checkasm passed 1,071,752 comparisons.

The full checkasm totals include the 10,335 new grain row comparisons.
Cross/native logs live under `/home/mark/nanocodec-data/work/av1-grain-simd/`:
`cross-check.log`, `native-check.log`, `jetson-counts.log`, `jetson-counts.json`.
Native source and target were isolated under
`~/nanocodec-data/work/av1-grain-simd-92f2328d/source` and
`~/nanocodec-data/targets/av1-grain-simd-92f2328d` on the Jetson. Builds used
at most two jobs there, with 8 GiB memory and no swap; no shared checkout
or service was changed.

## Native instruction evidence

Jetson hardware instruction counters through `tools/dev/jperf.py`, core 3,
two interleaved baseline/candidate runs per stream, minimum below. All runs
remained nice 19; the board was busy. These are whole-process instruction
counts, not timing measurements. Each stream contains 90 frames (640x360).
Every baseline and candidate output matched the parent-verified dav1d/aomdec
hash, including exact byte count 31,104,000.

| Stream | Baseline instructions | Candidate instructions | Change |
| --- | ---: | ---: | ---: |
| waterfall grain | 3,710,305,598 | 1,771,437,725 | -52.2563% |
| waterfall off | 1,371,212,773 | 1,371,214,574 | +0.000131% |
| midnight sun grain | 3,572,082,478 | 1,622,131,146 | -54.5886% |
| midnight sun off | 1,228,925,191 | 1,228,925,786 | +0.000048% |

Grain overhead relative to each build's matching grain-off stream fell from
170.5857% to 29.1875% for waterfall and from 190.6672% to 31.9959% for midnight
sun. These measure the combined streaming controller and shared SIMD changes,
not an isolated kernel speedup. The second clip remains slightly above the
requested 20–30% overhead range on this target.

Baseline Jetson executable:
`~/nanocodec-data/work/vvc-deblock-opt/base`, from `5e4e2382`;
AV1/DSP/CLI/common/Cargo paths are identical to original grain base `a73e5926`.
SHA256: `2f6f3a7a65ce68c8e91638228e9eccb37ba091ee8b14011af546a112f230b74b`.
Candidate `92f2328d` executable SHA256:
`188899a4522371c3a49b4ae55978bcdcb1f508b0a6c7be5192ddf5ac9ff8aec7`.
Parent owns the additional host measurements and full external conformance
record. No specialized gather optimization was introduced after measurement.
