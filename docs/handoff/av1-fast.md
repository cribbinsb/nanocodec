# AV1 fast preset

`presets/av1-fast.toml` preserves the thirteen measured early-residual and
motion controls, selects chroma−24/noise scale2, and enables gated integer
probes at .0094. CLI users select
`--preset av1-fast`; browser Fast selects the same file. Historical
`candidates/av1-joint-fast` and `av1-pretx-fast` retain chroma0/scale0.

## Historical Fast baseline before gated integer probes

The frozen21 TRAIN experiment uses 150 frames, GOP10s/TL1, fixed legal QPs,
full-frame VMAF v1 and PSNR-YUV. Natural15 mean BD-rate versus old fast0 is
−8.232% PSNR/−5.979% VMAF; versus old default0 it is−3.617%/−6.645%.
All five natural classes improve VMAF against the old default. Existing fast
noise losses remain; adaptive chroma adds no loss on five effective-zero
noise families, and improves pan-low noise.

Supported 12-clip held-out VAL uses up to 300 frames (two 240-frame and one 250-frame
sources), the frozen fast QP grids and the same metric protocol. Direct mean
BD-rate versus the **current adaptive default** is+5.310% PSNR/+3.447% VMAF,
with all10 natural comparisons reliable. Airport/homes390 VMAF costs are
+11.824%/+14.893%; crowd improves 2.305%. The current default remains the quality
choice. Direct versus SVT M12 RTC is+14.627% PSNR/−0.606% VMAF overall, with a
large remaining bodycam gap; this is not suite parity.

Noise is compared against clean references using best quality and fixed rates,
never BD-rate. Worst fixed VAL losses versus current default are 0.154 dB PSNR
and 0.365 VMAF points; best high-noise VMAF loses 0.594 points. Both noise curves
are identical to old fast0, proved with 300-frame stream/reconstruction equality
and the all-frame source-only sigma audit.

Validation comprises 90 legal TRAIN points and 68 legal VAL points. Fresh points
pass our independent decoder plus two standard decoders and encoder
reconstruction; effective-zero noise metrics reuse cached fast0 after sample
byte/reconstruction proofs. All 20 compact combined-candidate streams and
reconstructions match the current CLI byte-for-byte. Parameters were frozen
before VAL; no held-out thresholds were tuned.

Native 720p fixed-QP timing uses the same75adc95 ARM binary for both current
adaptive default and adaptive fast, three alternating 150-frame pairs, core 3
fixed 1728 MHz. Bodycam Q241 saves 13.42% CPU (22.397→19.391ms/frame), crowd Q228
saves 16.67% (19.456→16.213ms/frame). Actual rates are327.889→325.380kbps and
471.040→468.331kbps. These are same-QP, nearby-rate timings, not matched quality.
All four native warmup streams and reconstructions match host certificates
that passed our own and two standard decoders; fresh native own-decoder output
also matches. All 12 encode-only timed streams match those warmups. No build or
calibration was needed for timing. Current adaptive chroma alone is CPU-neutral.
Earlier 360p CBR results use old R2 control and are a separate operating point.

External evidence under `/home/mark/nanocodec-data/work/overnight/cdef-agent/`:
`fast-adaptive-train21/{summary,completion}.json`,
`fast-adaptive-val12/report-final.json`,
`fast-chroma24-train20/current-parity.json`, and
`adaptive-chroma-native-current/summary.json`, and
`av1-fast-native-720/native-timing.json`.

## Adopted gated integer-probe interaction

Fast plus `decision.codec_fullpel_probe=1` and
`decision.codec_fullpel_probe_min_lambdas=.0094` is now enabled in Fast after completed TRAIN and VAL. Three150f pilots improve quality
versus cached current Fast at interpolated equal rates: bodyBC1 Q241
PSNR+.12946dB/V1+2.10859points, crowd09 Q228+.01247/+1.07181,
staticcam22 Q229+.01106/+.14557. No extrapolation, BD-rate or VAL claim.
All new streams pass own and two standard decoders against reconstruction.

