# Overnight handoff — 2026-11-08

## Current checkpoint

Accepted code uses AV1 Fast seed .1 and HEVC Fast seed .05. The browser is
feefca5, serving the accepted presets at http://localhost:8765/. The latest
accepted five-class native comparison is d912cfc: AV1/SVT CPU ratio 1.09045,
HEVC/SVT 1.15273, three balanced rounds with rates within 10%. These are
nearby-rate comparisons, not matched quality. See STATUS.md and
`work/av1-post-demo-speed/current-fast-reference-native/`.

The frozen joint AV1 CDEF candidate (986df16, seed .1, UV blend1 and existing
strong-luma policy) completed all 90 TRAIN points: 83 fresh, seven pilot reuses.
Independent root audit verifies packets, all decoder gates, clean noise references
and every fresh V1 frame. Mean incremental PSNR/V1 BD-rate is −0.356%/−3.525%;
all V1 class means improve. Worst fixed noise loss is 0.613 V1 points. Native
three-pair changes: bodycam −5.83%, pan −7.73%, lowlight +0.41%, noise +2.61% CPU.
The unchanged candidate is selected for held-out validation, not yet adopted.

Active ownership:

- Motion owns 12-clip/68-point held-out validation, PID268576, session52193,
  `work/av1-post-demo-speed/cdef-joint-seed010-val12/`. The scope now has 16 GiB
  memory, CPU3 and no swap; its resource-only addendum preserves the frozen
  measurement protocol. Frames are 300/240/250 as in the existing VAL baseline.
- Cdef owns the live 15-source native comparison, PID1274819/session78067,
  `work/overnight/cdef-agent/av1-cdef-joint-native15/`. One balanced round first,
  then only predeclared outliers. Homes432 is visible but outside the 10% rate
  window and excluded from the 14-common-matched headline.
- Cfl owns HEVC bias1000 assessment. Decoder-only traces found excessive small
  CUs; changing the existing parent-cost bias saves 1.06% lowlight / 3.00% MEVA
  native CPU despite more transform work. Two full curves are next, reusing
  existing points. Evidence `work/overnight/hevc-structure-stats/`.
- Root prepared isolated CDEF integration in worktree `av1-cdef-joint-integration`:
  61 AV1 tests, host/ARM/WASM lint and seven 150-frame packet/recon checks pass.
  Its provisional preset edits are private, awaiting VAL and broader CPU results.

Rejected HEVC ordered fractional caps: .2/cap1 costs +8.58% V1 BD-rate across
15 TRAIN natural clips; .1/cap1 and .05/cap1 still cost +9.50%/+4.97% across the
four worst clips. A bilinear proxy oracle offers too little saving after its own
cost. These remain private; no production knob was added. Root's key-step200
pilot also failed to produce useful sequence gains. Planner bias descriptions
were corrected in 9ffd7b2; numerical defaults and logic are unchanged.

The joint pilot's initial noisy-reference score is quarantined. A clean-reference
rescore of its certified retained packet fixed it before TRAIN reuse. The TRAIN
completion file's copied fresh-count typo (85 instead of 83) was corrected with
an explicit reporting-only addendum; measurements and summary were unchanged.

## Historical checkpoints (superseded by the current checkpoint above)

AV1 Fast now enables reconstructed integer probes gated at .0094 lambda.
Completed21 TRAIN/12 VAL: incremental PSNR/V1 BD−1.700%/−1.948% TRAIN,
−1.989%/−1.077% VAL. Airport V1+6.470% is a disclosed regression; native CPU
−.767%body/−1.362%crowd/+2.170%static. All68 fresh VAL points conform.
Updated VAL versus SVT PSNR+11.545%/V1−2.377%; not uniform parity.
See [AV1 Fast handoff](av1-fast.md). Browser build pending.

Root worktree: `/home/mark/nanocodec-data/worktrees/overnight`, branch `overnight`.
Shared checkout is a clean mirror, updated with external `mirror.py`.
Evidence/scripts below are relative to `/home/mark/nanocodec-data/work/overnight/`.
Earlier checkpoints remain in git; this file describes current work.

## Latest completed integration and active work

Main3677c33 adopts both AV1Fast+.0094 probes and HEVCFast+.05 subpel gate
after completed TRAIN/VAL (68/70 fresh held-out points). Updated Fast VAL
versus SVT M12: AV1 PSNR+11.545%/V1−2.377% (airport remains a large loss);
HEVC−4.252%/−10.694%. Full disclosures are in the codec handoffs.
Five-class native150f/three-round nearby-rate CPU/SVT geometric means:
AV1 1.1355×, HEVC1.1580×; all actual rates within10%, certified timed hashes.
Browser4e06a4e built and served at8765;8 CPU-only WASM/native/own/two-standard
CQP+CBR checks pass; HTTP assets match. Evidence `fast-presets-browser/`.

Next work: cfl implements empirical quarter-stage refinement gate after a
decision-neutral TRAIN oracle; motion investigates exact CDEF sampled-row
search work reduction; cdef compares adopted AV1 TRAIN bodycam stream stats
to SVT. Native is free after broad CPU and factorial timings; coordinate leases.
Root's15point TRAIN gate factorial completed in~90s using3worker fixed-grid API.
More aggressive gates save2.7–5.4% native CPU on two clips with V1 costs;
keep experimental pending comparison with quarter-stage gate, not a promotion.

## Current continuation checkpoint

Coordinator `2a1477d` promotes noise-aware chroma defaults−24/scale2 after
completed original21 TRAIN and supported12 VAL. Natural TRAIN PSNR/V1 BD
−7.7726%/−6.2779%; VAL−7.1333%/−11.3107%, V1median−7.0937% (flat static
outlier inflates the mean). Airport PSNR+3.2893% is disclosed. See [av1.md](av1.md)
for metric reuse counts, conformance, current native cost (neutral), and completed
CLI/WASM integration. Historical fast preset chroma0/0 is explicitly pinned.
Browser `ebf73d9` is built/served with new default/fast settings and pause/30s GOP.

Integrated `89389ec` exposes validated `av1-fast` in CLI and browser. Full21
TRAIN versus olddefault PSNR/V1 BD−3.6171%/−6.6447%; supported12 VAL versus
CURRENT adaptive default +5.310%/+3.447%. This explicit speed/quality tradeoff
saves13.421% bodycam/16.667% crowd native720p CPU in three150frame pairs.
All warmup/timed streams match certified host curves, fresh own decode exact.
Integrated CLI150f body/crowd stream parity and CPU-only WASM/native/standard
checks pass; HTTP WASM equals the tested module. See [av1-fast.md](av1-fast.md).
Evidence `av1-fast-integration/` and `cdef-agent/av1-fast-native-720/`.

Integrated `03ee2c6` guards byte-wide NEON HEVC SAO statistics to profitable
widths. Native40DSP tests and encoder certificates pass; CPU−.469% bodycam,
crowd neutral. The initial unguarded kernel regressed and remains rejected.
See [dsp.md](dsp.md) and `sao-neon16/wide/`.

The two-clip AV1 comparison before the variance kernel is complete: default CPU/SVT
1.2983×body/1.4459×crowd, current fast1.1254×/1.2070×, rates within4.47%.
Three balanced150frame rounds, all timed hashes certified, two standard
reference decoders pass. Nearby-rate, not matched-quality or broad parity.
See [av1-fast.md](av1-fast.md) and `cdef-agent/av1-current-svt-native/`.

Integer reconstructed-reference candidate is integrated OPTIONAL/OFF through
6a31a31 (bounds fix plus exact zero-variance exit). Full21 TRAIN is complete:
natural PSNR/V1 BD−1.2261%/−1.6524%, all class means improve; small per-clip and
noise tradeoffs remain. Native CPU+.978%body/+3.154%crowd/+4.096%static;
all stream/reconstruction/own checks exact.27encoder+10CLI tests and host/ARM/
WASM strict checks pass. Held-out67points prepared but unlaunched. Integrated1176c9b adds `decision.codec_fullpel_probe_min_lambdas`, default0,
so existing unrestricted probes and disabled defaults remain unchanged.
Integrated28encoder tests and strict host/ARM/WASM lint pass. Motion evaluates
one TRAIN-only minimum seed-variance threshold to reduce probe cost.

