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
code: today the workspace has `nc-common`, `nc-dsp`, `nc-analysis` and
`nc-checkasm`.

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
    reach into the border. `Plane::padded_view()` is the whole padded area
    as one view; motion searches address candidates inside it by position
    (see `Dsp::sad_x4_at`) instead of building a view per candidate, which
    profiling showed cost more than the SAD itself.
- `yuv::{read_frame, write_frame}` read and write packed I420, the format of
  all evaluation clips and decoder output.

## Kernels and dispatch (`nc-dsp`)

```
Dsp (per encoder/decoder instance, Copy)
 ├─ isa: Isa                        Scalar | Avx2 | Neon | Simd128
 ├─ pixel: PixelFns                 difference kernels, one table per ISA
 │    sad[width class]              4, 8, 16, 32, 64
 │    sad_x4[width class]           one source vs four candidates
 │    sad_x4_quarters_16x16         sad_x4 reported per 8x8 quarter
 │    satd_4x4, satd_8x8            tiled over the block
 └─ sample: SampleFns               single-plane kernels
      moments_8x8                   sum and sum of squares
      downscale_2x                  2x2 box mean, for the pyramid
```

- **Selection.**
  - `Dsp::new()` picks `Isa::best()`; `Dsp::with_isa(isa)` picks one
    explicitly (tests, benchmarks), returning `None` if the ISA cannot run
    here.
  - x86-64 detects AVX2 at run time. `AArch64` always has NEON. wasm32 has
    SIMD128 exactly when built with `-C target-feature=+simd128`.
  - There is no global state.
- **Safe API.** `Dsp::sad/sad_x4/satd(size, &PlaneView, ...)` check the
  views against the `BlockSize`, then call the kernel. The `*_at`
  variants take candidate positions inside one reference view and check
  each with two comparisons.
- **Soundness argument**, written down once in `dispatch.rs`:
  1. Tables are only built for supported ISAs.
  2. Every call validates views first.
- **Kernel contract** (`pixel/mod.rs`): kernels are `unsafe fn`s that may
  assume:
  1. the slices cover the block;
  2. the block edges are valid;
  3. the CPU supports the ISA.
- **Per-ISA modules** (`pixel/` and `sample/`, each with
  `{scalar,avx2,neon,simd128}.rs`) contain kernels only.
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
- **Measured exceptions.** A table entry may point at the scalar kernel when
  that is faster on an ISA (wasm32 4x4 SAD: the compiler already vectorises
  the scalar version). The choice is explicit in that ISA's table, with the
  measurement in a comment.

### Codec kernels and the lane traits

Prediction, residual and transform kernels do the same arithmetic in every
lane, so each is written **once**, generic over a small vector trait, and
instantiated per ISA:

```
simd/            I32Lanes, I16Lanes traits + one vector type per ISA/width
                 (avx2: I32x8, I32x4, I16x16, I16x8, I16x4; neon and simd128:
                 I32x4, I16x8, I16x4; `i32` is the one-lane scalar I32Lanes);
                 loop-filter extras: I16FilterLanes (two short rows per
                 vector, unsigned min / saturating subtract, lane masks) and
                 I16x8Shuffles (byte shuffles, interleaves, pairwise
                 multiply-add on the 8-lane types)
txfm/            AV1 DCT_DCT 4..32 forward / inverse+add, quantise, dequantise
  dct.rs         1-D butterflies, GENERATED from libaom (tools/codegen)
  generic.rs     2-D drivers: lane-parallel passes with a tile transpose
codec_txfm/      HEVC DCT 4..32 + DST 4x4, HM quantiser, spec scaling;
                 H.264 4x4 / 8x8 transforms, Intra16x16 DC Hadamard,
                 quantise / scale (bit-exact with nc-hevc / nc-h264's code)
  generic.rs     1-D transforms, two 2-D drivers, the per-ISA kernel macro
mc/              prediction: AV1 regular filter, HEVC luma/chroma,
                 H.264 luma (6-tap + quarter averages) / chroma (bilinear)
diff/            residual, add-residual, variance, sub-pixel variance
cdef/            AV1 CDEF block filter (8x8 luma, 4x4 chroma) on a padded
                 16-bit plane copy (`CdefSource`), the direction a const
                 parameter so every tap is a fixed window position; direction
                 search (libaom `cdef_find_dir`)
sao/             HEVC SAO edge offset: per-category statistics (16-bit lane
                 sums, flushed to 32 bits) and apply
deblock/         H.264 deblocking of one luma (16 lines) / chroma (8 lines)
                 edge; HEVC deblocking of 8 luma lines (two segments) / 4..8
                 chroma lines; one lane per line, decisions as 0/1 lane masks
                 (vertical edges transposed in registers for HEVC)
```

- **Per-ISA files are thin:** a `#[target_feature]` wrapper per kernel that
  calls the generic function with that ISA's vector type, choosing the
  vector width from the block width (AVX2: 16 lanes from 16 wide, 8 at 8, 4
  at 4).
