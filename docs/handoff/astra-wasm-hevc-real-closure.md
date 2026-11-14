# Real-camera HEVC WASM closure

Baseline `0690bd83`; [profile/tool inventory](astra-wasm-hevc-real-profile.md) landed first as `156f4088`. **No runtime candidate was adopted.** Every candidate gate run matched all supplied901/754 picture hashes. Original inputs stayed read-only, and no input media or decoded video was copied into the repo.

## Whole decode timings

Node22.21.1, plain SIMD128 release, reserved core14/host lock. Minimum of seven interleaved full-stream rounds; separate processes, three warmups each. Each row uses its own paired baseline; do not mix minima across trials. “Trial” is an unlanded candidate, not a published after version.

| Trial | Clip | Before ms/frame | Trial ms/frame | Saving % | 1-minute load |
|---|---|---:|---:|---:|---:|
| mc-outline | axis-m5074-720p | 1.507665 | 1.496454 | +0.743611 | 8.94–15.84 |
| mc-outline | axis-p1375e-1080p | 3.742117 | 3.701775 | +1.078051 | 5.94–10.74 |
| mc-samples | axis-m5074-720p | 1.489630 | 1.478147 | +0.770870 | 5.90–7.69 |
| mc-samples | axis-p1375e-1080p | 3.729122 | 4.455189 | -19.470203 | 6.23–25.98 |
| intra-prep | axis-m5074-720p | 1.540856 | 1.577085 | -2.351223 | 20.31–23.93 |
| intra-prep | axis-p1375e-1080p | 3.660805 | 3.769070 | -2.957409 | 4.96–28.17 |

None clears1% on both streams. Background load varied substantially during1080p runs; do not attribute the large apparent checked-buffer slowdown entirely to code. Raw pairs/medians remain in each report. No comparison with another decoder was measured or claimed.

## Decisions

- [MC outlining](wasm-hevc-mc-outline.md): actual luma32 stack256→0 and body1430→683 WAT lines; chroma16 already stackless.720p below1%; runtime8d46afd7 shelved.
- [Checked MC buffer dispatch](astra-wasm-hevc-mc-samples.md): existing safe API, native scalar-equation oracle and lint pass.720p below1%;1080p gate fails amid load drift. Runtime7a9b2e5d shelved.
- [Contiguous intra preparation](astra-wasm-hevc-intra-prep.md): independent scalar tests and lint pass; both streams miss the speed gate. Runtimef763aeba shelved.
- Pair-window follow-up: summed two_d self time in the **outlined diagnostic module**, not unmodified baseline attribution, is0.9138%/0.6829%. Below2% priority; no extra implementation/build. Remaining put time includes copy, one-direction filters and setup; it is not all attributed to copies.
- Both streams disable SAO,AMP,weights,tiles,WPP; actual bi0. CTB32,TU4–32,all35 intra modes occur. Integer luma phases cover97.71%/98.65% of recorded prediction area. Hot copy arithmetic already vectorized; individual inverse32/deblock/intra arithmetic entries below2%.

Largest enclosing baseline symbols remain CTU block23.61–25.36%, quadtree9.05–10.05%, loop-filter advance9.09–9.91%, prediction_unit9.55–10.52%. They contain inlined work and cannot be called pure control or individual kernels from these samples alone. Decoder control outside kernel/callsite scope was not changed.

No additional synthetic WASM checkasm build was required after rejection by performance: no new kernel was adopted or claimed checkasm-verified. Existing scalar references and focused checks were retained. Prior four WASM landings remain with the coordinator verifier.

Artifacts: work/astra-wasm-hevc-real (source/module provenance, per-frame identity, raw gates, runners, rankings, closure-results.json), work/astra-hevc-real-tools (clean stat inventory/phase report), work/astra-wasm-hevc-mc (emitted code and branch profiles).
