# NEON power-of-two quantization — not adopted

Baseline `9cee3706`; unlanded candidate `1e4aa13e`. The power-of-two-only change is shelved after mixed whole-encoder cycles, including a consistent lowlight Fast regression; the per-call gain is not a whole-encoder gain. The tiny probe mechanically
extracts production quantize_levels/helpers, Av1Quantizer, Reciprocal and
scalar quantize_one, then links existing Jetson libaom 3.15.3 and SVT-AV1 4.3.0
NEON `av1_quantize_fp_neon`/`svt_av1_quantize_fp_neon` plus their 32×32/64×64
variants. No whole-project build was needed for the screen.

## Contracts

Ours computes exact floor((abs(c)*2^scale*128+step*rounding_q7)/(step*128)),
clamps max_level, and returns nonzero count over i32 coefficients. References
use signed 16-bit lanes and approximate reciprocal multiplication, additionally
writing dequantized coefficients and EOB. These are comparable-work ratios,
not interchangeable functions. Extra reference work makes an observed
slowdown of ours conservative; approximate arithmetic is not ported.

All implementations receive identical coefficients and intended equal DC/AC
steps, scale and rounding. Reference round=floor(step*48/128),
quant=floor(65536/step), dequant=step, iscan=raster identity. Ours uses
rounding_q7=48 and an inactive reconstruction-saturation cap. Step 64 gives
exactly equal qcoeffs for all fixtures. Step 73 cannot express the same
fractional rounding/reciprocal: dense arrays differ in 1/2/8/41/87 qcoeffs at
16/64/256/1024 (scale 1)/1024 (scale 2), for both references. Full fused dq/EOB
outputs are not an exactness claim against our different API.

Patterns: zero; sparse (first 8 coefficients −512..511, rest zero); dense
(deterministic −4096..4095). 16/64/256 use scale 0; 1024 uses scale 1 or 2.
Every own result matches the scalar equation before timing.

## Cycles

Exclusive Jetson timing lock, core 3, three rotating implementation orders;
50002 calls minus a separately measured 2-call process baseline, minimum
per-call cycles. Baseline held the lock for 9 seconds; the final production candidate for 6 seconds. Setup is
outside the repeated loop. These are synthetic per-call screens.

The power-of-two divisor previously took the scalar fallback. Candidate
uses four NEON lanes of the unchanged numerator, exact shift, clamp, sign
restoration and nonzero count. DC stays scalar. Production guard restricts
this path to scale ≤ 2; AV2 scales 3–5 retain the original scalar fallback.
The candidate column comes from the final frozen production source with that
guard, rerun over the same 30 fixtures. No narrower coefficient contract is introduced.

### Equal qcoeff subset: step 64

| N | scale | step | pattern | baseline | candidate | libaom | SVT | old/aom | old/SVT |
|---:|---:|---:|---|---:|---:|---:|---:|---:|---:|
| 16 | 0 | 64 | zero | 97.3 | 44.5 | 36.8 | 36.7 | 2.65 | 2.65 |
| 16 | 0 | 64 | sparse | 97.1 | 44.3 | 36.7 | 36.5 | 2.65 | 2.66 |
| 16 | 0 | 64 | dense | 96.4 | 44.6 | 37.0 | 36.7 | 2.61 | 2.63 |
| 64 | 0 | 64 | zero | 345.6 | 110.1 | 115.8 | 117.9 | 2.98 | 2.93 |
| 64 | 0 | 64 | sparse | 345.8 | 111.3 | 114.1 | 117.4 | 3.03 | 2.95 |
| 64 | 0 | 64 | dense | 345.5 | 110.0 | 115.3 | 116.5 | 3.00 | 2.97 |
| 256 | 0 | 64 | zero | 1345.5 | 383.2 | 428.4 | 430.2 | 3.14 | 3.13 |
| 256 | 0 | 64 | sparse | 1344.6 | 382.8 | 427.3 | 431.0 | 3.15 | 3.12 |
| 256 | 0 | 64 | dense | 1344.9 | 383.2 | 425.6 | 431.0 | 3.16 | 3.12 |
| 1024 | 1 | 64 | zero | 5355.8 | 1466.5 | 661.4 | 735.4 | 8.10 | 7.28 |
| 1024 | 1 | 64 | sparse | 5356.0 | 1464.9 | 648.3 | 744.3 | 8.26 | 7.20 |
| 1024 | 1 | 64 | dense | 5356.6 | 1465.5 | 2163.2 | 2185.8 | 2.48 | 2.45 |
| 1024 | 2 | 64 | zero | 5355.1 | 1464.7 | 642.2 | 743.2 | 8.34 | 7.21 |
| 1024 | 2 | 64 | sparse | 5348.6 | 1465.3 | 650.1 | 757.1 | 8.23 | 7.06 |
| 1024 | 2 | 64 | dense | 5354.3 | 1465.7 | 3118.7 | 3073.5 | 1.72 | 1.74 |

