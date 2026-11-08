# Handover — 2026-11-08, user requested stop

The user explicitly asked to stop the overnight work and hand over to another
agent. Do not automatically restart experiments without the next agent taking
ownership. The performance goal is unfinished. This note supersedes historical
"running" statements elsewhere; see the final stopped-job section below.

## Start here and ownership

Read `CLAUDE.md`, `docs/PROCEDURES.md`, `docs/STATUS.md`, then this note.
The user's priority is closing AV1/HEVC compression and CPU gaps against
SVT-AV1 M12 RTC. H.264's speed reference is OpenH264. They authorize empirical,
tunable approximations, parallel agents, and autonomous work, and strongly
prefer efficient experiments over conservative dithering. Before each new task,
ask whether it is necessary and whether existing evidence can answer it faster.
Do not mistake an isolated speed saving for achieved overall parity.

- Shared checkout `/home/mark/stuff/cribbinsb/nanocodec` is a **read-only mirror**
  (`phase0-harness`). Never stage/edit/reset its shared index.
- Main integration worktree `/home/mark/nanocodec-data/worktrees/variance-integration`,
  branch `variance-integration`. Clean at handover preparation; accepted main
  before this note is `c57fafc`. Latest accepted codec change is `ddb8305`.
- Coordinator worktree `/home/mark/nanocodec-data/worktrees/overnight`, branch
  `overnight`. Fast-forward it to integration, then run
  `/home/mark/nanocodec-data/work/overnight/mirror.py` to refresh the shared mirror.
- Build in isolated worktree/target directories. Rust is in `~/.cargo/bin`.
- Python with metric dependencies:
  `/home/mark/anaconda3/envs/dataset-processor2/bin/python`.
- Jetson: `mark@192.168.1.35`, fixed native timing core3 at1.728GHz. One owner
  at a time; inspect actual processes before claiming. Never interrupt unrelated
  services, especially port8077. Do not use broad `pkill`.
- Use bounded host scopes (normally2–3CPU,12–16GiB,no swap). Avoid GPU/browser
  automation: a previous run hung the machine. Node CPU-only WASM checks work.
- Last disk check: work42GiB/100GiB budget,507GiB free (keep≥200GiB free).
  Retain compressed evidence; remove scratch decoded/recon YUV. Never write/move
  `/mldata` content. Do not clean unrelated old worktrees indiscriminately.

Artifact path abbreviations below:
`A=/home/mark/nanocodec-data/work/av1-post-demo-speed`,
`L=/home/mark/nanocodec-data/work/overnight`, `C=$L/cdef-agent`.

## What is actually accepted and shipped

**HEVC Fast integer early merge .03 is adopted**, source `ddb8305` (implementation
`e4fdc93`, comment cleanup `a6cf39a`). It accepts the first cached integer merge
when SSE/sample is small relative to lambda; all-plane checks can bypass TU and
residual work. Default remains disabled. No fractional or residual-scale
experimental controls have been merged.

- Full21 TRAIN84 legal points: incremental PSNR/VMAF-v1 BD+1.5246%/+1.1609%.
  Worst crowd027+9.885%PSNR/+7.976%V1; crowd-low noise at200kbps loses.3258dB/
  2.4758V1. These losses are explicitly accepted Fast tradeoffs, not a guard pass.
- Held-out12:70 legal full-length points, no exclusions; natural10 PSNR/V1
  BD+.7711%/+.0115%, all reliable. Worst V1+1.4279% on OTW390. Held-out noise
  has no negative best/fixed PSNR or V1 deltas. Root independently audited all70.
- Native five clips, three paired rounds each: body−1.192%, crowd−5.764%,
  PP22lowlight−1.518%, pan−3.085%, MEVA−3.829% CPU; all15 pairs faster,
  mean of clip medians−3.0777%. Same-QP, not matched-quality timing.
- Evidence `$L/hevc-early-merge-pilot/{fulltrain21,val12,native*,...}` and
  `$L/hevc-early-merge-integration/`. Integrated actual Fast preset reproduces
  all three150f pilot packets/recons exactly with fresh own decoding.76 unit
  tests passed (one pre-existing ignored), strict host/ARM/WASM lint passed.

