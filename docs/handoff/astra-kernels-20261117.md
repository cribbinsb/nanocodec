# Astra kernel brief, 2026-11-17

Status: Task 1 landed as **3bcd6e7a0** on `variance-integration` via local
land.sh; all pre-land checks passed. Worktree:
`~/nanocodec-data/worktrees/astra-kernels-20261117`, branch
`feature/astra-kernels-20261117`. Post-merge conformance passed 81/81 (H264 33, HEVC 27, VVC 21),
including own and standard decoders. Task 2 is starting; Task 3 is optional.
The outlined-intrinsic prerequisite is present (62400d808, 2ec3255cb).

## Task 1: ordered deblock batches

HEVC and VVC short luma share `deblock/batch.rs`: independent eight-line
128-bit word tiles, two per AVX2 vector and four per AVX-512 vector. Each
four-line segment retains its own first/last endpoint decisions and beta/tC.
The normal equations match; strong outputs differ only in clipping limits:
HEVC [2,2,2] tC, VVC [3,2,1]. Tile transposes follow dav1d's BSD-2-Clause
`loopfilter16_avx512.asm`; attribution is in the module and THIRD_PARTY.md.

`short_runs.rs` groups only consecutive short tiles with pairwise disjoint
8x8 pixel footprints. Overlapping, long, narrow and four-line visits stay
ordered. VVC long filters retain the old kernels. HEVC's caller scans the
existing strength rows; independent eight-spaced vertical edges may batch.
Vertical filtering completes before horizontal filtering. VVC thresholds
come from coding metadata; delayed luma does not depend on chroma pixels.
Queues flush before direct intra-sub-partition filtering.

H.264 retains its own shared byte graph (`h264_bytes`): its decisions are
per line, its normal update uses boundary strength, and its strong equations
differ from HEVC/VVC. AVX2 combines two sixteen-line edges; AVX-512 combines
four, or uses all 32 word lanes for the widened arithmetic of a two-edge
macroblock pair. Byte decisions stay narrow. Per-edge transposes retain the
proven SSE footprint. One-edge tails retain the existing narrow graph.
Adjacent four-spaced edges depend on earlier results and never reorder.
Macroblock directions without a consecutive independent pair, and narrow
ISA tiers, avoid descriptor construction. The common macroblock API also
serves the eight-bit decoder; high-depth arithmetic is retained.

Tests compare guarded whole allocations against independent scalar edge
walks: different thresholds per segment, mixed strong/normal/rejected tiles,
exact final rows, padding, overlap fences, partial runs, and VVC long/narrow
filters. Every SIMD operation stays in an always-inlined helper beneath an
ISA entry point; the outlined-SIMD guard is mandatory.

### Validation and selected source

The selected deblock implementation is identical to 823e8bc7c, originally
based on 2ec3255cb; landing rebased it onto integration 48c9a9e2f. The later fixed-scan (e4461e7a7), cold-batch
(97b021455) and temporary same-executable dispatch probe (ee3d5c1ca) were
removed before landing. No probe environment variable remains.

- PC AVX2, AWS native AVX2/AVX-512, SDE icx/spr and SIMD128:
  2,779,677 bit-exact cases each.
- Jetson NEON: 2,934,675 cases (includes additional architecture cases).
- Strict clippy and native/WASM/Jetson outlined-intrinsic guards pass.
- Canonical preset_identity: 297/297 byte-identical, 45 frames per case,
  three public CTC sources. Only the source paths were substituted.
- After rebasing onto 48c9a9e2f: native AWS AVX2/ICL, PC AVX2, SDE
  icx/spr and SIMD128 each pass 2,778,076 cases (upstream removed
  BorderStores tests). Both outlined guards pass. New-parent identity
  remains 297/297. `merged-platforms` and `pc-merged-check.log` hold receipts.
- Landing conformance at 3bcd6e7a0: **81/81 streams** bit-exact in every
  decoder: H264 33/33, HEVC 27/27, VVC 21/21. Receipt:
  `conformance-task1.log`, 14 seconds, four nice-19 workers on the PC
  because the canonical conformance sources are private. No clips uploaded.

### ns/call

These are native quiet API comparisons, repeated single-edge calls ->
batched calls, including fresh pixels and public validation. H264 uses four
independent weak/strong edges across two macroblock directions; HEVC uses
32 lines horizontally; VVC uses four short horizontal tiles. The two sides
use the same updated arithmetic, so they isolate batching, not the entire
baseline-to-candidate change. AVX-512 is the complete ICL tier including GFNI.

