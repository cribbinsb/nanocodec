# VVC decoder deblocking optimization

The Jetson profile reported in [the VVC handoff](vvc.md) attributes 18–23% of
own-stream decoder time to deblocking. This work targets its controller and
sample gathering, retaining the existing shared DSP dispatch and arithmetic.
The isolated worktree/target is `vvc-deblock-opt`; baseline is `5e4e2382`.

## Changes

- Follow HEVC's residual-first boundary strength derivation: if either side
  has coded luma residuals, both canonical segments already have strength one.
  Avoid the four motion-grid lookups that cannot change that answer. Without
  residuals, derive each segment's motion difference as before.
- Gather/store the canonical chroma edge's four lines together, while keeping
  the original two independent two-line DSP decisions. Skip pixel work when
  `tC` is zero, since every possible sample correction then clips to zero.
- Reuse those row-wise helpers for general decoder edges whose complete sample
  buffers lie inside the picture. Narrow ISP and partial border segments keep
  the existing clamped access. SBT geometry and edge order are unchanged.

No coding decisions, reconstructed samples, filters, or DSP kernels change.
These are exact reductions in work, not quality heuristics. The shared
controller also serves the encoder; its arithmetic is unchanged.

## Host evidence

Both executables were built with release fat LTO from the same baseline and
only the listed source changes. All six frozen own-stream decoded hashes and
all four remaining official streams' first-I/B prefixes match their independent
reference MD5s. Pixel output stays in pipes; no decoded files are retained.

| Decode case | Baseline instructions | Candidate instructions | Change |
| --- | ---: | ---: | ---: |
| static_chirla_s000c3_360p, Q48, 3 pictures | 57,445,836 | 56,776,869 | −1.16% |
| pan_jaad_0117_360p, Q22, 3 pictures | 262,257,604 | 260,084,649 | −0.83% |
| official 8b420_A_2, first 2 pictures | 1,641,009,791 | 1,597,963,453 | −2.62% |

Whole-process Callgrind instructions are diagnostics, not wall-clock speedups.
The official prefix is not a full-stream conformance pass. Baseline SHA-256:
`59a0fc8806c010bfb24d3f82d96f81729bc2b443fcacd9efe3ff2e3cf34d06b3`;
candidate: `1a227d1d75aee681c39657850b2cda88a1cc05e2ac5d165a0424b475bf09cfe5`.
Evidence is under `~/nanocodec-data/work/vvc-deblock-opt/`: `compare.py`,
`compare.json`, `compare.log`, both executables and six `.callgrind` profiles.

New focused regressions cover residuals on either side, independent moving
segments at/around the half-sample threshold, both edge orientations and
independent chroma residuals. A coordinate oracle checks row-wise gathering and
storing against clamped accesses at picture borders, for luma and chroma.

## Jetson instruction confirmation

Native release builds on the Orin Nano preserve all three reference hashes.
User-space hardware instruction counters (`tools/dev/jperf.py`), minimum of
two rounds per binary, confirm the host direction:

| Decode case | Baseline instructions | Candidate instructions | Change |
| --- | ---: | ---: | ---: |
| static_chirla_s000c3_360p-q48.vvc | 46,662,412 | 46,018,058 | -1.38% |
| pan_jaad_0117_360p-q22.vvc | 216,822,390 | 214,812,629 | -0.93% |
| 8b420_A_2-two.bit | 1,289,853,464 | 1,257,565,312 | -2.50% |

No timing or cycle claim is made; another agent built concurrently on the board.
The small instruction spread across repeated whole-process runs is retained in
`jetson-compare.json`. The isolated native source/target and binaries are under
the same `vvc-deblock-opt` names on the Jetson. Baseline SHA-256:
`2f6f3a7a65ce68c8e91638228e9eccb37ba091ee8b14011af546a112f230b74b`;
candidate: `822eabbef9bcc90e66821b2ad47718306939457956faa3e394cacf9ee12c83af`.
The reproducible driver is `jetson_compare.py` in the evidence directory.

## Further kernel work

HEVC's chroma path batches up to eight lines with per-segment thresholds through
an in-place DSP API. VVC still calls its two-line chroma kernel after gathering.
An in-place multi-segment chroma API is the next candidate to investigate,
including NEON load/store transposes and checkasm coverage. It needs separate
coordination with the DSP deblocking owner; this change does not touch those
kernels. VVC's ordinary luma edges already have an in-place SIMD path.

## Validation

Host all-target clippy is clean. The ordinary nc-vvc unit/integration tests,
including the two new focused regressions, pass. The public CLI official suite
retains all five complete passes (117 pictures); the remaining four still stop
at the baseline's unsupported BDOF/DMVR reconstruction. Independent first-two-
picture checks for those four additionally pass as recorded above.
`validate.sh`, `validate.log` and `conformance.json` retain the checks.

## In-place chroma follow-up

Implementation commits `98390f0b` and `d714cf2b` are based on conformance
integration `876d2bd7`.
The canonical VVC filter now dispatches four chroma lines directly in the plane.
Every original two-line segment retains its independent strong/weak decision;
the shared threshold and CTU-boundary inputs are unchanged. General decoder
chroma keeps its existing gathered path and scalar/SIMD fallback.

The new shared DSP method accepts 2, 4, 6 or 8 lines. Its scalar reference calls
the original two-line arithmetic separately for each segment. The AVX2, NEON
and SIMD128 implementations instantiate one generic i16-lane kernel, including
pairwise decision masks, weak corrections and normal/CTU-boundary strong blends.
The maximum weighted sum is 8*255, so no wider arithmetic is needed.

