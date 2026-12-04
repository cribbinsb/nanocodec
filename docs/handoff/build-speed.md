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

## The timed screen's build (2026-12-04)

The build a timed screen (`nceval.quick`, devscreen) needs: `cargo build -q --profile
release --target x86_64-unknown-linux-gnu -p nanocodec-cli` (aws_cpu_ab.build_command), as
build-box job `cpuab-x86_64[-k]` (4 warm target dirs, kept between commits), `-j8`
(`CARGO_BUILD_JOBS`, one slot of the 48-vCPU c6i.12xlarge), RUSTFLAGS unset (the
`.cargo/config.toml` `target-cpu=x86-64-v3`), profile `release`: `lto = "fat"`,
`codegen-units = 1` (nc-dsp 16).

`cargo build --timings` on the box (own tree, 9c85b51c5):

| build | wall | of which the final `nanocodec` link (fat LTO, one thread) |
|---|---:|---:|
| cold | 317 s | 227 s (crates before it 90 s) |
| warm, one comment line in nc-h264 | 236 s | 223 s (nc-h264 14 s) |
| no change | 0 s | |

- **The fat-LTO link is the floor:** 94 % of a warm rebuild, whatever changed; `-j` and a
  warm target cannot shorten it. Warm target dirs already work (only the changed crate
  rebuilds). Under 2 min needs a different profile: thin LTO measured 58 s against 244 s
  link (above), but encode instructions +0.0 to +1.2 % and wall +0.4 to +1.6 %: not the
  benchmark's binary, so not allowed for screens. Not changed.
- **Fixed instead: nothing waits for it in a row.** Candidate and base are built at the same
  time (devscreen.side_binaries; before: base, then candidate). `tools/dev/binary_for.sh
  --screen COMMIT` starts the x86 release build detached; land.sh starts it for every head
  that changes the build (beside the aarch64 gate build, which GPU-scored screens' Graviton
  rounds still use), so a screen's base is normally ready.
- **Measured through the screen's own path** (8fbd99907 candidate + 8795d5ccf base, both
  never built): candidate 319 s, base 634 s, of which ~5 min queued for a build-box slot
  (all 4 agent slots busy); repeat 0 s. A queued build now moves to the overflow box
  after 120 s (nc-remote, 40ad275f9) instead of waiting.
- **The binary cache** (`~/nanocodec-data/work/cpu-ab/builds/<arch>/<commit>`) is on the
  PC: a new build box never rebuilds a cached commit (only its warm targets start cold).

## Landed

| Change | Commit | Measured |
|---|---|---|
| `gate-test`: `panic = "unwind"` | abf2b2742 | cold workspace test build 560 s -> 372 s wall, 4,114 -> 2,727 CPU-s (PC, -j8) |
| nc-dsp in 16 codegen units in `release` and every profile inheriting it | b6a7cc057 | release (box, -j8) 869 s -> 617 s (nc-dsp 563 -> 226 s); three web modules (box) 408 s -> 177 s |
| nc-dsp AV1 inverse: one runtime-range clamp lane; rare paths' 1-D passes out of line (below) | the four `nc-dsp:` commits of 2026-12-01 | nc-dsp cold gate build (PC quiet, -j8, two rounds) 98.0 s -> 82.4 s wall (-16 %), 381 -> 342 CPU-s; nc-dsp machine code 2.95M -> 2.50M instructions (-15 %); checkasm binary 18.5 -> 16.6 MB |

- **Why gate-test built everything twice:** test harnesses always unwind; with the
  `panic = "abort"` inherited from `release`, one `cargo test` built every library once
  unwinding (the test binaries) and once aborting (the CLI the integration tests run).
- **nc-dsp units, runtime:** preset_identity 387/387 identical; callgrind instructions
  -0.2 % to +0.5 % per codec (30 frames 720p, encode and decode); native wall time (150
  frames, best of 5, core 14) encode -3.0 % to +0.6 %, decode -0.5 % to +1.6 %; WASM
  decode (tools/web/bench.py, 720p, two interleaved rounds, all bit-exact) -4.0 %
  geomean, HEVC +0.5 %, the others 3-6 % faster; module +1.6 %.

## Pre-land unit tests in gate-test (2026-12-04)

land.sh's unit-test step ran in `gate` (no overflow checks), the profile its check and
clippy builds share, while the verifier ran `gate-test`: 262ef2bcd's unit test underflowed
(`attempt to subtract with overflow`) and still landed, caught only by a later gate-test run.
The step now runs in `gate-test`. Measured in land-tree-2 (PC, -j8, load 2-18 from other
agents), a one-crate change emulated by touching its `lib.rs`, the whole step
(`cargo test --quiet --lib --bins -p CRATE`):

| crate | gate | gate-test (warm) |
|---|---:|---:|
| nanocodec-encoder | 9 s | 2 s |
| nanocodec-av1 | 15 s | 13 s |
| nanocodec-h264 | 13 s | 13 s |

Both slots were warmed once (`cargo test --profile gate-test --no-run --workspace --lib
--bins`, -j16: 186 s for slot 2), so no lander pays the cold build. A slot holds gate 4.8 GB
and gate-test 3.0 GB: the janitor's cap (`LAND_TARGET_CAP_GB`) went 6 -> 10 GB, so a landing
does not prune the profile it is about to use.

## Checked and not pursued