Same native1176c9b binary, three paired150f runs per clip: CPU−.7672%body,
−1.3620%crowd, +2.1700%static. Every pair has the same sign. All six warmups
match host-certified stream/reconstruction and fresh own decode;18 timed
packets match. Evidence `work/av1-post-demo-speed/recon-integer-fast/`
(`screen.json`, `verification.json`, `native/native-timing.json`).
The chroma-only transform shortcut was rejected after neutral native timing.
Full21 TRAIN Fast+.0094 is complete:90 legal/gated points (3 pilot reuses,
87 fresh), including all six noise families. Natural mean PSNR/V1 BD improves
1.7001%/1.9482% versus current Fast; all five class means improve both metrics.
Individual V1 regressions: lowlightPP+1.2790%, citynight+.2293%, staticOTW+.1859%;
PSNR only regresses on staticOTW+.1108%. Worst noise best/fixed PSNR losses
.05745/.05716dB; V1 losses.23342/.27149points. These are disclosed tradeoffs.
Direct TRAIN versus adopted Default: PSNR+2.6480%, V1−2.4187%.
Evidence `work/av1-post-demo-speed/recon-integer-fast-fulltrain/`
(`summary.json`, `verification.json`).

Root independently verified all90 TRAIN stream hashes, identities, caps and
certificates. All68 fresh VAL points completed and passed own/libdav1d/aomdec
against reconstruction, with all-frame V1, frozen grids and300/240/250 frames.
No held-out tuning. Natural10 mean PSNR/V1 BD versus previous Fast is
−1.9895%/−1.0773% (medians−1.2386%/−1.9964%). Airport PSNR improves9.2028%
but V1 regresses6.4699%; crowd regresses.3813%/1.6447%. Eight of ten improve V1.
Worst incremental fixed-rate noise losses are.02104dB/.28332 V1 points.
This overall improvement with disclosed losses is adopted into Fast only.

Updated direct VAL versus adaptive Default: PSNR+3.2804%, V1+2.2965%; versus
SVT M12: PSNR+11.5447%, V1−2.3769%. Medians versus SVT are+1.5660%/−4.4676%.
Excluding the previously identified flat homes390 curve, SVT means are
+13.6718%/+.3373%; do not claim broad parity. All comparisons are reliable.
Evidence `work/av1-post-demo-speed/recon-integer-fast-val/`:
`summary.json`, `verification.json`, `completion.json`, `audit.py` and68 records.
The opening section records the previous Fast baseline; this section supersedes
its headline comparisons. Browser source4e06a4e is built/served with both new Fast presets;8 WASM/native/standard cases pass.

## Exact ARM kernel update

Subsequent `b241a80` preserves Fast packets/reconstruction and reduces native
CPU a further3.625%body/3.032%crowd/3.110%static versus6a31a31 in three150f pairs.
See [dsp.md](dsp.md). The reference ratios below predate this kernel; they have
not been remeasured and should not be relabeled as current post-kernel ratios.

## Nearby-rate SVT CPU comparison before the variance kernel

Frozen source75adc95 with explicit current default/fast parameters, native Orin
core3 fixed1.728GHz, three balanced150frame rounds; no quality metric inference:

| TRAIN clip | SVT M12 ms/frame | Default / SVT CPU | Fast / SVT CPU |
| --- | ---: | ---: | ---: |
| bodycam_bc1 | 17.208 | 1.2983× | 1.1254× |
| crowd_mot17_09 | 13.414 | 1.4459× | 1.2070× |

SVT Q58 body yields325.305kbps, Q56 crowd450.901kbps; nanocodec rates differ
by at most4.47%. Both reference streams pass dav1d/aomdec, all eighteen timed
streams match their certified hashes, and our streams reuse exact prior own/
standard/reconstruction certificates. These are two nearby-rate points, not
matched-quality or broad-suite parity. Evidence
`work/overnight/cdef-agent/av1-current-svt-native/{results,summary}.json`.

## Integration and further TRAIN gate screen

Integrated91d385b host CLI with `--preset av1-fast` reproduces all150-frame
bodyBC1/crowd09/staticcam22 certified gated streams and reconstructions exactly.
CLI preset tests pass;35 tuning tests pass after bounded parallel fixed-grid API
integration. Evidence `work/overnight/av1-gated-preset-integration/verification.json`.