Rate-cost multiplier4 is rejected globally: body CPU+1.073% with V1BD+2.497%;
crowd/static save1.869%/1.201% CPU, too weak to justify the global tradeoff.
Cfl's fresh caller profile rules out ranking-MC fusion as a useful target;
ordinary variance accounts for8.62%static CPU. Adopted `b241a80` uses exact
16-byte UDOT for whole-pel widths16/32/64: AV1 Fast CPU−3.625%body/−3.032%crowd/
−3.110%static in three paired150f runs, all nine pairs faster and bytes identical.
Native41DSP tests pass; host34tests and strict host/ARM/WASM checks pass.
See [dsp.md](dsp.md), evidence `ordinary-variance-dotprod/`.
Current HEVC reference comparison on this new binary is complete: Default
CPU/SVT1.2684×body/1.2789×crowd; Fast1.2061×/1.2209×, rates within6.61%.
All4HEVC warmups pass ffmpeg/HM/own/recon;18timed hashes match. Nearby-rate,
not matched-quality or broad parity. See [hevc.md](hevc.md), evidence
`cdef-agent/hevc-current-svt-native/`. Jetson passed directly to motion's
same-binary baseline/unrestricted/.0094 probe timing, now complete. Cdef has
the next lease for one current HEVC profile; old profiles predate adopted skips.
Motion's single .0094 seed-variance gate pilot is TRAIN-only: the saved oracle
predicts90.155% of omitted RD gain retained while skipping56.022% probe area.
That is a work estimate, not measured encoder speed or compression.
The three150f gated quality pilots pass own/two-standard/reconstruction checks.
Matched-rate PSNR/V1 deltas versus adopted adaptive default: body+.0930dB/
+1.7466points, crowd+.0417/+.8088, static+.0222/+.2290 (interpolation without
extrapolation, not BD-rate). Nine short host instruction profiles completed;
Native1176c9b with the adopted variance kernel completed three balanced150f
rounds: gated CPU−1.4984%body/−.1361%crowd/+1.1855%static versus adaptive0,
and−.4191%/−.9983%/−.7826% versus unrestricted probes. All9warmups match
host packet/reconstruction certificates and fresh own decode;27timed hashes
match. Fast interaction is complete: matched-rate PSNR/V1 gains body+.12946dB/
+2.10859points, crowd+.01247/+1.07181, static+.01106/+.14557. Native same1176
CPU−.7672%body/−1.3620%crowd/+2.1700%static, all18timed hashes and6warmup
certificates pass. Evidence `work/av1-post-demo-speed/recon-integer-fast/`.
Full21 TRAIN Fast+.0094 is complete:90 legal/gated points,3 pilot reuses and
87 fresh points. Mean PSNR/V1 BD−1.7001%/−1.9482% versus Fast; all5classmeans
improve both. Worst naturalV1 regression+1.2790%; worstnoise best/fixedV1
−.23342/−.27149points, PSNR−.05745/−.05716dB. Root independently audited all
point hashes/identities/caps/gates and87 fresh all-frame score arrays.
Unchanged candidate is now on12-clip held-out VAL,68freshpoints: PID181108,
session65970, root0,2 CPU2/12GiB. Evidence `recon-integer-fast-fulltrain/`
and `recon-integer-fast-val/` under `work/av1-post-demo-speed/`. No promotion.
Motion now investigates a separate TRAIN-only refinement-seed experiment;
it must not alter frozen candidates or inspect held-out outcomes.
Evidence `work/av1-post-demo-speed/recon-integer-gated/screen.json`.
Cfl's observational forward32/64 diagnostic found many zero/DC-only outputs.
A centered post-column AC shortcut is being implemented with explicit handling
of row>0 horizontal DC (also 2D AC). Fixed1.25 is an empirical candidate,
not an exact bound; default0/off, inter luma and chroma, tests include vertical
texture and exact rounded DC. All-plane1.25 regresses host CPU after fixing a missed inline annotation
(fbfc277): +3.41%body/+4.25%static, so it is not adopted. Chroma32-only69ab763
has provisional host one-pair savings4.39%/1.40%, matched-rate V1 costs.2405/
.2558points and PSNR costs.02681/.00220dB, all decoder gates pass. Native
same-binary timing is complete: body−.1385%/static−.1154% CPU, mixed pair
signs, effectively neutral. This does not justify the quality cost;69ab763 is
rejected and remains private. Native43DSP tests and all timed/gated hashes pass.
No WASM/preset promotion for that rejected shortcut.
Integrated0c261f7 instead installs exact guarded eight-lane NEON AV1 rows,
without an encoder setting/API. Frozen91 paired Fast CPU−.869%body/−.744%crowd/
−1.619%static, all9pairs faster with identical packets/reconstruction. Production
native43DSP tests and strict host/ARM/WASM checks pass. The stateless interval
proof and fused L1 guard preserve wide fallback. See [dsp.md](dsp.md), evidence
`av1-narrow-rows/`. Production cleanup was not separately retimed.
Evidence `ordinary-variance-dotprod/` and `av1-transform-zero-diagnostic/`.
Root's current HEVC Fast+TU16 two-point pilot exposes body−.4055dB/−1.8683V1
and crowd−.0952dB/−.3446V1 at matched rates, with all decoder gates. Historical
TU16 fullTRAIN used VMAF-NEG, not V1. Cdef's Fast seed.05 interaction is nearly
quality-neutral. Same-binary native timing is complete: Fast+seed.05 saves6.9407%body/
8.7295%crowd CPU; Fast+TU16 saves11.6265%/4.7873%. All6warmups match host
stream/reconstruction certificates plus fresh own;18 timed hashes match.
Fast+seed.05 full21TRAIN is running at84fixedpoints (1pilot reuse/83fresh),
PID170554/session32597, cdef6,8 CPU2/12GiB. All15natural curves complete:
PSNR+.8356%/V1+1.0111% BD cost versus Fast, everyV1classmean between+.5781%
and+1.4695%; worstclipMEVA+3.9384%. All84points now complete,83fresh+1exactreuse, no errors/cap violations.
Worst fixed noise PSNR−.04031dB/V1−1.18087points (pan-low200 V1); best-quality
noise has no material loss. This is a disclosed speed/quality tradeoff, not a
no-loss pass. Unchanged.05 held-out VAL is live with70freshpoints:
PID186022/session65354, cdef6,8 CPU2/12GiB,
`cdef-agent/hevc-fast-seed005-val12/`. No promotion yet. Evidence `cdef-agent/hevc-fast-seed005-train21/`.
See [hevc.md](hevc.md) for evidence and scope.
Host experiments remain capped; coordinate exclusive Jetson use.

Harness `1a69d10` adds opt-in `fixed_grid=True` to prevent implicit per-point
QP expansion;44 targeted tests pass. Existing frozen runners are unchanged.
Do not restart historical controllers below; verify process state first.

Seven reboot-corrupted empty Git objects were reconstructed and restored with
exact original object hashes; refs and working files were unchanged by repair.
Both full fsck variants passed. Evidence `git-object-recovery/`. Recovered
metadata documentation was then normally cherry-picked as `dc98c11`.

## Latest completed measurements

Broad frozen081caa7 quality evaluation is complete:28 independent sources plus
4 paired1080 variants,128curves,726V1points,zeroerrors,37sourcecapexclusions.
All28primary and4paired comparisons have reliable PSNR/V1 overlap. OneSVT
MEVAadmin interiorQP30 supplemented a3point calibration curve; same frozen
fingerprint/gates, no recalibration. Evidence `broad-evaluation/quality-report.json`
and `supplement-admin-plan.json`; all broad/supplement controllers terminal.

| vs SVT M12 RTC,28 independent sources | PSNR BD-rate | VMAF v1 BD-rate |
| --- | ---: | ---: |
| HEVC default | -2.261% | -7.336% |
| AV1 default | +13.733% | +6.941% |
| AV1 joint-fast | +18.316% | +6.890% |

Paired1080 results stay separate: HEVC-5.752/-9.545%,AV1default+3.214/+3.472%,
jointfast+6.946/+1.207%PSNR/V1. These are compression results, notCPUparity.
AV1 main primaryV1weaknesses:pan+13.51%,lowlight+10.29%,crowd+9.97%.

CombinedHEVCcontrol2/SAOrow4/packed16+32 completed retainedV1compact11TRAIN:
5naturalPSNRBD+0.5733%,V1+0.7025%; V1classesbody-0.223,crowd+1.180,
lowlight+1.547,pan+0.375,static+0.634%. All6noise fixedtargets covered;
worstbestPSNR-0.08020dB/V1-0.26266, worstfixedPSNR-0.000419/V1-0.24880.
Native3pairs CPU-12.706%body/-8.970%crowd; hostinstructions-7.868%.
This is a disclosed tradeoff, notno-lossorselectedoptimum. Evidence
`hevc-packed-prezero-agent/fractional-search/shortlist-v1/control0-comparison.json`.
ControlV1PID3291203 terminal. Cfl prepares missing10TRAIN-only expansion;
root will execute2workers, reuseexisting11curves andcompatiblebaselines.
ContinuousstudyPID3245095 remainslive,24plannedtrials; noVALyet.

Lowlightcausalaudit:10.82%blockarea rejected beneficial refinements due existing
10%movementbias,2.87%searchpathmisses,1.53%actualbilinear/exactrankreversal.
Cdef now screens EXISTINGfloat decision.subpel_move_bias and_nonzero at
1.00/1.03/1.06, default1.10unchanged; no blanketexactfiltersearch.
Motion scopedNEARranking optionaldabb95c saves0.717/1.703%instructions;
49AV1+15encoder tests andhost/ARM/WASMlintpass. Compact6qualitypilotactive,
no native/promotion. Integer-tail policy remainsarchived due staticregression.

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

## Current checkpoint: broader evaluation and HEVC defaults

The user requests broader quality and especially CPU coverage from /mldata/video
(actual singular directory) and /mldata/tracking_original. CDEF agent inventories
new independent sources using the existing2617-file inventory, excluding existing
clip/source/duplicate families. Freeze a coverage-based selection before measuring
encoders; do not select clips by observed wins. Existing TEST remains sealed.
The two-clip native timings remain narrow evidence, not suite-wide CPU claims.

HEVC defaults promoted to selector0.5 + SAO row2 after completed supported12 VAL:
vs prior default PSNR BD-0.562%, V1 BD-1.648%; vs SVT-6.421%/-12.253%.
Bodycam V1 BD+2.341% vs prior default and high-noise400kbps-0.246 V1 points
are accepted disclosed tradeoffs. Native paired CPU-17.53%/-12.82% body/crowd.
Historical better/p55/p67/p69/p85 presets explicitly pin old0/1 policy;
selector-only preset pins row1. Joint-fast remains an explicit newdefault copy.
Workspace tests, strict host/ARM/WASM lint and release build passed. Twelve
synthetic cases (QP0/28/51,72x80/128x128,6frames/repeated keys) passed HM/ffmpeg
reconstruction checks; new defaults match the frozen measured .5/2 binary,
and explicit0/1 reproduces legacy output. Evidence: hevc-default-gates/ and
hevc-default-{tests,lint,arm,wasm,build}.log.

