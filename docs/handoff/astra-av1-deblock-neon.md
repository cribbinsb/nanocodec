# AV1 deblock NEON — baseline and shelved mask-class trial, 2026-11-14

**Closed: candidate `0f70bbc5` is shelved.** The single whole-encoder attempt missed the required 0.5% gain. Runtime never landed; the original implementation remains. No further variant or timing is planned.

No runtime candidate. Base c76c8a2a production modules copied unchanged into a standalone Rust probe. Jetson core3, exclusive timing lock. Exactness PASS6,480 whole-plane scalar/ours/libaom/dav1d comparisons: both directions; taps4/6/8/14; lines4/8/16/32/64; six blocked/HEV/flat/inner-flat/mixed/textured patterns; levels8/32/63 and sharpness0/3/7. Geometry padded and32-byte aligned; surrounding storage/inactive lanes checked. No border-fallback claim.

Five serial alternating rounds over96 shapes: both directions, taps4/6/8/14, lines4/8/16/64, blocked/flat/mixed. Matched two-call startup subtracted from20,002 calls. Each call resets an identical minimal padded rectangle to prevent filtering convergence. All table cycles INCLUDE reset; reset-only shown separately. Median round max–min spread across shape/implementation pairs1.43%, worst33.47%; baseline prioritization, not a confidence claim.

## Reference contracts

libaom3.15.3 exports single4-line, dual8-line and quad16-line NEON edge calls; the probe uses the matching public entry and repeats quad for64lines. dav1d1.5.4 exports masked superblock C ABI functions, not its internal raw assembly kernels. Its h entry is a geometric vertical edge; v is horizontal. Probe uses y for4/8/14, uv for6, equivalent legal level/sharpness and active masks. dav1d processes16-lane chunks even for4/8active lines; numbers include mask/level selection and inactive-lane overhead. They are wrapper-inclusive, not bare-inner-kernel ratios.

## Selected14-tap measurements

Median cycles per call; divide by lines/4 for a four-line segment. v=vertical,h=horizontal; pattern0=blocked,2=fullyflat,4=mixed blocked/HEV/flat/inner-flat.

| Direction | Lines | Pattern | Ours | libaom | dav1d | Reset | Ours/aom | Ours/dav1d |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| v | 4 | 0 | 135.6 | 133.0 | 164.4 | 84.8 | 1.019 | 0.825 |
| v | 4 | 2 | 311.8 | 169.5 | 312.9 | 85.8 | 1.840 | 0.996 |
| v | 4 | 4 | 324.9 | 205.6 | 374.4 | 84.6 | 1.580 | 0.868 |
| v | 16 | 0 | 140.0 | 304.3 | 164.1 | 84.3 | 0.460 | 0.853 |
| v | 16 | 2 | 493.4 | 441.8 | 311.5 | 84.5 | 1.117 | 1.584 |
| v | 16 | 4 | 500.7 | 587.2 | 386.6 | 84.1 | 0.853 | 1.295 |
| v | 64 | 0 | 509.2 | 1124.0 | 627.7 | 316.5 | 0.453 | 0.811 |
| v | 64 | 2 | 1963.1 | 1765.4 | 1229.3 | 319.8 | 1.112 | 1.597 |
| v | 64 | 4 | 1962.3 | 2358.8 | 1474.7 | 316.0 | 0.832 | 1.331 |
| h | 4 | 0 | 125.9 | 118.4 | 121.0 | 83.2 | 1.064 | 1.040 |
| h | 4 | 2 | 270.0 | 151.0 | 218.6 | 83.2 | 1.788 | 1.235 |
| h | 4 | 4 | 271.1 | 189.6 | 282.6 | 83.7 | 1.429 | 0.959 |
| h | 16 | 0 | 109.2 | 209.5 | 120.9 | 83.5 | 0.521 | 0.903 |
| h | 16 | 2 | 367.6 | 383.0 | 218.5 | 83.9 | 0.960 | 1.682 |
| h | 16 | 4 | 367.2 | 535.0 | 281.7 | 83.2 | 0.686 | 1.303 |
| h | 64 | 0 | 186.2 | 578.6 | 223.9 | 98.0 | 0.322 | 0.831 |
| h | 64 | 2 | 1240.6 | 1295.1 | 634.2 | 98.3 | 0.958 | 1.956 |
| h | 64 | 4 | 1240.5 | 1905.6 | 883.6 | 97.7 | 0.651 | 1.404 |