A TRAIN-only2x2 pilot uses adopted .05seed/.0094probe as cached baseline, testing
.1seed, .0376probe, and both. Five original natural classes,150f, one fixed legal
QP each;15 fresh points run with3 bounded workers in about90seconds. All own/two
standard/reconstruction gates pass; hashes/caps/metricprotocol independently
audited. No baseline encodes or metrics repeated. Mean matched-rate PSNR/V1
deltas: seed−.01230dB/−.32820points; probe−.01832/−.25535; joint−.04312/−.49801.
Worst V1 losses: crowd−.85576/−1.02476/−1.68378points. This is interpolation
inside cached curves, not BD-rate. Candidates remain experimental pending
native speed; no held-out tuning or promotion. Evidence
`work/av1-post-demo-speed/fast-gates-factorial/{identity,summary,verification}.json`.

A broader5class nearby-rate native comparison of adopted Fast AV1/HEVC versus
SVT M12 RTC is prepared by motion agent. Native91d385b CLI build is live;
HEVC .05preset decision waits for all70 held-out points. Exact HEVC odd-row
unroll and two-accumulator prototypes were rejected as negligible Fast gains.

The aggressive gate factorial native pilot is complete: same91d385b binary,
four Latin rounds,32 timed streams and8 certified warmups with fresh own decode.
Seed.1 saves2.688%body/3.911%crowd CPU; probe.0376 saves1.091%/1.559%; joint
saves3.325%/5.359%. All paired signs improve, but quality costs above remain.
Probe-only is weaker than seed.1 on both tested clips. No promotion/full-curve
expansion yet: compare the independent quarter-stage-gain candidate first.
Evidence `fast-gates-factorial/native/{summary,results}.json`.

## Rejected planner syntax-price alternative

TRAIN bodycam streamstats show Fast uses85.7%32x32/9.6%64x64 area on BC1,
versus SVT20.2%/74.9%. Removing the hard32cap counterfactually recovers64 on
only.189%BC1/.338%Antare superblocks, so that is not the cause. Private1b1db54
adds fractional mode/MV pricing per leaf: an empirical alternative, not a
missing SVT term (SVT VLPD0 also prices partition syntax only). At scale.125,
fixed150f BC1/Antare rates fall10.2%/6.1%; cached-curve interpolated PSNR gains
.303/.557dB and V1 .443/2.670points. Four other classes have small mixedV1
deltas−.346..+.349points. These are singlepoints, not BD-rate.

Reject for Fast: native3paired150f runs slow BC1 by9.9188%, crowd6.3030%;
all6pairs slower. Four warmups match host/own/two-standard/reconstruction
certificates,12timed hashes match. BC1 coded64 area rises3.37%→33.22%,
while total skip falls62.60%→51.56%. The extra large transforms outweigh
less syntax. Full21 was prepared but never launched; no preset/public knob
promoted. Continue causal ME/prediction/skip analysis rather than a cap sweep.
Evidence `work/overnight/cdef-agent/av1-bodycam-diagnosis/` and
`av1-mode-rate-native/`. Private optional source and frozen point data retained.

## Exact retained CDEF input buffer

Encoder now retains one padded CdefSource across frames. Backing storage grows
only; every active sample/border is rewritten and kernels see only the active
plane slice, so Y/UV switches avoid allocation and redundant tail initialization.
One buffer retains1.86MB at720p versus the initial three-buffer prototype2.80MB.
Stateless decoder entrypoints still create a temporary source. No filter decisions,
thresholds or arithmetic change.

Measured in two steps: prototype89e1aad versus91d385b native3paired150f Fast
runs saves.394%body/.663%crowd/1.062%static CPU (all9pairs faster). Final41bd11b
one-buffer version versus89 saves another median.364%/.500%/.139%;2/9pairs
have tiny regressions, so do not overstate that step's precision. No direct
combined percentage is claimed. Five-class750frame packets/reconstructions
match cached own/two-standard certificates, with fresh own decode. Native
checks certify all warmup and timed streams.59AV1tests, DSP tests, strict host/
ARM/WASM SIMD128 all-target lint pass; native grow/shrink/border test passes.
Evidence `work/av1-post-demo-speed/cdef-{sampled-search,grow-only}/verification.json`.
Browser88f39072 is built/served;8 CPU-only WASM/native CQP+CBR cases
match the prior native baseline and own/two-standard reconstruction. HTTP
assets match. Evidence `work/overnight/cdef-browser-integration/`.

