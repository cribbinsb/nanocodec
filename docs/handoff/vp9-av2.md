# VP9 / AV2 implementation branch

> **VP9 now lives in [vp9.md](vp9.md)** (engine port, 2026-11-08); this file
> remains the AV2 handoff and VP9 history.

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
`~/nanocodec-data/worktrees/vp9-av2`, rebased onto main **`0f9c7d7`**.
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
reconstruction checks. Initial quality curves
and CPU measurements below quantify the substantial remaining gaps.

## VP9: moved to the shared engine

VP9 is no longer picture-owning: it was rewritten onto the shared engine
(2026-11-08). Its current state, measurements and plan are in
[vp9.md](vp9.md). The VP9 statements in the evidence sections below describe
the retired standalone encoder and are kept as history.

## AV2: native intra and forward video

> **Superseded (2026-11-08):** AV2 now runs on the shared engine's block path;
> current state, measurements and plan are in [av2.md](av2.md). This section
> documents the earlier standalone picture encoder, deleted on 2026-11-15
> with its examples (`stream::Encoder`, `intra_frame`, `forward_frames`):
> history only, the commands below no longer exist.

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

## AV2 transforms (av2-tx branch)

`nc-av2::transform` is size-generic over `tx_size::TxSize` (TX4..TX64): `forward`,
`quantize`, `quantize_residual`, `dequantize` (with AVM `av2_get_tx_scale`) and
`reconstruct`. DCT kernels are `nc-dsp`'s `av2_txfm` (`Dsp::av2_forward` /
`av2_inverse`; scalar, AVX2, NEON, SIMD128, all checkasm-clean). AVM's 64x64 inverse
is the 32-point inverse of the coded 32x32 repeated 2x2, not a 64-point DCT. Oracle:
`python3 tools/codegen/check_av2_dct.py --source <avm-v1.0.0>` (replaces
`check_av2_tx8.py`). Inter DCT_DCT >= 16x16 may signal a secondary transform in AVM;
the subset must code it as none. Speed: AV2 32x32 inverse NEON ~9 us vs HEVC ~5 us
(Jetson, approximate): the level loops are not fully unrolled yet.

## AV2: second reference (`refs.second`, 2026-11-14)

Backend support for the engine's second reference (the last high-quality
frame, `nc-encoder/src/second_reference.rs`), as AV1 has it since 9fe4dd1b.
Off by default: every shipped preset of every codec byte-identical (40/40
streams, CBR and fixed QP, base vs branch).

