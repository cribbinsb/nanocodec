# VP9 / AV2 implementation branch

Updated 2026-11-08. Branch **`feature/vp9-av2`**, isolated worktree
`/home/mark/nanocodec-data/worktrees/vp9-av2`, based on shared commit `31eeda8`.
The main branch/shared checkout has not been modified by this implementation.
The [implementation plan](../analysis/initial-av2-vp9-plan.md) is cherry-picked
onto this branch (`2388039`). Do not fast-forward the other agent's main work.

## Implemented in the first batch

- `nc-vp9`: native Rust boolean arithmetic writer/reader, Profile 0 keyframe
  uncompressed-header parser/writer, explicit rejection of unsupported profiles,
  inter frames, segmentation and multi-tile layouts. The parser exposes bounded
  compressed-header/tile slices for the next implementation stage.
- `nc-av2`: final-v1.0.0 OBU framing parser/writer, including the length prefix
  before the header, five-bit type, temporal/embedded/extended-layer fields,
  inferred global IDs and header-only conformance constraints. Handles concatenated
  units, legal non-minimal lengths and malformed/truncated input.
- libvpx realtime evaluator adapters at speeds 6/8/9; fixed quantizer, flat
  single-thread forward coding. VP9 conformance uses FFmpeg-native plus vpxdec.
  IVF overhead is excluded from reported payload bitrate.
- Opt-in libvpx v1.16.0 and AVM v1.0.0 source pins and build recipes. Both
  annotated tags were resolved and shallow-fetched to the exact pinned commits.
  Default anchor builds remain unchanged.
- License/patent notices, small reproducible reference vectors, and an external
  VP9 header-rewrite correctness script. No external library is linked into the
  Rust crates.

**Neither crate yet encodes or decodes whole pictures.** Do not advertise new
nanocodec CLI/demo encoder choices or native VP9/AV2 speed/quality results.
The VP9 rewrite example retains reference-generated coefficients/tile data; it
validates our headers, not a native frame encoder. AV2 sequence/frame payloads,
entropy coding, transforms and prediction have not been implemented.

## Verified

- Eight new Rust tests pass, including exact output against a pinned libvpx C
  oracle for 20,000 boolean symbols and bounded parsing of an external keyframe.
- New crates pass strict all-target clippy on x86, aarch64 and wasm32-wasip1
  (SIMD128 target flags). These cross-checks are compilation/lint checks, not
  ARM/WASM runtime decoder tests.
- Evaluator tests: 131 passed, 22 subtests passed; only existing Optuna
  experimental-feature warnings.
- `vp9_header_smoke.py`: four five-frame streams (64×48 q0/q40, 510×34 q40,
  514×34 q63), replacing two keyframe headers per stream with our Rust writer.
  FFmpeg-native and libvpx both reproduce all original decoded pixels exactly.
  These checks used the installed libvpx **1.14.1**, not a claimed 1.16 build.
- Formatting, layering (12 crates), shell syntax and diff whitespace checks pass.

Full `tools/ci/check.sh` and reference-library builds are still pending: the
shared machine's load remained above the repository's heavy-job threshold
(roughly 32–44 during this batch). Only small single-job crate checks and tiny
external correctness runs were performed. No performance timings were taken.
The AVM recipe has not been build-tested. AV2 has not passed an external decoder
oracle pair; it is intentionally absent from the evaluator codec registry.

## Paths and reproduction

- Private Cargo target: `/home/mark/nanocodec-data/targets/vp9-av2` (~51 MiB at
  initial checks).
- Private pinned references: `/home/mark/nanocodec-data/anchors/vp9-av2` (~420 MiB,
  source only, mostly AVM; no duplicate video corpus).
- Temporary generated/decoded YUV, oracle C compiler output and smoke streams
  are removed automatically. Retained test vectors total under 4 KiB.

```sh
cd /home/mark/nanocodec-data/worktrees/vp9-av2
export PATH="$HOME/.cargo/bin:$PATH"
export CARGO_TARGET_DIR="$HOME/nanocodec-data/targets/vp9-av2"
cargo test -j1 -p nc-vp9 -p nc-av2
cargo build -j1 -p nc-vp9 --example rewrite_keyframe
python3 tools/dev/vp9_header_smoke.py \
  --rewriter "$CARGO_TARGET_DIR/debug/examples/rewrite_keyframe"
python3 -m pytest -q eval/tests
```

## Next concrete work

1. VP9: default probability tables and compressed-header updates; implement
   the smallest useful intra residual/transform path and matching reconstruction.
   Feed it into one-tile keyframe coding, using the existing header and entropy
   primitives. Check blocks against libvpx before widening intra mode search.
2. AV2: finalize the 8-bit subset map from the pinned final AVM source. Add
   sequence/frame syntax and identify mandatory reconstruction operations.
   Select/pin a final-compatible dav2d revision and verify its COPYING before
   adapting source; retain AVM versus dav2d as the independent oracle families.
3. When machine load permits, build the pinned references in the private prefix,
   run the same smoke cases with libvpx 1.16, then run full workspace CI.
4. Continue the plan's inter/reference handling, rate-control calibration and
   WASM/demo milestones. Keep the engine unchanged until a concrete backend
   requirement needs an extension; merge main updates into this worktree only.