## Reference qualification and active seed-skip validation

Fresh pinned150f V1 reference points do not establish a general TRAIN bodycam
quality gap: at BC1 SVT325.305kbps, cached Fast interpolation is+.658dB/
+6.892V1points better; Antare at156.086kbps is−.652dBPSNR but+.258V1points.
Do not infer quality inferiority merely from different block sizes or NEW MVs.
The complete15natural×4QP current-V1 TRAIN reference set finished in235s, using
2compatiblepoint reuses and58fresh SVT points; no Fast measurements repeated.
Evidence `cdef-agent/av1-bodycam-diagnosis/*reference-v1.json` and
`cdef-agent/svt-train15-v1/`.

Seed.1 (instead of.05) full21 TRAIN completed90points:85fresh/5certified pilot
reuses. Natural15 PSNR/V1 BD+0.9747%/+1.2790%; allclassmeans<3%, worst V1
clip crowd027+3.385%. Worst fixed noise loss.884V1points, worstbest.155points.
Native CPU−2.688%body/−3.911%crowd from four Latin rounds. Candidate is
validated unchanged on68fresh12clip held-out points at300/240/250frames.
All packets, frame counts, own/two-standard reconstruction gates and legal rates
passed the independent audit. Incremental PSNR/V1 BD+1.0182%/+1.1093%,
V1 median+.4391%; worst crowd051+4.0346%. Worst fixed VAL noise loses
.00553dB/.02815V1points; best high-noise PSNR loses.000165dB.
Adopted in Fast after these results: the native CPU savings justify the measured
quality cost. Direct VAL versus Default+4.3844%PSNR/+3.4508%V1; versus
SVT+12.5997%PSNR/−.6897%V1 (median+3.0353%/−3.6516%).
Native five-class parity checkpoint predates this and the exact copy/CDEF changes;
no updated combined CPU ratio is claimed. Evidence `work/av1-post-demo-speed/seed010-{train21,val12}/`.

Preset integration check: five original-class150f CLI streams and reconstructions
exactly match the frozen seed.1 pilot certificates; fresh own decode also matches.
Preset parsing tests and formatting pass. Evidence
`work/overnight/seed010-integration/verification.json`.

Browserfeefca5 now deploys the seed.1 preset. Eight CPU-only WASM/native
CQP/CBR cases pass own and both standard decoder checks; served HTML/JS/WASM
match the verified build. Evidence `work/overnight/seed010-browser-integration/`.

## Updated accepted-preset native checkpoint

Source d912cfc (seed .1, retained CDEF buffer, exact ARM HEVC copies) was built
once on Jetson, SHA c0254f6d57df95de022411d038fab893a354fc5c6862a1096f353567901e34a4.
Five TRAIN classes,150f, three balanced rounds at core3/1.728GHz: AV1 Fast/SVT
CPU ratios body1.03825, crowd1.10046, lowlight1.06606, pan1.12971, static1.12048;
geometric mean1.09045. HEVC mean1.15273. All10 actual-rate ratios are within10%.
No quality scoring/calibration repeated:15 warmups match cached certificates,
10 fresh own decodes match recon, and all45 encode-only timed hashes match.
This is current accepted performance, not the experimental CDEF candidates and
not matched-quality parity. Evidence `work/av1-post-demo-speed/current-fast-reference-native/`.

A separate existing key-step200 (versus240) two-point TRAIN pilot did not explain
the remaining quality gap: at candidate actual rate, MEVA PSNR−.0163dB/V1+.0544,
PP22−.0381dB/−.1497V1. Both150f own/two-standard/recon checks and full-frame V1
pass. No wider sweep/native timing/preset change: extra key bits alone do not
produce a useful sequence gain. Evidence `work/av1-post-demo-speed/key200-pilot/`.