AV1 UV energy caps0.25/1/4 completed all7 compact TRAIN curves with exactly
identical reported quality/rates to unguarded joint. No gain established;
do not widen this sweep without a cheap decision-hit/threshold diagnostic.
AV1 detail recovery full21TRAIN V1 BD-1.180%, PSNR+1.392%; native cost vs
pureproxy+0.955%/+2.715%. Frozen old-cohort VAL already started; let it finish.
HEVC exact prediction-cache f90c91c integrated as1214d91. Native controller
PID1150870 completed/released: explicit .5+row2 CPU18.260→17.916ms body,
20.827→20.710ms crowd (-1.885%/-0.565%), five alternating pairs, exact outputs.
Evidence: hevc-prediction-cache-agent/native/{state,timing-joint}.json. Root
workspace tests, host/ARM/WASM lint and12 synthetic frozen-reference parity
gates passed; release built. Broader evaluation has next native priority.
Root broad-evaluation/quality.py prepared using existing gated Sweep; frozen
code/presets at081caa7 and compiled cache-enabled binary are in frozen/.
calibrate.py independently prepares full-sequence CPU quantizers at scaled
200/400/800kbps, with10% matching tolerance and explicit cap/mismatch statuses.
It uses existing decoder-gated rate probes, two workers and per-curve checkpoints;
clip-first scheduling permits native timing before the entire cohort finishes.
extract.py wraps the existing hash/scene-cut checked extractor with two workers.
First tranche13 source/events,17variants (four720/1080 pairs) extracted and
scene-cut checked. Includes10–15fps,60fps,portrait,aerial,crowds and lowlight.
Immutable clipset-first-tranche.json; metadata aerial→drone addendum preserves
the existing harness schema. Frozen tools/anchors/versions.env was added before
encoding after a startup dependency check. No pixels or selection changed.
Root calibration session93717/PID3046745 is live with two workers, class-roundrobin
order; first bodycam,lowlight,crowd checkpoints completed. Root owns Jetson:
native resumed session43419/PID1153255 timings live, native build081caa7 SHA
4ddbadb089a9398a5276393d18fb35de89f99794c45ddb4f3c60e05fc1fcc679.
Raw first17 transfer complete. Local native.py with once-per-batch quiet waiting is uploaded; previous runner
was stopped asleep between completed cases and resumed without losing results.
Sync new calibration JSONs and resume per-target checkpoints; never overlap jobs.
First bodycam10fps/~80kbps CPU ratios vsSVT: HEVC1.484,AV1default1.571,
AV1fast1.292; rates within3%,five rounds/gates. This is one operating point.
Evidence: broad-evaluation/native-first/,speed-summary.json. report-speed.py
keeps bitrate and resolution strata separate, weights sources equally and
excludes>10%rate mismatches from aggregates. All broad results still partial.
Final28source/32variant selection is frozen,13sourcegroups,10–60fps. CDEF agent
is extracting final manifest (reusing first17 hashes), then full32 quality on its
slot. Root retains CPU work. Recovery VAL complete: vsdefault+2.318%PSNR/
+0.165%V1; body V1+7.752%, so remains experimental. Noise V1 best/fixed all
improve; only noise PSNR loss is0.0048dB at low200kbps.

Shared speed harness now decodes each warm-up once and certifies every timed
and perf output by its full stream hash, including reference encoders. This
avoids repeated decoding of identical outputs outside the timed region. Ten
speed tests pass, including changed reference/timed/perf outputs, failed
decoders and actual-rate caps. Existing native run still uses old harness;
apply the new helper only after its terminal boundary and record protocol.

## Latest execution checkpoint (supersedes older job notes below)

User requires checking necessity and a cheaper equivalent before every new work
item. Reuse existing evidence/artifacts; quick fixed-QP paired timing precedes
larger validation. No duplicate calibration/quality sweeps for exact changes.

Latest steering: user asks why the HEVC threshold is not fractional/search-tuned.
It already accepts floats; coarse1/1.5/2/3 probes only established viability.
Do not freeze2 as an optimum. Sole continuous joint study is now LIVE:
`hevc-packed-prezero-agent/fractional-search/`, PID3245095/session74196,
`hevc-fractional-screen-001`,24 initial TPE trials/two workers on18–23.
Domain: pre-transform scale float[1,4], SAO rows{2,4}, packed16/32 each{0,1};
TU.5 and post-column scale1 fixed. First queued fractional control is2.25.
Frozen combined75bab7a binary SHA9ffc40799c549a061c7003d344a63054aec2206efc4a8038c3b41b8f4c97fc84.
Root supervises the EXISTING controller; no second launch was made. Its anchor
runs two clips concurrently, then two trial workers. Reuse frozen legal QP grids,
150frames/GOP10s, five natural TRAIN classes plus all six clean-reference noises.
PSNR/native raw MS-SSIM/GOP300 instructions are explicitly SCREENING objectives,
not VMAF/native CPU. Retain compressed streams and hash manifests for later
full-frame pinned V1 rescoring of a diverse shortlist, then native and fixed VAL.
No default-anchor duplicate. No preset/default promotion from surrogate scores.

Tuner extension9eaae88 integrated as78481e6;86tests+13subtests and real MS-SSIM
smoke pass. New profile/subset/grid/checkpoint/retained-stream options preserve
V1 defaults and separate identities/labels. Root reviewed cache clean-reference,
metric/tool/source identity. CDEF agent prepares retained-stream V1 rescoring;
never change the live frozen harness. Runtime metadata's copied historical
'resume/native-bool-fix' wording was corrected by addendum: this is a FIRST
launch, with no such incident. Active files and measurements were not changed.

Prezero2 corrected encode-only native evidence: two alternating150f TRAIN pairs,
body17.89297→17.27311ms(-3.464%), crowd21.62727→20.75059ms(-4.054%). Earlier
encode+recon samples are labelled separately and EXCLUDED from those numbers.
Scale3's two-point quality check loses1.121/.785V1points for4.99%/1.71% lower
rate; not a matched-rate result and not grounds to exclude fractional[3,4].
Cfl owns next combined native control (packed both/prezero2/SAO4), no optimized
setting claim, one pair first. No native source/measurement overlap permitted.

AV1 near_count1 remains optional/private: three native pairs save0.968% body,
3.778% crowd, all pairs positive; compact TRAIN PSNR BD+0.558%, V1+1.607%,
worst fixed noise V1-0.0366. Same binary, no build, no repeated preflight gates.
Defaults unchanged. Evidence motion-agent/av1-near-count/. Native slot released.

Integrated46680e1 as9c84742: remove five AV1 uncoded coefficient clears.
EOB-zero consumers ignore levels, and next forward overwrites its coded area.
47 AV1 tests, host/ARM/WASM strict lint and four natural byte/recon parity cases
passed. Reused agent validation: its2124225 base has identical Rust/build files
to coordinator's pre-integration tree. Native three-pair joint-fast medians:
body13.45705→13.38099ms (-0.565%); crowd17.82342→17.80302ms (-0.114%, noisy).
Host instructions fall4.676%/2.040%, not a native CPU claim. Evidence:
motion-agent/av1-lazy-coeff-clear/{result.json,native/}. Quality unchanged.

Integratedcbeb8c0 asa356aa8: reuse quantizer nonzero count for zero/DC-only EOB.
47 tests, strict host/ARM/WASM lint and four real stream/reconstruction parity
cases pass; agent's base matches coordinator Rust/build files, so reuse those
checks. Three paired native medians: body13.36363→13.33827ms (-0.190%, noisy),
crowd17.81672→17.57721ms (-1.344%, all pairs positive). Joint host instructions
-3.139%/-5.894%; default-4.920%/-7.932%. Native confirming pairs reuse saved
preflight gates/hashes, without historical-load waiting. Evidence:
motion-agent/av1-quant-count/{result.json,native/three-pairs.json}.

Integrated sparse AV1 EOB eb039eb/72744a6 asb19f0d1/bb7439b: forward scan
stops after the quantizer's count of nonzeros for counts<=8; dense blocks keep
reverse scan. Exact output, no quality decision. Named cutoff follow-up is
semantically identical to the measured build. Native three pairs save1.790%
bodycam/.923% crowd, all pairs positive. Host instructions-2.102%/-3.159%.
47 integrated tests, agent three-target lint and two60f exact gates pass.
Evidence motion-agent/av1-sparse-eob/{result.json,native/three-pairs.json}.
The intervening entropy-context saturation experiment was rejected cheaply:
P-frame branch cost erased its keyframe savings; no native/quality sweep.

Packed HEVC9068368 remains private: three native pairs confirm body-3.278%,
crowd-1.699% CPU. Full21 TRAIN complete:15 natural mean+0.0483%PSNR/+0.0998%V1
BD, worst V1 class+0.4684%, worst individual+1.617%. Six noise clips cover
fixed200/400: worst PSNR-0.01405dB(high crowd200), V1-0.55004(low crowd200);
worst best-quality losses-0.00464dB/-0.13473V1. No errors/cap/coverage gaps.
VAL is deliberately held while choosing a combined fast candidate with pre-L1
skipping and existing SAOrow4; no separate extra threshold grid. Cfl prepares
combined source onb03bb5b, preserving defaults, before one compact joint pilot.
Evidence hevc-row-narrow-agent/{native/three-pairs.json,full-train/summary.json}.

Integrated root exact fused HEVC residual/SAD581f4a0 asbb8cfde. Avoids
rereading residuals for the existing exact zero bound. Host GOP300 instructions
-2.625%/-2.396%, identical1/13-frame hashes against saved gated baseline.
Three paired native medians body17.82992→17.69803ms (-0.740%), crowd
20.64703→20.46762ms (-0.869%); all six pairs positive, byte-exact. DSP/HEVC
checks, integrated workspace tests, three-target lint, native NEON53720 and
WASM268600 checkasm cases pass. Motion agent reviewed accumulator bounds and
all dispatch specializations with no findings. No quality remeasurement needed.
Evidence hevc-residual-sad/{result.json,three-pairs.json,integrated-workspace.log}.
Native1159531/session7999 and repeat45101 completed. Roundabout broad screen
1160077/session7933 also finished: one actual round, explicitly provisional,
HEVC1.474×/AV1default1.371×/AV1fast1.020×SVT CPU, rates within3.3%.
Saved separately in broad-evaluation/native-screening; no pooled headline.
CDEF agent now owns native PID1161025, /work/hevc-prezero-agent/native.py.
Optional ec9e6d4 caches inter-only pre-L1 scale, default1 exact. Two legal150f
TRAIN points show scale1.5 byte-identical; scale2 near-identical rates and
V1+.183/+.271points. Host instructions1.5:-1.862/-1.452%;2:-3.525/-2.713%.
Native screen uses same150f/TRAIN/QP38/40/GOP10s, one round, host-gated stream
AND reconstruction hashes for warmups, matching timed hashes; no duplicate
native decodes. Do not relabel it as the usual300f quick comparison.

Broad CPU batch is stopped, preserving checkpoints. Additional traffic720 case
has five actual rounds: HEVC1.420×, AV1default1.476×, fast1.168× SVT CPU, rates
within4.4%. Runner requested one but shared helper enforced minimum5; corrected
JSON labels explicitly record this, and batch stopped after the completed case.
Seven sources now represented; report remains partial. Future screening runner
explicitly overrides the helper minimum and labels results provisional. Native
benchmark source remains081caa7; do not relabel old times as the latest build.

Duplicate host calibration3046745 and supplementary queue3072833 were stopped
and both tool handles terminated143. Existing per-curve rate checkpoints remain;
use matching points from the single broad quality sweep for further comparisons.
Do not restart calibrate.py or after-first-calibration.py. Retirement recorded
in broad-evaluation/calibration-retired.json. Broad timings are partial.

