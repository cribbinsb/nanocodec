# VVC decoder conformance: 8-bit Main

Worktree `~/nanocodec-data/worktrees/vvc-dec-conformance`, branch
`vvc-dec-conformance`; own-stream cost baseline is integration `796367cb`. Target directory
`~/nanocodec-data/targets/vvc-dec-conformance`. Four build jobs maximum;
`CARGO_BUILD_JOBS=4 BUILD_JOBS=4`. Land only with `tools/dev/land.sh`.

## Objective and current status

**2026-11-15: coverage beyond the nine official streams (8-bit VTM and VVenC
streams, tool by tool) is tracked in [vvc-foreign-corpus.md](vvc-foreign-corpus.md).**

The user requested native decoder support for the official 8-bit Main streams,
without a material slowdown decoding our streams (the user explicitly allows a very small increase). No 10-bit decoder support. The VVC
encoder, AV1 decoder, AV2 encoder, DSP CDEF/deblocking and presets are owned by
other agents and were not changed.

**Current official result: 9/9, all 313 pictures MD5-exact (2026-11-10).**
All nine pinned 8-bit streams pass through the public decoder and shared DSP,
including monochrome, general B pictures, BDOF and DMVR. No 10-bit output support
was added. This is conformance to this pinned nine-stream selection, not a claim
of supporting every VVC stream or later conformance edition. Own-stream hashes
and instruction counts are checked separately; see the final checkpoint below.

The following implementation notes record earlier checkpoints chronologically;
their partial suite totals describe those checkpoints, not current coverage.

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
| 8b400_A_2 | monochrome | 49 | **pass: official MD5** |
| 8b400_B_2 | monochrome | 49 | **pass: official MD5** |
| 8b420_A_2 | 4:2:0 | 49 | **pass: official MD5** |
| 8b420_B_2 | 4:2:0 | 49 | **pass: official MD5** |
| CodingToolsSets_A_2 | 4:2:0 | 2 | **pass: official MD5** |
| CodingToolsSets_B_2 | 4:2:0 | 9 | **pass: official MD5** |
| LOSSLESS_A_3 | 4:2:0 | 100 | **pass: official MD5** |
| QUANT_C_2 | 4:2:0 | 3 | **pass: official MD5** |
| QUANT_D_4 | 4:2:0 | 3 | **pass: official MD5** |

The original baseline failed before picture syntax, at canonical SPS checks or
APS NAL rejection. General coding-tree and reconstruction support now covers
all nine selected streams.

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


## General intra reconstruction: first official pass

CodingToolsSets_A_2 now passes the official whole-stream MD5 (two pictures).
The full manifest remains **1/9**, with all eight unsupported streams counted
as failures. The fetcher reverified the same nine 8-bit selections/274 exclusions.

New rectangular prediction retains existing square SIMD dispatch and reuses
ISP's planar/DC equations without changing the ISP kernel body. Wide-angle
mapping, fractional luma/chroma interpolation and PDPC live in shared DSP.
CCLM downsampling/model arithmetic and joint-chroma mixing are shared DSP too;
the decoder only gathers references, selects templates and orchestrates the
existing shared Picture and reconstruction kernels. Two-sample chroma edges
have a bounded scalar residual-adder fallback; larger edges use the existing
SIMD residual adder. No encoder or DSP deblocking kernel was modified.

General reference availability follows coding order independently for luma and
chroma. General intra deblocking derives edge strengths, per-side reach and
mapped/joint chroma QPs from those trees, then calls the existing dispatched
filters (or the existing one-sample scalar filter for 4-sample blocks). General
pictures now enter the ordinary decoder output/recycling path and respect the
PPS conformance window. Unsupported tools still fail before entropy decoding.

Independent VVdeC evidence: all 2,840 ordinary prediction blocks match with
prepared references; all 3,466 reconstructed luma/chroma blocks match before
filtering, including CCLM and joint chroma. The ignored corpus test pins the
unfiltered reconstruction fingerprints as well as syntax/residual fingerprints.
Small independent rectangular fixtures run in ordinary tests. The optional
`official_prepared_predictions` test reads `NC_VVC_PRED_TRACE`; setting
`NC_VVC_RECO_TRACE` enables per-block comparison in `official_intra_syntax`.
Private oracle traces contain prediction samples or block hashes, not decoded
video files. Evidence: `reference-pred.trace`, `reference-reco.trace`,
`pred-oracle-test.log`, `pred-corpus-test.log`, `pred-conformance.json`.

