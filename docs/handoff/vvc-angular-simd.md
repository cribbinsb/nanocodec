# VVC square angular DSP

Branch `feature/vvc-angular-simd`, based on `b70f1656`.
Worktree `~/nanocodec-data/worktrees/vvc-angular-simd`;
target `~/nanocodec-data/targets/vvc-angular-simd`.
This change owns DSP/checkasm only; codec mode selection/reference preparation
and external stream gates belong to the integrating VVC branch.

## Contract

`VvcIntraMode::Angular { direction: 2..=66, luma }` uses the existing
`Dsp::vvc_intra_predict` interface. Supported square sides are 4/8/16/32.
Angular top/left slices contain at least `2*side` byte-valued samples each,
excluding the separately supplied corner. The dispatcher validates the complete
required range. Planar/DC/Horizontal/Vertical retain their existing contracts;
Angular 18/50 are exact aliases of Horizontal/Vertical for both channels.

The codec supplies availability-substituted references. It also supplies the
[1,2,1]/4-smoothed references when required for integer-slope luma directions.
The DSP does not repeat smoothing. For square blocks the reference-filter
thresholds are 24/14/2/0 for log2 side 2/3/4/5; smoothing applies when distance
from the nearest axis exceeds that threshold and the slope is integer.

## Arithmetic

`vvc_intra/angular.rs` derives angle/inverse-angle, constructs the negative
main-reference extension, replicates the final supplied main sample, and owns
the scalar pixel reference. Noninteger luma slopes select cubic or Gaussian
four-tap interpolation by the same threshold; chroma uses two-tap linear
interpolation. A Gaussian phase-zero row still filters: integer-copy applies
to globally integer slopes, not individual zero phases of a fractional slope.

Negative slopes disable PDPC. Positive slopes use the normative inverse-angle
side projection and angular scale. Cubic values are clipped before PDPC.
Horizontal modes transpose the prediction orientation; main/side preparation
is shared with scalar, while scalar and SIMD pixel arithmetic are separate.

`angular_generic.rs` uses the existing I32Lanes framework, instantiated by the
existing AVX2 four/eight-lane, NEON four-lane and WASM SIMD128 four-lane wrappers.
Arrays have bounds for the maximum 32-sample side, avoiding new heap allocation
inside the kernel. No picture pipeline, speed heuristic or codec-crate unsafe
was added. Tables/equations were checked against the existing pinned BSD VVenC
reference; attribution is in THIRD_PARTY.md.

## Checks

`check_vvc_angular.rs` covers every direction, side and luma/chroma combination:
random/extreme/ramp/constant references, scalar/SIMD equality, axis aliases,
horizontal/vertical transpose symmetry, exact-size unaligned input slices and
output guard bytes. The existing all-ISA checkasm runner includes these cases.
The integrating codec must additionally force all directions through the
external FFmpeg/VVdeC stream gates; DSP equality alone is not stream conformance.

Required `tools/ci/check.sh --quick` passes: workspace clippy/tests, host
checkasm (AVX2: 696,647 cases), layering and browser WASM smoke tests.
Host log: `~/nanocodec-data/work/h266/angular-ci.log`.
Follow-ups passed: aarch64 and wasm32-wasip1 (+simd128) all-target clippy,
direct Node SIMD128 checkasm and native Jetson NEON checkasm. Each ISA passes
696,647 cases. Jetson used isolated git archive `3d709574`, nice 19 and two jobs.
Evidence: `work/h266/angular-validation.txt` and
`angular-{cross,wasm,native-neon}.log`. The integrating branch also passes the
forced 6-stream/402-picture FFmpeg/VVdeC angular gate. No timing claim.