All32 clips extracted,28 independent sources plus four1080 pairs. Quality resume
PID3118579/session13831 uses four workers5–10, clip-first scheduling, exact
planned-QP completion and stored-point reuse. Startup verifies scratch module
SHA and7GiB eligibility. Corrected multi-slot scratch2124225 preserves the
four-lock/16GiB limit and pixels;39 scratch/profile/speed tests passed. Earlier
disk-spilling controller is terminated. Shared RAM allocator removed an avoidable
large-clip disk fallback; no model/preprocessing identity changed.

AV1 key-intra quantized shortlist a4afd86 is archived private/default-off.
First-key byte/SSE gains did not reliably transfer:12-point, three-natural TRAIN
sequence pilot averages-0.368%PSNR/+0.123%V1 BD. No wider sweep/promotion.
CDEF agent instead diagnoses HEVC pre-transform L1 threshold scaling on two
short TRAIN sequences, exact decisions unchanged, before choosing thresholds.
Motion agent now inspects the larger AV1 prediction/partition gap using saved
block comparisons; do not repeat the failed NEW-rate discount, confidence or
UV-energy settings. No new broad sweep is authorized by that diagnostic task.
Motion confidence variants remain private: their measured quality cost did not
justify adoption. No TEST use or tuning on the new broad diagnostic set.

## Integrated exact work and reference gap

Accepted default v7 timings (bodycam/crowd ms/frame): H2647.569/11.700,
HEVC22.207/24.065, AV1 18.806/22.109. Evidence
`native-integrated-v7-timing.json`, binary SHA
`15b5fa9e8f0189c49ad43d01de9e22ac1b42cf0f79a020c331ac54779546a4f0`.
Nearby-rate references: SVT9.07/~13.0, OpenH2646.74/8.66; not matched-quality
comparisons. Reference parity is not achieved. Prior HEVC default supported12 VAL
beats SVT on10-natural aggregate quality: PSNR BD-6.395%, V1 BD-11.442%,
XPSNR-14.342%; bodycam V1 class remains+5.385%. All10natural clips reliable.
`hevc-select-tu-agent/val-050/baseline-vs-svt.json`; different cohort/model
from legacy quick comparisons, not a claimed before/after quality improvement.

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
| proxy + walk + seed .05 | +2.678% | -0.747% | -17.51% / -11.99% | full21 TRAIN |
| proxy + walk + seed .05 + pre-TX70 | +5.117% | -0.751% | -23.48% / -16.74% | full21 TRAIN |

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
losses are modest. Full21 .25 TRAIN: natural -0.357%PSNR/-0.872%V1,
worst fixed noise -0.0567dB/-0.2726V1. Native .25 saves1.25%/4.52%.
Full21 .5 TRAIN completed: natural +0.104%PSNR/-1.199%V1; bodycam
+3.424%PSNR/+1.864%V1. All six noise best scores improve; worst fixed
noise -0.0941dB/-0.2411V1. Selector source integrated as298d373, default off.
Workspace tests, strict host/ARM/WASM+SIMD128 lint, formatting and nine
representative mixed-TU Q0/28/51 decoder/reconstruction/hash gates pass;
`hevc-select-integration/summary.json`. HEVC agent starts frozen.5 supported12
VAL with a fresh matching HEVC baseline; no tuning on VAL.
Keep explicit tradeoffs; do not claim full validation.

## Active jobs and next decisions

- Fixed pre-TX70 supported12 VAL completed: ten natural clips V1 BD+0.498%,
  PSNR+3.095%, XPSNR-Y+15.340% versus baseline. All V1 classes within+3%;
  noise fixed V1 deltas nonnegative, worst best PSNR -0.0094dB. This is a
  speed/quality tradeoff, not a no-loss default. Evidence
  `motion-agent/pretx-v1-val70/summary.json`. Motion agent now prototypes exact
  prediction-pixel/statistics reuse865aace (46AV1+13engine tests and lint pass),
  real-clip parity/cost complete and cache integrated; no additional VAL tuning.
- Optional transform-RD controls are integrated (6206bf2,5853850,b1a51f3,
  eac8bcc), disabled by default. Frozen combined settings are available in
  `presets/candidates/av1-joint-fast.toml`; not a validated default.
  Workspace tests, strict host/ARM/WASM lint, formatting, AVX2 and WASM
  263600-case checkasm pass. Twelve candidate/six baseline integration streams
  pass independent-decoder/reconstruction gates and frozen-build hash parity;
  `joint-main-integration-gates.json`. Integrated prediction-SSE reuse is exact.
- Full21 joint TRAIN completed, frozen source5d7c828/x86 SHA
  `e04ec2152a0c07426411cbba855d4472666d9b9d27a4d8ee318a07a64ee1b789`.
  `cdef-agent/joint-rd-seed-fulltrain-vmaf-v1-{curves,summary}.json`.
  Joint worst fixed noise: -0.1055dB/-0.6685V1; with preTX70:
  -0.1510dB/-1.0525V1. Both are explicit quality/speed tradeoffs.
  Cdef agent now measures MS-SSIM and occasional LPIPS on four TRAIN clips,
  baseline and both variants, same frozen QPs; no VAL tuning.
- Native combined timing completed: joint18.807→15.515ms bodycam and
  22.127→19.474ms crowd; with preTX70 18.780→14.369ms and22.131→18.426ms.
  Five paired runs, both decoder/reconstruction gates, every timed hash checked.
  `native-av1-joint-rd-seed[-pretx]-timing.json`; source330307e versus v7,
  including intervening exact kernels. Extra main SSE reuse is not retimed.
  Faster variant remains about1.58x/1.42x nearby-rate SVT CPU, not matched quality.
- Fresh native profiles completed for fast AV1, HEVC selector.5 and SVT M12:
  `current-candidates-native-cycles/`. AV1 body motion prediction consumes
  about27–28% of CPU; crowd CDEF about10%. HEVC SAO statistics consume11–13%,
  bounded16/32 transforms remain substantial. Native machine is free.
  `current-av1-mc-callers/` adds a gated DWARF caller profile. Motion agent
  prototypes reuse of exact winning prediction pixels/statistics; HEVC agent
  investigates certifying DC-only transforms without another spatial scan.
- Fresh SVT M12 supported12 VAL reference completed with identical full-frame
  V1 protocol, GOP10s/TL1 and source frame limits. Ten natural clips reliably
  compare: baseline/preTX70 versus SVT V1 BD+8.021%/+7.763%, PSNR
  +16.537%/+19.070%. `reference-val-v1/summary.json`, reports and comparison
  SQLite retain snapshots of both measurement DBs. XPSNR has only nine reliable
  clips; do not present it as full-cohort. Both drivers had a summary-only
  SweepSummary serialization error after saved measurements; report-only
  recovery did not re-encode. Root driver now serializes outcome.counts.
- Secondary four-TRAIN matched400kbps screen completed48points/all gates:
  joint MS-SSIM delta -0.00105, LPIPS -0.00117 (lower LPIPS better);
  adding preTX70 yields -0.00325/+0.00270. Bodycam/crowd lose detail while
  static/lowlight improve LPIPS. These are sampled-frame metrics, not CNN
  accuracy. Both combined variants completed supported12 VAL, cdef session5113
  `cdef-agent/joint-v1-val/`, reusing baseline and fresh SVT reference.
  All24candidate curves completed;136legalV1points, unchanged baseline digest.
  Fixed selection saved before encodes, no threshold tuning.
  First joint variant completed all12: natural versus default +4.103%PSNR/
  +1.293%V1, body V1+9.660%; versus SVT +21.292%PSNR/+10.307%V1.
  Noise fixed worst -0.1398dB/-0.3649V1. This is a real held-out quality cost,
  not a balanced-default improvement. `cdef-agent/joint-v1-val/interim-joint/`;
  PreTX joint versus default +5.199%PSNR/+2.229%V1; direct SVT
  +20.910%PSNR/+10.660%V1. Its body V1 class+3.988%, static+2.445%,
  lowlight+2.737%, pan+1.239%, crowd-0.974%. Worst fixed noise
  -0.1536dB/-0.3649V1. Both noise clips cover200/400. `summary-svt.json`
  records direct reference gaps; no quality-win/default-promotion claim.
  Cdef agent now runs its previously frozen7TRAIN detail-recovery screen.
- Root HEVC selector.5+SAO row2/4 compact TRAIN completed, all gates/caps.
  Row2 natural PSNR+1.174%/V1-0.625% versus selector alone+1.345%/-0.270%;
  all sampled noise PSNR improves, worst fixed V1 -0.2054point. Row4 natural
  +1.941%/+0.292%; noise improves but natural quality is worse than row2.
  Native row2 completed:22.184→18.296ms bodycam (-17.525%),23.934→20.866ms
  crowd (-12.820%), five pairs/standard gates/timed hash checks.
  `hevc-selector-sao-joint/timing-row2.json`. Row4 also completed:
  -19.934%/-15.129% CPU, with worse compact natural quality than row2.
  `hevc-selector-sao-joint/native-summary.json`. Native machine released;
  motion agent has next priority for exact prediction-cache measurements.
  Full21 row2 TRAIN completed: natural PSNR+0.2860%/V1-1.2563%;
  bodycam class+3.4269%/+1.7269%, worst fixed noise-0.1176dB/-0.3636V1,
  best noise PSNR-0.00527dB. All gates/caps/coverage pass. Fixed row2 now runs
  candidate-only supported12 VAL session97164, `hevc-selector-sao-val/`,
  two workers. Reuse HEVC agent baseline after it completes, no duplicate
  default encodes. Exact same frozenEVAL/fullframeprotocol as selector.5 VAL.
- Exact prediction-SSE reuse a339aed landed. Host unit43, formatting, strict
  host/ARM/WASM lint, eight60-frame standard/recon checks and before/after
  stream+recon identity passed. Enabled70 host instructions fall0.035%/0.081%;
  disabled overhead0.007%/0.010%. This is a small exact cleanup, not a native
  timing claim. `av1-pretx-sse-reuse/result.json` preserves counts and hashes.
  Exact pre-TX score-bound shortcut391d558 is validated privately asf6845b0:
  44 unit tests, host/ARM/WASM lint,32 synthetic before/after parity pairs pass.
  Cost/natural parity completed: enabled70 instructions -0.083%/-0.078%,
  default +0.014%/+0.008%. All streams/recon identical.
  `av1-pretx-score-bound/`; deferred as a tiny gain, not native-timed.

