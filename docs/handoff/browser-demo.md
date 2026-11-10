# Browser demo and Rust subset decoders — 2026-11-07

Latest deployment (2026-11-08): browser source `7137694` (tree equals accepted
main `a4d3aca`), adding the AV1 Fast modeled strong-luma CDEF cap (scale 3) to
the previous `20cdd65` build. Eight CPU-only Node WASM cases (AV1/HEVC ×
Default/Fast × CQP/CBR) match native packets; own and both standard decoders
match reconstruction. HTTP HTML/JS/WASM bytes equal the verified build (new
WASM `aeae42f3…`); Pause and 30 s keyframe options remain. No GPU/browser
automation. Previous pkg backed up. Evidence:
`work/overnight/av1-cap3-browser/{identity,verified,served}.json`.

Previous deployment: browser sourcefeefca5 includes adopted AV1 Fast gated
integer probes (.0094), AV1 seed gate(.1), and HEVC seed gate(.05), corresponding to
mainf0add73, including exact CDEF buffer reuse. Served at http://localhost:8765/. Eight CPU-only Node WASM cases
(AV1/HEVC × Default/Fast × CQP/CBR,12 moving64×64frames, GOP4) match native
packets and decoded samples; native own and both standard decoders match
reconstruction. Existing150f integration certificates also match each adopted
CLI preset. HTTP HTML/JS/WASM bytes equal the verified build; Pause and30s
keyframe options remain present. No GPU/browser automation was run. Evidence:
`work/overnight/seed010-browser-integration/{verified,served}.json`,
`work/overnight/fast-presets-browser/cli-parity.json` and
`work/overnight/seed010-integration/verification.json`.

## Sample clips (2026-11-10, demo-clips)

`web/clips/` holds six looping H.264 sample clips, each as `<id>-360p.mp4` (read at
384x216 and 640x360) and `<id>-720p.mp4` (1280x720); `clipUrl` in `web/clips.js` picks
the file and a resolution change reloads it. Three are the earlier Blender excerpts
(CC BY 3.0), re-cut from the download.blender.org masters; three are new 5 s excerpts of
SVT's *Open Content Video Test Suite 2022 - Natural Complexity* (CC BY 4.0; waterfall,
midnight_sun, smoke_sauna), streamed from SVT's FTP Rec. 709 4K50 JPEG 2000 masters,
Lanczos-downscaled and decimated to 25 fps. Encoding: x264 veryslow, CRF 22/24 (Blender)
and 25/28 (SVT) for 360p/720p, chosen by eye on crops against the lossless excerpts.
H.264 rather than AV1 because Safari plays AV1 only with a hardware decoder. Total 23 MB
(7 MB at 360p); the default clip now costs 1.7 MB instead of 4.7 MB. Water and waterfall
detail from 4K masters does not fit in a few hundred KB at these settings (waterfall
720p 4.5 MB for 5 s); smoke_sauna is 0.4 MB. SVT's 2006 HD Multi Format set (CrowdRun,
ParkJoy, ...) is excluded: its terms are not an open licence. Attribution, segments and
changes: [`web/clips/ATTRIBUTION.md`](../../web/clips/ATTRIBUTION.md); lossless
excerpts kept in `~/nanocodec-data/clips/{svt,blender}/excerpts/`. The product smoke test
checks every clip file is served and the 360p/720p switch on two SVT clips.

## VVC (2026-11-10, web-vvc)

VVC is the sixth codec in nc-web and the page (picker label "VVC · experimental", QP 0-63,
Default and Fast = `presets/vvc-fast.toml`, 32x32 leaves and CTU 64 as the CLI, Annex-B `.vvc`
downloads). The decoder shows its own reference picture in place (`decode_shown` / `shown`)
and recycles replaced references (nc-vvc `decoder.rs`, see [vvc.md](vvc.md)). Codec facts the
page needs (labels, quantizer scale, Fast availability, container) now live in one table,
`web/codecs.js`, used by `panel.js` and `streams.js`.

- Node smoke `web/tests/vvc-wasm-smoke.mjs` (in `check.sh`): even sizes incl. 66x64/64x66/
  136x72 in both presets, odd-size and QP 64 rejection, 8 key/P frames with NAL types, rate
  control on/off, forced keys equal a fresh decoder, error recovery.
- Chromium product smoke: a VVC stage (A Default, B Fast, built-in scene, 384x216 WebGL2):
  stats/rate status, hold-original (Space), magnifier, both downloads (SPS/PPS/IDR/TRAIL
  Annex-B); the following resolution change and the context-loss CPU fallback (with the
  magnifier) then run on VVC.
- WASM vs native (`work/web-vvc/parity.mjs`, `verified.json`): 12 cases (synthetic 136x72 GOP 4,
  crowd/static 360p 30 f; Default/Fast x CQP/CBR): WASM packets byte-identical to the CLI's,
  WASM decode = native recon = native decode, both the plain and the relaxed module; FFmpeg
  and VVdeC equal the recon on all 12 (`gates.py`).
