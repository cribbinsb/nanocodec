# nanocodec — working rules

Extreme-speed, low-latency video encoder for a constrained subset of
H.264 / HEVC / AV1, plus a matching subset decoder. Live camera content,
low bitrate, forward prediction only. Full design: `DESIGN_NOTES.md`.

## Code quality is a hard requirement

The project MUST be cleanly structured, with well-written, understandable code.
Speed is not an excuse for unreadable code. Speed lives in small, isolated
kernels; everything else must read clearly. When a fast hack conflicts with
clean structure, choose clean structure.

### Layout

```
include/nanocodec/      public API only
src/common/             buffers, bit writer/reader, utils, logging
src/dsp/                portable C reference kernels
  x86/ arm/ wasm/       SIMD versions of the same functions, nothing else
src/analysis/           pyramid, motion estimation, pre-analysis, AQ
src/encoder/            shared engine: mode decision, rate control, ref/GOP manager
src/codecs/{h264,hevc,av1}/   codec ops table, syntax, entropy, transforms,
                              loop filters, decoder for that codec
tools/  tests/  docs/
```

### Rules

- **One-way dependencies:** codecs → encoder/analysis → dsp → common. The
  shared engine never includes codec headers; it uses the codec ops table only.
- **No global mutable state.** All state lives in explicit context structs.
- **Small modules and functions** with one job each. Every file starts with a
  header comment saying what it does and where it fits.
- **Comments explain why, not what.** Bitstream code cites the spec section
  (e.g. `H.264 §7.3.4`, `HEVC §7.3.8.5`, `AV1 §5.11.5`).
- **Every SIMD kernel has a C reference** and a bit-exactness (checkasm-style)
  test. SIMD files contain kernels only, never control logic.
- **Every speed heuristic / early termination** has a comment: what it skips,
  why that is safe, and its measured speed and BD-rate effect.
- **No magic numbers:** named constants and enums. Naming: `nc_` prefix for the
  public API, `module_verb_noun` internally.
- **Borrowed code** (openh264, kvazaar, SVT-AV1, libaom, dav1d — BSD-style
  only) is rewritten to house style, not pasted wholesale. Keep the licence
  attribution in the file header and in `THIRD_PARTY.md`. **Never copy GPL/LGPL
  code** (x264, x265, ffmpeg, libde265); ideas from papers are fine.
- C11, no C++ in the core. CMake. `clang-format` with the checked-in style,
  `-Wall -Wextra -Werror`, ASan/UBSan test builds. No `#if 0` or dead code.

## Key design decisions (see DESIGN_NOTES.md for detail)

- All three codecs are built together on one shared analysis/mode-decision
  engine; each codec plugs in through an ops table.
- Single-threaded for now (one core should encode 1080p), but keep code
  thread-ready (no globals, per-row state).
- No slices: one slice/tile per frame. The loss model is "frame arrives whole
  or not at all". Frame-level resilience (temporal layers, intra refresh,
  LTR + feedback, keyframe on request) is required.
- Bitstreams are strictly standard-conformant: no custom syntax, ever (scope
  and testability). Our WASM decoder is the primary browser decode path and
  only needs to handle our own subset; WebCodecs is an optional extra.
- Codecs: H.264, HEVC and AV1 only. EVC was considered and rejected.

## Testing

- **Every stream we generate must decode with standard decoders:**
  - H.264: ffmpeg + JM;
  - HEVC: ffmpeg + HM;
  - AV1: ffmpeg/dav1d + aomdec.

  The output must be bit-exact with our encoder's reconstruction and our own
  decoder. Any error or mismatch fails the run. Never report quality or speed
  numbers for a stream that hasn't passed this check.

- Platforms: this PC (Ryzen 9 5950X, AVX2) and the Jetson Orin Nano
  (`ssh mark@192.168.1.35`, Cortex-A78AE NEON). WASM is tested on the PC.
- Test clips: `/mldata/video`, `/mldata/tracking_original`. Many are already
  compressed, so **only encode a clip at ≤ 50% of its source bitrate**.
- Compare against openh264 (the baseline) using BD-rate on VMAF, XPSNR,
  MS-SSIM and PSNR, plus single-core encode speed.
