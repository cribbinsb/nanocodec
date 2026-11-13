# VVC intra kernel batch — 2026-11-13

Candidate bundle `3b6e87d2`, baseline `b8f93e74`. Source components are
PDPC `06fba651` (documentation fix `c3900d98`) and rectangular DCT
`aa59b3d5` with routing fix `4809a9dd`. The changes preserve scalar references,
shared `Dsp` dispatch and the encoder/decoder call graph. No mode search,
presets, ALF or codec syntax changed. Landing/conformance is owned by Astra;
this note records validation before that landing, not its completion.

## Changes and scope

Angular PDPC now pre-scales weights by 512 and uses existing
`I16Lanes::mul_q15_round` on AVX2, NEON and SIMD128, following permissively
licensed VVenC `IntraPredX86.h::pdpcBlend`. With pixel difference d in
[-255,255] and weight w in [0,32],
`(d*(w<<9)+16384)>>15 == (d*w+32)>>6`, including negative half ties.
Neither operand reaches the Q15 saturation exception. Existing scalar and
rectangular predictors remain unchanged. Native codegen confirms `vpmulhrsw`.

The rectangular DCT uses existing exact HEVC 4/8/16/32-point line graphs with
independent VVC row/column shifts, no intermediate clipping, and complete
transpose tiles. AVX2 uses four or eight lanes; NEON/SIMD128 use four.
Dimensions of one or two retain the scalar reference. A small ISA router
branches before the wide helper's scratch allocation. Each MaybeUninit tile
partition fully initializes its area before conversion to an initialized view.
This reuses HEVC arithmetic directly; other codec transforms have different
normalization or bases. Other codecs do not use this VVC PDPC equation.

## Exactness

- PDPC native AVX2 and Jetson NEON: strict clippy and 2,266,661 checkasm cases
  passed. This includes 4,088 additional signed-difference cases, all square
  sizes and both exact-diagonal orientations, alongside existing all-mode,
  alignment, output guard and oriented-output checks.
- Final rectangular route on native AVX2 and NEON: strict clippy, both direct
  rectangular transform tests and 2,262,755 checkasm cases passed.
- Combined ordinary and relaxed WASM: strict clippy, both rectangle direct
  tests and 2,266,843 checkasm cases passed per mode, reported by the validation
  owner; log `~/nanocodec-data/work/vvc-combined-validation/wasm.log`.
- Combined Jetson release binaries: four identity cases (crowd/bodycam,
  Default/Fast, 720p, 30 frames, CBR 600, buffer 1000ms, key period 300) produced
  identical compressed SHA256 and every reconstruction frame hash.
  `nceval.point.encode_streamed` and `FrameHashSink` streamed reconstruction;
  no raw video outputs were written. Full hashes are in `identity.json` below.
- Matched x86 release identity passed all 12 compressed-stream SHA256 pairs:
  crowd/bodycam/static, Default/Fast, CBR 600 with key period 300 or QP 37
  with key period 8, 720p, 30 frames. The existing `ident.sh` matrix was retained
  with `set -euo pipefail`, explicit hash logging and nonzero exit on mismatch.
  Streams went directly to SHA256; no video output files were written.
  Landing conformance remains a separate integration check.

## Measured limits

Jetson kernel measurements used existing `jperf.py`, three interleaved rounds,
100,000 calls, core 3 and the exclusive `jetson-timed.sh` lock. Inputs and
allocation were outside the fixed-count loops. These are public predictor/
transform costs, not claims about full-codec speed.

PDPC-active angular predictors saved 0.11–0.54% instructions and 0.79–6.62%
cycles across sampled sizes/directions. No-PDPC controls had unchanged
instructions and cycle deltas within ±0.65%. Horizontal16x16 direction2 saved
0.30% instructions naturally oriented and 0.43% with transposed output.

The final rectangular kernel on Jetson saved 47.31–73.36% instructions and
41.50–71.65% cycles for dimensions at least 4. Narrow scalar fallbacks cost
about 27 extra instructions per call (+0.44–2.60%); their cycles ranged from
-1.45% to +1.73%. All 26 legal-shape probe checksums matched. The native owner
reported about 63–91% instruction savings for SIMD shapes and residual
10–50 instruction routing costs for narrow cases. Do not hide these fallback
costs or extrapolate the large isolated-kernel gains to the whole encoder.

Whole Jetson encoder, matched release binaries, CBR 600/buffer 1000ms/key 300,
150 frames, three interleaved jperf rounds pinned core 3:

| Case | Baseline Ir G | Candidate Ir G | Ir delta | Cycle delta |
|---|---:|---:|---:|---:|
| Crowd Default |21.7126|21.6383|-0.34%|-0.19%|
| Bodycam Default |28.2410|28.1661|-0.27%|+0.68%|
| Crowd Fast |12.3976|12.3999|+0.02%|+0.11%|
| Bodycam Fast |16.1176|16.1195|+0.01%|+0.03%|

This establishes a modest Default instruction reduction and effectively
neutral Fast. Cycle results are mixed: no whole-encoder timing win is claimed.

