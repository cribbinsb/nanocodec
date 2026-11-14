# Shared CABAC encoder trial — rejected (2026-11-14)

**No runtime adopted.** The safe shared engine was byte-exact, but HEVC Fast
regressed and H.264 was mixed. VVC gains were too small to justify the combined
change. Candidate `801d3856` remains on private branch `astra-cabac-shared`; no
new isolated variant or retiming is planned.

## Matched whole-encoder gate

Baseline dbf385e3d4eb7ffe44045174aed370d2813de3cf; candidate 801d38567d00a1445aebbc3bdd5ad70ca3de16ad. Both include serve5 70dbc8c4. Same Jetson source and target paths, sequential capped -j4 plain release/fat-LTO builds; identical toolchain/flags. Source hashes, archive hashes, version and frozen binary SHA256 are in baseline.json/candidate.json. All extracted Rust sources touched before each build.

Identity: all 18 cases (three codecs × two presets × three clips), 13 frames, exact compressed stream/reconstruction/own-decoder SHA256. Own decode is not independent conformance. No raw output YUV saved.

Cycles: 150 frames, three alternating pairs per clip, exclusive core 3 lock, CBR 600 / intra 300 / buffer 1000 ms, same FPS and input bytes. Each collection releases lock before the next. Percentages are candidate versus baseline; negative is faster. Minimum-cycle criterion and paired medians are reported separately.

|Codec/preset|Lowlight min Δ|Crowd min Δ|Bodycam min Δ|Aggregate min Δ|Paired medians (L/C/B)|
|---|---:|---:|---:|---:|---|
|h264 default|-0.2929%|-0.2637%|-0.6017%|-0.4145%|+0.3081%/-0.2637%/-0.8352%|
|h264 fast|+0.4561%|+0.5938%|-0.7789%|-0.0284%|+0.7001%/+2.0931%/-0.7084%|
|hevc default|+0.1134%|-0.5435%|+0.3054%|-0.0152%|+0.0995%/-0.5006%/+0.3054%|
|hevc fast|+0.8973%|+0.9230%|+0.3891%|+0.6921%|+1.1175%/+0.7550%/+0.4259%|
|vvc default|-0.1669%|-0.1757%|-0.4916%|-0.2941%|-0.2847%/-0.1757%/-0.5442%|
|vvc fast|-0.2128%|-0.3361%|-0.8247%|-0.4899%|-0.3482%/-0.3361%/-0.5151%|

## Host instruction guard

Host guard (10-frame crowd, Callgrind whole Ir): H264 Default/Fast −0.024906/−0.051256%; HEVC +0.515342/+1.008699%; VVC −0.052314/−0.103739%. Source-path-matched release pair; artifacts work/astra-entropy/cabac-host. Instructions do not prove cycle savings.

## Engine and per-call evidence

The candidate adds safe `nc-common::cabac_encoder` arithmetic/output policies:
`Copy Registers<Avc/Hm>` separate from `Vec` byte output. Codec context models
and updates remain local. HEVC/VVC retain their buffered-byte carry, table
renormalization and partial-bit finish; VVC avoids its old per-byte `BitWriter`
work. H.264 retains its by-value `code_run`, queue layout, separate stop-bit
flush and exact `bit_len` convention. The HM table is not replaced by H.264's
CLZ formula: the representable LPS=2 case has different shift behavior.

Jetson seven-pair synthetic full-stream probes include initialization, input
generation, finish and allocation/disposal. Representative 1024-operation
histories, candidate/baseline ratios:

|Codec/history|Cycles ratio|Instructions ratio|
|---|---:|---:|
|HEVC balanced|0.999|1.010|
|HEVC 90% MPS|0.993|1.028|
|HEVC mixed|0.969|0.998|
|HEVC bypass (16 bits/call)|0.852|0.990|
|VVC balanced|0.772|0.880|
|VVC 90% MPS|0.901|0.878|
|VVC mixed|0.651|0.721|
|VVC bypass (16 bits/call)|0.438|0.520|
|H.264 register-local balanced|1.003|1.046|
|H.264 register-local 90% zero|0.998|1.000|
|H.264 register-local mixed|0.997|1.045|
|H.264 register-local bypass (one bit)|1.015|1.039|

These histories exclude real syntax/context-selection frequency. The original
H.264 synthetic run was outlined; only the corrected inlined harness above is
used. Its assembly keeps low/range/count in registers for both arms. Per-call
VVC savings did not translate proportionally into whole encoding; syntax
caller shares must not be labelled pure arithmetic-engine cost. Reports and
raw counters: `work/astra-cabac-probe/` and `work/astra-cabac-h264-probe/`.

## Exactness and limitations

Frozen originals at `2dc89a37` versus candidate modules pass 4,096 streams per
codec. HEVC/VVC each cover 1,046,556 mixed operations, bypass widths 0..32 and
both termination values, with exact contexts, final bit lengths and bytes.
H.264 covers 2,095,110 operations, all initialization identifiers and QPs 0..51,
checking contexts and `bit_len` after every operation; 20 explicit `code_run`
histories also pass. The 18 focused crate tests include H.264's existing
4,000-case literal specification oracle and new frozen byte/bit-length fixtures.
Strict native all-target lint passes for all four changed crates. Details:
`work/astra-cabac-shared/VALIDATION.md`.

All 18 short whole cases match, but they are not an independent decoder or
exhaustive stream-conformance claim. Three timing pairs are a bounded adoption
screen, not proof that every small change is statistically significant. The
same source path removes the earlier CDF trial's path mismatch, but measured
whole movement still includes compiler layout and inlining effects; no causal
claim is made from instruction counts alone.

Decision: do not land this combined runtime. VVC improves all six clip/preset minima, but aggregate savings are 0.2941% Default and 0.4899% Fast; HEVC Fast regresses in all three clips (aggregate +0.6921%), and H264 Fast is mixed/flat. This is not an acceptable three-codec gain. Preserve candidate and measured artifacts; no retiming, additional variants or runtime landing. Final VVC Fast waited behind an external shared-lock build before acquiring the exclusive timing lock; it did not overlap that build.


## Artifacts

`work/astra-cabac-whole/` contains `baseline.json`, `candidate.json`, archive
and source manifests, build logs, `identity/results.json`, and each of
`{h264,hevc,vvc}-{default,fast}/results.json`. Frozen binaries remain at the
same Jetson work directory under `bins/`. The host guard is
`work/astra-entropy/cabac-host/REPORT.md` with `merged/results.json`.
Baseline binary SHA256: `e6187e1d21382e13ac7e95a0d4edad3d468fe71d82cbc667f9ccca7e40dce7ba`;
candidate: `5f018f5b993ee467a6541530748278bb2d980761ea3efd7d85a30fee01df7c1f`.
