# Overnight handoff — 2026-11-07

Root worktree: `/home/mark/nanocodec-data/worktrees/overnight`, branch `overnight`.
Shared checkout is a clean mirror, updated with external `mirror.py`.
Evidence/scripts below are relative to `/home/mark/nanocodec-data/work/overnight/`.
Earlier checkpoints remain in git; this file describes current work.

## Objective and measurement rules

Close AV1 and HEVC CPU/quality gaps versus SVT M12 RTC. H264/OpenH264 remains
secondary. The user authorizes empirical thresholds and disclosed PSNR/noise
tradeoffs; conformance, reconstruction agreement, actual source/2 rate caps,
and sealed TEST remain mandatory. Do not require exactness for heuristics or
reject candidates solely on tiny noise losses. Do not tune thresholds on VAL.

New quality work uses pinned VMAF v1.0.16_3d0h with explicit full-frame or
subsample-3 identities, aspect-preserving1080p/10-bit preprocessing and actual
ffmpeg fingerprints. Never combine legacy v0NEG and v1 curves, or subsampling
protocols. MS-SSIM is shortlist-only; occasional LPIPS is for analytics.
All workers share `NC_VMAF_RAM_ROOT=/dev/shm/nanocodec-vmaf-v1`: four leases,
16GiB budget, memory guard, disk fallback. This removed severe disk contention.
59 metric tests+13subtests pass; real RAM/disk VMAF scores match exactly.

One heavy host job per agent, at most4workers; root uses2. Start below load24.
Root cores0,2,3,4; cdef5–10; motion11–16; HEVC18–23. BLAS/OMP threads1.
Jetson native jobs are serialized, core3 at1.728GHz, five alternating300-frame
pairs. Independently gate each preflight, then certify every timed stream hash.
Do not add isolated gains into a claimed measured cumulative improvement.

## Integrated exact work and reference gap

Accepted default v7 timings (bodycam/crowd ms/frame): H2647.569/11.700,
HEVC22.207/24.065, AV1 18.806/22.109. Evidence
`native-integrated-v7-timing.json`, binary SHA
`15b5fa9e8f0189c49ad43d01de9e22ac1b42cf0f79a020c331ac54779546a4f0`.
Nearby-rate references: SVT9.07/~13.0, OpenH2646.74/8.66; not matched-quality
comparisons. Reference parity is not achieved.

Later integrated kernels: AV1 narrow columns81fefe6/d1b1cbc save1.72%/1.43%
CPU; HEVC coefficient-copy removal0b521d0 saves0.23%/0.39% in that same batch.
`native-forward-narrow-quant-timing.json`. Equal-weight rotations3bb246a save
another0.636%/0.698% versus that narrow build, `native-forward-rotations-timing.json`.
All outputs identical; workspace tests, strict host/ARM/WASM lint, formatting,
layering and263400 comparisons on each available SIMD backend passed.

Seed exit e7777bb is available, default disabled, with measured tradeoffs in its
implementation comment. New gap diagnosis and six-stream native/host-matched
inspection results are in `docs/analysis/av1-vs-svt.md`; use them instead of old
speculation about headers or NEW-vector rate discounts (already tested worse).

## Current candidate evidence

Negative BD-rate/cost means improvement. Natural TRAIN means exclude noise,
which is compared separately at best and fixed rates. Native columns are CPU
changes on bodycam/crowd; host instructions are not native CPU estimates.

| Fixed AV1 candidate | Natural PSNR BD | V1 BD | Native CPU | Quality scope |
|---|---:|---:|---:|---|
| pre-TX70 | +2.659% | -0.194% | -11.07% / -9.28% | full21 TRAIN |
| proxy gain1.25, sigma1 | +2.159% | -0.523% | -12.87% / -9.76% | full21 TRAIN |
| walk2 + seed .05 | +0.780% | -0.166% | -1.43% / -0.17% | full21 TRAIN |
| proxy + walk + seed .05 | +2.435% | -2.110% | -17.51% / -11.99% | four-natural compact only |

