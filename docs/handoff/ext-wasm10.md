# Browser deep output and SIMD128 u16 kernels — 2026-11-16

Review branch `feature/ext-wasm10`, worktree
`~/nanocodec-data/worktrees/ext-wasm10`, baseline `4a5b8dd1b`.
The brief explicitly reserves merging to the coordinator: this branch has
not been landed or pushed. Runtime checkpoints: `43667e853`, `a9191480a`; final browser build
`cb3227384` adds only clean display-error handling after that codec/kernel
checkpoint. Later commits contain documentation only.

## Output contract

`BrowserDecoder.decode` / `decode_frame` accept the decoders' supported
AV1 Main 10, HEVC Main 10, VP9 profile 2, H.264 High 10 and VVC Main 10
packets. The existing one-access-unit, decoding-order contract remains;
this adds sample-depth support, not a general demuxer or presentation queue.
AV2 is unchanged.

Native samples stay in u16 decoder references. Only a shown deep picture
is shifted, plane by plane, into a reused eight-bit display `Picture`.
`bit_depth` and `chroma_bit_depth` expose the native depths (zero before
output), and `decoded_i420_u16()` copies native Y/Cb/Cr words without
losing low bits. The existing `decoded_i420`, `i420_frame`, `rgba_frame`,
PSNR and error-map interfaces operate on the eight-bit display picture.
Mixed HEVC luma/chroma depths use their respective shifts. Cropping is
applied before conversion. This is truncation, without dithering or HDR
tone mapping; colour matrix/range selection remains the renderer's job.

The browser still needs an even 4:2:0 visible window. Odd windows retain
their existing native/conformance interfaces. Hidden AV1/VP9 packets do
not convert the old picture again. Eight-bit output borrows the original
picture and does not allocate a conversion picture.

HEVC/VVC expose `decode_shown_any_depth` plus `shown_high`; H.264 retains
deep decoding-order output beside its original eight-bit output. The
AV1/VP9 instances expose deep-only views so checking an eight-bit frame's
depth does not construct another set of plane views. VP9's browser route
uses the same checked `decode_and_show` graph at both depths.

## Profile and shared families

Node Inspector profiles of WASI `web` builds, 60 public FourPeople frames,
1280x720 at 10 bits, identified the following scalar costs. Sampling is
diagnostic and is not an instruction-count measurement:

- AV1: 64-/32-wide prep together about 47% of samples, compound average
  about 9%, put about 6%; deblock about 2%, inverse about 1%.
- HEVC: SAO edge application about 20%, 32-point inverse about 9%, weighting
  about 10%, MC prep about 14%.

Added ordinary SIMD128 dispatch inside the existing families:

| Family | Added WASM u16 path |
| --- | --- |
| AV1 MC | 4/8/16/32/64-wide put/prep, scaled prediction and compound prep, affine warp; existing I16x4/I16x8 lane graphs |
| AV1 compound | Average, distance, mask, inter-intra, OBMC; existing shared blend graph |
| AV1 inverse | Existing I32x4 butterfly graph, DC and EOB-pruned paths, guarded 12-bit fallback |
| HEVC/VVC inverse | Bounded shared I32x4 inverse transforms |
| HEVC/VVC MC and weighting | The existing whole-row reference graphs under SIMD128 target features, as in the native vector wrappers |
| VP9 MC/deblock | The same vector-wrapper family |
| HEVC/VVC SAO edge application | Shared u8/u16 edge graph over I16x8, depth clipping and scalar tails; 16-bit samples fall back to scalar |

No codec-local kernel copies. AV1 compound u8 function pointers (including
the common difference-mask function) retain their previous WASM routes.
The scalar references remain. SAO word arithmetic supports depths through
15, with a saturating offset addition followed by Clip1; a new checkasm
corpus covers vector/tail widths, unaligned rows, four edge classes,
10/12/15/16-bit extrema and extreme signed offsets, including untouched
padding. The u8 SAO adapter retains its original byte-saturating stores.
The AV1 families already carry dav1d BSD-2 attribution; `THIRD_PARTY.md`
records the WASM extensions. No new external implementation was copied.

