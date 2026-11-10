# VVC decoder refinement SIMD

The shared DSP instance now dispatches DMVR bilinear interpolation/search,
BDOF and PROF to AVX2, NEON or SIMD128 kernels. Public Dsp signatures are
unchanged; the decoder continues to own motion scheduling and reference
preparation. Scalar implementations remain independent arithmetic references.
DMVR's search order, biased center, threshold and fractional decisions use
one shared control function with scalar/vector SAD implementations.

Bilinear interpolation uses existing I16 lane pair multiply-adds; its largest
vertical intermediate is 16,328. Search SAD widens before subtracting, keeping
exact agreement even for arbitrary signed i16 inputs. PROF and BDOF use I32
lane arithmetic, preserving signed shifts, correction clipping and output
saturation. BDOF keeps its bounded 18×18 scratch on the stack and forms
horizontal/vertical gradients in separate arrays. Six-column BDOF flow sums
use four vector lanes plus a two-column scalar tail; no loads cross the
validated padded region. Integer-border gradients are computed before the
sample and gradient borders are extended for flow sums.

Checkasm adds 12,196 cases per ISA: all 256 bilinear phase pairs across eleven
sizes (including empty bilinear outputs permitted by the existing API) and four patterns, DMVR thresholds/full-range inputs/all integer search
positions, all 16 BDOF rectangle shapes with signed extremes and guarded
outputs, and PROF correction/saturation cases. Existing captured VVdeC BDOF,
DMVR and PROF fixtures now run on every supported ISA instead of only the
best detected ISA.

Host validation passed (2026-11-10): scoped nc-dsp/nc-checkasm all-target
clippy with `-D warnings`; all three captured VVdeC fixture groups on scalar
and AVX2; gate-profile checkasm with 1,083,948 AVX2 comparisons, including
12,196 new refinement cases. Six frozen own streams and both official
three-picture prefixes below remain hash-exact. Combined production source `8707a169` additionally passes all nine official
streams (313 pictures) and 1,159,912 checkasm cases on each of AVX2, native
NEON and Node SIMD128. Captured reference and primary-transform fixtures pass
on all three; aarch64/WASM all-target clippy is clean. The larger combined
case total also includes the in-place chroma and intervening H.264 tests.
See [combined evidence](vvc-decoder-conformance.md#combined-decoder-performance-validation-2026-11-10)
for the host counts and cross logs.

## Host instruction evidence

Whole-process Callgrind counts against exact baseline `876d2bd7`, with output
streamed through MD5 checks. The candidate here includes only these shared
refinement kernels, not the separately developed decoder scratch, transform
basis hoist or deblocking-controller changes.

| Three-picture official prefix | Baseline | Candidate | Change |
| --- | ---: | ---: | ---: |
| 8b420_A_2 | 2,218,261,707 | 2,211,012,505 | -0.32680% |
| 8b400_B_2 | 10,382,133,658 | 10,307,926,772 | -0.71476% |

The small whole-decode changes reflect these prefixes' cost distribution.
Inclusive counts for the same public Dsp entrypoints isolate the refinement
operations (including their validation, dispatch and called functions):

| Entrypoint | A3 baseline → candidate | B3 baseline → candidate |
| --- | ---: | ---: |
| vvc_bdof | 8,185,346 → 4,585,445 (-43.98%) | 30,471,081 → 17,340,523 (-43.09%) |
| vvc_dmvr | 6,381,426 → 3,811,057 (-40.28%) | 43,673,708 → 26,471,089 (-39.39%) |
| vvc_prof_refine | 815,616 → 271,872 (-66.67%) | 53,808,000 → 17,936,000 (-66.67%) |

The baseline bilinear path was inlined, so no isolated bilinear reduction is
claimed. These are instruction counts, not timing or broader stream claims.
A3 MD5 is `08473f0cd2770585be70f16b5894d3aa`; B3 MD5 is
`3fa81b1903fabb4ee13cf3dcd076cc66`.

Records: `/home/mark/nanocodec-data/work/vvc-refinement-simd/host-check.log`,
`compare.json`, `compare.log`, and baseline/candidate `.callgrind` plus
`.annotated.txt` profiles. The baseline executable is
`work/vvc-dec-conformance/nanocodec-scratch-baseline`, SHA256
`baf174494662254c99dca57bc3b4cc8b1d61863141756d44b310184fdabbb573`.
The candidate executable is `targets/vvc-refinement-simd/release/nanocodec`,
SHA256 `10a3ee29f3475e0934fdc08ef5e229aa03defd2d4054d46931f8c7774482a391`.

Separate follow-up: high-precision HEVC/VVC MC in mc/precision.rs remains
scalar and allocates a horizontal buffer. mc/generic.rs already has a rolling
separable filter with a configurable output stage, but reusing it requires
preserving unrounded shift-six signed output semantics and arbitrary-width
tails rather than taking AV1's rounded/saturating compound output unchanged.

## Combined cross-platform gate (2026-11-10)

Frozen combined code `8707a169` includes these kernels, bounded decoder
scratch, the inverse-primary basis lookup hoist, and the deblocking changes,
on integration `283d0f45`. All-target clippy with `-D warnings` passed for
nc-dsp, nc-vvc and nc-checkasm on aarch64 and wasm32-wasip1; native aarch64
clippy passed as well. Node WASI (+simd128) and native Jetson NEON each passed:

- All three captured BDOF/DMVR/PROF fixture groups (scalar and supported ISA).
- Independent primary-transform bases/scaling/clipping/zero-out fixtures.
- 1,159,912 full checkasm comparisons, matching the coordinator's combined
  AVX2 run. This newer total includes other integrated checkasm additions;
  the earlier 1,083,948 total belongs to the isolated refinement candidate.

No changes were needed during the combined cross checks. Local records are
`/home/mark/nanocodec-data/work/vvc-refinement-cross/cross-check.log` and
`native-check.log`. Native source is isolated at
`~/nanocodec-data/work/vvc-refinement-cross-8707a169/source`, with target
`~/nanocodec-data/targets/vvc-refinement-cross-8707a169`. The release CLI is
built once with ordinary release flags for the separate native decoded-hash
and instruction comparison; that comparison is recorded by the coordinator
and deblocking agent, not inferred from these kernel checks.

Combined native CLI: `~/nanocodec-data/targets/vvc-refinement-cross-8707a169/release/nanocodec`,
SHA256 `570e796fd7b43cce4a25b8a59b984d6cf89b3f09f2466fa5d5f3d311e1e538e9`.
The native build completed successfully with ordinary release flags and was
handed to the deblocking agent for the coordinated measurement phase.
