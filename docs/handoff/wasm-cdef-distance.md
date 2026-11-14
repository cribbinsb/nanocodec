# SIMD128 CDEF interior tap distances — 2026-11-14

The AV1 Default 720p decoder is 3.30% faster by the minimum of seven
interleaved ordinary-SIMD128 runs. All seven paired changes improve; their
median is -2.86%. This is one own-encoder crowd stream, not a general AV1,
AV2 or browser-device speed claim. The host load was roughly39–42, so the
reserved-core protocol and retained paired results matter.

## Change and measured lowering

Runtime candidate `9a8579685889d49d75dfe72791fc0bac140d4e72`, against
`a812a89efb1b75eb38cb3fc806bfd0f3c8f66326`, changes only
`nc-dsp/src/cdef/simd128_interior.rs`. Its two tap distances are expressed as
`distance<N, DIR, 0>` followed by `distance<N, DIR, 1>`. The exact order remains
primary then secondary at distance0, then primary then secondary at distance1.
No constraints, clipping, source/destination checks, loads, stores, signatures
or other-ISA arithmetic change. Both4×4 and8×8 interior blocks use the helper.
The paired4×4 wrapper benefits through the same entries.

The baseline WASM backend kept the two-distance loop, with runtime direction
indices and secondary weights. Explicit constant distances let both offsets
and weights2/1 fold. Release WASM contains no outlined distance helper;
secondary multiplication becomes widening/shifts. The block8 function no
longer contains `extmul_low_i8x16_s`. Function bodies grow: block8
9,294→13,628 bytes and block4 9,511→14,671 bytes. This trades code size for
less work in the measured hot loop, rather than assuming unrolling is free.

Fresh AV1 profile attribution identifies the interior entries at about12.3%
(block8) and6.6% (block4), with direction search about7.8%. Direction search
is unchanged. This is not a repetition of the rejected NEON byte-plane or
paired-block schedules: it addresses a retained WASM tap-distance loop.

## Matched whole-decode gate

Both modules use release opt-level3, fat LTO, one codegen unit, panic abort,
8 MiB WASM stack and only `+simd128`; wasm-bindgen0.2.105, rustc1.99.1,
Node22.21.1. No relaxed SIMD or gate-profile module was timed. Each process
hashes decoded I420 outside timing, warms three whole passes, then measures
one decode-only pass. Seven alternating A/B rounds run under host-timed.sh,
pinned to reserved core14. Compilation and RGBA display are excluded.

The stream is the coordinator's frozen own Default crowd encode:1280×720,
150 frames,30fps,CBR600kbit/s,buffer1s,key period300. Encoder/scalar oracle is
`fea384fd`, binary SHA256
`694a18ab8ad28807378fa19dbabc5b2361b43eea8043203cebe49406496cc007`.
Full stream commands and hashes are in the artifact fresh-streams.json.

| Metric | Result |
|---|---:|
| Baseline minimum /150 frames |415.570245ms|
| Candidate minimum /150 frames |401.858600ms|
| Minimum-based change |-3.299477%|
| Median paired change |-2.855034%|
| Seven paired changes | -3.611%, -3.299%, -4.329%, -2.855%, -2.683%, -1.913%, -0.614% |

All fourteen timed-process AV1 hashes match the scalar oracle. Separate
candidate H264/HEVC/AV1/VP9 720p150-frame streamed hashes also match scalar.
No decoded files were written. CDEF is shared with AV2; no AV2 performance
claim is made, while generic kernel differential checks cover its arithmetic.

## Validation and provenance

Ordinary and relaxed SIMD128 strict nc-dsp/nc-checkasm all-target clippy
pass. Full scalar checkasm (seed1592594996,200 iterations) passes
2,407,736 ordinary cases and2,669,880 relaxed cases under Node WASI.
Checkasm uses the gate profile for bounded validation; the timed browser
modules above use production release.
Existing CDEF checks cover direction/strength/damping combinations, patterns,
padded/interior equivalence, odd strides, offsets and canary stores. This
candidate adds no new arithmetic or pointer access requiring a new oracle.

Baseline module SHA256:
`7a2b5460644dc15a42ecf7cb8820b4afc2ecdcba0ab16f1f20e6b59a4d4876c9`.
Candidate module SHA256:
`73269e1e7c35fd5a2a10746ab59d43ba415c116ccc243c54c17791c190ae0006`.

Artifacts under `~/nanocodec-data/work/astra-wasm-cdef/`:
`distance-manifest.json`, `build-distance.log`, `gate-distance.log`,
`identities.json`, `validate-distance.log`, baseline/candidate interior WASM
disassembly. Raw rounds are
`work/astra-wasm-decode-audit/cdef-distance-av1-gate.json`; frozen modules and
fresh-streams.json are in that directory. The coordinator owns post-landing
verification; no benchmark selector or harness lands with the runtime change.

## Shelved padded sign lead

Initial source `6debc6d0` replaced the padded filter's sign select with
shift/xor/sub. A tiny ordinary-WASM probe passed7,340,032 exhaustive
signed-difference/strength/shift lanes against scalar and the old expression;
V8 emitted three sign instructions rather than six. However, those are NOT
the hot interior functions: padded block8/block4 account for only0.489% and
0.291% of direct profile samples. Their entire sampled budget is below the
1% whole gate, before residual arithmetic. No package build or timing was
started for that source; it is excluded from this candidate. The sampled
budget is not a deterministic runtime bound.
