# VP9 / AV2 implementation branch

> **Audit note (2026-11-08, after the c964afc merge).** Read the rest of this
> file with these corrections:
>
> - "Complete" means a standalone v1. `Vp9Backend` and `Av2Backend` set
>   `OWN_PICTURE_PIPELINE` and encode whole pictures themselves; the shared
>   engine supplies only frame type, quantizer and reference. Its partition
>   planning, motion search, mode decision, AQ and loop-filter hooks are
>   bypassed, not merely "unused analysis". Both codecs are being rewritten onto
>   the shared engine.
> - Engine parameters (`planner.*`, `motion.*`, ...) pass validation for
>   VP9/AV2 but have no effect on them; do not tune them on these codecs.
> - VP9's rate floor is high: qindex 255 still gives about 1.6 Mb/s on 720p
>   crowd (AV1: 0.45, AV2: 0.08), so CBR targets below that overshoot (800 kb/s
>   target measured 2.0 Mb/s over 60 frames).
> - The worktree and "isolated from main" statements below are historical; the
>   branch is merged into `variance-integration`.
> - Verified as stated: the BD-rate table matches `vp9-av2-v1-curves-bd.json`
>   (full / cached-verified gate), and our streams decode bit-exactly with
>   vpxdec, FFmpeg native VP9, avmdec and dav2d.

Updated 2026-11-08. Branch **`feature/vp9-av2`**, isolated worktree
`/home/mark/nanocodec-data/worktrees/vp9-av2`, rebased onto main **`0f9c7d7`**.
The basic v1 implementation and acceptance checks are complete. The current framework
includes streamed measurements, the machine-wide FIFO CPU-slot queue, native-geometry
VMAF v1 and streamed CBR. Other agents continue work in the main checkout.
See the [v1 contract](../analysis/vp9-av2-v1.md),
[initial plan](../analysis/initial-av2-vp9-plan.md) and
[AV2 subset details](../analysis/av2-subset.md).

Earlier forward-video implementation checkpoint: `3193e81` (rebased hash). Subsequent motion RD work is
tracked in [the diagnostic](../analysis/av2-motion-rd.md); entropy exploration
and model-state prerequisites are in
[the paper/source audit](../analysis/av2-entropy-exploration.md).

Both codecs have native Rust picture encoders and matching emitted-subset
decoders, CLI/WASM/demo integration, realtime rate control and independent
reconstruction checks. **These are experimental v1 implementations, not
competitive replacements for the reference encoders.** Initial quality curves
and CPU measurements below quantify the substantial remaining gaps.

## VP9: native forward video and realtime integration

Implemented tools:

- Profile 0, 8-bit 4:2:0, one tile, one temporal layer, 8×8 intra and adaptive 8×8/16×16 inter coding blocks;
  dimensions divisible by 8 and at most 4096 per axis.
- DC, vertical, horizontal and true-motion intra prediction, spatial mode
  contexts, 4×4 DCT/ADST hybrid transforms and corresponding scans.
- Lossless WHT at qindex 0; lossy inter **8×8 DCT**. Chroma uses 8×8
  transforms for 16×16 coding blocks, otherwise 4×4.
  Keyframes retain 4×4 transforms. Quantizer range is 0..255.
- LAST reference, NEARESTMV/ZEROMV/NEWMV, quarter-pel luma and corresponding chroma
  bilinear compensation, coefficient residuals and skip syntax. Effective skip
  state after zero-EOB inter blocks enters subsequent contexts. Quantized-zero
  blocks now emit explicit skip, and vectors matching the nearest predictor
  use its cheaper mode; selected quantized coefficients are cached and reused.
- Normative scalar deblocking before reference storage, including TX8 edge
  scheduling for mixed coding sizes, skip-aware internal edges and TX8 chroma. Initial strength qindex/8 is still untuned.
- Candidate-first motion search: zero/spatial candidates, bounded diamond steps,
  empirical quantizer-relative exits, then an exhaustive fallback. A failed fast
  path restores the original exhaustive traversal and tie handling.
- Shared DSP integer/subpixel distortion kernels; DSP dispatch and search
  constants initialized once per picture. Selected inter prediction is cached
  once per block for both skip checking and residual coding.
