# Even-phase NEON dot-product subpixel variance

Candidate `2eccf29d`, baseline `c76c8a2a`, 2026-11-14. Adoption is pending
one whole-encoder comparison; these are per-call results, not whole speed claims.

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
