# Experimental H.266 / VVC handoff

Branch: `feature/h266-experimental`, based on `8497d16e`.
Worktree: `~/nanocodec-data/worktrees/h266-experimental`.
Target directory: `~/nanocodec-data/targets/h266-experimental`.
The main checkout is untouched; this branch is not landed.

## Implemented subset

`nc-vvc` is a native Rust `CodecBackend` and subset decoder, with no external
encoder dependency and `#![forbid(unsafe_code)]`. It uses the ordinary shared
engine block callbacks (`OWN_PICTURE_PIPELINE` remains false). The engine owns
frame planning, traversal, padding/cropping, rate-control feedback and recoding.
The engine also owns motion search and intra/inter mode selection. The backend
provides `supports_inter`, `mv_candidates`, `skip_vector`, `mode_bits`,
`luma_filter` and `lambda`; it does not introduce a separate decision engine.

- Main 10 profile carrying 8-bit 4:2:0; one layer, one tile/slice per picture.
- Repeated SPS/PPS on IDRs, embedded picture headers, IDR_N_LP and TRAIL P slices
  in Annex B. One previous-picture reference; periodic/requested keys reset POC.
- Skip, one spatial merge candidate, explicit AMVP/MVD with two predictors,
  intra fallback in P slices, quarter-luma/eighth-chroma motion. Spatial and
  row-reset history predictors; existing `nc-dsp` interpolation kernels.
- CABAC probability estimates supply basic mode/vector signalling costs to the
  shared decision framework. These are estimates, not transform-based RDO.
- Any even visible dimensions from 2 through 4096 on each axis. The engine
  edge-pads to 32; SPS conformance cropping restores the visible geometry.
- Fixed 32x32 coding/transform units (16x16 chroma), DC intra/derived chroma,
  normative PDPC, DC-only DCT-II residuals, native QP 0–63, identity chroma QP.
- VVC's dual-window CABAC estimator, I/P-slice initialization, DC last-position,
  CBF, magnitude/parity/remainder/sign syntax, bounded arithmetic decoder.
- Shared CBR API and resolution changes work; IDRs are independently decodable.
- Native CLI `encode` / `decode --codec vvc` (alias `h266`); default block is 32.
  `params --codec vvc` lists shared-engine controls. There are no VVC presets.

This is a syntax/conformance foundation, **not a useful compression competitor**.
DC-only residuals discard texture and edges; QP 0 is not generally lossless.
There are no AC coefficients, B frames, variable partitions, alternate intra
modes, temporal layers, LTR, intra refresh, loop filters or VUI. Colour/timing VUI
and key-QP-offset requests fail explicitly. The C API and browser do not expose
VVC. No eval/scoreboard row is registered and no speed or BD-rate claim is made.
CBR uses actual encoded size feedback but this restricted representation cannot
spend arbitrary target bitrates or satisfy arbitrarily small frame budgets.

## Layout

| File | Responsibility |
| --- | --- |
| `backend.rs` | Shared-engine callbacks, capability/config checks |
| `headers.rs` | SPS/PPS, embedded PH/SH, NAL header and framing |
| `contexts.rs`, `cabac.rs`, `decoder_cabac.rs` | Normative context model and arithmetic coding |
| `syntax.rs`, `decoder_syntax.rs` | Intra/inter CU and DC residual binarization |
| `motion.rs`, `inter.rs` | Merge/AMVP derivation and shared DSP prediction |
| `recon.rs` | DC prediction, PDPC, scalar inverse DC and encoder quantization |
| `decoder.rs` | Bounded subset parser, entropy decode and reconstruction |

The decoder intentionally accepts only the emitted header/tool configuration.
It parses dimensions/QP before allocation and verifies the complete header
against that configuration. Extending the encoder's headers requires extending
this validation too. It rejects AC syntax instead of silently interpreting it
as DC. Neither codec crate nor shared engine depends on another codec crate.

## Validation

`cargo test -p nc-vvc` covers arithmetic adaptation, source-sensitive residuals,
all-intra shared-engine traversal, black/white/textured input, quantizers,
small/cropped pictures, fresh-decoder IDRs, truncation, rejected settings,
shared CBR and resolution changes. The independent conformance test compares
full in-memory output bytes with encoder reconstruction and our own decoder;
no decoded/reconstructed YUV files are written.

