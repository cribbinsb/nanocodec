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

## Joint CDEF candidate not selected — 2026-11-08

Private source986df16 adds default-off chroma quantizer blend; endpoint1 uses
actual chroma AC step for the UV strength model, preserving the Y model. It
combines with existing per-SB strong-luma controls (primary15, variance_min300,
noise guard1, period4) and current Fast seed .1. All controls were frozen before
full21 TRAIN, completed via motion's fixed-grid runner:90points,7pilot reuses,
83fresh. Evidence `work/av1-post-demo-speed/cdef-joint-seed010-train21/`.

Six natural150f pilot points pass all gates. Actual-rate interpolated V1 deltas
versus current Fast: PP22+.941, MEVA+1.633, BC1−.387, crowd+.988, pan+3.043,
static+.647. Noise pan-low at250.2kbps loses.0300dB/.3747V1; an initial wrong
noisy-reference score was quarantined and replaced by a clean-reference rescore
of the same certified retained stream. No additional encode or conformance run.

Joint native .1 baseline/candidate, three pairs each: BC1 CPU−5.826%, pan−7.732%,
PP22+.407% (near neutral), noise+2.611%. All8warmups match host certificates and
fresh own decode; all24 timed packet hashes exact. Noise disables strong15 but
retains per-SB modeled search, so neither quality nor CPU is inherited unchanged.
Evidence `work/overnight/cdef-agent/av1-cdef-joint-{pilot,native}/`.

Full TRAIN incremental PSNR/V1 BD: −.3565% / −3.5251%. Held-out completed
67 legal scored points plus one over-cap point retained without quality scores;
all ten natural curves are complete and reliable. Incremental PSNR/V1 BD:
+11.5248% / −1.8566%. Static OTW390 PSNR BD is +108.38%; report it rather than
excluding it from the headline. At Q126 its identical keyframe diverges over
subsequent frames: Y/U/V PSNR loses .316/.864/1.848 dB, YUV .5756 dB. Six fixed
frames show LPIPS .045686 → .053936 (+18.06%, worse), at 8.934% less bitrate.
This is a spatial diagnostic at the same QP, not matched-rate downstream accuracy.
V1 is nearly unchanged (88.285 → 88.335), so V1 alone misses this failure.

Expanded native TRAIN coverage: joint/baseline CPU geometric mean .96215 over
15 sources. Fourteen nearby-rate sources give baseline/SVT 1.08316 and joint/SVT
1.03848; most have only one balanced round, so these are provisional. Homes432
is retained in the report but excluded from the nearby-rate headline (11.63%
rate mismatch). This speed gain does not settle the conflicting quality results.

No joint preset or optional UV model was promoted. Provisional integration
preset edits were removed; main and browser retain accepted seed .1. Private
integration source fa6f759 retains only the default-off UV-model implementation.
Next: fixed 2×2 on TRAIN homes432, Q126, 300 frames: baseline, UV only, strong
luma only, joint. This diagnoses causality without tuning the VAL failure.
The per-SB luma-off alternative retains UV filtering; do not assume it disables
both. Actual chroma quantizer alone may miss inherited reference error, but
this remains a hypothesis until the factorial results arrive.

Evidence: `work/av1-post-demo-speed/cdef-joint-seed010-{train21,val12}/`,
`work/av1-post-demo-speed/cdef-joint-integration/decision.json`, and
`work/overnight/cdef-agent/{otw390-val-audit,av1-cdef-joint-native15}/`.

The 300-frame TRAIN factorial completed (four fresh gated points, Q126).
UV-only uses .4205% more bits yet loses .2129/.3384 dB U/V; losses grow to
.2952/.4494 dB in the last150 frames. Strong-luma-only uses3.5424% fewer bits,
with U/V differences−.0055/−.0087dB and V1+.1466. Joint loses.2304/.3263dB U/V.
This isolates the UV-model change as the principal chroma problem on this TRAIN
source; it does not prove the policy safe on every source. Root independently
verified all four retained packet/frame/rate/identity/certificate records.
Evidence `work/av1-post-demo-speed/otw432-long-cdef-factorial/`.
Next fixed full21 TRAIN candidate retains legacy UV and the same strong-luma
controls; no new threshold search. Its 150-frame curves do not reuse300-frame
metrics. Held-out outcomes already informed this direction and must remain
explicitly disclosed on subsequent validation.


A fixed six-frame LPIPS check of the same300-frame TRAIN factorial is more
mixed than its chroma PSNR: baseline .01662218; UV-only .01661435 (−.047%);
strong-only .01757437 (+.00095219, +5.728%); joint .01784160 (+7.336%).
Strong-only/joint use3.54/3.57% fewer bits, so this is not matched-rate LPIPS.
The UV model explains accumulating chroma PSNR loss here, but cannot alone
explain the joint spatial LPIPS loss. Fixed frames0,1,59,119,199,299, CPU
AlexNet calibratedv0.1, native-resolution BT709 limited-I420 to full RGB;
all decoded hashes match certified reconstructions. No encodes or V1 repeats.
Evidence `work/av1-post-demo-speed/otw432-long-cdef-lpips/`.


Strong-only legacy-UV Q126/300f homes432 native: median CPU+1.785% (individual
pairs−.301/+1.785/+2.079%), 10.0627→10.2424ms/frame, bitrate−3.542%.
Both warmups match factorial host packet/recon certificates and fresh own decode;
all six timed packet hashes match. Existing986 native binary reused, no build or
quality scoring. This case does not preserve the high-QP joint CPU gains.
Evidence `work/overnight/cdef-agent/strong-only-homes432-native/`.


Strong-only full21 TRAIN completed:90 fresh150-frame encodes;45 complete
packet+recon matches reuse certified joint metrics/gates,45 fresh gates/scores,
zero excluded points. Root audited every packet/frame/rate/clean-reference and
original reused certificate. Mean PSNR/V1 BD versus seed.1:−1.5262%/−.9512%.
V1 body class+ .9723%; crowd−1.2875%, lowlight−1.8375%, pan−.8385%,
static−1.7648%. Worst fixed noise V1−.61333points, best−.50388; worst fixed/best
PSNR−.03378/−.04655dB. Direct TRAIN versus SVT−.8134%PSNR/−2.6109%V1.
MEVA still costs21.399% V1 versus SVT: cached UV1-vs-strongUV0 comparison on
MEVA improves V1 BD9.704% at almost unchanged bitrate and PSNR. Thus UV
modeling has content-dependent benefits; this is not a uniform UV-off fix.
Evidence `work/av1-post-demo-speed/cdef-strong-only-seed010-train21/`.
A disclosed follow-up68-point VAL plan is prepared but awaits body/pan native
results. Prior joint VAL informed UV removal; future validation is not untouched.
