# VP9 / AV2 implementation branch

Updated 2026-11-08. Branch **`feature/vp9-av2`**, isolated worktree
`/home/mark/nanocodec-data/worktrees/vp9-av2`, rebased onto main **`4cad91d`**.
All feature work in progress was restored after the rebase. The current framework
includes streamed measurements, the machine-wide FIFO CPU-slot queue, native-geometry
VMAF v1 and streamed CBR. Other agents continue work in the main checkout.
See the [v1 contract](../analysis/vp9-av2-v1.md),
[initial plan](../analysis/initial-av2-vp9-plan.md) and
[AV2 subset details](../analysis/av2-subset.md).

Validated implementation checkpoint: `e561e10`. Subsequent motion RD work is
tracked in [the diagnostic](../analysis/av2-motion-rd.md); entropy exploration
and model-state prerequisites are in
[the paper/source audit](../analysis/av2-entropy-exploration.md).

Both codecs now have native Rust picture encoders and matching emitted-subset
decoders. **Neither has demonstrated speed or BD-rate parity with a reference.**
VP9 product integration has earlier CLI/WASM evidence; AV2 shared forward backend
and stateful CLI decoder now also pass CQP/CBR picture gates. Final browser/WASM
integration checks remain. This is not yet a
claim that every requirement of the v1 contract is complete.

## VP9: native forward video and realtime integration

Implemented tools:

- Profile 0, 8-bit 4:2:0, one tile, one temporal layer, fixed 8×8 coding blocks;
  dimensions divisible by 8 and at most 4096 per axis.
- DC, vertical, horizontal and true-motion intra prediction, spatial mode
  contexts, 4×4 DCT/ADST hybrid transforms and corresponding scans.
- Lossless WHT at qindex 0; lossy inter **8×8 luma DCT**, with 4×4 chroma.
  Keyframes retain 4×4 transforms. Quantizer range is 0..255.
- LAST reference, NEARESTMV/ZEROMV/NEWMV, quarter-pel luma and corresponding chroma
  bilinear compensation, coefficient residuals and skip syntax. Effective skip
  state after zero-EOB inter blocks enters subsequent contexts. Quantized-zero
  blocks now emit explicit skip, and vectors matching the nearest predictor
  use its cheaper mode; selected quantized coefficients are cached and reused.
- Normative scalar deblocking before reference storage, including TX8 edge
  scheduling. Initial strength qindex/8 is still untuned.
- Candidate-first motion search: zero/spatial candidates, bounded diamond steps,
  empirical quantizer-relative exits, then an exhaustive fallback. A failed fast
  path restores the original exhaustive traversal and tie handling.
- Shared DSP integer/subpixel distortion kernels; DSP dispatch and search
  constants initialized once per picture. Selected inter prediction is cached
  once per block for both skip checking and residual coding.
- Search controls registered as `vp9.exhaustive_search`,
  `vp9.early_sse_per_lambda` and `vp9.diamond_passes`; the threshold is fractional
  and intended for joint empirical tuning.
- Shared GOP/reference/realtime rate control through `Vp9Backend`. Its picture
  pipeline bypasses shared block analysis whose decisions it would not use.
- CLI `--codec vp9`, VP90 IVF encode/decode, CQP and CBR; evaluator adapter
  `nanocodec-vp9`; WASM encoder/own decoder and demo selection/download.
  Unsupported geometry, layers and unrelated parameter overrides are rejected.

The decoder accepts the emitted subset, including legacy TX4 inter streams; it
is not a general VP9 decoder. Larger partitions, broader transform/mode decisions,
stronger rate modelling and broader real-content tuning remain performance work.

## AV2: native intra and forward video

AV2 uses final AVM v1.0.0 syntax, not AV1-labelled framing or a reference-library
wrapper. Implemented tools:

- Native OBU/sequence/frame headers, one tile, 8-bit 4:2:0, uniform 8×8 prediction
  blocks with legal binary partition traversal. Dimensions must be multiples of
  8; backend bounds are 4096 per axis and at most 2304 64×64 superblocks.