## Current exact prototypes

- Root CDEF active-tap specialization4ee4b3c integrated as0a2edcc: ARM assembly had runtime clipping masks and tap
  branches inside each row. Constant primary/secondary cases remove those.
  AVX2/NEON/WASM each263600 scalar comparisons pass; host/ARM strict lint pass.
  Native block8 text grows10776→23204bytes; end-to-end gain is not assumed.
  Paired native timing completed (session3415 terminal0); controller
  `/home/mark/nanocodec-data/work/cdef-specialize-root/controller.py` compares
  frozen330307e with only this kernel patch, both using full joint-fast params;
  every preflight must be byte-identical and decoder/reconstruction gated.
  `cdef-specialize-native/timing.json`: bodycam +0.194% CPU, crowd -1.324%.
  All preflight/timed hashes agree. Root integrated workspace tests, strict
  host/ARM/WASM lint, formatting, and18synthetic decoder/recon/hash gates pass;
  `cdef-integration-summary.json`. All three SIMD backends separately pass
  263600 scalar comparisons. Host/WASM CPU benefit is not yet measured.
  These timings predate the cache; do not add isolated gains.
  HEVC DC native jobs completed: mixed404901b joint -0.820%/+0.166%,
  defaults -0.265%/+0.234%; TU32-onlyc271fbf short two-pair screen
  -0.549%/-0.183%. Both are archived, not adopted; further host cost cancelled.
  Native now reserved next for Cdef agent's frozen detail-recovery pack.
  HEVC agent instead prototypes reuse of the shared exact prediction cache.
- Motion cache865aace integrated as80f7103. Four60frame real cases (default
  and joint-fast on body/crowd) have identical stream/reconstruction hashes;
  all fractional winners hit. Joint GOP300 host instructions -4.997%/-2.538%,
  defaults -4.431%/-1.868%. Native joint-fast five pairs: body14.2431→13.6002ms
  (-4.514%), crowd18.3460→18.1931ms (-0.834%); every decoder/recon/hash gate
  passes. Defaults also completed: body18.4507→17.6705ms (-4.228%),
  crowd21.7075→21.6796ms (-0.129%, tiny); controller1146397 finished.
  `motion-agent/prediction-cache/native/joint-fast-timing.json`.
  Root integrated workspace tests, host/ARM/WASM strict lint and18synthetic
  decoder/recon gates plus frozen stream hashes pass; `cache-integration-summary.json`.
  Constant specialization opts in AV1 only, one keyed4KiB buffer per encoder;
  no quality changes or new VMAF measurements needed for exact reuse.
- Cdef agent prepared a TRAIN-only detail-recovery combination for after its
  fixed VAL job: pure transform proxy plus prior trial15 RD50/localCDEF/
  decision-lambda controls, retaining keyframe defaults and disabling walk/seed.
  Seven TRAIN clips, existing default/proxy curves reused; legacy-v0 evidence
  motivates the test but supplies no new V1 claim.

- Root optional chroma-energy guard a7216da is private in
  `overnight-av1-uv-energy`. It bounds per-plane UV prediction SSE by UV area
  times squared chroma AC sample step times a tunable scale. Zero keeps legacy
  unrestricted bypass; positive caps retain energetic residuals without
  repeating prediction. Full SSE catches uniform colour shifts; variance would
  not.47 tests, strict host/ARM/WASM lint and30 synthetic decoder/recon gates
  pass, including guard-off exact parity. No quality/cost claim yet.
  `av1-uv-energy/selection.json` freezes .25/1/4 on seven TRAIN clips with
  joint (no preTX70) settings. Session72580 waits for exact root VAL PID2918580
  and its completion marker, then runs21new curves with2workers, reusing14
  default/joint curves after two real150frame parity checks. No extra heavy job
  runs alongside root VAL. Binary is frozen under `av1-uv-energy/bin/`.
- Root joint HEVC reporter is prepared at `hevc-selector-sao-val/report-only.py`;
  `after-measurements.py` waits for both root and HEVC-agent completion markers
  before comparing against the reused baseline and SVT. A metadata addendum
  clarifies copied scheduling fields: actual root run uses2workers/core0,2,3,4,
  candidate-only, combined selector+SAO settings; frozen params never changed.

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

## Fractional search follow-through and retained V1 rescoring

Integrated retained-stream rescoring 0f7a1b2 as d433069. New
`nceval.tune_rescore` validates original binary/protocol/source/reference,
stream certificates and source caps, decodes once and requires the saved encoder
reconstruction SHA before pinned full-frame V1 scoring. Separate atomic point
cache/results leave screening artifacts unchanged. Agent validation:90 tests+
19 subtests; real four-point smoke used zero encodes and repeat needed neither
decode nor metric. Root reviewed implementation and confirmed tune.py/metrics.py
identical to frozen9eaae88. Actual-study certificate compatibility check assigned
to cfl; no shortlist V1 work started yet.

Search controller3245095 verified live after all11 anchor curves completed;
default cost87.8M instructions/frame GOP300. The continuous1–4 multiplier and
joint SAO/transform study remains the sole search. No optimum selected.
Combined control first native pair: body17.78399→15.53588ms(-12.641%),
crowd20.59640→18.71134ms(-9.152%). Same binary, encode-only timing, gated
warmups and timed hashes. Two confirming pairs assigned; one pair remains
provisional and is not a matched-quality or whole-suite claim.

Broad quality controller3118579 verified live. Fresh snapshot:106/128 curves,
618 V1 points, zero errors/skips/warnings,16 source-cap exclusions. Frozen081caa7
baseline remains unchanged; incomplete-cohort means are not headlines.
AV1 oracle suggests retaining integer higher NEARs preserves the same fractional
MC-call reduction as near_count1 while reducing body changed area2.77→0.883%.
Motion agent assigned optional policy plus compact quality comparison before any
broader ranking machinery. This is diagnostic evidence, not yet a codec win.

### Confirmed combined-control timing and shared V1 baseline

Three native pairs now complete: body17.79589→15.53470ms(-12.7062%),
crowd20.55509→18.71134ms(-8.9698%). All six pairs favor the combined control.
Rates319.642→322.435kbps and985.887→988.519kbps respectively: sameQP,
not matched-quality. Same native binarySHA db3d5d237fb8f4a1d635befa346e8fce97625f8aa8cf1be5dec03290acc827d6,
explicit before/after params; saved gated warmup hashes certify encode-only
runs. `hevc-packed-prezero-agent/native/three-pairs.json`. Jetson released.

Actual search anchor44retained points passed read-only certificate compatibility:
`fractional-search/retained-anchor-validation.json`. Root started one-worker
shared full-frame V1 anchor rescore PID3268428/session53154, cores0,2, shared
RAM leases, existing tuning refs; `fractional-search/rescore-anchor.py`, log
`anchor-v1.log`, result `shortlist-v1/anchor.json`. No matching V1 baseline
existed; no encodes repeated. Search trials0/1 (2.0 and2.25) verified RUNNING
in live SQLite alongside controller3245095. Shortlist rule recorded externally
before outcomes in `fractional-search/shortlist-rule.json`; retain streams,
rescore11existing curves, expand missing10TRAIN only for V1 survivors.

Rescore test formatting9076cf0 integrated ased537bc. Full prior90tests+
19subtests evidence and real zero-encode smoke are in
`cdef-agent/hevc-prezero-search-review/{rescore-all-tests.log,real-retained-v1-smoke.json}`;
format-only focused4tests+6subtests pass, no repeated real metric smoke.
Completed broad lowlight class5 (frozen081caa7) shows AV1+23.235%PSNR/
+10.291%V1 vsSVT; jointfast+30.243/+12.507. Cdef investigates existing TRAIN
lowlight statistics for a structural cause; broad clips remain diagnostic.

### Archived exact HEVC DC reconstruction experiment

Root private worktree `overnight-hevc-dc-recon` atop9f1d25d now dequantizes
only DC and adds its constant inverse directly, avoiding full-block dequant/fill.
No performance claim/integration yet. Existing one/13frame gated cost records
in `hevc-residual-sad` provide reusable exact baseline; new DSP boundary test
checks single-coefficient scalar-tail rounding/clipping against vector output.
Build controllerPID3280182/session52936 waits for rootV1 PID3268428 to finish,
then fmt/tests/hostlint/release with2workers, rootcores, own existing root target.
Logs `hevc-dc-recon/`. Do not duplicate build or overwrite its candidate binary.
Next: candidate-only exact stream/recon+instruction screen versus saved baseline,
then native only if useful. V1 baseline currently29/44points; live, no error.

Motion integer-tail policya1f4b90 reviewed but private. Natural4V1BDvsnear3:
body-0.297,crowd+0.534,lowlight+1.741,static+3.735%; static exceeds current3%
class guard. Instructions-1.844/-2.702%body/crowd. Noise pending; do not promote.
Agent next estimates cheap ranking of NEARs before adding optional policy.
Cdef saved TRAIN lowlight matched-size statistics show coefficientbits+16.5%,
NEWarea11.56vs22.12%, and73.9% of32frameSSEgap in different-MV regions.
Agent assigned bounded exact-filter NEW refinement diagnosis/experiment,
coordinated separately from motion NEAR policy; no broad-cohort tuning.
Broad externalreport now requires terminal planned curves (matching snapshot
QP fingerprints) before completed-cohort headlines, rather than fourpoints
alone. Fresh snapshot111/128curves,644V1points,zeroerrors,24capexclusions.

DC reconstruction screening completed:29DSP+38HEVCtests, strict hostlint,
release pass; valid body exact-output GOP300instructions only-0.0697%.
Crowd13frame probe exceeded1499kbpscap (2276.197), excluded, rawscratchremoved.
Archived without native or wider quality/cost: `hevc-dc-recon/decision.json`
and `experiment.patch`. Private worktree remains; root target release currently
contains this UNACCEPTED binary, so use frozen accepted binaries explicitly.

Shared V1 baseline is COMPLETE44points/11curves. Root control0V1 worker
`fractional-search/rescore-control.py`, session4815 (PID incontrol-v1-runtime.json)
waits for11controlcheckpoints then scores retained streams into
`shortlist-v1/control0.json`; no reencoding. Combinedcontrol0 was mandatory in
predeclared shortlist, so this overlaps remaining search without early selection.
Broad snapshot124/128curves,706V1points,noerrors,37capexclusions; stillincomplete.
Integer-tail noise2complete:both exactly near3baseline, but staticclassregression
still prevents standalonepromotion. Agent now screens scopedNEARrankingcost.

