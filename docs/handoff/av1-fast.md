# AV1 fast preset

`presets/av1/fast.toml` preserves the thirteen measured early-residual and
motion controls, selects chroma−24/noise scale2, and enables gated integer
probes at .0094. CLI users select
`--codec av1 --preset fast`; browser Fast selects the same file. Historical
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

External evidence under `~/nanocodec-data/work/overnight/cdef-agent/`:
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

Integrated91d385b host CLI with `--codec av1 --preset fast` reproduces all150-frame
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

`presets/av1/fast.toml` now adds per-superblock CDEF with a strong luma primary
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
x86 callgrind, `--codec av1 --preset fast`, QP 180, 720p (crowd_mot20_02,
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

## Static recovery fix (AV1 Faster agent, 2026-11-11)

`tests/static_recovery.rs` now also runs AV1 Fast. Before this fix,
AV1 Fast never recovered from a starved key: the static half stayed at
32.6 dB against 41.9 steady for the rest of the stream (Default: 43.8 after
the key). Bisecting each AV1 Fast line on top of Default found one cause,
`av1.inter_tx_split` 0. Under TX_MODE_LARGEST a refined 64x64 block codes a
64x64 transform, which keeps only the low 32x32 frequencies (AV1 §7.13.3),
so the reuse term's finer step could not restore the detail. A second cause
appears with `av1.partial_forward` 2 (the AV1 Faster lever), which drops the
high frequencies of 32x32 and 64x64 residuals.

Fix (nc-av1): a block quantised finer than the frame (`refining_block`)
gets the full forward transform. When the split search is off, frames with
`delta_q_present` signal TX_MODE_SELECT, and only refined 64x64 blocks split
into four 32x32 transforms. AV1 Fast now recovers to 43.0 dB.

Cost: Default streams are identical (crowd_mot17_09, static_cam22,
bodycam_bc1; 150 f, CBR 600). AV1 Fast with nothing to refine
(`persist.reuse` 0) gives identical streams and -0.02% x86 instructions.
With the reuse term on, x86 instructions rise +1.6% on crowd_mot17_09,
+1.5% on static_cam22 and +2.0% on lowlight_city_night: the refinement now
codes the detail it asks for. J_real vs before (k 0, same params):
proxy-6, 150 f: -0.7% (PSNR-YUV -0.7, VMAF v1 -0.1, MS-SSIM -1.3,
worst-1% PSNR-Y -0.6), no guard; VAL-proxy-5, 150 f, full gate: -2.9%
(PSNR-YUV -3.3, VMAF v1 -1.2, MS-SSIM -4.6; bodycam_airport -14.0%,
static_otw_homes390 +2.2%), no guard. Jetson (CBR 600, chart clips, three
interleaved runs): AV1 Fast 17.96 -> 17.98 -> 17.96 ms per frame (base / fix
/ base), and with `persist.reuse` 0, 17.38 / 17.35 / 17.39.

## AV1 Fast vs SVT-AV1 M12, stage by stage (av1-fast-speed, 2026-11-13)

Goal: Fast at or below M12's CPU (chart: Fast 64.0 / 151 fps, M12 70.9 /
182 fps on Jetson / x86), keeping as much of the BD lead as possible. Data
`~/nanocodec-data/work/av1-fast-speed/` (`cg.sh`/`cg3.sh`/`cgsvt.sh`
callgrind on the chart's three timing clips, CBR 600 kbps, 1 s buffer, one
key, 720p; `cmpP.py` = P frames as (60-frame run - key-only run) / 59;
`calls.py` call counts and instructions per call; Jetson
`~/nanocodec-data/work/av1-fast-speed/` `jbins.py`, `pcsample.py`).

x86 instructions, P frames (M per frame; stage grouping by symbol name,
`cmpstages.py`, so "partition planning" includes the mode-decision variance
kernels, which the planner and `Measurer` share):

| P frames | bodycam ours | M12 | lowlight ours | M12 | crowd ours | M12 | mean ours | mean M12 |
|---|---|---|---|---|---|---|---|---|
| input / pre-analysis | 2.3 | 1.0 | 2.4 | 1.0 | 2.4 | 1.0 | 2.4 | 1.0 |
| motion search (HME + full-pel) | 9.4 | 5.4 | 2.4 | 1.6 | 5.6 | 3.1 | 5.8 | 3.4 |
| partition planning + variance | 8.4 | 4.4 | 6.5 | 2.6 | 7.1 | 3.9 | 7.3 | 3.6 |
| sub-pel + mode decision | 4.8 | 8.8 | 3.0 | 5.0 | 5.3 | 8.2 | 4.4 | 7.3 |
| prediction / MC / recon | 4.3 | 4.9 | 2.6 | 2.4 | 3.6 | 5.7 | 3.5 | 4.3 |
| transform + quant + distortion | 8.5 | 12.4 | 7.7 | 8.1 | 8.7 | 9.7 | 8.3 | 10.1 |
| coefficient / mode costing | 2.2 | 0.8 | 1.6 | 0.4 | 2.3 | 0.8 | 2.0 | 0.7 |
| entropy coding | 4.7 | 2.4 | 3.8 | 2.6 | 3.7 | 2.5 | 4.1 | 2.5 |
| CDEF (search + filter) | 15.8 | 8.6 | 4.2 | 2.7 | 9.3 | 6.1 | 9.8 | 5.8 |
| control / other (block glue) | 9.9 | 1.5 | 7.7 | 0.9 | 10.1 | 1.6 | 9.2 | 1.3 |
| total (incl. intra, memset) | 73.4 | 54.6 | 44.6 | 29.8 | 61.0 | 46.7 | 59.7 | 43.7 |

