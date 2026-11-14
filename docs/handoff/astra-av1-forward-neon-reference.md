# NEON forward DCT reference comparison — 2026-11-13

The existing nc-dsp NEON forward transforms have no measured >1.3× gap against either libaom or SVT-AV1. No reference port is warranted by this baseline. This measures complete transform calls on the Jetson Cortex-A78, not whole-encoder speed.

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

Selective zero-fill was measured separately on the actual low-frequency entry points. Both binaries pass 36 scalar fixtures with exact kept square, zero region and output canaries (16/32/64, six input patterns, two strides). The isolated change zeroes the right-hand tail of each retained line and all remaining lines, avoiding stores that the transform immediately overwrites. N16 is mixed (median +0.32% cycles); N64 is mixed (median −0.18%); neither warrants adoption. N32 wins all 12 fixtures: median −3.49%, range −1.11% to −6.43%. Packed-stride random±255 is 2228.6→2146.0 cycles (−3.70%); DC fallback 2510.2→2434.9 (−3.00%). Per-call instructions fall about 2%. This supports a narrowly N32-only candidate, pending production checks and whole-encoder validation; it is not an encoder speed claim. No full CLI was built for these probes.

Artifacts: `/home/mark/nanocodec-data/work/astra-av1-forward-neon/` (`summary.json`, `counts.json`, `trial-summary.json`, `BASELINE.md`, extraction/build scripts, oracle logs and assembly). No runtime source has been changed or adopted.