### First continuous-search outcomes and broad coverage repair

Trials0/1 COMPLETE,0FAIL: control2 PSNRBD+0.5733%,rawMSBD+0.5593%,
GOP300instructions-7.8684%; fractional2.25+1.3353/+0.3050/-8.6952%.
Both pass naturalclass3%guards and cover all6noiseclips at200/400; noise losses
remain reported, not silently rejected. Trials2/3live; study unchanged.
`fractional-search/first-completed-results.json`. Control0V1 PID3291203 still
active (13/44points lastcheck), cfl prepares BD/noise comparison whencomplete.

Broad SVT`external_meva_admin_720p` completed only3distinct calibrationQPs
[20,26,34], preventing complete28sourcecoverage despite completed execution.
Root queued ONE interiorQP30 (no recalibration or tuning) via frozenSweep,
identicalfingerprint/gates/V1protocol. `broad-evaluation/supplement-admin.py`,
session51708,PID in`supplement-admin-plan.json`; waits for controlV1PID3291203
then measuresonepoint and atomicallyextends the curve's plannedQPs to4.
Do not duplicate. MainbroadPID3118579 lastverifiedlive at125/128curves.
After both finish regenerate report; check remaining metric overlap before
claiming fullcohortmeans. Cfl also audits other gaps without newmeasurement.

### Integrated HEVC controls; full TRAIN and active validation

Packed9068368 integratedas1f09abd; prezeroec9e6d4 asc864082. Overlapping
backend conflict resolved to already-tested combined75bab7a; entireHEVC/DSP/
encoder/analysis subtrees diffexactlyempty vs75. Defaults unchanged:packedoff,
prezero1. Root workspace tests, strict host/ARM/WASMlint, host+WASMcheckasm,
layering and release ALLPASS; `hevc-packed-prezero-agent/integration/`.
PackedNEON3targetedunit tests reused from `hevc-row-narrow-agent/targeted-neon-unit.log`.
Accepted hostbinary copiedtointegration/nanocodec withSHA/source inbinary.json;
root target no longer contains archivedDCexperiment.

Control21TRAIN expansion completed withONLY10newcandidatecurves:15natural
PSNRBD+0.80685%,V1+0.83654%; worstclassPSNRstatic+2.1656%,V1lowlight+1.2524;
worstindividualV1+2.5072%. Allnoise coverage/losses unchangedfromcompactrun.
`control-fulltrain/summary.json`. Fixedcontrol12VAL nowrunning session11060,
`control-val/run.py`,70previouslegalQPpoints, existingcompatiblebaseline reused,
no searchselection/thresholdtuningfromVAL. Parameters frozenbeforeheldout.

Native broadmidrate controllerPID1163335/session93031 ownsJetson core3,
20remainingprimarysources,1actualroundprovisional, no perf/rebuild/calibration.
JointgridQPselection minimizesrate spread; mismatches disclosed/excludedfrom
matchedrateaggregation. First3warmupgates/timedhashes/roundcounts checked.
`hevc-packed-prezero-agent/broad-midrate/plan.json`; coordinatorcflsupervises.

Efficiencycorrection: currentsearchnoise-report costs6extra curves/trial without
noiseobjective/strictlossguard (coveragecouldstillfailtrial). Cfl authorized to
snapshot andSIGINT ONLYmainPID3245095, draininginflighttrials4/5; then NEW
natural-onlystudy with cachedanchorprojection and completedobjective/cost/
naturalconstraint imports+provenance, total24trials includingimports. No reruns
of completednaturalcurves; noise/V1/fullTRAIN preservedforfinalists. Do not
launchanothercontroller; cflownsdrain/successor and reportsnewPID/identity.

### Natural-only search successor running

OldPID3245095 drained via main-onlySIGINT:6COMPLETE/0FAIL/0RUNNING,
alloriginalnoiseartifacts retained. Sole successorPID3326747/session57133,
`hevc-packed-prezero-agent/fractional-natural-search/`, study
hevc-fractional-natural-002. Sixobjectives/costs/naturalconstraints recomputed
exactly and imported with provenance; cachedanchor projected to5naturalclips,
no encodes repeated.18remaining of24total. FreshTPEseed1 trajectory disclosed;
report-onlynoisecoveragefailure removedexplicitly. Finalistnoise/V1/fullTRAIN
stillrequired. Cfl updates comparison orchestration for5candidatecurves versus
11savedanchorcurves; newfinalists need16missingTRAINcurves, control0 already21.
Rootverifiedmigration.json and livePID. Do not restart oldstudy.

Root fixed-control VALPID3316276/session11060 remainslive, ~8/12curvecheckpoint
progress; no partialVAL quality claim. JetsonbroadPID1163335 stillowns core3.
AV1movebias/base-skip/NEARranking variants archived; panlambda3/4singlepoints
also regressV1. Motionnowtests decision-neutral fractionalparent64variance
oracle. CdefconfirmedSVTconstantactualQ128/no segmentation/deltaQ/matrices,
allreferencealiasespreviouspicture; investigates internal4frameencoder policy
rather than hiddenquant/referencehierarchy. Production defaults unchanged.

### Faster HEVC preset adopted as an explicit tradeoff

Fixedcontrol12VAL COMPLETE, report.py verifies savedbaseline-vsSVT exactly
reproduces prior-6.4209258%PSNR/-12.2534275%V1 before comparingcandidate.
Control natural10: versusdefault+1.84954%PSNR/+1.57527%V1; directvsSVT
-5.21619%/-11.24494%. Staticclass+4.6731/+3.8459%, worstclip+9.838/+9.214%;
bodycamclassversusSVT still+11.544%V1. Noise worstbestPSNR-0.15316dB,
worstfixedPSNR-0.05029dB/V1-0.27126points. `control-val/summary.json`.
This DOES NOT pass a3%perclass no-regression screen; adoption is an explicit
fasterpreset tradeoff underuserauthorization, notdefaultorparityoroptimum.

Built-in presets/hevc-fast.toml now setsTU.5/SAOrow4/packed16+32/prezero2.
Default and historicalpinnedcandidate remainunchanged. CLItests/releasepass;
actualcompileddefault+hevc-fast onbodybc1Q44/crowd09Q38,150frames each,
matchsavedstreamANDreconSHAexactly: integration/preset-gates.json. No repeated
metrics/decodersforidenticalbytes. Newhostbinary copiedtointegration/nanocodec-hevc-fast
withSHA inpromoted-binary.json. Earlierallplatformsourcechecks remainapplicable;
presetandcomments areonlysubsequentcodeconfigurationchanges.

AV1parentprobecompactnaturalmeanPSNR-2.039%,V1-0.689% butbody/crowdcost
+1.766/+0.746%,lowlightV1+3.449%,noiseV1loss0.24–0.61; archivedprivate3587e6b.
TXauditshowsSVTalsoTX64insidecoded64; no transform-sizeexplanation. Motion
reviews cfl'snewsharedstaticzero gate. Cfl ownsdefault-offgateimplementation,
TRAINstatic/body/crowd pilot; studio broadsourceprofilediagnosticonly.
Cdef optional3882ab2 preTXbase70/nonbase50: TRAINlowlightV1BD-1.286%,
PSNR+1.791%,instructions-4.862%, truebasepayload+17.72%. Fourmore natural
classes nowauthorizedwithcacheduniform70baselines; noisevalidation ifuseful.
Native20source+3staticprofilescompleteandreleased; summary/profilesunder
hevc-packed-prezero-agent/{broad-midrate,static-profile}/. Allnativebroad results
areone-round provisional frozen081, NOTnewhevc-fast ormatchedquality.

### Fractional search selection and static gate review

The sole natural-only search PID3326747 was verified live; read-only snapshot
now has 12 COMPLETE / 2 RUNNING, no failures. Coordinator implemented the frozen
selection policy in external `hevc-packed-prezero-agent/fractional-natural-search/
select-shortlist.py`. It reads one SQLite transaction without modifying the
study, validates the five cached QP grids, finite curves and GOP300 cost, and
implements guarded Pareto quality/fastest/knee, deterministic ties/diversity,
control comparison and separate fastest nondominated outside-guard reporting.
`--final` refuses a nonterminal 24-trial study. Logic checks cover duplicates,
domination, role selection, zero ranges and live-final refusal. The provisional
snapshot selects trials 2/1/8 plus control0; this is NOT final selection and must
not trigger finalist measurements yet. Trial9's scale3.1537 costs +6.252% PSNR
BD for only -7.706% instructions, versus guarded trial1's -8.695% instructions.

Independent motion-agent review caught an unreachable static shortcut:
AV1 and HEVC inherit `skip_vector=None`, so the first six exact stream matches
at threshold0.25/maxMV1 are no evidence of effectiveness. Cfl stopped its owned
cost controller3350392 and its two workers; audit retained. Fix in private
`parallel-static-zero` uses the actual first predictor after existing
`mv_candidates`, avoiding unconditional default-off backend overhead. Require
backend-level reachability/hit evidence before repeating measurements. Cached
zero statistics are uncapped exact whole-pel residual variance; no additional
cache or reconstruction correctness blocker found. Motion reviews the fix.

AV1 preTX70/50 five-natural TRAIN screen completed: mean PSNR BD +1.4083%,
V1 -0.20855%; V1 by class lowlight -1.286%, body +0.623%, crowd -0.509%,
pan +0.245%, static -0.115%. Cdef owns six-noise continuation session22965,
then body/crowd instruction cost. No native test or promotion yet.

Static gate correction is now private commit0f55106. Actual three-frame TRAIN
trace proved1034HEVC/1006AV1 hits; trace streams decoder/recon-gated and logging
removed before cost. Fifteen engine tests and strict lint pass. Six production
150-frame disabled streams/recons match prior certificates. TRAINstatic_cam22
GOP300 instructions improve HEVC10.3635%, AV1joint6.4588%; this is host cost,
not native timing. Fixed0.25lambda/maxMV1 costs crowd1.3744V1 points(HEVC) and
2.2061(AV1) at near-identical rates, so no promotion. Four body/crowd cost cases
running session35895 before fractional tuning. Evidence `static-zero-agent/
fixed-pilot/`; cost.json initially mislabels raw counts as millions, explicitly
corrected by cost-unit-addendum.json (ratios unchanged).