## CDEF research checkpoint — 2026-11-08

Accepted Fast remains seed.1; none of the following CDEF policies is adopted.
All experiments use the pinned full-frame V1 protocol, own/two-standard/recon
checks and original source caps. TEST remains sealed.

**Joint UV-model/strong-luma candidate (private986df16):** UV quantizer blend1,
per-SB strong primary15, variance_min300, noise guard1, period4. Full21 TRAIN:
90 points (83 fresh,7 exact pilot reuses), PSNR/V1 BD−.3565%/−3.5251% versus
seed.1. Follow-up12 VAL:67 legal scored points and one original over-cap point
retained without quality scores; natural10 PSNR+11.5248%/V1−1.8566%.
OTW390 PSNR BD+108.38% is a real reliable-curve loss. At Q126 the identical
keyframe develops Y/U/V PSNR losses .316/.864/1.848dB; YUV−.5756dB.
Six fixed-frame LPIPS worsens18.06% at8.934% less bitrate; V1 nearly unchanged.
Held back despite native15 joint/baseline CPU mean .96215 and provisional
14-nearby-rate joint/SVT mean1.03848. Most broader timings have one round;
not whole-suite parity. Root's provisional integration preset edits were removed.

Evidence: `work/av1-post-demo-speed/cdef-joint-seed010-{train21,val12}/`,
`cdef-joint-integration/decision.json`, and
`work/overnight/cdef-agent/{otw390-val-audit,av1-cdef-joint-native15}/`.

**Causal TRAIN factorial:** homes432 Q126,300frames, baseline/UV-only/strong-only/
joint, four fresh gated points. UV-only uses .4205% more bits but loses.213/.338dB
U/V, growing to.295/.449dB in the last150frames. Strong-only uses3.542% fewer
bits, U/V−.0055/−.0087dB, V1+.147. Root verified all packets, rates and references.
At this QP legacy UV strength is(1,0); blend1 turns it off in every P-frame.
SVT nearbyQ27 also models UV off but periodically searches and actually chooses
UV15. Quantizer-only UV modeling misses this periodic correction; inherited
reference error is a plausible missing input, not a header-proven sole cause.

Six fixed TRAIN LPIPS frames: baseline .01662218; UV-only .01661435 (−.047%);
strong-only .01757437 (+5.728%, absolute+.000952); joint .01784160 (+7.336%).
These are same-QP diagnostics, not matched-rate downstream accuracy. The
UV model explains chroma drift here but not all joint spatial perceptual loss.
Evidence: `work/av1-post-demo-speed/otw432-long-cdef-{factorial,lpips}/` and
`work/overnight/cdef-agent/train-uv-transition-audit/`.

**Strong-luma-only, legacy UV retained:** full21 TRAIN90 fresh150f encodes,
45 complete packet+recon matches reuse certified joint metrics/gates,45 fresh
gates/scores, zero exclusions. Mean PSNR/V1 BD−1.5262%/−.9512%; body V1+.9723%,
other class means improve. Worst fixed/best noise V1−.61333/−.50388points;
PSNR−.03378/−.04655dB. Native three paired rounds: body CPU−5.634%, pan−4.017%,
all pairs faster. Longer homes432 Q126 costs1.785% CPU (mixed pair directions).
All warmups and timed packet hashes match certified host results.

Follow-up12 VAL completes68 fresh encodes:28 full-hash score/gate reuses,
39 fresh legal scores and one over-cap original London-noise Q145 (1248.8747
versus1248.2kbps), gated/retained/unscored. Natural10 PSNR/V1 BD+.96739%/−.23301%,
medians−.5704%/+.0703%, all reliable. Body/lowlight V1 costs1.326%/1.431%;
crowd improves4.851%. Both noise families improve best/fixed quality. OTW390
still costs23.8245% PSNR BD/2.1104% V1. Prior joint VAL informed UV removal;
this follow-up is explicitly not untouched validation. No further VAL tuning.