Plane access is factored from HEVC's existing eight-tap row/transpose routines;
HEVC filter arithmetic and thresholds are unchanged. A fixed four-line copy case
avoids the runtime memcpy calls found in the initial partial-batch assembly.
The ordinary VVC luma
path still uses the same transpose through its original re-export.

Checkasm compares both the new scalar adapter and each SIMD implementation
against independently gathered original two-line segments. Tests include
mixed decisions, all supported line counts, strict threshold boundaries,
strong/weak eligibility, CTU boundaries, odd strides and visible frame edges;
entire plane buffers are compared, including padding. HEVC border tests cover
the shared access, and the existing VVC luma-edge test's PlaneViewMut stride /
width / height argument order is corrected so it actually exercises its declared
stride.

Host validation: scoped clippy clean; 127 DSP and 72 VVC unit tests, 13 VVC
integration tests; AVX2 checkasm 1,147,034 cases. Initial new-fixture argument
ordering was fixed before the successful checkasm run. Evidence:
chroma-check.log (unit/clippy) and chroma-checkasm.log (final checkasm).

The isolated release candidate retains all **9/9 official streams (313 pictures)**
and all six frozen own-stream decoded hashes. Whole-process Callgrind instruction
counts against the same-integration baseline are below; these are not timing
measurements.

| Own-stream case | Baseline instructions | Candidate instructions | Change |
| --- | ---: | ---: | ---: |
| static_chirla_s000c3_360p-q22 | 185,163,889 | 180,137,699 | -2.71% |
| static_chirla_s000c3_360p-q48 | 56,678,763 | 54,025,962 | -4.68% |
| pan_jaad_0117_360p-q22 | 260,805,801 | 255,725,379 | -1.95% |
| pan_jaad_0117_360p-q48 | 56,892,555 | 54,453,312 | -4.29% |
| key-q22 | 143,944,969 | 141,042,230 | -2.02% |
| key-q48 | 41,904,720 | 39,415,329 | -5.94% |

Baseline SHA-256 `baf174494662254c99dca57bc3b4cc8b1d61863141756d44b310184fdabbb573`;
candidate `2232fe070facfcfcf6fc09608a44bec69bba263dbc8101b454b228a907a4f623`.
The baseline was frozen by the conformance owner at exactly `876d2bd7`; no
re-encoding was needed. Reproduction/evidence in the same scratch directory:
`chroma-next-slot.sh`, `chroma_compare.py`, `chroma-compare.json`,
`chroma-conformance.json`, `chroma-validation.log`, `chroma-base`, `chroma-cand`
and the twelve `*-chroma.callgrind` files. The final validation reruns clippy
and all 1,147,034 AVX2 checkasm cases after the fixed-copy change.

Combined production source `8707a169` passes 1,159,912 checkasm cases on each
of AVX2, native NEON and Node SIMD128, including the shared HEVC access tests.
Captured reference and primary-transform fixtures pass on all three, and
cross-target clippy is clean. See the
[combined evidence](vvc-decoder-conformance.md#combined-decoder-performance-validation-2026-11-10)
for current host counts and cross logs.
The Jetson figures in the earlier section apply only to the earlier controller
checkpoint, not to this in-place chroma follow-up.


### Combined native Jetson instruction verification

The final combined source `8707a169` includes this chroma work, BDOF/DMVR/PROF
SIMD, decoder scratch reuse, and shared transform basis lookup hoisting. These
figures measure that complete bundle against `876d2bd7`, **not isolated chroma**.
Both native release binaries use ordinary release flags, without target-cpu
flags. User-space instructions are counted with `tools/dev/jperf.py`, pinned to
core 3, interleaving two baseline/candidate rounds; the minimum of each pair is
shown. No elapsed-time claim is made.

| Case | Baseline instructions | Combined instructions | Change |
| --- | ---: | ---: | ---: |
| static_chirla_s000c3_360p-q22 | 151,623,968 | 148,120,742 | -2.310% |
| static_chirla_s000c3_360p-q48 | 46,144,320 | 44,441,076 | -3.691% |
| pan_jaad_0117_360p-q22 | 215,726,878 | 212,280,297 | -1.598% |
| pan_jaad_0117_360p-q48 | 47,319,143 | 45,744,192 | -3.328% |
| key-q22 | 117,813,871 | 115,239,805 | -2.185% |
| key-q48 | 34,985,820 | 33,395,226 | -4.546% |
| 8b420_A_2-three | 1,785,757,835 | 1,036,900,745 | -41.935% |
| 8b400_B_2-three | 8,532,236,871 | 5,652,936,816 | -33.746% |

All eight independently checked decoded hashes match, covering the six own
streams and both official three-picture prefixes (color A and monochrome B).
This complements the combined host full 9-stream / 313-picture conformance run;
the native counter run itself covers only these eight cases.

Native baseline SHA-256
`f800c8ff6a7c77ab425af04618ca783447fe345b482479cc7a4eaaad5cf968e4`;
combined candidate
`570e796fd7b43cce4a25b8a59b984d6cf89b3f09f2466fa5d5f3d311e1e538e9`.
Evidence in `/home/mark/nanocodec-data/work/vvc-deblock-opt`:
`combined-jetson-compare.json`, `native-combined.log`,
`combined_jetson_compare.py`, `combined-jetson-cases.json`, and
`native_baseline_and_counts.sh`. Remote evidence is under
`mark@192.168.1.35:/home/mark/nanocodec-data/work/vvc-chroma-edge`.
Native baseline build and all comparisons completed in a bounded 8-GiB scope,
with at most four build jobs and no decoded pixel files.