| Tier | H264 weak | H264 strong | HEVC weak | HEVC strong | VVC weak | VVC strong |
|---|---:|---:|---:|---:|---:|---:|
| PC AVX2 | 105.49 -> 93.34 | 120.32 -> 103.05 | 109.36 -> 75.97 | 125.52 -> 73.58 | 92.82 -> 118.02 | 103.89 -> 115.50 |
| Zen5 AVX-512 | 71.31 -> 64.53 | 78.86 -> 67.61 | 76.72 -> 49.01 | 89.41 -> 46.76 | 73.52 -> 68.00 | 81.82 -> 66.93 |
| Jetson NEON | 269.68 -> 275.49 | 314.24 -> 318.68 | 301.62 -> 202.44 | 358.43 -> 212.76 | 276.27 -> 317.72 | 308.20 -> 327.88 |
| SIMD128 | 148.36 -> 141.84 | 169.25 -> 160.03 | 132.13 -> 104.68 | 147.72 -> 107.40 | 131.89 -> 132.13 | 140.53 -> 132.34 |

The true old-DSP H264 benchmark was also rebuilt at 2ec3255cb with only the
identical benchmark fixture added. On the same Zen5 lease, dense weak/strong
macroblocks improve 146.87 ->134.47 ns / 184.64 ->149.00 ns; independent
pairs improve 79.50 ->64.03 ns / 95.66 ->67.98 ns. This includes the shared
inactive-mask trim. The narrow VVC API losses above are retained: its caller
can still benefit from fewer dispatches. Long/narrow VVC filters retain their
old tiers; widening those is not claimed.

### Whole encode and investigation

Baseline 2ec3255cb, selected 823e8bc7c. Default fixed QP H264 43, HEVC 46,
VVC 44, 96 frames on FourPeople, KristenAndSara and Johnny 1280x720; five
rotated paired rounds and discarded warmups. All compared streams match.
Jetson: quiet core3 at 1.728GHz, user PMU cycles via jperf, median paired
ratios per clip then geometric mean. Zen5: isolated c8a.xlarge, forced ICL,
pinned child user+system CPU with the standard timing helper. Lower is better.

| Codec | Jetson cycles | Zen5 CPU time | AVX2 whole instructions (12-frame FourPeople) |
|---|---:|---:|---:|
| H264 | -0.9023% | +1.3684% | +0.0561% |
| HEVC | +0.0071% | -0.2587% | -0.1771% |
| VVC | -0.4166% | -0.5232% | -0.0492% |

No H264 x86 whole-encode gain is claimed. Two traversal alternatives did not
fix that cross-build timing loss. A 15-round **same-executable** probe then
changed only the pair dispatch: two old narrow calls vs AVX2 pairs vs
AVX-512 pairs. H264 averages were +0.0891% narrow->AVX2, +0.0309%
narrow->AVX-512 and -0.1050% AVX2->AVX-512; unchanged-codec controls moved
by similar amounts. It does not attribute the cross-build loss to wider
arithmetic. Its cause remains unresolved; there is no measured basis for a
CPU-frequency explanation. Keep the small, exact shared kernel and its
Jetson gains (the primary platform), while preserving the unfavorable x86
measurements rather than declaring a general speedup.

All measured alternatives are recorded through nceval.levers, including
losses and controls:

| Candidate | H264 instructions | HEVC instructions | VVC instructions |
|---|---:|---:|---:|
| 4054f41b5, initial HEVC/VVC | unchanged | +0.4859% | +0.0285% |
| 538fc658b, mixed thresholds | unchanged | +0.1876% | -0.0069% |
| 16ccb4739, initial H264 byte groups | +1.1894% | +0.1875% | -0.0069% |
| 889cbd151, full byte vectors / sparse tiles | +0.3232% | -0.1774% | -0.0468% |
| 18f6628cc / 823e8bc7c, selected | +0.0561% | -0.1771% | -0.0492% |
| e4461e7a7, fixed scan, rejected | +0.2186% | -0.1771% | -0.0492% |
| 97b021455, cold batch, rejected | +0.0092% | -0.1774% | -0.0493% |

Initial HEVC descriptors cost more than their kernel saved; the caller now
retains the original raster scan and combines mixed-threshold disjoint tiles.
The first H264 half-empty byte layout was slower in the microbenchmark too,
so full 32/64-byte vectors replaced it. No arbitrary alignment padding or
per-kernel relaxation of the AVX-512 feature tier was introduced.

Artifacts are under `~/nanocodec-data/work/astra-kernels-20261117`:
`remote-out/astra-kernels-20261117/platforms`, `pc-*.log`, `jetson/results`,
`zen5`, `zen5-fixed`, `zen5-cold`, `zen5-width`, and the immutable trial
binaries/profiles in `remote-out/astra-kernels-20261117/`. Four dedicated
Zen5 leases were terminated with keys/security groups deleted, $0.01 each.
The shared nc-remote build box remains managed by its coordinator.

## Task 2: Jetson NEON pass

Starting after Task 1 landing, report and 81/81 conformance. The board is reachable
and has neither perf nor Valgrind. Use documented jperf.py hardware counters
and pcsample.py sampling under jetson-timed.sh on public CTC sources.
The complete checkasm benchmark must compare NEON and scalar for every
kernel. Build under the existing board lock at -j4, inner MemoryMax=7G
(the board has 7.4GiB physical RAM), outer MemoryMax=10G, nice 19.
