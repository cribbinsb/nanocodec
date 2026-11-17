# Astra kernel brief, 2026-11-17

Status: Task 1 landed as **3bcd6e7a0** on `variance-integration` via local
land.sh; all pre-land checks passed. Worktree:
`~/nanocodec-data/worktrees/astra-kernels-20261117`, branch
`feature/astra-kernels-20261117`. Post-merge conformance passed 81/81 (H264 33, HEVC 27, VVC 21),
including own and standard decoders. Task 2 landed as **1a71a6de2**; final merged conformance passed
**539/539** in every decoder. Both required tasks are complete.
Optional Task 3 was not attempted.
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

Profiles and the full scalar/NEON benchmark are complete at the Task 1
landing (runtime 3bcd6e7a0; documentation receipt 87ee4bd29). All twelve
Default/Fast points were profiled on three public CTC clips. The 325-kernel,
1,106-case table and per-case CSV are in encode-kernel-sharing.md. Sampling
is coarse (333–1301 samples per point), so self shares rank priorities;
separate uninstrumented hardware counters measure changes.

Selected runtime 3179d1c66, artifact revision 255a54a64 (rustdoc-only
followup; landed as **1a71a6de2**):

1. AV1 single-edge NEON calls reuse the existing sixteen-byte-line graph
   (`lpf_bytes/neon_wide`, shared AV1/VP9 tile IO), instead of always looping
   over eight-line groups. Short tails retain the original kernel. No new
   filter arithmetic, edge ordering or tier removal. The family already
   has wide run APIs on other tiers. The selected entry serves the AV1
   encoder's merged edge runs; its sampled self share is 5.1% Default,
   7.4% Fast. Existing adapter attribution: dav1d's BSD-2 ARM loopfilter
   and transpose layout.
2. Shared `diff::sse_8x8_row` uses byte dot products when NEON dotprod is
   detected. Each sixteen-byte row holds two independent cells; UDOT's
   four sums reduce in pairs after all eight rows. A final odd cell packs
   two exact eight-byte rows per vector. The old ordinary-NEON kernel
   remains for CPUs without dotprod. All six codecs use the family.
   Source/reference: libaom 3.15.3 sse_neon_dotprod.c, BSD-2 + AOM patent
   licence, with module and THIRD_PARTY attribution. Samples stay bytes;
   64*255^2 < 2^22 requires u32 accumulators. Guarded tests add empty,
   odd/even, exact final-row, unaligned, independent-stride and output
   canary cases against the scalar reference.

Baseline NEON: SSE one cell 13.08 ns (scalar 36.58). AV1 direct horizontal
4-tap edges including fresh pixels: sixteen lines 305.43 ns, sixty-four
lines 384.73 ns; fourteen-tap flat sixty-four lines and other patterns are
in task2-profile/bench-neon.log. Native candidate checkasm passes **2,933,167 cases** including the new
guards, with zero outlined calls in checkasm and CLI. Matched ARM
`preset_identity` is **297/297 identical** (45 frames, four workers).
Receipts: task2-check and task2-arm-check.log. Completed kernel timings and whole-cycle results are recorded below.

The unselected narrow-statistics prototype remains outside the
repository, under work/astra-kernels-20261117/ideas. Four-wide block sums
are slower than scalar in the full pass, but the two higher-priority
families above are measured first. Other scalar/underfilled/slower cases
are retained in the audit; no claim that every candidate is fixed.

Cross builds run through nc-remote at -j4, nice19, MemoryMax=10G. Baseline
and candidate use the same Rust 1.99.1 revision and cross linker. The first
link stopped because the cross-toolchain lacked libc development startup
objects; libc6-dev-arm64-cross was installed and the ordinary Cargo build
retried. No failed binary was measured. ARM binaries must pass a native
Jetson launch, checkasm and identity before timing. The board uses its
exclusive lock; the first native baseline build/check completed with
2,933,071 cases and zero outlined SIMD calls. Final candidate receipts
are listed below.

### Task 2 whole-encode results

Matched cross-built baseline 87ee4bd29 and candidate 255a54a64. Same
Rust 1.99.1 revision and linker, release/fat LTO, generic aarch64 target;
fixed-QP recipe frozen at 87ee4bd29. Three public 720p CTC clips, 96
frames each, five rotated paired rounds after one discarded warmup, quiet
Orin core3 at 1.728GHz. jperf counts user-space hardware cycles and
instructions. Median paired ratios per clip, geometric mean across clips.
All 432 runs (including warmups) have matching per-point stream hashes.
Negative means less work/time. These fixed-clip results are not estimates
of an unseen content population.

| Codec | Preset | Cycles | Instructions |
|---|---|---:|---:|
| h264 | medium | +0.8605% | -0.0153% |
| h264 | fast | -1.0928% | -0.0228% |
| hevc | medium | -0.6601% | -0.3367% |
| hevc | fast | +0.0826% | -0.1074% |
| vvc | medium | -0.0283% | -0.2386% |
| vvc | fast | +0.7458% | -0.0600% |
| av1 | medium | +0.0251% | -0.7667% |
| av1 | fast | +0.0436% | -0.5988% |
| vp9 | medium | -1.2430% | -0.2902% |
| vp9 | fast | +0.0293% | -0.0548% |
| av2 | medium | -0.6380% | -0.3596% |
| av2 | fast | -0.5054% | -0.0791% |

