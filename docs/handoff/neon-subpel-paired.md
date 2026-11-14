# Even-phase NEON dot-product subpixel variance

Candidate `2eccf29d`, baseline kernel `c76c8a2a`, 2026-11-14. The single
whole-AV1 attempt meets the 0.5% aggregate cycle threshold in Default and Fast.
Adopted after all shared-codec identity guards passed with no material
aggregate regression; the mixed small effects below are retained.

The shared prediction-variance API returns SSE and signed source-minus-prediction
sum. Bilinear filtering rounds to bytes after both horizontal and vertical
stages. The candidate retains public/private extent checks, odd phases and the
horizontal-only path. For widths 16/32/64 and even phases with vertical filtering,
it follows pinned SVT-AV1 4.3.0's independent column accumulators and two-row
schedule, with an extra final row for odd heights. No approximation or new
assembly is involved. Fractional searches use full block height; the nearby
half-height sampling applies to whole-pel variance only.

A tiny native probe mechanically extracted the production bodies and called
libaom 3.15.3 and SVT-AV1 4.3.0 NEON and dotprod symbols directly. nc signed
sum/SSE matched scalar; reference SSE and normalized variance also matched.
4096 all-phase/reference blocks plus 4608 odd-height scalar cases passed at both
compact unaligned strides and frame stride 1280. The permanent tight-window test
now includes heights 3, 7, 15 and 63 as well as 1, 4, 16 and 64.

The same frozen binary contains original and candidate functions and four
reference arms. Exclusive Orin CPU3 timing used three alternating C/2C rounds,
C=5000, with stride1280. Counts exclude public geometry validation and gathering.
Representative raw SSE/sum costs:

| Shape / eighth-pel phase | Original cycles | Candidate cycles | Change | Candidate / SVT dotprod |
|---|---:|---:|---:|---:|
| 16x16 / 4,4 | 83.9 | 74.5 | -11.2% | 0.989 |
| 16x16 / 2,6 | 97.0 | 85.7 | -11.7% | 0.973 |
| 32x32 / 4,4 | 266.0 | 226.1 | -15.0% | 0.895 |
| 32x32 / 2,6 | 353.0 | 277.2 | -21.5% | 0.988 |
| 64x64 / 4,4 | 1251.8 | 815.8 | -34.8% | 0.952 |
| 64x64 / 2,6 | 1395.2 | 1073.7 | -23.0% | 1.001 |

Reference APIs additionally normalize sum squared by block area, so the ratio
is scoped to these interfaces. The original still exceeded 1.2x the best
reference in the initial screen despite doing less final arithmetic. The
unchanged horizontal path varied -3.3% to +4.8%; no gain is claimed for it.
Widths16/32/64 appear in current Jetson profiles, but no height histogram was
collected. Existing host call counts are not Jetson frequencies.

Artifacts: `~/nanocodec-data/work/astra-neon-subpel/`, especially
`paired-counts.json`, `paired-summary.json`, `paired-measure.log`, `source-manifest.json`
and frozen `paired-probe` SHA256
`e7c4ea801da3520f6f893c06db80834de5296e5b6ef5fd9ce90caebe51f32e7d`.
Probe source is preserved in `probe-source/`; it is not a product example.
Strict all-target AArch64 nc-dsp and native nc-dsp/nc-checkasm clippy passed.
The production-module all-offset tight-window test passed on the Jetson. Full
NEON and AVX2 checkasm each passed 2,407,736 cases (seed 1592594996, 200
iterations). Tested source SHA256 is
`0e1e1ad9ade36967d5ce82af8348adc9f499023d448b5e3905000c0aa718389a`.
Logs are `check-neon.log`, `check-host.log` and `clippy-arm.log` in the artifact
directory. The shared encoder uses this kernel across codecs; whole validation
must include those consumers.


## Whole-encoder comparison

One benchmark-only binary (`8cea7ac7`, SHA256
`4c8550075b1777a7407d1ace16ea06f874831c57c3bd4b6622362dd40432b7ec`)
contains the frozen old module and production candidate. `NC_PIXEL_TRIAL`
selects only the three subpixel function pointers at DSP construction; there
is no hot environment read. The original module's bytes match both `c76c8a2a`
and the whole baseline `b6e5c353` (SHA256
`4cd29234e44758194e4ba702bf136cc71415c0a3a51769ac6542ba7b4ee500de`).
The candidate module matches the tested source hash above. Neither the selector
nor the frozen module is intended to land. Profiling inherits production release
fat LTO and one codegen unit; only final-link debug information was disabled.

