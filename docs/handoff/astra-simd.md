# Astra SIMD work

Private branch/worktree: `astra-simd`, based initially on `1c65dfa`.
Plan: `/home/mark/nanocodec-data/astra-donkeywork.md`. Section B remains deferred
until coordinator confirmation. Scalar references and tolerances are unchanged.
Evidence directory: `~/nanocodec-data/work/astra-simd` on host and Jetson.

## A1 — AV1 inverse 16x16, NEON (landed `18459ea`)

The existing eight-lane inverse driver now supports 16x16, including its
16-element coefficient stride and independent L1 guards for both passes.
The outward-rounded Q40 interval proof gives L1 23277, safely above the
existing guard of 23000. Above the guard, the clamped 32-bit graph is retained.
Checkasm adds explicit guard-adjacent, large coefficient and input-clamp cases.

Jetson core 3, `nc-checkasm --bench`: 944.94 → 502.67 ns/call.
NEON checkasm: 275820 cases pass. Twelve 30-frame encodes cover H.264/HEVC
QP 42/47 and AV1 qindex 220/245 on crowd_mot17_09_360p/bodycam_airport_360p.
Before/after stream and reconstruction hashes are identical. Own-decoder gates
run on ARM; standard-decoder gates run on the host against the ARM reconstruction
frame hashes because the Jetson ffmpeg lacks the harness's `-fps_mode` option.
All 12 streams pass both host standard decoders. AArch64 and SIMD128
workspace clippy pass with warnings denied; Node SIMD128 checkasm passes
275820 cases. Host checks run in the landing gate.

## External implementation review

- Local libaom v3.15.3: `av1/common/arm/av1_inv_txfm_neon.c` (`idct16_neon`)
  and `av1/encoder/arm/av1_fwd_txfm2d_neon.c` (`fdct8x8_neon`). Both use
  eight 16-bit lanes and widening multiply/accumulate rotations. The inverse
  uses saturating butterflies; the guarded existing nanocodec driver can use
  non-saturating arithmetic and equal-weight pre-adds inside its proved envelope.
- dav1d `src/arm/64/itx.S`, reviewed from
  https://raw.githubusercontent.com/videolan/dav1d/master/src/arm/64/itx.S
  (snapshot in the evidence directory): `idct_16` uses widening multiply/add
  pairs, rounding narrows and saturating adds/subtracts. Its explicit register
  schedule is useful for checking generated assembly; no assembly was copied.
- A3 already has a documented rejected explicit implementation: scalar
  auto-vectorisation previously measured 12.5 ns vs explicit SIMD128 16.3 ns.
  A new implementation must beat the selected scalar baseline.

## A2 — AV1 forward 8x8, NEON

The existing narrow arithmetic now drives both eight-point passes entirely in
registers. The intermediate transpose stays in registers too. Q40 intervals
prove column inputs <= 1020 and row inputs <= 2886 against a per-node and
pre-add amplitude limit of 4095, eliminating the row L1 guard for this size.
Jetson core 3: 109.16 → 77.30 ns/call (29.2% reduction).
NEON and Node SIMD128 checkasm pass 275820 cases, including full-range residuals.
AArch64/WASM workspace clippy passes with warnings denied. The same 12 ARM
streams/reconstructions are identical to A1 and pass both standard decoders.
Evidence: `arm-a2.log`, `a2-proof.log`, `a2-cross-check.log`, `identity-a2/`.
The identity snapshots isolate DSP changes on the initial encoder base; the
landing script separately tests the rebased integration commit.
