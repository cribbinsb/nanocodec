# H264 decoder Intra8x8 DSP reuse — measured candidate

Candidate runtime2893fc9a plus test-style follow-up9fe13df4; baseba981fb2 has no runtime changes relative to baselinea812a89e. Changed only nc-h264/src/decoder/{intra,recon}.rs. Existing nc-dsp predictor reused, no new DSP kernel. Emitted WASM function533 contains v128.load8x8_u, i16x8 shifts/adds, i8x16 shuffles and vector stores (artifact h264-intra-wasm-kernel.asm), confirming actual SIMD arithmetic in the portable row implementation. Raw neighbor availability preserved, filter applied once, packed8x8 copied to picture before residual. Scalar4/16/chroma unchanged; independent scalar8 oracle retained in tests.

Native focused5tests and strict nc-h264 lib/tests clippy PASS. Fixtures compare all legal modes/all16 availability combinations,8random patterns plus0/255/checker/ramp, unaligned origin, fullplane equality; missing-picture-edge test verifies illegalmode no-write and DC128/padding. Source/header check: actual frozen encoderfea384fd enables Default h264.intra8x8=2.0 and PPS transform8x8 flag. Inverse8 profile share is not treated as intra-only share.

Plain SIMD128 release browser module9fe SHA f2751c8d7de765ae085c7d08f247897b9a5796a8d1363e384266aabc1e71f4d7, private target/output, recipebuild-h264-intra.sh. Same flags/wasm-bindgen as baseline. Node whole decode gate:150packet720p crowd Default own stream, three warmups each process, seven alternating pairs, shared host-timed lock/core14. Module instantiation/read/hash outside timed interval; timing includes BrowserDecoder.decode work, excludes decoded_i420 copies/hash. Every run hashes all decodedI420 before warmup and matches native scalar baseline. All14 identity checks pass.

**Requested minimum gate PASS:** baseline223.590906ms vs candidate217.974379ms, saving2.511966% (threshold1%). Pair median saving1.363234%, all7 pairs positive but smallest0.038827%. No statistical-confidence claim. Node version: v22.21.1. Host load averages were roughly34–36(one-minute),31(five-minute),23(fifteen-minute); reserved CPU isolated, hostwalltime explicitly allowed. This is a single-stream gate, not universal decoder speed evidence.

|Round|Baseline ms|Candidate ms|Saving%|
|---|---:|---:|---:|
|0|228.359926|219.243762|3.992016|
|1|224.332254|222.499630|0.816924|
|2|225.776327|225.688664|0.038827|
|3|223.590906|220.542839|1.363234|
|4|226.879434|220.711519|2.718587|
|5|225.800461|217.974379|3.465928|
|6|231.107332|229.557421|0.670646|

WASM SIMD128 checkasm PASS: 2,407,736 cases, seed 1592594996, 200 iterations, Node WASI runner with its required --no-turbo-fast-api-calls workaround. Relaxed-SIMD browser identity PASS for all 150 frames: I420 SHA256 `13820695c1c6e859c3acdfba9bcb89c0be44d029615c4e536a15cd25f87c5dd3`, matching ordinary SIMD and native scalar. Relaxed module SHA256 `45b390e57e676b5dac72f91f1b093548c17a1f3ab14f104a925f938002bb45cb`; built with +simd128,+relaxed-simd in an isolated target. No relaxed timing claim. **Adopted after root review** under the requested >=1% whole-decode minimum gate. Coordinator owns postlanding verification. Artifacts: h264-intra-source.json, build-h264-intra.log, h264-intra-h264-gate.json, h264-intra-gate.log, h264-intra-recheck.log, h264-intra-wasm-check.log, h264-intra-relaxed-identity.json and build-h264-intra-relaxed.log.