### Comparable work only: step 73 (dense qcoeff mismatches)

These are not an exact-output comparison between implementations.

| N | scale | step | pattern | baseline | candidate | libaom | SVT | old/aom | old/SVT |
|---:|---:|---:|---|---:|---:|---:|---:|---:|---:|
| 16 | 0 | 73 | zero | 47.9 | 48.4 | 36.9 | 36.5 | 1.30 | 1.31 |
| 16 | 0 | 73 | sparse | 54.1 | 55.4 | 36.8 | 36.5 | 1.47 | 1.48 |
| 16 | 0 | 73 | dense | 56.6 | 57.9 | 37.0 | 36.5 | 1.53 | 1.55 |
| 64 | 0 | 73 | zero | 72.1 | 73.2 | 114.7 | 117.0 | 0.63 | 0.62 |
| 64 | 0 | 73 | sparse | 86.4 | 86.8 | 115.1 | 117.7 | 0.75 | 0.73 |
| 64 | 0 | 73 | dense | 161.1 | 162.8 | 117.7 | 117.8 | 1.37 | 1.37 |
| 256 | 0 | 73 | zero | 194.6 | 195.2 | 426.2 | 429.7 | 0.46 | 0.45 |
| 256 | 0 | 73 | sparse | 207.1 | 208.3 | 427.3 | 431.0 | 0.48 | 0.48 |
| 256 | 0 | 73 | dense | 581.0 | 581.0 | 427.7 | 431.2 | 1.36 | 1.35 |
| 1024 | 1 | 73 | zero | 689.4 | 687.5 | 646.9 | 735.1 | 1.07 | 0.94 |
| 1024 | 1 | 73 | sparse | 700.5 | 704.4 | 660.1 | 744.4 | 1.06 | 0.94 |
| 1024 | 1 | 73 | dense | 2257.9 | 2239.0 | 2162.7 | 2183.9 | 1.04 | 1.03 |
| 1024 | 2 | 73 | zero | 689.2 | 690.0 | 649.5 | 743.4 | 1.06 | 0.93 |
| 1024 | 2 | 73 | sparse | 700.0 | 704.6 | 650.0 | 757.2 | 1.08 | 0.92 |
| 1024 | 2 | 73 | dense | 2257.9 | 2238.7 | 3116.2 | 3064.3 | 0.72 | 0.74 |

Power-of-two AC steps occur at qindices 0/1/9/25/57/108 (steps 4/8/16/32/64/128).
Whole benefit depends on how often they occur. General step 73 is unchanged.
Sparse 1024 still trails reference scans of the coefficient tail despite the large gain.

## Validation and artifacts

Final production extracted NEON tests pass 20520 parameter/length cases,
in-place/out-of-place, nonzero counts and canaries: DC 73, six power-of-two steps,
five rounding values, scales 0–5, three caps, lengths 0–37 and signed extrema.
AV1 tests |c|<2^22; AV2 scales 3–5 test |c|<2^16. Strict nc-dsp all-targets
clippy passed on native and AArch64. Full NEON checkasm passed 2,407,752 cases using the shared benchmark
snapshot, production candidate selected by default (NC_QUANT_TRIAL unset).
Build took 3m01s; checkasm.log and binary/source hashes are retained.
Whole-encoder validation is recorded below; this candidate is not adopted.

