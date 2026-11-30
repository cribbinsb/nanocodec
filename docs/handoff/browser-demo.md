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

## Keyboard shortcuts; paused stays paused (2026-11-30, demo-keys2)

Owner request: frame stepping from the keyboard, and a setting changed while paused must not
start playback. `web/shortcuts.js` maps keys to actions (unit test `shortcuts.test.js`);
app.js does them (`stepBy`, `seek`, `home`, `togglePlayback`). Design (app.js file comment,
web/README.md): one mechanism, `seekTo`, codes every tick up to a target unpaced and pauses
there; a step back, Home or any restart while held (paused, stepping) restarts the
comparison with that target (`heldTick`, `seekTarget`). Backward stepping re-encodes from the
start, not from the last key: re-decoding stored packets would show the old stream but the
live encoders would still sit at the later frame, so stepping on or playing would need a
second, replayed encoder state; a full re-encode is exact (sources are exact, so the same
pictures and numbers, checked by `web/tests/keyboard-steps.py` on coded size and PSNR per
view) and costs one pass up to the target, bounded by one loop for a looping clip. Webcam
(and a file sampled while it plays): forward only.

## RTP link and loss resilience (2026-11-27, demo-rtp)

Owner request: show the RTP feature and our loss resilience in the demo. Each live view
has a Link setting (Bitstream | RTP | RTP · lossy network); the design and controls are in
web/README.md "Receiving over a lossy network". Code: `web/link-panel.js` (controls,
statistics strip, event timeline), `web/rtp-link.js` (SFU filter, emulator, receiver,
feedback; in the decode worker), `web/network.js` (the emulator, pure and seeded;
`web/tests/network.test.js`), encode-worker.js (packetizes with nc-web `RtpSender`,
applies feedback at its arrival time on the source timeline), decode-worker.js
`receiveOverRtp`. Rust: nc-web `RtpSender`, `RtpLayerFilter`, `RtpReceiver` frame numbers /
lost frames / playout deadline / counters, `BrowserEncoder.report_lost_frame` /
`acknowledge_frame` (by 16-bit wire frame number, mapped to the temporal unit and spatial
layer through the encoder's last 256 layer pictures), `codec_options` `intraRefresh`,
`longTermReference`, `rtp` (engine probes); nc-rtp `ReceivedUnit::frame_ids` and the
playout deadline.

Decisions:
- Every codec sends the Dependency Descriptor (extension id 1), so the receiver drops
  undecodable frames for every codec (VP9 and AV2 cannot detect a lost reference in band).
- Timing is source time, not wall time: the emulator, the playout deadline and the
  feedback delay all run on capture timestamps, so a slow machine sees the same losses
  and round trips (a paused page pauses the network too).
- A freeze is 3 or more frame intervals without a new picture; shorter gaps are skips (a
  lost top-layer frame, or an L1T3 middle-layer frame with the top frame after it).
- PSNR over RTP averages decoded pictures against their own sources; frozen ones are
  counted (Frozen) but not scored.
- With LTR feedback on, the receiver sends loss reports, not key requests; a key request
  follows only a freeze longer than a round trip plus a frame (the repair was lost).
- Switching analysis on an RTP view restarts it (the link's state lives in the decoder).

Not done: Firefox/WebKit (no browser-engine work on main; Chromium only), feedback-path
loss, NACK/RTX, concealment (none on purpose).

## Reference streams remade with the BP-4 benchmark commands (2026-11-27, refstreams-bp4)

The pre-encoded streams (`web/streams-ref/`, 53) had been made on 2026-11-22 by the old
`eval/nceval/cbr.py` command builder, older than the BP-4 configuration audit
(docs/analysis/reference-fair-config-2026-11-25.md): libvpx and libaom ran bare (no
`--aq-mode=3`, undershoot/overshoot, quantizer range or the real-time example's tools,
worth about 10 % BD-J for libvpx), openh264 without AQ and scene-change detection, every
buffer started at 600 ms, SVT-AV1 had `--hierarchical-levels 0`, x264 `--no-scenecut`,
and the key interval was 10 s; so they looked worse than the references in the benchmark. `tools/web/make-reference-streams.py` now takes every command from the benchmark
fairness record (`nceval.fairness.command`, the builder `tools/bench/plan.py` uses), the
key interval from plan.py (`KEY_INTERVAL`, 150 frames), runs the benchmark's own x86_64
builds (`anchors/x86_64-opt-bp4/bin`, SHA-256s equal to the BP-4 run manifests', recorded
per stream) and strips SEI/metadata as the benchmark does (`nceval.streamstrip`).
- Only record families: the 3 NVENC and 3 libvpx `--good` entries (not in BP-4) became
  record families at the same clip, size, rate and target (SVT-AV1 M12 x2, libvpx rt 7 x2,
  rt 9, Kvazaar superfast). The manifest's `chartConfiguration` became `family` + `record`.
- Native decode check with the released 0.7.0 CLI (x86_64 tarball); run on the build box
  (`nc-remote`, 302 s). WASM (both builds, pkg of a6234d0d1): 106/106 bit-exact;
  `browser-product-smoke.py` passes (its matched live view now has the stream's 150-frame
  key interval), `reference-psnr.py` passes.
- The page's nanocodec side is still the live WASM encoder of the page build; there are no
  pre-encoded nanocodec streams.

## Every engine, and a scalar fallback (2026-11-27, browser-engines)

The module and the page were tested in Chromium only. `tools/web/browser_engines.py`
now runs them in Playwright's headless Chromium, Firefox and WebKit (Safari's engine):

- `conformance`: the official corpora (as `tools/ci/wasm_conformance.sh`) decoded inside
  the engine's page by module workers (`tools/web/engine-conformance.{html,mjs}`,
  `-worker.mjs`, MD5 in JS: `md5.mjs`), with the build `web/wasm.js` picks there.
- `smoke`: `web/tests/browser-product-smoke.py --engine E` (the demo end to end).
- `all --out DIR`: both, every engine, plus Chromium without SIMD; writes `DIR/engines.json`.
  Every run is headless with DISPLAY and WAYLAND_DISPLAY unset (owner, 2026-11-27: test
  windows stole his focus); headless Firefox then has no WebGL2 and the smoke checks the
  CPU display path there.
  The nightly verifier calls it (`tools/ci/nightly_checks.sh`, check `browser-engines`).
  Bounds: one stream's decode `STREAM_TIMEOUT_S` (timed from when a page worker takes it:
  until 2026-11-28 the clock included the wait for a worker, so Firefox's two largest VVC
  streams, last in the queue, "timed out"), one engine launch `ENGINE_TIMEOUT_S` (past it the
  launch fails with a page error instead of holding the nightly), one smoke `SMOKE_TIMEOUT_S`. Known engine bugs are
  listed in `KNOWN_ENGINE_GAPS` by (engine, build, codec): those streams are still decoded
  and counted, but not required (none since 2026-11-30; WebKit's SIMD128 VVC was one from
  2026-11-28, below).

Host setup: Playwright 1.60 has only Ubuntu 24.04 builds for our 26.04 hosts
(`PLAYWRIGHT_HOST_PLATFORM_OVERRIDE`, set by the script); WebKit also lacks five 24.04
libraries, which `tools/web/webkit_host_libs.sh` unpacks under
`$NC_DATA_ROOT/tools/webkit-noble-libs` (no root needed) and `tools/web/webkit-minibrowser.sh`
adds to its library path. The build box also needs `libgtk-3-0t64` for Firefox
(`nc_remote_provision.sh`). `python3 -m playwright install firefox webkit` needs
`PLAYWRIGHT_SKIP_VALIDATE_HOST_REQUIREMENTS=1` there.

What broke and was fixed:

- WebKit: the clip decoder (WebCodecs over GStreamer) gave its first frame only after 18
  samples, and `clip-source.js` never fed more than 16: the page stayed on "Loading codec
  workers". It now feeds one sample at a time past the bound while a frame is waited for
  and the decoder has taken everything (`dequeue`).
- WebKit: a 640x338 clip came out as 640x337 NV12; nc-web's NV12 path needed even sizes
  ("Invalid frame size"). Odd sizes now work (unit test `odd_sized_nv12_matches_i420`).
