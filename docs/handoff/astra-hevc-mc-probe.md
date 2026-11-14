# HEVC MC reference and integer-copy screen — 2026-11-14

Status: **shelved after the one whole-encoder attempt; runtime never landed**. Candidate `30b997d3` + `415f1369` saves 21.9–29.6% per integer-copy call but gives **+0.020%** aggregate HEVC Default cycles and **+0.063%** paired median across three clips. It misses the required 0.5% whole gain. No further scheduling variant or retiming of this idea.

## Exact contracts and provenance

See [reference map](astra-hevc-reference-map.md) for pinned sources, signatures, normalization and prior closed trials. Kvazaar v2.3.2 is **generic C compiled on ARM**, not native NEON; integer phase uses its actual `kvz_pixels_blit`. VVdeC d261469 supplies actual NEON N8 horizontal/vertical and native fused 8xH/16xH routines, with explicit HEVC coefficients and bitdepth8. Larger fused widths tile16; width4 uses composed N8 rather than the incompatible VVC six-tap small-block routine. Keep prepared i16 Pel arithmetic separate from conversion-inclusive u8 results. VVdeC phase00 adapter memcpy is not a native copy reference and is excluded from copy claims.

Probe uses public `Dsp::predict_samples`, detected dotprod, separate unaligned source/output, whole-buffer guard comparison and unchanged reference windows. Exactness: **12,840 cases pass**, widths4/8/16/32/64, heights4/16/32/64, tight and1280 source strides, all16 luma phases and zero/255/ramp/checker/textured inputs, including square copies. Oracle is nc-dsp scalar; kvazaar and both VVdeC representations agree.

The baseline standalone ELF links the existing gate rlib from the earlier deblock validation; executed MC sources match `a54cb042` byte-for-byte. This is **gate-codegen, MC-source-equivalent development evidence**, not a verified current whole binary or a chart result. Candidate gate library is built from `30b997d3`; follow-up changes comments/tests only. Both executables and source/ELF hashes are retained under `work/astra-hevc-mc-probe/`. Original MC module SHA256: `a943216f5c7f8850d4f187b0e77d0373eda045610733cc91623f21b2495f5ed6`.

## Baseline comparison

Jetson Cortex-A78AE core3, exclusive `jetson-timed.sh`, user cycles/call, source stride1280. Destination/workspace allocated before timing; conversion-inclusive results count widening/narrowing. Kvazaar always uses two filter passes for fractional phases, so its one-dimensional comparisons do more work.

| Width / phase | nc-dsp | kvazaar C | VVdeC Pel | VVdeC u8 inclusive |
|---|---:|---:|---:|---:|
|16 / integer|81.2|41.0|—|—|
|32 / integer|144.9|99.4|—|—|
|16 / horizontal10|306.0|3081.2|636.4|959.2|
|16 / vertical01|786.2|3071.5|642.8|837.4|
|32 / horizontal10|1115.6|11011.1|2539.0|3292.2|
|32 / vertical01|3365.5|11046.2|2513.1|3014.3|
|32 / fused2D11|4016.2|11084.8|5632.5|6514.3|
|32 / fused2D22|4014.3|—|5627.8|6517.6|
|32 / fused2D33|4012.7|—|5628.4|6523.7|

Integer nc/kvazaar ratios1.978/1.458 exceed1.2. Existing `copy_square` costs42.1/100.0 cycles and provides the schedule lead. Vertical arithmetic-only ratios1.223/1.339 shrink to0.939/1.117 after representation cost; no matched >1.2 gap there. Initial composed two-pass VVdeC measurements were followed by actual native-fused measurements, not represented as the best fused implementation. Coverage does not establish parity for every unmeasured shape or phase.

## One candidate: W16/32 integer row moves

The candidate specializes only HEVC luma integer prediction on the existing dotprod dispatch for W16/32. It reuses fixed-size unaligned array row moves from `copy_square`, with one complete-footprint check, dynamic height, and the original padded-window origin. Width4/8/64, fractional phases, chroma, APIs and other ISAs remain source-unchanged. Kvazaar attribution is in the module header/helper and THIRD_PARTY.md.

