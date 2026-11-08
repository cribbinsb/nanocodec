# AV2 motion decision diagnostic

2026-11-08, final AVM v1.0.0 native subset. Production motion remains opt-in.

## Observed cause

The search minimizes **prediction luma SSE + approximate motion bits × lambda**.
It does not price quantized residual coefficients or measure reconstruction error.
Bilinear subpixel prediction can reduce prediction energy while spreading a sparse
residual into more nonzero coefficients. Lossless coding makes the mismatch
especially clear: every candidate reconstructs exactly, so prediction SSE has no
place in the final objective; encoded bits should determine the winner.

A bounded native diagnostic compares the same source and reconstructed reference
at three quantizers and three synthetic patterns. It includes the production
search module directly, avoiding a copied search algorithm. Integer means current
one-pixel diamond search without subpixel refinement, not the historical two-pixel
search used for the earliest conformance checkpoint.

| Pattern / q | Path | Luma prediction SSE | Chroma prediction SSE | Reconstruction SSE | Coefficient bytes |
|---|---|---:|---:|---:|---:|
| stress / 0 | integer | 4,153,928 | 4,789,000 | 0 | 3,178 |
| stress / 0 | subpixel | 3,265,024 | 4,663,200 | 0 | 4,126 |
| stress / 100 | integer | 4,174,377 | 4,806,958 | 50,714 | 2,031 |
| stress / 100 | subpixel | 3,287,083 | 4,721,628 | 53,111 | 2,330 |
| translated texture / 0 | integer | 3,231,350 | 17,000,220 | 0 | 4,515 |
| translated texture / 0 | subpixel | 2,924,720 | 16,887,272 | 0 | 4,953 |

Coefficient bytes are actual native arithmetic-coded coefficients, but each
8×8 block uses a fresh coder and controlled initial neighbor contexts. They
include termination overhead and are **diagnostic measurements, not complete
stream sizes**. Motion bytes are recorded separately. The actual complete-stream
125-frame gate previously demonstrated a size regression too; it is not necessary
to repeat external conformance merely to inspect these native decisions.

Chroma omission can additionally favor a vector that hurts U/V. It does not
explain the stress result above, where both prediction SSEs fall. The primary
problem is selecting on prediction energy instead of coded rate/distortion.

## Lambda units

`quantizer_step_q3(q) / 8` is the dequantized coefficient step. The current 4×4
DCT scales an orthonormal transform by approximately eight: a constant-one block
has DC coefficient 32 rather than orthonormal DC 4. Consequently dividing
coefficient-step squared by 64 is a defensible conversion to pixel-domain SSE
units, not evidence of an accidental 64× underweighting.

Current motion lambda is effectively **1 × pixel-step²**, floored to one. Existing
AV1 explicitly normalizes its quantizer step and defaults to a tunable
`lambda_per_step_squared=0.135`; HEVC distinguishes SSE lambda from square-root
lambda for SATD mode screening. Neither supports blindly multiplying AV2's
current lambda to fix missing coefficient costs. At lossless qindex zero, use
rate alone rather than extrapolating a lossy quantizer model.

## Bounded remedy to implement after checkpoint

1. Retain three finalists: GLOBAL zero vector, integer-search winner, subpixel
   winner. Deduplicate identical vectors. Keep spatial predictor seeding and
   early termination; do not transform every diamond candidate.
2. For each finalist, predict six 4×4 transform blocks, quantize once and compute
   reconstructed Y/U/V SSE. Price actual coefficient syntax with current block
   contexts and motion syntax, including skip and transform partition effects.
3. Use `D_y + chroma_weight * D_uv + lambda * R` for lossy coding; use `R` only
   for lossless. Expose normalized lambda scale and chroma weight as tunable
   constants. Start with fixed-CDF syntax cost rather than an arbitrary nonzero
   count or raw prediction-energy estimate.
4. Retain the selected prediction, coefficients and reconstruction scratch for
   final emission. Avoid repeating selected transforms, interpolation or inverse
   transforms. Fixed frame CDFs make candidate pricing independent of adaptive
   entropy-state cloning; coefficient spatial contexts still must match reality.
5. Compare finalist diagnostics first; adopt only after the existing combined
   two-family forward gate and meaningful byte/distortion checks. Record the
   small extra CPU cost rather than claiming a free compression gain.

## Reproduction

```sh
CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR=~/nanocodec-data/targets/vp9-av2-sequence \
  cargo run -p nc-av2 --example motion_rd
```

The example processes 64×64 source/reference pairs entirely in memory and prints
27 CSV rows. Patterns are stress texture, translated texture and static gradient;
quantizers are 0, 100 and 200. It is a diagnostic, not a broad quality benchmark.
Strict clippy passes for this example. No production search behavior was changed
for this investigation.