Key frame (one per 150): ours 633 / 909 / 746 M instructions, M12 235 /
373 / 388 M (bodycam / lowlight / crowd), i.e. 5.1 vs 2.2 M per frame over
150 frames. Our key is also 3-8x M12's bytes (rate control), so it codes
far more coefficients.

What the counts say (calls over 60 frames, bodycam unless noted):

- **We code more, smaller blocks.** 64k coded blocks vs M12's 44k
  (`write_modes_b`), 114k coefficient blocks written vs 64k; lowlight P
  frames 719 blocks / 1487 quantised transforms per frame vs M12's 530 /
  619 (M12 codes 88 64x64 transforms per lowlight frame). The per-block glue
  (`code_block`, `code_plane`, `mode_bits`, MV stack, partition symbols, the
  range coder in `end_frame`) is flat in every profile (no line above
  0.5% of a frame): it scales with the block and symbol count, not with one
  hot spot. This is the "control / other" and most of the entropy row.
- **CDEF filters as many blocks as M12, at 1.65x the instructions per
  block on x86 and about 4x the time on the Jetson.** Luma: ours 476k 8x8
  calls at 729 instructions (+147 in `cdef_filter_block_at` dispatch) vs
  M12's 443k at 442 (`cdef_8xn_native_s1`). Jetson pcsample, bodycam,
  share of the run: ours `block8_interior` 8.4%, `block4_interior` 3.8%,
  `find_dir` 3.5%, glue (`apply_cdef`, `cdef_filter_block_at`,
  `cdef_filter_each_block`) 3.4%: 19.2% of 11.5k samples; M12 7.9% of 10.7k
  (8xn 2.2%, 4xn 2.2%, `cdef_dir_from_lines` 2.0%, `cdef_frame` 1.6%). At
  equal frame time that is about 12% of our bodycam time (crowd: CDEF 11%
  of ours). Kernel lead for Astra in [av1.md](av1.md).
- **Input reading is not equal on the Jetson.** Our CLI reads the YUV with
  `read` (64 KiB buffer): `read` 5.5-6.4% plus the row copy 1.3-1.6% of
  our samples (crowd, bodycam; 2.7% + on lowlight); SVT maps the file
  (`mmap_read_input_frames`, ~1%). `dd` of the clip on core 3 costs 0.33 ms
  per frame at one-frame blocks (0.48 at 8 KiB), so about 2-3% of Fast's
  Jetson CPU time is input copy that M12 does not pay in the chart's
  rusage timing. Only a mapped input avoids it, which needs `unsafe`
  outside nc-dsp/nc-capi (owner decision), or the chart could time both
  encoders from a pipe.
- Where we spend less than M12: sub-pel and mode decision, P-frame intra,
  prediction, transforms.

Plan: (1) the M12 key frame (DC-only intra, `av1.keyframe_intra_modes` 0,
as AV1 Faster) on Fast; (2) the CDEF NEON/AVX2 kernels (Astra); (3) the
input path (coordinator / owner); (4) fewer, larger P blocks (planner
values: tuner); exact glue cuts are ~1% each (the av1-faster-struct
findings hold for Fast).

### Landed: DC-only key frames on Fast (2026-11-13)

