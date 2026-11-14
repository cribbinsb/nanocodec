# HEVC WASM SIMD128 segment-decision masks

The SIMD128 HEVC luma deblock entry now retains its two four-line decisions in vector masks instead of spilling four decision-input arrays, evaluating scalar segments, filling mask arrays and reloading vectors. Endpoint byte shuffles replicate lines 0/3 and 4/7; the strict H.265 decisions, sample access/transposes and weak/strong filter arithmetic are unchanged. Other ISAs retain the original decision schedule, sharing the factored always-inline filter body.

The new path preserves the full public byte beta/tC domain: endpoint curvature sums and doubled maxima are at most 2040; `5*tC+1` at most 1276; `beta+beta/2` at most 382. Signed16 arithmetic is exact. Inactive segments remain masked off. Every endpoint shuffle index is below 16, including relaxed-SIMD builds. Permanent checkasm adds 2800 whole-plane cases with independent segment patterns, unequal endpoints, zero/asymmetric strengths and boundary 255, alongside the existing strict-threshold and randomized checks.

## Whole Node decoder gate

One own-produced HEVC Default stream: crowd_mot17_09, 1280×720, 150 frames, 600 kbps. Encoder provenance is `fea384fd`; frozen decoder baseline is `a812a89e`. Candidate browser module was built from `5acf3a94` (runtime trial `f39185dd` plus cfg cleanup); subsequent `14254708` only derives `Clone, Copy` on the private mask bundle to satisfy strict lint, with no arithmetic or dispatch change.

Both use release wasm32-unknown-unknown, `+simd128`, 8 MiB stack, matching wasm-bindgen toolchain, rustc 1.99.1 and Node 22.21.1. `host-timed.sh` pins Node to reserved logical CPU 14. Seven interleaved baseline/candidate pairs reverse order every other pair. Each process performs a separate decoded-I420 hash pass, three warmups, then one timed 150-packet decode pass. Module load/compile, output hashing and warmups are outside the reported decode time. All 14 decoded hashes match the frozen native scalar result.

| Pair | Baseline ms | Candidate ms | Saving |
|---|---:|---:|---:|
| 1 | 258.973134 | 256.769386 | +0.8510% |
| 2 | 256.971229 | 264.235162 | -2.8267% |
| 3 | 259.028696 | 254.827975 | +1.6217% |
| 4 | 248.608495 | 253.672707 | -2.0370% |
| 5 | 245.716403 | 243.558630 | +0.8782% |
| 6 | 243.975687 | 240.712455 | +1.3375% |
| 7 | 258.063993 | 254.945817 | +1.2083% |

Minimums: **243.975687→240.712455 ms, 1.3375% saving**, satisfying the requested ≥1% minimum-time criterion over seven interleaved pairs. The paired median saving is **0.8782%**, and two pairs regress. This is a narrow result under the selected minimum-time adoption rule, not evidence of robust >1% improvement in every round or across all streams. No additional retiming was used to select the result.

Host 1-minute load before processes ranged **33.13–37.65**; full 1/5/15-minute before/after loads are in the raw JSON. Reserved-core affinity and the exclusive timing lock isolate timing jobs but do not remove every frequency, thermal or system-load effect. No relaxed-module performance claim or browser rendering/end-to-end claim is made.

## Provenance and validation

- Baseline wasm SHA256: `7a2b5460644dc15a42ecf7cb8820b4afc2ecdcba0ab16f1f20e6b59a4d4876c9`.
- Candidate wasm SHA256: `4f364d534b70c63cc9214194d00e1527c256292c4d3bc41ab24f059dc7c55d9b`.
- Stream SHA256: `1564d68cc4bf5421bd0280f121da6c791bb97a3e86debda07d4b6d54e7cd2a26`.
- Decoded I420 SHA256: `23617579694c5677d1474f8dace410398bd1e38724adb2855ec9e321e4187071`.
- Native AVX2 codegen guard: complete standalone production-kernel assembly is identical after normalizing local basic-block label names (instructions and branch targets unchanged), SHA256 `385121161f6ff26fcb076b64d15e7f7fcd5f1dda23b1a3452e5d64cdb3969a0a`. This guards the shared helper factoring, not final linked binary layout.

Validation passed on `14254708`:

- Ordinary SIMD128 full checkasm: **2,410,536 cases**, seed 1592594996, 200 iterations.
- Relaxed SIMD full checkasm: **2,672,680 cases**, same seed/iterations; includes the additional relaxed-dot exhaustive cases.
- Strict `nc-dsp` + `nc-checkasm` all-targets clippy passed for wasm32-wasip1 with ordinary and relaxed SIMD flags.
- Native full Cargo/checkasm rebuild was intentionally omitted after the coordinator accepted the identical complete AVX2 codegen guard. The shared helper's native instructions/control flow are unchanged; both WASM suites directly compare the changed runtime against scalar.
- Ordinary checkasm wasm SHA256: `c7b1ccf1392d052810c73c519ef4445aeb617f11523a4908fb0f49c343242a04`.
- Relaxed checkasm wasm SHA256: `e63384c5cb9e88b9cfdb1a7d57b8b9da9737a9fde5b57b04c2d23860994e3abb`.

All builds/checks used private targets, four Cargo workers, 8 GiB/no-swap scopes and bounded stages. No Jetson validation or timing was used.

Artifacts under `~/nanocodec-data/work/astra-wasm-hevc-mask/`: build recipe/log, `manifest.json`, gate log, validation script/log, native extraction script and normalized assembly. Shared fixture/module/raw timing provenance: `work/astra-wasm-decode-audit/{fresh-streams.json,baseline-pkg,hevc-mask-pkg,hevc-mask-hevc-gate.json,decode.mjs,gate.py}`. No native runtime optimization or other-codec speed claim is part of this change.