- Search controls registered as `vp9.exhaustive_search`,
  `vp9.early_sse_per_lambda` and `vp9.diamond_passes`; the threshold is fractional
  and intended for joint empirical tuning. `vp9.merge16_sse_per_lambda`
  (default 0.5, zero disables) screens 16×16 blocks using zero/nearest predictor
  error through shared DSP kernels; failed screens retain the 8×8 search path.
- Shared GOP/reference/realtime rate control through `Vp9Backend`. Its picture
  pipeline bypasses shared block analysis whose decisions it would not use.
- CLI `--codec vp9`, VP90 IVF encode/decode, CQP and CBR; evaluator adapter
  `nanocodec-vp9`; WASM encoder/own decoder and demo selection/download.
  Unsupported geometry, layers and unknown parameter overrides are rejected.
  Shared rate/analysis/scene settings are accepted; `scene.detect=1` enables the
  shared scene detector without adding analysis cost when it is disabled.

The decoder accepts the emitted subset, including legacy TX4 inter streams; it
is not a general VP9 decoder. Partitions above 16×16, broader transform/mode decisions,
stronger rate modelling and broader real-content tuning remain performance work.

## AV2: native intra and forward video

> **Superseded (2026-11-08):** AV2 now runs on the shared engine's block path;
> current state, measurements and plan are in [av2.md](av2.md). This section
> documents the earlier standalone picture encoder, still used by the
> `stream::Encoder` examples until increment I6 removes it.

AV2 uses final AVM v1.0.0 syntax, not AV1-labelled framing or a reference-library
wrapper. Implemented tools:

- Native OBU/sequence/frame headers, one tile, 8-bit 4:2:0, uniform 8×8 prediction
  blocks with legal binary partition traversal. Dimensions must be multiples of
  8; backend bounds are 4096 per axis and at most 2304 64×64 superblocks.
- DC, vertical, horizontal and Paeth intra selection, actual neighbor-dependent
  mode ordering/contexts and chroma syntax. Shared AV1 predictors were moved
  unchanged into `nc-dsp`; AV2 smooth is excluded because its formula differs.
- Four raster 4×4 luma transforms, or default 8×8 lossy luma DCT (`av2.tx8=1`; zero selects TX4),
  and one 4×4 transform per chroma plane. Native
  lossy DCT, reversible lossless WHT, AC/DC quantization and full coefficient
  coding, including EOB, magnitude extensions, Rice high ranges and signs.
- Reduced intra transform set 2 infers DCT independent of the chosen intra mode;
  it requires no mode-dependent transform-type symbol. Quantizer range is 0..255.
- Forward prediction from one distinct previous reconstruction, GLOBALMV/skip
  and opt-in NEWMV with spatial reference candidates, quarter-pel luma and
  eighth-pel chroma. Every P picture refreshes all eight reference slots.
- Bilinear prediction reuses the shared H.264 chroma SIMD kernel. Search has
  tunable early-SSE, diamond-pass and subpixel-step controls in the native path.
- Stateful native encoder/decoder with forced-key/resolution resets and
  transactional references. `decode_ref` avoids an extra returned-picture copy.
- Final range entropy coder, true bypass and trained-rate adaptation primitives;
  shared-backend/stateful-encoder pictures now adapt CDFs by default, with
  `av2.cdf_adaptation=0` available for comparisons. In-loop filters and optional
  advanced tools are disabled explicitly.

**Motion search is the shared default** (`av2.motion_search=1`, 2026-11-08;
zero selects the old zero-motion forward prediction). Its calibrated settings are
lambda scale 0.135, early SSE/lambda 0.025 and one subpixel step. It adds roughly
80% P-picture instructions, but zero motion made every moving block a residual:
CBR 300 kb/s, 90 frames at 15 fps, PSNR-YUV zero-motion → motion: demo scene
640x360 25.6 → 28.6 dB, 720p 24.9 → 28.4, crowd 25.3 → 27.4, pan 22.3 → 27.4,
static unchanged (AV1 Default: 30.6 / 32.2 / 31.4 / 29.4 / 44.1). This is a
stopgap; the port of AV2 onto the shared engine (STATUS, AV2 objective) replaces
this search. Residual-skip RD and
pre-transform energy screening are enabled (`av2.residual_skip_rd=1`,
`av2.pre_tx_skip_energy=30`). These are measured heuristics, not exact shortcuts.