**Browser demo is deployed at http://localhost:8765/**, served worktree
`/home/mark/nanocodec-data/worktrees/browser-demo`, source `20cdd65` (tree equals
accepted `ddb8305`). Eight CPU-only AV1/HEVC × Default/Fast × CQP/CBR cases pass
WASM/native packet equality, own and two-standard reconstruction checks.
HTTP assets match verified hashes. Pause,30-second GOP and rate control remain.
Evidence `$L/hevc-early-merge-browser/{identity,verified,served}.json`.
Keep the demo server available; stopping experiments does not require removing it.

**Accepted AV1 Fast remains seed.1**, with gated integer probe.0094, adaptive
chroma−24/noise-scale2 and earlier Fast controls. No new CDEF policy is adopted.
Earlier seed.1 saves2.69%body/3.91%crowd CPU, held-out incremental PSNR/V1
BD+1.018%/+1.109%. See `docs/handoff/av1-fast.md` for accepted exact kernels.

Current accepted quality vs SVT (negative BD-rate is better):

| Preset | TRAIN15 PSNR / V1 | held-out10 PSNR / V1 |
| --- | --- | --- |
| AV1 Default | −2.605% / −.147% | +10.579% / −4.031% |
| AV1 Fast seed.1 | +.658% / −1.710% | +12.600% / −.690% |
| HEVC Fast early.03 | −.503% / −9.971% | −3.364% / −10.596% |

Reproducible cached-curve report: `$L/current-cross-codec/report.py` and
`report.json`; prior pre-earlymerge report retained separately. Means hide
important outliers. AV1's held-out PSNR gap remains unresolved.
The last complete combined five-class CPU/SVT checkpoint is **1.09045× AV1 /
1.15273× HEVC**, source `d912cfc`, BEFORE the new HEVC setting. Do not subtract
isolated percentages and call that a new measured ratio. Evidence
`$A/current-fast-reference-native/`. Broader accepted-HEVC measurement was
interrupted for this handover; see stopped-job section.

## Highest-priority AV1 work: modeled strong-CDEF cap

Fixed strong-luma15 plus legacy UV completed full TRAIN/VAL, but was **not
selected**. It saves5.634%body/4.017%pan CPU while costing1.785% on longer
moderate-QP homes432. TRAIN PSNR/V1 BD−1.526%/−.951%; follow-up VAL+.967%/−.233%,
67 legal scores plus one over-cap original London-noiseQ145. Root audits passed.
OTW390 still costs23.82%PSNR BD/2.11%V1; six-frame LPIPS at Q126 is15.52% worse
at9.9% fewer bits. Two existing baseline points give an interpolated equal-rate
LPIPS cost11.04% (absolute+.005248). This is a secondary spatial diagnostic,
not BD or downstream network accuracy. It motivated continued TRAIN research.
Evidence `$A/cdef-strong-only-seed010-{train21,val12}/`,
`$C/otw390-{strong-only-val-audit,matched-rate-lpips}/`.

**Promising next candidate: model scale3**, measured source `45c7797`, comments
`c940438`, worktree `av1-strong-model-cap`. New registered
`av1.cdef_local_strong_model_scale`:0 preserves existing fixed-primary behavior;
positive values cap strong primary by rounded modeled-primary×scale. No extra
filter pass/palette bits/allocations. Existing cadence/noise/content guards stay.

Actual modeled Y primaries homesQ126/PP22Q152/MEVAQ222/bodyQ241/panQ238 are
1/2/4/5/5. Scale3 derives from retaining measured body/pan15; caps others3/6/12.
Pilot **TRAIN only**:
- Body/pan150f packets/recons exactly match fixed15 (no new native measurement).
- Homes432300f versus fixed15: YUV+.183dB,V1+.116,rate+2.483%,LPIPS−8.863%.
  Versus accepted Fast, LPIPS−3.643% at1.147% fewer bits: fixes the TRAIN failure.