Next: extend CodingToolsSets_B to inter coding trees, reference lists and B
pictures; then additional prediction/transform/filter tools and larger CTUs
for the remaining vectors, and true monochrome output. General CTU64/128 and
64-point inverse transforms are still unsupported. Rebase against the VVC
quality agent's affine work, and preserve the own-stream fast path.


### Current-integration own-stream guard

The old frozen encoder's streams are no longer accepted by the current
integration baseline itself (`legacy-baseline.log`), independently of this
change. This checkpoint therefore compares an isolated build of integration
`796367cb` against the candidate on identical streams encoded by that baseline.
The four three-frame streams pass the shared full FFmpeg/VVdeC/own-decoder gate;
key-only checks use their identical first-picture prefixes. Every baseline and
candidate decoded MD5 matches. Executable copies have equal-length paths to
reduce allocator/startup differences in whole-process instruction counts.

| Check | Integration baseline | Intra candidate | Change |
| --- | ---: | ---: | ---: |
| static / 22 | 186,083,830 | 186,141,061 | +0.031% |
| static / 48 | 57,295,187 | 57,337,588 | +0.074% |
| pan / 22 | 261,824,047 | 261,882,314 | +0.022% |
| pan / 48 | 57,472,943 | 57,504,086 | +0.054% |
| key-only / 22 | 144,260,931 | 144,209,452 | -0.036% |
| key-only / 48 | 42,205,399 | 42,224,670 | +0.046% |

The user explicitly permits a very small slowdown: this guard is within
−0.036% to +0.075%. These are whole-process instruction diagnostics, not native
wall-clock measurements. Baseline SHA-256
`061d0745b5f56a3838dbfb608856b2831faac19460413b4f568021c113919989`;
candidate `c051e1d8c6e46f42b6636f21252cc20db63dfbddec314316f9092c881e128c50`.
Evidence/scripts: `pred-current-own-guard.log`, `pred-current-key-guard.log`,
`current-own-guard.json`, `current-key-guard.json`, `own_guard_current.py`,
`key_guard_current.py` in the existing evidence directory. The baseline's
isolated worktree/target is `vvc-dec-conformance-cost-base`; its frozen executable
is `nanocodec-before-intra` and the candidate is `nanocodec-after--intra` there.

Landing completed on integration at `78a73854` (implementation `2c4d8485`,
cost-guard follow-up `24113a98`), rebased onto `d73674c2`. Required host clippy,
workspace tests, 1,056,569 AVX2 checkasm cases, layering and VP9/AV2/VVC browser
smoke tests all pass (`pred-land.log`). CodingToolsSets_B contains one I picture
and eight **P** pictures (not B pictures), with up to four active L0 references;
this is the next bounded target before general B-picture support. Local dual-tree
mode constraints and multi-reference spatial/history candidates are needed.


## General P-picture checkpoint (2026-11-10)

CodingToolsSets_B_2 now passes all nine pictures against the official MD5
`ef5596c9a128c97b9511c215a12dbc35`. General P syntax supports single-tree
QT/BT/TT, local dual-tree mode constraints, skip/merge/AMVP and multiple short-term
L0 references. Motion derivation uses the existing sixteenth-sample vector type;
prediction, inverse residuals and filtering use existing shared DSP kernels.
The bounded general reference buffer extends picture borders before interpolation,
including row-alignment padding. The own-stream decoder path is preserved.

Independent pinned VVdeC checks cover all 1,467 coded coefficient blocks and
1,695 inter-block vectors/reference selections, plus complete filtered-picture
fingerprints for every picture. The downloaded-corpus regression runs through
reference retention, prediction and deblocking; optional trace comparisons also
check individual unfiltered blocks. Four additional motion-list/storage tests
cover reference-picture matching, history order, merge averaging/zero candidates
and signed 18-bit MVD wraparound. Host clippy passes; 52 ordinary VVC unit tests
and all three official-corpus tests pass. Evidence is `inter-*.log` and
`inter-conformance.json` in the existing evidence directory.

