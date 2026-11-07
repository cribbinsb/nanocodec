# Overnight handoff — 2026-11-07

Worktree: `/home/mark/nanocodec-data/worktrees/overnight`, branch `overnight`.
Logs/results/scripts: `/home/mark/nanocodec-data/work/overnight/`.
Earlier checkpoint history is available in git; this file records current state.

## Current performance work (latest integration)

Main now includes exact AV1 narrow-column transforms (`81fefe6`, `d1b1cbc`)
and HEVC quantization without the coefficient copy (`0b521d0`). Five alternating
300-frame native pairs show AV1 CPU reductions of **1.72% bodycam / 1.43% crowd**
and HEVC **0.23% / 0.39%**, versus v7 in the same batch. Outputs are identical.
Evidence: `native-forward-narrow-quant-timing.json`. Workspace tests, strict
host/ARM/WASM lint, formatting, layering, native decoder gates, and 263,400
comparisons on each available AVX2/NEON/WASM SIMD backend passed. Targets remain
unmet; these are incremental gains, not reference parity.

New measurements use pinned VMAF v1 with explicit subsampling identities; never
combine these with legacy v0 curves. Optional RAM preprocessing (`69f46f7`)
removed severe disk contention: all concurrent workers share
`NC_VMAF_RAM_ROOT=/dev/shm/nanocodec-vmaf-v1`, four leases, 16 GiB budget,
and memory/disk fallback guards. Completed curves were preserved; partial
retries and execution changes are recorded in each study. 59 Python tests plus
13 subtests pass; real disk/RAM scores match exactly.

- Shared seed-subpel gate `d4058f5`, default off: .05 native CPU savings
  AV1 5.04% / 3.86%, HEVC 6.09% / 2.09%. AV1 compact four-natural TRAIN
  means +1.00% PSNR / +1.24% V1 BD-rate; static noise essentially unchanged.
  .25 saves more CPU but costs roughly 12% / 13% AV1 and 9% / 10% HEVC
  PSNR / V1 BD-rate; retained as a tradeoff, not a balanced default.
- AV1 proxy gain 1.25, sigma 1 (`905f6ce`): native CPU -12.87% / -9.76%;
  compact natural quality +2.42% PSNR / -1.25% V1 BD-rate. All six V1
  static-noise comparisons improve. Full 21-TRAIN expansion follows compact
  completion; this is not yet an accepted default. Narrow-CDF saves
  10.35% / 7.62%, with +1.06% PSNR / +0.59% V1 compact BD-rate.
- Fresh six-stream AV1 profiles and decoder statistics complete under
  `av1-v7-rd-native-cycles/`. All host stream hashes match native, including
  SVT. Default P-frame skip area is 76.8% / 77.2%, SVT 89.4% / 85.7%.
  This supports reducing unnecessary residual work, alongside faster kernels.
- Motion agent's isolated pre-TX screen completed 31 gated TRAIN curves;
  cost measurements now running. Root `av1-seed-walk-v1/` jointly measures
  source walk and seed exits, with fresh subsample-3 V1 baselines.
- HEVC compact full-frame V1 study is completing noise curves. TU32 with
  SAO rowstep 2 and chroma SAO off averages +0.14% PSNR / -0.55% V1 on
  three natural clips. TU16 remains a larger speed/quality tradeoff; selective
  mixed TU16/TU32 prototype `07cbed7` passed 54 synthetic decoder gates and
  awaits cost/quality measurement. It is not a default change.
- Legacy full VAL: AV1 trial 15 improves PSNR / v0 VMAF BD-rate by
  3.35% / 2.17%; trial 7 by 4.62% / 3.13%. Native preset timing completed
  (`native-av1-rd50-presets-run.log`); inspect separate JSONs for speed costs.
  H264 trial 11 improves 6.18% / 11.94%, but native timing stays lower priority.

Exact equal-weight column rotation `0db2abf` passed native DSP/AV1/HEVC tests,
strict DSP lint, 263,400 NEON comparisons, and both real-clip decoder gates.
Five paired native runs versus the preceding narrow-column build reduce AV1
CPU another 0.636% bodycam / 0.698% crowd, identical streams. Integrated as
`3bb246a`; evidence `native-forward-rotations-timing.json`. Do not add isolated
percentages to claim a newly measured cumulative speedup.

