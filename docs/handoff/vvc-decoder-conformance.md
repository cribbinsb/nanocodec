# VVC decoder conformance: 8-bit Main

Worktree `~/nanocodec-data/worktrees/vvc-dec-conformance`, branch
`vvc-dec-conformance`, based on integration `a7780822`. Target directory
`~/nanocodec-data/targets/vvc-dec-conformance`. Four build jobs maximum;
`CARGO_BUILD_JOBS=4 BUILD_JOBS=4`. Land only with `tools/dev/land.sh`.

## Objective and current status

The user requested native decoder support for the official 8-bit Main streams,
without slowing decoding of our streams. No 10-bit decoder support. The VVC
encoder, AV1 decoder, AV2 encoder, DSP CDEF/deblocking and presets are owned by
other agents and were not changed.

**The objective is NOT complete: current official result is 0/9.** The existing
VVC decoder was an encoder-subset decoder with canonical SPS/PPS/slice-header
comparisons, not a general VVC implementation. The corpus, runner and metadata/streaming foundation are landed. The next
checkpoint adds native bounded SPS/PTL/PPS/APS/PH/SH parsing, including the
headers of all 313 official pictures. Pixel reconstruction is still the
encoder subset; general coding trees, B pictures and monochrome output remain
unimplemented. Header acceptance is not a conformance pass.

## Corpus and gate