Next bounded target: QUANT_C_2/QUANT_D_4 and LOSSLESS_A_3. They use CTU128,
32-point maximum transforms, transform skip/BDPCM, MRL and MIP, with no ALF/SAO
or LFNST/MTS. All begin with QP-zero intra pictures and transform-skip residual
syntax disabled. Larger dual-tree traversal and their intra/transform syntax
must be implemented before their inter pictures. The four 8b4xx streams also
need the general filtering, transform and motion tools; monochrome output
remains separate work. Header inventory: `next-headers.log`.


P-checkpoint own-stream guard: all six decoded hashes remain exact against the
same integration baseline. Instruction changes are −0.0343% to +0.0693%:
static Q22 186,131,269; static Q48 57,334,874; pan Q22 261,864,736;
pan Q48 57,497,288; key Q22 144,211,538; key Q48 42,226,756.
Candidate SHA-256 `179d9b2989bed7eaf9211ab8652e704cfd793b4a2459c442a6edcd642190e2a4`.
Scripts `own_guard_inter.py` / `key_guard_inter.py`, reports
`inter-own-guard.json` / `inter-key-guard.json`, frozen executable
`nanocodec-after--inter`; the baseline executable and counts are unchanged.


The P checkpoint landed as `633b9cf9`, with scoped host clippy/tests, layering
and VP9/AV2/VVC WASM smoke tests passing (`inter-land.log`). Work continued
immediately on the lossless/quantization streams.

## Extended intra reconstruction checkpoint (`e7241654`)

General CTU128 dual-tree traversal now switches luma/chroma within each 64x64
region. Added BDPCM, matrix intra prediction (MIP), reference lines 1/2, and
transform skip with ordinary residual syntax. Pixel arithmetic lives in
`nc-dsp`; inverse transform skip calls the existing dispatched HEVC dequantizer.
The decoder keeps its existing coding-tree/CABAC/reference framework and uses
shared ordinary MPM syntax whenever reference-line signalling permits it.

The first LOSSLESS_A_3 picture parses 4,751 coding units, including 263 MIP
and 357 displaced-reference-line units. Every unfiltered reconstructed block
matches pinned VVdeC, and complete filtered-picture FNV is
`31cd1f8d02120dd5` (149,760 bytes, independently captured through a pipe).
Seventy-two small prepared-edge MIP cases and a displaced-line case are checked
in for ordinary tests. Inverse transform skip has an independent wide-integer
scaling test and scalar/SIMD checkasm coverage over every QP, 2..32 rectangles
and all differential directions. This is not a full LOSSLESS stream pass:
its subsequent B pictures remain unsupported; the suite target remains 2/9.

QUANT_C's first picture additionally needs implicit transform-tree splits,
implemented in the following checkpoint using the existing `transform_tree`
geometry and shared `nc_encoder::Block`. CU geometry remains available for
prediction/context decisions, with separate per-TU residual/skip/joint state. General 64-point inverse transforms
remain explicitly rejected. Current scratch oracle evidence:
`lossless-intra-syntax.trace`, `lossless-intra-pred.trace`,
`quant-d-intra-syntax.trace`, `extended-corpus.log`, `extended-unit.log`.

QUANT_D_4's first intra picture also matches the reference decoder (599,040
bytes, MD5 `18cfb534accf1ab2362acd56d46f4c67`, FNV `cd1a5f19fca74cdf`);
its two B pictures remain unsupported. This is covered by the same downloaded
extended-intra regression. `extended-conformance.json` records the full suite
at 2/9 and those partial outputs separately from passes.

Extended-intra host clippy and 111 DSP / 52 VVC ordinary tests pass.
AVX2 checkasm passes 1,061,405 cases (`extended-checkasm.log`). All six
own-stream hashes remain exact; instruction counts against the same frozen
integration baseline are below. These are instruction diagnostics, not timings.

| Check | Extended-intra candidate | Change |
| --- | ---: | ---: |
| static_chirla_s000c3_360p / 22 | 186,183,657 | +0.0536% |
| static_chirla_s000c3_360p / 48 | 57,340,746 | +0.0795% |
| pan_jaad_0117_360p / 22 | 261,921,994 | +0.0374% |
| pan_jaad_0117_360p / 48 | 57,502,395 | +0.0512% |
| key / 22 | 144,255,997 | -0.0034% |
| key / 48 | 42,232,334 | +0.0638% |

