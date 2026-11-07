# Overnight handoff — 2026-11-07

Worktree: `/home/mark/nanocodec-data/worktrees/overnight`, branch `overnight`.
Logs/results/scripts: `/home/mark/nanocodec-data/work/overnight/`.
Earlier checkpoint history is available in git; this file records current state.

## Accepted results

- New ARM dot-product MC: **0.79% bodycam /0.44% crowd less AV1 CPU**
  versus accepted CfL source, five paired runs, identical streams. Native
  tests/lint/262200 checkasm and stream parity pass. Evidence:
  `neon-dot-timing.json`, `accepted-neon-dot.json`.

- `77ed9b7`: planner statistics reuse, safe split bounds, AV1 DC-only inverse,
  and removal of unused reconstruction statistics. Cumulative native Jetson
  CPU reductions versus starting `2e1d875`: H264 **1.934%**, HEVC **1.889%**,
  AV1 **6.491%**, geometric means over bodycam/crowd. Five alternating paired
  300-frame runs, pinned core3 at1.728GHz, legal rates, byte-identical streams.
  Scope: these timings predate the optional CfL implementation.
  Evidence: `native-final-summary.json`, `combined-plain-checks.json`.
- `0b7dee7`: optional keyframe CfL and quantizer controls; defaults retain old
  output. Host/ARM/WASM parity and decoder/reconstruction checks passed.
  Host GOP300 instruction overhead:0.125% disabled,2.136% enabled.
  Evidence: `accepted-cfl-commit.json`, `cfl-all-isa-summary.json`.
- Evaluation fixes enforce actual rate caps, feasible-before-Pareto selection,
  decoder-gated speed outputs and clean-reference TRAIN noise constraints.
  34 Python tests passed. No adopted compression gain from this continuation.
- H264 capped study v2:100 completed trials. All three TRAIN selections improve
  natural VAL but fail original noise guards; experimental files are rejected.
  Evidence: `h264-v2-val-summary.json`. Quality defaults unchanged. TEST sealed.

## Current work

- H264 cache/deblock and SATD wrapper changes integrated as `eab64ac` and
  `1f21ecc`; measured host P instructions about 1.77% lower combined, exact
  streams. Five native pairs show CPU -0.224% bodycam /-1.835% crowd.
  ARM tests/lint and decoder/reconstruction gates pass. Shared mirror updated.
  Native evidence: `native-h264-92ed8b5-timing.json`.
  Evidence: `h264-speed-agent/result.json`, `satd-result.json`.
- CfL search bound/reused distortion landed as `57a58d9`: enabled keyframe
  instructions -42.82%, GOP300 -1.04%; 17 enabled stream cases exact and gated.
- CDEF local selection + decision lambda .5926 improves full TRAIN aggregate
  BD-rate 1.139% PSNR /0.903% VMAF; 35/36 noise checks pass, one best-point
  PSNR delta -0.0099dB. Not default. Completed supported VAL gives
  -3.3026% PSNR/-1.9303% VMAF; all class/noise limits pass. Explicit
  trade-off preset: `presets/candidates/av1-local-cdef.toml`; original TRAIN
  guard still fails at that one point. Sparse SSE optimization
  preserves output. Integrated source `5154b1c` passes x86/ARM/WASM stream
  checks including CfL. Native CPU +3.660% bodycam/+3.252% crowd, same QP
  (rates change), evidence `native-cdef-5154b1c-timing.json`.
- Motion source `0d7d9d8`: corrected SVT quarter-pel walk/relative seed bias,
  fixed noise sigma limit 1.0. Full TRAIN -0.559% PSNR/-1.453% VMAF; all six
  noise clips unchanged. Instructions +4.39%; held-out + fresh M12 curves
  running. Root tests exact previous-winner reuse to reduce cost.
- AV1 mode-cost cache `49d1c61` (private) saves 0.22% instructions, exact
  15 natural/synthetic stream pairs, 34 tests/lint pass; not yet integrated.
- H264 frame-weight cache (this commit) saves another 0.39% P instructions,
  20 tests/lint and 15 exact gated pairs pass; native validation pending.
- Fresh five-natural-clip all-codec/M12/OpenH264 comparison prepared in
  `reference-refresh/`; chained after the short root motion-cache cost job.
  TEST excluded. HEVC versus M12 native speed run also in progress.
- Fresh native reference timings in `reference-speed.json`: bodycam/crowd
  nanocodec AV1 22.018/24.896ms versus SVT M12 9.063/13.088ms; H264
  7.700/12.381ms versus OpenH264 6.742/8.658ms. Five paired 300-frame runs,
  nearby actual rates, pinned core, standard decoder gates; these precede
  the new H264 changes. Neither speed target is met.
- Root RD stage-model variants failed short screens; no code promoted.
  No broad search or automatic tuning continuation is armed.

## Stopped tuning study

`av1-noise-20261107-v1`: **47 COMPLETE,25 FAIL**, including8 explicitly marked
coordinator interruptions. No RUNNING trials. Original PID750005 and automatic
continuation PID1318599 are terminated; neither owns the heavy slot anymore.
The broad search was stopped to prioritize implementation validation after
producing no new eligible point. Completed results and frozen identities are
preserved. Do not select/promote from this partial study or claim100 complete.

Frozen binary `targets/overnight-av1-noise-v1/release/nanocodec`, SHA
`a808217df6f35d826c87f5cebf945510113b85b76d430c31856f75ffaa95609f`.
Do not overwrite it or original search binary `e9ddcc56…`.
Plan/identity/supporting-code JSONs retain the exact protocol. A later resume
must preserve those identities. No controller is armed. Missing fixed noise
rate coverage caused most ordinary failures; improving bracketing needs a
new protocol, never extrapolation or weaker quality guards.

## Pending isolated implementations

All based on accepted `0b7dee7`; no success claim until compiled/measured.

- `overnight-av1-rd-model`, `5124bad`: distinct spatial-SSE and partition RD
  weights using audited SVT core arithmetic; legacy defaults retained.
- `overnight-cfl-bound`, `6d08331`: exact partial-SSE termination/cached gain.
- `overnight-cdef`, `b8f1b44`: optional per-superblock CDEF and deferred bits.

After the ARM experiment, validate the RD model and bounded CfL search before
further broad tuning. Keep conformance, both metrics, class/noise guards,
legal actual rates and TEST isolation. Fresh full comparisons against SVT M12
remain outstanding; parity has not been achieved.
