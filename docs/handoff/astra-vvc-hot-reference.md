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

Complete native-call angular intra and deblock parity is not established; these contracts are closed as unavailable for this screen, not left as unbounded porting tasks. Native deblock helpers accept precomputed decisions, while nanocodec's entry includes those decisions and byte loads/transposes; comparing them directly would misstate the contract. Width64 VVC interpolation and a native angular subset are measured below; their conclusions are separate from the completed no-gap comparisons. Previously landed short-deblock and rejected transform variants are not retried.

## Coverage ledger for the profile shortlist

The following accounts for every HEVC/VVC transform and quantization symbol exceeding 2% in any of the three Default clips. Percentages are weighted sampled self-cycle shares, not call counts. No inverse transform or dequantization symbol reaches that gate.

| Symbol | HEVC share | VVC share | Disposition |
|---|---:|---:|---|
| `codec_txfm::neon::staged16_bounded` | 4.489% | 2.562% | Measured adapted SVT rows/full hybrid and isolated exact VVenC columns; no qualifying gap |
| `codec_txfm::neon::staged32_bounded` | 3.610% | 6.406% | Same measured contracts; no qualifying gap |
| `codec_txfm::neon::wide::hevc_quantize_from` | 2.344% | 2.315% | Measured matching VVenC arithmetic/count adapter; no qualifying gap |

Other assigned VVC symbols are ALF (measured, width caveat above), intra (comparable subsets only), luma deblock (no matching full native contract), and width64 VVC interpolation (separate native comparison below). Shared `mc::neon_dotprod::predict::<32>` is HEVC-tap interpolation, including VVC's HEVC-filter path (`nc-vvc/inter.rs` and `backend.rs`), and belongs to the HEVC MC reference report. Shared variance/subpel/SAD coverage is in the pixel reference follow-up (`803a453d`); HEVC SAO statistics is covered by `7a4855ad`. Those independent comparisons are not silently relabelled as VVC normative interpolation.

### Deblock closure and historical evidence

`git diff c556aa1a 70594ad8 -- crates/nc-dsp/src/vvc_deblock` is empty. The current source therefore retains the landed compact-short implementation documented in [the short-filter report](vvc-short-filter.md): smooth short horizontal/vertical calls 194.05/225.91 cycles versus the old 240.86/252.25 baseline. Its bounded two-clip whole Default changes were −1.513% and −0.573%; these are historical before/after measurements, **not native-reference ratios or new three-clip gate evidence**. The old <=450 instructions/edge target was not met. No prior short-filter trial is repeated.

VVdeC `xPelFilterLuma_neon` takes precomputed strong/weak and second-sample decisions; VVenC `xFilteringPandQNeon` covers only selected long-filter arithmetic. Neither is the complete current byte-input decision-plus-filter call. A comparable full-edge native counterpart is unavailable in this screen, so there is no justified >1.2 ratio and no new runtime candidate. Exact source-identity evidence is recorded in `remaining-source-manifest.json`.

### Angular subset contract

A further source-faithful VVenC `IntraPredAngleLuma_neon` probe covers vertical negative-angle luma directions35/41/49 at sizes4/8/16/32. Its wrapper uses the same reference extension, narrows references, invokes the native cubic/Gaussian kernel, and converts the result to bytes; those adapter costs are timed. These modes have no PDPC. Current calls use the public `Dsp` entry, including its validation; the reference has the wrapper's subset assertions. All72 arm/fixture executions match the scalar oracle across random/flat/extreme inputs. This establishes exactness only for the stated subset, not full angular prediction or all intra modes. Cached nc-dsp MC/intra source is byte-identical between `2eccf29d` and the profiled baseline `70594ad8`.


| Side | Direction | Current cycles | Adapted native cycles | Ratio |
|---|---|---:|---:|---:|
| 4 | 35 | 210.91 | 220.60 | 0.956 |
| 4 | 41 | 220.72 | 226.98 | 0.972 |
| 4 | 49 | 218.06 | 219.34 | 0.994 |
| 8 | 35 | 293.66 | 256.75 | 1.144 |
| 8 | 41 | 292.57 | 282.28 | 1.036 |
| 8 | 49 | 293.74 | 287.96 | 1.020 |
| 16 | 35 | 664.55 | 462.81 | 1.436 |
| 16 | 41 | 680.70 | 457.44 | 1.488 |
| 16 | 49 | 667.43 | 572.34 | 1.166 |
| 32 | 35 | 1722.28 | 1121.36 | 1.536 |
| 32 | 41 | 1722.46 | 1126.37 | 1.529 |
| 32 | 49 | 1712.79 | 1125.60 | 1.522 |

This is a concrete >1.2 subset gap at size16 directions35/41 and all three size32 directions. It is **not** a no-gap closure for angular intra. No candidate has been implemented. Before attributing the difference to kernel arithmetic, the current public validation cost must be separated; before claiming a whole-encoder opportunity, the missing size/mode distribution must be considered. Full native positive-angle PDPC/orientation coverage remains unavailable. No whole build or speed claim follows this screen.

## VVC width64 interpolation

The reference uses pinned VVdeC `Hor/Ver_N8` and native fused16×H interpolation, tiled four times across width64 with the identical sixteen-phase VVC luma table and 8-bit centered-intermediate normalization. Current calls use the public Dsp entry. Both pre-widened Pel arithmetic and conversion-inclusive byte-input/byte-output references are reported separately. Conversion-inclusive calls include widening the required input window and narrowing the final output. The cached gate nc-dsp source for MC/intra is identical to the screen baseline; tiny C++ reference and Rust wrapper use Cortex-A78 tuning, while the cached Rust library retains its gate flags. Binary hashes and source identity are preserved in `remaining-binaries.sha256` and `remaining-source-manifest.json`.