AV1's whole-cycle result is level: +0.025% Default / +0.044% Fast, despite
instruction reductions of 0.767% / 0.599%. Do not call that an AV1
whole-encode speedup. H264 Default and VVC Fast timing losses are retained,
with no demonstrated cause; no padding or unrelated tuning was added to
chase them. The exact shared kernels reduce instructions at every point;
quiet kernel timings determine whether the restructuring itself saves work.
The owner rule permits an exact, plainly faster kernel on identity and
does not reject it on noisy whole-encode timing. Every measured result,
including losses, is recorded through nceval.levers.

Artifacts: task2-measure/{metadata.json,raw.jsonl,summary.json,bench-neon.log}.
Metadata contains both binary SHA256s and source revisions. The complete
baseline benchmark/profile receipts remain under task2-profile. Other ISA
product kernels are unchanged; PC AVX2, AWS AVX2/ICL, SDE icx/spr and
SIMD128 each pass 2,778,172 cases. ARM passes 2,933,167. All outline
guards pass, and both native ARM and x86 canonical preset identity are
297/297. The release AVX2 callgrind control is 1,328,328,934 whole-encode
instructions (12-frame FourPeople AV1 Default, QP214); it does not execute
the new ARM kernels. ARM work is counted directly by jperf instead.

Per-kernel candidate timings and final conformance are recorded below.

### Task 2 ns/call

Quiet core3, same full checkasm fixtures and gate profile, min of five
20ms samples. Before: native baseline 3bcd6e7a0; after: cross-built
255a54a64; both Rust 1.99.1, generic aarch64. Whole-cycle comparison
above uses matched cross-built binaries on both sides. Edge fixtures
include fresh-pixel copying and public API validation, so these are API
latencies, not arithmetic-only timings. SSE is one 8x8 cell. Other ISA
product kernels are unchanged. All cases below are retained, including
the small horizontal four-tap/sixteen-line losses.

| Kernel | Shape | Before ns | After ns | Time change |
|---|---|---:|---:|---:|
| `sse_8x8_row` | 8x8 | 13.08 | 11.31 | -13.53% |
| `av1_edge_narrow_h` | 4x16 | 305.43 | 307.69 | +0.74% |
| `av1_edge_narrow_h` | 4x64 | 384.73 | 358.77 | -6.75% |
| `av1_edge_narrow_h` | 6x16 | 314.00 | 311.36 | -0.84% |
| `av1_edge_narrow_h` | 6x64 | 415.34 | 372.47 | -10.32% |
| `av1_edge_narrow_h` | 8x16 | 317.86 | 316.96 | -0.28% |
| `av1_edge_narrow_h` | 8x64 | 433.25 | 388.67 | -10.29% |
| `av1_edge_narrow_h` | 14x16 | 318.56 | 317.03 | -0.48% |
| `av1_edge_narrow_h` | 14x64 | 433.86 | 390.99 | -9.88% |
| `av1_edge_flat_h` | 4x16 | 305.21 | 307.69 | +0.81% |
| `av1_edge_flat_h` | 4x64 | 385.56 | 359.20 | -6.84% |
| `av1_edge_flat_h` | 6x16 | 330.67 | 326.24 | -1.34% |
| `av1_edge_flat_h` | 6x64 | 477.23 | 433.52 | -9.16% |
| `av1_edge_flat_h` | 8x16 | 344.84 | 342.71 | -0.62% |
| `av1_edge_flat_h` | 8x64 | 544.28 | 485.40 | -10.82% |
| `av1_edge_flat_h` | 14x16 | 445.35 | 435.63 | -2.18% |
| `av1_edge_flat_h` | 14x64 | 951.71 | 853.31 | -10.34% |
| `av1_edge_narrow_v` | 4x16 | 344.55 | 333.09 | -3.33% |
| `av1_edge_narrow_v` | 4x64 | 551.03 | 457.77 | -16.92% |
| `av1_edge_narrow_v` | 6x16 | 350.39 | 335.74 | -4.18% |
| `av1_edge_narrow_v` | 6x64 | 566.05 | 467.65 | -17.38% |
| `av1_edge_narrow_v` | 8x16 | 352.71 | 335.03 | -5.01% |
| `av1_edge_narrow_v` | 8x64 | 569.13 | 471.02 | -17.24% |
| `av1_edge_narrow_v` | 14x16 | 354.00 | 334.85 | -5.41% |
| `av1_edge_narrow_v` | 14x64 | 571.69 | 471.77 | -17.48% |
| `av1_edge_flat_v` | 4x16 | 344.88 | 333.63 | -3.26% |
| `av1_edge_flat_v` | 4x64 | 550.60 | 457.84 | -16.85% |
| `av1_edge_flat_v` | 6x16 | 360.99 | 348.95 | -3.34% |
| `av1_edge_flat_v` | 6x64 | 608.43 | 520.20 | -14.50% |
| `av1_edge_flat_v` | 8x16 | 380.44 | 351.97 | -7.48% |
| `av1_edge_flat_v` | 8x64 | 690.30 | 559.24 | -18.99% |
| `av1_edge_flat_v` | 14x16 | 522.52 | 476.71 | -8.77% |
| `av1_edge_flat_v` | 14x64 | 1246.88 | 1032.33 | -17.21% |