Candidate SHA-256 `197129cdf844f9938f35d690b98edf4cae538249ae5b363374a339840d10fc2b`;
frozen executable `nanocodec-after--extin`. Scripts `own_guard_extended.py` /
`key_guard_extended.py`, reports `extended-own-guard.json` /
`extended-key-guard.json` preserve the measurements.

## General transform-unit checkpoint (in progress)

General CUs now retain separately ordered transform units, reusing the existing
32-point transform partitioner. Prediction reference availability and deblocking
boundary strengths advance per TU; mode selection/context metadata remains per CU.
CTU128 transform order visits each 64x64 quadrant before its neighbour.
QUANT_C_2 now reconstructs its entire first picture exactly: 1,382,400 bytes,
MD5 `69294cfeb255b8494f11b2f90c40d9a9`, FNV `f3ec06cff4d8ca64`. Its 61 split
chroma CUs are covered by the downloaded extended-intra regression, alongside
LOSSLESS_A_3 and QUANT_D_4. General 64-point inverse transforms remain unsupported.

The next blocker is B-picture decoding. QUANT_C/D decode in POC order 0,2,1.
POC2 uses B CABAC initialization, one reference in each list (both POC0); POC1
uses swapped P initialization, with two active references in each list. Temporal
MVP is enabled; BDOF, DMVR and PROF are disabled in these pictures. Full stream
passes require both-list motion derivation and output reordering, not merely
accepting B slice headers.

Host clippy and all 57 ordinary VVC tests pass. Downloaded intra/P and extended
intra regressions pass. Release suite remains 2/9 (`tunit-conformance.json`),
with all three extended first pictures emitted before rejecting B syntax.
All six own-stream hashes match the frozen baseline; instruction diagnostics:

| Check | Transform-unit candidate | Change |
| --- | ---: | ---: |
| static_chirla_s000c3_360p / 22 | 186,318,611 | +0.1262% |
| static_chirla_s000c3_360p / 48 | 57,352,231 | +0.0996% |
| pan_jaad_0117_360p / 22 | 261,968,710 | +0.0553% |
| pan_jaad_0117_360p / 48 | 57,509,025 | +0.0628% |
| key / 22 | 144,296,691 | +0.0248% |
| key / 48 | 42,241,196 | +0.0848% |

Candidate SHA-256 `3a254cfcaea126461861ec15c6902af312eab139eda92725f366dfb593bb7a73`; frozen executable
`nanocodec-after--tunit`, reports `tunit-own-guard.json` / `tunit-key-guard.json`.

## General B-picture work (in progress)

The public decoder/CLI now pass **5/9** official streams: CodingToolsSets_A/B, LOSSLESS_A_3
and QUANT_C_2/QUANT_D_4 (`bidir-conformance.json` in the scratch evidence directory).
All three QUANT_D pictures match independently captured reference hashes. Its
POC2 unfiltered reconstruction also matches all 11,999 reference regions; POC1
matches 393 regions. General pictures now retain both reference lists and
collocated motion; streaming output drains in display order, following the
existing HEVC `next_output`/`flush` pattern. Canonical own streams keep their
existing decoder path.

B/P/I context initialization, affine and translational AMVP, spatial/history/
temporal merge, MMVD, BCW, CIIP, geometric blending and subblock temporal motion
reuse the existing vector/model, shared interpolation and weighted-prediction
kernels. General CU/TU reconstruction remains in the existing decoder modules.
The shared DSP adds unclipped 14-bit interpolation and geometric weight blending.

LOSSLESS_A_3 passes all 100 pictures after retaining motion metadata for inactive
RPL entries that become collocated references in later pictures. The four
8b400/8b420 streams still reject unsupported tools. The B changes landed as `64132204` after the complete landing checks. Own-stream instruction
diagnostics below cover the rebased candidate.

QUANT_C also matches all three per-picture reference hashes and all 33,971 /
36,785 unfiltered B reconstruction regions. Its fixes preserve both inherited
affine directional slots when they come from one CU, and ignore inherited BCW
for CIIP's inter average. Both are covered by downloaded-corpus regressions;
the affine ordering also has a small independent unit regression.