- Pre-TX70 all six TRAIN noise curves cover200/400: worst PSNR -0.06636dB,
  V1 -0.26997points. Strict PSNR-class/no-noise-loss guards do not pass.
  Every natural V1 class is within+0.534%. Fixed settings are saved in
  `presets/candidates/av1-pretx-fast.toml`; not a validated default.
- Proxy full21 noise losses: worst PSNR -0.08629dB, V1 -0.68061points.
  Source905f6ce; `cdef-agent/vmaf-v1-proxy-fulltrain-{curves,summary}.json`.
- Walk+seed .05 worst fixed noise -0.04981dB/-1.04120V1. Its -11.88% high-QP
  host instruction estimate did not transfer to native deployment points.
  `av1-seed-walk-train-v1/`; standalone VAL is lower priority.
- Pre-TX50 is a more aggressive tradeoff: native -11.14%/-14.14%; compact
  subsample3 PSNR+14.05%/V1+0.472%, not full TRAIN or VAL.
- Legacy v0 fullVAL AV1 trial15 improves PSNR/VMAF3.35%/2.17%, costs native
  +0.091%/+3.410% CPU. Trial7 improves4.62%/3.13%, costs+3.748%/+7.402% CPU.
  `native-av1-rd50-presets-summary.json`; do not mix these scores with v1.

HEVC: optional fullTU16 native saves20.64%/9.95%, but quality is mixed.
TU16+row2+UV-3 compact natural PSNR+3.988%/V1+0.265%, with large bodycam cost;
noise-high fixed200/400 loses about2.05/2.48V1points (QP51 proves coverage).
TU32+row2+chromaSAOoff natural+.136%/-.551%, but static-low loses.225dB/.460V1.
Seed .01 compact natural-.185%PSNR/-.191%V1, static noise unchanged; native
only-.476%/-.558%. None is a newly adopted default.

Selective HEVC TU16/TU32 source80976c3 is promising. Compact3-natural .25
means-.204%PSNR/-.276%V1; all three regressions below3%. At.5 means+1.345%/
-.270%, but bodycam+6.921%PSNR/+5.166%V1. Host instructions decline1–6% by
threshold/clip. Native .5 saves12.36%/8.07% CPU; 1.0 saves18.48%/8.74%. Compact .25 noise
losses are modest (worst fixed .0501dB/.2480V1); its full21 TRAIN is running.
Keep explicit tradeoffs; do not claim full validation.

## Active jobs and next decisions

- Motion agent: unchanged pre-TX70 now undergoing12-supported-clip held-out
  VAL, fresh300-frame full-frame V1 baselines. No threshold tuning on VAL.
  It also prepares an exact reuse of duplicate prediction SSE, without
  interrupting its heavy VAL job.
- Cdef agent:12 compact joint curves, proxy+walk+seed .05 with/without
  pre-TX70; session62990. Frozen source5d7c828/x86 SHA
  `e04ec2152a0c07426411cbba855d4472666d9b9d27a4d8ee318a07a64ee1b789`.
  Manifests `joint-rd-seed[-pretx]-manifest.json`; host synthetic gates passed.
  Component reuse has78 full150-frame stream/recon parity pairs; future
  reuse audits should sample representative points plus source/kernel evidence.
  Driver aliasing/retry is recorded in `cdef-agent/joint-v1-driver-retry.json`;
  finished curves now have independent checkpoints.
- Root combined source330307e only moves a NEON function before tests;
  strict ARM/WASM workspace lint passes. Host frozen binary stays unchanged.
  Same-binary high-QP host costs: preTX70 -9.11%, proxy -1.71%, walkseed
  -11.93%, joint -14.62%, joint+preTX70 -23.31%.
  At actual native crowd TRAIN source/Q190: -7.94%, -3.03%, -2.29%, -5.53%,
  -13.22%. All six300-frame preflights satisfy rate caps/reconstruction gates.
  Evidence `av1-joint-rd-seed-cost/` and `av1-joint-rd-seed-native-qp-cost/`.
