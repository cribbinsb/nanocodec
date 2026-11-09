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
comparisons, not a general VVC implementation. This checkpoint establishes a
reproducible corpus, runner, and metadata/streaming foundation. It does not
claim general SPS, multi-slice, B-frame, monochrome or advanced-tool support.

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
| 8b400_A_2 | monochrome | 49 | unsupported NAL type |
| 8b400_B_2 | monochrome | 49 | unsupported NAL type |
| 8b420_A_2 | 4:2:0 | 49 | unsupported NAL type |
| 8b420_B_2 | 4:2:0 | 49 | unsupported NAL type |
| CodingToolsSets_A_2 | 4:2:0 | 2 | canonical SPS dimension parser |
| CodingToolsSets_B_2 | 4:2:0 | 9 | canonical SPS dimension parser |
| LOSSLESS_A_3 | 4:2:0 | 100 | canonical SPS dimension parser |
| QUANT_C_2 | 4:2:0 | 3 | canonical SPS dimension parser |
| QUANT_D_4 | 4:2:0 | 3 | canonical SPS dimension parser |

“Dimension parser” means the fixed-prefix parser fails on general SPS syntax;
it is not evidence that the official stream has invalid dimensions.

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

## Remaining decoder implementation

1. General bounded SPS/PTL/PPS parsing, explicit 8-bit enforcement, parameter-set
   IDs, picture/slice headers and non-VCL parameter NALs. Preserve the own-stream
   path and measure it at every stage.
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
and own-stream instruction profiles. Fifteen VVC unit tests pass (one external
suite ignored by default), four runner regression tests pass, and nc-vvc/nc-cli
all-target host clippy passes. Landing runs the complete required quick CI and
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