- **A shared compiler cache (sccache).** Its Rust cache key hashes the absolute working
  directory and `CARGO_MANIFEST_DIR` (src/compiler/rust.rs, v0.19.0; its `basedirs`
  rewrite applies to C/C++ only), so two worktrees or two `nc-remote` job directories
  (`~/ncbox/jobs/NAME/src`) never hit each other's entries (tested: 0 hits across two
  copies of the same commit). It also refuses incremental crates, which rules out
  `gate` and `gate-test`.
  Measured again on the build box 2026-12-03 (sccache 0.10, incremental off, gate CLI):
  0 hits of 13 even from the same path into a new target; cold 401 s against 202 s
  incremental. Instead each worktree has one target shared by all its job names
  (docs/PROCEDURES.md "Fast builds": a second name 24 s against 202 s cold).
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
- **Seeding a fresh worktree's target from another's** (2026-12-03, build box): copying
  the 6.7 GB target took 123 s, and the gate CLI with one crate edited then built in 124 s
  (tests 175 s), against 202 s (537 s) cold: the copy eats most of the gain. nc-remote's
  stamps (one mtime per content across a worktree's copies) would make it safe; not built.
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

## nc-dsp instantiations (2026-12-01)

**What drives the optimised build is machine code, not `llvm-lines`.** `cargo llvm-lines`
counts unoptimised IR per *definition* (a debug build). In the gate and release builds the
`#[inline(always)]` 1-D graphs (`txfm::dct`) are inlined into every entry point that uses
them, so LLVM's work follows the number of *inlined copies*: one per block size per pass,
not one per lane type. Measure a change by the optimised code it removes: disassemble the
gate rlib (`objdump -d` of `libnc_dsp-*.rlib`'s objects) and sum instructions per function
family, as below. 2.95M instructions before these steps; the AV1 inverse family was ~30 %.

**Done** (streams identical: `preset_identity` 387/387; checkasm AVX2 + AVX-512 (c6i
box), NEON (Jetson, plus nc-dsp tests), SIMD128 (node); clippy x86/aarch64/wasm32):

| Step | llvm-lines (debug IR) | gate machine code | gate time (PC, -j8) |
|---|---:|---:|---:|
| base f3715c47c | 3,891,612 / 44,288 copies | 2,946,733 instr | 98.0 s, 381 CPU-s |
| 1. `Clamped<V, 16/18/20>` -> plain `V` (16) and one `RangeClamped<V>` (18, 20; bounds passed as `InverseLanes::Range`, generated into every inverse graph); scalar `high::Lane` likewise; 10- and 12-bit scalar tables share one | 3,672,441 (-5.6 %) | 2,910,006 (-1.2 %) | no change within noise |
| 2a. narrow inverse's wide fallback (`wide_rows` / `wide_columns`): the other side at run time | | | |
| 2b. scalar 8-bit and 12-bit SIMD (`add_12`, `add_12_512`): row and column passes out of line per transform length (`generic::row_pass` / `column_pass`, `inverse_add_passes`) | 3,587,273 (-7.8 % total) | 2,501,979 (-15.1 % total) | 82.4 s (-16 %), 342 CPU-s (-10 %) |

- **Runtime:** the 8- and 10-bit SIMD paths keep their inlined per-size code; only rare
  paths moved (wide fallback above the L1 guard, 12-bit, the scalar reference).
  Callgrind, gate CLI, 30 frames 720p CBR 1000, encode / decode: H.264 +0.06 / -0.00 %,
  HEVC +0.06 / +0.00 %, AV1 +0.18 / -0.02 %, VP9 +0.14 / -0.03 %, AV2 -0.04 / -0.00 %,
  VVC -0.14 / -0.11 %. Repartitioning the codegen units changes LLVM's inlining in
  unrelated kernels: it first cost VVC +0.75 % (an iterator sum in
  `vvc_intra::rectangular::render` left out of line), fixed by writing the 4-tap sum
  out. The AV1 inverse kernel bench (Zen 3, three interleaved rounds) moved -15 % to
  +18 % on kernels whose code is unchanged (layout); the wide-fallback rows now shift by
  a run-time count (`vpsrad xmm`), +3 % static instructions in that cold function.
- Steps 2a and 2b were timed together (the PC was loaded for the per-step rounds).

**Next candidates** (gate machine code after these steps, 2.50M):

| Family | Instr | Note |
|---|---:|---|
| `avx2_inverse::av1_inverse_add` + `_u16` (8/10-bit narrow drivers) | 212k (8.5 %) | hot: each size inlines its row and column graphs, square DCTs three times (low 8/16/full); outlining needs a kernel bench and decode callgrind, the module notes 0.4-0.6 % decode for a runtime limit |
| `high_depth::{scalar,vector::avx2,avx512}::{prep,bi,predict}` | ~257k (10 %) | 25 copies each: 5 tap families x widths 4-64; widths 16/32/64 run the same vector loop (brief step 4) |
| `avx2_inverse::wide_rows` / `wide_columns` | 108k | per lane type x coefficient type x pixel type x length; the `V` dimension (Narrow vs Narrow16) only narrows the output |
| `av2_dec::itx::rect_simd::add` | 25k | same pattern as the AV1 12-bit path |
| MC rounding variants (`av1_mc::high_mc`) | (brief step 3) | not started |

The brief's step 2 (sharing `Narrow` / `Narrow16`) does not apply as written: they are
different register widths (xmm / ymm), not renamed operations.
