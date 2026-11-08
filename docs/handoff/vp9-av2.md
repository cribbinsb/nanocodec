# VP9 / AV2 implementation branch

Updated 2026-11-08. Branch **`feature/vp9-av2`**, isolated worktree
`/home/mark/nanocodec-data/worktrees/vp9-av2`, based on shared commit `31eeda8`.
Main/shared checkout remains untouched by this work. The
[implementation plan](../analysis/initial-av2-vp9-plan.md) is on the branch
(`2388039`); initial bitstream foundations were committed as `9e76dff`.

## Current implementation

**VP9 now encodes and decodes complete native keyframes, both lossless and lossy.**
It no longer relies on reference-generated tile/coefficient data. The implementation
is exposed through `nc_vp9::intra::{encode_keyframe, decode_keyframe}` and the
`intra_frame` example. This is a scalar correctness baseline, not a competitive
production preset or an implementation of the shared `CodecBackend` yet.

Supported emitted subset:

- Profile 0, 8-bit planar 4:2:0; dimensions divisible by 8, up to 4096 per axis.
- Keyframes, one tile, fixed 8×8 coding blocks with DC prediction.
- 4×4 reversible Walsh-Hadamard at qindex 0, 4×4 DCT at qindex 1..255.
- Full signed coefficient token categories and default probability models;
  spatial coefficient contexts and partition contexts, including superblock edges.
- Simple nearest-integer quantization; zero quantizer deltas; loop filter off.
- Encoder reconstruction and a bounded own subset decoder. Unsupported tools are
  rejected explicitly. The decoder is not a general replacement for libvpx.

`nc-vp9` additionally provides the boolean entropy coder, keyframe header
reader/writer and generated default tables from pinned libvpx. There is no native
inter prediction, rate control, shared planner integration, CLI codec selection,
SIMD optimization or browser/demo selection yet. Do not report production VP9
quality/speed comparisons from this baseline.

**AV2 remains at final-v1.0.0 OBU framing**, now checked against the actual final
AVM C parser. Sequence/frame payloads, entropy coding and pixel reconstruction are
not implemented. It is not exposed as an encoder or evaluator codec. Header-only
validation does not replace AVM+independent-decoder picture conformance.

## References and evaluator

- Opt-in libvpx v1.16.0 and AVM v1.0.0 pins/build recipes. Both exact source
  commits have been shallow-fetched into the private reference prefix.
- VP9 evaluator anchors `vpx-vp9-rt-s6/s8/s9`: one thread, fixed quantizer, flat
  forward prediction, zero lag, no automatic alt-ref generation, AQ disabled.
- VP9 external gate uses FFmpeg's native VP9 decoder plus libvpx `vpxdec`.
  IVF overhead is excluded from payload bitrate.
- Notices are in `THIRD_PARTY.md` and `docs/licenses/`; generated tables carry
  attribution. Reference libraries are not linked into native Rust/WASM code.
- The pinned reference build recipes are still pending full builds. Native VP9
  external smoke checks used the installed **libvpx 1.14.1**, explicitly not a
  claimed 1.16 build. The entropy golden vector uses pinned 1.16 C source.

## Verification completed

- **80 fully native VP9 packets:** 8×8, 16×16, 72×40 and 128×72; black, white,
  gray, ramp and deterministic noise; native qindex 0, 1, 100 and 255.
  Encoder reconstruction, own decoder, libvpx and FFmpeg agree byte-for-byte.
  At qindex 0 they also reproduce the source exactly. Raw scratch is removed.
- **35 native AV2 framing vectors** agree with AVM v1.0.0's actual OBU parser.
  Tests include global/inferred/extended layer fields and LEB128 boundary sizes.
  Only three small original upstream C files are compiled in temporary storage;
  these are framing-only vectors with opaque payloads, not AV2 picture streams.
- **13 Rust tests:** entropy golden vector (20,000 symbols), coefficient category
  boundaries/sparse runs, reversible transform, native keyframe reconstruction,
  truncation and malformed packet checks, and AV2 framing bounds.
- New crates pass strict all-target clippy on x86, aarch64 and wasm32-wasip1
  with SIMD128 target flags. ARM/WASM checks are compile/lint, not runtime tests.
- Prior batch: 20 external frames with native rewritten keyframe headers match;
  131 evaluator tests and 22 subtests pass. This batch does not change evaluator
  code. Formatting, layering and diff whitespace checks pass.

Full `tools/ci/check.sh`, optimized reference builds, runtime ARM/WASM tests and
performance measurements remain pending. Host load stayed above the repository's
heavy-job threshold (roughly 32–50 during the native-frame batch). Only small
single-job builds, tests and external correctness runs were performed. No speed
or BD-rate numbers have been collected for native VP9.

## Paths and reproduction

Private Cargo target: `/home/mark/nanocodec-data/targets/vp9-av2`.
Private reference prefix: `/home/mark/nanocodec-data/anchors/vp9-av2` (~420 MiB
source, mostly AVM). No copied video corpus or retained reconstructed YUV.

```sh
cd /home/mark/nanocodec-data/worktrees/vp9-av2
export PATH="$HOME/.cargo/bin:$PATH"
export CARGO_TARGET_DIR="$HOME/nanocodec-data/targets/vp9-av2"
cargo test -j1 -p nc-vp9 -p nc-av2
cargo build -j1 -p nc-vp9 --example intra_frame
python3 tools/dev/vp9_intra_smoke.py \
  --encoder "$CARGO_TARGET_DIR/debug/examples/intra_frame"
cargo build -j1 -p nc-av2 --example obu_vectors
python3 tools/dev/av2_obu_smoke.py \
  --source "$HOME/nanocodec-data/anchors/vp9-av2/src/avm-v1.0.0" \
  --vectors "$CARGO_TARGET_DIR/debug/examples/obu_vectors"
```

One native picture can be encoded with:

```sh
"$CARGO_TARGET_DIR/debug/examples/intra_frame" 640 360 input.yuv /tmp/vp9-frame 100
```

The last argument is **native qindex 0..255**, not libvpx's public 0..63 scale.
Outputs are a raw `.vp9` packet, `.recon.yuv` and `.decoded.yuv`. The latter two
should match; delete them after checking. This example reads one frame, not a
video. The smoke tool supplies proper VP90 IVF framing for external decoders.

## Next concrete work

1. VP9: integrate the valid intra coding path with CLI/engine boundaries without
   running the entire shared analysis engine only to ignore its decisions.
   Add ordinary forward inter/reference handling, then rate-control calibration.
   Use block-by-block external checks as each tool is introduced.
2. Extend useful intra modes/transform sizes, skip decisions and loop filtering
   with measured costs. Keep current DC/4×4 path as a simple conformance fixture.
   Decide partial-edge handling before relaxing the multiple-of-8 constraint.
3. AV2: complete the 8-bit legal subset map from final AVM and implement sequence/
   frame payload syntax. Select/pin a final-compatible dav2d revision and verify
   COPYING; require AVM versus a verified independent decoder family before
   accepting picture streams. dav2d and rav2d are the same implementation family.
4. When load permits, build pinned anchors in the private prefix, re-run gates
   with libvpx 1.16, and run full workspace CI. Then benchmark and proceed to
   WASM/demo integration. Merge main into this worktree deliberately; never
   overwrite the other agent's main work.
