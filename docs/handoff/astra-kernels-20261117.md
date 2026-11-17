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