- **Soundness:** lane loads and stores index their slices first, so they
  cannot leave their arguments. The only remaining precondition is the CPU,
  which the dispatch argument covers (`simd` module docs).
- **References:** the transform reference is the same butterfly code on one
  `i32` lane (64-bit `half_btf`, as libaom). It was checked bit-exact against
  libaom's own `av1_fwd_txfm2d_*_c` / `av1_inv_txfm2d_add_*_c` on 2400
  random and extreme cases per run, on x86 and on the Jetson. The HEVC and
  H.264 kernels' scalar instances are unit-tested against literal ports of
  the backends' scalar code (`codec_txfm/tests.rs`). Prediction and
  residual references are separate plain per-sample code.
- **Calling them from a backend:** see the `Dsp` method docs. In short:
  - `predict(Filter, size, window, frac_x, frac_y, dst)`: `window` starts at
    the reference sample under the block, offset by the whole-sample vector,
    minus `Filter::before()`, and must cover `w + taps - 1` by
    `h + taps - 1` samples. Clamp or extend reference borders before taking
    the view (planes have padded borders).
  - `av1_forward_dct(DctSize, residual, stride, out)`, `av1_quantize`,
    `av1_dequantize`, `av1_inverse_dct_add(DctSize, coeffs, dst)`:
    coefficients use libaom's column-major layout; residuals must come from
    8-bit samples.
  - `residual`, `add_residual`, `variance`, `sub_pixel_variance` (libaom
    `svf` semantics, 1/8-sample offsets) for mode decision.
  - Loop filters: `cdef_find_dir` (8x8 luma blocks of the unfiltered
    plane), `cdef_filter` (fill a `CdefSource` from the unfiltered plane
    once, then filter blocks straight into the reconstruction),
    `sao_edge_stats` / `sao_edge_apply` (whole-plane views plus a
    rectangle whose neighbours lie inside the plane),
    `h264_deblock_luma_edge` / `h264_deblock_chroma_edge` and
    `hevc_deblock_luma_edge` / `hevc_deblock_chroma_edge` (edges are
    filtered in the standard's order by the caller; the lines of one edge
    are independent; HEVC luma decisions happen inside the kernel).
- **Branch-free lane decisions:** with only lane-wise arithmetic, a
  comparison is `min(max(b - a, 0), 1)` (1 where `a < b`) and a select is
  `old + mask * (new - old)`; the loop-filter kernels are written this way.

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

## Source analysis (`nc-analysis`)

Everything computed from input pictures alone, per frame, by `Analyzer`:

```
ingest      fill the padded frame's border (callers write frames straight
            into Analyzer::next_frame_mut; analyze() copies instead)
pyramid     1/2, 1/4 luma (2x2 box means)
pre         per 8x8: mean, variance, 8x8 + 4x4 SADs vs previous source
            (row kernels); chroma 4x4 SADs (whole frame); static flag;
            frame mean luma
motion      per 64x64 SB, after SVT-AV1 M12 rtc
            (docs/reference/svt-av1-m12-rtc.md §1):
            zz SAD (every other row) gates: static bypass / one position /
            window at zero / full search; HME at 1/4 res (33x17 window,
            SAD-scan kernel, centre seeded by last frame's SB vector or
            camera motion); full-pel 8x3 window with the 8x8-grid kernel,
            giving the best vector of all 85 square blocks 8x8..64x64;
            per-SB me_dist and 8x8 cost variance
global      translation + zoom least-squares fit to the 16x16 field
noise       running sensor-noise sigma from the flattest blocks' best-match
            SADs (sets next frame's static thresholds)
```

`effort.rs` counts superblocks per search path and positions per searched
SB for the HME and full-pel stages; `examples/analyze.rs` prints them next
to the per-stage times.

- Superblocks whose 8x8 blocks pre-analysis all found static skip the
  search, as do those under SVT's 1-per-pixel zz test.
- Live camera input has no scene cuts; sudden motion (whip-pans, motion
  after a still period) fails the zz gates and gets the full search.
  Lighting/exposure jumps show up in the frame mean luma.
- The search works per superblock: where part of a superblock's match
  leaves the picture, its blocks may not all get their exact vector.
- All thresholds are named constants marked provisional; they are tuned
  against the evaluation harness, not guessed twice. Each early exit's
  comment states what it skips and its measured effect.
- Stage timing goes through the `StageTimer` trait: the library never reads
  a clock (wasm32 has none). `examples/analyze.rs` prints ms/frame per stage
  for a raw I420 clip.

## Adding a kernel

1. **Signature.** Add the kernel type to `pixel/mod.rs` (difference
   kernels) or `sample/mod.rs` (single-plane kernels), with its contract in
   the module docs if it differs, and a field in the function table.
2. **Scalar reference.** Implement it in the module's `scalar.rs`. Make it obvious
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