Seed early exit is now available in main as `e7777bb`, default disabled;
measured tradeoffs are documented at the implementation. Host encoder tests,
workspace lint, and formatting pass; prior host/ARM stream gates retained.
Root native queue session82342/PID1136914 waits for motion's exact
PID1136734/native-pretx-queue.py, then tests AV1 walk+seed .05 and HEVC seed .01
with the frozen seed binary before/after. No overlap with other native jobs.
Root joint quality session 90504 uses two workers. Agent compact studies and
motion instruction costs continue in parallel. Keep TEST sealed.

### Completed joint screen and follow-up

Full-frame compact confirmation finished all12 curves: natural means
-0.168% PSNR / -1.972% VMAF v1; static noise unchanged to rounding.
The fixed combination is now expanding to the 21-clip TRAIN proxy set under
`av1-seed-walk-train-v1/`, session97748 (two workers). It reuses12 compact
curves plus14 additional matching baseline curves from the parallel proxy
study. Exact metric/binary/frame identities checked; redundant partial
baseline work was stopped with owned PIDs recorded in
`parallel-baseline-reuse.json`. One baseline and15 candidate curves remained
at restart. Runner now supports SIGUSR1 to drain active curves safely.

Private joint-code build `5d7c828` in `overnight-av1-joint-rd-seed` combines
current accepted kernels/seed control with optional transform-RD proxy knobs.
Host DSP/encoder/AV1 tests, workspace lint, release build, formatting, and
18 combined candidate + 6 baseline portable decoder/recon gates passed. Defaults remain unchanged; no combined speed/quality
claim yet. External validator `validate-joint-rd-seed.py` exercises Q100/190/255,
flat/textured input, disabled parity and combined .01/.05 seed+walk+proxy.
`joint-rd-seed-manifest.json` freezes the combination and binary hash; cdef
agent will measure its interactions after the current full proxy study.
ARM/WASM workspace lint is running as session1860.

Isolated pre-TX score70 completed native timing on accepted v7: bodycam
18.74082 -> 16.66658 ms/frame (-11.07% CPU), crowd22.13109 ->20.07825
(-9.28%). Full-frame compact V1 confirms mean -0.598% BD-rate; PSNR +3.017%,
with tiny negative high-noise V1 differences (worst -0.0188 points).
Score50 saves 11.14% / 14.14% CPU but has a larger PSNR tradeoff.
Motion agent is expanding frozen70 to the 21-clip TRAIN proxy set and reusing
matching completed baseline curves. Root native walk+seed timing has started;
HEVC seed .01 follows, then HEVC agent owns selective TU .5/1 native timing.


`av1-seed-walk-v1/` completed all 24 curves, no errors. Four-natural means
(PSNR / V1 subsample-3 BD-rate): walk -0.857% / -2.967%; walk+seed .01
-0.663% / -2.508%; walk+seed .05 -0.168% / -1.954%. Static-noise checks
are unchanged to rounding. Gated host instruction costs on two legal TRAIN
points, GOP300-amortized: +4.174%, -1.185%, -11.877%, respectively.
These are not native speed measurements. `cost.json` retains raw key/P counts.
Selected .05 combination now has full-frame V1 confirmation running in
`av1-seed-walk-fullframe-v1/`, session 90638, two root workers. Six exact
full-frame default curves reused from completed cdef compact study, with
source hash and exact metric-protocol assertion; only six candidate curves
are new. Wider TRAIN/VAL still pending.

Native legacy-VAL preset reranking completed: trial 15 CPU +0.091% bodycam /
+3.410% crowd; trial 7 +3.748% / +7.402%. These quality wins cost time;
see `native-av1-rd50-presets-summary.json` and separate timing JSONs.
Motion agent now queues isolated pre-TX score50/70 native trials behind exact
rotation PID1135080, using accepted v7, and confirms score70 with full-frame
V1. Cdef compact60/60 completed; full21 proxy study session2314 is running,
reusing12 matching curves. HEVC seed .01 compact natural means -0.185% PSNR /
-0.191% V1, static noise unchanged; .05 +0.918% / -0.087%, tiny noise loss.
Selective HEVC TU measurements remain the next larger-speed experiment.

### Latest completed studies and active follow-up

- Pre-TX70 full21 TRAIN finished: natural +2.659% PSNR / -0.194% V1 BD-rate;
  worst V1 class +0.533%. All six noise curves cover fixed200/400 targets;
  worst noise PSNR -0.06636 dB, V1 -0.26997 points. Strict PSNR-class and
  no-noise-loss guards do not pass; user-authorized speed/perceptual tradeoff
  is retained. Fixed candidate is in `presets/candidates/av1-pretx-fast.toml`.
  Motion agent starts unchanged70 on12 supported held-out VAL clips with fresh
  300-frame full-frame V1 baselines; no VAL threshold tuning.