Whole x86 encoder, exact baseline `b8f93e74` and combined candidate `3b6e87d2`,
matched release builds, forced AVX2, crowd720 CBR 600/buffer 1000ms/key 300,
13 frames, existing `vvc-enc-speed/tools/prof.sh` under the host timing lock:

| Case | Baseline Ir G | Candidate Ir G | Ir delta | First/key delta | Mean P delta |
|---|---:|---:|---:|---:|---:|
| Default |4.453227|4.280050|-3.889%|-6.406%|-0.004%|
| Fast |2.264334|2.257593|-0.298%|-0.553%|+0.012%|

The first frame includes process startup; total includes all frame dumps and
termination. Default's first-frame count fell from 2.702084G to 2.528979G.
P-frame means are effectively neutral. This short sequence contains one key
in 13 frames and therefore weights the keyframe improvement much more heavily
than the 150-frame Jetson runs above. These are instruction counts, not x86
wall-clock speed measurements or a broad codec gain claim.

## Why whole-encoder gains are modest; remaining work

Source inspection explains the restricted reach:

- `nc-vvc/src/recon.rs::forward` sends square DCT-II blocks to existing HEVC
  kernels; only non-square DCT-II blocks reach `vvc_forward_dct`.
- Encoder ISP splits each eligible square CU into four. An 8x8 CU creates
  8x2/2x8 strips, still scalar; 16x16 creates 16x4/4x16 and 32x32 creates 32x8/8x32,
  which use the new SIMD graph. One-wide shapes are supported by the general
  API but are not produced by this square encoder ISP splitter.
- Default has `vvc.isp_inter=0`: ISP search is key-picture work. These 150-frame
  measurements contain one key. Fast explicitly disables ISP and uses a
  smaller angular search, so it exposes little of the new transform path.
- Existing historical key profile
  `~/nanocodec-data/work/vvc-enc-speed/logs/vvcD2.cg.1` records 37,590 calls to
  `vvc_forward_dct` (235.001M inclusive instructions) and 26,477 calls from
  the same reconstruction forward routine to `narrow_residual` (dimensions
  below 4). The latter is 70.4% of the former call count. This supports a large
  narrow-strip population; it is not a measured per-shape histogram or an
  instruction share for those strips, and it predates this bundle.

Remaining opportunities require fresh profile attribution before expansion:
vectorize the long dimension of narrow 1/2 strips through the same HEVC line
graph (preserving the one-sample gain 128 and two-point basis), reduce generic
angular reference preparation/gather and horizontal transpose cost, and inspect
scalar rectangular/64-wide prediction if it appears hot. The PDPC rewrite
changes only the final blend; it does not remove those larger setup costs.
No instrumentation, new measurements or source work for these ideas was done.

## Reproduction artifacts and resource bounds

All paths below are under `~/nanocodec-data/work/` (local copies of Jetson logs
are present):

- `vvc-angular-pdpc/`: validation scripts/logs, `measure-jetson.log`, focused
  `avx2-predict.asm`; baseline probe `cfb19df3`, candidate `c3900d98`.
- `vvc-rect-forward-neon/`: `validate-routed.log`, `measure.log`, scripts;
  candidate `4809a9dd`, baseline with identical probe `d45a6886`.
- `vvc-combined-neon/`: `build.log`, `identity.json`, `measure.log`,
  `results.md`, `build.sh`, `identity.py`, `measure.sh`.
- `vvc-rect-forward-kernels/`: `native-router.log`, `router-codegen.txt`,
  `cost-router/results.json` and paired Callgrind dumps for all 26 shapes.
  Existing fixed-call probe, 10/110-round whole-process deltas; startup/format
  noise limits precision of the tiny narrow-routing costs.
- `vvc-combined-validation/`: `wasm.log`, `build-cli.log`, `identity.log`,
  strict identity script, `profile.log`, `profile/summary.json` and per-frame
  Callgrind dumps. Ordinary/relaxed WASM each passed 2,266,843 checkasm cases.

Combined Jetson release SHA256:

- Baseline: `06b63830a44502dbdf93c5dfb11079c865585b27711951262de579098c9490ed`
- Candidate: `a023ff0c110f59cae9c9c430e3d6eb8f3af27b90e9830735a5bc51003ee55132`

Each release build used its own snapshot/target, cargo-capped -j4, 6GiB/no-swap,
shared Jetson build lock and 1500-second timeout; both took 4m12s. Identity was
bounded 900 seconds (180 per encode), kernel timing 900 seconds, whole timing 1200
seconds (lock held 111 seconds). All completed successfully. An xxhash wheel was
installed only into this job's private `python-deps` directory to run the shared
frame hash sink, without changing the system Python environment.

Combined x86 release SHA256:

- Baseline: `adc911286382c09b3e9fed31c50579219fab21ce54cc42f6628cbe1d13c437a4`
- Candidate: `11cbe0ecfa3ce2359d9bcbdc045cc18ff8884453fdaf06095146ebf00a402a01`

The x86 builds used isolated worktrees and separate target directories,
`cargo-capped -j4`, 6GiB/no-swap scopes and a 1500-second stage bound; builds
ran sequentially and took 6m12s and 6m22s. Identity and Callgrind had independent
1500-second bounds. Callgrind held the exclusive host timing lock for 60s,
pinned to reserved core 14. No source changes were made during validation.