TX8 is now the default lossy luma transform. With the actual default motion/skip
settings, three 16-frame, source-cap-compliant pairs gave:

| Clip / qindex | TX4 → TX8 payload bytes | PSNR-YUV change |
| --- | ---: | ---: |
| held-out bodycam / 160 | 4,461 → 4,543 | +1.528 dB |
| static Chirla / 144 | 15,248 → 15,433 | −0.081 dB |
| JAAD pan / 208 | 13,015 → 12,885 | +1.017 dB |

All six streams passed native/AVM/dav2d reconstruction checks. Equal-clip mean
quality change is +0.821 dB, with +0.68% geometric-mean bytes. This small
same-quantizer study supports a useful default despite the static regression;
it is not BD-rate, a broad quality result or reference parity. Full artifacts:
`~/nanocodec-data/results/av2-tx8-default-rd-20261108`.

CLI, AV02 IVF, evaluator and WASM dispatch are wired. The demo now offers AV2
and AV02 download; four browser framing tests pass. Actual compiled SIMD WASM
passes the nine-frame AV2 smoke (I/P, lossless pixels, realtime controls, forced
keys, geometry checks and corrupt-packet recovery). The existing VP9 WASM smoke
also passes on this rebuilt module. The shared forward backend and stateful root
decoder pass the CLI gate below, including periodic keys and rate feedback.
Sustained execution and real Chromium synthetic-webcam coverage are described below.

## Evidence

Current implementation commits `b7f24fd` (VP9), `f8ccbe4` (AV2) and
`c242a43` (shared scene/rate integration), on the
`0f9c7d7` main rebase, pass full `tools/ci/check.sh`: **427 Rust tests**, host
strict Clippy, **272,200 cases each** for host AVX2 and WASM SIMD128, layering,
WASM Clippy/build/runtime, and ARM cross-target Clippy. Separate native ARM
runtime and timing evidence is recorded below. Python evaluation tests passed **172 tests
and 22 subtests**; the portable binary-hash change also passed eight targeted tests.

Final native CLI SHA256:
`633f261cb4325bd9feb2bd82511fc19c03b0ca06e8acd6bd91ad757acbbeb229`.
Quantitative baseline CLI SHA256:
`1047cb7493eaaf9c55e761ce2038fd9281bd0f995279b866b885333f5e578689`;
scene-disabled streams remain byte-identical after the optional scene integration.
Final actual browser WASM SHA256:
`d326023ba38286241c4cea9052ebbdbbd72f19cd6ee7f7ed1a1388ff2cfe4623`.
Logs: `~/nanocodec-data/work/vp9-wasm-validation/scene-full-ci.log`,
`scene-sustained-wasm.log`, `scene-browser-product.log` and sibling notes.
The validated generated package is installed only in this feature worktree's
ignored `web/pkg`; the main checkout/demo service was not changed.

Actual WASM checks cover ten VP9 frames, nine AV2 frames, and four native
TX8/CBR AV2 packets decoded through WASM to matching reconstruction. New CLI
checks cover identical I420/YV12/NV12 output, microsecond VFR timestamps and
sidecars, and dropped-frame resumption (VP9 8/24, AV2 13/24 inputs coded in the
forced-drop fixtures). All streams pass independent decoder gates. Explicit
unsupported colour/range overrides are rejected. Node validates compiled WASM
and bindings; sustained execution and Chromium product checks are described below.

### Latest native picture gates

- **VP9: 640 frames**, four 160-frame streams at 8×8, 16×16, 72×40 and 128×72;
  five contents, qindex 0/1/100/255, eight-frame sequences and key resets.
  Final TX8, candidate-first search, quantized-zero skip, nearest-vector mode,
  prediction cache and shared WHT build matches
  encoder reconstruction in the own decoder, libvpx and FFmpeg-native. Lossless
  frames independently match source hashes.
- **AV2 intra: 48 frames**, four geometries, six quantizers, flat/textured Y/U/V,
  with DC/H/V/Paeth selection. Own reconstruction, AVM and dav2d all agree.