- Speed: [wasm-perf.md](wasm-perf.md#vvc-in-the-browser-2026-11-10-web-vvc).

## WebGL display (2026-11-09)

Views draw decoded I420 with WebGL2/WebGL1 on a hardware GPU (`web/renderer.js`,
bit-identical to the CPU conversion), else with the WASM RGBA path. Fallbacks, override
(`?display=`) and timings: [wasm-perf.md](wasm-perf.md#webgl-display-2026-11-09-webgl).
The product smoke test runs the GL path with `?display=webgl2` (headless Chromium only
has SwiftShader, which the automatic choice refuses) and checks context-loss, software-GL
and no-WebGL fallbacks.

## Current AV1 default (2026-11-07)

Browser source `ebf73d9` includes validated noise-aware chroma−24/scale2
and the new adaptive `av1-fast` preset (coordinator `89389ec`). The UI Fast
option now uses that preset; historical candidate files stay explicitly0/0.
See [av1-fast.md](av1-fast.md) for the13–17% native CPU saving and held-out
PSNR/V1 tradeoff versus current default. Build completed; served WASM hash
matches the tested local module. CPU-only Node checks exercised default/fast
with12frames/periodic keys/CBR: packets equal native, WASM/native/standard
decoders equal reconstruction. Integrated CLI150f body/crowd streams match
measured candidates. Evidence `work/overnight/av1-fast-integration/`.
No GPU/browser automation was needed.
Pause/resume and the30second keyframe interval remain available.


## Delivered

All three codec crates expose `Decoder::new()` / `decode(packet) -> Picture`.
Parsing, entropy state and references are independent of the encoder. Normative
inverse transforms, prediction and filtering share existing tested kernels.
Supported scope is the encoder's current 8-bit, single-slice/tile, forward-predicted
syntax, including default and fast presets. Arbitrary external streams are not
supported. Common bounded readers live in `nc-common::decode`.

`nc-web` exports independent encoder/decoder WASM bindings, explicit BT.601
RGBA/I420 conversion and PSNR. `web/` is a static two-worker comparison app:
webcam/file/scene, independent codec/bitrate-or-QP/preset/GOP, synchronized decoded views,
original hold, metrics and downloads. One shared frame is in flight; each view
retains at most 16 MiB of compressed packets. Stops terminate workers and camera
tracks. Settings restart both codec chains. No external decoder or upload service
is used. Build with `tools/web/build.sh`; full instructions in `web/README.md`.

Native CLI `decode` streams bounded IVF/Annex-B input to I420. See
`crates/nc-cli/README.md`. Codec syntax changes must update both encoder and
decoder tests. Rebuild ignored `web/pkg` after Rust changes.

## Validation

- Workspace tests and strict all-target host lint pass.
- Decoder agents validated native and WASM reconstruction, inter chains and
  malformed inputs. H.264 includes frame-number wrap at 16/32; AV1 includes
  mixed CDEF strengths and 300 previously certified natural frames; HEVC includes
  all QPs, fast settings and real 720p TRAIN frames.
- Browser WASM encoded and independently decoded five frames for each codec and
  default/fast preset. All six resulting streams matched both standard reference
  decoders exactly. Native CLI decoding of these streams also matches browser
  I420 exactly.
- Chromium checks cover live scene, simulated webcam, local WebM, codec QP
  endpoints, fast presets, downloads, mobile overflow, rapid start/stop, live
  changes, keyboard original hold, invalid inputs and capture shutdown. No page
  errors. Container unit tests cover IVF timestamps and Annex-B preservation.
- Browser timings include pixel conversion and are wall time. They are not
  native CPU parity measurements. No new encoder performance claim is made.

Evidence root: `/home/mark/nanocodec-data/work/browser-demo/` (workspace-tests.log,
lint.log, wasm-lint.log, lifecycle.log, wasm-conformance/standard-gates.json and
Playwright scripts). Agent details: overnight work root `cdef-agent/`,
`h264-subset-decoder/`, `hevc-decoder-agent/`.

## Running instance and continuation

Local static server: http://localhost:8765, serving browser-demo worktree `web/`.
Generated module uses wasm-bindgen 0.2.105, SIMD128 and an 8 MiB WASM stack.
Source checkout: `/home/mark/nanocodec-data/worktrees/browser-demo`.

Remaining encoder parity work is tracked in `overnight.md`; do not treat this
milestone as parity. Full arbitrary-stream support, sustained decoder fuzzing,
and optional WebCodecs comparison are separate future work. Realtime bitrate control is now integrated; see `rate-control.md` for controller
behavior, live updates and validation. Fixed quantizer remains available.
