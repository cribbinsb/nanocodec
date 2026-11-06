# nanocodec architecture

How the code is organised and the conventions every crate follows.
`CLAUDE.md` holds the binding rules; `ENCODER_PLAN.md` holds the encoder
design. This document explains how the pieces fit.

## Crates and layering

```
layer 5   nc-capi   nc-cli   nc-checkasm          front ends and tools
layer 4   nc-h264   nc-hevc   nc-av1              one CodecBackend each
layer 3   nc-encoder                              shared engine + CodecBackend trait
layer 2   nc-analysis                             pyramid, ME, pre-analysis, AQ
layer 1   nc-dsp                                  pixel kernels + SIMD dispatch
layer 0   nc-common                               pictures, views, YUV I/O, errors
```

A crate depends only on crates in lower layers. `tools/ci/check_layering.py`
enforces this, so the shared engine can never reach into a codec, and
codecs never depend on each other. Crates are created when they get real
code: today the workspace has `nc-common`, `nc-dsp` and `nc-checkasm`.

`unsafe` is allowed only in `nc-dsp` kernel modules (and later in the C ABI
of `nc-capi`). Every other crate has `#![forbid(unsafe_code)]`.

## Pictures and views (`nc-common`)

- `Plane` owns one plane of 8-bit samples.
  - **Rows:** the first visible sample of every row is 64-byte aligned
    (`ROW_ALIGNMENT`), and `stride` is a multiple of 64.
  - **Border:** a padded border surrounds the visible area, so motion
    compensation and sub-pel filters can read outside the picture without
    clamping. `extend_borders()` fills it by edge replication, the
    out-of-picture rule of all three codecs.
  - **Memory:** alignment comes from over-allocating a `Vec<u8>`; no
    `unsafe` is involved.
- `Picture` is three planes in 8-bit 4:2:0. Chroma gets half the luma border.
- `PlaneView` / `PlaneViewMut` are borrowed rectangular windows: data,
  stride, width and height.
  - The constructor checks once that the slice covers every row:
    `len ≥ (h − 1) · stride + w`.
  - Code holding a view can rely on that. This is the invariant SIMD kernels
    build on.
  - `Plane::region(x, y, w, h)` takes signed coordinates, so a view can
    reach into the border.
- `yuv::{read_frame, write_frame}` read and write packed I420, the format of
  all evaluation clips and decoder output.

## Kernels and dispatch (`nc-dsp`)

```
Dsp (per encoder/decoder instance, Copy)
 ├─ isa: Isa                        Scalar | Avx2 | Neon | Simd128
 └─ pixel: PixelFns                 function pointers, one table per ISA
      sad[width class]              4, 8, 16, 32, 64
      sad_x4[width class]
      satd_4x4, satd_8x8            tiled over the block
```

- **Selection.**
  - `Dsp::new()` picks `Isa::best()`; `Dsp::with_isa(isa)` picks one
    explicitly (tests, benchmarks), returning `None` if the ISA cannot run
    here.
  - x86-64 detects AVX2 at run time. `AArch64` always has NEON. wasm32 has
    SIMD128 exactly when built with `-C target-feature=+simd128`.
  - There is no global state.
- **Safe API.** `Dsp::sad/sad_x4/satd(size, &PlaneView, ...)` check the
  views against the `BlockSize`, then call the kernel.
- **Soundness argument**, written down once in `dispatch.rs`:
  1. Tables are only built for supported ISAs.
  2. Every call validates views first.
- **Kernel contract** (`pixel/mod.rs`): kernels are `unsafe fn`s that may
  assume:
  1. the slices cover the block;
  2. the block edges are valid;
  3. the CPU supports the ISA.
- **Per-ISA modules** (`pixel/{scalar,avx2,neon,simd128}.rs`) contain
  kernels only.
  - SIMD functions carry `#[target_feature(enable = ...)]`, so arithmetic
    intrinsics are safe calls.
  - `unsafe` blocks surround only the loads, each with a `// SAFETY:`
    comment.
  - Closures don't inherit target features, so SIMD code avoids
    `array::map` with intrinsics.
- **Scalar is the definition.** Each SIMD kernel must return bit-identical
  results to `pixel::scalar`. Results that differ only in ordering, like
  Hadamard butterfly order, are fine as long as the final value is
  identical.

### SATD definition

SATD is the sum of absolute 2-D Walsh-Hadamard coefficients of the
difference block.

- It uses 8×8 tiles when both block edges are ≥ 8, and 4×4 tiles otherwise.
- Tile sums are normalised as in the HEVC reference software:
  `(s + 1) >> 1` for 4×4 and `(s + 2) >> 2` for 8×8.
- In SIMD, the vertical stages are butterflies across row registers. The
  horizontal stages are pairwise add/sub on pairs of rows: `phaddw/phsubw`
  on x86, and `uzp1/uzp2` or even/odd shuffles on NEON/WASM, giving the same
  lane order. Together they form the full transform with no transpose.

## Adding a kernel

1. **Signature.** Add the kernel type to `pixel/mod.rs`, with its contract
   in the module docs if it differs from the existing one, and a field in
   `PixelFns`.
2. **Scalar reference.** Implement it in `pixel/scalar.rs`. Make it obvious
   rather than fast, and add unit tests against hand-computed values.
3. **SIMD versions.** Implement it in each SIMD module and register it in
   that module's `pixel_fns()`.
4. **Public method.** Add a `Dsp` method that validates its views, then
   calls the kernel inside `unsafe { }` with a `// SAFETY:` comment.
5. **checkasm.** Add the kernel to `nc-checkasm`, in `check.rs` (comparison
   across sizes and patterns) and `bench.rs`.
6. **Verify.** Run `tools/ci/check.sh`. Then build and run `nc-checkasm` on
   the Jetson (NEON) and under node (`tools/ci/wasi-run.mjs`, SIMD128). CI
   on this PC only cross-checks aarch64 code; it cannot execute it.

## Checks

`tools/ci/check.sh` runs:
- `cargo fmt --check`;
- clippy with `-D warnings` for the host, wasm32 and aarch64;
- the tests;
- `nc-checkasm` on host SIMD and on SIMD128 under node's WASI;
- the layering check.

`--quick` skips the wasm32 and aarch64 steps.

Workspace lints are clippy `pedantic` with a short, commented allow-list
(`Cargo.toml`). Public items need docs (`missing_docs`).

## Toolchain

- rustup lives in `~/.cargo` on both machines; it is not on PATH by default,
  so scripts prepend it.
- Targets: `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`
  (cross-check here, native on the Jetson), `wasm32-unknown-unknown`
  (browser) and `wasm32-wasip1` (running tests under node).
- Jetson checkout for native NEON runs: `/home/mark/nanocodec-tools/src/nanocodec`,
  synced with `rsync`.