OTW390 Q126 strong-only uses9.90% fewer bits, Y/U/V PSNR−.2971/+.0069/−.0283dB;
UV drift is fixed but sampled LPIPS still worsens15.52%. Two certified baseline
points bracket3555.24kbps: log-rate interpolated LPIPS .0475306 versus strong
.0527786 (+11.04%, absolute+.005248). This is six-frame interpolation, not BD
or a measured equal-rate encode. Candidate remains unselected pending a better
low-quantizer policy. Root independently audited all68 packets/rates/clean refs
and original reuse certificates, including the unscored exclusion.
Evidence: `work/av1-post-demo-speed/cdef-strong-only-seed010-{train21,val12}/`,
`work/overnight/cdef-agent/strong-only-{homes432,body-pan}-native/`, and
`otw390-{strong-only-val-audit,matched-rate-lpips}/` under the same cdef directory.

**Periodic UV source-error prototype (privatebc7ae2b, docsaf3371b):** default-off
periodic off/model/15 UV search, max-noise sigma1 guard, reused chroma scratch.
60 AV1 tests/strict lint pass; default-off stream exact. Fixed TRAIN pilot versus
strong-only: MEVA+.474V1, PP22−.365, homes432−.203; guarded noise packet/recon
exact. No wider sweep/promotion: source-SSE selection is not consistently better.
Evidence `work/overnight/cdef-agent/uv-periodic-search/`.

**Next TRAIN-only prototype:** registered continuous model-based cap on strong
primary. Actual legacy modeled Y strengths: homes432Q126(1,0), PP22Q152(2,0),
MEVAQ222(4,1), bodyQ241/panQ238(5,1). Fixed strong15 replaces all with(15,0).
Model scale3 is derived from retaining measured body/pan primary15; caps homes
at3, PP22 at6, MEVA at12, without extra filter passes/bits/buffers. Default0
inherits current uncapped behavior. Pilot uses TRAIN homes300f/PP22/MEVA and
exact body/pan parity; no threshold chosen from VAL. Design evidence:
`work/overnight/cdef-agent/strong-model-cap-design/audit.json`.

## Adopted modeled strong-luma CDEF cap (scale 3) — 2026-11-08

`presets/av1-fast.toml` now adds per-superblock CDEF with a strong luma primary
(15) capped at 3× the modeled primary (`av1.cdef_local_strong_model_scale=3`,
implementation a410a6a, adopted 7c06321). Default is unchanged (scale 0).

| Comparison | PSNR-YUV BD | VMAF-v1 BD |
|---|---|---|
| TRAIN natural15 vs previous Fast | −0.711% | −0.454% |
| TRAIN vs SVT M12 (previous Fast) | +0.057% (+0.658%) | −2.039% (−1.710%) |
| Follow-up VAL natural10 vs previous Fast | +0.165% | −1.000% |
| Follow-up VAL vs SVT M12 (previous Fast) | +12.849% (+12.600%) | −1.683% (−0.690%) |

- Disclosure: VAL is follow-up, not untouched (prior strong-only and joint VAL
  informed the direction); scale 3 was chosen from TRAIN and frozen before VAL.
- Worst VAL clips: OTW390 PSNR +7.49% (V1 −9.71%; fixed strong15 was +23.8%),
  lowlight_bdd_00ce95b0 +2.78%/+3.22%. Class PSNR: crowd −2.4, pan −2.2,
  bodycam +0.2, lowlight +1.3, static +1.75.
- Noise (clean references): every VAL best/200k/400k delta improves on both
  metrics (London high noise V1 +2.4–3.5 points). TRAIN: statics gain
  0.2–0.35 dB/0.6–1.2 V1; pan_jaad_0147 noise loses up to 0.05 dB/0.6 V1.
- One VAL point excluded over the source cap (London noise-low Q145), retained.
- CPU: body/pan packets equal fixed strong15 (native −5.6%/−4.0% vs previous
  Fast); other classes not re-timed. No new native measurement.