- Walk+seed .05 full21 TRAIN finished42 curves: natural +0.7802% PSNR /
  -0.1656% V1; worst fixed noise -0.04981 dB / -1.04120 V1 points. Native
  CPU -1.4308% bodycam / -0.1729% crowd. Small standalone benefit; do not
  prioritize its VAL over pre-TX70. Retain for joint interaction measurement.
- HEVC seed .01 native complete: CPU -0.4757% / -0.5577%; evidence
  `native-hevc-seed001-timing.json`. Native controller1136914 completed;
  HEVC agent now owns selective TU .5/1 native queue.
- Combined proxy+walk+seed .05, with/without pre-TX70: host gates passed,
  ARM/WASM strict workspace lint passed after private330307e moves a NEON
  function before its test module. Frozen x86 binary e04ec remains unchanged.
  Cdef agent completed78 full-stream component parity pairs and starts12 new
  compact full-frame V1 curves (session19253). Source/artifact manifests remain
  `joint-rd-seed-manifest.json` and `joint-rd-seed-pretx-manifest.json`.
- Root measures same-binary component/joint instruction costs in
  `av1-joint-rd-seed-cost/`, session1078, two workers. Original launcher named
  queue.py shadowed Python's stdlib queue and spawned448 recursive owned
  children before measurements; all were stopped, launcher renamed, and the
  corrected run has one controller. `launcher-fix.json` records the incident;
  no native timing or quality result was taken from that failed launch.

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

## Current work

- Combined default v7 measurements are complete: CPU ms/frame bodycam/crowd
  H2647.569/11.700, HEVC22.207/24.065, AV1 18.806/22.109. Paired reductions
  versus v5:0.25%/0.45%,2.09%/0.98%,9.09%/6.17%, respectively. Cross-batch
  comparison to04e61f2:0.95%/3.65%,14.40%/9.95%,14.79%/11.22%.
  All six stream hashes match; latest protocol checks independent decoders and
  recon on preflight streams, then hashes every timed stream against preflight.
  Evidence: `native-integrated-v7-timing.json`; binary SHA
  `15b5fa9e8f0189c49ad43d01de9e22ac1b42cf0f79a020c331ac54779546a4f0`.
- 7850439 adds `nceval.tune search --cost-gop 300`
  for total GOP instruction optimization. Default0 retains P-only objective;
  objective period is fingerprinted and report/export labels follow it.
  Existing frozen searches are unchanged; next phase should use GOP300.
  Root validation:42 eval tests and11 subtests pass.


- Exact NEON quantizer zero-vector bypass is integrated as c75a280:
  native AV1 CPU -2.14% bodycam/-2.92% crowd versus ec867a0, identical
  streams, threshold boundary tests/ARM lint/checkasm pass. Evidence:
  `native-av1-quant-zero-timing.json`. Do not add to sparse-kernel gains;
  combined all-codec v7 timing and feature gates are complete; see below.
  Optional MDS3 shaving/chroma thresholds are now integrated as f6aac7b:
  full ARM workspace tests/lint/checkasm,36 combined feature cases matching
  saved host outputs,12 threshold endpoint and6 named-preset gates pass.
  Defaults8/5 preserve streams. Evidence: `native-v7-controls.json` and
  `cdef-agent/arm-cdef-parity-v7.json` (stale source banner corrected with raw retained).
  HEVC TU16 prototype passed36 native standard/reconstruction/default-parity
  gates and completed five-pair timing: bodycam CPU22.2155→17.6296ms
  (-20.64%), bitrate312.17→302.55kbps; crowd24.0360→21.6446ms
  (-9.95%), bitrate980.79→982.20kbps. Evidence:
  `native-hevc-tu16-timing.json`, combined prototype source037a952.
  Quality pending; do not adopt on speed alone. Approximate forward32 passed
  all36 native gates and completed timing: CPU -2.946% bodycam/-2.841% crowd,
  rates312.17→312.38/980.79→980.85kbps; quality pending. Evidence:
  `native-hevc-forward32-timing.json`.
