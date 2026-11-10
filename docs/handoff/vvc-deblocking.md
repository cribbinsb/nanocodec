# VVC decoder deblocking controller optimization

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