SSE falls 13.53%; 64-line AV1 horizontal cases fall 6.75–10.82%,
vertical cases 14.50–18.99%. This establishes faster individual kernels;
AV1 whole-encode cycles remain level in the measured three-clip draw.
Both required tasks have separate kernel landings and lever records.
Optional Task 3 was not attempted. No subordinate agent sessions were used.
The quiet timing lock was held 619 seconds; its ten-minute warning is
informational, and the job finished normally with the lock released.

### Final completion receipt

- Task 1 kernel landing **3bcd6e7a0**, receipt **87ee4bd29**.
- Task 2 kernel landing **1a71a6de2**, rebased onto **71051ada3**.
- Worktree `~/nanocodec-data/worktrees/astra-kernels-20261117`, branch
  `feature/astra-kernels-20261117`.
- Fresh merged CLI reports 1a71a6de28a25a596832ce243c04dd4e26fa90fc.
- Canonical final conformance: **539/539** streams, all own and standard
  decoders; H264 33, HEVC 27, VVC 21, AV1 225, VP9 215, AV2 18.
  Includes all shipped presets, holds/drops and spatial operating points.
  Receipt: work/astra-kernels-20261117/conformance-task2-retry.log, 196s.
- The first all-codec conformance invocation mistakenly set the global
  NC_CPU_SLOTS pool to 4, restricting nested reservations and stalling.
  It was stopped; the retry used the normal shared pool with **--workers 4**
  and passed. Its uniquely identified aborted temporary directory was
  removed; other agents' run directories were left alone.
- The full audit CSV is normalized to LF; all 1,106 parsed rows are
  unchanged. Whitespace check passes.
- All own build/measurement/conformance jobs finished. Four dedicated
  Zen5 timing leases were terminated through the standard tools; the
  shared nc-remote box remains coordinator-managed. No extra agents
  were started.

Completion numbers: Task 1 per-tier ns/call and whole-encode results are
in its tables above. Task 2 NEON SSE is 13.08 ->11.31 ns; 64-line AV1
edges are 6.75–18.99% faster. AV1 whole cycles are level, with instructions
-0.77% Default / -0.60% Fast. All twelve codec/preset cycle results,
including H264 Default and VVC Fast losses, remain in the table and ledger.

### Coordinator follow-up: Zen5 H264 layout investigation