- H264 joint fixed12 seeds are measured. Seed11 (balanced+both1.5+lambda.75)
  is selected from TRAIN for fullVAL: natural PSNR/VMAF BD -4.198%/-7.250%,
  GOP300 instructions -17.400%, every natural class improves both metrics.
  Its original FAIL status is retained for missing fixed noise coverage:
  static low needs coarser samples; pan high remains above target at QP51.
  Measured noise best minima +0.163dB/+1.639VMAF, available fixed minima
  -0.077dB/+0.562VMAF; no full-noise-coverage/no-loss claim. Candidate file
  `presets/candidates/h264-joint-fast.toml` is experimental, not a built-in preset.
  Frozen selection: `h264-joint-val-selection.json`. Root requested graceful
  SIGINT dispatch stop of ownstudy2331439; current4 sampled trials finish,
  preserving all measurements. FullVAL driver waits for complete drain before
  starting4workers on0/2/3/4 (`validate-h264-joint.py`,session97259). Original
  study stays resumable. Read-only alltrial data: `h264-joint-skip/measured-diagnostics.json`.
- Native TU16+SAOrow2 is complete:18 synthetic standard/recon gates and
  five paired300-frame runs. CPU bodycam22.1789→16.4852ms (-25.67%),
  crowd24.0439→20.4266ms (-15.04%); rates312.17→303.61/980.79→983.04kbps.
  The HEVC agent drained its prior search without losing in-flight work
  (13 COMPLETE/3 FAIL), verified real-clip default parity, and completed
  full21 TRAIN TU16 andTU16+row2 curves (quality below). Evidence:
  `native-hevc-tu16-sao-timing.json`. Optional TU16 control is integrated as1919681 (default32 unchanged);
  no new preset adoption. Root33 HEVC tests and strict lint pass.
- H264 joint7 native timing complete: bodycam7.5802→7.0742ms (-6.67%),
  crowd11.7571→10.4876ms (-10.80%), sameQP rates303.90→351.31 and
  845.40→917.80kbps; not matchedrate/quality. TRAIN noise best improves both
  metrics, but available fixed-rate minima are -0.218dB/-3.122VMAF and some
  points lack coverage. Evidence: `native-h264-joint7-timing.json`.
- AV1 TRAIN trial26 native timing complete: bodycam18.8082→19.6286ms
  (+4.36%CPU), crowd22.1444→21.3372ms (-3.65%), rates326.41→332.14 /
  932.38→941.74kbps. Host GOP instruction savings4.14% do not establish an
  ARM speed win. Evidence: `native-av1-joint26-timing.json`. Its CDEFoff and
  cadence4/sigma1 variants are queued for native isolation after transform-RD
  (`native-av1-joint26-isolate-run.py`,session50202); quality not yet measured.
- Private transform-RD prototype3e2110a (session29266,587fd7e cherry-picked
  onto8a0f994) passed ARM tests/lint,54 independently gated streams and45
  archived hosthash comparisons. Exactdefaultoff and optional proxy-full /
  cdf-wide timings follow. Host fullskip gains only0.88–2.07% GOP instructions
  with material clean-noise PSNR losses; ARM results determine its value.
- Full21 TRAIN TU16 quality: +4.886%PSNR/-0.673%VMAF; bodycam class
  +14.19%PSNR/+2.315%VMAF. TU16+row2 +5.035%/-0.344%; allgates/caps
  pass but strictnoiseguardfails. Per-plane/key-vs-P diagnosis is running.
  Keyframes alreadyuseTU16 underdefaultblock16, so loss comes fromPframes.
- Private gainSIMD369bf89 adds exact widening NEON/AVX2 gain kernels atop
  earlyRD3e2110a, retaining zero-vector quantizer bypass. AArchmetadata check
  passes; native tests/checkasm/54streamgates and same-parameter exacttiming
  queued afterCDEFisolation (session29096, native-av1-transform-rd-simd-run.py).
- 4061a3e adds explicit `--extend-noise-range` for future studies/validation:
  append gated coarser noise QPs toward scaled200kbps, keep original grid and
  cost positions, stop at codec maximum, never extrapolate. Range status and
  protocol flag are recorded; current frozen studies are unchanged. Root
  validation45 eval tests+13 subtests pass. Use with `--cost-gop 300` nextphase.

- Sampled SAO row2 VAL is complete:144 scored/gated streams, fresh identical-
  binary default baseline. Natural PSNR/VMAF BD +0.339%/+0.504%, all classes
  within3%; worst noise best PSNR -0.0328dB, fixed400 VMAF -0.1861.
  Together with TRAIN +0.257%/+0.288% and -3.26% GOP instructions, this is
  an explicit speed-quality option, not a strict noise-guard pass. Native
  CPU timing is complete: bodycam22.254→20.951ms (-5.86%), crowd24.025→
  22.840ms (-4.93%), bitrate changes below0.3%, five paired300-frame runs.
  Available as `--preset hevc-fast`. Evidence: `native-hevc-sao-row2-timing.json`
  and `cdef-agent/hevc-sao-val-summary.json`. Defaults remain row1.