## Source-backed lead and limits

The strongest measured long-edge gap is fully flat14 versus dav1d. `av1_packed.rs` currently executes narrow filtering, then smooth8, then smooth14 overwrites eligible outputs. dav1d `src/arm/64/loopfilter.S` lines120–140 partitions masks into narrow, flat8-only and flat14, then skips absent classes (lines140,187,241–243). This can avoid work on fully flat segments while preserving mixed-lane semantics. Separately, libaom specializes four-line p/q packing whereas our vertical implementation uses generic8x8 transpose/active masking. These were baseline-stage leads. The subsequent single mask-class trial is closed below; no load-packing trial was attempted.

Profile totals assign about3% of Default encoder cycles to av1_edge. They do NOT establish vertical/horizontal, tap or run-length frequencies. Existing captured AV1 run traces are decoder traces and cannot supply encoder weights. These are dominant measured synthetic shapes, not a demonstrated dominant aggregate encoder direction. This missing histogram limits whole-gain prediction.

Any subsequent candidate keeps signatures and exact outputs. Coordinator requires >=0.5% whole-encoder gain over the three chart clips after one attempt; smaller gains are shelved.

Artifacts: `/home/mark/nanocodec-data/work/astra-av1-deblock-reference/` contains preparation/extraction script, `probe/main.rs`, production source hashes, `exact.log`, `baseline.log`, `baseline.json` with all raw rounds/minima/medians, `measure.py`, and `reference-binary.sha256`. Executable SHA256: `1b0b0ad180b7ef1a69066b6c523166a56dd5924f68dfc8919716411fa1cc2ff6`. libaom archive: `cda366eae52e21d64bdeccabe6653652293b7df465a2f8021357181fcadc507a`. dav1d archive: `ca3b378a6f7e29a6af16a3c9953db6d7f17b0601b49e53c08a3f6eec4ec6be94`.


## Fourteen-tap mask-class candidate screen

One source-backed mechanism was tested, then restricted to its winning fourteen-tap subset before any whole-encoder attempt. The initial six/eight-tap classification regressed mixed64-line horizontal calls by13.2%/9.5%; those paths were restored to their original arithmetic. Four-tap remains unchanged; non-NEON implementations retain the original path. No second algorithm was tried.

The narrowed source again passed6,480 complete-plane scalar/libaom/dav1d checks. Five alternating rounds on Jetson confirmed flat14 gains: vertical16/64 lines -15.15%/-15.10%; horizontal16/64 lines -19.87%/-24.83%. Mixed14 vertical +0.17%/+0.23%, horizontal +2.91%/+3.38%. Blocked64-line controls: vertical+0.56%, horizontal-0.36%; shorter blocked samples were noisy. These include identical reset costs and do not establish whole-encoder gain. Raw data: `work/astra-av1-deblock-classes/final-paired.json`; initial broad screen retained in `paired.json`.