Five alternating baseline/candidate rounds, 20,002 calls minus a two-call startup measurement, same public interface. Median cycles/call:

|Width|Source stride|Baseline|Candidate|Change|
|---|---:|---:|---:|---:|
|16|23|81.97|57.72|-29.59%|
|16|1280|82.48|60.24|-26.97%|
|32|39|146.10|109.30|-25.18%|
|32|1280|145.35|113.51|-21.90%|

W16/32 fractional controls range -0.81% to+0.63%. Untouched tiny W4 controls vary -3.40% to+7.37% (the latter2.57 cycles); unchanged paths are not claimed faster. This bounds the interpretation of small per-call changes and separate-ELF layout/startup noise.

Strict ARM library/tests clippy passes. The final exact-footprint helper test covers W16/32, heights1/3/7/16/32, tight/padded strides, unaligned pointers, and exact final-row slices with guard bytes:20 fixtures pass in a mechanically extracted native test. Native strict lint, 198 unit tests (5 ignored), and 2,407,736 AVX2 checkasm cases pass at final candidate415f1369 (seed1592594996, 200 iterations). The failed whole gate makes a full production NEON unit/checkasm run unnecessary; no such pass is claimed. No runtime adoption.

Artifacts: `work/astra-hevc-mc-probe/{baseline.json,fused-baseline.json,candidate-paired.json,exact.log,candidate-build.log,final-lint.log}`; `extract.py`, `extract-fused.py`, `main.rs`, reference-source manifests, frozen baseline/candidate executables and SHA256 files. No decoded/reconstruction YUV files were written.

## Whole-encoder disposition

One controlled binary `fb9151e9750ce9f5ccc06c14d9546b0f8d03ec4a`, based on pristine verified `a54cb042`, includes a byte-identical frozen baseline module and the final candidate module. An independent audit verifies that the only benchmark changes are the ARM-only frozen module and constructor-time `NC_MC_COPY_TRIAL=control0/control1` selection; equal-length values and no environment access in kernels. Candidate module SHA256 `ff240e60ed127e3bdce59802882f9babbf645a26caf57520c4bac5c20cd4bb02`. Binary SHA256 `a3d728d50c132441ac6a8f8f3422cbef2b5ee5949bedbd319cd970c1f4c34e12`; normal fat LTO / one codegen unit, dependency debug2, final CLI debug0.

Jetson core3 under exclusive lock; three chart clips, 150 frames, CBR600, buffer1000ms, intra300, Default. Three alternating baseline/candidate pairs per clip. Cycle changes below compare per-clip minima and separately preserve paired variability; negative means faster.

| Clip | Min cycle change | Median paired change | Min instruction change |
|---|---:|---:|---:|
| lowlight_city_night | -0.120% | -0.016% | -0.193% |
| crowd_mot17_09 | +0.195% | -0.145% | -0.169% |
| bodycam_bc1 | -0.014% | -0.161% | -0.195% |
| Three-clip aggregate | **+0.020%** | **+0.063%** | — |

The aggregate paired rounds were -0.971%, +0.096%, +0.063%; the isolated faster round is not a repeatable gain. Separate 13-frame identity checks cover all three HEVC clips in Default and Fast: all six baseline/candidate stream, reconstruction and own-decoder hashes match, and reconstruction equals decode. This is not a 150-frame hash claim or Fast timing result.

Disposition: retain the current runtime. The primary whole gate failed, so no shared-codec whole runs or full NEON gate were started; no measured shared-speed claim is made. No codec receives a runtime change. The candidate and benchmark branches remain unlanded for audit, with no repeat trial.

Artifacts: `work/astra-hevc-mc-whole/{baseline-audit.json,binary.json,hevc-summary.json,whole-hevc.log}`, `hevc-identity/results.json`, `hevc-cycles-default/results.json`; independent audit and native guard log in `work/astra-hevc-mc-probe/{whole-independent-audit.json,native-check.log}`. The actual identity/timing lock held61 seconds after waiting for shared builds.
