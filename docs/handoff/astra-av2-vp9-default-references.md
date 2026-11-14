# AV2 and VP9 Default: NEON reference follow-up

The November 14 Default profile shortlist is covered without another runtime
change. Current-source VP9 inverse is within 7.4% of libvpx; CDEF is faster
than SVT. The large AV2 quantization gap is confined to a power-of-two subset
whose fallback accounts for about 0.35% of sampled whole-encoder cycles
in the existing 150-frame profiles (follow-up below). It does not justify
a whole-encoder build under the 0.5% adoption gate. Previously rejected forward, gather
and VP9 MC trials remain closed.

Source baseline is `70594ad8` (profile documentation; runtime `a54cb042`).
Artifacts are under `~/nanocodec-data/work/astra-av2-vp9-reference-prep`:
`PROFILE-DECISION.md`, `source-reuse.json`, `fresh-source-manifest.json`,
`remaining-counts.json`, `remaining-provenance.txt`, and the probe build logs.
No selector or benchmark source is part of this report commit.

## Coverage and decision

Shares are the weighted Default self-time shares from the landed four-codec
profile table. Ratios below are nanocodec/reference cycles; less than one is
faster. Reused measurements are explicitly identified.

| Kernel family | Profile share | Reference result and decision |
|---|---:|---|
| VP9 forward32 columns + rows | 8.347% | Reused shared AV1 arithmetic: 3,781.7 cycles versus libaom 5,228.9 / SVT 4,824.6. No qualifying gap. |
| VP9 forward16 columns | 2.122% | Reused 711.8 versus 855.8 / 791.3. No qualifying gap. |
| VP9 quantization | 3.746% | Fresh exact power-of-two subset: 0.305–0.538× libvpx composition, which performs extra work. No demonstrated slow-nanocodec lead. |
| VP9 regular / smooth MC | 3.404% / 2.180% | Source-identical baseline reuse: width16–64 horizontal/vertical/2D 0.784–1.073× libvpx. Width4 trial already failed whole-decoder adoption. |
| VP9 loop filter16 | 2.764% | Reused median 1.010×, range 0.555–1.206× over 30 cases. Pairing already landed; marginal slow cases do not establish a new winning schedule. |
| VP9 inverse | 2.062% | Fresh 0.893–1.073× libvpx across nine transform combinations. No >1.2× gap. |
| AV2 forward32 | 5.005% | Prior balanced schedule and byte-plane trials rejected; no matching pinned AVM NEON entry. |
| AV2 forward64 | 4.222% | Reused 24,746–25,228 versus AVM C 76,911–76,998 cycles. No matching pinned AVM NEON entry. |
| AV2 CDEF8 | 3.782% | Fresh 0.762–0.947× SVT NEON; no qualifying gap. |
| AV2 deblock | 2.884% | No matching pinned AVM NEON entry; transpose and zero-gate trials already rejected. |
| AV2 inverse32 | 2.079% | Fresh 0.251–0.651× AVM C, depending on sparse corner. No matching pinned AVM NEON entry. |
| AV2 quantize_levels | 2.029% | Actual Q3 power-of-two subset is 1.70–8.38× libaom / 1.74–7.29× SVT; Selected-block guard sample has zero occurrences; actual 150-frame fallback sampled share is 0.21–0.42% whole (follow-up below). |

## Fresh measurements and contracts

The four source-extracted probes use `rustc -O`, generic AArch64, one codegen
unit, panic abort and no LTO. This is a bounded per-call screen, not a matched
whole-release adoption measurement. Timings use Jetson core3 under the
exclusive timing lock, three alternating rounds, and median paired `2C-C`
hardware-cycle slopes. The complete sweep held the lock for three seconds.
Raw counts and all frozen binary hashes are retained.

VP9 inverse calls the actual packed NEON implementation. Twenty-seven cases
(8/16 DCT and ADST combinations, 32 DCT; DC, low and dense coefficients)
match the scalar residual and clipped libvpx prediction. Timed low-coefficient
cases are:

| Size / column-row transforms | nc cycles | libvpx cycles |
|---|---:|---:|
| 8 DCT-DCT | 170.91 | 159.25 |
| 8 ADST-DCT | 209.79 | 228.02 |
| 8 DCT-ADST | 210.54 | 235.64 |
| 8 ADST-ADST | 246.10 | 272.83 |
| 16 DCT-DCT | 902.27 | 887.97 |
| 16 ADST-DCT | 1,095.40 | 1,089.57 |
| 16 DCT-ADST | 1,088.80 | 1,080.48 |
| 16 ADST-ADST | 1,283.33 | 1,276.75 |
| 32 DCT-DCT | 4,564.47 | 4,553.65 |

Nanocodec returns residuals; libvpx also resets/adds/clips a prediction.
These are equivalent final-pixel checks but unequal-work timing interfaces.
AV2 inverse likewise returns a residual while AVM C adds/clips to a uint16
prediction and has no sparse-corner hint. Eight cases match scalar and AVM.
For corner sizes 4/8/16/32, nanocodec costs 3,884.87 / 4,345.88 / 5,566.11 /
10,081.45 cycles versus AVM C about 15,450–15,483. This is not NEON parity.

CDEF reuses a source-equivalent cached profiling `8cea7ac7` nc-dsp rlib;
CDEF sources are unchanged. The tiny link uses fat LTO. Public
`cdef_filter_interior` is compared with direct SVT native-byte NEON, common
stride144, direction3, damping4, strengths (8,2), (15,0), (0,4), smooth/noise
patterns. All six complete buffers, including canaries, match scalar and
SVT. Nanocodec costs 358–360, 151–152 and 212 cycles respectively; SVT costs
378–381, 179–181 and 278. No CDEF reopening is warranted.