- WebKit: H.264 decoded with wrong chroma in 51 of the 110 required official streams,
  nondeterministically (picture counts right, MD5s wrong; the scalar build and every other
  engine exact). JavaScriptCore's optimizing WebAssembly tier (OMG) miscompiles
  `nc_dsp::deblock::simd128::chroma_pair` (`h264_bytes::chroma_pair` on both planes):
  `JSC_useOMGJIT=0` or `JSC_useBBQJIT=0` hid it, and bisecting
  `JSC_wasmFunctionIndexRangeToCompile` (with `JSC_thresholdForOMGOptimize{AfterWarmUp,Soon}=50`
  to tier up early) named the one function (index 1578 of the stripped module, matched by
  body to a build with names: `CARGO_PROFILE_WEB_STRIP=false`). Plain scalar reads in place
  of its lane loads did not help. The SIMD128 table now filters the two planes one after the
  other with the single-plane kernel; WebKit then matched on the failing set twice. The
  exact instruction JSC gets wrong is not known; worth a WebKit bug report with the module.
- WebKit: VP9 decoded wrong in 83 to 130 of the 305 libvpx vectors from the 11-29 nightly
  on (the count varies run to run with OMG's tier-up timing; 0 on 11-28; every other engine,
  the scalar build and `JSC_useOMGJIT=0` exact). The same bisection named
  `nc_dsp::vp9_intra::simd128::predict`, which 3bbe46cf7 had specialised on a compile-time
  side (4/8/16/32) into one 40 KB body; split per side, it named the 32x32 body.
  SIMD128's 8-bit entry now takes the side at run time over the 96-sample border (its form
  before 3bbe46cf7); WebKit then matched 305/305 three times, once with
  `JSC_thresholdForOMGOptimize{AfterWarmUp,Soon}=50`. The native ISAs keep the per-side
  constants. Bisect script: a range bisection of `JSC_wasmFunctionIndexRangeToCompile` over
  `browser_engines.py conformance --only` with six failing streams (~12 runs of 4 s), the
  index matched by body size to a `CARGO_PROFILE_WEB_STRIP=false` build.
- WebKit: about 195 to 205 of the 222 VVC streams decoded wrong (most 10-bit ones and five
  8-bit ones; a known gap of the check from 2026-11-28 to 11-30; `JSC_useOMGJIT=0` and the
  scalar build exact). Fixed 2026-11-30: WebKit matched 222/222 in five runs (three of a
  first form of the fix, two of the landed one; one each with
  `JSC_thresholdForOMGOptimize{AfterWarmUp,Soon}=50`) and the exemption is gone. Cause, now
  reduced to four instructions: JavaScriptCore's OMG tier miscompiles an `i8x16.shuffle`
  whose second operand is itself a one-source shuffle (its own second operand a zero
  constant, or the same vector as its first) when the outer mask takes lanes from it; those
  lanes come out zero after tier-up (Chromium and `JSC_useOMGJIT=0` exact):

  ```wat
  (i8x16.shuffle 0 4 8 12 16 17 18 19 0 1 2 3 0 1 2 3 (v128.load (local.get $s))
    (i8x16.shuffle 0 4 8 12 0 0 0 0 0 0 0 0 0 0 0 0
      (v128.load offset=16 (local.get $s)) (v128.const i32x4 0 0 0 0)))
  ```

  A two-source inner shuffle, or one in the outer's first operand, is compiled correctly.
  LLVM makes this shape from plain `i32` to `u8`/`u16` cast loops; in VVC they were the
  intra predictors' reference narrowing (`vvc_intra::generic::predict`, `high_simd`'s
  `rect_angular`, `rect_smooth`, `square_non_angular`). Those now go through
  `vvc_intra::narrow`, which on SIMD128 uses saturating narrows (`u16x8_narrow_i32x4`,
  `u8x16_narrow_i16x8`; exact, the values are in range) and on every other ISA keeps the
  cast loop. How it was found: the function-range bisection (below) named
  `predict_rect`, `predict_isp`, `predict_mrl` (10-bit) and the 8-bit `simd128::predict`;
  taking the per-width bodies out of line did not help (the out-of-line bodies still
  failed), so the claim that a large merged body was the problem was wrong here. One
  failing function was then exported from the module (a script appending an export
  entry), called in a loop from a page and its output hashed against Chromium's: the
  frame's narrowed reference arrays differed, and that loop's WAT, run alone, reproduced.
  Other functions in the module with the same adjacent-shuffle shape (`wasm2wat` and a
  scan for a shuffle reading lanes 16-31 straight after a shuffle: VP9 `predict_high`,
  VVC ALF `samples`, the AV1 deblock runs, the VVC 64-point transforms) decode correctly
  in WebKit, presumably because their inner shuffles take two sources; nothing checks for
  the shape. Worth a WebKit bug report with the four-instruction module. The VP9 and H.264
  fixes above may be the same bug (not checked).
- No WebAssembly SIMD (Safari < 16.4, Firefox < 89, Chrome < 91): the module failed to
  load. A third build, `web/pkg/scalar` (nc-dsp's scalar kernels; three nc-dsp modules
  had their cfg widened from wasm32+simd128 to wasm32 so it compiles), is picked by
  `wasm.js` when a SIMD128 probe does not validate; the page then says it is slower.
  Decode at 720p is 3.7-6.4x slower than SIMD128 (H.264 4.9x, AV1 3.7x, VP9 6.4x, node 22,
  best of three, PC under load). Tested as Chromium with `--js-flags=--no-enable-sse4-1`
  (V8 then offers no SIMD, as on a CPU without SSE4.1; Firefox 150 has no switch).