- DC, vertical, horizontal and Paeth intra selection, actual neighbor-dependent
  mode ordering/contexts and chroma syntax. Shared AV1 predictors were moved
  unchanged into `nc-dsp`; AV2 smooth is excluded because its formula differs.
- Four raster 4×4 luma transforms and one 4×4 transform per chroma plane. Native
  lossy DCT, reversible lossless WHT, AC/DC quantization and full coefficient
  coding, including EOB, magnitude extensions, Rice high ranges and signs.
- Reduced intra transform set 2 infers DCT independent of the chosen intra mode;
  it requires no mode-dependent transform-type symbol. Quantizer range is 0..255.
- Forward prediction from one distinct previous reconstruction, GLOBALMV/skip
  and opt-in NEWMV with spatial reference candidates, quarter-pel luma and
  eighth-pel chroma. Every P picture refreshes all eight reference slots.
- Bilinear prediction reuses the shared H.264 chroma SIMD kernel. Search has
  tunable early-SSE, diamond-pass and subpixel-step controls in the native path.
- Stateful native encoder/decoder with forced-key/resolution resets and
  transactional references. `decode_ref` avoids an extra returned-picture copy.
- Final range entropy coder, true bypass and trained-rate adaptation primitives;
  shared-backend/stateful-encoder pictures now adapt CDFs by default, with
  `av2.cdf_adaptation=0` available for comparisons. In-loop filters and optional
  advanced tools are disabled explicitly.

**Motion remains opt-in** through `av2.motion_search=1` or
`stream::Encoder::with_motion()`. Residual-aware finalist selection is now
implemented, but the tested in-domain search settings produced identical streams
to zero-motion while adding instructions. The screening parameters need tuning.
Historically, the simple
luma-SSE search proxy increased bytes on the synthetic stress sequence: at
128×136 the coarse-motion stream was 196,945 bytes, subpixel motion 240,728,
and subpixel plus new intra selection 241,116. These are conformance fixtures,
not RD curves or general quality comparisons. Zero-motion forward coding remains
the default until motion selection has useful rate/distortion evidence.

CLI, AV02 IVF, evaluator and WASM dispatch are wired. The demo now offers AV2
and AV02 download; four browser framing tests pass. Actual compiled SIMD WASM
passes the nine-frame AV2 smoke (I/P, lossless pixels, realtime controls, forced
keys, geometry checks and corrupt-packet recovery). The existing VP9 WASM smoke
also passes on this rebuilt module. The shared forward backend and stateful root
decoder pass the CLI gate below, including periodic keys and rate feedback.
Live camera/manual visual assessment remains separate from these Node WASM tests.

## Evidence

The completed native codec gates below predate the latest main rebase; the new
AV2 CLI gate was run afterward. After rebasing onto `4cad91d`, the targeted Rust
suites passed **128 tests**, and the
Python suites passed **51 tests**. Full combined-tree `tools/ci/check.sh` now
passes: host tests and strict Clippy, host SIMD checkasm, layering, WASM SIMD
Clippy/build/runtime checkasm, and ARM cross-target Clippy. ARM remains a compile
check, not an ARM runtime or timing result. Actual AV2 and VP9 browser WASM
smokes and four JavaScript framing tests also pass.

### Latest native picture gates

- **VP9: 640 frames**, four 160-frame streams at 8×8, 16×16, 72×40 and 128×72;
  five contents, qindex 0/1/100/255, eight-frame sequences and key resets.
  Final TX8, candidate-first search, quantized-zero skip, nearest-vector mode,
  prediction cache and shared WHT build matches
  encoder reconstruction in the own decoder, libvpx and FFmpeg-native. Lossless
  frames independently match source hashes.
- **AV2 intra: 48 frames**, four geometries, six quantizers, flat/textured Y/U/V,
  with DC/H/V/Paeth selection. Own reconstruction, AVM and dav2d all agree.
- **AV2 combined intra/forward: 125 frames**, five geometries including 128×136,
  five quantizers and five-frame sequences, with new intra modes and quarter-pel
  NEWMV, residual-aware finalists and adaptive CDFs. Own reconstruction, AVM
  and dav2d all agree. The earlier default
  zero-motion forward path passed its 100-frame gate.