Current host checks: 115 DSP unit tests, 61 VVC unit tests and 12 VVC integration
tests pass (`b-unit-tests.log`); downloaded QUANT_C/D reference checks pass.

All six frozen own-stream hashes remain exact. The shared streamed point engine
also gates the four three-picture streams against both reference decoders.
Whole-process Callgrind instruction diagnostics against the same baseline:

| Check | B-picture candidate | Change |
| --- | ---: | ---: |
| static_chirla_s000c3_360p / 22 | 186,285,025 | +0.1081% |
| static_chirla_s000c3_360p / 48 | 57,342,765 | +0.0830% |
| pan_jaad_0117_360p / 22 | 261,970,728 | +0.0560% |
| pan_jaad_0117_360p / 48 | 57,502,493 | +0.0514% |
| key / 22 | 144,352,199 | +0.0633% |
| key / 48 | 42,253,914 | +0.1149% |

Candidate SHA-256 `6d7a9ac00193287ea1edfb9590d68b1693f9cb2cb5b4b51abad0ee8596912f00`;
frozen executable `nanocodec-after--bidir`, reports `bidir-own-guard.json` /
`bidir-key-guard.json`, complete log `bidir-validation.log`. These are instruction
counts, not timing benchmarks. The 5/9 public result is `bidir-conformance.json`.


## General intra tools checkpoint (`b969d99e`, 2026-11-10)

The first I picture of each remaining stream now matches pinned VVdeC through
all reconstruction and filtering stages. This is **not** four more conformance
passes: their B pictures still need SBT, BDOF/DMVR/PROF and inter LMCS.

Shared DSP now supplies 64-point and narrow DCT-II, DST-VII/DCT-VIII, LFNST,
rectangular/ISP prediction up to 64, nonlinear and chroma ALF, CCALF, SAO band
filtering, and 8-bit LMCS mapping/chroma residual scaling. Existing small DCT
and ordinary intra/linear ALF paths retain their dispatched kernels. Decoder
control uses the existing coding tree, CABAC, transforms, reconstruction and
filter framework. The encoder ISP partition helper remains unchanged.

First-picture independent evidence (`general-intra-first-reference.json`):

| Stream | Unfiltered regions | Final 4×4 regions | Reference output MD5 |
| --- | ---: | ---: | --- |
| 8b400_A_2 | 4,137 | 24,960 | 93069db43d8c485959b3013fe1785e58 |
| 8b400_B_2 | 15,552 | 129,600 | 4074815eab22a17506466e38d360a2f0 |
| 8b420_A_2 | 6,066 | 37,440 | a6727fa1969db5eb70bd829253862028 |
| 8b420_B_2 | 21,737 | 194,400 | 11cc75fb307c6ae38bf74e96c10e90ad |

`official_general_intra_reconstruction` checks an independent complete-picture
fingerprint without needing the scratch trace. Set `NC_VVC_GENERAL_STREAM` to
one of these names and run with `--ignored --nocapture`. Optional
`NC_VVC_GENERAL_RECO_TRACE` compares each region at reconstruction, deblock and
final output; `NC_VVC_TRACE_UNITS=1` traces syntax decisions. The first-picture
prefixes and `mono-{a,b}` / `chroma-{a,b}-first-pred.trace` are under the scratch
work directory, not the repository. No decoded pixel files are retained.

Notable normative fixes: tall-block LFNST wide angles subtract 67, unlike
prediction's 65; ISP subpartitions of width/height below four constrain deblock
lengths; CCLM is forbidden for an unsplit 64×64 luma CU using ISP. LMCS chroma
scaling uses cached VPDU neighbour averages and signed symmetric rounding.

Release CLI output matches all four reference first-picture MD5s, including
monochrome byte counts. The full official gate remains 5/9, with the other four
now reaching their unsupported B tools. Host unit tests and all eight downloaded
`official_` regressions pass; clippy is clean. Six frozen own-stream outputs stay
MD5-exact. Whole-process instruction counts against the pre-intra baseline:

| Check | Instructions | Change |
| --- | ---: | ---: |
| static_chirla_s000c3_360p-q22 | 186,303,945 | +0.1183% |
| static_chirla_s000c3_360p-q48 | 57,352,196 | +0.0995% |
| pan_jaad_0117_360p-q22 | 261,982,970 | +0.0607% |
| pan_jaad_0117_360p-q48 | 57,518,563 | +0.0794% |
| key-q22 | 144,315,220 | +0.0376% |
| key-q48 | 42,250,236 | +0.1062% |

Candidate SHA-256 `91ae0c1991055d548eed905e10fd58686555ac65f1d1254e0db56f43cb4b722b`,
frozen as `nanocodec-after-general-intra`. Reports: `general-intra-conformance.json`,
`general-intra-first-cli.json`, `general-intra-own-guard.json`; validation log
`general-intra-validation.log`. These are instruction counts, not timing runs.


## SBT / affine PROF checkpoint (2026-11-10)

All 49 pictures of each remaining stream parse with valid CABAC termination
(196 total). `official_general_inter_syntax` checks this; select the stream via
`NC_VVC_GENERAL_STREAM`. `NC_VVC_GENERAL_FRAMES` optionally bounds the prefix.

The first I and B pictures (POC 0/16) now match independent VVdeC fingerprints
for all four remaining streams. SBT uses the existing CU prediction and shared
primary transforms. Its full-CU prediction is reused for the coded residual
region, preserving the affine chroma grid for two-sample-wide residuals. Filter
control represents the uncoded region's true extent, including three-quarter
regions. SBT coefficient zero-out retains original scan/context geometry while
omitting the forbidden high-frequency groups. Explicit MTS/transform skip are
suppressed where required.

Affine PROF uses a shared DSP kernel and the existing high-precision MC/weighted
combination path. The shared affine model exposes derivatives and the normative
bidirectional bandwidth bound; its existing uni-prediction entry point is
unchanged. Inter LMCS maps the prediction before CIIP blending and reuses the
existing inverse-picture mapping and VPDU chroma scaling.

| Stream | First two pictures' reference MD5 |
| --- | --- |
| 8b400_A_2 | 9e18e24836f0bf67cde3f26ebb37247c |
| 8b400_B_2 | bf3d4a22ea032e3c1459ec43718638d0 |
| 8b420_A_2 | 1f40a902a92f0264a5767c13e22e05e6 |
| 8b420_B_2 | ee96a2b2f0fd776990f21fc1946c8757 |

`official_general_first_b_picture` drives the public decoder and output reordering
against these independent fingerprints. Current host clippy, unit tests, all four
new first-B tests and all ten downloaded official regressions pass
(`sbt-prof-regressions.log`). These are prefix checks, **not additional complete
conformance passes**. Remaining implementation: BDOF and DMVR, including their
reference padding and temporal-motion interactions. Production still rejects
pictures requiring these refinements explicitly.

Release CLI output also matches the four first-two-picture MD5s. Full official
result remains 5/9; the remaining streams now reach BDOF/DMVR reconstruction.
Six frozen own-stream hashes remain exact. Whole-process Callgrind counts
against the same pre-intra baseline (including intervening integration changes):

| Check | Instructions | Change |
| --- | ---: | ---: |
| static_chirla_s000c3_360p-q22 | 186,026,589 | -0.0308% |
| static_chirla_s000c3_360p-q48 | 57,125,215 | -0.2967% |
| pan_jaad_0117_360p-q22 | 261,817,655 | -0.0024% |
| pan_jaad_0117_360p-q48 | 57,336,083 | -0.2381% |
| key-q22 | 143,979,512 | -0.1951% |
| key-q48 | 42,091,482 | -0.2699% |

Candidate SHA-256 `ce677462e121dab5c8e07208aa5255ded476ddac83f628f07e7013784bef932b`,
frozen as `nanocodec-after-sbt-prof`. Reports `sbt-prof-conformance.json`,
`sbt-prof-first-cli.json`, `sbt-prof-own-guard.json`; log `sbt-prof-validation.log`.
These are instruction-count diagnostics, not timing benchmarks.

The shared PROF kernel additionally has eight checked-in independent prepared
fixtures. An optional `prepared_prof_matches_reference` test reads
`NC_VVC_OPTICAL_TRACE` captured from VVdeC (input samples, model corrections and
output), isolating arithmetic from motion/reference gathering. All 822 captured
PROF blocks from the 1080p monochrome prefix match (`prof-kernel-test.log`).