All23,040 complete-plane/canary arm checks pass against scalar: heights8/32/64, strides71/1280, all256 phase pairs, five input patterns. Timing covers42 shape/phase cases, three alternating C/2C rounds. Representative stride1280 calls:

| Height | Phase x,y | Current cycles | Pre-widened Pel cycles | Conversion-inclusive cycles | Full-contract ratio |
|---|---|---:|---:|---:|---:|
| 8 | 0,1 | 1632.53 | 1258.71 | 1524.94 | 1.071 |
| 8 | 1,1 | 2518.96 | 3638.04 | 4075.79 | 0.618 |
| 8 | 8,8 | 2519.81 | 3647.01 | 4064.05 | 0.620 |
| 32 | 0,1 | 6374.91 | 5020.72 | 5814.81 | 1.096 |
| 32 | 1,1 | 8322.13 | 11251.14 | 12420.80 | 0.670 |
| 32 | 8,8 | 8315.61 | 11286.74 | 12442.08 | 0.668 |
| 64 | 0,1 | 12735.51 | 10038.60 | 11512.18 | 1.106 |
| 64 | 1,1 | 16054.29 | 21460.57 | 23537.61 | 0.682 |
| 64 | 8,8 | 16055.41 | 21454.48 | 23538.37 | 0.682 |

Worst conversion-inclusive ratio is1.118, below the1.2 gate. Vertical-only pre-widened ratios reach1.299, but removing conversion from only the reference changes the contract; this is not a qualifying complete-call gap. Full2D interpolation is faster in current code. No runtime candidate or whole trial is justified by this MC screen.


## Angular schedule applicability decision

The bounded VVenC-guided negative-angle schedule idea is **closed without a runtime candidate or whole-encoder build**. Default's ranked search starts with directions2,6,...,66, so negative-angle directions38/42/46 are always tested in that coarse sweep. The originally measured35/41/49 are refinement/MPM-dependent. Outside intra-dense P pictures, the default core-plus-MPM search does not perform that full sweep. Selected output modes are not a count of searched predictions; no call histogram is inferred from this source audit.

An independent read-only CFG/sample audit used the retained `a54cb042` binary and the same three150-frame Default `cycles:u` profiles. It followed both conditional successors from the large-angular entry, including shared exits, all signs/orientations, chroma/luma and all sizes except4/8, and conservatively assigned all unclassified entry/prologue samples to that region. Results:

| Clip | `predict` samples | Large-angular reachable plus all unclassified/entry, % of `predict` self | Whole projection at35% saving of that broad region |
|---|---:|---:|---:|
| bodycam_bc1 | 562 | 41.71% | 0.337% |
| crowd_mot17_09 | 513 | 34.91% | 0.324% |
| lowlight_city_night | 276 | 41.51% | 0.202% |

These are projections from observed sample attribution, **not measured whole speedups, confidence bounds or universal upper bounds**. They already credit more work than the proposed negative-angle luma16/32 subset. Sampling skid and modest sample counts limit precision. The contemplated schedule would preserve reference preparation, so the separately sampled `Angular::new` self cost (about0.19–0.21%) cannot be credited. The measured native subset gap suggests roughly30–35% saving; even crediting35% to the much broader sampled region stays below the required0.5% whole gate in every clip. This specific schedule therefore lacks sufficient demonstrated applicability to justify a full build. This does not claim that every possible future intra algorithm is bounded by the same saving.

Audit artifacts: `work/astra-four-encoder-profiles/vvc/angular-applicability.md`, `angular-bound.py`, `angular-bounds.json` and `*-angular-annotate.txt`. Local nice19 annotation used rustup's ARM-capable llvm-objdump and disabled debuginfod lookup; no new encode/profile was collected. Raw-kernel versus public-dispatch separation is supplementary and does not change this no-candidate decision.


### Raw-call control and mandatory coarse modes

The final tiny probe links the exact cached raw Rust `vvc_intra::neon::predict` symbol with its Rust ABI, bypassing only public Dsp checks. The reference wrapper and matched flags are unchanged. Original72 arm/fixture exact checks pass; every timed call also asserts its result against scalar. Original negative-mode raw ratios fall to0.846–0.915 at4/8,1.315 at16 directions35/41 (1.027 at49), and1.422–1.434 at32. Thus dispatch checks explained part, but not all, of the initial gap.

The same frozen executable accepts runtime mode arguments and additionally measured the mandatory coarse modes without another build:

| Side | Direction | Current raw cycles | Adapted native cycles | Ratio |
|---|---|---:|---:|---:|
| 16 | 38 | 607.05 | 463.29 | 1.310 |
| 16 | 42 | 609.62 | 460.72 | 1.323 |
| 16 | 46 | 601.14 | 462.54 | 1.300 |
| 32 | 38 | 1612.99 | 1123.29 | 1.436 |
| 32 | 42 | 1615.11 | 1125.50 | 1.435 |
| 32 | 46 | 1615.08 | 1131.33 | 1.428 |

The >1.2 per-call gap persists on actual coarse-search modes. Its maximum measured saving is about30%, smaller than the35% already credited in the applicability screen above, so the no-runtime/no-whole decision stands. This is a measured kernel opportunity rejected for the current whole-encoder benefit gate, not a parity claim. Raw counts and scripts are `angular-raw-*` and `angular-coarse-*` under the same artifact directory. Both short sweeps finished and released the timing lock.