- **AV2 combined intra/forward: 125 frames**, five geometries including 128×136,
  five quantizers and five-frame sequences, repeated with TX8, new intra modes,
  quarter-pel NEWMV, residual-aware finalists and adaptive CDFs. Own reconstruction, AVM
  and dav2d all agree. The earlier default
  zero-motion forward path passed its 100-frame gate.
- VP9 focused search comparison: 360 translated flat/ramp/noise cases used
  **6,178 versus 38,340 candidates (83.9% fewer)**, with aggregate motion
  SSE-plus-rate cost 2,831,447 versus 2,831,746. This measures search work on a
  narrow synthetic fixture; it is not encoder speed, VMAF or BD-rate evidence.

### Recent efficiency findings

- VP9's quantized-zero skip plus nearest-vector mode reduces total bytes on the
  static diagnostic by 28.38%, 56.98% and 72.48% at q96/160/240, respectively,
  with bit-exact reconstructed pixels. Only the q240 point meets the source-rate
  cap; these are same-codec improvements, not reference-parity measurements.
  See [the analysis](../analysis/vp9-initial-efficiency.md).
- AV2 adaptive CDFs remove the roughly 946 kb/s fixed-model floor. All six
  adaptive clip/quantizer pairs in the current small study meet source caps.
  Bounded instruction probes show +2.38%/+3.52% P-frame instructions on static/pan
  at q208, with identical fixed/adaptive reconstruction. See
  [entropy evidence](../analysis/av2-entropy-exploration.md).
- Early AV2 motion ablation found that disabling the early exit alone had
  no effect at pan q208; reducing `av2.search_lambda_scale` to 0.135 cut bytes
  4.67% with −0.0295 dB PSNR-YUV. Subsequent residual-skip, held-out and CPU
  evidence for the adopted settings is in [motion measurements](../analysis/av2-motion-rd.md).
- AV2 literal bypass coding now batches up to 16 bits exactly. Original-C bytes
  agree, but fewer normalization calls are not an end-to-end speed claim.

### Primitive and kernel checks

- VP9 boolean/MV coding, hybrid transforms, intra predictors, 20,000 filter-tap
  cases and frame-filter goldens. TX8 uses the existing shared DSP butterfly
  graphs with a separate normative VP9 arithmetic policy. Original libvpx C
  forward/inverse goldens include full-i16 inverse wrapping; original libaom C
  verifies the unchanged AV1 inverse policy. TX4 and TX8 frame-filter schedules
  match original C across size, skip and sharpness cases.
- AV2 framing/sequence/frame-header and entropy oracles use the pinned original
  AVM routines. The 20,000-symbol adaptive/bypass oracle produces the same
  25,099-byte stream. Transform, MVD and coefficient tests cover the native path.
- AV2 spatial MV candidates/contexts match 20 original-C traces; bilinear
  prediction matches 25,992 original-AVM convolution fixtures. Intra mode syntax
  matches 800 C cases, pixels match 640 fixtures, and 768 original transform-type
  cases confirm inferred intra DCT without extra symbols.
- VP9 mixed8/16 update passes 33 unit plus four integration tests, the full
  640-frame matrix, 48 mixed-size original-C filter hashes and strict Clippy.
  A bounded q240 screen reduces static bytes by 41.87% with +0.4701 dB YUV PSNR
  (luma −0.0078 dB; both variants in domain); pan bytes fall 10.18% with
  +0.8513 dB YUV, but both pan rates exceed the source cap. No speed or BD-rate
  claim. See [VP9 diagnosis](../analysis/vp9-initial-efficiency.md).
- Earlier VP9 focused checks passed 29 unit plus four integration tests, DSP tests,
  strict clippy and host AVX2 checkasm (268,600 cases). AV2 native checks passed
  36 unit plus two malformed-input tests before the rebase. Shared prediction
  extraction preserved the AV1 implementation and its four tests byte-for-byte.

### New AV2 product gate

`tools/dev/av2_cli_smoke.py` passed **27 frames at 72×40** across three streams:
lossless periodic I/P/P (exact source), lossy forced all-key, and CBR periodic
I/P/P. AV02 IVF timestamps/frame types were checked; native CLI decoding matched
encoder reconstruction, AVM and dav2d. CBR selected quantizers from 20 through
160 in response to feedback. Compressed sizes were 25,229, 11,781 and 16,633
bytes respectively; these are functional fixtures, not quality comparisons.
The gate uses a one-slot batch and retains no raw files or test artifacts.