Source: [ITU H.266.1 revised first-edition conformance archives](https://www.itu.int/wftp3/av-arch/jvet-site/bitstream_exchange/VVC/FDIS_r1/).
This is a pinned first-edition suite, not a claim to cover every later edition.
VVC's base profile is named Main 10; selecting it does **not** permit 10-bit
pixels. The fetcher inspects profile and pixel format via ffprobe, selecting
8-bit Main 10/Main 10 Still Picture only. Both monochrome and 4:2:0 are included.
Of 283 streams, nine qualify; 274 are excluded by profile/format. Exclusions
are recorded outside the repository rather than silently counted as passes.

The manifest pins compressed stream SHA-256, archive SHA-256, official source
URL, dimensions/pixel format and shipped `.yuv.md5`. All nine shipped output
hashes were independently reproduced by pinned VVdeC (313 pictures total).
Reference pixels were streamed directly into MD5, never stored as YUV.

| Stream | Format | Pictures | Current first failure |
| --- | --- | ---: | --- |
| 8b400_A_2 | monochrome | 49 | general coding tree |
| 8b400_B_2 | monochrome | 49 | general coding tree |
| 8b420_A_2 | 4:2:0 | 49 | general coding tree |
| 8b420_B_2 | 4:2:0 | 49 | general coding tree |
| CodingToolsSets_A_2 | 4:2:0 | 2 | general coding tree |
| CodingToolsSets_B_2 | 4:2:0 | 9 | general coding tree |
| LOSSLESS_A_3 | 4:2:0 | 100 | general coding tree |
| QUANT_C_2 | 4:2:0 | 3 | general coding tree |
| QUANT_D_4 | 4:2:0 | 3 | general coding tree |

The prior baseline failed before picture syntax, at canonical SPS checks or
APS NAL rejection. The new parser validates headers before rejecting the
unimplemented general coding tree.

```sh
python3 -I tools/dev/vvc_conformance_fetch.py
NANOCODEC="$CARGO_TARGET_DIR/release/nanocodec" tools/ci/vvc_conformance.sh \
  --jobs 4 --json /tmp/vvc-conformance.json
python3 -I tools/ci/test_vvc_conformance.py
```

The gate fails for missing inputs, hash changes, decoder errors, timeouts,
wrong pixels, empty selections and unknown names. It drains stderr concurrently
with output and applies a wall deadline even if the decoder emits no bytes.
Regression tests cover a full stderr pipe, a pre-output hang, incorrect pixels,
and a nonzero exit with otherwise matching pixels. Each decode is bounded to
120 seconds by default (at most 600), with at most four workers.

## Decoder changes

`Decoder::push_nal` and `flush` allow the CLI to use the existing shared NAL
framer, as H.264/HEVC do. This is a decoder input API, not an encoder pipeline.
All reconstruction still uses the same decoder and shared DSP. `decode` remains
available for complete access units. Parameter accumulation is bounded to
64 MiB. The current picture subset remains single-slice I/P.

AUD, prefix/suffix SEI and filler RBSP framing is validated without application
metadata allocations. Unknown SEI payloads are skipped by their bounded lengths.
They do not affect reconstruction or reference state. Tests cover truncated
length extensions, AUD/filler trailing bits, decorated I/P access units, and
agreement between whole-access-unit and NAL-stream APIs.

`check.sh` now honours an explicit `BUILD_JOBS` for its web build; its previous
hard-coded eight jobs violated this task's four-job limit.

## General headers (in progress)

`decoder_headers/` uses the shared bounded `BitReader`. SPS parsing covers
variable PTL/GCI, temporal sublayers/DPB, dimensions/crop, partition constraints,
reference lists, transforms/chroma QP mapping, coding tools, VUI/HRD and extensions.
Sample bit depth must be exactly eight; 10-bit is rejected before allocation.
PPS parsing covers tiles and one rectangular slice, QP/filter settings and
PH/SH syntax placement. Multiple rectangular slices and SPS subpictures still
return explicit unsupported errors.

APS parsing stores bounded ALF/CCALF banks, LMCS deltas and reconstructed scaling
matrices. PH/SH parsing includes local/SPS reference lists, long-term MSB cycles,
active reference counts, weighted prediction, partition overrides, temporal
motion controls, filter controls, residual flags and CABAC entry offsets.
Headers are checked against the BSD-Clear VVdeC syntax reference, with its
pinned source and full licence attributed in THIRD_PARTY.md. No reference
library is linked or invoked by our decoder.

The optional corpus test parses every SPS/PPS/APS and every PH/SH in all nine
streams (313 slices). Tests also check exact own-stream CABAC boundaries,
truncated headers, 10-bit rejection, PTL sublayer inheritance, ALF limits,
LMCS bin bounds and invalid scaling coefficients. This establishes syntax
coverage, not reconstructed-pixel correctness.

The canonical SPS/PPS and I/P reconstruction path remains the fast path.
General parameter state is boxed, and general slice headers deliberately stop
at `VVC general coding tree` until the corresponding reconstruction exists.
Do not route general headers into the old square/QT-only reconstruction.

## Remaining decoder implementation

1. General parameter-set ID maps, multiple slices/subpictures, APS-use validation
   and full entry-point/emulation-prevention mapping remain. The selected corpus
   now parses through slice headers. Preserve and measure the own-stream path.
2. Start with CodingToolsSets_A/B: their CTU32 configuration disables many
   advanced tools, but still needs general partitions/headers/residual controls.
3. General partition trees and rectangular transforms/intra prediction,
   dual-tree chroma, CABAC context derivation and quantization tools.
4. DPB/POC/output order, reference lists/B prediction, multiple slices/tiles,
   and the advanced prediction/filter tools used by the remaining vectors.
5. Monochrome output needs a correct output representation; do not fabricate
   neutral chroma and compare a 4:2:0 hash against official monochrome output.

Do not mark unsupported vectors skipped/pass, call an external decoder as our
decoder, or convert 10-bit streams to 8-bit to inflate coverage.

Evidence is under `~/nanocodec-data/work/vvc-dec-conformance/`:
`baseline.json`, `reference.json`, `metadata-baseline.json`, unit/clippy logs,
and own-stream instruction profiles. Twenty-two VVC unit tests pass (two external
suites ignored by default); the eight header tests also pass with the official
corpus enabled. Four runner regression tests pass. Quick CI passes host clippy,
workspace tests, 924,255 AVX2 checkasm cases, layering and browser smoke tests. Landing runs the complete required quick CI and
eval tests on the rebased commit.

## Own-stream cost guard

Four shared-point full-gated streams (FFmpeg, VVdeC and our baseline decoder)
were decoded with both binaries under callgrind: 640x360, one key plus two P
pictures, QP22/48, static_chirla_s000c3 and pan_jaad_0117. Every decoded MD5
matches. Counts include CLI framing and output to a pipe, with shared CPU slots.

| Clip / QP | Baseline instructions | NAL-stream decoder | Change |
| --- | ---: | ---: | ---: |
| static / 22 | 223,179,481 | 221,259,104 | -0.860% |
| static / 48 | 77,466,309 | 77,432,287 | -0.044% |
| pan / 22 | 303,399,011 | 299,594,566 | -1.254% |
| pan / 48 | 83,726,884 | 83,569,745 | -0.188% |

These are instruction diagnostics on identical streams, not wall-clock claims
or proof for every possible stream. The first implementation copied/re-scanned
slice NALs and increased instructions slightly; that path was replaced before
adoption. `push_nal` now borrows the framed slice directly and calls the same
reconstruction routine as `decode`. Detailed hashes: `own-guard.json`;
commands: `own_guard.py` in the evidence directory. Re-run the guard after
integration changes that touch decoder/shared kernels.


## General-header cost guard

The first header build increased instructions slightly on high-QP streams.
The decoder now uses shared `Picture`/`Plane` interpolation borders on P
pictures, extending a reference only when the following inter picture uses
it. Key pictures retain the original unpadded allocation; all-intra streams
do no border work. No encoder or shared filter kernel was changed.

Six checks below match decoded MD5. The four I/P streams are full-gated through
the shared point engine; the two key checks use their identical first-picture
prefixes. These are instruction counts, not wall-clock timings.

| Check | Baseline | Candidate | Change |
| --- | ---: | ---: | ---: |
| static / 22 | 223,178,685 | 219,858,989 | -1.487% |
| static / 48 | 77,465,513 | 75,801,160 | -2.149% |
| pan / 22 | 303,398,256 | 298,289,758 | -1.684% |
| pan / 48 | 83,726,129 | 82,230,763 | -1.786% |
| key-only / 22 | 159,131,895 | 157,454,196 | -1.054% |
| key-only / 48 | 49,374,202 | 49,274,787 | -0.201% |

Candidate SHA-256 `9488f1beace4b8304c14738d878020c9d836ec3cb46902acfcd0527ceec3088c`.
Evidence: `headers-own-guard.log`, `own-guard.json`, `key-guard.log`,
`key-guard.json`, `headers-conformance.json`, `headers-unit.log`,
`headers-quick-ci.log`. The general-header corpus test is ignored by default
and must be run with `--include-ignored` after downloading the corpus.

## General intra coding-tree syntax

`decoder_blocks/` parses the CodingToolsSets_A_2 intra configuration with the
existing CABAC reader, intra MPM/chroma syntax, and coefficient context banks.
It adds QT/BT/TT availability and neighbour contexts, separate luma/chroma trees,
CCLM mode signalling, joint-chroma residual signalling, rectangular coefficient
groups and dependent-quantization state transitions. Unsupported tools are
rejected before reading their bins. General reconstruction remains explicitly
unsupported: **official pixel conformance is still 0/9**.

Both pictures terminate correctly: 1,468 and 1,425 coding units. Independent
VVdeC traces match all 2,051 coded transform blocks (plane, geometry and every
signed coefficient) and all 2,320 luma CU locations/modes. The ignored
`decoder_blocks::tests::official_intra_syntax` test pins reference fingerprints
and checks sampled truncations. Five ordinary tests cover rectangular scan
coverage, boundary/TT/chroma partition rules, and the general coefficient
reader against the shared writer across sparse/dense/extreme-level patterns.
The latter bypasses the square delegation path deliberately.

Oracle evidence under the existing work directory:
`reference-levels.trace`, `native-levels.trace`, `raw-trace-run.log`.
`trace-source/` is a private copy of the pinned BSD-Clear VVdeC source with an
ASCII coefficient trace added after dependent-quantization sign/state mapping;
`raw-trace-build/` builds that copy. No decoded video files were written.

Next: reconstruct the parsed units through shared DSP: rectangular DCT-II,
rectangular intra (including wide-angle mapping/reference substitution), CCLM,
joint chroma inverse mixing and deblocking. Keep all existing square/own-stream
paths unchanged and re-run the own-stream instruction guard. Then expand to
CodingToolsSets_B inter syntax and the remaining advanced tools. The current
parser intentionally accepts only dual-tree intra, CTU32, one tile, no WPP,
no transform skip/MTS/LFNST or CU QP deltas, and no SAO/ALF/LMCS/scaling use.

The six own-stream checks retain identical decoded MD5 and remain below the
original baseline instruction counts (also below the preceding header build):

| Check | Baseline | Coding-tree build | Change |
| --- | ---: | ---: | ---: |
| static / 22 | 223,178,685 | 219,029,341 | -1.859% |
| static / 48 | 77,465,513 | 75,781,183 | -2.174% |
| pan / 22 | 303,398,256 | 296,588,595 | -2.244% |
| pan / 48 | 83,726,129 | 82,219,693 | -1.799% |
| key-only / 22 | 159,131,895 | 156,724,038 | -1.513% |
| key-only / 48 | 49,374,202 | 49,248,580 | -0.254% |

Candidate SHA-256 `627565f7ab50d40a730d97fbb6c2976be14d09ff124b98c7041b2f6f8d5b1e68`.
Evidence: `blocks-own-guard.log`, `blocks-key-guard.log`, `blocks-unit.log`.
Quick CI passed (workspace clippy/tests, 924,255 AVX2 checkasm cases, layering,
VP9/AV2 browser smoke). The actual official runner remains 0/9:
CodingToolsSets_A/B now reach `VVC general reconstruction`; the other seven
stop at the explicit unsupported coding-tool guard. See
`blocks-quick-ci.log` and `blocks-conformance.{json,log}`.

## Rectangular inverse residuals

The general decoder now derives chroma/joint QPs and inverse-transforms every
coded residual through `Dsp::vvc_inverse_dct`. The shared DSP adapter supports
2..32 power-of-two rectangular dimensions, QP0..63 and dependent quantization.
It parameterizes the existing HEVC inverse scaling and embeds rectangular
frequency grids into the existing square DCT-II kernels. Nested DCT bases and
fixed inverse-pass rounding/clipping make this exact; no duplicate DCT kernel
or encoder change is introduced. Existing own-stream square calls are unchanged.

A direct i64 matrix/scaling oracle checks scalar and AVX2 across all 25 shapes,
QP0/5/22/37/63, dependent quantization on/off and three coefficient patterns.
Checkasm adds all 25 shapes x 64 QPs x two quantization modes with output guards.
All 2,051 CodingToolsSets_A inverse residual blocks match VVdeC exactly, before
joint-component mixing/prediction. The ignored corpus test pins their oracle
fingerprint as well as the prior syntax fingerprints. The first comparison
caught a duplicated PPS chroma offset in the new QP consumer; `SliceHeader`
already stores the PPS+slice sum, so the consumer now adds it only once.

Evidence: `reference-residuals.trace`, `native-residuals-fixed.trace`,
`compare_residuals.py`, `residual-unit.log` in the existing work directory.
VVdeC reconstructs some blocks in a different order; the comparison pairs
picture/plane/position/geometry and then compares every residual sample.
General pixel reconstruction remains explicitly unsupported, so coverage is
still 0/9. Next: rectangular prediction/reference gathering, CCLM, joint chroma
mixing, and the general intra deblocking control needed by CodingToolsSets_A.

All six own-stream instruction checks retain the same MD5 and remain below
the frozen baseline. This build includes intervening integration changes, so
these reductions must not be attributed solely to rectangular inverse support.

| Check | Baseline | Inverse-residual build | Change |
| --- | ---: | ---: | ---: |
| static / 22 | 223,178,685 | 213,736,724 | -4.231% |
| static / 48 | 77,465,513 | 74,189,602 | -4.229% |
| pan / 22 | 303,398,256 | 292,473,468 | -3.601% |
| pan / 48 | 83,726,129 | 80,776,213 | -3.523% |
| key-only / 22 | 159,131,895 | 151,440,119 | -4.834% |
| key-only / 48 | 49,374,202 | 47,656,813 | -3.478% |

Binary SHA-256 `8d28e36154d1dd21041673b8a06e7e99e034ebd0c11bb747c983c09b8e8f0680`.
Evidence: `inverse-own-guard.log`, `inverse-key-guard.log`, `inverse-unit.log`.
Quick CI passes with 933,695 host AVX2 checkasm cases, workspace clippy/tests,
layering and VP9/AV2 browser smoke (`inverse-quick-ci.log`).
