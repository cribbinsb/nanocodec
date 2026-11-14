# NEON forward DCT reference comparison — 2026-11-13

The existing nc-dsp NEON forward transforms have no measured >1.3× gap against either libaom or SVT-AV1. No reference port is warranted by this baseline. The later N32-only selective zero-fill trial is also shelved: its per-call improvement did not produce a whole-encoder Fast improvement (final decision, 2026-11-14).

## Matched per-call results

Packed stride, random residuals in ±255; cycles per call, median of three alternating 2C−C slopes:

| Size | nc-dsp | libaom NEON | SVT NEON | nc/libaom | nc/SVT |
| --- | ---: | ---: | ---: | ---: | ---: |
| 4×4 | 39.6 | 54.1 | 45.5 | 0.732× | 0.871× |
| 8×8 | 130.4 | 189.8 | 161.9 | 0.687× | 0.806× |
| 16×16 | 711.8 | 855.8 | 791.3 | 0.832× | 0.899× |
| 32×32 | 3781.7 | 5228.9 | 4824.6 | 0.723× | 0.784× |
| 64×64 | 11993.6 | 19297.6 | 24917.4 | 0.622× | 0.481× |

Across all 60 size/input/stride fixtures, the largest ratios are 0.964× libaom and 1.046× SVT. Low-energy random ±15 remains fully narrow for 16/32/64 and gives ratios 0.834/0.909, 0.723/0.786, and 0.618/0.480 against libaom/SVT. DC255 exercises a wide fallback batch: 16-point 822/855/787 cycles; 32-point 4222/5229/4827; 64-point 12965/19344/24961. Random ±255 also remains narrow; it must not be mislabeled as a fallback fixture.

## Contracts and exactness

Source-extracted nc-dsp baseline 9cee3706 uses actual NEON entry points and separate per-size call boundaries. Each size has its own stack frame, as in production dispatch. Rust uses generic AArch64 CPU, opt-level3, panic abort and one codegen unit. Existing static reference archives were linked without rebuilding them. libaom v3.15.3 uses `av1_lowbd_fwd_txfm_neon` with DCT_DCT, 8-bit and square TX_SIZE; the similarly named per-size exported functions are high-bit-depth implementations and were not substituted. SVT v4.3.0 uses `svt_lbd_fwd_txfm2d_NxN_neon` for 4–32 and `svt_av1_fwd_txfm2d_64x64_N2_neon` for the retained 32×32 of a 64-point transform. SVT output is transposed; its N2 output has stride64. Comparison normalizes layout outside timing, with no coefficient scaling adjustment. Output layout work naturally performed by each reference remains timed.

120 reference comparisons and 60 scalar comparisons pass: five sizes, packed/+13 strides, zero/DC255/random±15/random±255/checkerboard±255/half-block±255. nc-dsp exact output canaries pass. Inputs begin at a one-i16 offset. Timing uses the exclusive Jetson lock and core3 hardware counters; allocation/setup occurs outside the call loop, and slope subtraction removes fixed process setup. The seven-second sweep ran after build locks released. Reference archive hashes and all raw counts are preserved externally.

## Bounded follow-up trials

libaom packs signed cosine pairs into lane constants. A tiny Rust equivalent is exact but LLVM leaves 32/64 bodies unchanged; measured 32-point change is within ±0.3%, and 16-point results are mixed (up to +1.2%). Rejected.

Sizing generic stage scratch arrays by N removes three 32-point memset calls but increases static spill accesses. Ordinary 32-point gains are only 0.15–0.61%; fallback gains are 1.5–1.7%, while 16-point results are mixed. Rejected; no full build.

Selective zero-fill was measured separately on the actual low-frequency entry points. Both binaries pass 36 scalar fixtures with exact kept square, zero region and output canaries (16/32/64, six input patterns, two strides). The isolated change zeroes the right-hand tail of each retained line and all remaining lines, avoiding stores that the transform immediately overwrites. N16 is mixed (median +0.32% cycles); N64 is mixed (median −0.18%); neither warrants adoption. N32 wins all 12 fixtures: median −3.49%, range −1.11% to −6.43%. Packed-stride random±255 is 2228.6→2146.0 cycles (−3.70%); DC fallback 2510.2→2434.9 (−3.00%). Per-call instructions fall about 2%. This motivated the isolated N32-only runtime candidate `3e854b05`, whose final-source per-call and whole-encoder results follow. N16/N64 were excluded.


## N32-only final decision: shelved (2026-11-14)

The final source-extracted N32-only candidate improved all 12 per-call fixtures by 2.62–6.31%, median 4.05%. Packed-stride random ±255 fell from 2245.9 to 2142.7 cycles (−4.60%); DC fallback fell from 2516.4 to 2429.3 (−3.46%). The retained square, zero region and output canaries passed all 36 scalar fixtures. Native/cross-AArch64 strict lint passed, as did the permanent NEON test for both layouts and narrow/fallback paths. Full NEON checkasm passed 2,407,736 cases (seed 1592594996, 200 iterations) on temporary validation source `c7609e4c`, containing the exact candidate modules without a selector.

Whole encoding used one benchmark binary, `3f191fc3`, with `NC_ENCODER_DSP_TRIAL` read only at DSP construction. Both compared arms use the original `9cee3706` quantizer; only the `forward32` arm selects `3e854b05` for low32 and raster-low32. Frozen baseline source copies were verified byte-for-byte. The separately measured quant arm is not part of this result, and there is no combined runtime arm or combined speed claim.

Three alternating rounds encoded 150 frames per clip on the reserved Jetson core. Percentages below compare each arm's minimum measured cycles; positive means slower. Fast instruction percentages likewise compare minima.

| Clip | Default cycles | Fast cycles | Fast instructions |
| --- | ---: | ---: | ---: |
| lowlight_city_night | −0.747% | +0.417% | −0.071% |
| crowd_mot17_09 | −0.105% | +1.190% | −0.034% |
| bodycam_bc1 | +0.420% | +0.389% | −0.056% |

Default has `partial_forward = 0`, so its mixed cycle differences and near-flat instruction counts are controls, not evidence of a benefit from low32. Fast's summed minima are **+0.652% cycles**; the median of the three paired aggregate changes is **+0.208%**. Every lowlight Fast pair regresses; crowd/bodycam pairs are mixed. Despite fewer instructions and the per-call win, this experiment does not establish a whole-encoder improvement. No causal explanation is inferred from these measurements.

All eight short, 13-frame AV1/VP9 identity cases have identical baseline/candidate stream and reconstruction hashes, and reconstruction equals decoded output. This is correctness evidence, not a speed result.

**Do not adopt `3e854b05` on this evidence.** Preserve `feature/astra-av1-low32-zero` and its artifacts unlanded; retain the original N32 runtime and dispatch pointers. No further timing or variant is part of this trial. Quant adoption (`68bc764f`) is a separate decision.

Reproduction artifacts:

- `/home/mark/nanocodec-data/work/astra-av1-forward-neon/`: baseline/reference and tiny raw counts, `final-summary.json`, `final-counts.json`, `combined-manifest.json`, `combined-checks.log`, scripts and assembly.
- `/home/mark/nanocodec-data/work/astra-encoder-dsp-whole/`: `arms-forward32-identity/results.json`, `arms-forward32-cycles-default/results.json`, `arms-forward32-cycles-fast/results.json`, `arms-binary.json` and `arms-source-manifest.json`.
- Whole binary SHA256: `07f6469de7b909817b837a1eca5f6f9be5101e2784ab68f8739029c42ed7da6d`. Profiling build: one codegen unit, fat LTO, dependency debug level 2, final link debug level 0.