Exclusive Jetson CPU3 measurements use 150 frames, 1280x720, CBR 600 kbit/s,
1000 ms buffer and intra period 300. Lowlight/bodycam FPS is 30000/1001; crowd
is 30. Three rounds run baseline/candidate, candidate/baseline, then
baseline/candidate. The table reports change in minimum user cycles across
those rounds, with separate paired-round evidence to expose timing variability.

| AV1 case | Default cycles | Fast cycles |
|---|---:|---:|
| lowlight_city_night | -1.000% | -1.232% |
| crowd_mot17_09 | -1.210% | -0.538% |
| bodycam_bc1 | -1.198% | -0.466% |
| Sum of three per-clip minima | **-1.143%** | **-0.704%** |
| Median of paired three-clip sum ratios | **-1.046%** | **-0.856%** |

All three paired aggregate rounds improve: Default -1.578/-0.831/-1.046%,
Fast -0.908/-0.856/-0.764%. One lowlight Default pair regressed +0.348%;
Fast bodycam's minimum reduction is below 0.5%. The adoption threshold is met
by each preset's three-clip aggregate, not asserted for every clip or pair.
User instruction minima improve for all six cases (-0.502% to -3.282%).
There was one candidate and one bounded whole sweep, with no retuning.

The separate 13-frame identity sweep passes all six AV1 clip/preset cases:
baseline and candidate compressed stream hashes match, reconstruction hashes
match, and each own decoder output matches its reconstruction. These identities
cover 13 frames; the 150-frame timing outputs were discarded and are not claimed
as 150-frame hash checks. No external-decoder check is claimed by this sweep.

Raw whole artifacts are under `~/nanocodec-data/work/astra-encoder-pixel/`:
`subpel-av1-cycles-{default,fast}/results.json`,
`subpel-av1-identity/results.json`, `subpel-binary.json` and
`subpel-build-provenance.json`. Independent recomputation from raw counts and
all six hash triples is recorded in `subpel-av1-independent-audit.json`.

### Shared-codec guards

HEVC, VP9, AV2, VVC and H.264 completed the same 150-frame three-round cycle protocol. Their
separate 13-frame identity sweeps pass all thirty shared-codec clip/preset cases, with
identical streams/reconstruction and own-decode equality. Independent raw-count
and hash checks are in `subpel-hevc-vp9-independent-audit.json` and
`subpel-av2-independent-audit.json` and
`subpel-vvc-h264-independent-audit.json`.

| Codec / preset | Sum of per-clip minimum cycles | Median paired sum ratio |
|---|---:|---:|
| HEVC Default | -0.868% | -1.259% |
| HEVC Fast | -0.486% | -0.482% |
| VP9 Default | -1.018% | -0.914% |
| VP9 Fast | -0.827% | -0.884% |
| AV2 Default | -0.420% | -0.705% |
| AV2 Fast | -0.510% | -0.393% |
| VVC Default | -0.548% | -0.565% |
| VVC Fast | -0.152% | -0.427% |
| H.264 Default | +0.038% | -0.381% |
| H.264 Fast | -0.270% | -0.175% |

All three paired aggregate rounds improve for HEVC, VP9 and AV2. HEVC Fast is
below the 0.5% adoption threshold on its own; this is a sharing guard for the
AV1-adopted kernel, not a claim that every codec meets that threshold. Per-clip
minimum changes span HEVC Default -0.178% to -1.365%, HEVC Fast -0.207% to
-0.705%, VP9 Default -0.860% to -1.280%, and VP9 Fast -0.498% to -1.108%.
AV2 has smaller mixed effects: Default minima range -0.297% to -0.595%;
Fast lowlight/crowd improve -1.262%/-0.572%, while Fast bodycam regresses
+0.176% (paired rounds +0.355%/-0.151%/+0.076%). Default minima and Fast
paired medians fall below 0.5%, so no independent AV2 threshold pass is claimed.
Raw results are `subpel-{hevc,vp9,av2,vvc,h264}-{identity,cycles-default,cycles-fast}/results.json`
in the same whole-artifact directory.

VVC Default improves in all paired aggregate rounds (-0.426/-0.616/-0.565%).
VVC Fast is smaller and mixed: paired aggregate rounds -0.427/-0.467/+0.147%,
with bodycam's minimum +0.302%. H.264 Default is effectively flat/mixed:
minimum aggregate +0.038%, paired aggregate rounds -0.381/+0.310/-0.862%,
and bodycam minimum +0.403%. No H.264 Default speed gain is claimed.
H.264 Fast's small aggregate reduction also has a positive paired round
(-0.175/-0.368/+0.653%). No broader H.264 or VVC Fast threshold claim is made.

All 36 codec/clip/preset identity cases pass. The AV1 aggregate satisfies the
requested adoption threshold in both presets; these shared-codec checks find
no material aggregate regression. Coordinator-owned post-landing conformance
remains distinct from the own-decoder identity checks reported here.