Artifacts: `~/nanocodec-data/work/astra-neon-quant/` on host/Jetson,
`baseline.json`, `final.json`, `exact.log`, `final-exact.log`,
`final.log`, `final-probe.sha256` (earlier pre-guard trial in `candidate.json`),
source extractor, Rust probe and measurement scripts. SVT source is clean
HEAD e3d63405f9ba8219913a7276c2c47d10e5d022fe. Archive SHA256:
SVT 7dbff48ef06c3264ef445493af55a9022563ccbf768fd8651334eacb20542979;
libaom cda366eae52e21d64bdeccabe6653652293b7df465a2f8021357181fcadc507a.

## Whole encoder: power-of-two-only change shelved

One frozen binary, benchmark commit `7b10dc082a29a9c7b76888dda2cb053e2feb4d4c`, SHA256 `eef117b031461cf0e14028cbde591379b67cd62bfa3d5f9a2500f93a0e809218`. Release optimization, fat LTO, one codegen unit; profiling dependencies retain debug information, final CLI link uses `-C debuginfo=0`. The initial profiling link received SIGKILL; the successful retry only relinked the same source without final debug information. No implementation variants were separately built.

At DSP construction, only the quantize/quantize_from pointers switch between the final candidate and a byte-identical frozen original NEON module from9cee3706. Original SHA256 and every source file are recorded in the manifests. No benchmark selector or runtime candidate lands.

Three alternating rounds per clip/preset,150 frames,720p CBR600, core3 under the exclusive Jetson lock. Lowlight/bodycam FPS30000/1001, crowd30. Counts include input/whole encoding; ratios below use each arm's minimum cycles. Raw paired deltas are retained to expose noise and drift.

| Preset | Clip | Whole cycles change | Paired cycle changes, three rounds | Whole instructions change |
|---|---|---:|---|---:|
| default | lowlight_city_night | -0.746% | -0.709%, -1.039%, -0.180% | +0.0137% |
| default | crowd_mot17_09 | +0.004% | +0.589%, -1.113%, -0.017% | +0.0130% |
| default | bodycam_bc1 | -0.055% | -0.181%, +0.089%, -0.055% | +0.0060% |
| fast | lowlight_city_night | +0.195% | +0.195%, +1.029%, +1.258% | +0.0100% |
| fast | crowd_mot17_09 | +0.128% | +1.169%, -0.037%, -0.041% | +0.0136% |
| fast | bodycam_bc1 | -0.064% | -0.812%, +0.112%, +0.022% | +0.0075% |

All eight13-frame stream/reconstruction/own-decoded hash comparisons pass: AV1 Default/Fast on all three clips plus shared AV2 Default/Fast on crowd. SIMD exactness and full checkasm pass as recorded above. These are short identity checks, not150-frame stream hashes or coordinator conformance.

Default lowlight improves, but other clips are near noise and lowlight Fast regresses in every paired round. All six instruction counts rise slightly. The power-of-two-only change therefore does not establish a consistent encoder gain and is **not adopted**. Its large isolated step64 improvement remains valid; the real impact depends on step frequency and common-path costs. No causal explanation beyond measured results is claimed. A separate aligned-loop trial may address general-step small blocks; it is not part of this decision.

Raw artifacts: `work/astra-encoder-dsp-whole/quant-{identity,cycles-default,cycles-fast}/results.json`, `quant-binary.json`, `quant-source-manifest.json`; remote `quant-binary/{source.json,build-provenance.json,build.log,relink.log,binary.json}`. Baseline/candidate selection was independently reviewed; native/AArch64 lint and2,407,752 NEON checkasm cases pass. X86 runtime is unchanged.