Not covered: real Safari (macOS/iOS: other media back ends than WebKit's Linux port),
mobile browsers, and the webcam in WebKit (Playwright's Linux WebKit refuses
getUserMedia whatever the mock-capture features; the smoke runs those steps on the test
scene there). Firefox 150 validates relaxed SIMD, so it gets `pkg/relaxed`; WebKit does not
and gets `pkg/`. Record: `docs/results/browser-engines-2026-11-27/`.

## Build: faster publish (2026-11-15, fast-publish)

`tools/web/build.sh` now builds two modules (SIMD128, relaxed) side by side,
both with nc-web `analysis` (switched on at run time; the separate
`pkg/analysis/` module and its third build are gone), in the `web` profile
(thin LTO, one codegen unit). `tools/web/publish.sh` no longer runs the
browser product smoke unless asked (`--smoke`): build, push, wait for Pages.
Run it only from `~/nanocodec-data/worktrees/demo-publish` (its warm target is
`targets/demo-publish`); it prints each stage with elapsed seconds, and cargo
runs `--frozen`, so it never waits on the registry's package cache lock.
The page tests run side by side, only where a change reaches
(`tools/ci/web_tests.py`, from `land.sh --verify`).

One relaxed module per option, PC under load ~65, cargo -j16 (cold: whole
dependency graph; incremental: a one-line change in nc-av1):

| Profile | cold s | incr. s | wasm MB | gzip MB |
|---|---:|---:|---:|---:|
| fat LTO, 1 unit (old `release`) | 320 | 51 | 8.45 | 2.68 |
| fat LTO, 16 units | 132 | 31 | 9.69 | 2.97 |
| thin LTO, 1 unit (`web`) | 252 | 47 | 8.45 | 2.68 |
| thin LTO, 16 units | 199 | 34 | 9.69 | 2.97 |
| no LTO, 16 units, incremental (`gate`) | 253 | 12 | 10.60 | 3.24 |
| fat LTO + `analysis` | 281 | - | 8.52 | 2.70 |

WASM decode ms/frame (720p crowd/pan/static at 600 kbps, `tools/web/bench.py`,
three interleaved rounds, timing core 15, `work/fast-publish/wasm-bench.json`):

| Codec | fat 1 | fat 16 | thin 1 | thin 16 | no LTO | fat 1 + analysis |
|---|---:|---:|---:|---:|---:|---:|
| H.264 | 2.56 | 2.62 | 2.55 | 2.65 | 3.10 | 2.55 |
| HEVC | 2.81 | 2.73 | 2.86 | 2.74 | 3.10 | 2.83 |
| AV1 | 4.41 | 3.89 | 4.42 | 3.91 | 4.38 | 4.50 |
| VP9 | 2.99 | 3.00 | 3.14 | 2.97 | 3.17 | 3.04 |
| AV2 | 4.48 | 4.61 | 4.38 | 4.65 | 4.93 | 4.43 |
| VVC | 4.58 | 5.16 | 4.57 | 5.12 | 5.43 | 4.57 |

Thin and fat LTO with one unit give the same module and speed; analysis
records cost nothing measurable while off (+0.8% size). Cargo cannot keep
single crates out of LTO (`lto` is per profile, not per package), so that
option was not measurable. Native (`nanocodec`, sum over the three clips,
core 14): fat LTO against thin LTO with 16 units / no LTO decodes up to 16%
faster (HEVC 5% slower than thin 16) and encodes 1-30% faster (VVC 3.38 /
4.42 / 4.73 s), so `release` stays fat.

Per-codec modules (not built): a viewer downloads the codecs of its two views
(~2 of 6, estimated (not measured) 1.0-1.5 MB gzipped each instead of 2.7, as nc-dsp and
nc-encoder are duplicated in every module), and a one-codec change rebuilds
one module. It needs an nc-web split into a shared crate plus one cdylib per
codec (features), a loader in wasm.js keyed by codec, and per-codec modules
posted to each worker; about a day's work, and the build-time gain is small
next to running the builds in parallel.

## Simplified page (2026-11-15, demo-simplify)

The owner found the page hard to understand. What changed (web/README.md has the detail):

- **No Start/Stop.** The comparison always runs and restarts by itself 300 ms after the
  last of a burst of changes (app.js `scheduleRestart`, `RESTART_DELAY_MS`); a restart
  already scheduled survives a failure of the running comparison (the old fa1d796d /
  stale-pump handover is unchanged). Rate changes stay live. A hidden tab stops and
  restarts when shown; a file's end or a failure turns Pause into Play again / Restart.
- **Opening state:** A = pre-encoded `xiph-four-people-x264-medium-854x480-30fps-400k`, B =
  nanocodec H.264 Default matched to it; a header sentence says what is compared.
  `?views=live` opens on the old pair (live H.264 + AV1, 854x480 15 fps 300 kbps, Bar
  clip): the page tests that measure live encoders use it.
- **Top bar:** source, clip, Pause, and a More menu (Step, Request keyframes, Debug
  report…). The debug report asks in a dialog whether to include the coded streams.
- **Version panels:** source buttons nanocodec live / Pre-encoded reference / Original
  (uncompressed); visible settings Codec, Preset, Resolution, Frame rate, Bitrate (kbps);
  the rest (rate control, peak, buffer, key interval, SVC layer, still-camera noise
  handling, codec toggles, overrides, effective settings) under Advanced; the CLI (or
  reference encoder) command on one line under the view with Copy. The peak follows
  2x the target until set itself.
- **Original view** (`original-worker.js`, `view-source-frame.js` shared with the
  pre-encoded view's decode worker): the source at the view's size, no codec. The debug
  report hashes its last 10 pictures and the replay checks them against the regenerated
  source; `web/tests/original-view.py` checks its canvas pixel for pixel.
- **Hold to view original and the magnifier are gone.** Zoom and pan (`view-zoom.js`,
  formerly analysis-only) work on every view all the time, synchronised, unsmoothed past
  1:1, with a "N× · Reset" chip; double-click or Escape resets. The magnifier's pin kept
  its region fixed while the pointer moved; the zoom stays put by itself, so nothing
  replaces the pin. Layout (`layout.js`: side, stacked, A/B large) is one page control,
  remembered in localStorage, with or without analysis.
- **Status line:** "N frames compared · X fps", plus a slowdown/skip note only when it
  applies; the busiest worker is in its tooltip and the report's `state.pipeline`.
- New tests: `auto-restart.py` (each top-box option, a rate change that must not restart,
  an 8-change burst at 4x CPU throttle → one start with the final settings),
  `original-view.py`, `view-layout.py` (4 layouts x analysis off/on: zoom sync, pan, chip,
  double-click, Escape, debug report state; localStorage remembered / refused; narrow
  default). analysis-smoke.py checks overlays line up zoomed and panned; debug-report.py
  covers the dialog (Cancel and Escape save nothing).

## Stable controls (2026-11-22, demo-keys)

Owner: the clip and scene pickers showed whatever the source, and the views' controls moved
between panes. Now only the chosen source's picker is shown (`#clip` for a clip, `#scene` for the
test scene, none for the webcam or a file); the other keeps its choice and its space
(`.unchosen`: visibility hidden and inert, in one grid cell with the credit row), so the source
bar and, at desktop widths, the views never move (at phone widths the summary sentence above the
views still wraps by its own length). Spatial layers were never left-pane only: they exist for
AV1 and VP9 (our SVC encoders), and the control hid itself for other codecs, so panes with
different codecs showed different sets. Both live panes now show the same controls in the same
places; one that does not apply stays, disabled and dimmed, with a tooltip (panel.js
`inapplicable`): spatial layers for a codec without them, the shown layer with one layer, the
bitrate / peak / buffer under a fixed quantizer and the quantizer slider under a bitrate target.
Tests: view-layout.py (`same_controls`), test-scenes.py (`source_pickers`).

## Synthetic test scenes (2026-11-22, demo-keys)

"Test scene" offers a choice (`#scene`, shown with that source; `?scene=ID` links to one,
alone or with the other link settings): `web/scene.js SCENES`, each a pure function of size
and source time (integer-hash noise and placement, no Math.random), so each is an exact
source. Motion study (the old scene, default), moving zone plate, slow pan over gradients,
still scene with sensor noise, scrolling text, pan/zoom/rotation, cuts/flash/fades, many small
movers, hand waving at a webcam (owner, 2026-11-22: a large arm and hand, 15-30 % of the
picture, waves with eased swings and faint motion blur before a cached still room, holds still,
leaves, stays out and returns on a 10 s cycle: occlusion, uncovered background, the return to
still), still scene with one mover; each option's tooltip says what it stresses.
The waving hand's room is a CC0 photograph since version 2 (owner, 2026-11-22):
`web/scenes/room-photo-1280x720.png` (1.43 MB, `tools/web/make-scene-photo.py`, ATTRIBUTION.md),
loaded only when the scene is chosen (`prepareScene`, awaited by exact-source.js before the
first frame). It stays exact: a PNG with no colour chunks, decoded with
`createImageBitmap(..., {colorSpaceConversion: 'none', premultiplyAlpha: 'none'})`, its file and
its decoded RGBA pixels checked against committed SHA-256s (`sceneParams.photoFileSha256`,
`photoPixelsSha256`), then resampled per size by scene.js's integer bilinear `resamplePhoto`
(8-bit fractions, pixel centres; identity at 1280x720), never the canvas scaler. If the load or
a hash check fails, the scene draws the version-1 room and the debug report's
`sceneBackground` says why. Native renders must use the same PNG, the same resampler and
scene version 2. The debug
report's source names the scene and its constants (`scene`, `sceneParams`); a browser-drawn
scene is still not replayed natively (canvas output is the browser's). Test:
`web/tests/test-scenes.py` (two drawings of each tick byte-identical, scenes distinct, a draw
under 12 ms at 720p once set up, link, picker, report). Version 2 of the zone plate (separable
row/column cos tables) and of the noise scene (one 32-bit hash per pixel over a cached background)
took them from 31 / 33 ms to about 5 ms (headless, build box); `sceneParams.version` records it.

## Clip files heavy enough for their rates (2026-11-22, demo-keys)

The project codes a compressed source at most at half its bitrate; several reference streams
coded their clip file at 50-97 % of its rate (MOT17 night crowd 800k on 0.82 Mbps). Owner rule
(approved): each file reaches 3x the heaviest pre-encoded stream on it and 2x a live view's
default 300 kbps. `tools/web/recut-clips.py` re-cuts the files that miss it from their masters
(SVT 2022 J2K over FTP, Xiph y4m, the ToS archive; read on the build box, only the segment
for FTP/y4m), at the highest CRF from 28 down that reaches the rate; the MOT files come from
`make-mot-clips.py` (CRFs in its CLIPS). The other files and the Netflix ones (16 GB masters)
are unchanged. The streams of the changed files were regenerated (make-reference-streams.py
`--only`; NVENC on the local GPU). `web/tests/clips.test.js` requires every stream at most half
its file's rate (mp4.js `trackKbps`, checked against the files' mdat). A view's rate line adds
"over half the clip file's N kbps: its own coding may show" when its target exceeds half the
file it codes (ClipSource.kbps; exact sources only).

## Key interval and settings shown in every view (2026-11-22, demo-keys)

The owner found the right view (a pre-encoded stream) keying every ~10 s while a live view
keys every 30 s, with nothing on the page saying so. Cause: a reference stream is one loop of
its clip (8.3-11.2 s; 49 of 53 have a single key) and replays from its key frame at every
loop, whatever its key interval; a live view codes on across the loop and keys by its clock
(default 30 s). Owner decision: a live view on a clip now keys "On clip start" by default
(view-settings.js `KEY_AT_CLIP_START`, the key-interval picker's first choice), so both kinds
key at the same frames; the webcam, scene and file do not loop, are not offered it and default
to 30 s; the timed choices stay. On a loop of whole frames at the view's rate, the periodic
interval is one loop (`--intra-period` alone reproduces it); otherwise the encode worker
requests a key at the first frame it codes in each new loop (`keyRequested`, so the debug
report replays it with `--keyframe`, and the CLI line lists them), and the encoder's longest
interval (30 s) adds a key, which the rate line states. Match sets "On clip start" for a
one-key stream. Tests: `web/tests/clip-start-keys.py`; unit tests in reference.test.js.
Each view's rate line now ends with the settings a live
and a pre-encoded view could differ in unseen: live "key at each clip start, every 10 s · peak 600 kbps, 1 s
buffer · still-camera off"; pre-encoded "key at each clip start, every 10 s · 1 s buffer ·
still-camera n/a" (`reference.js keyCadence`). Size, frame rate and codec were already in
the summary line; a reference encoder's peak is in its rate-control fact (x26x VBV and NVENC
peak at the target, where a live view's peak is 2x the target).

## Still-camera noise handling toggle (2026-11-14, demo-sources)

Under the source bar, "Still-camera noise handling" (`#still-camera`)
applies nc-encoder's named setting (`still_camera_params`: noise skip, skip-aware
budget, AV1 also the noise split; docs/handoff/tuning.md) to a view's live nanocodec
encode; the engine's presets keep it off. Since 2026-11-22 (owner) it defaults ON for
the webcam only and OFF for clips, the test scene and files: it follows the page source
(`Panel.setSourceKind`) until the visitor sets the box, which then keeps its state. Each
view's rate line shows it ("still-camera on/off"). Pre-encoded streams are
unaffected. `panel.current.stillCamera` carries it to the encode worker
(`BrowserEncoder`'s last argument, also for the warm-up), to the view's CLI command
(`--still-camera`), to the debug report (each view's config and `state.stillCamera`)
and so to the native replay (tools/web/replay-debug-report.py passes the flag).
Changing it restarts the comparison. The help line states the known risk: on AV1 a
long still stream can run slightly over target (chirla cam 7: 1.048 vs 1.032).

Tests: web/tests/still-camera.py (toggle on and off: report config and state, CLI
commands, the encode workers' init config, native replay with zero mismatches);
web/tests/live-skip.py runs its skip accounting with the toggle off and adds a run
with it on (never above the ceiling).

## Lighter settings for a slow machine (2026-11-14, demo-sources)

When a live view encodes below 95% of its frame rate (its mean encode time over
the panel history, after 30 coded frames), the note under the session line
(`#speed-hint`, web/speed-hint.js) says how long this machine takes to encode a
frame of those settings (measured) and offers buttons ("Lighter: Faster",
"Smaller: 640×360", no estimated rate: one CPU, 720p30, 640x360 was estimated at
44 fps of encoding and delivered 26, as decoding, scoring, capture and the other
view do not scale with it and share the core): the heaviest lighter preset and the largest smaller
size whose estimated encode time fits 85% of the frame interval (else the
lightest of each). Estimates scale the measured time by `PRESET_COST` (WASM preset
ratios measured in Node on mot17-mall-walk at 360p and 720p) and by picture area.
A preset applies to the slow view; a size to every live view at that size, so the
views stay comparable. Either restarts the comparison like the control would;
nothing is applied without a click. Beside a pre-encoded stream the note has no
buttons. Tests: web/tests/speed-hint.test.js (choices), web/tests/speed-hint.py (one
CPU, 720p30 H.264 vs AV1: the note appears and the size it offers cuts the slow
encode worker's CPU per frame, from a Chrome trace after 40 frames of each run:
640x360 8.4 -> 3.1 ms). The test first compared delivered real-time speed 4 s
after the restart; at load 12-14 the post-landing verifier saw it fall (0.62x ->
0.46x, start-up inside the window). Size cost scales with area^0.5
(`SIZE_COST_EXPONENT`): 1280x720 -> 854x480 cut AV1's encode time only 1.27x,
as the view's time includes scaling the 720p rendition and fixed per-frame work.

## Where the page's time goes (2026-11-14, demo-sources)

`web/tests/pipeline-profile.py` runs a comparison in headless Chromium and reports
the delivered rate (untraced), each thread's CPU time per compared frame (traced:
encode/decode/capture workers named by script, main thread, clip decoding in
Media, GPU process, compositor) and the main thread by event. `--gpu` draws with
the real GPU (ANGLE on Vulkan); without it headless Chromium only has SwiftShader,
which the renderer refuses (`failIfMajorPerformanceCaveat`), so frames go the CPU
path. Integration head 35e74295, release WASM, Chromium limited to 4 cores
(`taskset -c 4-7`), machine load 12-16 (so ms values are +-50% run to run):

| 720p30 H.264 vs AV1 Default | GPU display | CPU display |
|---|---|---|
| delivered | 29.2 fps (0.97x) | 29.5 fps (0.98x) |
| CPU per frame | 44 ms | 65 ms |
| encode workers A / B | 10.3 / 13.7 | 13.6 / 17.7 |
| decode workers (decode + PSNR + display copy) | 2.7 / 3.9 | 4.3 / 5.8 |
| clip decoding (Media, VideoDecoder) | 3.9 | not listed |
| main thread | 3.8 | 12.2 |
| GPU process / compositor | 2.5 | 7.7 (software) |
| capture worker | 1.8 | 2.3 |

The default comparison (854x480 15 fps) delivers 15.0 fps either way (41-51 ms
CPU per frame). With all cores the rates are the same; with 2 cores 720p30 gives
26-28 fps on the CPU path and ~20 fps with the GPU. The pipeline already
transfers every buffer (one plane copy per extra view, as each is transferred;
sharing needs SharedArrayBuffer, i.e. COOP/COEP headers GitHub Pages cannot
send), converts off the main thread, draws I420 with WebGL and keeps four frames
in flight, so the codecs set the rate. Probed and dropped: the CPU path drawing
an ImageBitmap made in the decode worker (bitmaprenderer) instead of
putImageData: the worker's createImageBitmap cost more than the main thread
saved, and compositing was unchanged. Not done: drawing in an OffscreenCanvas
worker (saves at most the 3.8 ms main thread with a GPU, and the loupe, original
toggle and analysis overlays read the view canvases).

## Exact clip sources, live skipping, keys by time (2026-11-14, demo-sources)

- **The bugs (owner report).** The page sampled a playing `<video>` on a 30 Hz timer: it
  locked in phase with a 60 fps clip and captured ~1 fps (fixed by 0c8ff7ba, capture on
  presented frames); snapshots were labelled with the frame callback's time while the
  element had moved on, so some frames were scored against the next source frame (3bd29f8a:
  the VideoFrame's own timestamp; `tests/reference-psnr.py`); and a slow machine skipped
  source frames while the encoder budgeted per configured frame, so a "1000 kbps" live view
  was really ~230-500 kbps of clip time.
- **Exact sources (0cf3311f).** Sample clips (and H.264 MP4 files) are decoded frame by frame
  with WebCodecs `VideoDecoder` over the file's own samples (`mp4.js`, `clip-source.js`;
  frames identical to ffmpeg's decode) and the test scene is drawn per tick
  (`exact-source.js`). The page asks for every tick a view codes, in order (`app.js` pump),
  never runs ahead of real time and lets the clip's time slow down when it cannot keep up
  ("running at 0.36x real time (slowest encode B, …): pictures and numbers are unaffected").
  `tests/exact-source.py`: a normal and a slowed run (a third of real time, measured) code
  byte-identical streams with identical PSNR, no tick skipped. Browsers without
  VideoDecoder, and files that are not H.264 MP4, fall back to sampling the playing video and
  the session line says the numbers are approximate. Bitrate everywhere is bytes over the
  source time the recent frames cover.
- **Live sources (1f1b8aa1).** The webcam (and the fallback) skip a tick that comes while the
  pipeline is full; each frame reaches the encoder with its capture time
  (`BrowserEncoder.encode_at` -> `Encoder::encode_at`), so rate control budgets by real time
  (the engine already did; nc-web never passed times). Each view shows skipped ticks and
  delivered vs configured fps. `tests/live-skip.py`: starved to 1/2 and 1/4, the real
  bitrate holds within 3% of target and skips are counted exactly.
- **Keys by time (nc-encoder `key_clock.rs`).** With timestamps, the periodic key is the first
  coded frame at or past each `intra_period` nominal intervals of capture time (half an
  interval of tolerance), so skipped captures do not stretch the key interval; untimed frames
  keep the frame-count rule exactly. Temporal layers keep advancing per coded frame:
  references only name coded frames, so streams stay decodable whatever was skipped.
  Landing conformance has a `timed` case per codec, VVC included (skips of 1-2 frames, three
  layers, keys every 8 nominal frames). The page's timed encodes keep the Nominal timing
  signal (no stream timing syntax); live VVC Default/Fast was checked headless on webcam,
  starved webcam and sampled clip (293-300 kbps at 300, no errors).
## Debug report and replay (2026-11-14, analysis-ux)

`web/debug-report.js` builds the page's "Debug report ↓" Markdown (schema
`nanocodec-debug-report/1`; `web/tests/debug-report.test.js`), from
`Panel.debugState` (config, shown numbers, windows, interventions, a 900-frame
log with packets), `AnalysisController.debugState` and app.js
`downloadReport` / `sourceState`. `tools/web/replay-debug-report.py` checks it
natively: pre-encoded views against their stream file; live views of a sample
clip on the exact path re-encoded from tick 0 with the CLI (`--rate-change` for
live rate changes; `--keyframe FRAME` for the frames the encode worker coded
on a key frame request, which it marks `keyRequested`, so a request replays at
exactly the frame it took effect: the page's request and its captures reach the
worker on different ports, so the request tick alone would not say which);
Annex-B output is cut at the reported sizes from the end, as the window ends
the session; embedded streams are hashed, decoded and scored. Decoding is
ffmpeg (`anchors/x86_64/bin/ffmpeg-decode`), AV2 nanocodec's own.
`web/tests/debug-report.py` needs `NC_NANOCODEC_BIN`. WASM vs native parity, checked
with the replay (2026-11-14, 640x360 15 fps CBR 300 kbps, 41 frames, the
default clip): every access unit identical for H.264 Default/Fast/Faster/
Fastest, HEVC Default/Fast/Faster, AV1 Default/Fast/Faster/SVC/SVC 3 layers,
VP9 Default/Fast/Faster/Fastest/SVC/SVC Fast, AV1 SVC Fast/SVC 3 Fast, VVC
Default/Fast and AV2 Default. The page's colour becomes `--colour` /
`--range`, its frame-0 hold the CLI's own look-ahead.

## Bodycam SoC streams of FoodMarket ("BWC SOC") and software matches (2026-11-13, demo-sources)

**Removed 2026-11-15** (owner): FoodMarket, its 15 streams and the supplied-stream code path are gone
from the demo; this section is history.

- **v2 (2026-11-14, soc-v2).** The six files were replaced by the owner's v2 set under the same
  names and ids: the camera's rate control now picks the first key frame's quantiser from the
  rate (v1: a fixed QP 26 key at every rate) and codes a key frame every 5 s (frames 0 and 150;
  `check_supplied` requires evenly spaced keys from frame 0 and records `keyInterval` 150). Their
  README says they were fed the demo's current frames, but measured PSNR-Y (all-frame MSE)
  equals the README's to 0.01 dB only against the former RGB-converted frames (271523bb's
  generator); against the current ones it is 0.21 / 0.29 / 0.36 dB (H.264) and 0.20 / 0.26 /
  0.32 dB (HEVC) lower, PSNR-YUV 6:1:1 0.37 / 0.50 / 0.62 and 0.36 / 0.46 / 0.55 dB lower, so
  `sourceNote` stays. The x264 / openh264 / x265 matches were regenerated with a key every 150
  frames (`Entry.key_seconds`). The bullets below describe v1 except where they say otherwise.
- **Supplied streams.** Six streams from the owner (H.264 High and HEVC Main at 1000 / 1500 /
  2000 kbps, 1280x720, 30 fps, 300 frames, one IDR, P only, the camera's EVBR) are in
  `web/streams-ref/netflix-food-market-bwc-soc-*.ivf`. `make-reference-streams.py` `SUPPLIED`
  pins each file's sha256, decode-checks it like a generated stream and describes it
  (`supplied`, `provenance`, `rateControl`, `sourceNote`, command "not available (hardware
  encoder)"); the panel says it was not made by any tool here.
- **Decoding.** All six decode bit-exactly (300 frames, per-frame MD5) in ffmpeg n8.0.1, our
  native decoder and both WASM builds. Tools: H.264 High level 5.1, CABAC, 8x8 transform, one
  slice per picture, 1 reference, no weighted prediction, POC type 0, deblocking on; HEVC Main
  level 5.0, one slice segment, no tiles/WPP, SAO on, TMVP on, AMP off, cu_qp_delta on,
  deblocking override present (offsets 0), strong intra smoothing, 2 merge candidates, 1 reference.
- **Source mismatch.** The camera was fed the demo's former frames (BT.601 via RGB; reproduced
  from 271523bb's generator: PSNR-Y over all frames equals the supplier's README to 0.01 dB). The
  demo now codes the decoded planes (e41b52fa): the two sources differ by PSNR-Y 44.3 dB, and each
  stream scores lower against the demo's frames: PSNR-YUV (6:1:1, frame mean, as the page shows)
  0.35 / 0.50 / 0.62 dB (H.264) and 0.35 / 0.45 / 0.55 dB (HEVC) lower. Each entry's
  `sourceNote` says so. To re-run the camera on the current frames:
  `tools/web/make-reference-streams.py --write-frames netflix-food-market 1280x720 30 frames.yuv`
  (I420; the help shows the ffmpeg line for NV12).
- **Software matches.** x264 medium, openh264 and x265 medium at the same clip, size, rate and
  bitrates, chart settings (ABR + 1 s VBV for x26x, openh264 RC), one key frame (key interval
  300 = the whole clip). `rateControl` (every entry) says each encoder's rate mode; the camera's
  EVBR differs. "Match" sets a live view to 1280x720, 30 fps, the bitrate and a 10 s key
  interval: one key per 10 s loop.

## The lost Match, found (2026-11-13, demo-sources)

Cause (confirmed by a page trace and a consistency check): a start() reset each view's
settings, then awaited the video and the stream fetch; a stream choice made in that window
only scheduled a restart (200 ms debounce), so the running start went on, and
`prepare()` loaded the stream of the panel's *new* choice while `panel.current` still held
the old one. The comparison then decoded a 640x360 stream against 1280x720 source frames
("Source frame dimensions differ"), failed, and that `fail()` also cancelled the pending
restart that carried the Match. Fix: a view's stream is always the one of the settings it
was reset with (`prepare()` loads `current.entry`; `panel.stream` derives from it), and a
failure while a restart is pending runs that restart. `trace.js` logs the lifecycle at
console debug level; the smoke prints it when it fails. The smoke's Match retries
(quarantine 1053fd7b) are removed.

## MOT crowd clips, 30 fps retiming, 53 pre-encoded streams (2026-11-13, demo-sources)

- **Retiming (owner).** Sampling 24/25 fps clips on the 30 Hz grid repeated frames
  (judder; repeats are nearly free to code, which flatters every encoder). The 22 files
  of the Blender, SVT 2022 and SVT Multi Format clips are remuxed to 30 fps, every frame
  once (`tools/web/retime-clips.py`: `-itsscale`, `-c copy`, H.264 VUI tick rate 60, MP4
  timescale 30000; pictures unchanged), 1.25x / 1.2x real time; the source line says so
  (`clips.js` `speed`). Netflix clips (60 fps) take every second frame: no repeats.
  `web/tests/clip-cadence.py` (browser smoke) plays every 30 fps clip and requires media
  times on the 1/30 s grid, strictly increasing frame numbers and differing consecutive
  pictures. Their pre-encoded streams were regenerated from the retimed files.
- **MOT clips (owner).** MOT17-11 (mall, moving camera, Motion), MOT17-04 (night street
  crowd, static, People), MOT20-05 (~200 people, dark, Hard texture; 1654x1080 kept whole,
  1102x720, letterboxed, 25 fps retimed to 30) from the original JPEGs
  (`tools/web/make-mot-clips.py`, hardest 300-frame window by `--pick`). CC BY-NC-SA 3.0:
  credit and notice in `clips.js`, ATTRIBUTION.md, every MOT stream's manifest `notice`
  (shown as "Licence" in the panel; a unit test requires it); `docs/LEGAL.md` says these
  terms cover those files only. MOT17-09 was dropped for size (owner's order). The Netflix
  FoodMarket streams briefly planned were not made (owner reversed it): no Netflix re-encodes.
- **Grid.** 53 streams (`docs/results/reference-streams.md`): each MOT clip 4-5 streams
  with a matched 720p30 set (MOT20-05 at 1500 kbps across SVT-AV1 M12, x264 medium, VP9 rt7,
  openh264, plus a starved x264 360p30 at 150 kbps). The generator letterboxes non-16:9
  sources as the page does (`letterbox`). All decode bit-exactly natively (generator) and
  in both WASM builds.

## No capture before the video has a frame (2026-11-13, demo-sources)

`new VideoFrame(video)` throws InvalidStateError while the element holds no frame
(just after a source switch, a webcam start, a seek or a loop wrap); a landing smoke hit
it in the webcam phase. `capture.js` `videoSnapshot` returns null then (readyState below
HAVE_CURRENT_DATA, or that error) and the tick is skipped; any other staging error goes to
the page's failure notice instead of an uncaught exception. `web/tests/source-switch.py`
(in `tools/ci/browser_smoke.sh`) switches webcam / scene / clip three times, sometimes
before a source has a frame, with the page's CPU throttled 6x; the code before the fix
never showed frames again (timed out), the fixed code passes.

## Per-view size and frame rate; pre-encoded reference streams (2026-11-13, demo-sources)

**Per view.** Resolution and frame rate moved from the source bar into each panel
(`panel.js`, choices in `view-settings.js`). One 30 Hz tick timeline (`timeline.js`)
serves both views: a view at 30/N fps codes every Nth tick; offered rates are
30/15/10/6/5 (6, not 7.5: `BrowserEncoder` takes an integer fps). `capture.js` knows
which tick each capture is: for clips it keeps a VideoFrame of every presented frame
from `requestVideoFrameCallback` (whose media time names it), so a 25/24 fps clip maps
onto ticks exactly as a 30 Hz sampler sees it, and the capture worker converts that
frame for each view at its own size (only for views that code the tick). Results are
released in capture order once every view coding the tick has it; badges carry
`data-tick` and source time. Pause stops on the next tick all views code; **Step**
seeks the paused video to the next common tick and waits for the frame callback to
name it (a drawImage right after `seeked` can still show the old frame). Seeking needs
HTTP range support: the product smoke's server now answers ranges (Python's
`SimpleHTTPRequestHandler` does not; Chromium then silently seeks to 0). Session fps
counts frames of the faster view. Different sizes/rates are flagged under the session
line (PSNR per view at its own size is not comparable across sizes).
Not done (proposal): PSNR at display size against the full-size source for both views
(comparable across sizes) needs an upscale of the smaller decode plus a full-size
source per capture in the decode worker: about 2x the PSNR cost at 720p.

**Pre-encoded streams.** `tools/web/make-reference-streams.py` codes a sparse varied
grid (17 streams, 13.6 MiB at first; 40 streams, 26.8 MiB since the owner asked for more
(below), `web/streams-ref/`, table and exact commands in
`docs/results/reference-streams.md`) with the chart's own command builder
(`eval/nceval/cbr.py` families: x264 medium/veryfast, openh264 RC, x265
medium/superfast, SVT-AV1 M12/M8 `--rtc`, libaom rt 8, libvpx rt 7/9, NVENC
H.264/HEVC/AV1 p4 ll; plus libvpx `--good` cpu 4, marked "not a chart
configuration"). Clips: Xiph (public domain), Blender (CC BY 3.0), SVT 2022 (CC BY
4.0); Netflix excluded (NoDerivatives), SVT Multi Format not used. Every stream must
match the clip, size, fps (in the picker), bitrate (inside the inputs), 1 s buffer,
10 s key interval and 8-bit 4:2:0 a live view can be set to (`matchProblems`, unit
test); "Match nanocodec to this stream" applies them (the button was "Match this in the other version" before 2026-11-14).

- **Decoding: all in our own decoders, no fallback.** Every stream decodes
  bit-identically (per-frame MD5) in the reference decoder (ffmpeg n8.0.1 for
  H.264/HEVC, dav1d 1.5.4, vpxdec 1.16.0), our native decoder (checked by the
  generator, which refuses a mismatch) and both WASM builds
  (`web/tests/reference-streams-wasm.mjs`, in `tools/ci/browser_smoke.sh`). A first
  60-frame feasibility pass at 720p (x264 medium/veryfast, openh264, x265
  medium/superfast, SVT M12/M8, aom rt 8, vpx rt 7/9/good, NVENC ×3) also matched:
  no decoder compliance bug found.
- **Official corpora in WASM** (2026-11-22). `tools/ci/wasm_conformance.sh` (in
  `browser_smoke.sh`, about a minute on the build box) runs the 8-bit 4:2:0 streams of
  the H.264, HEVC, VVC, AV1 and VP9 conformance corpora through `BrowserDecoder` in both
  builds, split by `tools/web/packets.mjs`, against the manifests' MD5s in output order
  (per picture, or whole output for pictures of changing size). All match (H.264: its
  native must-pass list). Fixed on the way: the splitter cut one
  packet per slice (HEVC `DELTAQP_B_SONY_3`); HEVC's `decode_shown` showed every decoded
  picture in decoding order, now the C.5.2 output (PicOutputFlag, NoOutputOfPriorPics,
  reordering; a packet that outputs nothing, such as a skipped RASL picture, shows
  nothing and is no error; `next_frame`/`finish` drain several); VP9 odd frame sizes
  were refused (the shown view needed even sizes); the HEVC manifest split
  `VPSSPSPPS_A_MainConcept_1` (six sizes) into 72 pieces of the first; H.264 and VVC
  (general streams) showed in decoding order too, now output order like HEVC, with
  H.264 `pic_order_cnt_type` 2 and no VUI reorder limit output at once (§8.2.1.3).
  Counts at be04542e1, both builds: H.264 101/106 (the 5 are FMO/SP, unsupported natively
  too), HEVC 136/136, VVC 7/7, AV1 175/175, VP9 303/303; native H.264 unchanged at 110/190.
  Commits: 64f7b5195 (splitter, check), d6558af2d (HEVC output order, VP9 odd sizes,
  manifest), be04542e1 (H.264 and VVC output order). The page never used the splitter
  (its packets come from the encoder or IVF), so its playback was not affected.
- **Source frames** (since 2026-11-13, wasm-perf4). The generator codes ffmpeg's decoded
  yuv420p planes of the hosted mp4, sampled on the 30 Hz tick grid, unchanged at the file's
  size and otherwise placed in the view exactly as the page's `SourceFrame` does
  (`tools/web/source_frames.py`). The page codes the same bytes (`web/tests/capture-identity.py`,
  every clip variant, software and GPU decoding), so live and pre-encoded views see identical
  source frames and their in-page PSNR is comparable. (Before, both went through RGB: the
  browser's own YUV->RGB and scaler against ffmpeg's, 0.3-1.6 dB apart.)
- **Pipeline.** A pre-encoded view has only a decode worker; the capture worker posts
  its source frame to the page's `ReferenceView`, which adds the stream packets up to
  that tick (catching up frames a skipped capture missed, from the key frame after a
  loop) and posts them to the decode worker. `decode-worker.js` now takes any number
  of coded frames per message (`earlier`, was `previous`) and scores only those that
  carry a source.
- **40 streams (owner, 2026-11-13).** Every clip has 3 to 5 streams, at least two codecs
  each, with matched sets (same clip, size, fps and target across encoders): Johnny
  720p30 300 kbps x264 medium / openh264 / SVT M12 / VP9 rt7; FourPeople 480p30 400 kbps
  x264 / x265 / VP9 rt7 / SVT M12; KristenAndSara 720p30 600 NVENC H.264 / x264 veryfast /
  VP9 rt9; vidyo4 360p30 100 (starved) x264 veryfast / openh264 / VP9 rt7; vidyo3 720p15
  250 VP9 rt9 / x264 / openh264 / aom; waterfall 720p30 2000 x264 / NVENC AV1 / VP9 rt7;
  and more. 11 VP9 (rt 7, rt 9, good) and 8 openh264 streams (720p30 to 216p15, 100 to
  500 kbps). All 40 decode bit-exactly natively and in both WASM builds. The picker groups
  streams by clip, then encoder (`streamGroups`); a unit test requires >= 3 streams and
  >= 2 codecs per clip and >= 3 matched sets of >= 3 codecs.
- **Tests.** `web/tests/timeline.test.js`, `reference.test.js` (manifest complete,
  matchable, varied, under 100 MB; loader frame counts, progress and errors), the WASM
  decode check, and a product-smoke stage: B pre-encoded (Johnny openh264 360p15),
  Match, A live at 30 fps, only that `.ivf` fetched, Encode "n/a", PSNR > 25 dB, Pause
  lands both on the same even tick, Step moves both by 2 ticks.

## Native YUV capture (2026-11-13, wasm-perf4)

Video and camera frames reach the encoders as their own decoded YUV planes (`VideoFrame.copyTo`
in I420/NV12), placed in each view's size in WASM (`nc-web SourceFrame`), coded and displayed in
their own colour matrix and range, with PSNR on the coded planes; the RGBA path below remains for
the test scene and anything the codecs cannot take as planes. Details and measurements:
`docs/handoff/wasm-perf.md` "Native YUV capture and the per-stage decode gap".

## Capture worker, four frames in flight (2026-11-13, demo-wasm-speed)

Capture moved off the page (dabaf0ca): the page wraps the video (or the scene canvas) in a `VideoFrame` and
`web/capture-worker.js` converts it to RGBA for each view and posts it straight to the encoders; the page's
original (an analysis re-decode scores against it) is the source buffer the decode worker returns. Pixels are identical to the
old `drawImage` + `getImageData` (`web/tests/capture-identity.py`, every clip variant). `MAX_FRAMES_IN_FLIGHT` is
4 (16a135db), one per stage. Default configuration 11.5 -> 14.5 fps delivered (target 15), page thread 63 -> 7 %
busy; details, the per-codec matrix and the ranked next steps in `docs/handoff/wasm-perf.md` "Demo end-to-end".
The smoke test now counts frames in flight from the page's posts to the capture worker.

## Pipelined workers (2026-11-10, demo-pipeline)

Delivered fps used to be 1 / (slowest view's encode + decode + PSNR + transfer): one
worker per view did all three serially and the page waited for both views before
capturing the next frame. Now (`web/pipeline.js`, `encode-worker.js`, `decode-worker.js`):

- **Two workers per view.** The encode worker posts each packet, with its RGBA source
  buffer, straight to the view's decode worker over a `MessageChannel`. The decode worker
  decodes, scores PSNR and posts the display pixels and all timings to the page; the
  source buffer returns to the page with the result. The start-up lookahead (frame 0 held
  for frame 1) is unchanged; the held marker also goes through the decode worker, so
  results reach the page in order.
- **Pipelining.** Up to `MAX_FRAMES_IN_FLIGHT` = 3 frames are in flight. Results are
  matched by frame id and released in capture order only when both views have decoded a
  frame, so both views always show the same source frame (the smoke test checks the
  badges' frame numbers). While the queue is full the page captures nothing; the next
  completion re-arms capture, so a slow pipeline lowers fps rather than adding latency.
- **PSNR** moved off the encoder: `BrowserDecoder.psnr(rgba)` converts the source exactly
  as the encoder does and sums squared errors with a new nc-dsp kernel
  (`Dsp::sse`, `convert::sse_row`: scalar + SIMD128, AVX2/NEON tables use scalar; checkasm
  `check_display`). 720p: SSE 1.8 ms scalar -> 0.13 ms; the whole call is ~2 ms, mostly
  the 3.7 MB RGBA copy into WASM and the conversion, in the (non-limiting) decode worker.
  `BrowserEncoder.quality` stays (node smoke tests) and uses the same kernel; the VVC node
  smoke checks both agree.
- **Reporting.** The session line adds "limited by encode B (38 ms)" (busiest of the four
  workers: encode, or decode + PSNR + display hand-off) when delivery is more than 5 %
  below target, else "keeping up, slowest ...".

Before/after (headless Chromium 148, CPU display path, A H.264 / B AV1 Default, 300 kbps
CBR, Johnny clip; delivered fps over 8 s after 3 s warm-up; two interleaved rounds; load
26-34 on the 5950X, so noisy; the 60 fps target was injected into the picker to show
capacity):

| Size | Target | before (r0 / r1) | after (r0 / r1) |
|---|---:|---:|---:|
| 640x360 | 30 | 29.8 / 28.6 | 29.6 / 30.0 |
| 640x360 | 60 | 35.1 / 25.1 | 45.8 / 56.2 |
| 1280x720 | 30 | 8.1 / 12.6 | 14.7 / 22.1 |
| 1280x720 | 60 | 8.6 / 16.3 | 16.9 / 21.0 |

AV1 encode (B) is the limiter everywhere (720p: 31-47 ms). At 720p the delivered rate is
still ~20-25 % below 1000 / encode-B ms: the page's own work (720p `getImageData`, two
3.7 MB source copies, `putImageData` on the CPU path) is now a visible share; moving
capture to `VideoFrame.copyTo` / transferring one buffer, or a GPU display, is the next
step. The "limited by" verdict uses the cumulative delivered rate (as the fps figure does),
so start-up can make it say "limited" briefly while the rate is at target. Script:
`measure.py` (Playwright) was a scratch tool, not kept.

## Longer clips: 10 s minimum (2026-11-10, demo-clips4)

**Rule (Mark): every sample clip is at least 10 s where its source allows;** a shorter
source is used whole and listed as under 10 s. Longer is fine where the source allows and
it adds variety. Apply this to any future clip.

The demo-clips3 excerpts (3–6 s) were remade at the same encoding settings (x264 veryslow,
same CRFs, `aq-mode=3`, keyframe every 2 s, 360p and 720p files):

- Xiph conferencing (Johnny, KristenAndSara, FourPeople, vidyo1/3/4): the whole sequence,
  10 s, 300 frames at 30 fps. The y4m files hold 601 frames, not the 600 the derf page
  lists; the excerpt stops at 300 decimated frames.
- SVT Multi Format (OldTownCross, IntoTree, CrowdRun, ParkJoy, DucksTakeOff): the whole
  500-frame sequence, 10 s at 25 fps.
- SVT 2022 (waterfall, midnight_sun, smoke_sauna): 0:10–0:20 of the 60 s masters.
- Netflix: FoodMarket whole (600 frames, 10 s); DinnerScene, BarScene, Dancers and
  ToddlerFountain frames 60–659 (10 s of their 1199). **Under 10 s, whole source:** Narrator
  and Crosswalk (300 frames, 5.0 s), Tango (294, 4.9 s), BoxingPractice (254, 4.2 s). The
  y4m headers say `F60:1`, so the files play at 60 fps.
- Blender excerpts (12–14 s) were already long enough and are unchanged.

Fetching is unchanged: curl piped into ffmpeg; for the 4K Netflix files only the y4m header
and the needed frames are fetched by HTTP range, one sequence at a time; the SVT 2022 masters
are read from FTP with an input seek. Lossless FFV1 excerpts replace the old ones in
`~/nanocodec-data/clips/{xiph,svt}/excerpts/`. Every excerpt's frame count is checked
before encoding.

Sizes: `web/clips/` is 121 MB (was 65 MB): 36 MB of 360p files, 85 MB of 720p files.
Page open still fetches only the default `xiph-johnny-360p.mp4`, now 0.41 MB (was 0.24).
The largest files are ToddlerFountain (4.5 / 10.0 MB), DucksTakeOff (3.4 / 8.6 MB) and
waterfall (3.5 / 8.6 MB). The SVT 2022 excerpts take about 15 min each to fetch on a busy
machine, since ffmpeg's JPEG 2000 decoder is the bottleneck; a Netflix 600-frame excerpt
takes 7–10 min. The Chromium product smoke test passes. Its VVC-stage check now reads the
worker config's `preset` (`fast` was dropped by `eaff04b8`, which had left the test red).

## More everyday clips (2026-11-10, demo-clips3)

The picker now has 26 clips in `<optgroup>`s (`CLIP_GROUPS` in `web/clips.js`: People /
Motion / Hard texture / Animation) and opens on **Johnny** (talking head, 0.24 MB at
360p): the demo is about live camera streaming. Only the selected clip's file is fetched;
the product smoke test checks that page open requests only `xiph-johnny-360p.mp4` and that
the groups are present. New sources, all from the Xiph derf page
(<https://media.xiph.org/video/derf/>), lossless excerpts kept in
`~/nanocodec-data/clips/xiph/excerpts/` (no full y4m was ever stored: curl was piped into
ffmpeg, and for the 4K Netflix files only the y4m header and the needed frames were fetched
by HTTP range):

- **Public domain** (labelled so on the derf page; no per-file notes): JCT-VC/Vidyo
  conferencing Johnny, KristenAndSara, FourPeople, vidyo1, vidyo3 (whiteboard presenter
  walking), vidyo4 (webcam, hands). 720p60 sources, 6 s, decimated to 30 fps, CRF 22/24.
- **SVT HD Multi Format (2006)**, own terms (use only for developing, testing and
  presenting technology standards, no fee, documentation must travel with it): OldTownCross,
  IntoTree (Motion), CrowdRun, ParkJoy, DucksTakeOff (Hard texture). Mark judged our use to
  fit the terms. `SVT_MultiFormat_v10.pdf` ships in `web/clips/`; the terms are quoted
  verbatim in ATTRIBUTION.md; the UI credit states the restriction and its tooltip
  (`notice` in clips.js) holds §2 verbatim. 5 s, 50 → 25 fps, CRF 22/24 (easy) or 25/28.
- **Netflix El Fuente / Chimera, CC BY-NC-ND 4.0** (Mark: the demo is non-commercial):
  Narrator, DinnerScene, BarScene (People); Crosswalk, FoodMarket, Tango, BoxingPractice,
  Dancers, ToddlerFountain (Motion). Because of ND each file is only a format conversion of
  an unmodified 180-frame (3 s) excerpt: every frame kept at 59.94 fps, no crop (1280×676 and
  640×338, letterboxed by the demo), 10 → 8 bit, H.264. Each sequence's copyright file is
  quoted verbatim in ATTRIBUTION.md; the UI credit keeps the copyright line.

`web/clips/` is now 65 MB in total. The earlier statement that no clip is in an evaluation
set no longer holds: Johnny and FourPeople are also in `adv12` (public domain, so fine).

Quick separation check (native CLI, 360p15, 300 kbps target, 600 peak, 1 s buffer, one
keyframe, Y-PSNR dB; 90 frames for Xiph, 75 SVT, 45 Netflix, so the keyframe makes the short
Netflix runs overshoot to 310–400 kbps for both codecs): AV1 beats H.264 on every clip by
+0.7 to +1.5 dB:

| Clip | H.264 | AV1 | Δ |
|---|---|---|---|
| Johnny | 42.44 | 43.11 | +0.67 |
| KristenAndSara | 40.05 | 41.14 | +1.09 |
| FourPeople | 37.35 | 38.01 | +0.66 |
| vidyo1 | 39.20 | 40.21 | +1.01 |
| vidyo3 | 38.44 | 39.32 | +0.88 |
| vidyo4 | 39.34 | 40.26 | +0.92 |
| Narrator | 36.55 | 37.91 | +1.36 |
| DinnerScene | 47.21 | 48.68 | +1.47 |
| BarScene | 45.67 | 46.50 | +0.83 |
| Crosswalk | 30.73 | 32.21 | +1.48 |
| FoodMarket | 32.09 | 33.24 | +1.15 |
| Tango | 29.33 | 30.22 | +0.89 |
| BoxingPractice | 31.30 | 32.28 | +0.98 |
| Dancers | 47.66 | 48.89 | +1.23 |
| ToddlerFountain | 24.20 | 25.17 | +0.97 |
| OldTownCross | 33.12 | 33.87 | +0.75 |
| IntoTree | 32.18 | 32.92 | +0.74 |
| CrowdRun | 22.60 | 23.95 | +1.35 |
| ParkJoy | 22.49 | 23.17 | +0.68 |
| DucksTakeOff | 22.42 | 23.51 | +1.09 |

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

VVC is the sixth codec in nc-web and the page (picker label "VVC", QP 0-63,
Default and Fast = `presets/vvc/fast.toml`, 32x32 leaves and CTU 64 as the CLI, Annex-B `.vvc`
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
and the new adaptive AV1 `fast` preset (coordinator `89389ec`). The UI Fast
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

`nc-web` exports independent encoder/decoder WASM bindings, the captured-frame
conversion (`SourceFrame`: YUV planes placed in a view, or RGBA to BT.601), display
conversion in the source's colour, and PSNR. `web/` is a static two-worker comparison app:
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

Evidence root: `~/nanocodec-data/work/browser-demo/` (workspace-tests.log,
lint.log, wasm-lint.log, lifecycle.log, wasm-conformance/standard-gates.json and
Playwright scripts). Agent details: overnight work root `cdef-agent/`,
`h264-subset-decoder/`, `hevc-decoder-agent/`.

## Running instance and continuation

Local static server: http://localhost:8765, serving browser-demo worktree `web/`.
Generated module uses wasm-bindgen 0.2.105, SIMD128 and an 8 MiB WASM stack.
Source checkout: `~/nanocodec-data/worktrees/browser-demo`.

Remaining encoder parity work is tracked in `overnight.md`; do not treat this
milestone as parity. Full arbitrary-stream support, sustained decoder fuzzing,
and optional WebCodecs comparison are separate future work. Realtime bitrate control is now integrated; see `rate-control.md` for controller
behavior, live updates and validation. Fixed quantizer remains available.

## Ten-bit playback (review branch, 2026-11-16)

`feature/ext-wasm10` allows supported deep packets through the existing
BrowserDecoder and worker/render interfaces. Display remains eight-bit,
with native u16 sample access and per-plane depth getters. See
[the review handoff](ext-wasm10.md) for API details and the real-worker
Chromium test; this does not publish or replace a deployment.