`av1.keyframe_intra_modes` 0 (M12 and AV1 Faster both code key frames with
DC_PRED only). Key frame 633 / 909 / 746 -> 355 / 483 / 419 M x86
instructions (bodycam / lowlight / crowd); at the chart's 150 frames x86
-3.8% instructions, Jetson -2.0% (`jbins.py`, CBR 600, three rounds:
16.07 -> 15.75 ms; lowlight 13.53 -> 13.29, crowd 15.51 -> 15.13, bodycam
19.16 -> 18.84). The smooth/Paeth set (value 1) saves a third of that
(Jetson -1.0%). Pool levels, rotation 2026-11-13, k 0.6 with dCPU -2.6
((2 x Jetson + x86) / 3): L1 -1.36%; L2 quality +0.9% (static +2.9%:
static_london_bus +10.6%, a fixed camera whose key frame is the reference
for the whole clip; the rest of the class +0..+2.4%); L3 quality +0.25%
(static -0.1%); L2+L3 pooled J **-1.01% [-1.43, -0.48], BETTER**, no
guards. `final-check` not run separately: a one-parameter preset change,
and the screen's L3 is that check on the same draw.
Chart refresh at de63c65f (`chart_refresh.py`): AV1 Fast -45.2% @ 64.0 /
151.2 fps -> **-44.9% @ 65.2 / 165.8 fps** (Jetson / x86); M12 -34.9% @
70.9 / 182.1. Same x86 session: Fast 1.232x M13's time. The x86 step
(+9.6%) is more than the -3.8% instructions: part is the session's
footing, so read it as about -4..-10%. Remaining gap to M12: Jetson 8%,
x86 9%.

## Encoder speed, Default and Fast, Jetson-first (av1-enc-speed, 2026-11-13)

Data `~/nanocodec-data/work/av1-enc-speed/` (host `cg.sh`/`cg3.sh` callgrind,
`ident.sh` byte identity of every codec default and shipped preset; Jetson
`jprof.sh` perf profile, `stagetab.py` stage table, `jcyc.py` cycles A/B).

Jetson profile at d0bb84bf (chart clips, 150 f CBR 600, core 3, M user
cycles per frame, 3-clip mean): AV1 Default 40.5, Fast 25.8, HEVC Default 33.9.

| stage | Default | Fast | HEVC Default |
|---|---|---|---|
| transform + quant | 6.0 | 3.6 | 4.8 |
| MC / prediction / copies | 5.3 | 3.5 | 9.1 |
| inter decision (ranking, sub-pel) | 5.0 | 2.1 | 4.0 |
| block glue | 4.3 | 3.2 | 2.5 |
| CDEF | 3.7 | 4.1 | - |
| other (mostly trellis `level_rates`) | 3.4 | 1.2 | 2.0 |
| planner | 3.1 | 2.3 | 3.1 |
| coefficient / mode pricing | 2.5 | 0.9 | 0.5 |
| HME + full-pel ME | 2.3 | 2.3 | 2.5 |
| deblock | 1.5 | - | 0.6 (+SAO 1.1) |
| entropy writing | 1.4 | 1.4 | 1.5 |

Default's trellis is 6-11% of its cycles (lowlight most); its key frame
(directional set) is 1.1-1.6 G x86 instructions, ~6-9% of a 150-frame run.
AV1 `mode_bits` costs 423 x86 instructions per call against HEVC's 103.

Landed (exact, 52/52 identical streams over every codec default and preset):
`mode_bits` reads the cached reference list in place; the single-survivor
trellis does not price tail extensions that cannot beat the survivor
(shared: HEVC Default -0.7% x86 too); MV component costs cached between
writes. Jetson: Default 40.44 -> 39.76 (-1.7%), Fast 25.76 -> 25.29 (-1.8%).

Then (each landed alone, exact, 52/52 identical):
- b076edc4 coefficient cost (`CoeffCdfs::cost`) in one reverse pass (signs
  and Golomb remainders priced with their magnitudes; tested equal to
  `write` into a `BitCounter`): Default 39.73 -> 39.22 (-1.3%), Fast 0.
- bbc9a4f6 trellis zero steps priced directly (the generic `zero_step`
  went through `level_rates` on a one-element slice) and the DC sign cost
  once per block: Default 39.23 -> 38.53 (-1.8%; instructions -2.9%).
- 47b0e096 the same zero-step pricing ported to AV2 (AV2 Default x86 -0.35%).

Cumulative Jetson (chart clips, 150 f CBR 600, perf user cycles, min of 3):
AV1 Default 40.44 -> 38.50 M cycles per frame (-4.8%), Fast 25.76 -> 25.25
(-2.0%). x86 instructions: Default -1.7..-2.0%, Fast about -0.3%.

Tried, measured, dropped (Jetson user cycles got worse although x86
instructions fell): the frame's `SymbolWriter` reusing its buffers across
frames (Default +0.8%, Fast +0.3%; the realloc copies are 0.35-0.9% of x86
instructions); a level map kept in `CoeffCdfs` and cleared entry by entry
instead of a 1156-byte zero map per block (Default +1.4%, Fast +1.4%).