Initial intra-only baseline checks (before the inter extension):
- `tools/ci/check.sh --quick`: workspace format/clippy/tests, host checkasm,
  layering, WASM build and VP9/AV2 browser smoke tests pass. After the final
  quantizer tie-breaking change, VVC tests/external conformance, the native CLI
  roundtrip and workspace clippy were rerun successfully.
- VVC clippy with `-D warnings` passes on aarch64 and wasm32-wasip1 with
  `RUSTFLAGS="-C target-feature=+simd128"` (the project's required WASM mode).
- Independent conformance: 50 streams / 250 pictures, dimensions 2x2, 32x32,
  64x64, 66x34 and 128x96; QPs 0,1,2,3,4,5,22,37,51,63. Each stream includes
  gray, black, white and varying coloured pictures. Both external decoders and
  our own decoder match the encoder reconstruction byte-for-byte.
- CLI `h266` encode / `vvc` decode agrees with FFmpeg for three 64x64 seeds.
- Seeded `cargo +nightly fuzz run decode_vvc`: 653,009 executions in 31 seconds,
  no crash/sanitizer/timeout finding, peak reported RSS 361 MiB. Seeds are real
  CLI packets at QP 0/37/63; corpus/log remain under `work/h266/{corpus,fuzz.log}`.
  This is a smoke run, not an exhaustive security audit. The fuzz target is
  registered in the independent `fuzz/` workspace.
- No native ARM execution, performance benchmark or general-VVC decoding claim.

Inter extension validation (2026-11-09):
- `tools/ci/check.sh --quick` passes; log: `work/h266/check-inter.log`.
- VVC clippy passes for aarch64 and wasm32-wasip1 (+simd128).
- Native CLI `h266` encode / `vvc` decode matches FFmpeg for three eight-picture
  inter streams at QP 0/37/63; all raw pixels stay in memory.
- Stateful decoder fuzz smoke: 50,948 executions in 31 seconds, no finding,
  peak RSS 428 MiB. Target now also splits Annex-B sequences and retains the
  previous picture; seeds/log: `work/h266/{inter-corpus,fuzz-inter.log}`.
- Engine matrix: 50 streams / 250 pictures across the same dimensions and QPs,
  now with P slices and intra fallback.
- Explicit callback syntax coverage: 4 streams / 48 pictures at QP 0/22/37/63,
  fractional/negative vectors, merge and mixed intra/inter CUs over multiple rows.
- Skip chain: 262 pictures including 8-bit POC wrap, requested IDR and recovery.
- All 55 streams / 560 pictures match FFmpeg, VVdeC and reconstruction exactly;
  engine/explicit motion streams also check the subset decoder. Unit integration
  tests cover its long POC chain, missing reference rejection, key recovery,
  inter CBR and resolution changes.

External decoders used:
- FFmpeg 7.1.1 native VVC decoder.
- VVdeC `d2614690cf13ceee1631dd6d30141755b8a689de`, built under
  `~/nanocodec-data/work/h266/vvdec`, one decoding thread.

Run the explicit external gate:

```sh
export CARGO_TARGET_DIR="$HOME/nanocodec-data/targets/h266-experimental"
export NC_VVDEC="$HOME/nanocodec-data/work/h266/vvdec/bin/release-static/vvdecapp"
cargo test -p nc-vvc --test conformance -- --ignored
```

The gate retains only a temporary compressed stream, deleting it after decoder
processes finish. It is a bounded synthetic conformance test, not a private
quality/measurement loop. Future clip measurements must use `nceval.point` and
machine-wide slots after VVC decoder gates have been added to the eval harness.

Reference syntax/algorithms: VVenC (pinned revision and full BSD-3-Clause-Clear
notice in `THIRD_PARTY.md`). No GPL/LGPL implementation was copied. VVenC and
VVdeC source/build directories are outside the worktree and are test/reference
tools only.

## Next steps

1. Add AC coefficient syntax, full DCT-II/quantization and normative inverse
   kernels, with scalar references/checkasm before SIMD. Extend both decoders'
   conformance matrix before claiming quality.
2. Allow quadtree partitions down to 8x8, adding VVC split contexts and
   transform-based `intra_leaf_cost` so the engine can plan key frames.
3. Improve transform-based mode costs after AC residuals are available. Keep
   all motion search and mode selection in the shared engine.
4. Add deblocking, then useful VVC tools independently. Maintain both standard
   decoder gates and the matching subset decoder for every new syntax path.
5. Register the codec with the streamed eval harness only after its supported
   subset is useful enough to measure. Keep its experimental status visible.