Profile-led scope: AV1 high-depth deblock/intra/restoration/grain and CDEF,
H.264 high-depth kernels and other less hot deep families remain candidates
for later work. This branch does not claim complete u16 SIMD coverage.

## Reproduce

All retained evidence and frozen binaries live under
`~/nanocodec-data/work/ext-wasm10/`. `baseline/` is the unmodified
`4a5b8dd1b` build; `candidate/` is the first implementation; `final/` holds
the review build. Build/check logs retain intermediate failures and fixes.
Public CTC data alone was used on AWS. No private clips were uploaded and
no decoded YUV was written. Heavy work used nc-remote, cargo-capped and
nice 19; local wall timing uses the exclusive reserved-core host-timed
wrapper and CPU 14. WASM uses the `web` profile (thin LTO, one codegen unit),
8 MiB stack and wasm-bindgen 0.2.105. Both browser modules carry `analysis`,
as in the demo build.

`web/tests/high-depth-fixtures.py --source PATH/FourPeople_1280x720_60_E.yuv
--output DIR --codecs av1 hevc h264 vp9` makes compressed 10-bit fixtures
and FFmpeg native-word / display-byte hashes. The public eight-bit source
is converted to ten bits before encoding; these are syntax/storage and
performance fixtures, not HDR content. The original AV1/HEVC measurement
streams and exact encoder commands are frozen in `baseline/` and
`build-baseline-web.sh` (SVT's installed build falls back from preset12 to11).

`node --no-turbo-fast-api-calls web/tests/high-depth.mjs PKG STREAMS
GOLDENS_JSON REPORT_JSON [EIGHT_BIT_MANIFEST]` checks native u16 words,
truncated display bytes, pointer output and RGBA for every shown frame.
The optional manifest also checks deep→eight→deep sequence switching.

`python3 web/tests/high-depth.py --pkg PKG --streams STREAMS --expected
REPORT_JSON --output OUT` plays AV1/HEVC through the production demo
`decode-worker.js` and CPU/WebGL2 renderers in headless Chromium. It checks
every transferred frame and the final canvas against the native API output
and writes four screenshots. This serves a local isolated test endpoint;
it does not publish or replace a deployment.

The remote `final-checks.sh` runs ordinary/relaxed checkasm, the three
requested official suites through a WASI CLI adapter, native unit/clippy
and checkasm checks. The adapter preopens only the public conformance
corpus and maps `/dev/stdout` to the CLI's `-`, so the normal conformance
runner hashes streamed output unchanged. Node 22 WASI uses
`--no-turbo-fast-api-calls`, as required by the existing canonical runner.

## Results

### Throughput

Node 22.21.1 on the Ryzen 5950X reserved CPU 14, the same frozen baseline and
final WASI modules, public FourPeople 720p, 60-frame ten-bit streams. Four
warm-up passes precede seven interleaved paired passes; report the median
for each module. Output is discarded for this decode-only comparison:

| Codec | Before (`4a5b8dd1b`) | After | Ratio |
| --- | ---: | ---: | ---: |
| AV1 | 82.05 fps | 254.57 fps | 3.103× |
| HEVC | 170.61 fps | 246.79 fps | 1.447× |

Evidence: `deep-speed-final.json`, `measure-final.py`, `wasi-bench-final.mjs`,
`measure-final.log`, and `artifact-sha256.json`. Earlier two-warm-up/three-pass
figures in the progress inbox are superseded by this stable paired run.
These are content- and host-specific decoder measurements, not an encoder
quality comparison or an AWS wall-clock claim.

The final nc-web module also delivers **243.29 fps AV1** / **208.59 fps HEVC**
including truncation, RGBA conversion and the copy out of WASM memory
(`browser-speed-final-{av1,hevc}.json`; fastest of five complete passes,
the existing bench-runner metric). The old BrowserDecoder rejects these
deep streams, so there is no fabricated before/after browser-API ratio.

### Eight-bit guard

Six public 720p controls retain identical I420 output. Each table value is
the median of paired percentage differences in decode time, positive
meaning slower. H.264/AV1 use 20 warm-ups then 15 paired passes; the other
four use 5 warm-ups then 7 paired passes. The display/RGBA handoff is timed
separately in the underlying reports.

| Codec | Decode time change | 95% bootstrap interval |
| --- | ---: | ---: |
| H.264 | −1.33% | −2.60…+0.80% |
| HEVC | −1.53% | −2.98…+1.61% |
| AV1 | +0.61% | −1.46…+3.02% |
| VP9 | −1.50% | −1.67…−0.35% |
| AV2 | −0.94% | −1.47…−0.17% |
| VVC | −0.72% | −0.86…−0.58% |

No resolved eight-bit slowdown. `eight-bit-summary.json` records 20,000
fixed-seed bootstrap resamples and links every value to the raw paired
runs. H.264/HEVC/AV1/VP9 use existing public reference streams; AV2/VVC use
30-frame own streams of public FourPeople, generated by `finish-build.sh`.

The short five-warm-up runs initially suggested 3–4% H.264/AV1 regressions.
Longer ordinary-V8 warm-up removed a measurable difference; a diagnostic
`--no-liftoff` control also gave neutral decode results (H.264 −0.89%,
AV1 +0.24%). This is consistent with V8 tiering during the shorter runs,
not proof that every cold-start cost is identical. Node Inspector profiles
and disassembly are retained: 99 of the 100 hottest matched functions have
identical opcode counts/histograms, covering 99.87% of their sampled hits;
only the packet-level H.264 dispatcher adds work. Address relocations are
not counted as an instruction reduction. The diagnostic does not change
production flags or introduce a browser warm-up heuristic.

### Exactness and tooling

| Check | Result |
| --- | --- |
| Ordinary SIMD128 checkasm vs scalar | 2,728,652 cases, zero mismatches |
| Relaxed SIMD128 checkasm vs scalar | 2,990,796 cases, zero mismatches |
| Native AWS AVX2 / AVX512ICL checkasm | 2,728,652 each, zero mismatches |
| WASI AV1 libaom conformance | 242/242: 176 eight-bit + 66 ten-bit |
| WASI HEVC v1 conformance | 147/147: 136 eight-bit + 11 ten-bit |
| WASI VP9 libvpx conformance | 305/305: 303 eight-bit + 1 ten-bit + 1 twelve-bit |
| Native nc-web unit tests | 25/25 |
| Clippy, all targets, warnings denied | Native nc-web/checkasm and WASI SIMD128 checkasm pass |

Official conformance and kernel checks ran at `a9191480a`; the final
`cb3227384` edit is confined to the browser's shown/error flag (plus a
corrected SAO bound comment and test refinements), so it changes no CLI
codec or kernel arithmetic. Final nc-web binaries identify `cb3227384` in
`pkg/build.json`; their exact hashes are in `artifact-sha256.json`.