- Current AV1 ARM cycle profile is in external `av1-current-native-cycles/`:
  inverse64/32 consume9.50%/8.62% of bodycam CPU. Root private d557d53
  skips all-zero first-pass coefficient row groups; native saves1.45%/.37%,
  but it is superseded by integrated37f24a9 EOB-dispatched sparse kernels:
  native CPU -6.53%/-2.98%, host GOP instructions -0.91%, exact streams.
  Full scalar oracle, boundary/extreme tests, ARM263400 checkasm cases,
  and18 host/WASM stream+recon pairs pass. Evidence:
  `native-av1-sparse-inverse-timing.json`, `av1-sparse-inverse-native-protocol.json`.
  Next experiment: transform-domain luma RD rejection before inverse, following
  pinned SVT product_coding_loop.c5514/6421. Ours currently reconstructs before
  discarding some residuals. New decision will be optional and empirically tuned.
- Native balanced H264 same-QP timing saves2.97%/7.83% bodycam/crowd CPU,
  but rates rise303.90→354.64 and845.40→922.79kbps. Five paired300-frame
  gated runs; do not describe these as matched-rate/quality speed gains.
  Evidence: `native-h264-balanced-timing.json`. The QP+1 candidate comparison
  is complete: bodycam7.587→7.200ms (-5.10%) at303.90→320.29kbps;
  crowd11.763→10.629ms (-9.64%) at845.40→792.84kbps. These are nearby-rate,
  not matched-quality comparisons. Evidence: `native-h264-balanced-near-rate.json`.
  Bodycam is now about1.068x measured OpenH264 CPU (6.742ms at318.84kbps).
  Private AV1 zero-row experiment includes deterministic sparse-group checks
  in6a344d8; source/archive manifest `av1-inverse-zero-protocol.json`.

- H264 joint search `h264-joint-skip-v1` is active:64 planned trials,
  15 interacting thresholds,12 explicit seeds,4 workers, all21 TRAIN clips.
  Frozen binary/source d1ae2fd and evaluator46f3375; manifests and logs in
  external `work/overnight/h264-joint-skip/`. SQLite WAL/60s timeout and
  serialized acquisition are built into the evaluator;40 tests+11 subtests pass.
  The initial4-clip combination screen shows why joint tuning is necessary:
  balanced+1.5 residual thresholds saves17.14% GOP instructions, but natural
  PSNR BD becomes+2.07%/+6.30% versus defaults; VMAF-NEG -3.31%/+3.49%.
  Do not promote that combination from its speed result alone. Evidence:
  `h264-balanced-skip/{result,summary}.json`. Current built-in balanced preset
  matches its original candidate in15 gated stream pairs; CLI/DSP tests/lint pass.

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
- Motion walk integrated (`47535d2`, previous-winner cache `384157c`):
  full TRAIN -0.559% PSNR/-1.453% VMAF; supported VAL -1.620%/-1.305%,
  every natural class improves and noise results are identical. Optional
  `presets/candidates/av1-motion-walk.toml`; host cost +4.39% before the
  exact cache's -0.22%. Host/ARM/WASM walk+CfL streams match and pass gates.
- Exact AV1 mode-cost cache `a19eb1c`, HEVC DC inverse `6b3a280`, and
  frame quantizer cache `6f0dbe2` integrated. Full ARM workspace tests/lint
  pass. H264 frame-weight cache native parity also passes.
- HEVC intermediate-column zero bounds (`2873f1a`, `01be5b0`, `fa0c71f`)
  integrated into coordinator branch; host P instructions cumulatively
  -9.33% bodycam/-5.87% crowd versus original profile, including DC/cache.
  Natural/synthetic streams remain exact and decoder-gated. Integrated
  host/ARM DSP+HEVC tests and ARM workspace lint pass. Five native pairs
  versus a19eb1c: bodycam25.0505→24.2464ms (-3.21%), crowd26.5621→25.8837ms
  (-2.55%), identical streams/gates; native-hevc-bound-timing.json.
- Separate NEON narrow32 candidate saves native CPU0.800% bodycam/0.784%
  crowd versus `a19eb1c`, five paired300f, exact streams/gates. Not yet
  combined with bounded transform path. Evidence: native-hevc-narrow-timing.json.
