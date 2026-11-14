# NEON variance and SAD reference baseline — 2026-11-14

Current source c76c8a2a, including landed paired-W8 variance. No tested variance, single SAD, or four-candidate SAD case exceeds the queue's 1.2× reference-gap threshold. The native SVT hierarchical search comparison also favors the current kernel. No runtime candidate or whole-encoder build is justified by these measurements.

## Priority and coverage

Jetson sampled cycle shares, Default lowlight / Default crowd / Fast crowd: variance W64 2.61/2.37/2.88%, W32 2.01/2.12/3.65%, W16 1.04/1.41/1.43%, W8 .53/.56/.01%; SAD quadrant row 1.24/1.19/1.92%; grid-best x4 even rows .61/1.31/1.97%; scan16 even rows .41/.88/1.54%; SAD64 .52/.49/.71%. These are 150-frame sampling profiles, not dynamic call counts.

Separate 60-frame HOST Callgrind crowd width counts (Default/Fast): W4 25,376/25,340; W8 659,850/19,770; W16 635,166/465,811; W32 199,344/163,350; W64 50,891/30,564. These are not Jetson counts. Dynamic heights are unavailable; half-height/double-stride callers make rectangles important. No invented height weights or whole-speed prediction is used. Source artifacts and profile extraction are in work/astra-encoder-pixel.

## Method

Tiny source extraction preserves current Rust kernel bodies and UDOT helper. Generic AArch64 rustc -O, panic=abort, codegen-units=1; direct static references from existing libaom-v3.15.3 and SVT-AV1-v4.3.0 archives. Raw callbacks exclude public dispatch/validation on both sides. Callback selection is black-boxed once outside the loop. Variance receives the same final SSE-minus-squared-sum normalization as references; scalar oracles also check raw SSE and signed sum.

Three alternating C/2C rounds, median counter slopes, Jetson exclusive timing lock on core 3. Setup and output checks are outside the loop. Packed and image stride, deterministic random and extreme blocks. Baseline sweep covers 104 fixtures; all 352 reference comparisons pass. These measurements characterize per-call kernels, not encoder speed. Existing archive versions/hashes are pinned, not asserted pristine upstream.

## Ordinary kernels

Cycles per call, image stride 1280, random pixels. Best exported NEON/dotprod arm per reference library; SVT ordinary SAD has no separate dotprod export in this archive.

| Kernel | Shape | Current | libaom | SVT | Current/libaom | Current/SVT |
|---|---:|---:|---:|---:|---:|---:|
| var | 16×8 | 37.16 | 38.39 | 37.81 | 0.968 | 0.983 |
| var | 16×16 | 58.82 | 68.25 | 67.16 | 0.862 | 0.876 |
| var | 16×32 | 101.24 | 92.96 | 93.23 | 1.089 | 1.086 |
| var | 32×16 | 97.24 | 163.64 | 155.89 | 0.594 | 0.624 |
| var | 32×32 | 162.73 | 162.54 | 163.41 | 1.001 | 0.996 |
| var | 32×64 | 331.64 | 316.53 | 319.10 | 1.048 | 1.039 |
| var | 64×32 | 289.75 | 296.60 | 295.36 | 0.977 | 0.981 |
| var | 64×64 | 552.75 | 552.46 | 554.22 | 1.001 | 0.997 |
| var | 8×8 | 33.06 | 30.83 | 29.94 | 1.072 | 1.104 |
| var | 8×16 | 47.24 | 53.30 | 53.25 | 0.886 | 0.887 |
| sad4 | 16×8 | 64.54 | 65.77 | 73.08 | 0.981 | 0.883 |
| sad4 | 16×16 | 99.27 | 103.41 | 122.32 | 0.960 | 0.812 |
| sad4 | 16×32 | 170.89 | 174.54 | 210.02 | 0.979 | 0.814 |
| sad4 | 32×16 | 170.73 | 179.07 | 189.46 | 0.953 | 0.901 |
| sad4 | 32×32 | 311.14 | 324.48 | 352.03 | 0.959 | 0.884 |
| sad4 | 32×64 | 614.62 | 629.16 | 658.31 | 0.977 | 0.934 |
| sad4 | 64×32 | 558.14 | 600.23 | 611.81 | 0.930 | 0.912 |
| sad4 | 64×64 | 1153.85 | 1171.85 | 1203.51 | 0.985 | 0.959 |
| sad | 16×8 | 34.53 | 32.01 | 32.54 | 1.079 | 1.061 |
| sad | 16×16 | 48.55 | 45.35 | 45.10 | 1.070 | 1.077 |
| sad | 16×32 | 78.37 | 77.17 | 77.90 | 1.016 | 1.006 |
| sad | 32×16 | 79.74 | 80.65 | 82.42 | 0.989 | 0.967 |
| sad | 32×32 | 141.89 | 137.11 | 139.66 | 1.035 | 1.016 |
| sad | 32×64 | 289.18 | 271.56 | 275.17 | 1.065 | 1.051 |
| sad | 64×32 | 278.45 | 251.96 | 257.97 | 1.105 | 1.079 |
| sad | 64×64 | 499.03 | 506.18 | 501.60 | 0.986 | 0.995 |