VP9 quantization uses an exact quotient, caps and boolean-any result;
libvpx FP uses an approximate reciprocal and also produces dqcoeff/EOB.
The exact step64 subset agrees, while step73 dense fixtures intentionally
demonstrate the contract difference. All eighteen nc cases match scalar.
The libvpx timing composition includes parameter setup/output conversion
and extra outputs; its cost is not an equal-work kernel benchmark.

AV2 uses Q3 steps and scales3–5, unlike the old AV1 scale0–2 trial. The exact
subset maps nc step512/scales3–5 to reference step64/scales0–2: the factor8
cancels. At 64/256 coefficients, nc costs 344–347 / 1,345–1,346 cycles versus
libaom/SVT about 115–117 / 422–427. At 1,024 coefficients nc costs
5,350–5,365 cycles; reference costs depend on coefficient sparsity, from
640–741 for zero data to 2,198–3,142 for dense data. References also calculate
dqcoeff/EOB. General step584/73 dense fixtures can differ because of the
reference reciprocal approximation, and are not presented as exact parity.

The existing three AV2 Default 13-frame guard streams contain no
power-of-two base luma or chroma-AC qindex among 39 frame headers. All permit
superblock delta-Q. Existing analysis CLI `624a1f40-dirty` reports zero
power-of-two luma qindices among 44,352 decoded block records. Its dirty
provenance and the difference between selected blocks and encoder trial
quantizers limit this evidence: it is not a verified 150-frame call histogram.
The full 2.029% quantization share must not be attributed to this subset.

## Reuse and closed trials

`source-reuse.json` records byte identity for shared forward arithmetic and
AV2 transform sources. VP9 deliberately uses AV1 DCT rounding at VP9 scale,
so libvpx forward DCT is not an exact replacement. Existing libaom/SVT checks
cover 60 scalar and 120 reference comparisons. Those timings use the ordinary
column-major entry; VP9 uses the raster entry, whose final store differs.
They support the shared arithmetic decision, not a fresh raster-call claim.

The complete VP9 MC driver and NEON sources are byte-identical to `fea384fd`,
the baseline in `astra-vp9-mc-fourrow/narrow-summary.json`. That same-input
sweep selected libvpx dot-product dispatch and checked all 160 checksums.
Reusing this original baseline avoids mislabeling the later vertical-trial
parent, which contained a rejected horizontal change. Width4 horizontal
batching had about25% micro savings but whole decode remained flat/mixed
(-0.187% to +0.159%). The separate vertical schedule increased cycles.

Loop-filter packed source differs from the measured baseline only by two
comments; shared byte helpers are unchanged. Its timing includes buffer
reset and public nc validation. AV2 byte-plane forward32 increased cycles;
balanced forward32 whole Fast changes were -0.033%, -0.012%, -0.470%.
Vertical transpose and zero-gate trials also missed their adoption gates.
Those results remain closed, rather than being retried because a new profile
still names the same kernels.

Pinned references are libvpx v1.16.0, libaom v3.15.3, SVT-AV1 v4.3.0 and AVM
v1.0.0. AVM C transform bodies are mechanically extracted from the pinned
source; no AVM NEON counterpart was invented. There is no new whole-encoder
speed claim or runtime candidate from this follow-up.

## Follow-up: actual 150-frame fallback applicability

Existing perf records settle the narrow applicability question without
another encode, build or timing run. They use pristine profiling binary
`a54cb042`, SHA256
`cfde43af54f90e4961ccdec9d2a33bc54c8432953fdf9091f5d43d467f059eed`.
The existing AV2 Default runs recorded `cycles:u` at 4,000 Hz, core3,
150 frames per clip, CBR600 kbit/s and 1-second buffer.

The fallback **does occur** in these real encodes. The 13-frame selected
block sample therefore does not establish its absence from encoder trials
or later frames. No call count or qindex distribution is inferred here.

| Clip | Fallback-only samples | Weighted sample period | Whole sampled cycles | Quantizer sampled cycles |
|---|---:|---:|---:|---:|
| lowlight | 72 | 30,397,679 | 0.4061% | 17.9985% |
| crowd | 37 | 15,643,531 | 0.2063% | 11.1249% |
| bodycam | 95 | 40,263,480 | 0.4222% | 21.2215% |

Combined fallback-only weighted share is **0.3508%**. Even assigning every
sample in the shared quantizer entry/epilogue to this branch gives 0.4314%.
These are sampled cost-budget estimates, not deterministic runtime upper
bounds. A replacement still has arithmetic and stores to perform. This
small addressable share does not warrant a full build or a runtime trial
against the required 0.5% whole-encoder adoption gate.

Classification uses exact-binary disassembly joined to recorded sample
symbol offsets. The function begins at `0x4dcc50`. The rejected-reciprocal
branch enters `0x4dcd08`; the accepted reciprocal path enters `0x4dcd48`.
Static control-flow reachability assigns only instructions reachable from
one root and not the other. Their intersection and the earlier setup are
shared. Thus ordinary DC division and the separate normal scalar-tail
copy are not counted as fallback. Source rejection conditions include
power-of-two divisors, divisors below512 and multiplier conversion failure;
this is a fallback measurement, not a measured power-of-two call count.

Read-only tools ran at nice19 without the timing lock. Remote `perf
annotate` exceeded its bounded timeout; host `perf script` with `symoff`
completed quickly, and remote native `objdump` supplied the exact ARM
instructions. The reproducible join/CFG script is
`work/astra-av2-vp9-reference-prep/quant/attribute_samples.py`; raw samples,
`*-annotated-cfg.txt`, `profile-quant.asm` and `sample-attribution.json` retain
all evidence. No new profiling record or benchmark was run.
