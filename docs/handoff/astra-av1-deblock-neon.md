# AV1 deblock NEON reference baseline — 2026-11-14

No runtime candidate. Base c76c8a2a production modules copied unchanged into a standalone Rust probe. Jetson core3, exclusive timing lock. Exactness PASS6,480 whole-plane scalar/ours/libaom/dav1d comparisons: both directions; taps4/6/8/14; lines4/8/16/32/64; six blocked/HEV/flat/inner-flat/mixed/textured patterns; levels8/32/63 and sharpness0/3/7. Geometry padded and32-byte aligned; surrounding storage/inactive lanes checked. No border-fallback claim.

Five serial alternating rounds over96 shapes: both directions, taps4/6/8/14, lines4/8/16/64, blocked/flat/mixed. Matched two-call startup subtracted from20,002 calls. Each call resets an identical minimal padded rectangle to prevent filtering convergence. All table cycles INCLUDE reset; reset-only shown separately. Median round max–min spread across shape/implementation pairs1.43%, worst33.47%; baseline prioritization, not a confidence claim.

## Reference contracts

libaom3.15.3 exports single4-line, dual8-line and quad16-line NEON edge calls; the probe uses the matching public entry and repeats quad for64lines. dav1d1.5.4 exports masked superblock C ABI functions, not its internal raw assembly kernels. Its h entry is a geometric vertical edge; v is horizontal. Probe uses y for4/8/14, uv for6, equivalent legal level/sharpness and active masks. dav1d processes16-lane chunks even for4/8active lines; numbers include mask/level selection and inactive-lane overhead. They are wrapper-inclusive, not bare-inner-kernel ratios.

## Selected14-tap measurements

Median cycles per call; divide by lines/4 for a four-line segment. v=vertical,h=horizontal; pattern0=blocked,2=fullyflat,4=mixed blocked/HEV/flat/inner-flat.

| Direction | Lines | Pattern | Ours | libaom | dav1d | Reset | Ours/aom | Ours/dav1d |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| v | 4 | 0 | 135.6 | 133.0 | 164.4 | 84.8 | 1.019 | 0.825 |
| v | 4 | 2 | 311.8 | 169.5 | 312.9 | 85.8 | 1.840 | 0.996 |
| v | 4 | 4 | 324.9 | 205.6 | 374.4 | 84.6 | 1.580 | 0.868 |
| v | 16 | 0 | 140.0 | 304.3 | 164.1 | 84.3 | 0.460 | 0.853 |
| v | 16 | 2 | 493.4 | 441.8 | 311.5 | 84.5 | 1.117 | 1.584 |
| v | 16 | 4 | 500.7 | 587.2 | 386.6 | 84.1 | 0.853 | 1.295 |
| v | 64 | 0 | 509.2 | 1124.0 | 627.7 | 316.5 | 0.453 | 0.811 |
| v | 64 | 2 | 1963.1 | 1765.4 | 1229.3 | 319.8 | 1.112 | 1.597 |
| v | 64 | 4 | 1962.3 | 2358.8 | 1474.7 | 316.0 | 0.832 | 1.331 |
| h | 4 | 0 | 125.9 | 118.4 | 121.0 | 83.2 | 1.064 | 1.040 |
| h | 4 | 2 | 270.0 | 151.0 | 218.6 | 83.2 | 1.788 | 1.235 |
| h | 4 | 4 | 271.1 | 189.6 | 282.6 | 83.7 | 1.429 | 0.959 |
| h | 16 | 0 | 109.2 | 209.5 | 120.9 | 83.5 | 0.521 | 0.903 |
| h | 16 | 2 | 367.6 | 383.0 | 218.5 | 83.9 | 0.960 | 1.682 |
| h | 16 | 4 | 367.2 | 535.0 | 281.7 | 83.2 | 0.686 | 1.303 |
| h | 64 | 0 | 186.2 | 578.6 | 223.9 | 98.0 | 0.322 | 0.831 |
| h | 64 | 2 | 1240.6 | 1295.1 | 634.2 | 98.3 | 0.958 | 1.956 |
| h | 64 | 4 | 1240.5 | 1905.6 | 883.6 | 97.7 | 0.651 | 1.404 |

## Source-backed lead and limits

The strongest measured long-edge gap is fully flat14 versus dav1d. `av1_packed.rs` currently executes narrow filtering, then smooth8, then smooth14 overwrites eligible outputs. dav1d `src/arm/64/loopfilter.S` lines120–140 partitions masks into narrow, flat8-only and flat14, then skips absent classes (lines140,187,241–243). This can avoid work on fully flat segments while preserving mixed-lane semantics. Separately, libaom specializes four-line p/q packing whereas our vertical implementation uses generic8x8 transpose/active masking. Neither lead is implemented; candidate work is parked until priority1 subpel whole results.

Profile totals assign about3% of Default encoder cycles to av1_edge. They do NOT establish vertical/horizontal, tap or run-length frequencies. Existing captured AV1 run traces are decoder traces and cannot supply encoder weights. These are dominant measured synthetic shapes, not a demonstrated dominant aggregate encoder direction. This missing histogram limits whole-gain prediction.

Any subsequent candidate keeps signatures and exact outputs. Coordinator requires >=0.5% whole-encoder gain over the three chart clips after one attempt; smaller gains are shelved.

Artifacts: `/home/mark/nanocodec-data/work/astra-av1-deblock-reference/` contains preparation/extraction script, `probe/main.rs`, production source hashes, `exact.log`, `baseline.log`, `baseline.json` with all raw rounds/minima/medians, `measure.py`, and `reference-binary.sha256`. Executable SHA256: `1b0b0ad180b7ef1a69066b6c523166a56dd5924f68dfc8919716411fa1cc2ff6`. libaom archive: `cda366eae52e21d64bdeccabe6653652293b7df465a2f8021357181fcadc507a`. dav1d archive: `ca3b378a6f7e29a6af16a3c9953db6d7f17b0601b49e53c08a3f6eec4ec6be94`.
