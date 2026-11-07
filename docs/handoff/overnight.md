# Overnight handoff — 2026-11-07 06:29 UTC

Worktree: `/home/mark/nanocodec-data/worktrees/overnight`, branch `overnight`.
Logs/results/scripts: `/home/mark/nanocodec-data/work/overnight/`.
Earlier checkpoint history is available in git; this file records current state.

## Accepted results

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

## Current job

**Host session84785**, `validate-neon-dot.py`, log
`neon-dot-validation-driver.log`. Source `overnight-neon-dot` at `c90ab4c`;
owned target `targets/overnight-neon-dot`. Host fmt/tests/lint/build/default
byte parity and enabled CfL checks passed; standard conformance is running.
Remaining: cross-target lint/checks, native dotprod tests and parity, then
quiet pinned-core timing. Do not claim a speed gain before measurement.

Frozen ARM package/config/driver are staged at Jetson
`/home/mark/nanocodec-data/work/overnight-neon-dot-native/`.
Source archive `native-neon-dot-c90ab4c5.tar.gz`; identities in
`native-neon-dot-config.json`. No native build launched yet. Only one heavy
job total, at most8 workers; do not overlap it with host validation.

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

- `overnight-neon-dot`, `c90ab4c`: runtime-gated signed dot-product AV1 MC.
- `overnight-av1-rd-model`, `5124bad`: distinct spatial-SSE and partition RD
  weights using audited SVT core arithmetic; legacy defaults retained.
- `overnight-cfl-bound`, `6d08331`: exact partial-SSE termination/cached gain.
- `overnight-cdef`, `b8f1b44`: optional per-superblock CDEF and deferred bits.

After the ARM experiment, validate the RD model and bounded CfL search before
further broad tuning. Keep conformance, both metrics, class/noise guards,
legal actual rates and TEST isolation. Fresh full comparisons against SVT M12
remain outstanding; parity has not been achieved.