- Tunable AV1 pre-transform skip controls integrated as optional/default-off
  `8102952`; agent explores energy/score/RD thresholds. HEVC column threshold
  scaling is separately optional/private. At scale2, host P instructions
  -13.33% bodycam/-7.39% crowd versus exact-bound baseline, but natural PSNR
  BD+13.20%/+10.59% and VMAF+5.67%/+3.37%. Scale1.25 is a milder tradeoff:
  instructions-5.00%/-1.08%, PSNR+2.01%/+1.19%, VMAF-.28%/-.74%.
  Evidence: hevc-speed-agent/scale-screen/tradeoffs.json.
  User explicitly requests approximate heuristics and eventual joint search:
  optimize measured speed/PSNR/VMAF tradeoffs, not only exact equivalence.
- Fresh descriptive five-natural-clip150f comparison complete, all clips
  reliable for both metrics, actual source/2 caps and conformance enforced.
  Default frozen5154b1c versus SVT M12: AV1 +9.735% PSNR/+2.708% VMAF;
  HEVC +3.771%/+12.338%. H264 versus OpenH264 -11.363%/-22.072%.
  Evidence: reference-refresh/report-coverage.json; this is not full VAL.
- Fresh native reference timings: AV1 bodycam/crowd22.018/24.896ms versus
  SVT M12 9.063/13.088ms; H2647.700/12.381ms versus OpenH2646.742/8.658ms.
  HEVC matched-rate bodycam25.841ms versus M12 9.074ms (2.85x); crowd
  26.672 versus12.999ms (2.05x), preceding new HEVC optimizations.
  Five paired300f runs, pinned core, standard decoder gates. Neither speed
  target is met. Actual ARM cycle profile: bodycam forward32 16.61%, SAO
  statistics10.77%, subpixel variance64+32 11.82%. Native subpixel dot-product
  kernel is integrated as98555c4. ARM tests/lint and262200 checkasm pass.
  Versus a19eb1c, native CPU: HEVC -5.91% bodycam/-5.66% crowd; AV1
  -7.02%/-6.28%. Five paired300f runs per case, exact streams and decoder
  gates; native-subpel-neon-timing.json. Combined bound+narrow+kernel timing
  remains pending; do not multiply independent gains into a measured total.
- Root RD stage-model variants failed short screens; no code promoted.
- Tunable SAO sampling integrated (`0969f8a`, `a41ca14`), default rowstep1.
  Rowstep2 host GOP instructions-3.26%; four-TRAIN natural PSNR BD+.087%/
  +.393%, VMAF-.013%/-.017%, small explicit noise tradeoffs. Full21TRAIN
  running under sao-train/. Kernel implementation preserves the earlier
  sampling output:15 gated pairs, scalar/SIMD edge tests, x86/ARM/WASM lint.
- Adaptive/cached/strong CDEF controls integrated `d660d76`, defaults retained.
  Full21TRAIN strong operating point: -2.249% PSNR/-1.408% VMAF versus
  original baseline, every natural class improves; all six noise curves
  exactly match earlier local CDEF, retaining its one tiny TRAIN loss.
  Host cost+.290%; supported VAL fails: overall PSNR-.695%/VMAF+.612%,
  static class+6.754%/+4.349%. Noise curves remain exactly accepted.
  The prior local preset is better on VAL at similar cost; stronger setting
  is not promoted.72 candidate streams gated. Enabled combined host/WASM
  integration checks are running; ARM checks pending.
- Joint AV1 and HEVC32-trial studies are now active, four workers each,
  all21TRAIN and no TEST. Framework49bf89c adds bounded/categorical domains
  and explicit noise-report mode; original strict guards remain available.
  AV1 frozen8102952: motion-agent/joint-search-run.json. HEVC frozenfbc92ef:
  hevc-speed-agent/joint-study/run.json. Both record binary/domain/seed hashes
  and pause new measurement jobs at host load24. Agents supervise live jobs.
  These replace neither the retired study nor its frozen binaries.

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

Finish native bound/subpixel measurements, integrate measured winners, and
refresh the clean shared mirror. Agents own tunable AV1 pre-TX, HEVC bound
scaling, and cheaper/noise-adaptive CDEF. Initial TRAIN screens establish
ranges for the active joint speed/quality searches; retain all tradeoff measurements.
Use held-out VAL for selected configurations and keep TEST sealed.