### Sustained browser, realtime and ARM validation

The actual compiled WASM package passes 9,600 encode/decode pairs: four
interleaved encoder/decoder instances match isolated replay byte-for-byte,
including decoded pixels and chosen quantizers. The sequence covers CBR
changes, forced keys, the 900-frame periodic GOP, malformed packets and instance
recreation. Linear memory stayed at 9,961,472 bytes after warm-up. A real
Chromium test on a synthetic webcam checks both codec workers, pause/resume,
live bitrate changes, key requests, 30-second GOP configuration, resolution
changes and VP90/AV02 downloads. Physical-camera capture and human visual
assessment are separate from this automated browser evidence.

Four 90-frame, fully gated CBR camera points, 1000 ms buffer, no frame drops:

| Codec | static, 250 kb/s target | bodycam, 100 kb/s target |
| --- | ---: | ---: |
| VP9 | 264.829 kb/s (+5.93%) | 105.292 kb/s (+5.29%) |
| AV2 | 259.989 kb/s (+4.00%) | 103.347 kb/s (+3.35%) |

All are inside the source-rate caps. Strict buffer replay sees seven overrun
frames for static VP9 (maximum 114.1% fullness); other points have none. The
controller itself records one overflow for that VP9 point. Worst one-second
rate/target ratios are respectively 1.523/1.357 for VP9 and 1.448/1.243 for AV2.
This is measured control behavior, not a claim of perfect CBR calibration.

Native Jetson validation passes **153 affected tests** (one ignored), and
**272,200 NEON checkasm cases**. Final source files live only in the isolated
`~/nanocodec-data/work/vp9-av2-v1/src` copy. Warm-up plus five core-2 runs,
source held in anonymous memory, produced these median whole-CLI times:

| Static fixture | Encode ms/frame | Decode ms/frame |
| --- | ---: | ---: |
| VP9, 48 frames, q155 | 10.392 | 6.017 |
| AV2, 16 frames, q144 | 8.604 | 3.555 |

Every timed compressed stream matches the independently gated x86 stream;
ARM reconstruction matches its own decoder. Governor was `schedutil`, sampled
frequency 1.728 GHz, load approximately 0.75 across six cores. These are different
quality/frame-count configurations, include CLI overhead, and have no ARM
reference-encoder ratio. No raw disk files or shared remote service changes were
needed. Evidence: `results/vp9-av2-v1-arm-speed.json`,
`results/vp9-av2-cbr-controls-20261108/`, and
`work/vp9-wasm-validation/{sustained-wasm,browser-product}.json` under the data root.

## Initial quality and CPU baseline

Frozen default-output binary `1047cb7…` (full SHA above), quick360 clips, 640×360,
30 fps, one layer, ten-second GOP, four scored points per curve. VP9 uses
48-frame prefixes; AV2 uses 16. Metrics are native-geometry VMAF v1 and PSNR-YUV.
Every scored stream passes both independent decoders and stays at or below 50%
of its source bitrate. These short prefixes are an initial baseline, not a
production-quality ranking or a broad speed claim.

| Native / reference | Clip | PSNR-YUV BD-rate | VMAF v1 BD-rate |
| --- | --- | ---: | ---: |
| VP9 / libvpx realtime speed 8 | static Chirla | +106.73% | +74.71% |
| VP9 / libvpx realtime speed 8 | held-out bodycam | insufficient overlap | +102.00% |
| VP9 / libvpx realtime speed 8 | lowlight | +338.74% | +229.59% |
| AV2 / final AVM low-delay speed 9 | static Chirla | +155.88% | +103.19% |

Positive means more bitrate at equal metric. VP9 bodycam PSNR has only 48.2%
overlap and is excluded rather than presented as reliable. VP9 crowd has a
486 kb/s estimated floor above its 375 kb/s cap; pan's 551–594 kb/s usable span
is too narrow for the harness. Increasing the merge threshold from 0.5 to 2
failed to recover these curves and was rejected. AV2 has four legal native
points on all five clips; only static has an AVM reference curve. Its reference
used q128–255 to avoid lossless probing, not a claim that AVM lacks lower qindices.

