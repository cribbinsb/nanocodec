# HEVC checked MC buffer dispatch: rejected WASM trial

Candidate `7a9b2e5d`, runtime baseline `0690bd83`. Only `nc-hevc/src/inter.rs`: call existing checked `Dsp::predict_samples` using established view slices/strides instead of `Dsp::predict`. Same dispatched kernels and safety checks, no SIMD arithmetic or unsafe changes. Measured parent self costs prompted the trial: dispatch3.20/3.51% and predict_view2.68/4.27% on720p/1080p.

**Shelved; runtime not landed.** Required1% whole-decode improvement per stream was not met. Each pair runs separate Node22.21.1 processes, full supplied stream, one per-picture hash pass, three warmups, then one decode-only timed pass. AB/BA order alternates; seven pairs per stream under exclusive host lock/core14. No display/hash/compile in timed loop. All28 processes match every supplied framehash:901 and754 pictures.

| Clip | Baseline minimum ms/frame | Candidate minimum ms/frame | Minimum saving % | Paired median saving % | 1-minute load range |
|---|---:|---:|---:|---:|---:|
| axis-m5074-720p | 1.489630 | 1.478147 | +0.770870 | +1.501714 | 5.90–7.69 |
| axis-p1375e-1080p | 3.729122 | 4.455189 | -19.470203 | -1.706835 | 6.23–25.98 |

The1080p run experienced substantial changing background load (individual times rose from~3.7 to~5.3ms/frame). The minimum result fails the gate, but **do not attribute its entire apparent slowdown to this code change**. No broad performance claim follows from noisy pairs.720p also misses1%, so no additional timing or correctness builds were needed to reject it.

## axis-m5074-720p raw pairs

| Round | Baseline ms/frame | Candidate ms/frame |
|---|---:|---:|
| 1 | 1.489630 | 1.545440 |
| 2 | 1.493788 | 1.496367 |
| 3 | 1.541884 | 1.490457 |
| 4 | 1.500683 | 1.478147 |
| 5 | 1.495390 | 1.516987 |
| 6 | 1.552724 | 1.509613 |
| 7 | 1.530264 | 1.492080 |
## axis-p1375e-1080p raw pairs

| Round | Baseline ms/frame | Candidate ms/frame |
|---|---:|---:|
| 1 | 3.729122 | 5.111974 |
| 2 | 5.020399 | 4.455189 |
| 3 | 4.571897 | 4.896327 |
| 4 | 5.065041 | 5.151493 |
| 5 | 4.571308 | 5.028517 |
| 6 | 5.274168 | 5.179817 |
| 7 | 4.979690 | 5.021042 |

Validation: existing native scalar-equation interpolation oracle passes all4/8/16/32/64 sizes, luma/chroma, interior/border/far-gather cases; strict nc-hevc lib/tests clippy passes. Full WASM per-picture hashes above pass. No new kernel was added and no extra WASM checkasm build was run after the performance rejection. Candidate module SHA256 `2fbf02ea354ae50df3c9055d9646e6803f240bde125f7f1d109b82b8ed1da02f`.

Evidence: work/astra-wasm-hevc-real/{mc-samples-gate.json,mc-samples-gate.log,build-mc-samples.sh,build-mc-samples.log}; native checks work/astra-hevc-real-tools/check-mc.log. Frozen source retained in astra-hevc-mc-samples. No other decoder comparison.