## BDOF / DMVR and complete pinned suite (2026-11-10)

The complete pinned suite passes **9/9, all 313 pictures**. Both monochrome
streams and both general 4:2:0 streams match their complete official MD5s, not
just prefixes. `refinement-conformance.json` and `refinement-check.log` under the
scratch work directory record the run. The independent reference is the same
pinned BSD-Clear VVdeC used to verify the manifest; no reference pixels were
written to disk.

BDOF and DMVR are shared `nc-dsp` operations called by the existing decoder's
motion/reconstruction path. BDOF reuses optical-flow gradient arithmetic with
PROF. DMVR searches 16×16-or-smaller regions over shared bilinear predictions,
then existing interpolation applies the original merge-window padding. Spatial
motion, HMVP and deblocking retain unrefined vectors; temporal motion storage
receives the refined vectors. PROF retains its small stack padding buffer.
The 10-bit intermediate bilinear values represent 8-bit source pixels; they do
not introduce 10-bit decoding.

Independent prepared-reference comparisons covered 588 BDOF regions and 2,582
DMVR regions. Six BDOF and seventeen DMVR fixtures are checked in, covering
rectangles, fractional corrections, search boundaries and BDOF eligibility.
The ordinary shared DSP tests and host clippy passed. The public-decoder
`official_general_refined_b_pictures` checks a three-picture monochrome prefix;
its stream, length and expected FNV can be overridden with
`NC_VVC_GENERAL_STREAM`, `NC_VVC_GENERAL_FRAMES`, `NC_VVC_PREFIX_HASH`.

The last two full-stream mismatches came from comparing motion across an
uncoded transform-only boundary inside a geometric CU. H.266 boundary strength
allows residuals there, but motion comparison requires a CU or coding-subblock
boundary. `official_geometric_transform_edge_deblocking` fixes the 4:2:0 A
three-picture prefix and independent reference fingerprint in a regression.
Optional `NC_VVC_GENERAL_RECO_TRACE` now checks pre-filter, post-deblock and final
regions by POC through the public decoder; these hooks exist only in test builds.

All six frozen own streams remain hash-exact. Whole-process Callgrind counts
against the original pre-intra baseline, including intervening integration
changes and the separately landed deblocking optimization:

| Check | Instructions | Change |
| --- | ---: | ---: |
| static_chirla_s000c3_360p-q22 | 185,191,463 | -0.4796% |
| static_chirla_s000c3_360p-q48 | 56,717,639 | -1.0080% |
| pan_jaad_0117_360p-q22 | 260,504,387 | -0.5040% |
| pan_jaad_0117_360p-q48 | 56,900,231 | -0.9965% |
| key-q22 | 143,889,607 | -0.2574% |
| key-q48 | 41,858,389 | -0.8222% |

Candidate SHA-256 `eb719a1f96b31cbb9db5032cb174c01a8ca3297cd477cb2a4c19dac226675bda`,
frozen as `nanocodec-after-refinement`. Reports `refinement-own-guard.json` and
`refinement-own-guard.log`. These are instruction counts, not timing benchmarks.
All own-stream measurements decreased (0.26–1.01%); no material slowdown was
introduced. Full VVC support beyond the pinned first-edition 8-bit selection
remains a separate task.


## Decoder workspace and transform-basis reuse (2026-11-10)

After completing conformance, the user requested decoder performance work.
The general refinement controller now reuses bounded search, prediction, border
and output arrays across regions. Interior DMVR bilinear windows borrow the
reference plane directly; border windows reuse clamped scratch storage. DMVR
metadata reserves its final region count once. These changes keep the existing
motion/reconstruction path and shared DSP APIs.

An existing general-stream instruction profile identified repeated
`VvcTransformKind::basis` lookup as substantial work. The shared inverse primary
transform now computes weights once for each output coordinate and reuses them
across the orthogonal lines. The product order, rounding, clipping, zero-out and
one-dimensional ISP path retain their previous semantics. Ordinary DCT-II
blocks still use the existing SIMD-backed transform path.