The additional 16-frame comparison against this branch's frozen AV1/HEVC and
SVT M12 RTC supplies 24 legal static/bodycam points. On static, AV2 VMAF BD-rate
is **+23.83% versus frozen native AV1** and **+25.04% versus SVT M12 RTC**,
with 66.3% and 72.5% overlap respectively. Other comparisons lack sufficient
overlap (HEVC static VMAF is 49.4%) and are withheld. Crowd has insufficient
legal rate span for those baselines at this short length. The native AV1/HEVC
baseline is `0f9c7d7` plus this branch's shared changes, **not the evolving main
branch's latest performance**. Details and exact points:
`results/vp9-av2-cross-codec-20261108/REPORT.md` under the data root.

A source-cap-compliant, approximately PSNR-matched static 48-frame CPU probe:

| Encoder | PSNR-YUV | kb/s | instructions/frame |
| --- | ---: | ---: | ---: |
| Native VP9 q155 | 36.154 | 286.485 | 92.074 million |
| libvpx realtime speed 8, CQ35 | 36.215 | 163.605 | 15.173 million |

Native VP9 costs **6.07× the instructions** and 1.75× the bitrate at this point.
AV2's native-only static q144/16-frame point costs 59.262 million instructions
per frame at 231.495 kb/s and 33.923 dB. Decoder-only CLI costs are 57.146 million
instructions/frame for the VP9 point and 29.485 million for AV2. These include
startup/container/output work and are not wall-clock timings or matched-VMAF
comparisons. AVM's small Callgrind probe exceeded its 570-second bound; no AVM
instruction ratio is claimed. The earlier 64×64 startup-heavy comparison is not
representative and is superseded by these camera-size measurements.

An experiment retaining VP9's diamond result instead of exhaustive fallback
produced identical streams on all four tested pairs and only −0.005% instructions
on static. It did not explain the CPU gap; the unused switch was removed.

Evidence: `~/nanocodec-data/results/vp9-av2-v1-curves.sqlite`,
`vp9-av2-v1-curves-bd.json`, `vp9-matched-quality-instructions-20261108/`,
`vp9-av2-decoder-instructions-20261108/`, `vp9-merge2-final-20261108/`, and
`vp9-fallback-20261108/`. The evaluator now fingerprints actual reference and
decoder binaries, reads gated AV02 frame statistics without FFmpeg AV2 support,
and reuses full-length rate probes for final points.

## Remaining performance work

The basic toolset and product path are distinct from competitiveness. Priorities
are VP9's coefficient/filter/transform cost and low-rate floor, larger AV2
partitions and optional filters, stronger quantization/rate decisions, and wider
content/long-GOP evaluation. The failed search-fallback experiment rules out one
hypothesis on the measured static point; it is not a complete profile. Retain
all conformance, browser and resource tests as these paths change.

## References and reproduction

Private anchors: `/home/mark/nanocodec-data/anchors/vp9-av2`.
The evaluator now registers `avm-ld-s9`: pinned AVM, single thread, no lookahead
or alternate-reference frames, fixed native 0..255 quantizer. This is a low-delay
reference configuration, not a claimed realtime preset. Its three-frame 16×16
smoke passes both AVM and dav2d, with raw input/decoded frames kept in pipes.
Shared feature build cache: `/home/mark/nanocodec-data/targets/vp9-av2`;
agent caches use separate directories beneath `targets/`. Avoid simultaneous
builds into the same target, and note that both codecs have an `intra_frame`
example name. No corpus copies or retained source/reconstruction/decoded YUV are
needed for these gates.

- libvpx v1.16.0 source `1024874c5919305883187e2953de8fcb4c3d7fa6` supplies
  primitive C oracles. Earlier picture gates used installed **libvpx 1.14.1**;
  the pinned **1.16.0** encoder and decoder are now built in the private prefix
  for refreshed gates and comparisons. FFmpeg uses its independent native VP9 decoder.
