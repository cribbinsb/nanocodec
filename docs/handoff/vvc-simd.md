# VVC shared SIMD kernels

Branch: `feature/h266-simd`, based on `8be42457` from the experimental VVC branch.
Worktree: `~/nanocodec-data/worktrees/vvc-simd`.
Build target: `~/nanocodec-data/targets/vvc-simd`.
No main-checkout changes or landing.

## Implementation

The per-instance `Dsp` dispatch now includes VVC planar/DC/axis prediction with
PDPC and short/long luma/chroma deblocking. Generic lane arithmetic instantiates
AVX2 (four/eight i32 lanes), NEON (four lanes), and WASM SIMD128 (four lanes).
The scalar implementations remain independently readable references. Deblock
strength decisions are shared; the per-line arithmetic and clipping have
separate scalar and lane implementations. Two chroma lines occupy the first
two lanes, with padded lanes never stored.

`VvcQuantizer` supplies QP 0–63 and nearest rounding to the existing shared
HEVC SIMD quantization/inverse-scaling kernels. The integer scaling matches
VVC independent quantization for the supported 8-bit square DCT-II subset.
HEVC's public QP range and rounding remain unchanged. Intermediate forward
products plus rounding stay below signed 32-bit range; inverse scaling reuses
the existing saturation-before-shift protection (including QP 63).

VVC residual subtraction and residual addition use the existing shared DSP
kernels. Intra mode refinement also uses shared reconstruction and variance/SSE
kernels instead of a scalar reconstructed-error loop. Inverse DCT-II output fits the shared i16 residual-add contract: after
the first pass clamps to signed 16 bits, at most 32 taps of magnitude 90 sum
before the 12-bit shift, bounding the magnitude by 23040. No arithmetic is
narrowed outside that bound.

Reference availability, smoothing, MPM syntax, partition/motion decisions,
filter edge gathering and frame traversal remain in the codec/shared engine.
No standalone picture pipeline, global state or codec-crate unsafe was added.
Intra prediction takes already prepared reference edges; the DSP contract
checks their geometry and 8-bit range.

## Validation

`nc-checkasm/src/check_vvc.rs` covers all 64 QPs and four transform sizes with
independent i64 quant/dequant formulas, including ragged vector tails, signed
extremes and saturation. Intra checks cover all four modes, sizes 4–32, extreme
and random edges, and guard bytes around output. Deblocking checks cover all
3/7 reach combinations, weak/strong/long filtering, threshold extremes,
chroma CTU restrictions and random middle lines with smooth decision endpoints.
The normal nc-checkasm runner executes these for every supported ISA.

No wall-clock speedup or BD-rate result is claimed. Native NEON correctness
is now checked on the Jetson, as recorded below. The new paths
remove scalar pixel loops. Follow-up instruction profiling and the exact scan
optimization are recorded in [vvc-instructions.md](vvc-instructions.md).

Completed parent-baseline validation (before this SIMD change):

- Required quick CI and eval suite: 318 tests plus 22 subtests pass.
- VVC aarch64 and wasm32-wasip1 (+simd128) all-target clippy passes.
- CLI `h266` through `nceval.point`: seven cropped textured frames pass own,
  FFmpeg and VVdeC full gates; FFprobe confirms full-range BT.709 metadata.
- Seeded decoder fuzz smoke: 806 executions in 31 seconds, no finding;
  max length 16384, RSS cap 1024 MiB. Modest smoke coverage, not a security audit.
- Parent logs: `~/nanocodec-data/work/h266/{cross-tools,point-tools,fuzz-tools}.log`.

SIMD checks completed:

- Host clippy, VVC tests and nc-checkasm pass; full AVX2 checkasm: 676,175 cases.
- Required `tools/ci/check.sh --quick` passes: workspace format/clippy/tests,
  host checkasm, crate layering and browser WASM smoke tests.
- aarch64 all-target clippy passes for `nc-vvc` and `nc-checkasm`; native
  correctness results are recorded below.
- wasm32-wasip1 (+simd128) all-target clippy passes; direct SIMD128 checkasm
  under Node passes all 676,175 cases.
- Encoder/own-decoder/FFmpeg/VVdeC conformance passes all 73 streams / 662
  pictures from the expanded VVC suite.
- Logs: `~/nanocodec-data/work/h266/simd-{ci,tests,conformance,neon,wasm}.log`.

Final codec wiring (including shared reconstruction/SSE in intra refinement)
passes quick CI, all 73 external conformance streams and aarch64/WASM clippy.
Logs: `simd-ci-final.log`, `simd-conformance-final.log`, `simd-cross-final.log`.
Original SIMD commits: `fed6ec9f` and `9c9870f8`. Reviewed and integrated into
`feature/h266-experimental` as `778d9598` and `b8c3cbf4`; the resulting tracked
codec/DSP trees match the tested SIMD branch exactly. Main is untouched.

Native Jetson validation of `9c9870f8` (2026-11-09):

- aarch64 NEON checkasm passes all 676,175 cases.
- Release VVC tests pass: 2 unit tests and 8 roundtrip tests; checkasm tests pass.
- Isolated source `~/nanocodec-data/work/vvc-simd-native-9c9870f8`, target
  `~/nanocodec-data/targets/vvc-simd-native-9c9870f8`, nice 19 and two build jobs.
- Installed FFmpeg lacks VVC and VVdeC was unavailable, so external conformance
  remains host-validated. No native timing result.
- Logs: `work/h266/simd-native-neon-{tests,checkasm}.log`; details in
  `work/h266/simd-native-neon-result.txt`.


