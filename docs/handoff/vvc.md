# Experimental H.266 / VVC handoff

Branch: `feature/h266-experimental`, based on `8497d16e`.
Worktree: `~/nanocodec-data/worktrees/h266-experimental`.
Target directory: `~/nanocodec-data/targets/h266-experimental`.
The main checkout is untouched; this branch is not landed.

## Implemented subset

`nc-vvc` is a native Rust `CodecBackend` and matching subset decoder, with no
external encoder dependency and `#![forbid(unsafe_code)]`.
`OWN_PICTURE_PIPELINE` remains false. The shared engine owns frame planning,
partition traversal, motion search, intra/inter selection, padding/cropping,
rate control and recoding. VVC supplies syntax and codec-specific costs through
normal backend callbacks, including transform-based `intra_leaf_cost`.

- Main 10 profile carrying 8-bit 4:2:0; one layer, tile and slice per picture.
- Repeated SPS/PPS on IDRs, embedded picture headers, IDR_N_LP and TRAIL P slices
  in Annex B. One previous-picture reference; periodic/requested keys reset POC.
- Skip, one spatial merge candidate, explicit AMVP/MVD with two predictors,
  intra fallback in P slices, quarter-luma/eighth-chroma motion. Spatial and
  row-reset history predictors; existing shared DSP interpolation kernels.
- 32x32 CTUs with 8/16/32 quadtree coding and transform blocks; shared planner
  uses reconstructed distortion and estimated coefficient/mode bits.
- Planar, DC and all 65 square-block angular directions with reference
  substitution, cubic/Gaussian luma and linear chroma interpolation, PDPC and
  MPM/non-MPM syntax. Chroma selects among derived and four explicit directions
  using shared prediction/transform/SSE kernels. Shared-engine
  candidate ranking considers every direction with SATD/signalling costs;
  transform RD refines the four core modes plus a configurable angular budget.
  References are prepared once per block/plane and prediction uses shared SIMD.
  See [angular handoff](vvc-angular.md) for the search contract and validation.
- Full AC/DC DCT-II residuals, grouped diagonal coefficient scans, adaptive
  Rice escape coding, native QP 0–63 and identity chroma QP. DCT-II uses the
  existing shared HEVC transform kernels: integer matrices and scaling match
  for this square 8-bit subset. QP 0 is not generally lossless.
- Normative short/long deblocking through shared `nc-dsp` scalar/SIMD dispatch, followed
  by four-class edge-offset SAO using shared DSP statistics/application kernels.
- CABAC dual-window probability estimates and I/P context initialization.
  Like HEVC, decisions are recorded, filtering chooses SAO, and final syntax is
  replayed after the picture walk. Planning uses private context snapshots;
  it is an estimate, not full picture-level entropy RDO.
- Even visible dimensions 2–4096 per axis, edge-padded to 32 by the engine and
  restored by SPS conformance cropping. Shared CBR and resolution changes work.
- Colour description/range VUI via shared CICP helpers; fixed-QP key offsets
  follow the HEVC convention (positive means finer keys, disabled under CBR).
- CLI `encode` / `decode --codec vvc` (alias `h266`), default maximum block 32.
  The streamed eval harness registers `nanocodec-vvc` and FFmpeg/VVdeC gates.

Instruction profiling and the exact scan-table optimization are recorded in
[vvc-instructions.md](vvc-instructions.md).

This remains experimental: no performance parity, BD-rate result or tuned
preset is claimed. There are no MTT/rectangular blocks or wide-angle remapping,
transform skip, dependent quantization, ALF, SAO band/merge, B pictures, temporal
layers, LTR, intra refresh or HRD timing. Unsupported timing requests fail.
The C API/browser do not expose VVC. The decoder accepts our emitted subset,
not arbitrary VVC. Shared CBR feedback works, but arbitrary rate/frame budgets
are not guaranteed.

## Layout and integration

| File | Responsibility |
| --- | --- |
| `backend.rs` | Shared-engine callbacks and deferred syntax replay |
| `headers.rs` | SPS/PPS, VUI, embedded PH/SH, Annex B framing |
| `contexts.rs`, `cabac.rs`, `decoder_cabac.rs` | Context model and arithmetic coding |
| `syntax.rs`, `decoder_syntax.rs` | CU and transform syntax |
| `coeff.rs`, `coeff_contexts.rs` | Shared encode/decode/cost coefficient walk and tables |
| `motion.rs`, `inter.rs` | Motion/neighbor grid, merge/AMVP, shared DSP interpolation |
| `intra.rs`, `recon.rs` | Intra prediction/refinement and shared DSP transforms |
| `filter.rs`, `nc-dsp/src/vvc_deblock/` | Boundary strengths and deblocking kernels |
| `sao.rs` | Edge-offset choice/syntax, shared DSP SAO calls |
| `decoder.rs` | Bounded parser, reconstruction and reference lifecycle |