- Native queue: HEVC controller1137628 runs.5/1, then exact follow-up1138905
  `/home/mark/nanocodec-data/work/hevc-select-native-agent/native-select025-queue.py`
  runs.25. Root controller1139045/session46075 waits for that exact follow-up,
  then builds330307e, checks native/host parity, and times only the two frozen
  combined AV1 variants versus accepted v7. `native-av1-joint-run.py/.log`.
  Do not start another native job outside this chain.
  First combined AV1 variant finished:18.807→15.515ms bodycam,
  22.127→19.474ms crowd, five pairs/gates; actual rates316.48/932.69kbps.
  `native-av1-joint-rd-seed-timing.json`. Variant with preTX70 is running.
  These compare the combined build against v7, including later exact kernels.
- Root host slot now runs fresh SVT M12 supportedVAL references: session69422,
  `reference-val-v1/`, two workers. Same12 clips,300frames,GOP10s/TL1, identical
  full-frame V1 protocol as motion's frozen VAL. Separate SQLiteDB is retained
  for direct reference-gap reports. No VAL tuning or protocol mixing.
- Both joint AV1 variants now expand to21 TRAIN clips, cdef session20604:
  reuse21 baseline+12compact curves, measure only30missing candidate curves,
  prioritizing pan/crowd noise. Frozen manifests and binary unchanged.
- Exact prediction-SSE reuse a339aed landed. Host unit43, formatting, strict
  host/ARM/WASM lint, eight60-frame standard/recon checks and before/after
  stream+recon identity passed. Enabled70 host instructions fall0.035%/0.081%;
  disabled overhead0.007%/0.010%. This is a small exact cleanup, not a native
  timing claim. `av1-pretx-sse-reuse/result.json` preserves counts and hashes.
  Exact pre-TX score-bound shortcut391d558 is validated privately asf6845b0:
  44 unit tests, host/ARM/WASM lint,32 synthetic before/after parity pairs pass.
  Frozen cost/natural parity queued session63309 after root reference PID2802387;
  `av1-pretx-score-bound/`. Not landed until cost is measured.

## Measurement incidents retained

Root cost launcher `queue.py` shadowed stdlib queue and recursively launched448
owned children before measurements. All stopped, launcher renamed, and corrected
run completed with one controller; `av1-joint-rd-seed-cost/launcher-fix.json`.
Native-QP cost first attempt omitted payload_bytes' frame argument; corrected
before successful run, old error log retained. No results claimed from either
failed attempt. Abandoned generated RAM scratch was removed only after ownership
checks; cleanup manifests retain paths/sizes. Native timings were unaffected.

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
  34 Python tests passed at that checkpoint.
- H264 capped study v2:100 completed trials. All three TRAIN selections improve
  natural VAL but fail original noise guards. With the user's explicit measured
  tradeoff policy, trial51 is now exposed as `--preset h264-balanced`:
  natural VAL PSNR/VMAF BD -14.506%/-12.556%; current GOP300 instructions
  -11.66%. One best noise PSNR point loses0.0356dB at different bitrates;
  both noise clips improve both metrics at fixed200/400kbps. This does not
  pass the original no-loss guard. Other candidates remain experimental.
  Evidence: `h264-v2-val-summary.json`, `h264-balanced-skip/result.json`.
  Quality defaults unchanged. TEST sealed.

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

## Next work

Complete fixed pre-TX70 VAL and HEVC selector quality/native cases. Compare both
joint AV1 quality/cost results, then freeze the stronger combination for wider
validation. Integrate accepted changes, refresh the clean mirror, and keep TEST
sealed. H264 trial11 fullVAL quality succeeded (-6.178%PSNR/-11.941%legacyVMAF),
but its native timing remains lower priority than AV1/HEVC.
