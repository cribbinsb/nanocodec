# Build speed (2026-12-01)

Where the compile time goes, what landed, and the next step: nc-dsp's generic
instantiations. All times are wall clock, cold target, `-p nanocodec-cli` unless noted.

## Where the time goes

- **nc-dsp is the critical path in every profile.** It holds ~40 % of the workspace's
  code (225k lines) and, before monomorphisation is even counted, 3.9M lines of
  unoptimised LLVM IR in 44k function copies (`cargo llvm-lines -p nanocodec-dsp --lib`).
  The codec crates start once its metadata is ready (~20 s) and finish long before it.
- **gate** (PC, -j8): 168 s, of which nc-dsp 156 s: front end ~20 s, `codegen_crate`
  31 s, LLVM 101 s over 16 units, the units' local ThinLTO 37 s (nightly `-Z
  time-passes`). The build is throughput-bound: nc-dsp alone at -j8 took 123 s with 16
  units, 135 s with 64, 208 s with `lto = "off"` (no local ThinLTO, worse inlining, more
  code). Only less code makes it faster. Warm one-file edits are already quick (comment
  edit: nc-encoder 10.6 s, nc-av1 4.5 s, nc-dsp 7.2 s).
- **release** (PC, -j8): 467 s, nearly all serial: nc-dsp in one unit 229 s, then the
  fat-LTO link of `nanocodec` 237 s on one thread.
- **web** (`tools/web/build.sh`, three modules side by side): the SIMD modules' nc-dsp
  in one unit was the tail (publish 2026-12-01: 5 min 41 s each).
- **gate-test** (`cargo test --workspace --no-run`, PC, -j8): 560 s; nc-dsp built
  three times (below).

## Landed

| Change | Commit | Measured |
|---|---|---|
| `gate-test`: `panic = "unwind"` | abf2b2742 | cold workspace test build 560 s -> 372 s wall, 4,114 -> 2,727 CPU-s (PC, -j8) |
| nc-dsp in 16 codegen units in `release` and every profile inheriting it | b6a7cc057 | release (box, -j8) 869 s -> 617 s (nc-dsp 563 -> 226 s); three web modules (box) 408 s -> 177 s |

- **Why gate-test built everything twice:** test harnesses always unwind; with the
  `panic = "abort"` inherited from `release`, one `cargo test` built every library once
  unwinding (the test binaries) and once aborting (the CLI the integration tests run).
- **nc-dsp units, runtime:** preset_identity 387/387 identical; callgrind instructions
  -0.2 % to +0.5 % per codec (30 frames 720p, encode and decode); native wall time (150
  frames, best of 5, core 14) encode -3.0 % to +0.6 %, decode -0.5 % to +1.6 %; WASM
  decode (tools/web/bench.py, 720p, two interleaved rounds, all bit-exact) -4.0 %
  geomean, HEVC +0.5 %, the others 3-6 % faster; module +1.6 %.

## Checked and not pursued

- **A shared compiler cache (sccache).** Its Rust cache key hashes the absolute working
  directory and `CARGO_MANIFEST_DIR` (src/compiler/rust.rs, v0.19.0; its `basedirs`
  rewrite applies to C/C++ only), so two worktrees or two `nc-remote` job directories
  (`~/ncbox/jobs/NAME/src`) never hit each other's entries (tested: 0 hits across two
  copies of the same commit). It also refuses incremental crates, which rules out
  `gate` and `gate-test`.
- **De-monomorphising `Encoder<B>`.** In nc-cli's IR (790k lines) 76 % is generic over
  a backend, but the codec-agnostic top level is small (`encode_frame` ~2k lines per
  backend); the bulk is the decision search, which calls the backend. Expected gain
  ~1-2 s of nc-cli's 11 s gate build: not worth the risk for compile time.
- **Splitting nc-dsp into crates.** With nc-dsp in 16 codegen units in every profile,
  a split adds parallelism nowhere; at a given -j the gate build is throughput-bound.
- **Thin LTO for `release`** (measured, not adopted: it slows the shipped encoder).
  Cold release build on the build box, -j8, after the nc-dsp change: fat 343 s (link
  244 s) against thin 159 s (link 58 s). Streams identical; encode +0.4 % to +1.6 %
  slower on every codec (wall, 150 frames 720p, best of 5, core 14; callgrind
  instructions +0.0 % to +1.2 %), decode -0.7 % to +0.5 %. An owner's call: ~0.9 %
  encode CPU for 3 min a cold release build.
- **Seeding a fresh job's target from a warm one.** Cargo's fingerprints are
  path-independent (a copied gate target at the same commit was fresh in another
  directory, only nc-cli rebuilt), but freshness is by mtime, and rsync and checkouts
  reset source mtimes: it needs care to be safe. Not built.

## The verifier (2026-12-01 logs)

- **tests** (389-409 s): mostly the gate-test build; abf2b2742 removes its second copy of
  every library.
- **browser module and product smoke** (1,132 s): the three gate-profile WASM builds took
  166 s; the other ~16 min are the node and Chromium tests, not compilation.
- **syntax stress build** (60-292 s): a gate-profile `nanocodec-cli` build after the
  gate-test one; the two profiles share nothing (different panic strategy and checks).
  Its binary is the one the landed-commit cache stores, so it is needed; starting it in
  the background beside the tests build would hide most of it on the build box's cores
  (not done).

## Next: nc-dsp instantiations (brief)

**Goal:** cut nc-dsp's code by 15-25 % of its IR, with identical streams and no slower
kernels, shortening every cold build, gate-test build and LTO link.

**Breakdown** (llvm-lines, unoptimised IR; shares overlap):

| Dimension | Share of IR | Note |
|---|---:|---|
| Const block size or width (1-128 `usize`) | 48 % | `txfm::dct` alone 18.7 %: `idct64_low32/low16/low8`, `idct32`, `fdct32/64` at 5-13k lines a copy, ~10-21 copies each |
| AVX-512 tier | 22 % | owner: keep every tier |
| AV1 stage clamp `Clamped<V, 16/18/20>` | 7.4 % | 8/10/12-bit; mostly the dct family |
| MC rounding/bit-depth consts (7/9/11, `PrepSink`, `Rounding`) | ~8 % | `av1_mc::high_mc` 4.5 % (1,253 copies) |
| `core::array::from_fn` closures | 5.7 % | 1,405 copies |
| 16-bit lanes (high bit depth) | ~25 % | decoders only; needed for conformance |

**Steps, each one landing on its own:**
1. `Clamped<V, 18>` and `Clamped<V, 20>` -> one runtime-clamp lane type (bounds as
   two splatted vectors); keep `16` on its cheaper `clamp16`. Cuts a third of the
   clamp copies (~2.5 % of IR). Check the idct64 hot loops' disassembly for new spills
   (two more live vectors) on AVX2 and AVX-512.
2. The dct family's lane types: `Narrow` and `Narrow16`, and the AVX2 `I32x8` beside its
   `Clamped` forms, instantiate the same 32/64-point graphs. Share one instantiation per
   arithmetic where the lane type only renames the same operations.
3. `av1_mc::high_mc`: make the rounding shifts (7/9/11) runtime arguments inside the
   already width-specialised SIMD loop (AVX2 shifts by an xmm count, `vpsrad`/`vpsraw`,
   instead of an immediate; confirm in the bench that it costs nothing measurable).
4. Width const generics in kernels whose inner loop is already SIMD-width-specialised:
   make the block width a runtime trip count, keeping a const only where the whole
   block lives in registers (the 4/8-wide transforms).

**Per-step checks:** `nc-checkasm` (bit-exactness, every tier) and its bench for the
kernels touched, no slower; the hot loops' disassembly before and after (CLAUDE.md:
spills, reloads, bounds checks, calls); `cargo llvm-lines -p nanocodec-dsp --lib` and
nc-dsp's cold gate build time at -j8 before and after; streams by `preset_identity`
once per landed step.