- PP22/MEVA150f versus fixed15: V1−.225/−.276,rate+1.953%/+.781%; all gates pass.
-60 AV1 tests/strict host lint pass; default0 byte parity passes.

Evidence `$C/strong-model-cap-{design,pilot}/`, pilot `lpips/results.json`.
Root private integration worktree `av1-strong-cap-integration`, branch same,
HEAD `38ac7d3` (cherry-picked implementation `60b9f38` onto current main).
Formatting and strict ARM/WASM SIMD128 all-target lint completed successfully;
log `$L/av1-strong-cap-integration/checks.log`. No preset edits or promotion.
Full21 TRAIN scale3 was interrupted; resume details below. Complete/audit it
before considering further disclosed follow-up VAL. Do not reuse300f metrics
for150f curves. Quantizer scaling was selected from TRAIN, not VAL parameters.

## Other experiments: avoid repeating completed failures

- **Joint UV actual-quantizer blend1 + strong15** (private986df16): TRAIN V1
  improves3.525%, but VAL PSNR costs11.525%; OTW390PSNR+108%, accumulating
  U/V drift and LPIPS+18%. Not adopted. Legacy UV fixes most chroma damage.
  `$A/cdef-joint-seed010-{train21,val12}/`, `$C/otw390-val-audit/`.
- **Periodic global UV source-SSE search** privatebc7ae2b, docsaf3371b,
  worktree `av1-uv-periodic-search`:60 tests/lint pass, default0 exact, fixed
  noise guard preserves noise packets. Pilot MEVA+.474V1, PP22−.365,
  homes−.203; mixed, not expanded/adopted. `$C/uv-periodic-search/`.
- **HEVC fractional first merge**, private `d388e26` atop `a4aa0d3`, worktree
  `hevc-fractional-early-merge`. Exact prediction/stats cached before NEW search;
  rejected probe reused by ordinary ranking, preserving order/ties. Default0
  matches accepted integer.03 outputs.78 tests/strict lint pass; one existing
  ignored fixture test. `$L/hevc-fractional-merge/`.
  Threshold.01 CPU vs integer.03: body+.451%,MEVA+.197%,crowd−1.197%; V1 point
  changes−.080/+.542/+.736. Threshold.03 CPU+1.084/−1.099/−2.881%, all paired
  directions consistent; V1−.269/−.148/+.211. Mixed small frontier, no full
  curves/promotion. Native artifacts `native/` and `native003/`; native binary
  `/home/mark/nanocodec-tools/targets/hevc-fractional-merge-d388e26/release/nanocodec`
  (verify manifest path; sourceSHA/binarySHA pinned there). No active native job.
- **HEVC separate residual confidence**, private `0d3a757`, worktree
  `hevc-early-merge-residual`. Registered residual_scale default1 preserves
  measured integer.03; scales0/one-third retain more residual coding without
  changing early MV acceptance. Three scale1 packet/recon parities, focused
  tests/lint pass. On crowd027 it barely changes loss (about−2.15V1/−.445dB),
  implicating early MV choice rather than residual omission. Body/MEVA quality
  improves modestly; no native/full-curve result. `$L/hevc-early-merge-residual/`.
- Lower integer early threshold.01: CPU−.630%body/−1.411%MEVA/−2.969%crowd027,
  all9 pairs faster; point quality healthier than.03 on crowd. Not a validated
  replacement. `$L/hevc-early-merge-threshold-screen/` and pilot
  `native-lower001-prepared/results.json`. Threshold.1 was much worse quality
  (crowd−6.745V1/−.957dB at interpolated matched rate); no expansion.
- Older HEVC ranking-cap1/seed.2 lost8.58%V1 BD, worstMEVA25.5%; smaller seed
  didn't fix cap damage. Planner bias1000 saved only1–3% CPU and lost3.2%V1
  over two curves, crowd/pan point losses. These remain unselected; see handoff.

## Measurement and resumption rules