- AVM v1.0.0 source `966a7d7cd6fcf60360caf5dc413b2aeeb65e144d`,
  BSD-3-Clause-Clear plus separate AOM patent terms. Its decoder is built and
  used in the full AV2 picture gates and the initial low-delay quality comparison.
- Independent dav2d `237229ebfefd4eb8e0e25ad9636803bb93bae0c6`, BSD-2-Clause,
  validates the emitted AV2 subsets alongside AVM. Its README has stale draft
  language; compatibility evidence comes from the actual final-syntax gates.

```sh
cd /home/mark/nanocodec-data/worktrees/vp9-av2
export PATH="$HOME/.cargo/bin:$PATH"
export CARGO_TARGET_DIR="$HOME/nanocodec-data/targets/vp9-av2-integration"
nice -n19 cargo build --release -j2 -p nc-vp9 --example intra_frame
python3 tools/dev/vp9_intra_smoke.py --inter \
  --encoder "$CARGO_TARGET_DIR/release/examples/intra_frame"
python3 tools/codegen/check_vp9_kernels.py \
  --source "$HOME/nanocodec-data/anchors/vp9-av2/src/libvpx-v1.16.0"

export CARGO_TARGET_DIR="$HOME/nanocodec-data/targets/vp9-av2-sequence"
nice -n19 cargo build -j2 -p nc-av2 --example intra_frame --example forward_frames
NC_ANCHORS="$HOME/nanocodec-data/anchors/vp9-av2" \
  python3 crates/nc-av2/examples/check_intra.py \
  --encoder "$CARGO_TARGET_DIR/debug/examples/intra_frame"
NC_ANCHORS="$HOME/nanocodec-data/anchors/vp9-av2" \
  python3 crates/nc-av2/examples/check_forward.py --motion \
  --encoder "$CARGO_TARGET_DIR/debug/examples/forward_frames"
python3 tools/codegen/check_av2_intra_modes.py \
  --source "$HOME/nanocodec-data/anchors/vp9-av2/src/avm-v1.0.0" \
  --build "$HOME/nanocodec-data/anchors/vp9-av2/build/avm-v1.0.0"
```

Real picture tests use `nceval.point`/`gate_stream`, streamed hashes and shared CPU
slots. Batched streams avoid per-case process churn; tiny gates may check decoders
sequentially. FIFO waiting is not encoder runtime. Reference libraries are never
linked into shipped Rust/WASM code. Attribution and licenses are in
`THIRD_PARTY.md` and `docs/licenses/`.

## Syntax stress: what VP9/AV2 still need (scoping notes, 2026-11-08)

`tools/ci/syntax_stress.py` and `eval/nceval/stress_matrix.py` cover H.264,
HEVC and AV1 (see PROCEDURES "syntax stress"). VP9/AV2 are not in them yet:

- Engine-level `debug.random_decisions` does not reach `OWN_PICTURE_PIPELINE`
  backends. Once they are ported onto the shared engine it will, and each
  backend then adds `CodecBackend::enable_random_decisions` for its own syntax
  choices in a separate `backend/stress.rs` (pattern: `nc-h264`, `nc-hevc`,
  `nc-av1`). Candidates: VP9 ZERO/NEAREST/NEWMV representation (NEWMV with
  a zero difference is legal), forced skip with residual, all four intra luma
  and chroma modes, 8x8/16x16 choice, loop-filter level/sharpness. AV2:
  GLOBALMV/NEWMV choice, skip, intra modes (DC/V/H/Paeth), TX4/TX8.
- Our decoders take shortcuts that random syntax will hit: VP9 inter frames
  assume the filter level is `qindex / 8` (the header field is not parsed),
  and the VP9 encoder's NEAREST predictor (`Tile::nearest`, above-else-left
  with a ±128 clamp) is not VP9's `find_mv_refs` candidate list
  (libvpx `vp9_find_mv_refs` / `mv_ref_blocks`: left before above, more neighbours,
  previous-frame vectors). Random vectors will show whether libvpx agrees.
- Harness: the decoders are wired already (`nceval/conformance.py`: VP9
  ffmpeg + vpxdec, AV2 avmdec + dav2d). The matrix needs per-codec limits:
  dimensions multiples of 8 (drop or adjust 1884x64), flat structure only
  until layers/LTR/refresh are supported, and quantizer ranges 0..255.