AV1cadence70/50 all-six-noise complete: worst fixed PSNR-0.0271dB/V1-0.1462,
worst best-quality-0.0629dB/-0.4070V1. Body/crowd GOP300 instructions improve
1.9998%/2.3509%. Cdef owns lean three-pair Jetson followup at existing legal
150-frame QPs; no extra calibration or VMAF. Jetson access coordinated with cfl.

### Optional AV1 cadence control integrated; native benefit confirmed

Integrated3882ab2/1544d47 as9c7d3e8/7434cd4. No preset/default change.
The AV1/engine/analysis/DSP subtrees match the agent's tested1544d47 exactly;
reuse48AV1tests and host/ARM/WASM strict lint. Root CLI tests and release build
pass. Root actual150-frame bodybc1Q241 uniform70 and70/50 streams AND recons
match the saved independent-decoder certificates (`av1-pretx-cadence/
integration-gates.json`); no redundant quality scoring. Temporary recons removed.
Native three paired trials finished PID1165245: median paired CPU improves
1.2424% bodycam and2.1822% crowd, same legal QPs/150frames/core3/1.728GHz.
All warmup/reconstruction and timedstream hashes verified. This is relative to
uniform70, not default or SVT. Jetson released. Cdef expansion session69464 now
measures only10missingnaturalTRAIN curves with2workers;21-curve uniform70
anchor verified,5natural+6noise candidate curves reused. No VAL selection yet.

Static gate's remaining host costs complete: bodyHEVC-0.0966%, AV1-0.2783%;
crowdHEVC-7.7548%, AV1-3.7166%. Material crowd quality losses from prior pilot
remain; cfl prepares fractional residual-threshold search and discrete whole-MV
bounds onTRAIN, using fresh identities for changed baselines. No gate promotion.
The HEVC shortlist selector independently reviewed:22checks including malformed
metadata; recomputed objectives/constraints/costs and protocol identities all
match16COMPLETE trials, no discrepancies. Selection remains provisional until
24terminal; no V1 finalist measurement launched prematurely.

### Cadence interaction and cheaper static-gate screening

Full21 TRAIN cadence comparison against uniform preTX70 completed:15natural
mean PSNR BD+2.42878%, V1-0.223949%. This is still an isolated cadence comparison,
not joint-fast. Root therefore checked the actual combined joint-fast preset
with nonbase50: same-binary GOP300 host instructions improve1.57297% bodycam
and2.02599% crowd at legal Q241/Q228,1I/48P. All cost streams passed two decoders
and reconstruction comparison before encode-only hash certification. Evidence:
`cadence-joint-check/cost.json`. Cdef session59589 measures only the two matching
150-frame quality points, reusing certified joint-fast baseline metrics. No VAL.

Root prepared `fractional-natural-search/rescore-finalists.py`: requires24terminal
trials, uses the reviewed frozen shortlist, reuses control0/anchor V1, resolves
imported trials to original retained work, and binds checkpoints to selected
parameters/cohorts before scoring. One worker cores0,2; no encoder calls.
Separately score the fastest nondominated outside-guard setting as a diagnostic
under v1-diagnostic-policy.json; never relabel it a guarded selection. Not launched
yet; PID3326747 was verified live at36minutes.

Cfl's six-setting-per-codec static-gate pilot measured sample0 and all baselines.
Root authorized switching remaining cost work to a NEW native CPU identity:
all12settings use the same150-frame one-pair Jetson screening protocol, followed
by three pairs for finalists. Preserve completed PSNR/MS points and host IR as
separate diagnostics; never mix CPU and IR in ranking. Estimated saving2–5minutes.
Cfl owns stopping only its controller3369389/workers, preserving live scratch until
terminal, resuming quality-only from checkpoints and taking the free Jetson lease.
The separate24-trial HEVC study continues unchanged.

### Return to performance after Rust decoder/browser milestone

Integrated through26fa92d: three independent native/WASM subset decoders, native
streaming decode CLI and browser comparison demo. Details and validation in
`browser-demo.md`. This changes no encoder performance policy.

HEVC fractional natural search is terminal:24COMPLETE/0FAIL. Reviewed final
selector recomputed all evidence without rejection; shortlist2(quality),1(fastest),
23(knee), plus cachedcontrol0. Search means PSNR/MS-SSIM BD and instruction ratios:
trial2 -0.1851%/-0.1021%/0.95910; trial1 +1.3353%/+0.3050%/0.91305;
trial23 +0.7708%/-0.1431%/0.95012. These are natural search-cohort screens,
not fullTRAIN/VAL or native CPU gains. Outside-guard trial21 is explicitly
diagnostic: +12.0897%/+3.3999%/0.87301.

Launched retained-stream VMAF v1 rescore at18:33UTC, controllerPID3435447,
execsession11132, two workers fixedcores0,2 and3,4. Authoritative directory:
`hevc-packed-prezero-agent/fractional-natural-search/shortlist-v1/`; controller
`rescore-finalists.py`, log`rescore-finalists.log`. First bodycam points scored.
No encoder calls; shared reference cache precreated serially. Do not edit
`overnight/eval` or merge atomic-trim d4e4a3b while this frozen evaluator runs.
Next: compare V1 shortlist versus cachedcontrol, then expand only worthwhile
survivors to missing TRAIN/noise and native CPU validation.

Cfl resumes AV1 static fractional finalist selection from completed pilot on
cores6,8; motion investigates a separate AV1 speed opportunity from profiling
on10,12. Cdef reviews cadence interaction/atomic-trim readiness without heavy
measurement. All own private worktrees; no duplicate broad sweep authorized.

### AV1 candidate triage and broad-runner repair

Cfl selected static-gate sample5 (.668697707, whole-MV bound2) for three-clip
4QP paired V1/PSNR curves, using frozen0f55106 binary741a454. Existing native
one-pair savings:6.78%static/5.15%crowd. Single-QP crowdloss .1574dB/.003408
MS-SSIM, body .0153dB/.000193: better quality knee than slightlyfastersample4.
These are provisional, notBD/nativefinalvalidation. Reuses six certified streams
and three matching baselineV1points;18new encodes needed. Old purepreTX70
baselines differ from explicitjoint70 and must not be reused.

Motion investigates exact AV1 regular-filter zero outer taps: taps0/7 arezero
in everyphase; privatecandidate trims generic6tap support and ARMverticalwork.
Existing checkasm and two targeted TRAIN parity/cost screens precede native.
Jetson left free for candidate validation, no broad CPU batch restarted.

Cdef closes fixed70/50 cadence as a joint-fast candidate: hostinstructions
-1.573%body/-2.026%crowd do not warrant full curves given existingpointquality
losses. Matched-quality interpolation diagnostics approxbody+4.90%PSNR/+1.13%V1
andcrowd+1.25%/+1.22% rate cost are NOTBD-rate results. Optionalcadenceparameter
remains available for futurejointsearch; no newVAL ornative measurement.

Root fixed dormant external `broad-evaluation/native.py`: quiet-process preflight
used `active` for process scanning, overwriting its selected encoder objects.
Renamed to `active_processes`; syntax and an isolated execution of the actual
preflight AST verify selected encoders survive. No timing results regenerated;
future runner sync to Jetson must include this repair.

Atomictrim d4e4a3b independentlyreviewed ready after retainedV1workersdrain.
Do not mix old cachewriters with atomicpublish workers or mutate frozen evaluator.

### Realtime rate control and completed performance work

User priority shifted to fair bitrate comparison in the browser. Shared native/WASM
rate control, CLI controls/logging, live browser targets and requested keyframes
are integrated; details and limitations in `rate-control.md`. All18 native200kbps
cases produce195.02–197.50kbps and pass own/two-reference decoder checks. TwoAV1
startup-buffer overruns remain disclosed. Browser live500→250kbps test averages
371–373kbps against375kbps, with all540 decoded frames reference-exact. Workspace
tests, host strictlint, UI lifecycle/mobile checks and fixed-QP parity pass.

Exact AV1 six-tap-support optimization integrated64ae405: hostinstructions
-1.893%body/-2.158%crowd; three ARM paired medians CPU-0.8604%/-1.4086%.
Body has one negative pair, crowd all positive; do not quote firstpair3% as final.
All-target lint/checkasm and identical streams/reconstruction pass. Evidence:
`av1-post-demo-speed/native/three-pairs.json`. Atomic trimmed-reference cache
publication integrated767122c after old scorer workers finished;26tests pass.

HEVC retained V1 finalist scoring completed, no encoding repeated: natural5
trial2 PSNR/V1 BD-0.1851%/+0.0605%; trial1+1.3353%/+1.4292%;
trial23+0.7708%/+0.9546%; aggressive21+12.0897%/+11.9868%.
Existing control0+0.5733%/+0.7025%. No new preset promoted. Trial2 is the
near-neutral quality/default-speed candidate to consider for broader validation.
AV1 static sample5 paired3TRAIN curves completed: PSNR/V1 BD+2.3906%/+2.1406%,
with crowd+5.2549%/+5.7345%; native savings remain one-pair provisional.
No promotion; retain evidence, avoid repeating completed points.

Machine hard-rebooted19:10; no old controller remains live. NVIDIA kernel errors
precede GPU lockup; browser automation may have triggered it, not proven.
No benchmark/parallel workload restarted during recovery. Demo static server
restarted only, port8765, browser-demo worktree. Saved results survived.

### HEVC scale2-only full TRAIN completion

Trial2 missing10TRAIN expansion completed under a single CPUworker,2CPUquota,
12GiBmemory/no-swap systemd scope. Reused11candidatecurves andall21baselinecurves;
only40newpoints encoded/scored. All84candidate streams were subsequently decoded
by our current Rustdecoder and matched saved encoder/two-reference reconstruction
hashes (no re-encoding or repeatedquality). Job/scope terminal.

Full15natural mean PSNR/V1 BD-rate vsdefault: -0.01677%/+0.33824%.
V1 classcostsbody+.3603%,crowd+.5452%,lowlight+.1290%,pan+.1686%,static+.4881%.
All6noise families included: worstbest/fixedPSNR-.00292/-.00354dB;
V1-.14599/-.16815points. Parameters: prezero2, SAOrow2, packed16/32off.
Evidence `hevc-packed-prezero-agent/trial2-fulltrain/{summary,own-decoder-gates}.json`.