After the measurements above, coordinator commit **dff9dbc01** supplied
a four-layout-per-side A/B of the same Task 1 binaries, with native
counters. The original deblock +1.37% single-layout comparison is
classified as layout noise: layout-averaged +0.49%, with about 1.0%
layout standard error and effectively unchanged executed instructions.
This supersedes this run's earlier unresolved-cause status for the Zen5
H264 deblock observation. The original data remains recorded. See
[AVX-512 handoff](avx512.md#h264-zen-5-losses-after-two-exact-landings-code-layout-2026-11-17).
The accompanying CLAUDE.md rule (b58ac8af5) treats small Zen5 control gaps
as noise unless they survive at least four shuffled links per side.
This is external follow-up evidence, not an explanation for the separate
ARM observations; no ARM cause is claimed.


## Updated Task 2, AV1 Arm priority 1: CDEF (2026-11-17)

Continued in the same sole session/worktree after the 13:12 brief update.
Runtime experiments f91b34e11 and ce6e45939 are based on a127d3128;
41d035697 exposes the existing CDEF fixtures as `nc-checkasm --bench-cdef`
for matched baseline/candidate measurements. The upstream outlined-intrinsic
sweep is present (2ec3255cb).

The diagnosis's filter description is stale: the NEON interior filter
already processes sixteen byte samples (two luma rows or four chroma rows).
Its boundary and high-depth paths use the shared word graph. A previous
one-pass dav1d direction port was rejected for higher whole-decode work;
this patch keeps the current partial sums and tie ordering. It borrows
only dav1d's direct mirrored-square SMULL/SMLAL cost reduction, with BSD
attribution in the module and THIRD_PARTY.md. The byte filter replaces
word sample widening/addition/narrowing with rounded byte deltas and
signed saturating addition after translating the unsigned sample range.
The weighted sum is bounded by 228, so its rounded delta fits i8. AV1
and AV2 share both changes; scalar references and all tiers remain.

Matched Rust1.99.1 AArch64 gate binaries, Orin core3, quiet exclusive
Jetson lock, median of three focused runs (ns/call; every row retained):

| Kernel | Size | Before | After | Change |
|---|---|---:|---:|---:|
| direction | 8x8 | 82.73 | 77.58 | -6.23% |
| boundary filter | 4x4 | 158.73 | 157.30 | -0.90% |
| boundary filter | 8x8 | 224.83 | 227.40 | +1.14% |
| interior both strengths | 4x4 | 70.94 | 69.29 | -2.33% |
| interior primary | 4x4 | 35.53 | 35.06 | -1.32% |
| interior secondary | 4x4 | 46.77 | 46.84 | +0.15% |
| interior both strengths | 8x8 | 203.22 | 204.69 | +0.72% |
| interior primary | 8x8 | 82.60 | 79.41 | -3.86% |
| interior secondary | 8x8 | 119.75 | 119.93 | +0.15% |
| picture-stride both | 8x8 | 203.35 | 205.62 | +1.12% |
| picture-stride primary | 8x8 | 83.06 | 79.82 | -3.90% |
| picture-stride secondary | 8x8 | 120.72 | 121.99 | +1.05% |
| picture-stride off, unchanged control | 8x8 | 20.31 | 20.90 | +2.90% |

No universal filter speedup is claimed: both-strength/secondary timings
are mixed, including unchanged boundary/off controls. Direction and
primary-only filtering improve; whole effects remain small.

Whole encode: 150 frames of each diagnosis clip, original chart QPs
(lowlight165, crowd198), temporal-layers1, fixed300-frame key period,
one discarded warmup plus five rotated paired rounds, user cycles and
retired instructions from `perf stat`, core3, exclusive quiet lock.
Faster's new adapt.subpel/rank/probe/motion parameters are pinned to0 to
match diagnosis d40f86b3. Immediate baseline/candidate use identical
cross compiler/linker/flags. The existing diagnosis binary is also run;
its comparison includes intervening exact changes and is not the effect
of this CDEF patch alone. All 72 encoded stream SHA256 hashes match within
each clip/preset, including the diagnosis build: rates are identical.

| Preset | Clip | Cycles vs a127d3128 | Instructions vs a127d3128 |
|---|---|---:|---:|
| Veryfast | lowlight | +0.192% | -0.077% |
| Veryfast | crowd | -1.380% | -0.182% |
| Faster | lowlight | -0.096% | -0.078% |
| Faster | crowd | +0.521% | -0.131% |

Geometric mean of per-clip median paired ratios: **Veryfast cycles
-0.597%, instructions -0.129%; Faster cycles +0.212% (level), instructions
-0.105%**. Against diagnosis: Veryfast cycles -1.089%, instructions
-0.272%; Faster cycles -0.250%, instructions -0.224%. No Faster whole
speedup is attributed to this change. Four lever rows retain both
comparisons, including the Faster loss. Recipes, hashes, all raw rounds
and summaries are in `~/nanocodec-data/work/astra-arm-av1-20261117/`.

Native NEON checkasm passes 2,933,167 cases and both encoder/checkasm
outlined-intrinsic guards report zero. Cross all-target clippy passes.
Canonical native ARM preset identity passes **297/297** (all six codecs).
PC AVX2, AWS AVX2/native ICL, SDE icx/spr and SIMD128 each pass
2,778,172 cases. Native/WASM outlined-intrinsic guards are zero; native
x86 and AArch64 all-target clippy pass. The x86 canonical public-source
identity sweep also passes **297/297**. An initial PC check attempted a
reserved core outside this session's affinity and did not execute; its
normal-affinity retry passed. Merged-head AV1/AV2 conformance passes **243/243**: AV1 225/225,
AV2 18/18, bit-exact in every own and standard decoder (131 s).

Non-ARM control timings (ns/call, one matched pass on the shared Ice Lake
AWS box; descriptive controls, not attributed gains):

| ISA | Direction before/after | Picture-stride both before/after | Primary before/after |
|---|---:|---:|---:|
| AVX2 | 22.31 / 22.32 | 64.76 / 61.60 | 29.98 / 28.43 |
| AVX-512 ICL | 22.31 / 22.61 | 56.08 / 56.09 | 27.19 / 27.20 |
| SIMD128 (node) | 74.12 / 74.14 | 118.05 / 120.38 | 56.69 / 61.14 |

The non-ARM filter arithmetic is unchanged. The SIMD128 direction method
retains the original zip/pairwise-square operations through the trait's
default. All control rows, including slower ones, are retained in the
artifact directory; no non-ARM improvement or cause of control drift is
claimed.
The whole-cycle measurements are complete; the exclusive timing lock
was released before the four-worker native identity sweep. The initial
one-worker identity sweep was stopped in its own scope and its uniquely
identified temporary directory removed; no other job was stopped.


Shipped Faster confirmation: because the diagnosis freeze above pins old
adaptive settings, also measured the actual shipped Faster recipe, with
no parameter overrides (same chart QPs and temporal-layers1). Five quiet
paired rounds plus warmup, all 24 streams exact, held lock 52 s. Cycles
lowlight -0.343%, crowd -1.566%, geometric mean **-0.956%**; instructions
-0.082/-0.136%, mean **-0.109%**. These are the observed current-preset
numbers; the frozen-recipe Faster +0.212% remains recorded above.
Artifacts: `cdef-shipped-faster/`, one additional lever row.


Priority 1 completion: **186074187 landed** on variance-integration.
Pre-land fmt, all-target clippy, all-features/reverse-dependency checks
and 315 unit tests pass. Merged CLI built through nc-remote; canonical
conformance 243/243 passes. Checkasm and identity receipts are above.
No own build, timing or conformance job remains. Next selected priority:
shared NEON separable motion compensation, starting with the captured
32x32 AV1 2-D `perf annotate` (`mc32-baseline-annotate.txt`).


## Updated priority 1: full dav1d NEON CDEF port (in progress)

Owner's updated brief supersedes the earlier priority-1 completion above.
The MC work is parked, unlanded, at `feature/astra-neon-mc-20261117`
(`6263c5ad5`). The sole active worktree is
`~/nanocodec-data/worktrees/astra-kernels-20261117`, branch
`feature/astra-cdef-full-20261117`. No additional Codex agents were started.

The full eight-bit shared AV1/AV2 implementation is reimplemented from
dav1d 1.5.4 `src/arm/64/cdef.S` and `cdef_tmpl.S`, BSD-2-Clause:

| dav1d mechanism | Rust implementation |
|---|---|
| Compact 16/8-stride padded windows | `cdef/neon_padding.rs` |
| Fully edged byte 4x4/8x8 filters, split byte sums and halving rounding | `cdef/neon_filter.rs::bytes` |
| Unavailable-neighbor word path and unsigned-min/signed-max clipping | `cdef/neon_filter.rs::words` |
| One-pass diagonal, axis and four skew line sums | `cdef/neon_direction.rs` |
| Signed-byte repeated direction table | `cdef/neon_filter.rs::direction_table` |

The scalar reference and all ISA tiers remain. High-depth NEON retains
its prior shared word implementation. Attribution and full BSD notice are
in `THIRD_PARTY.md` and `docs/licenses/dav1d/COPYING`.

Implementation history matters here: `c9c5d66c7` was the first complete
functional translation and passed 2,933,167 native NEON cases. It still
constructed tap offsets with a Rust array mapper; calling this initial
version a fully faithful structural port would overstate it. `e550a9555`
replaced that mapper with dav1d's repeated compact signed-byte tables.
This table version is the fixed port reference for the final comparison.
Initial timings were slower than the landed 07615e9b5 runtime; they have
not been hidden or landed.

Subsequent tuning is separate: consume horizontal axis costs earlier,
combine adjacent rows before equal-offset skew accumulation, keep the
winning cost in a register, and load independent source rows before
packing. The tuned interior path borrows the existing unfiltered source
halo rather than recopying it; this is an explicit adaptation to our
`CdefSource` layout, not a literal dav1d padding step. Edge paths still
compact their sentinel windows to dav1d's physical layout.

Fixed comparison: baseline 07615e9b5 (identical runtime frozen at
ce6e45939), port e550a9555, tuned runtime 9b8f1e31b. Five quiet rotated
rounds on each chart diagnosis clip, actual shipped Veryfast/Faster,
150 frames and identical QP/rate, plus matched release fixed-work
callgrind. Results and all source/binary hashes will be recorded under
`~/nanocodec-data/work/astra-cdef-full-20261117/`. Nothing from this full
port has landed yet; all-tier checkasm, native 297-stream identity,
whole-cycle measurements and affected conformance remain required.


### Static-first workflow correction (owner, 17:13 UTC)

Stopped the broad comparison-build batch and confirmed no own cargo/rustc
job remained. Owner clarified the gate: change intrinsics, inspect the
compiled path and its dependencies/spills, and only test a clear static
improvement. Broad correctness/conformance comes after selection.
Single-kernel `rustc` inputs now compile on AWS in under one second;
LLVM 21.1.8 llvm-mca on the PC models `cortex-a78ae`. These are theoretical
results, not measured encode cycles. Cold panic branches are omitted;
loads/stores and ABI saves remain in the modeled valid-input paths.

Direction search, original release symbol versus final isolated candidate:

| Metric | Original 076 runtime | Selected reflected lines + packed reductions + half tags |
|---|---:|---:|
| Hot instructions (excludes panic branches/RET) | 314 | 283 |
| Modeled micro-ops | 424 | 340 |
| Modeled reciprocal throughput, cycles | 141.3 | 113.3 |
| Modeled one-iteration cycles | 211 | 190 |

Reversing line indices preserves both their squared sums and symmetric
reciprocal-length weights, so reversed samples/pairs can be replaced by
reflected row offsets. Packed pairwise reductions avoid scalar transfers.
Two-bit lane tags preserve full cost precision because all costs are
below 2^30; select each half's winner separately, then prefer the low half
on equal costs to preserve the lowest-direction tie rule.

A discarded earlier tagging variant selected a lane before its half and
could choose the wrong direction on cross-half ties. Rejected in source
review, never adopted; its `reflected-lines` model is not a correctness
receipt. Final variant is `static-half-tags`, source SHA in its artifact.

Focused native test passes 10,240 cases, including all constant byte values,
structured ties, random samples, strides8/9/31/1280 and offsets0/1. Under
the Jetson timing lock, five25ms samples per case: packed original78.75 ->
74.19ns; picture-stride78.94 ->74.17ns. Observed latency falls5.79/6.04%,
versus the modeled9.95%. These are isolated matched kernel timings,
not whole-encode evidence. No broad test sweep has run on this candidate.

The byte-filter opaque-bound experiment retained dav1d's inner tap loop
and eliminated eleven vector spill accesses per group, but modeled cycles
rose138 ->164 and micro-ops259 ->276. Rejected without native tests;
production source restored. Filter work continues from disassembly.
Artifacts: `static/`, `static-*.log`, `direction-focused-native.log` under
`~/nanocodec-data/work/astra-cdef-full-20261117/`.


Static accounting correction: the initial script wrongly matched `tbl`
as a test-bit branch and skipped it. Fixed to recognize complete branch
mnemonics (`tbz`/`tbnz`); corrected direction counts/model values are in
the table above and `static/corrected-direction-summary.json`. Earlier
uncorrected files are not evidence. Native10,240-case/6% timing receipt
is unaffected. Full dav1d assembled object was generated from the original
BSD sources with its macros expanded: direction368 instructions/428uops/
228 modeled cycles; byte-filter two-tap group214 instructions/261uops/
147cycles. Different API/setup boundaries are retained; no encode result
is inferred from them.

Further static-only trials continue after that checkpoint. Exact
opposite-cost absolute differences reduce variance scratch32 ->16bytes;
mirroring the short skew lines reduces the weight-vector working set.
Direction model evolves190 ->189 ->186cycles. Isolated comparison/rotate
variants retained: OR-only186cycles335uops; rotate-only187cycles332uops;
combined189cycles341uops. No further variant has run broad tests yet.
Filter constant-direction dispatch improves every modeled group against
the original, with representative direction3:206/256/149 ->181/231/133
instructions/uops/one-iteration cycles. Combining secondary taps was
mixed/slower and rejected. Six-row Q-load/table-lookup prototype was
rejected after corrected accounting: direction3 178instructions265uops/
141cycles, against the selected direct-load181/231/133. It was never
promoted or run; it also needs an extended read footprint/fallback before
any production use. Compiler-only prototype and model receipts remain
in the external artifact directory.


Static convergence checkpoint: retain reflected one-pass direction,
packed row/cost reductions, mirror-paired skew costs, half-wise exact tags
and four-lane absolute-difference variance. Selected OR-only comparison:
287 instructions335uops186 modeled cycles versus original314/424/211.
Prepared indices, preloaded rows and combined rotate/compare changes
regressed the selected latency; rejected. Keep byte filtering's original
tap interleaving with compile-time directions: primary-first and
secondary-first orders were mixed/slower across the eight directions.
Signed-coefficient fusion increased register pressure; rejected. Packed
parameter caches reduced representative whole-block model429 ->426cycles
but increased modeled micro-ops and added per-strength state; rejected.
No parameter-cache field remains in CdefArgs. Word edges now borrow the
existing12/8-stride sentinel window, retaining compact16/8 scratch for
other pitches; the8x8 fast path removes24 loads and24 stores (288-byte
copy). This explicit layout adaptation follows the full port; it is not
claimed to be literal dav1d padding. Proceed to final real-build assembly
inspection and focused native checks; broad validation only after those
selected kernels retain a measured improvement.


Dav1d stock reference benchmark requested by owner: built dav1d1.5.4
with its checkasm1.2.0, assembly/tests enabled and trim_dsp=false. Cross-C
build on AWS took14s; relinked statically because the current sysroot's
libmvec/libc are newer than Jetson2.35. Five quiet runs on board core3,
fixed1.728GHz, seed1592594996, --test=cdef_8bpc --bench --duration=20000
--json --verbose. All10 reference tests pass each run. Timing backend
linux perf, PERF_COUNT_HW_CPU_CYCLES, user only; use no-op-adjusted cycle
medians, not the framework's independently calibrated nanosecond estimate.

| Stock dav1d8bit, cycles/call | Primary | Secondary | Both |
|---|---:|---:|---:|
|4x4|85.32|120.64|180.40|
|4x8|153.02|224.56|343.77|
|8x8|222.31|351.66|570.22|

Direction168.45cycles (97.48ns at fixed clock);8x8both570.22cycles
(329.99ns). Filter test benches three edge flags0x5/0xa/0xf and includes
padding; these are not matched to our interior-only checkasm fixtures.
Reference sources, config, compiler and hashes are in dav1d-checkasm/;
five raw JSON rounds plus metadata and summary in dav1d-native-bench/.

Selected9e7121e54 passes native NEON2,933,167 cases, outlined0, ARMclippy.
Native repeated8x8both205.18->187.88ns; strided205.16->188.67ns;
word-path label228.73->208.66ns.4x4primary35.05->39.57ns regresses:
inspected real disassembly and found the primary-only case pays the
large both-strength frame. Split-strength prototype gives primary4x4
zero callee-save SIMD registers, versus eight in the shared entry; its
integer validation entry has only one GP save pair and tail-calls the
selected mode. Promote that clear static frame reduction before final
checks. Also replace serial word-lane loads in4x4 with independent
half-row loads before combining, carrying the selected byte-load pattern
to words. Focused direction comparison will keep both the earlier6%
checkpoint and latest model winner in one binary to resolve their
latency/throughput trade. No full-port landing or whole-encode claim yet.


Split6cd4267e7 passes native2,933,167 and outlined0. Primary4x4 improves
39.57 ->36.87ns but remains above original35.05; secondary48.83 versus
46.78. Both4x4 remains68.27 versus69.08;8x8both188.94 versus205.18.
Matched one-binary direction10,240-case comparison passes for both
checkpoints. Earlier packed reductions/half tags runs74.57–74.80ns,
while the later variance/mirror/model winner runs78.23–82.32ns; retain
the earlier faster native checkpoint. Its changed local alignment emits
identical assembly, so rejected without another timing run.

For the remaining small-block setup cost, replaced multiple checked
prefix/tail operations with one u128 exclusive-tail validation. End is
origin+(N+1)*stride+N+2, exactly the old window's last sample plus one.
A valid end also proves2*stride+2 fits usize; checked subtraction still
rejects missing leading padding. Both4/8 minimal windows and overflowing
indices get direct contract tests. N4 scalar validation entry shrinks
620 ->560bytes in the compiler-only comparison. No safety bound removed.
Proceed with the simpler native-faster direction and reduced preflight.


### Matched native dav1d comparison (19:14 UTC)

Candidate1ca5bdadc passes2,933,167 native NEON cases and the outlined
intrinsic guard (0). Three ordinary checkasm rounds retain roughly74ns
direction and188ns8x8both. Zero-strength copy no longer checks each row.

At Mark's request, compared OUR kernel to dav1d with one standalone
Rust benchmark binary, identical32x32 pixels/stride32, origin8,8,
damping4, strengths8/2,15/0,0/4, all8 directions,100,000 calls/case,
five alternating rounds on quiet locked Jetson core3 at1.728GHz.
Direction/variance and all48 filtered blocks match before timing.
Both use the same Instant timer. Our public Dsp call includes validation
and parameter setup; dav1d's assembly filter reads its prebuilt padding,
so its padding cost is excluded. This is conservative for our entry.
Average of per-direction five-round medians (ns/call):

|Kernel|Ours|dav1d core|Our time change|
|---|---:|---:|---:|
|Direction|75.89|101.10|−24.94%|
|4x4 both|73.77|72.32|+2.00%|
|4x4 primary|38.27|30.67|+24.78%|
|4x4 secondary|50.83|47.11|+7.89%|
|8x8 both|200.46|243.88|−17.80%|
|8x8 primary|77.23|100.06|−22.82%|
|8x8 secondary|119.55|153.29|−22.01%|

Do not infer a universal win from unmatched stock checkasm numbers:
4x4 remains slower than dav1d, especially primary-only. Full-padding
variants with identical input restoration are retained as diagnostics,
not subtracted to manufacture a core estimate. Raw paired CSV, summary,
metadata, binary/object/driver hashes under astra-cdef-full-20261117
matched-*; driver/matched-dav1d.rs builds against actual gate nc-dsp.
This is not a whole-encode claim or a completed landing.


### Full NEON CDEF landing candidate 0c6b1add8

The selected source is identical to tested `1ca5bdadc`. Its iterative
history is preserved at `backup/astra-cdef-full-before-land-20261117`.
The review commit ports dav1d's byte constraints, split byte accumulators,
sentinel edge path and one-pass direction search, then incorporates the
assembly and native-selected tuning above. AV1 and AV2 share the result;
high depth and every ISA tier remain available.

Three native checkasm rounds against the exact `07615e9b5` runtime:

| Kernel | Baseline ns | Candidate ns |
|---|---:|---:|
| cdef_find_dir 8x8 | 77.65 | 74.07 |
| cdef_filter 4x4 | 158.43 | 157.56 |
| cdef_filter 8x8 | 228.74 | 207.79 |
| cdef_filter_u8 4x4 | 69.14 | 67.45 |
| cdef_filter_u8_pri 4x4 | 34.97 | 35.40 |
| cdef_filter_u8_sec 4x4 | 46.72 | 47.38 |
| cdef_filter_u8 8x8 | 204.87 | 188.52 |
| cdef_filter_u8_pri 8x8 | 79.49 | 72.87 |
| cdef_filter_u8_sec 8x8 | 120.36 | 113.88 |
| cdef8_strided_both 8x8 | 205.11 | 188.91 |
| cdef8_strided_pri 8x8 | 79.84 | 72.38 |
| cdef8_strided_sec 8x8 | 121.91 | 114.14 |
| cdef8_strided_off 8x8 | 20.86 | 17.98 |

Whole AV1 shipped presets, without parameter overrides: fixed 1.728 GHz
core 3, quiet exclusive timing lock, two 150-frame 720p diagnosis chart
clips, discarded warmups and five alternating pairs per clip. Relative to
`07615e9b5`, Veryfast cycles fell 0.2635% and instructions fell 0.3185%;
Faster cycles fell 0.8993% and instructions fell 0.3017%. All 48 streams
have the same SHA-256 as their baseline. Retain Veryfast crowd's 0.0938%
cycle increase and the small 4x4 primary/secondary costs. These modest
exact gains leave further CDEF opportunity. Two cost rows are recorded
in the lever ledger. Raw metadata and per-clip ratios are under
`astra-cdef-full-20261117/whole-selected/`.

Release fixed-work ARM callgrind 3.24, subtracting startup with 1000/2000
calls, with matching output bytes:

| Filter | Baseline Ir/call | Candidate Ir/call | Change |
|---|---:|---:|---:|
| 4x4 both | 340 | 368 | +8.235% |
| 8x8 both | 941 | 858 | −8.820% |
| 8x8 primary | 394 | 375 | −4.822% |
| 8x8 secondary | 603 | 563 | −6.633% |

The 4x4 instruction increase is retained: native elapsed time is slightly
lower and the whole family improves. Raw instruction count is not a cycle
estimate. Traces and counts are under `cdef-callgrind-selected/`.

Native NEON checkasm passes 2,933,167 cases; ARM clippy and formatting
pass. Release CLI and gate outlined guards both find zero outlined
intrinsics. Host clippy passes; native AWS AVX2 and AVX-512 each pass
2,778,172 cases. The AWS box ended during SDE, so remaining cross-platform
checks are being retried before landing.

Canonical `preset_identity` on the Jetson passes **297/297**, all six
codecs and every shipped preset, three public CTC clips, 45 frames,
two CBR modes plus fixed QP. Receipt: `identity-selected.log`.


Final platform checks: AVX2 on the PC; native AVX-512 on AWS; SDE Ice
Lake and Sapphire Rapids; SIMD128 under WASI. Each passes 2,778,172
cases. Native and WASM outlined guards both report zero. The replacement
box is c6i.16xlarge (Ice Lake); shared-box control timings below are
descriptive, not adoption evidence. The NEON receipt above is the native
quiet timing evidence. All 13 raw cases per tier are retained in
`platforms/bench-*-{base076,candidate}.log`.

| Tier | Direction ns before → after | 8x8 both ns before → after |
|---|---:|---:|
| avx2 | 22.33 → 22.31 | 63.30 → 62.26 |
| avx512 | 22.39 → 22.32 | 56.41 → 56.29 |
| simd128 | 73.44 → 73.88 | 117.96 → 117.81 |


Landed kernel `1c09f3134`, performance/check receipt `800d9b9d7` on
`variance-integration`. The landed DSP source exactly matches the tested
`0c6b1add8` snapshot. Pre-land dependent checks, fmt, clippy, all-features
and 315 DSP unit tests pass (five existing ignored tests). The landing
guard warns about removing the old `U8FilterLanes` helper: this is the
intentional replacement of the old CDEF graph, not an upstream rollback;
the new bounded byte accumulator and borrowed checked windows supersede
those helpers, and every ISA remains installed.

Post-land AV1/AV2 conformance: **243/243 streams**, every decoder bit-exact
(AV1 225, AV2 18; 144 seconds). Receipt: `conformance.log`. Both cost rows
are in `eval/results/levers.jsonl`. CDEF is closed per the updated brief
and the validated comparison in `567f22c29`; no transform or further CDEF
tuning is queued. Next: shared plain/average/prep block copies, then the
validated NEON 8-tap MC gaps. No own heavy job remains; the idle AWS box
was terminated at 19:54 UTC.

## Shared-copy follow-up (2026-11-17)

Landing `175e7c9c0` consolidates whole-pel prediction, rounded averaging and
byte-to-word prep across encoder prediction/reconstruction and decoder paths.
Its independent receipt is [astra-shared-copies.md](astra-shared-copies.md),
with artifacts under `~/nanocodec-data/work/astra-shared-copies-20261117/`.
CDEF and transform work remain closed; fractional NEON MC follows copies.

Shared-copy completion: all 297 preset streams identical, all SIMD tiers exact,
539/539 post-land streams bit-exact, full workspace/browser verification passed.
Jetson release cycles improve Veryfast/Faster by 0.6414/0.6643%, decode by
2.5153%. Final receipt: [astra-shared-copies.md](astra-shared-copies.md).