Pinned full-frame VMAF **v1.0.16_3d0h**,1080 display preprocessing/10bit, plus
PSNR-YUV; don't mix legacy NEG or frame counts. MS-SSIM is only a separately
identified cheap screening profile. Occasional LPIPS is CPU AlexNet calibrated
v0.1, fixed source frames, native resolution, BT709 limited I420→full RGB.
All measured streams need own + two standards + encoder reconstruction equality.
Exact full packet/recon hashes allow reuse of matching metrics/certificates.
Noise metrics must use clean references. Fixed grids: no automatic replacement
QP or cap relaxation. Source cap is50%; excluded points stay gated/retained but
unscored. Harness fix `9edf201` retains excluded certificates with keep_streams.

Search only TRAIN. Prior joint VAL influenced the removal of UV model and the
next direction, so later VAL is explicitly follow-up validation, not untouched.
TEST is still sealed. Freeze candidate/selection before measuring any VAL.

For stopped runs, inspect actual processes, manifests and checkpoint files first.
Never restart just because an observation timed out. Preserve runner/source
identity; write a separate resumption addendum if environment changes. If an
interrupted point lacks atomic completion metadata, only that point needs rerun.
Do not overwrite completed evidence or silently recompute complete curves.

## Stopped jobs — authoritative at user handover

All experiment owners are stopped. Root rechecked the named host/Jetson PIDs:
none remained. Root's ARM/WASM check session54510 had already exited0. Other
completed pilot/build sessions are terminal. No automatic restarts are scheduled.
The demo server is intentionally left available.

### AV1 model-cap3 full21 TRAIN

- Directory `$A/cdef-model-cap3-seed010-train21/`.
- Stopped at2026-11-08T01:16:50Z. Host PID339405, scope
  `run-p339405-i337566.scope`, session38895: inactive/dead, exit143. Observed
  VMAF child340620 absent. See `STOPPED.json` and `HANDOFF.json` in that directory.
- **23/90 checkpoints** preserved and stream hashes verified:7 fresh scores,
  16 metric reuses (including one already-complete pilot),0 excluded.67
  uncheckpointed points remain; the second registered pilot is still available.
- Frozen binary `candidate-nanocodec`, SHA256
  `8efc61458f2895e718b7aaf9974276ad97e249a95983deda67fe3b515080a5d7`;
  functional source45c7797/commentsc940438. Identity SHA256
  `090fb0d6b1cbaa1f67cf5f29c744fe41ab21a641f3bac7f809d6590beddb297e`.
- Completed clips/points: BC1 four, crowd09 four, PP22lowlight four, panBDD one,
  crowd-high-noise five, pan-low-noise five. Partial panBDD/staticCam streams and
  temp directories are not completed evidence; same runner recomputes them.
- Once the user authorizes the next agent to continue, recorded resume command:

```bash
systemd-run --user --scope -p CPUQuota=200% -p MemoryMax=12G -p MemorySwapMax=0 taskset -c 6,8 python3 /home/mark/nanocodec-data/work/av1-post-demo-speed/cdef-model-cap3-seed010-train21/run.py
```

Preserve existing `run.log` when capturing new output. Confirm interpreter and
metric dependencies before running; use the frozen runner/binary/identity.
It checks completed q*.json/stream hashes and skips those points. Complete and
independently audit natural class/noise curves before selecting this candidate.
No full cap3 TRAIN verdict, cap3 VAL measurement or promotion exists yet.

### Accepted HEVC Fast vs SVT,15-source native coverage

- Local `$L/hevc-accepted-native15/{manifest,selection,results,stop-record}.json`,
  `native.py`, `native.log`; remote
  `/home/mark/nanocodec-data/work/hevc-accepted-native15/`.
- Stopped at2026-11-08T01:16:54Z. Exact owned controller1278158 and child1278294
  terminated; session68608 exit143. `remaining_live_pids=[]` and root's remote
  PID check confirms absence. Native lease is free.
- **5/15 completed cases,30/90 timed samples** preserved. Completed: Antare,
  BC1, handheld11, crowd09, crowdMOT20. Crowd027 warmup was interrupted before
  a gate checkpoint.10 cases/60 samples remain.
