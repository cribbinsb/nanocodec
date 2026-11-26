<!-- SPDX-License-Identifier: MIT -->
# AV1 AVX2 restoration: stripe setup and SGR row checks

Production union `4137789b`, based on `b892f28c`. Whole-decoder identity and instruction measurements pass. No dav1d parity claim.

The Wiener kernel already used packed arithmetic and a seven-row scratch ring. Its remaining overhead included indirect horizontal/vertical row calls, rebuilding taps for every row, and modulo-seven row selection. The new AVX2 stripe entry prepares taps once, calls the same arithmetic directly, and rotates seven pointers. Full source, scratch and destination extents are checked before raw access. Scalar, NEON and SIMD128 retain the original Wiener driver.

Self-guided restoration has two changes. AVX2 computes the clipped 256-value factor with an approximate reciprocal followed by provably exact integer rounding; an exhaustive test covers the complete domain. The shared SIMD neighbor filter validates all six padded rows, source and destination once before its vector loop, then uses fixed-size views. Arithmetic, rounding and layout are unchanged. Permanent tests exercise padded and unaligned buffers, output canaries, zero length, and every short-buffer rejection before writing. The factor proof and bounds audit are retained in `work/astra-av1-sgr-recip/PROOF.md`.

The implementation follows dav1d 1.5.4's BSD-2-Clause restoration setup and reciprocal approach; module documentation and `THIRD_PARTY.md` carry attribution. This DSP path serves AV1 decoding and optional AV1 encoder restoration. Encoder restoration is off by default and must be explicitly enabled for the encoder identity guard. AV2 disables loop restoration; the other codecs do not share these kernels.

## Per-stripe measurements

256×64, prepared source windows and reused scratch. Each implementation includes an identical 32 KiB input reset. Source gathering is excluded for ours; dav1d handles its own boundaries inside the entry. Measurements use reserved host core 14, five alternating rounds and Callgrind call-count slopes. Host hardware counters are restricted: the table reports nanoseconds and instructions, not CPU cycles.

| Kernel | Before ns | After ns | Time change | Before instructions | After instructions |
|---|---:|---:|---:|---:|---:|
| Wiener seven taps | 4,975 | 3,848 | −22.65% | 107,050 | 86,715 |
| Wiener five taps | 5,045 | 3,857 | −23.55% | 107,050 | 86,715 |
| SGR three-tap, neighbor-check change only | 32,389 | 28,833 | −10.98% | 677,949 | 507,275 |
| SGR mixed, neighbor-check change only | 52,884 | 49,177 | −7.01% | 1,100,793 | 930,120 |

The SGR rows compare against the reciprocal-only candidate, not the original baseline. Reciprocal-only improvements were 0.76–2.26% across the three filter families in a separate paired experiment; percentages must not be added across experiments. Five-tap-only SGR does not use the changed neighbor loop.

Dav1d remains faster: Wiener candidate/reference time is 1.195× for seven taps and 1.353× for five taps; SGR three-tap/mixed remain about 2.52×/2.81×. These results do not establish whole-decoder speed or reference parity.

The combined candidate passes 1,152 direct dav1d comparisons covering both Wiener tap modes, all 16 SGR parameter sets, all 16 edge masks, and full/odd/small valid stripe geometry. The shared source and frozen probe manifests live in `work/astra-av1-lr-probe/`; Wiener measurements and assembly are in `work/astra-av1-wiener/`.

## Whole-decoder adoption gate

A single release binary (`c31aa4b7`, fat LTO, one codegen unit) freezes baseline AVX2 and SGR source and chooses the table once at DSP construction. It has no per-row environment checks. Frozen source mechanically reverses to `b892f28c`; the baseline takes the original row driver after one shared optional-stripe check. Benchmark selection and copied baseline modules are excluded from production.

| Restoration-active stream | Baseline instructions | Candidate instructions | Change |
|---|---:|---:|---:|
| crowd720_svt_p8_1000k | 3,310,715,322 | 3,271,250,856 | -1.192% |
| crowd720_aom_good4_1000k | 1,413,610,906 | 1,395,170,238 | -1.305% |

All decoded bytes match between both release arms, the original `b892f28c` gate binary, and dav1d. These are the 150-frame SVT preset-8 and 40-frame libaom good-4 fixtures. Three-frame AV1 Default and Fast encodes with `av1.restoration=1` have identical streams, reconstruction hashes and own-decoder hashes between arms. No reconstructed or decoded video files were written.

Initial six-round simultaneous, swapped-core whole timings are inconclusive: SVT's ratio of medians is -1.95%, but paired differences span -5.48% to +2.57%; libaom is essentially flat. These must not be advertised as established whole-decoder time gains. One bounded sequential confirmation using repeated keyframe sequences also remained inconclusive: 600-frame SVT paired changes were +1.90%, -0.98%, -0.81%; 320-frame libaom changes were -1.66%, -0.70%, +4.90%. Child user CPU times showed the same variation. No further retiming was performed. Per-stripe improvements and whole instruction reductions are the established evidence.

Release benchmark SHA-256: `85ea38847791dd15f0e511cc97bf0044feb8306863cf9a39b051a95eb173abb5`. Raw `results.json`, source manifests, streamed hashes, Callgrind profiles and the script live in `work/astra-av1-lr-whole/`.

## Correctness and adoption

- Combined direct-dav1d stripe oracle: 1,152 cases pass.
- Native full checkasm: 994,140 AVX2 cases pass.
- nc-dsp unit tests: 197 pass, 5 ignored. Strict all-target lint passes on x86, AArch64 and WASM SIMD128.
- Focused production-generic SGR code plus actual NEON/SIMD128 adapters passes on Jetson and Node WASM; short-buffer, padding and canary cases are included. Other Wiener ISAs keep their original driver.
- Production safety audit: `work/astra-av1-sgr-recip/UNION-AUDIT.md`. Validation log: `union-validation.log` beside it. Tested production union `5f444e2f`; root's equivalent cherry-pick is `510c94a8`.

Adopt the exact kernel changes on the measured per-stripe time gains and consistent whole-decoder instruction reductions. Whole-decoder wall-time gains remain unproven; none are claimed. The target is still dav1d parity; these changes reduce measured overhead without changing arithmetic or output. Further SGR improvements require a separate, measured layout change and must not be inferred from this result.

## ICL complete-stripe SGR (2026-11-26)

The ICL table now retains the shared complete-stripe SGR kernel. It
continues to use the wider ICL row kernels when the complete stripe
cannot run. On one Ice Lake core, across 18 legal 64–256-wide stripes,
per-call time falls 38–52% with identical pixels. The median mixed,
3×3 and 5×5 times remain 1.80×, 1.73× and 1.84× dav1d ICL. These are
public plane calls, which include nc-dsp's border preparation.

All 768 complete-buffer comparisons, 1,813,113 ICL checkasm cases,
135 AV1 and AV2 release preset streams and 45 restoration-enabled
AV1 decode frame hashes match. The release check also includes the
separately benchmarked horizontal AV1-family VNNI change.
