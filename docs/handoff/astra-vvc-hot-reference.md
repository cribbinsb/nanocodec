# VVC hot-kernel reference screen

Measured on Jetson Cortex-A78, from integration `70594ad8`; the Default profile is documented in [the encoder handoff](vvc.md). This screen changes no runtime code. Artifacts and source snapshots are in `work/astra-vvc-hot-kernels/` under nanocodec-data, including extraction scripts, reference copyright headers, binary/source manifests, raw counter pairs and JSON summaries. Three alternating C/2C rounds use median per-call cycle slopes under the exclusive core-3 timing lock. These are per-call results, not encoder speed claims.

## Completed comparisons

| Kernel / representative fixture | Current cycles | Reference cycles | Current/reference |
|---|---:|---:|---:|
| Staged32 rows, low-energy packed input | 2543.44 | 3315.68 | 0.767 |
| Staged32 full bounded hybrid, low-energy packed input | 7537.31 | 8182.23 | 0.921 |
| Exact16 columns, low-energy input | 611.36 | 1477.48 | 0.414 |
| Exact32 columns, low-energy input | 4893.66 | 10943.98 | 0.447 |
| ALF64, random input, stride1280 | 1098.44 | 1109.90 | 0.990 |
| ALF128, random input, stride1280 | 2138.63 | 2221.41 | 0.963 |
| Quant1024, QP37, extreme input, VVC rounding | 1506.47 | 2981.52 | 0.505 |

Staged transforms account for 6.406% (32) and 2.562% (16) of weighted VVC Default samples; ALF accounts for 3.402%, and shared HEVC quantization 2.315%. No measured comparable hot case exceeds the 1.2 ratio gate, so no runtime candidate or whole-encoder build follows these comparisons.

### Transform contracts

The Default staged transform is AV1-style rows followed by exact HEVC columns, not a normative VVenC full DCT. The row reference extracts the installed SVT `fdct16x16_neon` / `fdct32x32_neon` graph at cos_bit12, retaining nanocodec transpose, scaling and DC normalization. The full hybrid retains nanocodec's exact column and bound logic. The installed SVT source is locally adapted, not claimed to be pristine upstream. Reference FFI and vector-array materialization are included; this is an adapted callable comparison, not a stock complete SVT transform ratio. All 48 fixtures pass the scalar/reference oracle, covering sizes16/32, packed/padded strides, low/full-range/zero/extreme inputs and bounded modes.

The separate column comparison extracts VVenC `fastFwdCore_neon<16/32>`, supplies the identical HEVC matrix, includes its required input transpose, and applies the same signed16 clamp. This is an isolated exact column pass with all columns retained, not a full VVenC transform. Eight fixtures pass an independent scalar column oracle; worst current/reference ratio is 0.448. Shared HEVC staged callers use the same arithmetic.

### ALF contract and small-width limitation

Current `vvc_alf::neon_dotprod::filter_block_row` is compared with VVenC `processALF7x7Row_neon<false>` and VVdeC `processALF7x7Row_neon<false,true>`. Each performs four rows with preselected/permuted coefficients, fixed unclipped filtering, shift7 and byte-range output clipping. Reference Pel widening/narrowing is outside timing; classification and virtual boundaries are excluded. All 24 fixtures (width8/32/64/128, two strides, random/flat/extreme pixels) pass both native references and the scalar oracle.

VVdeC is the stronger reference. Width8 is slower in nanocodec: 190.37 versus 142.22 cycles for random stride1280, and worst fixture ratio1.342. The profiled CTU64, width1280 encoder horizontally merges CTU runs, so this width8 case does not occur in those runs. Width64/128 meets the gate; widths above128 were not measured. This does not establish parity for every possible ALF call.

### Quantization contract

The shared `hevc_quantize_from<I32x4>` comparison extracts VVenC `quantCG4x4Neon<false>` arithmetic, applies the same symmetric32767 clamp, and computes the same nonzero count. It excludes scan order, last position, deltaU and sign hiding; unused native absolute-sum work is eliminated. This is not a complete VVenC quantization-driver comparison. Reference64-bit products and current32-bit products agree over the tested signed16 coefficient domain. Output representation conversion is outside timing. All 48 fixtures pass exact level/count checks: sizes64/256/1024, QP22/37, four activity patterns and HEVC/VVC rounding. Worst ratio is0.514.

## Partial intra evidence and remaining scope

Planar/DC plus PDPC was additionally compared against VVenC generic C++ `xPredIntraPlanar_Core`, `xGetPredValDc` and `IntraPredSampleFilter_Core` compiled for ARM. All24 fixtures (sizes4/8/16/32 and three patterns) pass; worst ratio is0.845. This is **not a native NEON reference**. The profile's `predict` symbol also includes angular prediction. The pinned native references expose angular subkernels, not a directly comparable complete intra call with preparation, PDPC and orientation. No full-intra parity or speed conclusion is claimed.

Complete-call angular intra and deblock reference coverage remains open. Native deblock helpers accept precomputed decisions, while nanocodec's entry includes those decisions and byte loads/transposes; comparing them directly would misstate the contract. Width64 VVC interpolation reference preparation is separate and its measurements are not included here. Previously landed short-deblock and rejected transform variants are not retried.