- **Syntax.** The sequence enables explicit references whenever the long-term
  slot is used (`nc_encoder::uses_long_term_slot`); a frame with a second
  reference signals `num_total_refs` 2 and both slots in rank order (rank 0
  the previous picture, rank 1 the HQ frame). Each inter block codes AVM
  `read_single_ref`'s one symbol (`single_ref_cdf[ctx][0]`, context from the
  line-buffer neighbours' reference counts, `av2_get_ref_pred_context`); the
  CDF is generated with the others (`tools/codegen/check_av2_cdf_models.py`).
  Single reference only: no compound, and skip mode is off on frames with two
  references (AVM's skip mode would pair them, `av2_setup_skip_mode_allowed`).
- **Lists** (`mv_refs.rs`): per-reference DRL. Neighbours on the other
  reference contribute vectors projected by the two distances (AVM derived
  SMVP, `get_mv_projection`, `ref_frame_relative_dist` from display order
  hints) after the bank; mode contexts count only same-reference neighbours;
  the bank keeps one list per rank. A projected vector can be an odd eighth;
  NEWMV never uses one as its predictor (`choose_signalling`), and a vector no
  predictor can express falls back to GLOBALMV. Switchable-filter contexts
  compare references (`get_ref_filter_type`).
- **Slots** (`physical_slots.rs`). AVM stores a key frame in slot 0 only and
  empties the others (`av2_frame_clears_multiple_inserted_in_one`), so the
  engine's long-term slot has no AV2 slot of its own after a key; streams
  with a second reference map engine slots to AV2 slots (each inter frame
  writes one slot no live picture occupies). Long-term and layered streams
  are unchanged. Our decoder now empties the other slots on a key, as AVM.
- **Engine contract.** The engine ranks each block's primary reference
  without selecting it: the backend returns to rank 0 after every block, or
  cached predictions of the primary trial were tagged as the secondary's
  (AV2 Fast 720p reconstruction mismatch, found by the landing check). The
  same pattern may affect other backends that tag caches by the selected
  reference.

Conformance with `refs.second=1`: `tools/ci/landing_conformance.py --codecs av2
--param refs.second=1` 6/6 (the 3 layered cases are refused by the engine:
no second reference with temporal layers); 27 further streams (static,
crowd and pan 720p, CBR 400 kbps 90 f and fixed QP 160 40 f, both rankings,
Default and AV2 Fast, plus a 300-frame single-key starved stream per clip)
bit-exact in ours, avmdec and dav2d.

Measured (AV2 Default; rotation 2026-11-14):

| | cheap (`refs.second 1`) | full (`+ refs.second_full 1`) |
|---|---|---|
| Fixed QP, `nceval.fixedqp ab` quick, n=24 | J −2.3% [−3.4, −1.2] | J −2.2% [−2.9, −1.2] |
| CBR L1 (n=24) | −2.82% [−4.08, −1.82] | −2.07% [−3.44, −1.29] |
| CBR L2 (n=48) | −1.93% [−2.60, −1.26] | −1.85% [−2.45, −1.21] |
| CBR L3 (L2+L3, n=126) | −1.46% [−1.96, −1.05] BETTER | −1.46% [−2.00, −0.96] BETTER |
| x86 instructions (callgrind, crowd 720p 31 f CBR 600) | +6.50% | +10.85% |
| Jetson instructions / cycles (same encode, min of 3) | +7.33% / +9.27% | +11.30% / +11.93% |

No guards at L2 or L3. J per % Jetson cycles (L3 J over cycles): cheap 0.16,
full 0.12: the full decision buys nothing over the cheap ranking here. At
Default's k 0.1 the cheap arm nets about −0.5% (full −0.3%). No gating tuned
(the shared engine's statistics gating is in progress elsewhere).

## References and reproduction

Private anchors: `~/nanocodec-data/anchors/vp9-av2`.
The evaluator now registers `avm-ld-s9`: pinned AVM, single thread, no lookahead
or alternate-reference frames, fixed native 0..255 quantizer. This is a low-delay
reference configuration, not a claimed realtime preset. Its three-frame 16×16
smoke passes both AVM and dav2d, with raw input/decoded frames kept in pipes.
Shared feature build cache: `~/nanocodec-data/targets/vp9-av2`;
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
cd ~/nanocodec-data/worktrees/vp9-av2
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
# Coefficient syntax TX4..TX64 (contexts + AVM decode of our tiles):
nice -n19 cargo build -j2 -p nc-av2 --example coeff_vectors
python3 tools/codegen/check_av2_coeff.py \
  --source "$HOME/nanocodec-data/anchors/vp9-av2/src/avm-v1.0.0" \
  --build "$HOME/nanocodec-data/anchors/vp9-av2/build/avm-v1.0.0" \
  --vectors "$CARGO_TARGET_DIR/debug/examples/coeff_vectors"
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
  any even dimensions (AV2 since its conformance window), flat structure only
  for VP9 (AV2 codes L1T2/L1T3, `docs/handoff/av2.md` "Real-use features"),
  and quantizer ranges 0..255.

## AV2 Faster and Veryfast (av2-fast-rungs, 2026-11-18)

Goal (Mark, 2026-11-18): AV2 rungs at the fast end of both charts. Zen 5 Fixed QP lens targets: Faster
>= ~850 fps (AV1 Faster 851, -6.2 / -18.3; SVT M12 899, -1.5 / -10.4), Veryfast >= ~1000 fps (AV1 Veryfast
1108, +3.2 / -10.3; SVT M13 984, +4.1 / -4.8); AV2 Fast is -16.1 / -24.7 at 507 fps, so Faster needs about
1.7x and Veryfast 2x Fast's speed. Branch `av2-fast-rungs` (from variance-integration ddfbcde05), work dir
`~/nanocodec-data/work/av2-fast-rungs/`.

**Stage plan** (estimates from the AV1 Veryfast / av1-weighted / base-only-all runs: box lens about 5-8 min a
variant, c8a fixed-QP session 3-13 min and $0.02-0.05, pool L1 under 15 min with uncached anchors, L3 + final-check
about 20-30 min each):

| stage | what | runs beside it | est. wall |
|---|---|---|---:|
| S0 | box release + gate build, fetched | writing variants | 5 min |
| S1 | 18 single levers on AV2 Fast, ported from AV1 Faster / Veryfast (fixed / gated L1T3 + `rate.key_level_mean`, depth removal x4 / x8, inter blocks 32x32+, variance key plan, adapt controllers, base-frame sub-pel gates, sub-pel walk) and AV2's own analogues of AV1 Faster's codec cuts (deblocking off, CDEF off, single P layout, key intra breadth, DRL breadth, skip estimate, pre-transform energy, trial distortion, split gate): box lens, 5 jobs side by side, into the ledger | one c8a fixed-QP session timing all 19 + M12 / M13 | 25 min |
| S2 | 2-3 bundles per rung chosen by the ledger's Weighted-per-time gradients | c8a timing of the bundles; CBR pool L1 (quality) of the leaders, locally | 30 min |
| S3 | one finalist per rung: CBR pool L1 -> L3 with x86 callgrind dCPU (k 0.6) | `nceval.levels final-check` started with L1; long single-key run + static_recovery on the box | 35 min |
| S4 | preset files, preset list / CLI / static_recovery / landing conformance (avmdec + dav2d + ours) / web speed hint / chart families (lens + CBR, four machines) / docs; preset_identity; land | CBR chart c8a timing of the two rungs (aws_timing) | 40 min |

Critical path about 2 h 15 min, budget 4 h. Every run <= 30 min; box stopped after each batch; AWS only through
the timing tools (expected < $1).

**Progress 2026-11-18 11:00 (S1/S2).** All single levers on AV2 Fast, lens W / J against x264 medium
(Fast -16.1 / -24.7) and c8a fixed-QP time against Fast in the same session (Fast 465-468 fps on this
plain release build; SVT M12 886-906, M13 968-990). Ledger: base `fast`, rate `lens`.

| lever | W / J | c8a time |
|---|---:|---:|
| fixed L1T3 + `rate.key_level_mean` 1 (Veryfast's gates) | -15.7 / -23.7 | -23.4 % |
| gated L1T3 (Faster's gates) | **-17.7 / -25.0** | -18.4 % |
| `decision.subpel_walk` 2 | -17.0 / -25.1 | -0.2 % |
| non-base single P layout (`av2.p_tx_split` 0) | -13.8 / -23.5 | -6.0 % |
| base frames at Fast's values (no base-only) | -11.7 / -20.6 | -6.4 % |
| key intra breadth (K: 1 RD candidate, no deltas / ADST retry, 3 chroma, zero exit, one layout) | -14.5 / -23.0 | -5.8 % |
| CDEF off / deblocking off | -8.6 / -20.0; -12.8 / -20.9 | -2.8 %; -2.0 % |
| non-base CDEF off / deblocking off | -13.9 / -23.4; -14.4 / -22.7 | -2.0 %; -1.7 % |
| non-base pre-transform energy 100 / depth removal x8 / inter 32x32+ | -15.2; -14.2; -14.2 | -2.1; -1.7; -1.8 % |
| non-base skip estimate 16 / split gate 8 | -16.0; -16.1 | -1.0; -1.0 % |
| variance key plan / fixed key size | -15.6; -14.5 / -22.5 | +0.2; +3.2 % (slower) |

Bundles (c8a fps; lens W / J): F2 = fixed L1T3 + walk + the non-base set 651 / -13.0 / -22.7; F6 = F2 + K
703 / -11.0 / -20.8; + base at Fast's values 754 / -5.7 / -17.1; all frames light (X) 820 / +7.0 / -8.8. AV2's
cuts cost Weighted 2-5x faster per point of time than AV1's Fast -> Faster line, so the ~850 / ~1000 fps
targets are not reachable on the frontier with parameters alone so far: at 850 fps a point must beat AV1
Faster's -5.7 to -6.2. F6 (about 0.79x M12's speed, W -11.0) is a frontier point between AV1 Fast and AV1
Faster. Round 6 (cheaper key planner, stronger skip/split gates, gated layers) is running.

**Result 2026-11-18 12:00: AV2 Faster landed, no AV2 Veryfast.** Every lens and timing row is in the
lever ledger (base `fast`, rate `lens`; 7 c8a sessions, 15 instances, well under $1, all terminated).
c8a fps are this plain release build's (Fast 463-471); M12 / M13 in the same session.

| candidate | what (on AV2 Fast) | lens W / J | c8a fps (M12) | CBR x86 instr | CBR pool |
|---|---|---:|---:|---:|---|
| Fast | | -16.1 / -24.7 | 463-471 | 0 | |
| FL4 | Faster's gated L1T3 + walk + skip 32 + split 16 + key 16x16 floor | -16.4 / -23.9 | 619-624 (911) | -11.0 % | |
| FL6 | fixed L1T3 with the static gate + the same | -14.2 / -22.7 | 642 (903) | -14.8 % | L1 quality +3.45 % |
| **FL7 = Faster** | FL6 + non-base one layout + pre-transform energy 100 | **-13.3 / -22.2** | **657.3 (911.2; M13 995.2)** | **-16.7 %** | L1 quality +4.77 %; **L3 J -5.13 % [-7.02, -3.28]** at dCPU -16.7, k 0.6; final-check quality **+1.70 % [+0.76, +4.17]** |
| FL3 (first try) | fixed L1T3 (no static gate) + walk + gates + key intra cuts (K) + floor | -11.7 / -19.7 | 695-711 (894) | -21.4 % | L3 J -8.51 % [-10.48, -6.64]; final-check +0.46 %; keys on static scenes 4.3 dB below Fast's |
| F6 / FB | fixed L1T3 + walk + the non-base set (+ K, + floor, rank margin, gates) | -11.0 / -20.8; -8.8 / -18.5 | 703; 730-734 | -20.7; -24.4 % | L1 +6.26; +8.01 % |
| VA / X / XV | FB + non-base CDEF/deblock off ...; all frames light; + loop filters | -0.7 / -13.6; +7.0 / -8.8; +8.8 / -7.1 | 771; 820; 864 | -29.2 % | L1 +16.4 % |

- **Faster (FL7)**, `presets/av2/faster.toml`: on the Fixed QP lens 0.72x M12's speed at W -13.3 / J -22.2
  (M12 -1.5 / -10.4; AV1 Faster -6.2 / -18.3 at about 0.94x M12): ahead of AV1 Fast and SVT M10 on both
  axes and faster, ahead of AV1 Faster and M12 on Weighted and J but 23-28 % slower. CBR: L3 J -5.1 % against
  Fast with x86 CPU at k 0.6 (Jetson not measured); class guards bodycam +8.9 % / lowlight +9.5 % (a speed
  rung's), periodic-key pulse balanced +0.02 dB, worst clip +1.2 dB (night dashcams, keys standing above
  coarser P frames, not starved keys). Long single-key run (900 f, CBR 600, PSNR-Y per third against Fast):
  crowd_mot20_02 -0.53 / -0.46 / -0.50 dB, chirla static -0.17 / -0.20 / -0.31 dB: no drift. static_recovery
  (layered check) and AV2 landing conformance (avmdec + dav2d + ours, 23/23) pass. CBR chart estimate (fresh
  held-out, PC x86): Fast -45.9 % at 204.8 fps -> about -43 % at about 245 fps, level with AV1 Fast (-44.3 % at
  265.6) and behind HEVC Fast; the chart refresh measures it.
- **Why no Veryfast.** AV2's speed levers cost Weighted 2-5x faster per point of time than AV1's Fast -> Faster
  line: past FL7 every bundle is dominated by AV1 Faster on the lens (at 0.94x M12 a point needs W better than
  -6.2; FB is -8.8 at 0.81x, VA -0.7 at 0.85x) and loses more CBR quality than its CPU buys (FB vs F6, VA vs
  FB). The targets (~850 / ~1000 fps) need AV2 code speed, not parameters. Where the time goes (FL-class bundles,
  callgrind): block RD (`encode_inter` 30 %, of it coefficient pricing `FrozenPricer` 9 %), `choose_inter_mode`
  17 %, motion search 11 %, the key-frame planner's transform leaf cost 8 % (one key in 130 frames costs
  about 30 P frames at the lens quantizers), loop filters 6 %.
- **Rejected:** the key intra cuts (K: periodic keys -1.9 dB on static scenes), base frames at Fast's values
  (-6.4 % for W +4.4), CDEF / deblocking off (W +7.5 / +3.3), the variance or fixed key plan (slower in AV2),
  coefficient trimming off (slower), Default rank margin / seed gates / intra gate (no speed).
- **Found on the way (not landed):** gated L1T3 + walk alone (L3fw) is W -18.1 / J -25.1 at 0.82x Fast's time
  on the lens, CBR L1 quality -0.28 % at -1.3 % instructions: a candidate for AV2 Fast itself (needs its own
  L3 + final-check).

**AV2 Fast update (2026-11-18 12:20, coordinator's go):** AV1 Faster's gated L1T3 + `decision.subpel_walk` 2
added to `presets/av2/fast.toml` (L3fw above). Lens W -16.1 -> -18.1, J -24.7 -> -25.1 at 568.2 against 463.3
c8a fps (M12 893.8). CBR: pool L3 J **-1.49 % [-2.62, -0.41]** at dCPU -1.3 % (x86 instructions), final-check
quality **-2.02 % [-3.00, -0.36]**; guards: periodic-key pulse +0.9 dB balanced (long window +1.4, worst clip
+3.4). Judged under the pulse rule: the layered key stands higher because it is coded finer, not because the
P frames got worse (crowd_mot20_02, keys every 2 s: key PSNR-Y 30.97 / 35.20 dB against 28.58 / 33.45 at
150 / 400 kbit/s, after-key frames +0.6 / +0.1 dB, P frames before the key 0.0 / -0.4 dB). `rate.key_level_mean`
1 removes the pulse (0.46 / 1.74 dB) but loses whole-stream quality (28.07 / 31.96 against 28.50 / 32.23), as
it did on AV1 Faster, so it stays off. Long single-key run (900 f, CBR 600): crowd -0.38 / -0.35 / -0.39 dB,
static chirla -0.01 / +0.06 / +0.01 dB, no drift. static_recovery: AV2 Fast moves to the layered check (the
flat check failed once its gates layer the test's stream). preset_identity: 297 / 306 identical, the
differences AV2 Fast's (Faster's file lists Fast's old values, so it does not move).

## Exact AV2 encode speed (2026-11-18)

The starting point is d0271b375 with the shipped AV2 Faster. The first
native c8a chart run measured 650.0 fps for AV2 Faster, 848.5 fps for AV1
Faster and 900.0 fps for SVT M12. The later same-session comparison below
uses the chart's 12 public CTC sequences, six Fixed QP points per encoder,
and 130 frames per point. The chart takes the median task-clock per point
over three rounds, averages time over quantizers within each sequence,
and takes the geometric mean of the sequence times.

### Native profiles

The c8a and Jetson profiles matched AV1 and AV2 Faster on FourPeople,
SnowMountain, Johnny and WestWindEasy at q135 and q210. Each point used
five rotated pairs for counts and two period-weighted user-cycle profiles
for symbol ranks. Pinned EPYC 9R45 core 1 and Cortex-A78AE core 3. Jetson
measurements held the exclusive timing lock.

At q135 on c8a, the following figures are thousands of self cycles per
frame. The pricing counts include each codec's calls to its estimator,
so they reflect the amount of work requested as well as its cost.

| Sequence | AV2 frozen coefficient walk | AV1 coefficient cost | AV2 level-context helper | AV2 parity conformance |
|---|---:|---:|---:|---:|
| FourPeople | 529 | 153 | 108 | 161 |
| SnowMountain | 538 | 168 | 96 | 162 |
| Johnny | 908 | 259 | 179 | 267 |
| WestWindEasy | 3,629 | 538 | 1,071 | 1,035 |

The same coefficient walk on the Jetson took 557 thousand cycles per
frame on FourPeople q135, versus 161 thousand for AV1 coefficient cost.
AV2 motion candidate setup accounted for 1.0–1.4% of Jetson q135 cycles
and 1.4–2.2% on c8a. The largest motion differences on Jetson were Johnny
and WestWindEasy. Block RD glue includes `encode_inter`,
`code_inter_plane` and residual-estimate bookkeeping. The full rank files
give their self counts, mode choice, motion search, transform and filter
costs by point. Separate Jetson stacks put inclusive AV2 key-leaf planning
at 1.00–3.36% of q135 encode cycles across these four clips. AV2 scores
its reconstructed pixel error. AV1's planner uses transform-domain
error, a different cost model.

AV2 already has precomputed scan positions, a saturated level map and the
shared EOB group helper. Its recording writer adapts CDFs as it records
interval edges, then replays the saved intervals. The recorded intervals
give the same coding path for deferred syntax. This was verified in the
source before changing the coefficient costs.

### Exact changes and paired results

The first change bypasses the context map for a lone DC level and uses
the same AV2 sign and Rice remainder code as the full walk. It extends
the existing scan with luma context offsets and limits and uses the
shared Q9 probability costs at AV2's rounded interval widths. A direct
arithmetic check matched 3,951,360 valid rounded intervals. A fixed
four-symbol isolated price had 64 to 34 instructions in the generated
Zen 5 function and 59 to 36 on Cortex-A78, including cold paths.

Block RD reuses the exact luma SSE passed by the shared engine with the
cached pixels. The key planner reuses one level scratch buffer. There is
no nonzero count when no later split decision needs it, and the selected
layout takes ownership of its chroma scratch. Pixel reconstruction for
estimated chroma begins after the skip decision. The parity tally uses
contiguous levels for dense blocks. The adjustment search walks the
original scan in the same order and retains its candidate costs.

Motion setup now uses precomputed context and DRL rates from the shared
probability estimator. The estimates reuse the coding decisions and
their original sum order. A unit test compares float bits for every
supported context, list limit, mode and selectable index. Candidate lists
hold a reference to the fixed rates instead of rebuilding the arrays.

Each comparison uses four public clips, two QPs (135 and 210), and
five alternating pairs. The c8a readings use four shuffled links per
side (17, 41, 83, 137). Numbers are the mean of per-clip, QP and layout
median paired ratios. Faster, Fast and Default are the shipped presets.
Fast uses the nine additions from 5768ef526 on both frozen binaries.
The two platforms checked the complete stream hash for every case.

| Change and measured revision | AV2 preset | c8a instructions | c8a user cycles | Jetson user cycles |
|---|---|---:|---:|---:|
| Coefficient pricing c46d67160 | Faster | -1.612% | -1.914% | -0.551% |
| Coefficient pricing c46d67160 | Fast | -1.690% | -1.803% | -0.632% |
| Coefficient pricing c46d67160 | Default | -1.201% | -1.449% | -1.036% |
| Block RD and parity 5f997e27f | Faster | -0.479% | -0.012% | -0.036% |
| Block RD and parity 5f997e27f | Fast | -0.520% | -0.187% | -0.102% |
| Block RD and parity 5f997e27f | Default | -0.476% | -0.355% | -0.149% |
| Motion prices 556a3dc75 | Faster | -0.788% | -1.363% | -0.864% |
| Motion prices 556a3dc75 | Fast | -0.710% | -1.354% | -0.802% |
| Motion prices 556a3dc75 | Default | -0.713% | -1.154% | -0.481% |

### Same-session c8a chart

| Encoder | fps |
|---|---:|
| AV2 Faster baseline | 652.7 |
| AV2 Faster with exact changes | 667.6 |
| AV1 Faster | 849.4 |
| SVT M12 | 905.6 |

This is +2.29% AV2 Faster throughput
against the same-session baseline. The 850 fps target remains open.
The largest time ratio to AV1 Faster is SnowMountain_640x360_2997
at 0.714 versus 0.475 ms/frame.
The same-run figures and raw counters are in
`~/nanocodec-data/work/astra-av2-speed-20261118/`. Read
`zen5-profile/summary.json`, `jetson-profile/summary.json`,
the per-change `comparison.json` files, and `zen5-mv-chart/summary.json`.
The stage estimates and failed startup attempts are recorded in
`plan.md` and the run logs. The lever ledger records separate rows
for each change and preset.


The intermediate coefficient and RD chart was 678.5 fps versus 660.9 fps
in its own session. The final same-session chart above is the throughput
comparison for the selected code. The paired motion-price gains held
on 94/96 c8a case/layout medians and 23/24 Jetson medians. Block RD
retires about 0.4–0.5% fewer instructions with cycle movements small
enough to be unresolved on their own.

The frozen release's canonical preset sweep matched 306/306 streams.
The nine cases for the newer AV2 Fast settings also matched. Targeted
AV2 and engine units and strict clippy passed. Final native x86 AVX2,
AVX-512 ICL, SDE Ice Lake and Sapphire Rapids, and SIMD128 each passed
2,787,877 checkasm cases. Outlined-SIMD guards found zero functions on
x86, Arm and WASM. Native Jetson NEON passed 2,942,877 checkasm cases.

The changes landed on `variance-integration` at `a3572125c` as
`d75fb1c2a` (coefficient pricing), `13f17929e` (block RD and parity),
and `bbf79a107` (motion prices). The landed AV2 and shared encoder
source matches the timed build. The landing verifier passed 1,078
Rust tests and 503 eval tests, along with lint checks. All 544 streams
passed conformance, including 23 AV2 streams decoded by avmdec, dav2d,
and nanocodec. Both verification markers recorded `a3572125c`.

## AV2 modelled coefficient rate in mode decision (av2-cheap-rate, 2026-11-18)

Goal (Mark, "something bold"): AV2 Faster from 667.6 c8a Fixed QP fps (W / J -13.3 / -22.2) towards ~850
(AV1 Faster 849, -6.2 / -18.3; M12 906) by pricing every mode-decision trial's coefficients with a fitted
model instead of the frozen-CDF walk, keeping most of the quality lead. Branch `av2-cheap-rate` (from
variance-integration 752dbf628), work dir `~/nanocodec-data/work/av2-cheap-rate/`.

**Stage plan** (each run <= 30 min, whole task <= 3 h; box lens about 8 min a variant, c8a session about
10 min, pool L1 about 15 min, L3 and final-check about 25 min each):

| stage | what | beside it | est. wall |
|---|---|---|---:|
| P0 | pricing share from the existing c8a perf ranks (Astra, same day): frozen walk + its contexts | worktree, reading | 10 min |
| P1 | model behind `av2.coeff_rate_model` in the frozen-estimate path (exact all-zero / EOB / type symbols, levels from per-class linear weights on zero / 1 / 2 / >=3 counts, low-range sum and remainder bits, signs; the entropy context from one pass to the EOB); a one-off feature dump build | dump encodes on TRAIN clips locally | 45 min |
| P2 | least-squares fit per (transform size, plane, quantizer category) on TRAIN, error on VAL; weights into the code | box release build | 15 min |
| P3 | lens W / J for Faster and Fast, exact vs model (box, side by side) | c8a fixed-QP session timing the four + M12 | 20 min |
| P4 | survivor: CBR pool L1 -> L3 with x86 callgrind dCPU (k 0.6), final-check started with L1 | long single-key run, static_recovery | 35 min |
| P5 | preset, preset_identity, landing, ledger, ideas; AV1 Fast / Faster question answered from its own profile share | | 20 min |

Critical path about 2 h 25 min. AWS only through the timing tools (expected < $0.5).

**Results (2026-11-18 15:40).**

- **P0, pricing share** (Astra's c8a perf ranks of AV2 Faster at d0271b375, self cycles of the frozen walk
  `code_levels::<FrozenPricer>`, its `low_range` pricer and `levels::base_context`): FourPeople 19.4 / 6.1 %
  (q135 / q210), SnowMountain 18.5 / 9.9 %, WestWindEasy 12.8 / 3.3 %, Johnny 10.4 / 2.4 %. Removing all of
  it buys at most about 10-12 % of chart time: pricing alone cannot take Faster from 668 to ~850 fps. AV1
  Faster's `CoeffCdfs::cost` on the same points is 1.2-7.6 % (FourPeople 6.9 / 2.8, SnowMountain 7.6 / 4.3,
  Johnny 3.3 / 1.6, WestWindEasy 2.1 / 1.2): at most a few per cent, and AV1's linear-pricing attempts
  (key 2026-11-16, inter residual 2026-11-17) failed final-check, so the model is not ported to AV1.
- **P1-P2, model** (`coeff/rate_model.rs`, `av2.coeff_rate_model`): exact all-zero / EOB / type symbols; the
  level walk replaced by 10 fitted weights per (transform size, plane type, quantizer category) over one pass
  to the EOB (zero / one / two / larger levels per frequency region, low-range increments, constant) plus
  counted sign and remainder bits. Fit: 0.89 M sampled frozen estimates from 22 TRAIN clips (Faster at QP
  110 / 160 / 210, Fast at 160, 40 frames), least squares. Error of the level rate: TRAIN 5.5 % relative MAE,
  VAL (13 clips, 0.43 M blocks) **5.7 % relative MAE, bias +0.3 %, correlation 0.999** (luma 5.6 %, chroma
  9.1 %; TX4 9.6 %, TX8 7.3 %, TX16 5.7 %, TX32 4.7 %, TX64 3.3 %).
- **P3, lens and c8a** (box lens vs x264 medium; one c8a session, 12 sequences x 6 QPs, M12 897.6 fps):

| variant | lens W / J | c8a fps | CBR 600 x86 instr (lowlight / crowd / bodycam) |
|---|---:|---:|---:|
| Faster | -13.3 / -22.2 | 692.5 | |
| **Faster + model** | **-12.8 / -21.7** | **754.4 (+8.9 %)** | -6.1 % (-10.2 / -4.3 / -3.8) |
| Fast | -18.1 / -25.1 | 607.0 | |
| **Fast + model** | **-17.7 / -24.6** | **670.5 (+10.5 %)** | -6.0 % (-9.9 / -4.4 / -3.6) |

  W +0.4-0.5 for -8 to -9.5 % time, far better than any AV2 parameter lever on the Fast -> Faster line (one
  layout W +2.3 for -6 %, skip estimate W +0.5 for -2 %). Fast + model (670 fps, W -17.7) now dominates the
  shipped Faster (692 fps, W -13.3): the Faster rung could be rebuilt from Fast + model plus cheaper levers.
  Long single-key run (900 f, CBR 600, PSNR-Y per third, Faster + model vs Faster): crowd_mot20_02
  -0.02 / -0.02 / -0.01 dB, chirla static -0.08 / +0.04 / -0.02 dB, no drift.
- **P4, CBR pool (Faster + model vs Faster, dCPU -6.1 % x86 instructions, k 0.6, rotation 2026-11-18):** L1
  J -2.85 % [-3.51, -2.33], L2 -3.29 % [-3.57, -3.00], **L3 -3.37 % [-3.58, -3.15] BETTER** (n 78; quality
  alone about +0.3 %). final-check (600 f, keys every 10 s, no CPU credit): quality **+0.79 % [+0.40, +1.01]**
  (PSNR +0.7, VMAF v1 +0.5, MS-SSIM +1.0 %; FL7 = Faster itself was +1.70 %), flicker 0.00 dB, periodic-key
  pulse balanced dKey1 -0.02 / dKeyN +0.01 dB, worst clip +0.88 dB (meva_admin static, J +1.3 %, its first
  key -0.10 dB: the later keys stand a little above slightly coarser static P frames). Judged under the pulse
  rule as a speed rung's cost, not a block.
- **Decision.** Landed: the model (`de769478b`, default 0, exact) and **AV2 Faster with
  `av2.coeff_rate_model = 1`**: 754 fps on the c8a lens (0.84x M12, was 0.77x) at W -12.8 / J -21.7, still
  ahead of AV1 Faster (849, -6.2 / -18.3) and M12 on both quality axes. ~850 fps is not reached: the walk was
  at most ~10-12 % of chart time and the model removes most of it. **AV2 Fast + model** (670.5 fps, W -17.7 /
  J -24.6, CBR -6.0 % instructions) is not landed: it has lens, c8a and instruction counts only; next step is
  its pool L1 -> L3 + final-check (about 45 min). With it, Fast would sit at the old Faster's speed with
  W 4.9 points better, and Faster could then be rebuilt from Fast + model plus the cheapest Faster levers.
- **Next speed for Faster** (the remaining gap to 850 fps is about 12 % of time): with trials cheap, the
  biggest AV2 symbols left are the final writer (`Writer::code_valid` + writer walk 4-10 % at q135), parity
  conformance (`conform_parity` 1-5 %, it runs in every trial's quantization), the MV reference grid
  (`candidates_for` + `fill` 2-4 %) and motion search; the fitted model could also price `coeff_trim`'s
  per-level decisions. Ledger: lens rows `nanocodec-av2@faster+fr1` / `@fast+fa1`, c8a cost rows (base
  faster / fast), screen and final-check rows. Fit script, dumps and logs: `~/nanocodec-data/work/av2-cheap-rate/`.

**AV2 Fast + model (coordinator's go, 2026-11-18 16:00).** Stage plan, all side by side (<= 50 min):
pool L1 -> L3 with CPU credit -6.0 % (~45 min at today's load) | box build of the preset binary (7 min), then
final-check `--preset fast` (~30 min) | long single-key run (5 min) | preset_identity, only AV2 Fast may move
(5 min) | land if it holds on the Fast -> Default line (5 min).

**AV2 Fast + model, result (16:45):** CBR pool at dCPU -6.0 % (x86 instructions), k 0.6: L1 J -2.76 %
[-4.10, -2.23] (drone class quality +5.8 % at L1, gone at L2), L2 -3.27 % [-3.51, -3.02], **L3 -3.30 %
[-3.55, -3.04] BETTER** (n 78). final-check quality **+0.74 % [+0.45, +0.89]** (PSNR +0.6, VMAF v1 +0.7,
MS-SSIM +0.9 %), pulse balanced dKey1 -0.00 / dKeyN +0.01 dB, worst clip +0.75 dB (judged as Faster's).
Long single-key run (900 f, CBR 600): crowd -0.02 / -0.03 / -0.02 dB, chirla static +0.01 / -0.11 / -0.08 dB.
preset_identity: 297 / 306 identical, the 9 differences all AV2 Fast. Landed: AV2 Fast at 670.5 c8a fps
(was 607.0) and W -17.7 / J -24.6,.

## AV2 exact mode decision, motion search and key planning (2026-11-18)

The performance control is the measured 556a3dc75 release from the
previous section. The experiment branch starts at 228579fdb. The AV2 Fast
comparison applies the nine 5768ef526 preset options to the frozen
control. Coefficient pricing, rate estimation and every preset choice
are outside the changes.

- **Mode decision.** AV1 builds a reference stack for the current block
  and shares it across decisions. AV2 also memoizes the final list.
  Its underlying candidate builder accounted for about 82,000 self
  cycles per frame on Zen 5 for SnowMountain q135, and about 717,000
  on WestWindEasy. The trial shared adjacent cell reads across the
  coding-order check, mode context and scan, including the compound
  scan. The overlapping positions of an 8×8 block used the same cell.
  The candidate order and context stayed exact.
- **Full-pel motion search.** AV1 and AV2 already use the same
  `SbSearchContext`, search window and four-position SAD kernel. On
  Johnny q135, the kernel used about 276,000 and 435,000 self cycles
  per frame for AV1 and AV2 on Zen 5, and 443,000 and 751,000 on Jetson.
  The search now uses its four-position path for the extra predictors
  too, preserving position order and ties. It evaluates neighbor
  predictors before testing the mixed-motion gate, as before.
- **Key planning.** AV1 and AV2 share DC prediction from source
  neighbors and the bottom-up partition planner. AV1 estimates the
  remaining distortion in the transform domain. AV2 measures exact
  reconstructed pixel SSE. For an AV2 transform with no coded
  residual, the exact cost uses the prediction's SSE directly. It
  reuses the pre-transform zero test's SSE when available and avoids
  writing the prediction to reconstruction scratch. Nonzero residuals
  still use the same reconstructed samples and squared error.

The profile figures are from the matched AV1/AV2 q135 runs in the previous
section. The two chart runs use the same 12 public clips and 130 frames
per point, with six quantizer pairs on Zen 5 and two on Jetson. AV1
Faster and SVT-AV1 4.3.0 M12 are timed beside the AV2 revisions. The
figures use the geometric mean across clips after taking the median
of repeated task-clock readings and averaging the QPs per clip. The
Zen 5 chart uses three measured rounds and Jetson uses five.

| Encoder revision | Zen 5 fps | Jetson fps |
|---|---:|---:|
| AV2 Faster control | 676.59 | 172.27 |
| AV2 Faster after adjacent motion cells `04e5b19a6` | 674.24 | 171.90 |
| AV2 Faster after extra full-pel batches `43d8483db` | 677.28 | 172.60 |
| AV2 Faster after key-planner SSE reuse `6b9f55670` | 678.39 | 172.60 |
| AV1 Faster control | 848.15 | 211.96 |
| SVT M12 | 901.61 | 178.57 |

Per-commit counters use the immediately preceding revision as control.
These are means of per-case paired medians on FourPeople, SnowMountain,
Johnny and WestWindEasy at q135 and q210, five rounds, with four
shuffled links on Zen 5. The streams for all 24 cases matched on both
machines and at every layout.

| Change | AV2 preset | Zen 5 instructions | Zen 5 user cycles | Jetson instructions | Jetson user cycles |
|---|---|---:|---:|---:|---:|
| `04e5b19a6` | Faster | -0.134% | +0.237% | -0.005% | +0.515% |
| `04e5b19a6` | Fast | -0.117% | +0.403% | +0.004% | +0.512% |
| `04e5b19a6` | Default | -0.123% | +0.254% | -0.007% | +0.331% |
| `43d8483db` | Faster | -0.166% | +0.168% | +0.167% | -0.567% |
| `43d8483db` | Fast | -0.152% | -0.083% | +0.155% | -0.557% |
| `43d8483db` | Default | -0.103% | -0.065% | +0.114% | -0.374% |
| `6b9f55670` | Faster | -0.034% | -0.393% | -0.001% | +0.060% |
| `6b9f55670` | Fast | -0.062% | -0.349% | -0.014% | -0.026% |
| `6b9f55670` | Default | -0.083% | -0.309% | +0.026% | -0.190% |

Raw counters and timings are under `work/astra-av2-speed-20261118/{zen5,jetson}-followup/{chart,pairs}.json`.


The two paired Jetson sessions put the adjacent-cell trial at +0.25%
and +0.52% cycles on Faster. The final screen also found +0.51% on Fast
and +0.33% on Default. The prior scan was restored. The motion-search
change reduced Jetson cycles in both sessions and cut retired Zen 5
instructions by about 0.17% on Faster. The Zen 5 cycle effect varied
between sessions. The key-planner change cut Zen 5 cycles by about
0.39% and was flat on Jetson Faster. Both changes were retained.

Each trial matched 306/306 preset streams. The timings isolate the
non-pricing changes against the earlier release. The model-enabled
rebase matched another 306/306 streams and the nine cases of the
Fast preset updated during landing. Native and SDE x86 and SIMD128
each passed 2,909,101 cases, NEON passed 3,064,091, and the outlined-SIMD
guards found zero functions on all three architectures.

### Retained changes

Motion search landed as `bdbd5ec5c` and key-planner SSE reuse as
`2b29abe88`. The follow-up `66787f493` restored the previous motion scan.
The fresh chart run uses the same frozen pre-model control to isolate
the two retained changes. Both anchors ran beside them in each session.

| Encoder | Zen 5 fps | Jetson fps |
|---|---:|---:|
| AV2 Faster control | 678.95 | 170.49 |
| AV2 Faster with both changes | 681.51 | 170.58 |
| AV1 Faster | 846.15 | 209.67 |
| SVT M12 | 905.74 | 178.10 |

The chart differences are +0.38% Zen 5 and +0.05% Jetson.
The 850 fps target remains open. Faster's four-layout Zen 5 paired
medians averaged -0.200% instructions and -0.055% cycles.
The Jetson pairs averaged +0.166% instructions and +0.133% cycles.
Every stream in the eight paired cases matched across revisions and
architectures. Raw logs are under
`work/astra-av2-speed-20261118/{zen5,jetson}-kept/`.

The retained patch at `65e860fb3` passed 306/306 preset identity
cases with the fitted model enabled on both AV2 Faster and Fast.
Its scoped conformance passed all 23 AV2 streams. The preceding full
landing conformance passed 544/544 streams. The retained landing
verifier passed 246 scoped Rust tests and 513 eval tests,
along with lint and the WASM reference stream checks.

## AV2 packed replay and zero-residual screen (2026-11-18)

Screened AV2 Faster with the fitted rate model at `590724197` on Zen 5
c8a. Five rotated native perf rounds used one gate-profile link per
variant, 96 frames each of FourPeople (480×270) and Johnny (1280×720),
and fixed qindex 135 and 210. The ranges below span the four paired
case medians, relative to the shipped base-frame texture scale of 4.

| Trial | User cycles | Retired instructions | IVF bytes | Luma PSNR |
|---|---:|---:|---:|---:|
| Packed replay | −0.29% to +1.50% | −0.01% to +0.02% | identical | identical |
| Base-frame scale 0 | +1.13% to +6.18% | +0.00% to +1.97% | −0.02% to +0.54% | −0.005 to +0.004 dB |
| Base-frame scale 6 | −0.59% to +0.65% | −1.02% to −0.19% | −0.45% to +0.20% | −0.026 to 0.000 dB |
| Base-frame scale 8 | −1.00% to +0.57% | −1.40% to −0.45% | −0.46% to −0.04% | −0.084 to +0.002 dB |

The replay prototype recorded rounded Q12 CDF edges and common
bypass literals in one 32-bit word. Eight entropy tests passed and
the four IVF hashes matched the control. The near-flat instruction
counts led to retiring the prototype at the screening stage.

Scale 0 removes the texture fallback on base frames. The exact SSE
test and the existing scale 8 on nonbase Faster frames apply in all
cases. Each scale change altered the streams. The frame SSE logs
measure luma PSNR at fixed QP. The small, mixed cycle differences
at scales 6 and 8 ended the trial with scale 4 retained. The screen
used a single link per build and no Jetson runs or full chart.
Raw data and the replay patch are under
`work/astra-av2-writer-zero-20261118/`.

**Calibration and two-stage pricing (Mark's go via the coordinator, 2026-11-18 16:30-17:40).** Built on
branch `av2-rate-calib` (commit f5fab3f6d, not landed): shared `nc_encoder::rate_model` with
`RateCalibration` (per-class running ratio of exact to modelled level rate, prior 64 bits a side, fed by the
exact walk of every written block through a tallying coder: causal, deterministic) and `Shortlist` (the
model's best k of a block, re-priced exactly: intra candidates and inter layouts); AV2 `av2.coeff_rate_model`
2 = calibrated, `av2.coeff_rate_exact_top` k. AV1 could calibrate its SVT linear EOB rate the same way, but
it would inherit the same result. Stage plan was C0 code 35 / C1 box lens 25 / C2 c8a 20 / C3 pool + final-check
45 / C4 land 15 min. Lens (W / J vs x264 medium; box) and one c8a session (M12 900.3) at 5cb7586fb; CBR 600
x86 instructions, mean of lowlight / crowd / bodycam:

| preset | variant | lens W / J | c8a fps | CBR instr |
|---|---|---:|---:|---:|
| Faster (model) | base | -12.8 / -21.7 | 749.9 | |
| | calibrated | -12.8 / -21.7 | 734.9 | +1.6 % |
| Fast (model) | base / calibrated | -17.7 / -24.6; -17.6 / -24.6 | | |
| Default | base (exact walk) | -25.2 / -34.7 | 332.9 | |
| | **model** | **-24.9 / -34.4** | **358.5 (+7.7 %)** | **-4.9 %** |
| | calibrated | -24.9 / -34.5 | 351.4 | -4.0 % |
| | calibrated + exact top 2 | -25.2 / -34.9 | 323.9 | +1.1 % |
| | calibrated + exact top 3 | -25.1 / -34.5 | 322.4 | |
| Slow | base | -28.4 / -36.2 | 126.0 | |
| | calibrated | -28.2 / -36.1 | 126.4 | -0.1 % |
| | calibrated + exact top 2 | -28.3 / -36.3 | 122.5 | +1.8 % |

- **Calibration: rejected.** The fitted model is already unbiased (VAL +0.3 %), so calibration moves the lens by
  at most 0.1 and its tally of every written block costs 1-2 % (Faster CBR pool L1 against the shipped model:
  J +1.18 % [+0.60, +1.82] WORSE at dCPU +1.6).
- **Two-stage exact pricing: rejected.** k 2 recovers Default's quality (W -25.2, J -34.9: J 0.2 better than
  the exact walk) but re-pricing two codings of every block costs more than the model saves (c8a -2.7 % fps
  against the exact walk, -9.7 % against the model); k 3 is no better. On Slow (TCQ luma, trellis) the model
  buys no time at all, so Slow pins 0.
- **Default + model: landed** (engine default `av2.coeff_rate_model` 1; Slow pins 0; Fast and Faster already
  set 1). CBR pool at dCPU -4.9 % (k 0.6; the pool grew to 108 final clips during the run, rotation
  2026-11-18): L1 J -1.18 % [-2.61, -0.87] (drone class quality +10.5 % at L1, not at L2/L3), L2 -2.51 %
  [-2.98, -2.32], **L3 -2.33 % [-2.70, -1.96] BETTER** (n 108). final-check quality **+0.11 % [-0.07, +0.27]**
  (ambiguous: PSNR +0.2, VMAF v1 0.0, MS-SSIM +0.3 %), pulse dKey1 / dKeyN -0.02 / -0.02 dB, no guard. Long
  single-key run (900 f, CBR 600): crowd 0.00 / -0.02 / -0.01 dB, chirla static -0.12 / +0.12 / -0.14 dB.
  preset_identity: 297 / 306 identical, the 9 differences all AV2 Default.

## AV2 on the Pareto frontier: map, CBR gap and Veryfast candidates (av2-pareto, 2026-11-19)

Goal (Mark): AV2 should own most of the quality-vs-speed frontier. Work dir `~/nanocodec-data/work/av2-pareto/`
(frontier script, callgrind profiles, lens and timing records).

**Frontier at 0.4.0** (`web/results/data/chart.json`). On the Fixed QP lens AV2 owns Faster / Fast / Default /
Slow on both Jetson and c8a (W and J), except that SVT M8 beats AV2 Slow on c8a Weighted. The fast-end points AV2
lacks are AV1 Faster (Jetson x1.12 of AV2 Faster's fps, c8a x1.03), SVT M12 (c8a only, x1.18) and AV1 Veryfast
(x1.40 / x1.46). On the CBR charts AV2 Faster needs x1.10 (AV1 Fast) to x1.70 (HEVC Faster) on the Jetson, AV2
Fast is dominated by HEVC Default on the Jetson (fresh and held-out: 50.0 fps J -40.0 against 50.4 / -43.1), and
AV1 Faster dominates AV2 Faster on VC-1K.

**Why AV2 is relatively slower under CBR** (callgrind of the CBR chart's own timing encodes: 3 clips, 150 f,
c9cff89f PGO, AVX2 tier). AV2 Faster / AV1 Faster instructions 1.25x (bodycam), 1.22x (crowd), 1.45x
(lowlight). Of the +14 M instructions per frame: the key frame about 26 % (0.92 G against AV1's DC-only 0.36 G:
AV2 searches intra modes in final coding: SATD ranking 240 M, `code_intra_plane` 269 M, `write_intra` 170 M per
key); P frames +23 %: final block coding (`encode_block`) +7.4 M / frame, loop filters +3.5 M (deblocking 2.8 M;
AV1 Faster has deblocking off), mode decision +1.6 M. The temporal-layer gates keep lowlight flat for both codecs,
so Faster's `nonbase.*` cuts never apply there.

**Veryfast candidates** (on AV2 Faster or Fast; lens W / J against x264 medium; same-session c8a and Jetson
fixed-QP fps; x86 instructions of the CBR chart's timing encodes against Faster):

| candidate | lens W / J | c8a fps | Jetson fps | CBR instr |
|---|---:|---:|---:|---:|
| Faster | -15.5 / -22.6 | 761.6 | 188.0 | 0 |
| VFa: Faster's non-base cuts on every frame | -10.4 / -19.1 | 807.7 | | |
| FBm: Fast + FB (18 Nov) + rate model | -10.5 / -19.2 | 818.8 | 196.2 | -2.1 % |
| VFc: VFa + key intra cuts K | -9.6 / -18.2 | 835.3 | | |
| VFb: VFa + every superblock light | -6.1 / -16.8 | 825.9 | 200.7 | -7.9 % |
| VFd: VFb + K + non-base deblocking off | -4.1 / -14.6 | 877.2 | 212.6 | -13.3 % |
| AV1 Faster | -6.8 / -18.3 | 785.0 | 209.8 | |
| SVT M12 | -1.5 / -10.4 | 891.7 | 178.1 | |

On c8a FBm and VFc dominate AV1 Faster, and VFd is the only point faster than AV1 Faster on the Jetson. On CBR
content they buy little: VFd's CBR pool L1 against Faster at dCPU -13.3 %, k 0.6: J_real **+4.91 % [+1.95,
+8.06] WORSE**, every class guard over (bodycam quality +18.7 %, pan +18.1 %, lowlight +11.1 %, crowd +8.6 %).
**No AV2 Veryfast landed**: parameter cuts still cost quality 2-5x faster than AV1's, on CBR content as on the
lens. The fast end needs code speed in final block coding, deblocking and key-frame coding (above), not presets.

**Key-frame intra ranking** (Mark: no DC-only keys). Shared engine piece landed at b3c08f71d:
`nc_encoder::LevelRateModel` / `LevelStats` (coefficient bits from level sum, nonzero count and EOB, per-size
weights fitted per codec, as libaom's real-time `av1_block_yrd` prices modes after a Hadamard and quantisation)
used through `shortlist_intra`. AV1: `av1.keyframe_satd_modes` and `av1.keyframe_model_candidates` (default
off). Offline (195 k final-coding blocks, every mode RD-costed, 6 VAL clips at three qindex): the mode-choice RD
regret against the full search, as a share of DC-only's, is 70 % for SATD top-1, 29 % for SATD top-2 + RD and 25 %
for the model's top-1. Per AV1 Faster key (720p, q195): SATD top-7 -> model top-1 +50 % instructions over
DC-only, bytes -2.0 to -2.8 %, PSNR-Y +0.02 to +0.07 dB (full search +88 %). CBR pool L1 for AV1 Faster: quality
about 0.0 %, J_real +1.97 % [+1.54, +2.38] at dCPU +3.3 % (k 0.6): metric-neutral; held for the owner's call. The
full final-check is owed (it needed about 5.5 h at the day's load).

**AV2 Fast takes the Default's rate and structure arms** (step B: AV2 Fast was dominated by HEVC Default on the
Jetson CBR charts). Fast had pinned off, as each landed for the Default, the engine QP cadence scale
(`rate.cadence_scale` 0.7), the key-period ceiling, the key still boost, inherited cadence depth, the unified
reference plan and the quiet second before keys; it now takes the engine values. x86 instructions (CBR 600, the
chart's three clips) -0.9 %. CBR pool against the old Fast (k 0.6, dCPU -0.9): L1 J -1.25 % [-1.94, -0.60], L2
-3.95 % [-4.88, -2.96], **L3 -3.31 % [-3.91, -2.69] BETTER** (n 108; quality alone -2.77 %: static -6.1 %, drone
-11.0 %, bodycam +0.5 %, videocall +1.0 %), no guard, periodic-key pulse -1.20 to +0.28 dB. Fixed QP lens (box) W / J
-19.8 / -25.4 -> -20.2 / -25.6. Long single-key run (900 f, CBR 600, PSNR-Y per third): crowd_mot20_02 0.00 /
+0.01 / 0.00 dB, chirla static -0.04 / +0.21 / +0.34 dB. static_recovery 13/13. preset_identity: 27 / 36 AV2
streams identical, the 9 differences all AV2 Fast (Faster lists the old values). The full `final-check` is owed
(the PC's load made it a 5.5 h run on 19 Nov).

## Exact AV2 transform and quantization reuse (2026-11-19)

Inter coding passes the measured prediction SSE to the zero test when a
single transform covers that plane. Intra coding reconstructs into its
saved raster and copies the result once into the picture. AV2 passes its
separate DC rounding offset through the shared AV1-family quantizer,
which already corrects the DC lane. The DCT zero test uses a shift to
divide by the power-of-two scale.

The AVX2 Callgrind screen used the gate profile and 96 frames at 720p.
Every listed encode produced the same stream as the control build from
`32ce15901`.

| Preset and mode | Clip | Instruction change |
|---|---|---:|
| Faster, 600 kbps CBR | Johnny | −0.82% |
| Faster, 600 kbps CBR | WestWindEasy | −0.77% |
| Fast, 600 kbps CBR | Johnny | −1.02% |
| Default, 600 kbps CBR | Johnny | −1.23% |
| Faster, fixed qindex 166 | Johnny | −0.51% |

Applying AV1's bounded second DCT pass to the AV2 integer matrix
increased total instructions by 0.20–0.24%. An all-zero octet check in
the wide AVX2 quantizer changed total instructions by at most 0.02%. A guarded
16-bit row-butterfly trial saved 0.35–0.41% overall and remains archived.
Profiles, hashes and patches are under
`~/nanocodec-data/work/astra-av2-residual-20261119/`.

## Cheap intra beyond AV1 keys: P frames and AV2 keys (cheap-intra, 2026-11-19)

Owner goal: replace crude DC-only intra wherever the cheap recipe pays. Work dir
`~/nanocodec-data/work/cheap-intra/` (P-frame cost `box/pcost.py`, CBR cost `box/cbrcost.py`, key quality
`keyq.py`, targeted key check `keycheck/run.py`, screens `screen-*.log`). Costs are x86 callgrind instructions on
the build box, 720p Johnny / WestWindEasy / ControlledBurn (WestWindEasy carries nearly all P-frame intra);
J is the VC-1K worst six at fixed QP (`nceval.fixedqp ab`) unless a pool level is named.

- **The flat gate does not transfer to P frames.** The engine's `FlatGate` (DC residual energy per sample,
  x3 per size doubling; AV1 keys) on HEVC Fast P-frame intra: J -1.6 ungated (+3.9 % P instructions), -0.7 at
  gate 50 (+2.9 %), -0.5 at 150 (+1.6 %), -0.3 at 450 (+0.9 %); VVC Fast likewise (-0.7 at +9.5 % ungated, 0.0
  at gate 150). The gain sits on CUs DC already predicts fairly well, where planar wins: the gate removes
  exactly those. The P-frame gates were removed; `FlatGate` stays for keys.
- **Planar and DC is the P-frame set.** HEVC Fast: planar/DC J -1.8 [-2.4, -1.3] against -1.6 for planar,
  DC, H, V and the MPMs, at +2.2 % CBR P instructions (`hevc.inter_intra_smooth`, removed 2026-12-03; the DC-only path with planar
  ranked in: no trials, unconditional inter fallback) against +3.6 %. The engine's `IntraModeSet::Smooth`.
  Pool (k 0.6, dCPU 2.5): quality -1.31 % (L1) / -0.67 % (L2) but J +0.19 % / **+0.83 % [+0.52, +1.10]
  WORSE**: held for the owner's call. VVC Fast, the same (planar or DC by the proxy, no RD): J -0.3 [-0.6, +0.1] at +2.5 %, pool L1 **+1.31 % [+0.90, +1.76] WORSE**: removed.
- **AV2 Default P-frame intra stays DC.** `av2.p_intra_modes` 4 (the core set), gated or not: J -0.1 / 0.0 /
  +0.2 (as the earlier plain variants): rejected.
- **AV2 keys:** `av2.intra_flat_gate` (key blocks DC predicts within the gate keep DC luma unranked) and
  `av2.intra_modes` 4 (core set plus neighbours, ranked by modelled transform cost). Per key (fixed QP 160): gate
  150 x3 on the full direction search -11 to -26 % instructions, key bytes +0.7..+3.2 %, PSNR-Y +0.00..+0.07 dB;
  core set + gate + one RD candidate (`k4`) -18 to -31 %. Whole CBR 600 encode (120 f, keys every 2 s): gate
  Faster / Fast / Default -3.45 / -3.15 / -2.27 %, `k4` -4.61 / -4.42 / -3.12 %. **AV2 Faster takes `k4`**: pool
  (k 0.6) L1 -2.72 %, L2 -2.06 %, L3 **-2.50 % [-2.70, -2.29] BETTER** (n 108; quality +0.27 %, static +1.76 %,
  no guard, periodic pulse -0.10 dB). Keys every 2 s at CBR 600 (6 static + 6 moving clips): key PSNR-Y static
  +0.27 dB (chirla +1.09, london_bus +0.84, the rest -0.01..-0.14), moving -0.09 dB. The earlier key cut that
  lowered static periodic keys by 1.9 dB (one RD candidate, no deltas) did not include the core set's model
  ranking. Gate alone on Faster: L1 -2.03 %, L2 -2.10 % (its L3 not finished); Default gate: L1 -1.11 %,
  L2 -1.28 %. Final-check owed for the Faster change (PC load ~45).
  Reverted on its final-check (44ac86b0c: later keys -1.4..-2.7 dB from rate control's key budget) and
  re-landed after the rate-control fix 612fda158 (post-rc-rescreen, 2026-11-19, 612fda158's binary, preset
  files only): final-check (600 f, keys every 10 s, ladder, n 36) quality J +0.37 % [+0.16, +0.57] (the
  speed rung's quality cost; pool L3 quality +0.27 %), pulse +0.51 dB (chirla_seq_024) / long +0.82 dB
  (chad_1_093). Re-coded keys (PSNR-Y, frame 300, anchor -> candidate): chad_1_093 298k 28.20 -> 27.65
  dB (8 frames before 28.87 -> 29.43, whole clip +0.10 dB), 148k 26.35 -> 26.21; otw_natural_noise 92k
  25.36 / 25.36, 765k 35.37 / 35.38; chirla_seq_024 60k 34.49 -> 33.51 (whole +0.13 dB), 150k 38.82 ->
  38.78. Pool (k 0.6, dCPU -4.61) L1 -2.72 %, L2 -2.06 %, L3 -2.50 % [-2.70, -2.29] BETTER, as before
  the fix (150-frame windows hold one key). static_recovery 13/13; preset_identity 297/306, the 9 AV2 Faster.
- **HEVC exact:** P-frame intra CUs reuse the inter-fallback comparison's mode search (6b36abb50).
- **AV1 Veryfast keys back to DC** (5a8d64c20): ranked keys failed
  `static_recovery::av1_layered_streams_recover_at_the_next_base_frame` (48.7 against 51.2 dB at frame 28,
  tolerance 1.5; DC keys 50.1). Diagnosis: the starved key is equally poor (26.8 / 27.2 dB); the reuse term
  refines the still cells once at the next base frame (frame 20) to a level that moves 48.6-50.8 dB with small
  key differences, and is right not to refine again (the cells are then better than the inter level would
  code them). The undisturbed stream's lift at frame 28 comes from its inter level falling to a step of 3.25,
  while the starved stream's stays at 12-21 for the rest of the run: the gap is rate control after the starved
  key and the refinement's spend, not the reuse gate. Fix there, then Veryfast can take the ranked keys.
  Fixed in rate control (rc-keys, 2026-11-19: a requested key carries the earlier key's unpaid loan,
  `docs/handoff/rate-control.md` "Keys on still pictures and after starved keys"); Veryfast takes the ranked
  keys again and `static_recovery` passes.
- **AV1 key change, owed final-check:** targeted key check instead (CBR 600, keys every 2 s, 300 f, against
  DC-only keys): Faster key PSNR-Y +0.065 / +0.051 dB (static / moving), pulse +0.058 / +0.040; Fast
  -0.025 / +0.048 (static_chirla_s000c3 key -0.47 dB).

## AV2 chroma freeze on still luma (av2-chroma, 2026-12-04)

`nc-cli` test `static_chroma_veto::av2_never_freezes_a_chroma_ramp_or_pan` (every AV2 rung). Before the
fix, AV2 faster let a chroma ramp (+1 level every 3 inputs, luma still) fall 5 levels behind and froze a
chroma-only pan for 3 inputs in 4 (error 9.45), with the static skip on or off; fast / medium let the pan
lag 3.87 / 5.12. Measured mechanism (per-block log of the skip estimate, faster, 64x64 blocks):
- `av2.chroma_weight_adapt` (0.67 x the previous frame's `MSE_Y / MSE_C`, clamped 0.25..16) fell
  3.04 -> 0.57 -> 0.25 within three inputs: the chroma error the encoder left uncoded raised `MSE_C`,
  which lowered the weight, which left more chroma uncoded. Now raised to the weight without feedback
  where below it (the squared step ratio with `av2.chroma_rd_by_step`, else 1;
  `nc_encoder::adaptive_error_weight`, also the engine policy's `chroma.weight_adapt` path, which
  only VP9 and AV2 read and only with `chroma.policy` 2, off in every shipped preset).
- `av2.skip_estimate` (faster: `nonbase.av2.skip_estimate = 32`) settled skips on luma SSE + weight x
  chroma SSE < 32 lambda per 256 samples: U SSE up to 118k x 0.25 passed a threshold of 116k (lambda
  227). Now the estimate settles a block only where the coder would itself take both chroma residuals
  as all-zero levels without transforming them (`Quantizer::dct_zero_without_transform`, the one
  predicate `Quantizer::code` uses: the exact SSE bound at the active steps and rounding, flat matrix
  only, then the texture test where `av2.zero_test_texture_scale` enables it), or a plane has no error.
  What it guarantees: the estimate skips no chroma the coder's own trial would transform. Not
  guaranteed: that the chroma would quantize to zero where the texture test (a heuristic) accepts it.
  Witnesses (`block_coder/quantizer.rs` tests, the coder's transform and quantizer as oracle): an
  8x8 U +1 at qindex 114 under chroma matrix level 0 codes a level and is not called zero; a 16x16 U
  of rows +2 x4, -2 x8, +2 x4 at qindex 140 codes a level and is not called zero by the SSE proof.
Each alone does not pass (weight alone: faster pan 6.47; estimate off alone: 4.37); both: pan 2.56,
ramp 3 at faster, fast pan 2.48, medium 1.76, slow 1.64, slower 1.84; ramp <= 2 at each.

**Codec-local heuristics owed to the engine (listed, not done):** `av2.skip_estimate` and
`av2.chroma_weight_adapt` are AV2-only heuristics in a codec crate; no other codec has either. Their
shared equivalents are the engine's early skip (`decision.early_skip`, `encoder/static_skip.rs`: the
skip test against the quantizer's dead zone, chroma included) and the engine chroma policy
(`chroma.policy` 2 with `chroma.weight_adapt` / `chroma.gap_slope`, `nc_encoder::chroma_policy`). Both
should replace AV2's own versions once screened (AV2 on `chroma.policy` 2; the skip estimate retired for
`decision.early_skip`); not done in this fix.