- Gates: TRAIN 90 pts (35 fresh, 53 hash reuse, 2 pilot) and VAL 68 pts
  (37 fresh, 30 hash reuse, 1 excluded) independently audited
  (`root-verification.json`). Integrated build reproduces frozen cap3 packets;
  default/HEVC/H.264 byte parity vs c426507; full CI incl. ARM/WASM clippy and
  checkasm; 8 WASM/native/standard CQP+CBR browser cases pass.
- Evidence: `work/av1-post-demo-speed/cdef-model-cap3-seed010-{train21,val12}/`
  (`summary.json`, `coordinator-audit.json`, `root-verification.json`,
  `integration-byte-checks.json`), browser `work/overnight/av1-cap3-browser/`.

## Structural CDEF / loop-filter speed levers for Fast — 2026-11-09 (rejected)

Goal: about -10% Fast CPU beyond the parameter floor (~0.70x Default).
Fast already runs `av1.loop_filter = 0`, so there is no loop-filter lever.
x86 callgrind, `--preset av1-fast`, QP 180, 720p (crowd_mot20_02,
lowlight_pp22_004); no Jetson timing (the J_real result ruled the strongest
lever out first). Patch: `work/ratecontrol/av1-cdef-fast-levers-wip.patch`.

| Lever | x86 instructions | Cost |
|---|---|---|
| `cdef_flat_sb_contrast` (no luma trial filter on 64x64 blocks whose 8x8 directional contrast is all low; chroma still filtered, both sets share it) | -0.05..-0.5% | +0.6% bytes at 65536 |
| `cdef_nonbase_off` (CDEF off on non-base P frames) | -2.4% / -1.7% | J_real (Fast, proxy-4) +6.1%, class and worst-1% guards fail |
| existing `av1.cdef_local_search_period` 2 / 4 (20 f) | -0.5% / -0.5..-0.9% | +0.0..+0.4% bytes |

The CDEF search (one luma trial pass plus `Units::of`) is a small part of
CDEF; the apply filter passes dominate and cannot be skipped without
quality loss. Fast's remaining CDEF cost is a kernel (SIMD) problem, not a
parameter one.

## Static recovery fix (av1-faster agent, 2026-11-11)

`tests/static_recovery.rs` now also runs av1-fast. Before this fix,
av1-fast never recovered from a starved key: the static half stayed at
32.6 dB against 41.9 steady for the rest of the stream (Default: 43.8 after
the key). Bisecting each av1-fast line on top of Default found one cause,
`av1.inter_tx_split` 0. Under TX_MODE_LARGEST a refined 64x64 block codes a
64x64 transform, which keeps only the low 32x32 frequencies (AV1 §7.13.3),
so the reuse term's finer step could not restore the detail. A second cause
appears with `av1.partial_forward` 2 (the av1-faster lever), which drops the
high frequencies of 32x32 and 64x64 residuals.

Fix (nc-av1): a block quantised finer than the frame (`refining_block`)
gets the full forward transform. When the split search is off, frames with
`delta_q_present` signal TX_MODE_SELECT, and only refined 64x64 blocks split
into four 32x32 transforms. av1-fast now recovers to 43.0 dB.

Cost: Default streams are identical (crowd_mot17_09, static_cam22,
bodycam_bc1; 150 f, CBR 600). av1-fast with nothing to refine
(`persist.reuse` 0) gives identical streams and -0.02% x86 instructions.
With the reuse term on, x86 instructions rise +1.6% on crowd_mot17_09,
+1.5% on static_cam22 and +2.0% on lowlight_city_night: the refinement now
codes the detail it asks for. J_real vs before (k 0, same params):
proxy-6, 150 f: -0.7% (PSNR-YUV -0.7, VMAF v1 -0.1, MS-SSIM -1.3,
worst-1% PSNR-Y -0.6), no guard; VAL-proxy-5, 150 f, full gate: -2.9%
(PSNR-YUV -3.3, VMAF v1 -1.2, MS-SSIM -4.6; bodycam_airport -14.0%,
static_otw_homes390 +2.2%), no guard. Jetson (CBR 600, chart clips, three
interleaved runs): av1-fast 17.96 -> 17.98 -> 17.96 ms per frame (base / fix
/ base), and with `persist.reuse` 0, 17.38 / 17.35 / 17.39.