The candidate partitions narrow / flat8-only / flat14 masks before arithmetic, skips empty classes, and retains original input bytes for every unselected lane. NEON is selected at the existing edge entry; signatures unchanged. Permanent tests cover1,920 mixed-class, flat1/2-boundary, edge-threshold and scalar-fallback cases, including four-line tails and entire-plane preservation. ARM strict library/test clippy and native library clippy pass. Frozen candidate `0f70bbc5` passes the permanent1,920-fixture test, full NEON checkasm2,407,736 cases (seed1592594996,iterations200), and native AVX2 checkasm2,407,752 cases. Other native ISAs were unavailable. Gate binary SHA256 `4a492e4a0d6b18f9007aa73150f3a92ee301170e297c1eff90470fc0f2418237`; source/binary hashes and logs are in `work/astra-av1-deblock-classes/{validation-manifest.json,gate-check.log,host-checks.log}`. The whole-encoder verdict is shelve, as recorded below. Runtime did not land.


## Whole-encoder verdict: shelved

One matched Jetson profiling binary (`ba55dda5`, SHA256 `f3a35b0e8c262747f9ed21e47abc0c023e7c9a022b17fea06a1599eefd0a425d`) selects original `5229669b` or candidate `0f70bbc5` only at DSP construction with `NC_DEBLOCK_TRIAL=control0/control1`. Profiling used fat LTO, one codegen unit, dependency debug2 and final-link debug0. The benchmark selector was not landed. Six separate 13-frame AV1 Default/Fast stream, reconstruction and own-decode identity checks pass on lowlight_city_night, crowd_mot17_09 and bodycam_bc1. These short identity gates do not claim 150-frame bitstream validation.

Timing used 150 frames and three serial alternating rounds (baseline/candidate, candidate/baseline, baseline/candidate). Percentages are candidate/baseline minus one: positive means more cycles or instructions. Per-clip minima and paired medians are distinct statistics; no confidence interval or all-cases gain is claimed.

| Preset | Clip | Minimum cycle change | Median paired cycle change | Minimum instruction change |
|---|---|---:|---:|---:|
| Default | lowlight_city_night | +0.132% | +0.602% | +0.120102% |
| Default | crowd_mot17_09 | +0.291% | +0.253% | +0.154125% |
| Default | bodycam_bc1 | +0.051% | +0.281% | +0.135897% |
| Fast | lowlight_city_night | -0.551% | +0.159% | +0.000013% |
| Fast | crowd_mot17_09 | +0.016% | +0.364% | +0.004498% |
| Fast | bodycam_bc1 | -0.282% | +0.384% | +0.000012% |

Summing the three per-clip minima gives Default **+0.152134%** cycles and Fast **-0.262152%**. Taking the median of the three paired aggregate changes gives Default **+0.510360%** and Fast **+0.286892%**. All three Default minima regress, and all Default instruction counts increase (+0.120/+0.154/+0.136%). Fast is mixed and below the 0.5% threshold; its minima are not a speed claim. The synthetic flat14 gain did not establish a useful whole-encoder improvement. Encoder edge-class frequencies remain unavailable; no causal attribution beyond this measured candidate comparison is made.

Independent audit recomputed every per-clip and aggregate statistic from raw `counts`, checked alternating orders, matching binary stamps and all six identity hashes. Artifacts are `work/astra-av1-deblock-whole/{deblock-av1-identity,deblock-av1-cycles-default,deblock-av1-cycles-fast}/results.json`, `summary.json`, and `independent-audit.json`.

The AVX2 emitted-code guard also passes: complete standalone assembly for original `5229669b` and candidate `0f70bbc5` is byte-identical after source-path remapping, independently compared. SHA256 `cddb02c5ddffe4da851fddaf7c9d118dc4e7dbad540f22a69e0b68825660da5f`. Dynamic arguments cover all tap lengths, geometry, tails and scalar fallback; the disabled classification plumbing disappears. This is an emitted-code guard, not linked CLI layout or whole x86 performance evidence. Reproduction and scope: `work/astra-av1-deblock-x86-guard/REPORT.md`, `prepare.py`, `build.sh`.

Candidate branch `feature/astra-av1-deblock-classes` preserves runtime `0f70bbc5` and validation report `bb88123f` for reference. Only this closure documentation is landed; there is no runtime change to revert.
