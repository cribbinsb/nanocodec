# VP9 / AV2 implementation branch

Updated 2026-11-08. Branch **`feature/vp9-av2`**, isolated worktree
`/home/mark/nanocodec-data/worktrees/vp9-av2`, rebased onto shared commit
`2871958`. This includes streamed measurements, the machine-wide FIFO slot queue,
native-geometry VMAF v1 and streamed CBR. Main/shared checkout is untouched.
See [v1 scope](../analysis/vp9-av2-v1.md) and
[original plan](../analysis/initial-av2-vp9-plan.md).

## VP9: native forward video, CLI and WASM

The native Rust implementation now emits Profile 0 8-bit 4:2:0 keyframes and
forward inter frames. Both have matching subset decoding. Implemented tools:

- One tile; fixed 8×8 coding blocks; dimensions divisible by 8, at most 4096 per axis.
- DC, vertical, horizontal and true-motion intra prediction, with spatial mode
  contexts and the corresponding 4×4 DCT/ADST transforms and coefficient scans.
- Lossless reversible WHT at qindex 0; native quantizer range 0..255.
- LAST reference, ZEROMV/NEWMV, quarter-pel luma and corresponding chroma
  bilinear compensation, bounded scalar search and default MV contexts.
- Coefficient residuals and skip syntax; effective skip state after zero-EOB inter
  blocks is carried into subsequent contexts. Scalar normative deblocking runs
  before reference storage; initial filter strength is qindex/8, still untuned.
- Stateful encoder/decoder, keyframe resets and transactional decoder references.
- `Vp9Backend` integrates with shared GOP/reference/rate-control infrastructure.
  A small optional picture-pipeline hook avoids running shared block analysis
  only to discard its decisions; existing backends retain their ordinary path.
- CLI `--codec vp9`, VP90 IVF encode/decode, fixed quantizer and existing realtime
  CBR controls. Native evaluator adapter is `nanocodec-vp9` (flat layer only).
- Browser/WASM encoder and own decoder dispatch, demo choice and VP90 download.
  Unsupported geometry/layers/parameters are rejected explicitly.

This remains a scalar fixed-block baseline. It is **not** a competitive-speed or
BD-rate result. Larger partitions/transforms, better mode/rate decisions, optional
filters and SIMD remain performance work. The decoder supports the emitted
subset, not arbitrary VP9 streams.

## AV2: verified primitives and first picture probe

AV2 is native Rust final-v1.0.0 syntax, not AV1-labelled framing or a library wrapper.
Implemented: OBU framing; basic 8-bit420 sequence payload; one-tile keyframe prefix;
range entropy writer/reader, true bypass and trained-rate CDF adaptation.
A native 64×64 all-gray tile has decoded correctly in the independent dav2d
implementation. This is a picture-path probe, **not a general AV2 encoder**.

Residual-bearing pictures, own picture decoding, inter prediction, rate control
and product integration are still in progress. No AV2 UI/native evaluator encoder
is exposed. The evaluator has experimental AV2 external-decoder dispatch so new
picture probes can use the same streamed conformance engine.

Details: [AV2 subset map](../analysis/av2-subset.md).

## Verification completed

- Previous native VP9 intra baseline: 80 keyframes, four sizes, five contents,
  qindex 0/1/100/255; own decoder, libvpx and FFmpeg-native match reconstruction.
- New combined VP9 path: eight 8-frame streams (64 frames), sizes 8×8 and 72×40,
  ramp/noise, qindex 0/100, keyframe reset at 5. Motion, directional intra,
  hybrid transforms, skip and filtering pass all three decoders. Lossless
  frames independently match source hashes. Expanded matrix is pending below.
- CLI: two 6-frame 72×40 CQP/CBR streams pass all three decoders, key interval 3.
- Actual WASM: four-frame native roundtrip, lossless/inter equality, forced key,
  live RC enable/disable and 30-second GOP; invalid 320×180 geometry rejected
  readably. Demo container tests pass.
- Header rewrite test: 20 libvpx-produced frames, including widths 510/514;
  original and rewritten streams match both independent decoders.
