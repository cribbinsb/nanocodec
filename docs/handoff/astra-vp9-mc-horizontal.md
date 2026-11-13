# VP9 horizontal NEON trial: shelved (2026-11-13)

**Do not adopt `82e2a6ae`.** The four-row dot-product first pass is exact, but the final whole-decoder comparison is flat/mixed. Preserve `feature/astra-vp9-mc-fourrow` and its artifacts; no runtime changes from this trial landed.

The libvpx v1.16.0 four-row horizontal schedule uses exact N+7 source loads, signed dot products, seven-bit rounding and byte clipping. Broad trial `c6b0c0e9` improved four-wide 2-D blocks but added SIMD-register saves on unchanged paths. Final `82e2a6ae` restricts the dot pass to four lanes and prepares vertical filters after horizontal, removing those saves.

A focused Jetson core-3 repeat (five alternating rounds, C/2C slopes, eight times the initial call counts) measured 24.55–25.03% cycle gains for four-wide regular/smooth/sharp 2-D blocks. However, bilinear vertical 32/64 remained 7.84%/11.20% slower despite unchanged instruction counts; regular 16x16 2-D was 4.02% slower. No further variants were attempted.

## Final whole-decoder decision

Frozen baseline `fea384fd` versus candidate `82e2a6ae`, seven existing VP9 streams, three alternating rounds under the exclusive Jetson timing lock. Minimum hardware cycle counts give the changes below; positive is worse. Every streamed output MD5 matches the libvpx reference manifest. No decoded YUV files were written.

| Stream | Cycle change |
| --- | ---: |
| crowd1080.3000k.ours.vp9.ivf | +0.1425% |
| crowd1080.3000k.vpxgood.vp9.ivf | +0.0081% |
| crowd720.1000k.svc-l2t1.vp9.ivf | +0.1595% |
| crowd720.1000k.svc-l2t3.vp9.ivf | +0.0400% |
| crowd720.1000k.vpxrt.vp9.ivf | +0.0092% |
| crowd720.600k.ours.vp9.ivf | -0.0648% |
| resize1080.vector.vp9.ivf | -0.1870% |

This is not a convincing practical gain. The trial is shelved without another run.

Validation: broad horizontal AVX2/NEON checkasm each passed 1,153,801 cases, including exact-window tails and direct plain-NEON fallback checks. Final narrow native/ARM strict clippy passed and all 160 fixed-call baseline/candidate/libvpx checksums matched. Combined source `98b841b0` (narrow horizontal plus the separately rejected vertical trial) passed 1,338,134 AVX2/NEON/ordinary-WASM cases and 1,600,278 relaxed-WASM cases.

Artifacts: `~/nanocodec-data/work/astra-vp9-mc-fourrow/FINAL-REPORT.md`, `decode-counts.json`, `decode-narrow-measure.log`, and `narrow-repeat-{counts,summary}.json`. Decoder SHA-256: baseline `046f8a6039e2c1bc8ed1e775d2b198f0c47d2903b399f8d80ac2ab31e5aa7d06`; candidate `c4d9df90cdcb85c881bae355644b2b0ab33b29701a5004c36fa9a6bf049d4216`.