- VP9 focused search comparison: 360 translated flat/ramp/noise cases used
  **6,178 versus 38,340 candidates (83.9% fewer)**, with aggregate motion
  SSE-plus-rate cost 2,831,447 versus 2,831,746. This measures search work on a
  narrow synthetic fixture; it is not encoder speed, VMAF or BD-rate evidence.

### Recent efficiency findings

- VP9's quantized-zero skip plus nearest-vector mode reduces total bytes on the
  static diagnostic by 28.38%, 56.98% and 72.48% at q96/160/240, respectively,
  with bit-exact reconstructed pixels. Only the q240 point meets the source-rate
  cap; these are same-codec improvements, not reference-parity measurements.
  See [the analysis](../analysis/vp9-initial-efficiency.md).
- AV2 adaptive CDFs remove the roughly 946 kb/s fixed-model floor. All six
  adaptive clip/quantizer pairs in the current small study meet source caps.
  Bounded instruction probes show +2.38%/+3.52% P-frame instructions on static/pan
  at q208, with identical fixed/adaptive reconstruction. See
  [entropy evidence](../analysis/av2-entropy-exploration.md).
- AV2 motion screening needs joint tuning: disabling its early exit alone had
  no effect at pan q208; also reducing `av2.search_lambda_scale` to 0.135 cut
  bytes 4.67% with −0.0295 dB PSNR-YUV. One point is insufficient for adoption.
- AV2 literal bypass coding now batches up to 16 bits exactly. Original-C bytes
  agree, but fewer normalization calls are not an end-to-end speed claim.

### Primitive and kernel checks

- VP9 boolean/MV coding, hybrid transforms, intra predictors, 20,000 filter-tap
  cases and frame-filter goldens. TX8 uses the existing shared DSP butterfly
  graphs with a separate normative VP9 arithmetic policy. Original libvpx C
  forward/inverse goldens include full-i16 inverse wrapping; original libaom C
  verifies the unchanged AV1 inverse policy. TX4 and TX8 frame-filter schedules
  match original C across size, skip and sharpness cases.
- AV2 framing/sequence/frame-header and entropy oracles use the pinned original
  AVM routines. The 20,000-symbol adaptive/bypass oracle produces the same
  25,099-byte stream. Transform, MVD and coefficient tests cover the native path.
- AV2 spatial MV candidates/contexts match 20 original-C traces; bilinear
  prediction matches 25,992 original-AVM convolution fixtures. Intra mode syntax
  matches 800 C cases, pixels match 640 fixtures, and 768 original transform-type
  cases confirm inferred intra DCT without extra symbols.
- VP9 final focused checks passed 29 unit plus four integration tests, DSP tests,
  strict clippy and host AVX2 checkasm (268,600 cases). AV2 native checks passed
  36 unit plus two malformed-input tests before the rebase. Shared prediction
  extraction preserved the AV1 implementation and its four tests byte-for-byte.

### New AV2 product gate

`tools/dev/av2_cli_smoke.py` passed **27 frames at 72×40** across three streams:
lossless periodic I/P/P (exact source), lossy forced all-key, and CBR periodic
I/P/P. AV02 IVF timestamps/frame types were checked; native CLI decoding matched
encoder reconstruction, AVM and dav2d. CBR selected quantizers from 20 through
160 in response to feedback. Compressed sizes were 25,229, 11,781 and 16,633
bytes respectively; these are functional fixtures, not quality comparisons.
The gate uses a one-slot batch and retains no raw files or test artifacts.

### Earlier product evidence to retain, then refresh

VP9 CLI CQP/CBR: two six-frame 72×40 streams, key interval 3, all three decoders
agree. Actual VP9 WASM: four-frame roundtrip, lossless/inter equality, forced key,
live RC enable/disable and 30-second GOP; invalid 320×180 geometry rejected
readably. Demo container tests passed. These checks preceded the latest native
kernel/search work and rebase and should be rerun for the final product checkpoint.

A full workspace CI pass was recorded on the earlier `2871958` base: host tests
and clippy, host/WASM checkasm, layering, WASM and ARM clippy. ARM was only
cross-compiled/linted. That historical pass does not cover all current changes.