- Primitive VP9 oracles: boolean coder 20k symbols; MV coder original-C golden
  plus exhaustive even differences; all four hybrid transforms; 20k filter
  tap cases plus 48 frame hashes; all basic intra modes/neighbour availability.
  Reproduce with `tools/codegen/check_vp9_kernels.py` and exact pinned libvpx.
- AV2: 35 OBU framing cases match original AVM parser; eight complete sequence
  payloads match original AVM writer; 20k adaptive symbols plus bypass bits match
  a 25,099-byte original AVM entropy packet and decode correctly in both readers.
- AV2 gray probe: dav2d returns 6144 bytes, all 128, SHA256
  `cb11e05cb5da949c0e0f5b5a7cb310df35a96a22c45d1ada70d950859fe697d1`.
  AVM second-family picture check remains pending its build.
- Full workspace CI passes after the latest rebase: formatting, host tests/clippy,
  host and WASM SIMD checkasm, crate layering, WASM and ARM clippy. ARM was
  cross-compiled/linted, not runtime-tested.

## Remaining work and active checks

1. Finish expanded VP9 matrix through the current framework. The full `--inter`
   smoke now batches five contents×four quantizers×eight frames into one 160-frame
   stream per size, four points total. This replaces 80 process/slot cycles while
   preserving independent frame hashes and keyframe resets between cases.
2. Commit the current verified feature milestone. The
   user asked to continue to both v1 implementations; this milestone is not
   completion of that request.
3. AV2: finish residual-bearing tile coding and own decoding, verify AVM+dav2d,
   then inter and shared controls. A parallel module task is implementing final
   AV2 transforms with original-C validation; do not assume VP9/AV1 equivalence.
4. Expand VP9 useful partition/transform/search choices and collect verified
   speed/quality curves. No native codec BD-rate or speed result exists yet.

## References, storage and commands

Private Cargo target: `/home/mark/nanocodec-data/targets/vp9-av2`.
Private anchors: `/home/mark/nanocodec-data/anchors/vp9-av2`.
No video corpus copies or retained source/reconstruction/decoded YUV.

- libvpx v1.16.0 source `1024874c5919305883187e2953de8fcb4c3d7fa6`.
  Primitive C oracles use this pin. Full picture gates currently use installed
  **libvpx 1.14.1**, not a claimed 1.16 binary; FFmpeg explicitly uses native VP9.
- AVM v1.0.0 source `966a7d7cd6fcf60360caf5dc413b2aeeb65e144d`, full tools
  build ongoing (encoder-only TensorFlow dependencies make the default build
  substantial). Primitive oracles compile only the original required routines.
- dav2d source `237229ebfefd4eb8e0e25ad9636803bb93bae0c6`, COPYING inspected
  (BSD-2-Clause), scalar 8-bit executable SHA256
  `5fd2c3a38ae7073328b745198b5c62ca8c4010bb0084deaf08ed619a7a9a5128`.
  Actual sequence/gray-picture compatibility is established; full emitted-subset
  compatibility remains to be demonstrated. README retains stale draft language.

```sh
cd /home/mark/nanocodec-data/worktrees/vp9-av2
export PATH="$HOME/.cargo/bin:$PATH"
export CARGO_TARGET_DIR="$HOME/nanocodec-data/targets/vp9-av2"
cargo build --release -j2 -p nc-vp9 --example intra_frame
python3 tools/dev/vp9_intra_smoke.py --inter \
  --encoder "$CARGO_TARGET_DIR/release/examples/intra_frame"
python3 tools/codegen/check_vp9_kernels.py \
  "$HOME/nanocodec-data/anchors/vp9-av2/src/libvpx-v1.16.0"
```

All real picture tests use `nceval.point`/`gate_stream`, streamed hashes and shared
CPU slots; tiny gates may check decoders sequentially. No private raw-video loops.
Reference libraries are never linked into shipped Rust/WASM code. Licenses and
adaptation notices are in `THIRD_PARTY.md` and `docs/licenses/`.
