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

This draft has not yet been built or validated. The coordinator owns the
shared heavy-job slot. No performance claim is made. Validation must include
native AVX2, executed SIMD128, native or cross-checked NEON, the captured
fixtures and the parent’s full nine-stream VVC conformance gate.

Separate follow-up: high-precision HEVC/VVC MC in mc/precision.rs remains
scalar and allocates a horizontal buffer. mc/generic.rs already has a rolling
separable filter with a configurable output stage, but reusing it requires
preserving unrounded shift-six signed output semantics and arbitrary-width
tails rather than taking AV1's rounded/saturating compound output unchanged.