This isolated bundle passes the independent primary-transform fixtures, both
three-picture public-decoder regressions and **all nine official full streams**.
All six frozen own-stream output hashes also match. Whole-process Callgrind
comparison against the exact conformance landing `876d2bd7`:

| Decode case | Baseline instructions | Candidate instructions | Change |
| --- | ---: | ---: | ---: |
| static_chirla_s000c3_360p-q48 | 56,706,586 | 56,704,341 | -0.0040% |
| pan_jaad_0117_360p-q22 | 260,418,737 | 260,416,512 | -0.0009% |
| 8b420_A_2-three | 2,218,261,707 | 1,419,932,342 | -35.9890% |
| 8b400_B_2-three | 10,382,133,658 | 7,372,102,269 | -28.9924% |

The own-stream deltas are effectively unchanged; the two official-prefix
reductions are 35.99% and 28.99%. These are instruction counts for the stated
prefixes, not timing or complete-stream speedups. This table isolates workspace
and basis reuse, before the separately developed refinement SIMD and in-place
chroma filtering changes.

Frozen baseline `nanocodec-scratch-baseline` SHA-256
`baf174494662254c99dca57bc3b4cc8b1d61863141756d44b310184fdabbb573`;
candidate `nanocodec-scratch-candidate` SHA-256
`c93f5869ffff4982f594044287aee845e370e5505d8b03ff0ef42e7ab4b5c834`.
Evidence under the existing scratch directory: `scratch-check.log`,
`scratch-conformance.json`, `scratch-compare.json` and their reproducible scripts.
The official-prefix baseline counts are reused from the SIMD agent's report
only after checking the same frozen binary hash and output MD5.


## Combined decoder performance validation (2026-11-10)

Production source `8707a169` combines bounded refinement workspaces, primary
transform basis reuse, [refinement SIMD](vvc-refinement-simd.md), and
[in-place chroma deblocking](vvc-deblocking.md). It is rebased on integration
`283d0f45`; the isolated component reports above use `876d2bd7` directly.

Host all-target clippy is clean. The 127 DSP unit, 72 VVC unit and 13 VVC
integration tests pass. All **9/9 official streams / 313 pictures** and all six
frozen own-stream output hashes remain exact. Combined checkasm passes
**1,159,912 comparisons on each of AVX2, native NEON and Node SIMD128**. The
captured VVdeC BDOF/DMVR/PROF fixtures and independent primary-transform
fixtures also pass on the Jetson and under Node WASI. Aarch64 and WASM
all-target clippy is clean.

Whole-process host Callgrind counts against the frozen `876d2bd7` baseline:

| Decode case | Baseline instructions | Combined instructions | Change |
| --- | ---: | ---: | ---: |
| static_chirla_s000c3_360p-q48 | 56,706,586 | 54,060,582 | -4.6661% |
| pan_jaad_0117_360p-q22 | 260,418,737 | 255,337,381 | -1.9512% |
| 8b420_A_2-three | 2,218,261,707 | 1,412,583,806 | -36.3202% |
| 8b400_B_2-three | 10,382,133,658 | 7,293,824,413 | -29.7464% |

The two official cases are three-picture prefixes. These are instruction
reductions, not elapsed-time speedups or performance claims for every stream.
The isolated chroma report additionally measures all six own streams; this
combined check remeasures two and hash-checks all six.

Frozen combined host binary `nanocodec-performance-candidate`, SHA-256
`18a47c0847c26507f44a66d44f043e32abef30df72caae50ad2e97beddad42c2`.
Host evidence: `performance-check.log`, `performance-conformance.json`,
`performance-compare.json` and `performance-check.sh` / `performance-compare.py`
in the existing scratch directory. Cross evidence:
`~/nanocodec-data/work/vvc-refinement-cross/cross-check.log` and
`native-check.log`, with the matching scripts and exported source revision.

Native Jetson verification of the same combined source also preserves all six
own-stream and both official-prefix hashes. User-space instruction counters,
minimum of two interleaved rounds, decrease by **1.60–4.55% on the six own
streams** and **33.75–41.94% on the two official prefixes**. The
[native table and provenance](vvc-deblocking.md#combined-native-jetson-instruction-verification)
record all eight cases and both executable hashes. This is an eight-case native
counter/hash check; the complete nine-stream conformance run is the host gate.