## Next work

1. Retain CLI and actual WASM smoke gates for both codecs; perform a manual
   live-camera demo check when evaluating visual behavior.
2. Keep the passing full CI and product gates current as tools are expanded.
   This is a feature milestone, not completion of every item in the v1 contract.
3. Improve AV2 motion decisions using rate/distortion evidence before changing
   the default. Expand useful transform/partition choices and legal filters.
4. Measure broader real-content speed/quality curves against pinned references.
   No reference-parity, BD-rate or wall-clock speed result is established here.

## References and reproduction

Private anchors: `/home/mark/nanocodec-data/anchors/vp9-av2`.
The evaluator now registers `avm-ld-s9`: pinned AVM, single thread, no lookahead
or alternate-reference frames, fixed native 0..255 quantizer. This is a low-delay
reference configuration, not a claimed realtime preset. Its three-frame 16×16
smoke passes both AVM and dav2d, with raw input/decoded frames kept in pipes.
Shared feature build cache: `/home/mark/nanocodec-data/targets/vp9-av2`;
agent caches use separate directories beneath `targets/`. Avoid simultaneous
builds into the same target, and note that both codecs have an `intra_frame`
example name. No corpus copies or retained source/reconstruction/decoded YUV are
needed for these gates.

- libvpx v1.16.0 source `1024874c5919305883187e2953de8fcb4c3d7fa6` supplies
  primitive C oracles. Completed picture gates used installed **libvpx 1.14.1**,
  not a claimed 1.16 binary; FFmpeg explicitly used its independent native VP9 decoder.
- AVM v1.0.0 source `966a7d7cd6fcf60360caf5dc413b2aeeb65e144d`,
  BSD-3-Clause-Clear plus separate AOM patent terms. Its decoder is built and
  used in the full AV2 picture gates; encoder benchmarking remains separate work.
- Independent dav2d `237229ebfefd4eb8e0e25ad9636803bb93bae0c6`, BSD-2-Clause,
  validates the emitted AV2 subsets alongside AVM. Its README has stale draft
  language; compatibility evidence comes from the actual final-syntax gates.

```sh
cd /home/mark/nanocodec-data/worktrees/vp9-av2
export PATH="$HOME/.cargo/bin:$PATH"
export CARGO_TARGET_DIR="$HOME/nanocodec-data/targets/vp9-av2-integration"
nice -n19 cargo build --release -j2 -p nc-vp9 --example intra_frame
python3 tools/dev/vp9_intra_smoke.py --inter \
  --encoder "$CARGO_TARGET_DIR/release/examples/intra_frame"
python3 tools/codegen/check_vp9_kernels.py \
  --source "$HOME/nanocodec-data/anchors/vp9-av2/src/libvpx-v1.16.0"

export CARGO_TARGET_DIR="$HOME/nanocodec-data/targets/vp9-av2-sequence"
nice -n19 cargo build -j2 -p nc-av2 --example intra_frame --example forward_frames
NC_ANCHORS="$HOME/nanocodec-data/anchors/vp9-av2" \
  python3 crates/nc-av2/examples/check_intra.py \
  --encoder "$CARGO_TARGET_DIR/debug/examples/intra_frame"
NC_ANCHORS="$HOME/nanocodec-data/anchors/vp9-av2" \
  python3 crates/nc-av2/examples/check_forward.py --motion \
  --encoder "$CARGO_TARGET_DIR/debug/examples/forward_frames"
python3 tools/codegen/check_av2_intra_modes.py \
  --source "$HOME/nanocodec-data/anchors/vp9-av2/src/avm-v1.0.0" \
  --build "$HOME/nanocodec-data/anchors/vp9-av2/build/avm-v1.0.0"
```

Real picture tests use `nceval.point`/`gate_stream`, streamed hashes and shared CPU
slots. Batched streams avoid per-case process churn; tiny gates may check decoders
sequentially. FIFO waiting is not encoder runtime. Reference libraries are never
linked into shipped Rust/WASM code. Attribution and licenses are in
`THIRD_PARTY.md` and `docs/licenses/`.