Earlier exact-policy native150f two-pair screen in
`cdef-agent/hevc-prezero-pilot/native-encode-only-timing.json` reports3.40–3.53%
body and4.03–4.07%crowd CPU savings. Those are older-build measurements, not a
new timing claim. Next: fixedcandidate heldout12VAL using cachedbaselines, then
confirm currentnativegain asneeded. No default/preset change yet.

### Held-out validation and browser controls (Nov7, 19:35 UTC)

Fixed HEVC trial2 held-out validation is live in
`hevc-packed-prezero-agent/trial2-val`, systemd user scope
`nanocodec-hevc-trial2-val.scope`, controller PID48340/session52639.
At this checkpoint3/12curves were complete; no final quality claim yet.
An exclusive-lock finalizer (PID54397/session22735, `finalize.py`) waits for
that existing scope to end, requires the success marker and all70points, then
runs retained-stream own-decoder checks under1CPU/4GiB/no-swap before generating
`summary.json`. See `finalize.log`, `own-decoder.log`, and `report.log`.
Do not launch duplicate checks while this finalizer is live.

Browser pause/resume and30second keyframe interval are integrated asddfa18c
(browser branch8285998). Pause retains references/RC/downloads, freezes file
playback and scene time, and lets one in-flight frame settle. Scheduling/time
accounting checks and existing Node tests pass; live server serves new JS.
No GPU/browser automation was launched after the reboot.

Next AV1 investigation: motion_quality agent is preparing a bounded bodycam
CBR chroma-offset discrimination, not yet launched. Historical round6 already
rejected delta-16 for a VMAF-NEG loss despite PSNR-YUV improvement (av1.md).
Any new CBR/V1 check must explicitly examine luma/perceptual cost; a chroma-only
PSNR gain is not sufficient evidence of a codec improvement.

### Concurrent follow-up ownership (Nov7, 19:40 UTC)

HEVC trial2VAL remains live;6/12curves complete, same controller/finalizer.
Motion agent prepares the CBR chroma discrimination runner only; historical
negative-offset VMAF rejection is explicitly part of its provenance.
Cfl agent reviews a possible exact low32-output AV1 fdct64 specialization:
current kernels compute64 outputs but consume32; existing static native profile
attributes6.11%CPU to forward64. First inspect existing assembly for compiler
DCE; no speed gain claimed and no new heavy build authorized yet.

Cdef agent owns Jetson follow-up. Read-only audit confirmed idle machine/core3
fixed1728MHz and existing decoder binary, no new build needed. Crucially the
20source midrate screen already exists under
`hevc-packed-prezero-agent/broad-midrate`; the older broad-evaluation speed
summary showing7sources is incomplete, not evidence those20need rerunning.
Agent directed to reuse prior evidence, identify truly absent resolution/source
coverage, and check own-decoder gating before any new timing. Historical rows
remain frozen081, one-round provisional, not current-build parity evidence.

### Consolidated coverage and queued AV1 check (Nov7, 19:45 UTC)

Broad native report now consolidates existing first/screening/midrate results:
all28primary sources represented,28/32variants; only4paired1080variants missing.
No new encoding was needed for this correction. At nominal400/720, matched-rate
historical CPU/SVT ratios: AV1default1.5943(n21), AV1fast1.2471(n21),
HEVC1.5556(n18). Rate/cohort strata remain separate; frozen081, mixedroundcounts,
provisional diagnostic evidence. Historical warmups have two-standard gates but
no own-decoder certificates or retained streams; not current acceptance.
Cdef owns isolated capped Jetson decoder build and the missing4variant timing;
latest available old decoder had the known HEVC skipped-TU sentinel bug, so it
must not certify HEVC. Preserve frozen081 encoder for cohort correspondence.

AV1 chroma24 CBR runner reviewed and queued sequentially after successful HEVC
finalizer: `/home/mark/nanocodec-data/work/av1-post-demo-speed/chroma24-r2/`.
WaiterPID60958/session79660 (`after-hevc.py`, `queue.log`) binds runner hashes,
requires full HEVC own-gates/report, then runs one candidate90frame encode plus
both full-frame V1 scores. Baseline stream/PSNR reused; candidate gates include
both standard decoders and own/recon equality. No default promotion implied.
Do not launch a duplicate while waiter is live. At checkpoint HEVC7/12complete.

Cfl assembly inspection confirmed discarded AV1 fdct64 output work survives LLVM.
Private candidate uses codegen const-generic retained-output pruning, preserving
full scalar oracle. Focused tests authorized under1CPU/4GiB/no-swap/core4;
HEVC remains2CPU/12GiB/core0,2. No performance claim before native validation.

### HEVC scale2 held-out validation COMPLETE

All12VALcurves/70points completed; automatic finalizer checked all70 with the
current Rustdecoder, exact to saved encoder/two-standard reconstruction.
Fixedcandidate vsdefault natural10 mean PSNR/V1 BD+0.03856%/+0.12947%.
V1 classcostsstatic+.46254%,pan+.08623%,crowd+.64001%,body-.17218%,
lowlight-.28052%. Noise worstbest/fixedPSNR-.006805/-.000076dB;
V1-.005804/-.003359points. DirectSVT naturalmeanPSNR/V1 -6.3790%/-12.3501%
on this supportedVALcohort, not a broad/current-speed parity claim.
Evidence `hevc-packed-prezero-agent/trial2-val/{summary,own-decoder-gates}.json`.

Currentnative confirmation prepared and copied to Jetson
`/home/mark/nanocodec-data/work/hevc-trial2-current-native/launch.sh`, local
`hevc-packed-prezero-agent/trial2-current-native/`. Reuses source3de594b native
binarySHA665c2775…,2pilot150f inputs, exact historical standard certificates plus
fresh own-decoder checks. Three alternating encode-only pairs scale1/2, no build
or repeatedquality. ROOT owns this after cdef's four1080 batch, then explicitly
releases Jetson to cfl for AV1prunedtransform. Not launched yet.
Motion agent preparing minimal defaultscale2 change and relevant tests in its
private worktree; promotion waits for currentnative speed confirmation.

HEVC finalizer automatically ran AV1chroma24 via session79660, now terminal
success. Bodycam200CBR payload196.452→196.368kbps; PSNR-YUV+.30240dB,
Y-.06657dB/U+1.48987/V+1.32877; fullframeV1+.26750points. All decoder/recon
checks pass, no buffer overruns. This singlecondition does not justify default
promotion. Evidence `work/av1-post-demo-speed/chroma24-r2/result.json`.
Motion authorized samefixed-24 on remaining4natural R2cases after its HEVC
unit/lint job, reusing all baseline encodes/PSNR; no scenechange duplication.
Cfl ARMcompile/lint passed; native correctness/timing pending Jetson slot.

### HEVC default adopted; AV1 chroma RD gain and RC correction

Adopted4afd889: default HEVCprezero scale2. Current native source3de594b,
SHA665c2775…,150frames,three alternating pairs: body CPU-3.56350% median
(pair-3.5297/-3.7770/-3.5635),crowd-4.16311%(-4.0704/-4.1631/-4.3669).
All streams match prior two-standard certificates and fresh own-decoder recon;
no reconwrite in timing. Existing46HEVC+9CLI tests and strictlint pass. Explicit
hevc-fast already2 unchanged. Browser5af92e6 rebuiltWASM successfully, nc-web
unit passes, servedWASMhash equals newdiskmodule; noGPUbrowserrun. Mainmirrored.
Native result `hevc-packed-prezero-agent/trial2-current-native/results.json`.
Root native job terminal; cfl now owns Jetson transformcandidate slot.

AV1chroma24 fixed-QP natural5 screen completed20/20points/gates with original
baseline frozen2be667f…encoder and cached fullframeV1 curves. MeanPSNR-YUV/V1
BD-10.0560%/-6.1172%, everyclipimproves both. PerPSNR/V1 body-14.297/-3.472,
crowd-8.200/-4.129,lowlight-6.050/-5.627,pan-10.480/-8.840,static-11.252/-8.518%.
Evidence `work/av1-post-demo-speed/chroma24-fixedqp/`. Motion next proves
current-build bytecorrespondence then broadens TRAIN/noise; VAL only after
TRAIN acceptable. No AV1defaultpromotion yet; historical NEG/luma costs remain.

RC source review found expected keyburst double-penalized by uniform-target
debt correction. Cfl candidate837fe0b+cbc587e tracks planned periodic-key loan,
charges extra forcedkeys as realerror, and preserves true signedactualdebt
instead of clipping it independently of the loan. PhysicalVBV unchanged.
11targetedtests/strictlint pass incl900frame buffer1ms/keyboost64 case.
Frozen hostCLI `targets/rc-key-cycle-debt/release/nanocodec`,SHA5eb7bb94…;
cdef authorized18case savedR2 validation with allgates/rate/physicalbuffer replay,
AV1five V1scores using cachedbaselines. No RCintegration until measured.

Broadnative coverage now32/32variants/28primarysources. Fournew1080cases have
all12 own+two-standard/recon gates and2timedrounds. Historicalprimaryrows remain
older frozen081 diagnostic evidence, not currentgate suiteacceptance. Combined
report `broad-evaluation/speed-summary.json`; newsubset nearbyrate CPU/SVT
geomeansAV1default1.462(n3),fast1.136(n3),HEVC1.547(n2); mismatchcasesexcluded.

### Integration and current experiment ownership

Integrated RC5a9e445/2708858 and exact ARM AV1transform3cc437f, documentedd31f14f.
Browser17724b4 rebuiltWASM; HTTPbytes matchdiskmodule. Host34DSP+24encoder
tests pass, strict all-target host/ARM/WASMlint pass. Initial WASMlint omitted
required+simd128 andfailedunused-code checks; correctedflags rerunpassed, no
code workaround. Corrupt incremental artifact afterreboot bypassed using
CARGO_INCREMENTAL=0 forWASMlint. Logs `work/browser-demo/rc-phase-*`.

Current AV1chroma/default/fast/noise/LPIPS outcomes are consolidated inav1.md.
Unconditional−24 fullTRAIN noise loss ismaterial; preparedVAL NOTlaunched.
Motion owns75adc95 optionalnoise-scale2 pilot (bytepair thenbodyAntare4points),
cdef owns native3variant default0/fast0/fast−24 oldRC cost PID1170800/session63738,
cfl owns read-only pinnedSVT chroma/noise reference audit. No other nativeowner.
All artifact roots areoutside repo; presets/defaultchroma remainunchanged.
