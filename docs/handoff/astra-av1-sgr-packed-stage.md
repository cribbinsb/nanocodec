# AV1 packed SGR stage: bounded trial

2026-11-13. The prototype improved the isolated stage but missed the
predeclared 20% target. It was not integrated. This is a target miss, not a
regression; the preceding restoration improvement landed independently.

| Stage | Current median ns/call | Packed median | Change |
| --- | ---: | ---: | ---: |
| SGR3 | 12,470 | 11,668 | −6.43% |
| Mixed | 18,889 | 15,749 | −16.62% |
| SGR5 guard | 10,395 | 9,696 | −6.72% |

## Scope and protocol

The trial covers the combined neighbor and projection stage over 256×64
samples. Following dav1d 1.5.4's schedule, it stores the complement in the
low 12 bits and biased mean above it, caches 222/343/565 row terms, limits
packed partials to total weight 16, and splits the fields before combining
larger sums. Projection and output packing are fused with the neighbor
calculation.

**Producer cost is excluded:** legal A/B statistics and packed words are
generated before timing. The measurement includes cached row preparation
and fused output, but excludes box statistics, producer packing, source
gathering and the full stripe driver. The existing full-stripe implementation
was untouched. No full-stripe or whole-decoder gain is claimed.

Both arms are in one standalone Rust binary, built with optimization level 3
and one codegen unit, without Cargo or LTO. Baseline AVX2 lane implementations
and generic `around`, `on`, `between` and `blend` functions were mechanically
extracted from production union `5f444e2f`; direct non-inlined wrappers preserve
the row-kernel boundaries.

The authoritative confirmation used `tools/dev/host-timed.sh`, reserved core
14, five rounds with baseline/candidate order reversed on alternate rounds,
and 20,000 calls per arm. The timing lock was held for eight seconds. Values
above are elapsed nanoseconds, not hardware cycle counts.

An initial attempt to pin core 14 outside `timing.slice` failed. Subsequent
uncontrolled runs had large timing spread and were discarded. Only the
reserved-core confirmation informs this verdict; no additional variants or
builds followed the target miss.

## Exactness

All 432 fixtures matched both the extracted production AVX2 stages and
independent scalar neighbor/projection equations. Coverage includes all 16
SGR sets, flat/ramp/noise sample patterns, 1×1, 31×17 and 256×64 geometries,
and three projection-weight pairs including both legal extrema. Statistics
come from 8-bit sample neighborhoods with normative factor and mean rounding.

No direct dav1d full-stripe comparison was run for this prototype after the
isolated-stage screen failed. The previous production union's full-stripe
oracle results do not substitute for that missing check. No production
integration or CLI build was attempted.

This bounded result does not invalidate the packed-field proof or rule out
a different implementation of dav1d's schedule. It does not meet the agreed
screen for advancing this prototype.

## Retained evidence

`~/nanocodec-data/work/astra-av1-sgr-packed-stage/` contains:

- `main.rs` and `av1_restoration/`: prototype, scalar equations and extracted
  production modules;
- `controlled.log` and `summary.json`: authoritative confirmation;
- `result.log` and `pinned.log`: discarded uncontrolled runs, retained to make
  the protocol correction explicit.

The preceding source/assembly audit and mathematical bounds are in
`~/nanocodec-data/work/astra-av1-sgr-recip/PACKED-LAYOUT-AUDIT.md`.