Stopped here (two consecutive items under 1%). Remaining Jetson shares
after these (Default lowlight / crowd; Fast crowd): `trellis_quantize`
self 6.6 / 3.7 (the trellis framework and candidate set, single
survivor), `CoeffCdfs::cost` 5.2 / 2.3 (transform-split trials, key-frame
leaf and mode RD), `code_block` glue 3.5 / 3.4; 4.0, deblock `av1_edge`
3.3 / 3.1, CDEF 4.5 / 6.8; 10.4, variance/sub-pel kernels ~10, memcpy
2.4-3.6 (input read, CDEF source rows, prediction copies). Kernel items
(CDEF, deblock, quantize, variance) are Astra's. The Default key frame
(directional set, 1.1-1.6 G x86 instructions) is ~6-9% of a 150-frame
run: its levers are parameters (`av1.keyframe_*`, tuner).

Tried, not kept: NEON low-frequency forward with the pruned 32/64-point
graphs and zero-filling only the unwritten coefficients: -0.4% Fast cycles,
instructions -0.04% (LLVM already drops the unused outputs on NEON; the
gain is the smaller memset). Handed to the coordinator for Astra (nc-dsp).


### Astra quantiser comparison (2026-11-14)

[NEON quantiser reference ratios and whole validation](astra-neon-quant.md): power-of-two steps exposed a scalar fallback, and exact vector shifts reduced isolated cycles54–73%. The candidate was not adopted: whole Default results were mixed and lowlight Fast regressed in all three paired rounds. Scalar/checkasm and stream/reconstruction/decode identity passed. General-step small-block gaps remain; reference quantisation has a different approximation and output contract, explicitly documented in the report.
### AV1 Default against HEVC Default: where the extra pricing and glue go (2026-11-14)

x86 callgrind, per P frame (60 f minus the key-only run), crowd_mot17_09
720p CBR 600, after the exact pieces above:
- Pricing: AV1's extra is decisions HEVC Default does not take, not slower
  code. Transform-split trials (`tree_transform_cost`) 2.4 M instructions
  per P frame (5.1 M on lowlight_city_night); P-frame intra RD 0.7 M; the
  key frame's residual RD 590-700 M per key (about 4-5 M per frame over
  150 frames). Levers and their Jetson cycles / L1 J are in
  [tuning.md](tuning.md) ("AV1 Default speed levers").
- `mode_bits` + `inter_mode_bits` 2.65 M per P frame (about 370
  instructions per call; HEVC's `mode_bits` 103). The MV component cost
  cache (232bfdcb) refills after every coded NEW vector (14k writes per 60
  f), so on x86 it is not cheaper (380 vs 306 per `MvCdfs::bits` call); on
  the Jetson reverting it is +0.26% Default / +0.05% Fast cycles (noise), so
  it stays.
- Glue: `code_block` 32.5 M inclusive, of which `code_plane` 22.5 M
  (trellis 8.5 M, transforms), CDEF 10.2 M, `end_frame` 2.3 M, MV stack
  1.4 M. No per-call cost-table rebuilds or CDF snapshots: CDF costs are
  cached per CDF state and the CDF context is cloned once per frame
  (`CdfContext::clone` 0.05%).
- memcpy (x86 Fast, about 1 M instructions per frame in all): Vec realloc
  copies 13.7 M / 60 f (reuse measured worse on Jetson cycles, above),
  input `read_frame` 11.4 M, `CdefSource::fill_rows_to` 10.3 M (CDEF reads
  unfiltered pixels while writing filtered ones: needed), `commit_frame`
  4.2 M, `CdfContext` clone 3.3 M. None is over 0.3%.

### Astra variance and SAD baseline (2026-11-14)

[NEON variance and SAD reference comparison](astra-neon-diff-reference.md)
closes the baseline item without a runtime trial. Across tested shapes,
strides and patterns, worst current/reference cycle ratios were variance
1.091× libaom / 1.136× SVT, SAD 1.105× / 1.091×, and SAD x4
0.985× / 0.959×: none meets the required 1.2× gap. The actual hierarchical
search also beat native SVT (even-row eight-candidate grid: 2193 versus
2519 cycles). All output checks passed. The report separates sampled
Jetson shares from host call counts and native from composed reference
contracts. Subpel is a separate investigation; no whole-encoder speed
claim follows from this baseline.


NEON AV1 deblock mask-class trial closed (2026-11-14): candidate `0f70bbc5`
was shelved after its one whole-encoder attempt. Three-clip aggregate minima:
Default +0.152% cycles, Fast -0.262%; paired aggregate medians +0.510%/+0.287%.
The trial misses the 0.5% adoption threshold; no runtime landed and no Fast
speed gain is claimed. All six short identity gates and full NEON/AVX2
checkasm pass. [Baseline, source lead, measurements and limits](astra-av1-deblock-neon.md).

## Shared encoder CDF trial (2026-11-14)

The [shared CDF adaptation trial](astra-encoder-cdf.md) was exact but rejected:
whole Jetson AV1/AV2 encoding and the AV1 decoder guard regressed. Runtime unchanged.