- Same measured native source34f2b47, binary
  `/home/mark/nanocodec-tools/targets/hevc-early-merge-34f2b47/release/nanocodec`,
  SHA256 `6b5d4759a59c03b74bc2d3c5869fe96e5c7cdcb5837140ce19231335679f9516`.
  This is the functional accepted early.03 code; later accepted changes only
  comments/preset. Manifests pin all host certificates and SVT reference binary.
- Selection uses the prior15 fixed SVT anchors and nearest existing HEVC QP by
  actual rate.12/15 within10%; crowdMOT20+18.18%, cam22+11.84%, homes432−16.59%
  rate mismatches remain visible but excluded from the eventual headline. No
  extra calibration, encodes for quality, or score recomputation.
- Partial paired CPU/SVT ratios: Antare.94236,BC1 1.11633,handheld11 .98002,
  crowd09 1.05363. MOT20 1.16107 is diagnostic only due to its rate mismatch.
  **Do not present a15-source average from these partial results.**
- After user resumption and checking a quiet/free Jetson, resume the exact
  checkpoint-aware runner (it skips completed warmups/samples):

```bash
ssh mark@192.168.1.35 'python3 -u /home/mark/nanocodec-data/work/hevc-accepted-native15/native.py >> /home/mark/nanocodec-data/work/hevc-accepted-native15/native.log 2>&1'
```

Copy the completed results back, independently check sample hashes/gates/rate
exclusions, and update the current CPU comparison. Do not repeat the first five
cases merely because the controller was interrupted.

## Suggested next-agent sequence after resumption

1. Inspect stopped records, verify no competing processes, then resume the two
   checkpointed studies above (host TRAIN and exclusive Jetson timing can coexist).
2. Audit full cap3 TRAIN. If its broader quality tradeoff remains useful, freeze
   it for explicitly disclosed follow-up VAL, then integrate/test actual preset
   and CPU-only browser build only after selection. The simple cap implementation
   is already privately integrated and ARM/WASM linted, not merged.
3. Finish the accepted-HEVC15 CPU report before claiming new overall parity.
4. Decide whether fractional early merge deserves wider curves: its CPU gains
   are content-dependent and bodycam slows down. Avoid a large sweep without a
   credible aggregate payoff. Residual-scale separation did not fix crowd loss.
5. Maintain clear accepted/experimental distinctions and update both metrics,
   actual speed, and worst losses. Don't rerun already-certified metrics merely
   to reformat a report. Keep TEST sealed until a deliberate milestone decision.

## Coordinator resumption log (2026-11-08)

- 01:21Z both checkpointed studies resumed with the recorded commands.
- **AV1 cap3 full21 TRAIN COMPLETE** (90/90). Coordinator audit
  `$A/cdef-model-cap3-seed010-train21/coordinator-audit.{py,json}`: natural15 BD vs
  accepted Fast seed.1 PSNR −0.711% / V1 −0.454% (worst MEVA +2.6, jaad0223 +2.0,
  BC1 +1.9 PSNR); vs fixed strong15 +0.85/+0.51. Noise: statics gain 0.2–0.35 dB /
  0.6–1.2 V1; pan_jaad_0147 noise loses ≈0.03 dB / 0.2–0.6 V1. Follow-up VAL and
  root audit handed to an AV1-cap3 agent (see av1 handoff when it reports).
- **Accepted HEVC Fast vs SVT, native15 COMPLETE** (Jetson core3, 3 paired rounds):
  12 rate-matched sources (±10%) geomean CPU ratio **1.117×**, median 1.128×
  (range 0.942 Antare … 1.359 city_night; lowlight 1.07/1.23/1.36 worst class).
  Excluded for rate mismatch: MOT20 (1.161, rate 1.18), cam22 (1.110, 1.12),
  homes432 (1.494, rate 0.83). Results `$L/hevc-accepted-native15/` (copied).
- New owners: H.264 agent (crowd speed vs OpenH264, default promotion; owns the
  Jetson after native15), AV1 held-out-gap agent (diagnosis, TRAIN-only fixes),
  AV1 cap3 VAL/adoption agent.
