# VP9 SIMD128 paired loop filtering

Candidate `99fc626b`, runtime baseline `a812a89e`. Reuse existing AV1 sixteen-byte lanes and paired tile IO in the VP9 dual schedule already used on NEON. No new arithmetic, unsafe accesses, kernel signatures or native schedule. Short groups retain eight-line/scalar tails. Baseline self profile:16-tap17.95%,eight-tap4.96% of whole decode.

Fresh own crowd Default720p,150frames,CBR600,intra-period300. Provenance: `astra-wasm-decode-profile.md` and work/astra-wasm-decode-audit/fresh-streams.json. Node22.21.1,release plain SIMD128,CPU14,exclusive timing lock. Seven interleaved AB/BA rounds; each variant has separate hash pass,three warmups,one decode-only pass. No profiler/display.

| Round | Baseline ms/150frames | Paired ms/150frames |
|---|---:|---:|
| 1 | 271.875 | 261.210 |
| 2 | 276.492 | 269.201 |
| 3 | 274.947 | 271.907 |
| 4 | 273.369 | 266.056 |
| 5 | 272.658 | 273.098 |
| 6 | 278.407 | 271.764 |
| 7 | 277.196 | 270.995 |

Minima **271.875 → 261.210 ms**, **1.812503 → 1.741400 ms/frame**: **3.923% less whole decode time**, above1% gate. All14 hashes equal native scalar. Median of paired savings is2.386%; six of seven pairs improve. One-minute load23.62–25.55. Measures plain SIMD128 Node/x86, not browser/Arm or relaxed-module speed.

Strict WASM clippy passes. Ordinary SIMD128 checkasm passes **2,407,752 cases**; relaxed SIMD128 passes **2,669,896 cases**. Existing VP9 filter cases cover0/1/4/7/8/9/15/16/17/24/31/32lines,allwidths,threshold fallbacks,mixed masks,bothorientations,exact footprints. Both checkasm runs exited successfully. Native filtering remains unchanged.

Artifacts: `/home/mark/nanocodec-data/work/astra-wasm-decode-audit/` files `vp9-paired-vp9-gate.json`, `vp9-paired-gate.log`, `check-vp9.log`. Candidate module SHA256 `2e724bcef2fc92599d38da45b1192a2de498eddb3c95159c551e74b3a1765f15`.
