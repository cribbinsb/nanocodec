# HEVC WASM 2-D MC outlining: rejected

One bounded plain-SIMD128 release trial outlined `mc/separable_simd128.rs::two_d` with `#[inline(never)]`, without a cold hint or arithmetic changes. Candidate `8d46afd7` is based on `0690bd83`; it remains private. **No runtime change is adopted:** the required minimum-time saving of at least 1% on each stream was missed at 720p.

The fullstream profiles ranked luma32 put at 2.62%/5.09% and chroma16 at 1.57%/2.96% (720p/1080p). Existing integer-copy code was already vectorized and two-row unrolled. Luma32 nevertheless allocated a 256-byte linear-memory stack for its inlined 2-D pair windows on every call. Outlining removes this stack reservation and reduces its WAT body from 1430 to 683 lines; chroma16 changes 738 to 391 lines but was already stackless. This is code-generation evidence, not a general throughput claim. The fractional path gains a function call.

## Whole-decode evidence

Node22.21.1, matched release fat-LTO ordinary `+simd128` modules, 8MiB WASM stack, pinned wasm-bindgen0.2.105. Exclusive host timing lock, logical CPU14; seven interleaved pairs, alternating order. Each process separately checks every decoded picture against the frozen native reference hashes, warms three complete passes, then times one complete pass. Hashing/compilation/display are outside decode timing. No decoded video files are written.

| Stream | Frames | Baseline minimum ms/frame | Candidate minimum ms/frame | Minimum saving | Paired median saving | Before-process 1m load range |
|---|---:|---:|---:|---:|---:|---:|
| axis-m5074-720p | 901 | 1.507665337 | 1.496454178 | 0.743611% | 0.435906% | 9.41–15.84 |
| axis-p1375e-1080p | 754 | 3.742116603 | 3.701774672 | 1.078051% | 1.042365% | 5.94–10.74 |

All 28 process hash passes match every picture (901 at720p,754 at1080p). Paired savings, in run order (positive is faster):

- axis-m5074-720p: +0.435906%, +1.123388%, -0.478021%, -2.768052%, +1.112870%, -0.228880%, +1.512414%.
- axis-p1375e-1080p: +22.622391%, -1.831222%, +14.540106%, +1.042365%, +0.325188%, +5.646392%, -0.021740%.

The early 1080p baseline rounds are substantially slower; those large paired gains are retained, not discarded. The table reports minimums and paired median separately. Loaded-host wall evidence does not establish a robust general improvement. No rerun was used to rescue the failed threshold. Full checkasm/lint were not run for this rejected one-attribute trial; no new arithmetic or memory access was introduced, and both fullstream identity checks passed. This does not claim new kernel conformance coverage.

## Provenance and closure

Baseline WASM SHA256: `0158bc59e74e4619541424c9e48f782203ec59b7a0f1b947dc36e84bd7def35b`. Candidate: `25901597ab79418ffde52d16e1605307826c50a3ace0d121b540ea360bd5f3a7`.

Source baseline SHA256: `b302c21ffea478b5d51f1d83332b2eb4dafa01c552ba716307538a74d5c9a4c3`; candidate: `5de2b3b35a4ed757f2ad68afd001af14d2f1db497be174e111491120197e98ac`.

Artifacts: `work/astra-wasm-hevc-mc/{build.sh,build.log,manifest.json,results.json,gate.log,luma32.wat,luma32-candidate.wat,chroma16.wat,chroma16-candidate.wat}`. Full raw rounds/modules and stream manifest: `work/astra-wasm-hevc-real/{mc-outline-gate.json,baseline-pkg,mc-outline-pkg,streams.json}`. Source trial is isolated in worktree `astra-wasm-hevc-mc`; this documentation landing excludes it.

## Outlined branch-cost closure

Motion statistics report zero-MV area 97.7%/98.6%, but pixel share is not time share: fractional filtering is more expensive. After the timing gates released the lock, two complete profiling passes per clip used the same outlined release module, fresh per-picture hash checks and three warmup passes. V8 Inspector sampled at 100 microseconds; hashing, compilation and warmup were outside the profile. All pictures match. Summing every `separable_simd128::two_d` specialization gives:

| Stream | All profile samples | 2-D self samples | 2-D sample share | 2-D time-delta share | Remaining `put` self sample share |
|---|---:|---:|---:|---:|---:|
| Axis 720p | 19,350 | 179 | 0.9251% | 0.9138% | 5.3592% |
| Axis 1080p | 40,907 | 280 | 0.6845% | 0.6829% | 10.0276% |

These are observed sampled budgets in the outlined diagnostic module, not exact baseline attribution, hard runtime bounds or call frequencies. Remaining `put` includes integer copies, one-direction filtering and entry setup; its entire share cannot be labeled pure copy. Both 2-D shares are below the selected 2% investigation threshold. The proposed constant-index pair-window trial is therefore closed without implementation or another build. No arithmetic optimization is adopted.

Additional artifacts: `work/astra-wasm-hevc-mc/{profile.py,profile-summary.py,branch-costs.json,axis-m5074-720p.cpuprofile,axis-p1375e-1080p.cpuprofile,axis-m5074-720p-profile.json,axis-p1375e-1080p-profile.json}`.
