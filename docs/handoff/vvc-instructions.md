# VVC instruction profile and scan-table optimization

Integrated branch: `feature/h266-experimental`; SIMD commits are `778d9598`
and `b8c3cbf4` (same tracked codec/DSP contents as the tested SIMD branch).
The main checkout is untouched. Native NEON validation is recorded in
[vvc-simd.md](vvc-simd.md).

## Method

At the user's request, this is instruction profiling only. No wall-clock speed,
BD-rate or quality-parity result is claimed. The workstation was busy.

`tools/dev/vvc_instruction_probe.py` uses the existing `nceval.point` engine,
CPU slots and full decoder gates. Reconstruction and decoded frames stay in
pipes; only compressed streams and Callgrind reports are retained. Each case
encodes one key frame, then a separate identical key plus two P frames. Mean P
cost is `(instructions_3_frames - instructions_1_frame) / 2`. Process setup,
input/output and reconstruction writes are included, so this is a diagnostic,
not a kernel-only measure or a representative long-stream average.

Cases use the existing quick360 clips at 640x360, QP 48, 30 fps, key period 300,
and the codecs' other default settings. Valgrind is 3.26.0. Binary hashes, source
manifest entries, reconstruction hashes and bitstream hashes are recorded in
`metadata.json` and `instructions.json` under each result directory. The
shared gate checks encoder reconstruction against our decoder and both external
decoders (FFmpeg/VVdeC for VVC, FFmpeg/HM for HEVC).

## Findings and exact optimization

The original static keyframe profile spent 16.19% of instructions in the grouped
scan iterator, 3.12% in scan construction and 0.82% in diagonal construction,
before allocator costs. The coefficient syntax rebuilt identical fixed scan
orders for each transform and each estimated candidate.

`nc-vvc/src/scan.rs` now prepares immutable diagonal/grouped tables at compile
time for the supported 4/8/16/32 transforms. This follows the existing codec
pattern of precomputed scans. Both coefficient encoding and decoding use the
same tables. No candidate, coefficient, syntax choice or shared-engine decision
is skipped; there is no new speed heuristic or standalone picture pipeline.

Static clip `static_chirla_s000c3_360p`:

| VVC diagnostic | Before scan tables | After scan tables | Change |
| --- | ---: | ---: | ---: |
| Key encode, instructions | 898,407,537 | 689,647,423 | −23.24% |
| Key + 2 P, instructions | 1,035,896,343 | 813,299,732 | −21.49% |
| Estimated mean P, instructions | 68,744,403 | 61,826,154.5 | −10.06% |

Both the one-frame and three-frame bitstream SHA-256 hashes and reconstruction
hashes are unchanged across the optimization. The original streams passed full
external gates; unchanged streams reused the verified-stream cache while our
decoder was checked again. This is evidence for this short clip/QP, not a claim
of those percentages on all content or of equivalent wall-clock speedups.

A second, moving clip (`pan_jaad_0117_360p`) after the optimization uses
660,052,370 instructions for the key and 817,589,156 for key + 2 P, giving
78,768,393 mean P instructions. Both streams pass full VVC decoder gates. There
is no before/after reduction claim for this clip.

For diagnostic context, the existing HEVC implementation on the static case
used 83,151,314 key instructions and 7,909,105.5 estimated mean P instructions.
Those streams pass FFmpeg/HM/own-decoder gates, but defaults and compression
choices differ: equal QP is **not matched quality**, so these figures do not
establish a quality-adjusted speed ratio or codec parity.

## What to optimize next

After scan preparation is removed, the static three-frame profile's largest
self costs are intra reference preparation/prediction control (15.01%) and
intra candidate evaluation (10.45%). The dispatched intra pixel kernel is
4.58%; deblocking pixel kernels are below 1%, while filter traversal is 4.59%.
Forward/inverse transforms and coefficient-context work remain significant.

Subtracting key self costs separates the P-frame priorities: shared SAO
statistics cost 12.71M instructions per static P (20.6% of its estimated total)
and 12.63M per moving P (16.0%); VVC deblocking traversal costs 6.66M (10.8%)
and 9.33M (11.8%) respectively. These are control/statistics costs, not evidence
that another deblocking SIMD kernel is missing. `p-self.json` records the
function-level differences, parsed with the existing Callgrind parser.

For key latency, investigate preparing intra reference edges once per
block/plane and reusing candidate scratch buffers/context storage. For sustained
P throughput, investigate exact reductions in shared SAO statistics work and
filter-edge traversal first. Sampling/skipping SAO needs quality evaluation
before adoption; this instruction-only study does not authorize a quality claim.
Keep source-neighbor planner estimates distinct from reconstructed-neighbor
coding, and keep all partition/motion/intra-versus-inter decisions in the
shared engine. Profile separately before considering any candidate pruning.

## Reproduce and validation

Results live under `~/nanocodec-data/work/h266/`:

- `instructions-static/`: integrated SIMD baseline, VVC and HEVC.
- `instructions-static-scans/`: VVC with precomputed scans, same static input.
- `instructions-pan-scans/`: second VVC content case.
- Each contains raw `.callgrind` profiles, `.self.txt` annotations and JSON records.

```sh
export NC_NANOCODEC_BIN="$HOME/nanocodec-data/targets/h266-experimental/release"
export NC_WORK="$HOME/nanocodec-data/work/h266"
export PATH="$HOME/nanocodec-data/work/h266/vvdec/bin/release-static:$PATH"
python3 tools/dev/vvc_instruction_probe.py \
  --cli "$NC_NANOCODEC_BIN/nanocodec" --codecs vvc \
  --output "$NC_WORK/instructions-recheck"
```

The probe bounds each instrumented encode to four minutes and checks the shared
disk budget. It can select another quick360 clip with `--clip`.
Final validation of the integrated SIMD plus scan-table change passes:

- `tools/ci/check.sh --quick`: workspace format/clippy/tests, host checkasm,
  layering and browser WASM smoke (`work/h266/integrated-ci.log`).
- All 73 streams / 662 pictures match FFmpeg/VVdeC and reconstruction in the
  expanded external suite (`work/h266/scan-conformance.log`).
- VVC all-target clippy with warnings denied passes on aarch64 and
  wasm32-wasip1 (+simd128), log `work/h266/scan-cross.log`.
- The new scan-order test checks the normative 4x4 order, full coefficient
  coverage and group boundaries; existing coefficient/roundtrip tests pass.
- The profiling tool was exercised on all eight retained full-gated points;
  no raw video files were written. Native NEON validation above applies to
  the integrated SIMD base; the subsequent scan-only change is cross-checked.