The decoder bounds dimensions/QP before allocation and compares headers against
its supported configuration. Extending headers requires extending validation.
Neither the shared engine nor VVC depends on another codec crate. VVC pixel kernels use the existing generic SIMD lane framework with scalar
references and AVX2/NEON/SIMD128 implementations. Quantization, residual addition
and planner SSE reuse existing shared kernels. See [SIMD handoff](vvc-simd.md).

Two important conformance details: VVC history is oldest-first with five stored
entries (AMVP examines up to four), and reconstructed reference stride padding
must be extended before later motion compensation. The partition/texture gate
caught both and now exercises them over multiple rows and changing content.

## Validation

`cargo test -p nc-vvc` covers coefficient escape extremes, sparse/dense blocks,
source-sensitive texture, all supported block sizes, shared engine traversal,
QP extremes, crops, independently decodable IDRs, truncation, unsupported
settings, key-QP clamps, shared CBR and resolution changes.

External conformance compares in-memory bytes with encoder reconstruction:

- Engine matrix: 50 streams / 250 pictures, sizes 2x2, 32x32, 64x64, 66x34,
  128x96 and QPs 0,1,2,3,4,5,22,37,51,63.
- Explicit callback coverage: 4 streams / 48 pictures at QP 0/22/37/63,
  fractional/negative vectors, merge and mixed intra/inter over multiple rows.
- Skip chain: 262 pictures, including POC wrap, requested IDR and recovery.
- Texture/partition matrix: 12 streams / 84 pictures, 8/16/32 maximum blocks,
  low/high QPs, changing texture/ramps, cropped geometry and periodic IDRs.
- Colour/key-offset matrix: 6 streams / 18 pictures, default/BT.709/BT.601,
  limited/full range and key offset 9.
- Total: **73 streams / 662 pictures**, matching both FFmpeg 7.1.1 native VVC
  and VVdeC. Engine/motion/texture/colour cases also check the subset decoder;
  a separate integration test covers its long POC chain.

Latest full VVC test log: `~/nanocodec-data/work/h266/all-tools.log`.
`tools/ci/check.sh --quick` passes (workspace format/clippy/tests, host
checkasm, layering and browser WASM smoke); log `work/h266/check-tools.log`.
The complete eval suite passes: 318 tests and 22 subtests; log
`work/h266/eval-tools.log`. Baseline cross-platform clippy, streamed CLI
colour validation and seeded fuzz smoke also passed; details and logs are in
[the SIMD handoff](vvc-simd.md).
Native ARM SIMD correctness checks now pass; see [SIMD handoff](vvc-simd.md).
No wall-clock performance claim.

Run the external gate:

```sh
export CARGO_TARGET_DIR="$HOME/nanocodec-data/targets/<your-area>"
export NC_VVDEC="$HOME/nanocodec-data/anchors/$(uname -m)/bin/vvdecapp"
cargo test -p nc-vvc --test conformance -- --ignored --test-threads=1
```

Only temporary compressed streams are written and deleted after decoding.
For measurements use `nceval.point` with the isolated binary and full gates.
The harness takes `vvdecapp` only from the anchors prefix (pinned VVdeC
`d261469`, `tools/anchors/build_anchors.sh vvdec`; x86_64 and aarch64 are
built), never from $PATH. The scoreboard has a VVC row (bar: our HEVC
Default); see docs/STATUS.md "VVC objectives". The adapter rejects temporal layers above one.

References: VVenC `a455d51e335c97b40eeea7bb90e3ad52b84c6e83` (BSD-3-Clause-Clear;
full attribution in `THIRD_PARTY.md`) and test decoder VVdeC
`d2614690cf13ceee1631dd6d30141755b8a689de`. Both are under
`~/nanocodec-data/work/h266/`; neither is linked by the encoder. No GPL/LGPL
implementation was copied.

## Next steps

1. Follow the [instruction profile](vvc-instructions.md): reduce repeated intra
   reference preparation for key latency and exact SAO/filter traversal work for
   P throughput. Quality benchmarking remains deferred at the user's request.
2. Extend inter candidate/refinement quality and joint inter/intra RD;
   keep shared-engine decision hooks. Angular mode completeness is implemented;
   independent ordinary chroma modes are also implemented. Quality tuning remains
   future work; see [chroma handoff](vvc-chroma.md).
3. Add temporal layers and reference signalling through the shared GOP/reference
   manager, then LTR feedback and intra refresh. Each needs full decoder gates,
   including loss/recovery and operating-point extraction.
4. Add HRD/timing and C/browser API exposure following existing codec APIs.
5. Consider rectangular/MTT partitions, richer transforms and additional loop
   tools after measuring their benefit and shared-framework fit.