Across both strides/patterns, worst current/reference ratios are variance 1.091× libaom and 1.136× SVT; SAD 1.105× and 1.091×; SAD x4 .985× and .959×. The previously rejected wide vector-reduction trial was not repeated.

## Native hierarchical search

Eight horizontal candidates for a 64×64 source, all 85 best SADs and tags checked against scalar. Current runs two actual sad_grid_best_x4 calls. SVT uses svt_ext_all_sad_calculation_8x8_16x16_neon or neon_dotprod followed by svt_ext_eight_sad_calculation_32x32_64x64_neon. Morton-order normalization is outside timing. Both fresh and persistent best arrays are tested; ties use strict less-than. All-visible mask only, not padded edge masks.

No matching fused libaom API was found: its column is explicitly a composition of native x4 SAD calls plus the same hierarchy/min update, not a native fused search. The small libaom x4 exports have no dotprod variant. Sixteen fixtures across stride 80/1280, random/extreme and row-step 1/2 pass all output/tag checks.

| Stride1280 random | Current | libaom composed | SVT NEON | SVT dotprod |
|---|---:|---:|---:|---:|
| even, persistent | 2193.08 | 4694.34 | 2525.71 | 2518.83 |
| even, fresh | 2195.39 | 4773.56 | 2591.08 | 2562.68 |
| all, persistent | 3169.99 | 6261.44 | 3803.04 | 4557.83 |
| all, fresh | 3228.19 | 6291.40 | 3879.24 | 4582.32 |

## Scan and quadrant-row output contracts

Actual sad_scan_16x16_even_rows produces 17/33/65 positions. References compose 16×8 x4 calls at doubled stride plus a native single-SAD tail. Actual sad_quads_8x8_row produces four 4×4 SADs per 8×8 block; references compose four native 4×4 calls. These are equivalent-output compositions, not matching fused reference APIs. All arrays pass scalar checks. There are 24 records (22 distinct fixtures because the 160-block packed stride already equals 1280).

| Stride1280 random | Current | libaom best | SVT |
|---|---:|---:|---:|
| scan 17 | 166.83 | 227.40 | 251.68 |
| scan 33 | 303.27 | 424.92 | 485.68 |
| scan 65 | 583.27 | 831.08 | 939.47 |
| quad 8 | 78.68 | 310.84 | 285.81 |
| quad 40 | 340.76 | 1432.72 | 1386.07 |
| quad 160 | 1332.57 | 5637.84 | 5448.33 |

## Reproduction and disposition

All artifacts reside in work/astra-neon-diff-reference: extract.py, kernels.rs, probe.rs, reference.c, build.sh, measure.py; grid-* and batch-* hold the actual batched contracts. Raw counts and summarized instruction/cycle slopes are counts.json/summary.json and matching grid-/batch- files. Build and measurement logs are retained. The three timing sweeps held the lock for approximately 16, 4 and 4 seconds. No Cargo build, CLI build, runtime edit or whole-encoder speed claim.

Reference archives under anchors/aarch64/lib: libaom.a SHA256 cda366eae52e21d64bdeccabe6653652293b7df465a2f8021357181fcadc507a; libSvtAv1Enc.a SHA256 7dbff48ef06c3264ef445493af55a9022563ccbf768fd8651334eacb20542979. Original probe SHA256 23f676bb7c5f49eb22d938e09ab92632037a42e6878b7a31460aa35ac5fc2d1d.

Close variance/SAD baseline investigation without an optimization trial. Subpel is measured independently by the other agent and has genuine reference gaps; its result must not be attributed to this task.