Both final browser module variants match FFmpeg's native u16 words and
truncated display bytes on 241 fixture frames: AV1/HEVC/H.264/VP9 sixty
frames each, plus the first VVC DMVR_B_4 picture (also matched to the
published conformance MD5). Every supported codec also passes
10→8→10 switching on one decoder, including VVC's 128→1280→128 dimension
changes. Reports: `node-api-final.json`, `node-api-relaxed-final.json`.
The VVC sample is an API smoke, not a general browser presentation-order
or full VVC conformance claim.

Final browser checks also pass:

- All 53 existing reference streams in both browser modules: **106/106**
  match per-frame reference MD5s (`reference-streams-final.log`).
- Headless Chromium 148.0.7778.96: deep AV1 and HEVC, 60 frames each through
  both CPU and WebGL2, every transferred frame and final canvas exact.
  Reports/screenshots: `browser-final/`, `browser-final.log`.
- Existing full product smoke: synthetic webcam, pause/resume, forced keys,
  live rate changes, resizing, pre-encoded views, WebGL/context-loss and
  CPU fallback, AV1 grain, VP9/AV2/VVC live decode all pass. Maximum 3 frames
  in flight, no page errors (`product-smoke-final.log`).

`browser-checks.log` is empty on success; the scoped shell exits 0 only when
all five commands succeed. All browser checks use the final `cb3227384`
ordinary/relaxed modules. The temporary clean baseline source worktree was removed after verification;
its frozen binaries and evidence remain. No deployment, landing, push,
subagent or second Codex conversation was started.
