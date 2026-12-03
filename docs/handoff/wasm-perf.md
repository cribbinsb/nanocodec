# WASM decode/encode performance (wasm-perf, 2026-11-09)

## H.264 Default encode, bcbc5601 -> 0.4.0: not the final stage (2026-11-19, wasm-final-stage)

The browser module's H.264 Default encode went from 6.64 to 9.95 ms per frame (c8a, 720p crowd,
600 kbps) between bcbc5601 and 0.4.0. A bisect put the main step at 549abb739 (the RD final stage).
Checked against instruction counts and profiles, the stage is not disproportionately costly in WASM.
Evidence is in `~/nanocodec-data/work/wasm-final-stage/`. The setup was 720p crowd, 600 kbps CBR,
30 fps and one key frame. WASM was the relaxed module run as `node --no-liftoff --single-threaded`
under callgrind, taking 20 frames as the 30-frame count minus the 10-frame count. Native was the
CLI under callgrind for 30 frames:

| Step | WASM instructions | native instructions |
|---|---:|---:|
| bcbc5601 -> 549abb739^ | (base takes the RGBA path, see below) | 1.36 G -> 2.40 G, +77 % |
| 549abb739^ -> 549abb739 | 2775 -> 3082 M, +11.0 % | 2.40 G -> 2.64 G, +9.8 % |
| head 96bc3e71, `decision.final_stage` 0 -> 1 | 2823 -> 3074 M, +8.9 % | 2.40 G -> 2.63 G, +9.5 % |

`node --cpu-prof` profiles of the four modules ran side by side on four cores, 150 frames each.
These are self ms per frame excluding idle, and the PC was loaded:

| Module | Encode (self ms/frame) |
|---|---:|
| bcbc5601 | 18.6 |
| 549abb739^ | 22.3 |
| 549abb739 | 24.3 |
| head | 24.6 |

The 18.6 for bcbc5601 includes about 3 ms of input handling. That module has no `SourceFrame`, so the
benchmark feeds it RGBA: `rgba_to_i420` took 1.8 ms and `passArray8ToWasm0` 1.2 ms. Without that,
its encode is about 15.5 ms per frame.

Almost all of the growth came before the stage, and it is encoder work that native has as well (+77 %).
The largest increases from bcbc5601 to 549abb739^ were:
- motion search `sad_grid_best_64x64`: +1.0 ms;
- `h264_luma_w16` MC: +0.6 ms;
- `choose_inter_mode`, `variance_w16` and `sse_8x8_row`: +0.56 to +0.65 ms each;
- block copies: +0.7 ms.

The stage itself costs about 2 ms per frame (+9 %), in proportion to its native cost. No kernel in
its pricing path runs as scalar code in WASM: the H.264 forward/quantise, inverse/add, variance and
MC kernels all have SIMD128 entries. Nothing was changed.

## Native YUV capture and the per-stage decode gap (2026-11-13, wasm-perf4)

**Ownership (2026-11-13).** wasm-perf4 owns `web/`, `crates/nc-web`, the WASM build, SIMD128 kernels in
general and WASM decode speed for all codecs. For AV1 and VP9 the AV1 and VP9 decode agents own the native
decoder structure; wasm-perf4 limits itself there to SIMD128 kernels and the JS/WASM boundary. Astra (Codex)
is on VVC kernels. Worktree `~/nanocodec-data/worktrees/wasm-perf4`, evidence `~/nanocodec-data/work/wasm-perf4/`
(`stages.py` + `stagetable.py`: per-stage tables from `node --cpu-prof` and callgrind; `xdec.py`: interleaved
native/WASM decode timing; `ident.py`: CLI stream identity and colour-signalled decode check; `e2e2.py`: demo
A/B in headless Chromium; `capture/wbench.py`: capture-worker costs; `encab.py`: WASM encode A/B).

**Decode, WASM ÷ native by stage** (720p crowd 600 kbps, head adb57e6e, relaxed module; total from 3
interleaved rounds on timing core 14, spread ≤ 5 %; stage = WASM `--cpu-prof` share × WASM time over native
callgrind Ir share × native time: an estimate, since inlining and IPC differ; in brackets the stage's native
share):

| Codec | total | entropy/parse | inverse transform | intra | inter/MC | loop filter | CDEF | SAO/ALF/LMCS | copies |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| H.264 | 1.82 | 1.5 (13 %) | 1.5 (11 %) | 1.7 (6 %) | **2.6** (24 %) | 0.8 (31 %) | | | 3.2 (3 %) |
| HEVC | 1.63 | 1.6 (40 %) | 1.8 (6 %) | | **2.1** (18 %) | 1.3 (25 %) | | 1.0 (3 %) | 2.8 (2 %) |
| AV1 | 1.95 | 1.3 (17 %) | 1.6 (6 %) | 1.5 (3 %) | **2.9** (23 %) | 1.7 (19 %) | 1.7 (27 %) | | 1.7 (4 %) |
| VP9 | 1.80 | 1.7 (27 %) | 1.2 (15 %) | | **4.5** (13 %) | 1.1 (39 %) | | | 2.3 (3 %) |
| AV2 | 1.69 | 1.2 (33 %) | 1.8 (6 %) | 2.4 (1 %) | **4.1** (4 %) | 1.8 (21 %) | 1.9 (17 %) | | |
| VVC | 1.62 | 1.2 (18 %) | 1.5 (10 %) | 1.3 (4 %) | **2.0** (22 %) | 1.4 (14 %) | | 2.7 (9 %) | 0.6 (8 %) |

The plain SIMD128 module is within ±0.05 of the relaxed one on every total. No decode kernel falls back to
scalar; no per-frame `memory.grow` on the decode path. **Inter prediction is the outlier on every codec**
(VP9's `vp9_mc_simd::driver::by_width` is 22 % of WASM decode against 12.5 % of native Ir). Why: SIMD128 has no
unsigned-by-signed byte pair product (x86 `pmaddubsw`), so every 8-tap pass widens and multiplies per tap,
8 products per instruction, where AVX2 forms 32. Planned fix (relaxed module only, the plain module keeps
today's kernels): `i16x8.relaxed_dot_i8x16_i7x16_s` with pixels biased to signed bytes and tap magnitudes
(0..127, so the i7 precondition holds) as the 7-bit operand. No pair sum can saturate
(|(-128)·127·2| = 32512), so x86 (`pmaddubsw`) and Arm (`smull` + `addp`) give the same exact result; the
positive and negative tap groups are summed separately and the 128·Σ|t| bias added back in u16, which gives
exactly today's sums. Not started; exactness to be proven exhaustively per lane on both platforms.

**Native YUV capture (landed: 97be3b68, c214bf14, 9e701ec8, and the page commit).** What the encoder now sees
and why, in the order of the spec above ("What item 1 would change exactly"):
- `capture-worker.js`: a `VideoFrame` in I420/I420A/NV12 whose colour the codecs can name goes to every coding
  view as its own decoded planes (`copyTo` in its own format, once; 1.5 B/px). The colour is the browser's
  `VideoFrame.colorSpace` (`colour.js colourOf`: BT.601 for `smpte170m`/`bt470bg`, BT.709, either range; no
  matrix: BT.709 above 576 lines, else BT.601). Anything else (test scene, RGB formats, BT.2020, an engine
  without `VideoFrame`, a failed `copyTo`) takes the old RGBA path, coded as limited-range BT.601.
- `nc-web SourceFrame` (encode worker, and the decode worker of a pre-encoded view): planes at the view's
  size pass through; other sizes are scaled with nc-dsp's player-model bilinear filter (`DisplayScaler`, each
  plane on its own grid; chroma siting is not modelled: browsers do not expose it) into the largest centred
  rectangle of the source's shape with even size and offsets (`Placement`), bars black (Y 16 or 0, Cb/Cr 128).
- The stream signals the colour: `BrowserEncoder` takes it as an explicit input (default `bt601`, the RGBA
  path's); H.264/HEVC/VVC VUI and AV1 `color_config` already supported it, VP9 gained `color_space` /
  `color_range` (c214bf14), AV2 has no colour syntax in our subset and signals nothing. The encode worker
  makes the encoder for BT.709 and makes it again before the first frame if the source differs; a mid-session
  change (the capture fell back to RGBA) restarts the stream on a key frame.
- Display: both paths use the source's matrix and range (nc-dsp `DisplayMatrix`, 97be3b68; shader uniforms
  from `colour.js DISPLAY_WEIGHTS`). The original frame (magnifier, hold original) is the packed I420 the
  encoder coded, converted to RGBA in JS only when shown (`SourcePicture`); `web/tests/colour-wasm.mjs`
  checks the JS conversion against WASM's for every matrix.
- PSNR is on planes, against exactly what the encoder coded: the same number offline evaluation computes on
  YUV. Expect it higher than before (the old BT.709 → RGB → BT.601 round trip cost up to ~1.5 dB).
- Reference streams were regenerated from ffmpeg's decoded planes placed by `tools/web/source_frames.py` (the
  Python form of `Placement` plus `eval/nceval/display.py`). `web/tests/capture-identity.py` proves a live
  view codes the same bytes: all 58 clip variants, both at the file's size and at the scaled demo sizes, with
  software decoding (I420) and on the RTX 5090 through ANGLE/Vulkan (NV12 read back from the GPU).
- Chromium reads a clip whose H.264 VUI names the BT.709 matrix but not primaries or transfer (56 of 58 files)
  as SMPTE 170M at SD sizes and at some HD sizes (the netflix 720p files), and shows `<video>` that way too.
  The demo follows the browser, so those views code and display BT.601. The samples are untouched either way.
  Retagging the files (`h264_metadata`, no re-encode) would make them consistent but costs ~120 MB of git
  history; not done.

**Measured effect** (`docs/results/wasm-speed.md` "Native YUV capture"): the capture worker at the default
854x480 view went from 12.9-27.6 to 0.6-1.2 ms per frame (median, software decode) and from 41.5-51.2 to
9.7-13.3 ms (GPU); the encode worker pays 0.93 ms for the scale (0.18 ms for the old RGBA conversion); WASM
encode at 720p -3 to -18 % (H.264 Fast +6 %), WASM ÷ native 1.75-2.22 -> 1.57-2.26. Demo in Chromium under
heavy load, medians of 4 interleaved rounds: default 6.9 -> 7.8 fps, 720p H.264/AV1 6.4 -> 13.2, 720p
VP9/HEVC Fast 7.6 -> 13.1, first frame 3547 -> 1558 ms (indicative: single rounds vary 3x).

**Relaxed-SIMD inter prediction (wasm-perf4, later 2026-11-13).**
- *Landed for VP9 (e0fbb57a):* `vp9_mc_simd::simd128_dot` (relaxed module only). Exactness and kernel
  timings are in its module doc. checkasm passed under node on x86 and on the Jetson's node 20 (aarch64): every
  VP9 phase and size, plus every operand pair of the dot (`check_relaxed_dot`).
- *What V8 emits:* `vpmaddubsw` + `vpshufb` on x86, `smull`/`smull2`/`addp` + `tbl` on Arm (`--print-wasm-code`).
  Constant swizzle indices were rebuilt in the loop at 4 instructions each until they were made opaque to LLVM
  (`black_box`). Before that fix the horizontal pass was slower than the plain kernel.
- *Why the gain is small:* MC's share of VP9 WASM decode went 25.9 % → 24.6 %, whole decode −1.8 to −4.8 %.
  The 4.5× stage ratio above came from Ir share × time; AVX2 MC has a lower IPC than the rest of the decoder,
  so its native time was under-counted.
- *Kernel against kernel* (`nc-checkasm --bench-vp9-mc`, ns per block, one run each, timing core 14): WASM ÷
  AVX2 for 2-D blocks 4x4…64x64 was 2.2 / 2.2 / 2.8 / 3.0 / 3.3 and is now 1.9 / 2.0 / 2.4 / 2.5 / 2.7.
  Horizontal and vertical are now 2.0–2.2× and 1.8–3.3×.
- *Per-call overhead:* the 720p stream makes ~2,580 MC calls a frame at ~230 ns each in WASM (~70 ns native).
  That matches the kernel ratios on mostly small blocks, so it is not per-call overhead.

*Tried, not landed: the same dot for AV1 and HEVC/VVC horizontal passes.* A shared `RowTaps` covered the row
pass and the 2-D first pass, with the plain path kept for rows under 8 bytes. Signed taps went in as
`p ^ 0x80` / `p ^ 0x7f` against `|t|` with the constant removed. Exact: checkasm passed in both modules and 9
streams decoded identically. But WASM decode (timing core, 3 interleaved rounds, best) moved AV1 +0.0…+1.3 %,
HEVC +1.0…+1.9 %, VVC +0.9 / +4.0 %. Those kernels already multiply widened pixels in 16-bit lanes; the
swizzle, flip and constant loads per pair cancel the halved multiply count at 8 outputs per vector. Source:
`work/wasm-perf4/row_taps_simd128.rs.tried`. H.264 (6-tap) and AV2 (MC 4 % of decode) were not attempted.

**Start-up (477eeaec).** The page compiles the module once (`wasm.js compiledModule`) and posts the
`WebAssembly.Module` to each codec worker. Four workers ready: 884 → 378 ms median (bare page, six
interleaved loads). Demo first frame: 1383 → 928 ms median (six interleaved loads, load ~30).

**H.264 Fast encode +6 % (encab.json): not reproduced.** It was the best of two runs. Interleaved repeats on
one module (`bench-runner --rgba-input`, 3 rounds, 720p crowd, 90 frames) gave:

| Input path | Fast ms/frame | Default ms/frame |
|---|---|---|
| planes | 11.2-11.6 | 16.1-16.9 |
| RGBA, same module | 13.7-15.5 | 19.6-21.4 |
| RGBA, old module | 12.4-15.5 | 14.3-21.4 |

**Ranked remainder (wasm-perf4, 2026-11-13).**
1. WASM decode is now 1.6-1.95× native with no single stage far out of line (entropy 1.2-1.7, loop filters
   1.1-1.8, CDEF 1.7-1.9, MC 1.9-2.7 by kernel). Further gains are per-kernel work spread over many kernels
   (V8 code review of the hot loop filters and CDEF, as for SAD in "What V8 emits for SAD").
2. Border fills in WASM: tried writing `CachedStores::fill` as whole 16-byte blocks (a variable-length
   `fill` is an out-of-line `memory.fill` in V8, two per row and plane): six codecs, timing core, 3
   interleaved rounds, -3.0 to +2.7 % with run-to-run spread as large; not landed.
3. 480p clip variants: the default view would pass through instead of scaling (0.93 ms a frame), at
   ~40 MB of hosted files.
4. The CPU display path's copy-out (RGBA, 4 B/px) is needed to transfer the frame; the GPU path already
   moves I420.

## Demo end-to-end (2026-11-13, demo-wasm-speed)

> Historical (before the one-path bundle, 81c79b7a3, 2026-12-03): names removed options.

Fresh look at the live demo's whole pipeline, not the codec kernels. Worktree
`~/nanocodec-data/worktrees/demo-wasm-speed`; tools and evidence in
`~/nanocodec-data/work/demo-wasm-speed/` (scratch, not in the repo):

- `tools/instrument.py SRC_WEB OUT PKG`: a copy of `web/` whose page, capture, encode and decode
  workers stamp every frame at each hand-off (`performance.timeOrigin + now()`, comparable across
  threads) into `window.__frames`.
- `tools/e2e.py WEB... --case A:preset,B:preset@WxH@FPS [--rounds N] --json`: runs the instrumented
  demo in headless Chromium 148 (ANGLE/Vulkan on the RTX 5090, so views draw with WebGL2 as a GPU
  user's do), interleaving the given page copies per round; prints the per-frame breakdown (medians)
  and busy shares. A target fps missing from the picker is injected (capacity runs at 30).
- `capture/`: capture micro-benchmarks (`capture.py`, `wbench.py`: drawImage/getImageData,
  `VideoFrame.copyTo` RGBA and native, page vs worker) and the first identity probe.
- `prof/`: node `--cpu-prof` of WASM encode per codec, 720p crowd, Default and Fast
  (`tools/prof-summary.py`).

All wall times are from a loaded PC (1-minute load 36-52 throughout), so absolute ms are inflated
and noisy (the same case varied up to 2x between rounds); conclusions rest on interleaved A/B rounds
and on shares, not on single numbers.

**Breakdown, default demo configuration** (854x480 from the clip's 720p file, 15 fps target, H.264
Default vs AV1 Default, 300 kbps CBR; median ms per frame over 3 interleaved rounds of 8 s; "after"
is the capture worker, before the in-flight change):

| Stage | Thread | before | after |
|---|---|---:|---:|
| capture: `drawImage(video)` + `getImageData` (letterbox, 854x480) | page | 48.3 | — |
| capture: `VideoFrame` + preview thumbnail | page | — | 1.6 |
| capture: two source copies + `postMessage` | page | 3.4 | 0.1 |
| capture: draw + read back (OffscreenCanvas, scaled) | capture worker | — | 30.8 |
| encode A / B, incl. RGBA copy into WASM + `rgba_to_i420` | encode workers | 26.4 / 35.8 | 15.9 / 26.8 |
| decode A / B | decode workers | 3.5 / 7.7 | 3.0 / 5.5 |
| PSNR A / B (RGBA copy in, convert, SSE) | decode workers | 2.8 / 2.8 | 2.2 / 2.2 |
| display hand-off (pack I420, copy out) | decode workers | 0.6-0.7 | 0.5-0.6 |
| worker-to-worker transfers | — | 0.5-1.3 | 0.4-0.7 |
| decode worker to page (waiting for the busy page thread) | — | 41-47 | 0.4 |
| wait for the other view (release in order) | page | 0.7 (A) | 12.9 (A) |
| draw + panel update per view | page | 0.8-1.3 | 0.7-1.2 |
| page thread busy | page | 63 % | 7 % |
| latency, capture to display | | 158 | 77 |
| **delivered fps** (target 15) | | **11.5** (8.3-14.5) | **14.5** (14.2-15.4) |

The sum of the stages on the critical path is far below the frame interval; what limited delivery
was the page thread, 63 % busy with capture, so finished frames queued 40-65 ms before the page
could draw them and the next capture slipped. Encode B (AV1) is the busiest codec worker (50-57 %).

**Landed.**

| Commit | Change | Effect |
|---|---|---|
| dabaf0ca | `web/capture-worker.js`: the page hands a `VideoFrame` (an `ImageBitmap` without WebCodecs) to a capture worker, which converts it for each view (`VideoFrame.copyTo` RGBA at the source's own size, else an `OffscreenCanvas` letterbox) and posts it to each encoder over a `MessageChannel`; the original comes back from the decode worker. Exact: `web/tests/capture-identity.py` (all 52 clip variants, SwiftShader and Vulkan, own and scaled sizes: every byte equal; 3 clips run in `browser_smoke.sh`) | delivered fps, 3 rounds (before / after): 480p@15 11.5 14.5 8.3 / 14.2 15.4 14.5; 720p@30 10.0 11.7 8.8 / 13.2 17.2 14.1; 360p@30 29.3 28.3 27.8 / 27.0 29.5 29.4 |
| 16a135db | `MAX_FRAMES_IN_FLIGHT` 3 -> 4, one per stage now that capture is a stage | 480p@30 23.3 15.6 16.0 -> 23.3 28.0 22.5; 720p@30 13.2 10.5 15.9 -> 15.5 15.2 13.9 |

**Per-codec matrix after both** (both views the same codec and preset, 30 fps target, one 7 s
round each, load ~45: indicative only). ms per frame, view B:

| Case | fps | capture worker | encode | decode | PSNR | hand-off | latency | encode busy | capture busy |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| H.264 Default 360p | 28.3 | 22.5 | 12.8 | 1.9 | 1.8 | 0.5 | 74 | 0.44 | 0.73 |
| H.264 Default 720p | 18.4 | 51.9 | 29.6 | 4.6 | 7.8 | 2.3 | 203 | 0.57 | 0.97 |
| H.264 Fast 720p | 17.8 | 51.3 | 26.9 | 4.7 | 8.1 | 2.5 | 207 | 0.49 | 0.98 |
| HEVC Default 360p | 30.1 | 9.2 | 9.5 | 1.9 | 0.9 | 0.3 | 29 | 0.31 | 0.31 |
| HEVC Default 720p | 23.5 | 38.4 | 30.3 | 5.6 | 6.1 | 1.5 | 156 | 0.73 | 0.93 |
| HEVC Fast 720p | 20.9 | 43.7 | 27.3 | 5.0 | 7.2 | 1.9 | 176 | 0.59 | 0.98 |
| AV1 Default 360p | 28.9 | 14.6 | 13.3 | 2.9 | 1.3 | 0.4 | 49 | 0.48 | 0.53 |
| AV1 Default 720p | 9.9 | 74.7 | 51.8 | 10.7 | 9.0 | 2.5 | 352 | 0.77 | 0.84 |
| AV1 Fast 720p | 14.8 | 60.3 | 34.9 | 7.7 | 8.6 | 2.2 | 243 | 0.63 | 0.97 |
| VP9 Default 360p | 29.1 | 10.6 | 11.7 | 2.1 | 1.1 | 0.3 | 36 | 0.45 | 0.37 |
| VP9 Default 720p | 7.7 | 105.1 | 73.0 | 13.6 | 12.8 | 2.8 | 498 | 0.72 | 0.87 |
| VP9 Fast 720p | 7.4 | 105.0 | 95.2 | 14.0 | 13.2 | 2.8 | 525 | 0.73 | 0.93 |
| AV2 Default 360p | 20.5 | 32.1 | 24.8 | 5.5 | 1.7 | 0.4 | 150 | 0.65 | 0.84 |
| AV2 Default 720p | 6.9 | 83.4 | 72.9 | 19.7 | 9.9 | 2.7 | 420 | 0.90 | 0.68 |
| VVC Default 360p | 26.3 | 14.9 | 19.9 | 3.4 | 1.4 | 0.4 | 58 | 0.65 | 0.49 |
| VVC Default 720p | 15.9 | 48.0 | 47.2 | 9.8 | 6.4 | 1.7 | 215 | 0.86 | 0.84 |
| VVC Fast 720p | 14.6 | 59.8 | 41.8 | 10.8 | 8.4 | 2.4 | 249 | 0.81 | 0.96 |
| AV1 SVC 720p | 12.4 | 63.7 | 69.8 | 17.2 | 8.8 | 2.3 | 306 | 0.86 | 0.88 |
| VP9 SVC 720p | 12.2 | 58.5 | 70.6 | 11.7 | 8.8 | 2.1 | 304 | 0.96 | 0.81 |

(The VP9 720p rows ran during a load spike: the same encoder measures 29.7 ms per frame in node on a
timing core, below.) At 360p every codec but AV2 keeps up with 30 fps. At 720p the capture worker
(`VideoFrame.copyTo` RGBA of a GPU-decoded frame: a read-back from the GPU process) is now as busy as
the slowest encoder or busier; the page thread stays under 10 %.

**What capture costs** (worker, `wbench.py`, min / median of 25 frames, 720p clip): with GPU-decoded
frames (Vulkan) `copyTo` RGBA 21 / 40 ms, `copyTo` native NV12 5 / 10 ms, canvas draw + read
23-27 / 39 ms; with frames in CPU memory (SwiftShader) `copyTo` RGBA 2.8 / 8.4 ms, native I420 0.3 /
0.9 ms, canvas 10-12 / 21-24 ms. These are headless-under-load numbers; a desktop browser should be far
cheaper, but the order holds: the RGB read-back is the costly part, and the native YUV planes are 4-30x
cheaper to get.

**Yardsticks: WASM against native, same build (b8f93e74), single core.** Encode at the demo's
settings, 720p (crowd, pan, static; 600 kbps CBR, 15 fps, 150 frames; relaxed module; node and the
native CLI pinned to timing core 14 under `host-timed.sh`; one round of 2 passes):

| Codec | Default WASM ms/f | native fps | WASM/native | Fast WASM ms/f | native fps | WASM/native |
|---|---:|---:|---:|---:|---:|---:|
| H.264 | 16.7 | 127 | 2.12x | 12.6 | 178 | 2.23x |
| HEVC | 23.3 | 83 | 1.92x | 14.4 | 142 | 2.04x |
| AV1 | 29.7 | 63 | 1.87x | 18.7 | 119 | 2.22x |
| VP9 | 29.7 | 63 | 1.88x | | | |
| AV2 | 37.7 | 52 | 1.97x | | | |
| VVC | 37.5 | 50 | 1.86x | 22.3 | 86 | 1.91x |

Decode: the dec-winddown close-out above (today, d007869b) measured WASM at 1.2-2.1x native, median
1.7x; not repeated. Encode loses more in WASM than decode (1.9-2.2x), Fast presets most.

Why, from the profiles (`prof/`, shares of WASM encode time excluding set-up):
- **No missing SIMD128 kernels on the encode path.** Scalar nc-dsp code is 0.02-0.11 % of WASM
  encode. The AVX2-only entries are 4-wide SAD (`pixel/simd128.rs`: scalar on purpose, the compiler
  vectorises it, measured faster), pyramid `pairs_2x` (speed presets; `sample::scalar`) and the
  border stores (then non-temporal stores on AVX2, plain memset/memcpy elsewhere: 0.4-1.8 %; ordinary stores everywhere since 2026-11-17).
- **The input path is the largest non-codec cost inside encode:** wasm-bindgen's copy of the RGBA
  frame into WASM memory (`passArray8ToWasm0`, a cold 3.7 MB copy plus malloc) 2.1-3.2 % (Default),
  5.6-7.0 % (Fast); `rgba_to_i420` 1.6-2.9 % (Default), 4.5-5.9 % (Fast). Together 4-6 % of
  Default and 10-13 % of Fast encode at 720p.
- The rest is the SIMD width (128 against 256 bits) and V8's code generation spread over every
  kernel (largest: `sad_grid_best_64x64` 2-4 %, `sub_pixel_variance_w16` 1.5-4 %,
  `sad_quads_8x8_row` 3-6 % in Fast, variance and MC kernels) and the scalar RD code; no single
  function is out of line with native.
- GC 0.6-2 %; VVC also spends 1.4 % in malloc/free (per-frame allocations in its encoder).

**Build flags** (`tools/web/build.sh`, `Cargo.toml [profile.release]`): `+simd128`, plus a second
module with `+relaxed-simd`; opt-level 3, fat LTO, one codegen unit, `panic = "abort"`, 8 MiB stack;
the toolchain's default WASM features (bulk memory, sign-ext, non-trapping float-to-int, multivalue,
reference types). **No `wasm-opt`, by decision.** Binaryen version_123 `wasm-opt -O3` (both modules,
the official x86_64 release, 1 min 48 s per module) keeps every output identical (38 encodes: six
codecs, every preset including SVC, both modules; six decodes, both modules) but buys almost nothing.
Instructions per frame (callgrind, `node --no-liftoff --single-threaded`, relaxed module,
`work/demo-wasm-speed/ir/`), plain -> optimised: encode 640x360 Default H.264 -0.6 %, HEVC -0.1 %,
AV1 -0.2 %, VVC -4.4 %; decode 720p crowd 600 kbps H.264 -2.5 %, VVC -0.7 %, AV1/HEVC/VP9/AV2 within
±0.2 %. Compilation grows: the set-up before the first frame (module compile and instantiation) went
from 1.8-3.0 G to 6.3-7.4 G instructions in that eager-TurboFan mode, and the module from 7.29 to
7.45 MB. A first paired wall-clock A/B had suggested -3 to -4 % encode; the instruction counts show
that was load noise. Not landed (coordinator informed); revisit only with a size-oriented pass
(`-Os`) aimed at download and compile time.

**Threads / SharedArrayBuffer.** GitHub Pages cannot send COOP/COEP, so `crossOriginIsolated` is false
and there is no SharedArrayBuffer. A service-worker shim (e.g. coi-serviceworker, MIT) re-serves the
site with COOP `same-origin` + COEP `require-corp`; it costs one reload on the first visit, needs
service workers (absent in some private modes) and same-origin or CORP subresources (the demo has no
cross-origin subresources, so it would work). What it would buy now is small: the encoders are
single-threaded (no row or tile threading yet), and the five threads the demo already runs (page,
capture, two encoders, two decoders) give the pipeline parallelism; shared memory would only remove
the frame copies into WASM memory (the 2-7 % above). Worth building when an encoder gains row/tile
threads. Not built.

**Ranked remaining work** (measured share, expected gain):
1. **Native YUV capture** (not exact: the encoder input changes, so it needs the owner's yes).
   `VideoFrame.copyTo` in the frame's own format (I420/NV12) straight into the encoder, skipping the
   browser's YUV->RGB, the RGBA transfer (4 -> 1.5 bytes per pixel), the copy into WASM and
   `rgba_to_i420`, and PSNR's reconversion. Measured shares: the capture worker is the busiest stage
   at 720p (38-105 ms/frame here; native-format copy 4-8x cheaper than RGBA), input path 4-13 % of
   WASM encode, PSNR 1-13 ms per frame per decode worker. Needs a WASM scaler for sizes other than the
   source's (480p, 216p) and NV12 de-interleave (nc-dsp `deinterleave_uv` exists); the original for
   the magnifier and "hold original" would go through the WebGL I420 path. Expect the capture worker
   to stop limiting 720p and Fast encode -10 %.
   **What item 1 would change exactly** (specification for the owner's decision; not started):
   - *Today.* The browser decodes the mp4 (every clip is tagged `yuv420p`, limited (`tv`) range, BT.709
     matrix; chroma siting `center` on 12 files, `left` on 38, `topleft` on 2), converts it to RGB with
     its own BT.709 matrix, chroma upsampling and rounding (GPU shader or libyuv, browser-dependent), and
     for sizes other than the file's scales the RGB bilinearly (Skia). nc-dsp `rgba_to_i420` then makes
     **limited-range BT.601** I420 (8.8 fixed point; luma per pixel, chroma the rounded mean of each 2x2
     group, i.e. centred siting). The encoder sees BT.601 planes of a BT.709 picture's RGB; streams carry
     no colour description (`StreamSignal::default`). Display converts back with the same BT.601 matrix
     (CPU `i420_to_rgba`, WebGL shader), so the round trip shows the right colours. PSNR: the decode
     worker converts the RGBA source to I420 again and compares planes.
   - *With native YUV.* `VideoFrame.copyTo` in the frame's own format (`I420`, or `NV12` for GPU-decoded
     frames: de-interleave with nc-dsp `deinterleave_uv`) gives the decoded planes untouched: the encoder
     sees **limited-range BT.709** samples with the file's own chroma siting, bit-exact with any
     conformant H.264 decode of the mp4 (ffmpeg's included). No RGB round trip, so no BT.709 -> RGB ->
     BT.601 rounding loss. Sizes other than the file's need a YUV scaler in WASM (per plane, bilinear,
     with chroma positions per the source siting, else a quarter-sample chroma shift); letterbox bars
     become Y 16, Cb/Cr 128. Camera frames carry their own `VideoFrame.colorSpace` (webcams: BT.601
     `smpte170m` or BT.709, limited or full range): the encoder would take whatever the first frame
     says and signal it, and a mid-session change restarts the encoders (or, alternatively, converts to
     one matrix in WASM, which costs back part of the gain).
   - *Signalling and display.* Each stream should then signal its matrix and range (H.264/HEVC/VVC VUI
     `colour_description_present_flag`, `matrix_coefficients` 1 = BT.709 or 6 = BT.601,
     `video_full_range_flag`; AV1/AV2 `color_config`; VP9 `color_space`), through the existing
     `StreamSignal::colour`. The display must convert with that matrix: the WebGL shader and nc-dsp
     `i420_to_rgba` gain a BT.709 coefficient set (and full range for cameras); the CPU and GL paths
     must stay bit-identical. The original (magnifier, hold original) becomes an I420 frame drawn
     through the same path.
   - *PSNR* is computed plane by plane against the captured planes themselves (no conversion), 6:1:1 as
     now. It then equals what the offline evaluation measures on YUV; today's numbers include the
     BT.709 -> RGB -> BT.601 detour, so they are not comparable with the new ones (expect them to rise).
   - *Offline generator* (`tools/web/make-reference-streams.py`, demo-sources). Today it emulates the
     browser path (ffmpeg BT.709 -> full-range RGB, ffmpeg bilinear scale, nc-dsp BT.601 formula) and
     still differs from a browser capture by the browser's decode-to-RGB rounding and scaler. With
     native YUV it would: take ffmpeg's decoded `yuv420p` planes unchanged at the file's own size (then
     identical to the browser's input, since H.264 decoding is exact); for other sizes, call the same
     scaler as the WASM path (nc-dsp, via the CLI or a small binding), never ffmpeg's; letterbox with
     16/128/128; keep the 30 Hz tick sampling; and signal the same colour description (BT.709, limited)
     in every third-party encoder's command line so the page displays both views with one matrix. The
     reference views would then see exactly the live views' pixels at native sizes.
2. **480p clip variants** (web/clips, demo-sources): the default 854x480 scales the 720p file on a
   canvas every frame; with a 480p file the capture takes the `copyTo` path (3-4x cheaper with CPU
   frames). Content change only.
3. ~~`wasm-opt -O3`~~: measured, not worth it (see Build flags: under 1 % except VVC encode, larger compile).
4. **Encoder warm-up**: done (`web/encode-warmup.js`, see "Encoder warm-up" below).
5. **Page per-frame UI work**: done (`panel.js` `METRICS_INTERVAL_MS`: metrics, chart and settings
   text at most every 250 ms, plus once after the last frame). Measured gain is small: `Panel.frame`
   0.72 -> 0.56 ms mean per view per frame (median 0.6 -> 0.4; headless Chromium, default page, 3
   interleaved loads each). Most of the 0.6-3.9 ms seen earlier was the frame draw itself.
6. **Kernels (Astra)**: no missing SIMD128 kernels; per-kernel V8 code checks of `sad_grid_best_64x64`,
   `sad_quads_8x8_row`, `sub_pixel_variance_w16` and `variance_energy_w16` (together 8-15 % of WASM
   encode) might gain 10-20 % each, i.e. ~1-3 % of encode. Low value.
7. **SharedArrayBuffer threads**: see above; only with a threaded encoder.

Tried, not landed: overlapping the capture worker's asynchronous `copyTo` calls (frames still posted
in order). The read-back is throughput-bound, not latency-bound: delivered fps, 3 interleaved rounds
(serial / overlapped), 720p@30 H.264 vs AV1 18.5 18.7 10.7 / 12.6 11.9 11.4, H.264 vs H.264 18.1 17.9
13.8 / 9.9 16.1 14.3, 480p@30 23.5 21.2 22.4 / 15.1 21.5 23.0.

### Encoder warm-up (2026-11-13, demo-wasm-speed)

A fresh module codes its first frames slowly (lazy compilation, then tier-up). Node, fresh process per
run, first 30 frames of 640x360 crowd after an optional warm-up of 8 synthetic 256x144 frames
(`work/demo-wasm-speed/warm/enc-warm.mjs`, 3 runs each, load ~45): first 10 frames H.264 Default
340-937 ms cold, 207-329 ms warmed (16 frames: 157-427); AV1 560-1114 cold, 284-619 warmed. The warm-up
itself takes 150-530 ms, so it only pays when it runs in idle time: `web/encode-warmup.js` starts after
`ready` and yields before every frame, stopping when the first real frame is coded; until then the
encoder is idle anyway (capture of the first frames, frame 0 held for the lookahead).

Browser (`work/demo-wasm-speed/tools/startup.py`: headless Chromium, Vulkan, default page, new browser
context per load so no code cache, 4 interleaved loads per variant): first 10 encodes A (H.264) 541 476
742 437 -> 183 221 260 247 ms, B (AV1) 901 905 1260 759 -> 387 515 503 555 ms; first frame on screen
2162 1254 1062 1006 -> 906 1644 1468 1014 ms (no measurable page-open cost); frames delivered in the
first 3 s 47 48 40 48 -> 50 50 49 48 (target 15 fps: both keep up at the default size, so the gain
shows as lower encode times and at higher rates).

## Astra optimisation queue (2026-11-13)

**Warp close-out and VVC encoder claim (Astra, 2026-11-13).** NEON warp
landed as `235a253f`: the libaom crowd720 paired Jetson run saved 1.59%
instructions and 3.27% cycles with identical output. The SIMD128 row-layout
prototype `eeeef17d` is shelved, not landed: four warmed paired periods gave
median decode regressions of 2.53% ordinary and 0.58% relaxed SIMD. Both
passed five direct tests, 2,262,573 checkasm cases and strict clippy; all 16
measurement-process hashes matched. V8 generated 51 vector stack accesses
versus zero for the current kernel, and 94 shuffle/unpack instructions versus
32. Do not repeat this register-window approach without a new cost argument.
Evidence: `~/nanocodec-data/work/av1-warp-simd128/paired-summary.json` and
`work/av1-warp-simd128-kernel/validation-and-codegen.md`.

Next claimed work is VVC encoder angular prediction and rectangular forward
DCT, ahead of VP9 token setup and AV1 inter setup, per the coordinator's
latest priority. Private integration branch: `feature/vvc-intra-rect-kernels`.
Keep shared DSP entry points and encoder/decoder arithmetic identical; no
changes to ALF, search choices or presets. Angular already uses SIMD lanes:
first inspect the bounded shared PDPC multiply-round simplification and
measure before wider gather/store changes. Rectangular DCT should reuse exact
shared HEVC line transforms where dimensions permit, preserving narrow-side
fallbacks and independent shifts. See `vvc.md` under `vvc-enc-speed`.


**Claimed: AVX-512 HEVC encoder SAO statistics (Astra, 2026-11-13).**
Reuse the shared statistics graph with `I16x32`, adding its existing
`I16FilterLanes` contract and overriding only `SaoFns.stats`. Initially retain
AVX2 for widths not divisible by 32 to avoid larger scalar tails on cropped
regions. Preserve 128-step flush bounds and sampled-row weighting. Check
sampled and unsampled paths, flush boundaries, exact footprints and short
rectangles before adoption. No SAO apply/band or decoder buffer changes are
claimed. Source-only preparation may proceed while MC32 lands; builds remain
serialized. Historical profile share is 1.9%, not an expected speedup.
**Claimed next: AV1 warp NEON/SIMD128 follow-up (Astra, 2026-11-13).**
Private branch `feature/av1-warp-neon-followup`, baseline `3a3d48f5`.
First refresh the current-head Jetson warp share and streamed reference hashes;
no kernel implementation is authorised by this claim alone. The encoder SAO
batch landed as `2f5d49a7`; the isolated Jetson baseline build is active under
the build lock and memory cap. Scope after measurement
is the existing shared DSP 8×8 warp entry on NEON/SIMD128, preserving phases,
rounding, footprints and scalar/checkasm exactness. The AVX2 byte-pair kernel
already landed as `68dda286` and stays unchanged. This claim excludes compound
masks, loop restoration, decoder control, VP9 token setup and MV-stack work.
The close-out/salvage notes below remain the historical baseline; this narrow
follow-up resumes coordinator standing-queue item 2 after the encoder batch.

Encoder batch close-out: AVX-512 CDEF8, fractional HEVC MC32 and SAO statistics
are validated/landed; hardware whole-encoder timing remains for the coordinator.
Remaining brief items are deferred pending a concrete profile-backed layout:
HEVC deblocking needs independent-edge batching with preserved order; full
16-point staged rows already fill 256-bit vectors, so a wider register alone
leaves half unused; SAO apply already processes 32 packed bytes and cropped
31/63-wide rows make tails important. AV1 MC must build on its owner's landed
rewrite, not duplicate it. H.264 SATD quadrant batching is already handled;
other small-block batching requires separate caller and profile evidence.
These deferrals do not claim additional encoder files.

Baseline measurement (code `3a3d48f5`, docs-only snapshot `f391e11e`): native
Jetson release build passed under the shared build lock and 6 GiB/no-swap cap.
Four 100 µs PC recordings of `crowd720_aom_good4_1000k.ivf` give
`warp8x8_neon` shares 6.80%, 7.33%, 8.41%, 7.63%: 593 of 7,863 samples,
7.54% combined. This supports a NEON prototype, not a speedup claim; it is one
stream repeated and the sampler excludes its initial 0.2 s map-settle period.
Stream SHA256: `5d6ce7583f27ee187731466b1b0cc9e39263d13cd783fab94a545023d79e17c3`.
Full raw decoded SHA256 matches our baseline, dav1d and aomdec:
`ab008f1c6a0cba23709b017a862095016ccde1fa19c34f86b625ce7de7d583d8`.
No decoded video files were retained. Evidence: local/Jetson
`~/nanocodec-data/work/av1-warp-neon-followup/` (`baseline-summary.json` local,
`baseline-hashes.txt`, four `baseline-pc*` recordings/reports, `build.log`).

NEON candidate `201afbf4` adopts the attributed dav1d baseline-NEON warp
layout; AVX2 and SIMD128 stay unchanged. On the same libaom 720p stream,
five interleaved `jperf.py` rounds under the exclusive Jetson timing lock on
core 3 measured baseline → candidate: **1.6968G → 1.6697G instructions
(−1.59%)**, **0.7380G → 0.7139G cycles (−3.27%)**. The tool reports independent
minima for instructions and cycles, which need not come from the same round.
This is a whole-decode win on this one stream, not a codec-wide performance
claim. Both streamed decoded SHA256 values match the dav1d/aomdec baseline
hash above. The five direct warp tests, full NEON checkasm (2,261,421 cases)
and strict clippy passed before measurement.

Release binary SHA256:
- baseline code `3a3d48f5`:
  `55dade7e5160277ae836e8321afffef7a91546c4472f66bd8d290df5be7fc720`;
- candidate `201afbf4`:
  `57a03bc7693765ad2b971567478004fe6e91209beb0f055f39b421ae02656d25`.

Reproduction/evidence in the same artifact directory: `paired-candidate.sh`
and `paired-candidate.log`. Baseline/candidate binaries on the Jetson are
`~/nanocodec-data/targets/av1-warp-neon-followup-baseline/release/nanocodec`
and `~/nanocodec-data/targets/av1-warp-neon-kernel/release/nanocodec`.
No further measurement is required for this candidate; final adoption lands
through the root's combined gate. SIMD128 remains a separate measured task.


**Claimed: AVX-512 AV1 CDEF interior 8×8 DSP kernel (Astra, 2026-11-13).**
Prototype an eight-row version of the existing attributed packed-byte AVX2
arithmetic, through `CdefFns::block8_interior` and the existing shared dispatch.
Scope is a new AVX-512 module, narrow registration, and scalar/checkasm coverage.
Keep direction search, chroma, boundaries, existing ISA modules and codec drivers
with their current owners. Hardware profile share is 2.5–2.7%; adoption requires
exactness and SDE instruction/codegen evidence, with real-hardware timing pending
coordinator scheduling. Wider vectors alone do not establish a gain. HEVC MC32
is the next encoder candidate; no MC implementation claim yet.
**Claimed: encoder HEVC width-32 fractional AVX-512 MC (Astra, 2026-11-13).**
Add a private 32-word implementation of existing `I16Lanes` and a narrow
`hevc_luma[3]` dispatch override through the existing shared HEVC filter graph.
Keep whole-pel, smaller/other widths, compound prep, chroma, other ISA modules
and codec callers unchanged. Preserve 32-bit vertical accumulators, paired-lane
packing, exact source footprints and rounding. Profile evidence is the round-3
HEVC Faster MC32 share (1.4–1.6%); require scalar/checkasm and SDE phase/height
comparisons before adoption. This does not claim the SIMD128 MC owner's files.

**Claimed next after SATD: VVC encoder deblocking and forward-transform/quant
kernels (Astra).** Profile dominant functions and sizes on AVX2 and actual Jetson
NEON before selecting changes. Coordinator's fresh crowd/600 kbps P-frame totals:
VVC deblock 8.7M instructions versus HEVC 1.8M; forward transform + quant 14.1M
versus 6.8M. Scope is shared DSP kernels and narrow encoder call-site integration,
with byte-identical streams and scalar/checkasm references. `enc-chart` retains
structural VVC/AV2 Fast changes. Observe AV2 copy/clear overhead in touched paths;
no separate structural AV2 claim. Reuse HEVC arithmetic only where exact and
attribute permissive VVdeC/VVenC layouts. No new decoder investigation is included.


VVC encoder baseline audit (2026-11-13): clean `f6c4eac0`, release NEON on
Jetson, crowd 720p30, QP 44, 300 frames, intra period 300. This is fixed QP,
not a 600 kbps rate-control measurement. Of 16,276 PC samples, staged 32-point
forward transform takes 6.27%, staged 16-point 2.34%, quantization 2.02%, VVC
luma deblock 1.24%, chroma 0.61%, and deblock decisions 0.42%. These are
whole-run sample shares, not incremental P-frame instruction counts. Evidence
and hashes: `~/nanocodec-data/work/decoder-cdef/encoder-vvc-neon/summary.md`.
The NEON luma loads are already inlined; the outlined array helper seen on x86
is absent. Quantization already accumulates zero counts in vectors and reduces
once per call. Prioritize NEON transform layout; inspect the x86 deblock helper
separately rather than assuming the same bottleneck on both architectures.

Rejected candidate `df6a41d1` removes two AVX2 32-point row scratch clears:
2,260,269 native checkasm cases and strict clippy pass, row instructions fall
5,980 to 5,839, but the full staged transform improves only about 0.52% and
spills do not improve. It remains unlanded: extra unsafe scratch initialization
is not justified by that benefit. Evidence: `~/nanocodec-data/work/encoder-forward-rows/`.

### Shared HEVC/VVC 32-point forward dot products (2026-11-13)

Candidate `a714f2b5` on `feature/encoder-hevc-odd`, based on `a6927a9e`;
root owns the combined landing. The clean Jetson `f6c4eac0` VVC Default QP44
300-frame profile has 16,276 samples: `staged32_bounded` 6.27%,
`staged16_bounded` 2.34%, `hevc_quantize_from` 2.02%. This change only targets
the shared forward-transform graph; it changes no quantisation, encoder
structure, presets, decoder path or unsafe code.

The 16-term odd dot product uses the existing lane `mul_add4` primitive and
four-weight vectors derived at compile time from canonical `DCT32`. NEON can
load each weight vector once and use lane MACs instead of signed-byte loads
and broadcasts. Wrapping products/sums, output cutoffs, rounding, transposes
and zero-group decisions stay exact. Shorter dots retain the original path:
grouping those slightly regressed the 16-point kernel. Do not narrow column
intermediates to i16: differences can reach 65,280 even for bounded inputs.

Actual Jetson release ABBA, exclusive timing lock, CPU3, 300,000 calls per
sample, two samples per binary; same deterministic input and equal checksums:

| Kernel | Baseline ns | Candidate ns | Change |
|---|---:|---:|---:|
| Staged rows 16 | 755.33 | 754.43 | −0.12% |
| Staged rows 32 | 4361.89 | 4274.54 | −2.00% |
| Exact 16 | 878.77 | 884.66 | +0.67% |
| Exact 32 | 5487.61 | 5412.14 | −1.38% |

Both 16-point kernel instruction graphs match baseline (exact16 even has
identical addresses); its small timing increase remains recorded rather than
claimed as a gain. Staged32 text shrinks 36,360→35,704 bytes, but static stack
references rise 1,816→1,854. These are kernel measurements, not whole-encoder
speed claims. The earlier unsafe scratch-clear prototype `df6a41d1` was
rejected and is not part of this stack.

Strict clippy and full checkasm passed **2,260,269 cases each** on AVX2,
actual NEON, ordinary SIMD128 and relaxed SIMD128. The independent canonical
matrix oracle covers 368 combinations, all output cutoffs and wrapping extrema;
checkasm also covers low-frequency, staged and zero-column modes. AVX2 staged32
and exact32 normalized instruction streams match baseline. Native scalar32
rearranges and grows 12 static instructions / 80 bytes; no scalar timing claim.
Relaxed WASM staged32/exact32 shrink 9,179→9,063 and 3,378→3,346 static ops,
with unchanged call counts: widened weights enable `load32_splat`. The WASM
baseline is the prior SATD checker with unchanged HEVC DSP, not an encoder
baseline. No browser speed or new AVX-512/SDE result is claimed here.

Actual NEON release encoder identity compared exact `a6927a9e` and `a714f2b5`:
HEVC Default/Fast/Faster and VVC Default/Fast, crowd 1280×720 QP44, 30 frames
each. All five compressed streams and all 150 reconstructed frames match.
`encoder-identity.py` uses the existing `nceval.encode_streamed` and
`FrameHashSink`, with CPU slots and no YUV output. Evidence, scripts, checksums,
codegen and JSON hashes: `~/nanocodec-data/work/encoder-hevc-odd/`, especially
`neon-specialized-results.md`, `host-results.md`, `neon-identity.log` and
`identity-{hevc,vvc}-crowd_mot17_09.json`. Final conformance remains the root
combined landing gate's responsibility.


Coordinator-authorised order: encoder AVX-512 round-2/round-3 kernels and
profile-supported NEON gaps first; then AV1 warped motion; then VP9 per-block-plane
token setup; then AV1 MV-stack and inter-prediction setup. Items after encoders
remain queued, not claimed: read the wind-down agent's salvage notes before
starting and claim each here. Preserve byte-identical output and land through
`tools/dev/land.sh`.

**Claimed now: encoder shared SATD 8×8 quadrant batching (Astra/decoder_itx).**
Private branch `feature/encoder-satd-quads`; shared DSP API and AVX-512 kernel,
with existing per-ISA fallbacks, scalar checkasm, and the narrow H.264
`seed_with_16x16` caller replacement. Preserve all four costs, cache order and
split decisions. No changes to H.264 motion compensation or inverse transforms.
Other encoder kernels are under read-only audit; no SAO/CDEF/MC ownership claim.

## Decoder speed: close-out (dec-winddown, 2026-11-13)

**Status: closed** (Mark, 2026-11-13: decoders are in good shape; focus returns to the encoders). No decoder
speed work is claimed. Astra's queue above lists decoder items after its encoder work; they are queued, not
active. Final table (d007869b, x86 + Jetson + WASM, our and third-party streams):
`docs/results/wasm-speed.md` "Decoder close-out" and `docs/results/competitor-yardsticks.md` §2.1; the HEVC
rows against Antare's `hevc.wasm` are in `wasm-speed.md` "Final re-time".

**Salvaged at restart.** Four decoder agents were cut off mid-task (session restart ~02:00). Landed by
dec-winddown after these checks:
- bit-exact against the reference decoders on x86 (and against dav1d on the Jetson for AV1);
- checkasm on AVX2 and on the Jetson's NEON;
- clippy on x86, aarch64 and wasm32;
- the crate tests;
- the landing conformance check (144/144).

| Commit | From | Change | Effect (callgrind, native) |
|---|---|---|---|
| c3bace0d | hevc-dec3 (uncommitted) | `deblock::strength`: both sides inter with the same motion-table index is one prediction block, bS 0 without reading the motion | Novatek -0.30 %, our 720p -0.24 %, x265 1080p B +0.02 %; Antare framehash clips identical |
| 68dda286 | av1-lr-speed (uncommitted) | AVX2 8x8 warp: dav1d `warp_affine_8x8_8bpc_avx2` byte-pair port (`av1_mc/warp_avx2.rs`; taps reordered 0,2,4,6,1,3,5,7, bound test `paired_taps_fit_16_bits`); NEON / SIMD128 keep the generic lane kernel | libaom good 720p: warp kernel 128M -> 74M Ir (-3.4 % of the decode) |
| d007869b | av1-inter-speed-2 (uncommitted) | `Dsp::predict_samples` / `av1_put_samples` / `av1_prep_samples` on sample buffers (one footprint check, `Plane::samples_at`), compound translation resolving both references once, temporal MV scan along field rows, whole-sample `put` as row copies (AVX2, NEON) | libaom 720p -1.7 %, SVT p8 720p -2.9 %, our crowd 720p -2.9 % |

**Parked (branch kept, not landed):**

- `vp9-dec-speed3` (worktree `~/nanocodec-data/worktrees/vp9-dec-speed3`, uncommitted, +369/-253 in
  `nc-vp9/src/coeff.rs`, `decoder/recon.rs`, `recon.rs`, `decoder/frame.rs`, `nc-common/src/view.rs`; patch copy
  `~/nanocodec-data/work/dec-winddown/vp9-dec-speed3.patch`). Step 1 of the VP9 list below (per-block-plane token
  setup, libvpx `vp9_decode_block_tokens` shape). It builds and decodes, but at the cut-off it measured crowd 720p
  2.3256G -> 2.3243G Ir (-0.06 %; `work/vp9-dec-speed3/*.cg`): the restructure is in, the per-transform-block
  saving is not yet. Next step: hoist the coder / scan / dequantizer / context setup out of the per-transform loop
  so a block whose end of block is 0 costs only the context read and store (libvpx ~70 instructions per call
  against our ~380), then re-measure; land only if it gains.
- The worktrees `hevc-dec3`, `av1-inter-speed`, `av1-inter-speed-2` and `av1-lr-speed` have nothing left
  unlanded (their uncommitted diffs are the commits above; the trees still show them as local changes and can be
  removed). No `av1-warp-next` worktree existed: the warp work was the uncommitted `av1-lr-speed` diff, with
  evidence in `work/av1-third-party/` (`cg-w*-aom720.out`).
- **For Astra's queue (top of this file):** AV1 warped motion (AVX2) and part of the AV1 MV-stack / inter
  setup are now landed (68dda286, d007869b). What remains of those items is listed below (AV1 items 2 and 4).
  VP9 token setup is the parked branch above.

**Where each decoder stands** (ours ÷ single-threaded reference in time; x86 loaded, ±10 %):

| Codec | x86 | Jetson | WASM / native | Verdict |
|---|---|---|---|---|
| H.264 | FFmpeg 0.88–1.00 | 0.77–0.85 | 1.75–2.13 | done; x264 1080p CABAC is the closest (1.00) |
| HEVC | FFmpeg 0.57–0.94 | 0.72–0.92 | 1.21–1.79 | done; ahead of Antare `hevc.wasm` on all five rows (−16 to −72 %) |
| AV1 | dav1d 1.13–1.27 ours, 1.52–1.58 third-party | 1.09–1.20, 1.32–1.43 | 1.55–1.98 | the remaining gap, mostly on third-party tools |
| VP9 | vpxdec 1.32–1.41 (FFmpeg 0.98–1.05) | 1.14–1.24 (FFmpeg 1.07–1.10) | 1.65–2.05 | level with FFmpeg, behind libvpx |
| VVC | VVdeC 0.39–0.47 | 0.63–0.70 | 1.69–1.70 | done |
| AV2 | avmdec 0.33–0.39 | 0.31–0.32 | 1.69–1.88 | done (weak yardstick: a reference decoder) |

**Tried and rejected (do not retry without a new idea).**
- HEVC:
  - Deblocking edge bit maps (`EdgeMap`), a one-pass vertical + horizontal scan, and the `EdgeRun` driver: all
    ≥ 0 % worse. The driver patch is `work/hevc-wasm-speed/hevc-deblock-runs-driver.patch`.
  - SAO copying only the edge-offset column span: +0.2 % WASM instructions.
  - Astra's constant 4/8-line IO: inconsistent browser evidence.
  - Two-origin paired luma runs: exact, but more code and live state. Packed-byte luma and compact decisions
    regressed. Chroma paired stores gave no whole-decoder gain. Sources are under `work/decoder-hevc-runs/` and
    `work/decoder-cdef/`.
- AV1:
  - Deblock + CDEF per 64-row band (av1-cdef-speed, above): no WASM gain, and +5 % at 1080p.
- VP9:
  - A word-wide boolean decoder window: exact, but −0.3 % only.
- AV2:
  - Vertical edges in 64-row bands: +1.2 % Ir.
- WASM in general:
  - The 16-line HEVC luma deblocking kernel (above).
  - The SIMD128 analogues of the AVX2 MC row pairs: V8's register limit spills them.

**Ranked open items, if decoder speed work resumes** (biggest expected value first). Before starting, profile the
current head again: the shares below are from the last profiles.

1. **AV1, third-party tools** (1.3–1.6x dav1d; native and WASM):
   1. Compound wedge / difference-weight masks. `av1_blend_mask` + `Av1Mask::weight` cost 165M Ir on libaom 720p,
      against under 10M for dav1d's `w_mask` / `blend`.
   2. The warp byte-pair kernel on NEON and SIMD128. AVX2 landed in 68dda286; the others still use the generic
      lane kernel.
   3. Loop restoration as a region-level Wiener with dav1d's fused h/v rows: about 70M of call overhead.
   4. Motion-field projection and the remaining `predict_inter` / `inter_modes` overhead. `inter_modes` was
      7.5 % on the Jetson.
2. **AV1 filter pipelining per superblock row.** Build the deblocking runs per band in the first place, and run
   deblock → CDEF → LR right behind the tile decode, as dav1d does. This needs the tile loop. The band split alone
   did not pay (see above).
3. **Astra's wide deblock kernels (HEVC / AV1).** The 16-line runs are landed for AV1. For HEVC, the shelved
   paired-origin kernel and the `EdgeRun` driver patch are ready to re-time once a kernel shape gains in WASM.
   On Novatek the luma kernel is now larger than its driver.
4. **VP9, in the order of the vp9-dec-speed2 handoff above:**
   1. Token setup (the parked `vp9-dec-speed3` branch).
   2. Inter-prediction setup (~90M over libvpx).
   3. Loop-filter bit masks, as in libvpx's `build_masks`.
   4. Intra prediction in place.
   **2026-11-13: vp9-dec-parity owns the VP9 decoder and its nc-dsp decode kernels.** Done so far:
   - loop-filter bit masks (libvpx `build_masks`);
   - scaled prediction on the SIMD rows (`vp9_mc_scaled.rs`);
   - a fused 4x4 inverse;
   - inter setup.

   Status and the remaining gap are in `docs/handoff/vp9.md`, "Decoder speed against vpxdec".
5. **HEVC remaining vs FFmpeg on x265 B** (0.92–0.94):
   - per-piece block-info loads and the strength derivation;
   - `prediction_unit` / MC placement (one `Dsp::predict` per plane per piece);
   - SAO's band copy.
6. **SIMD128 parity.** WASM is 1.2–2.1x native now, against 1.4x before the native AVX2 gains. The largest
   ratios are on H.264 1080p (2.0–2.1) and VP9 vpxenc (2.05). Candidates:
   - VP9 / H.264 MC at SIMD128 width;
   - the display hand-off (already WebGL on the GPU path).
7. **VVC / AV2.** Both are already well ahead of their references. VVC deblocking control (0.35G) could move to the
   shared `EdgeRun` API. AV2 needs per-TU coefficient zeroing sized to the eob, and deblock / CDEF in row bands.

**Tools to reuse:**
- `~/nanocodec-data/work/dec-winddown/xdec.py`: x86, interleaved native + reference + WASM decode per stream
  list.
- `table.py`: the tables from that data.
- `~/speed-audit/jdec2.py` on the Jetson: the same for the board, with its source in `~/speed-audit/src`.
- `work/hevc-wasm-speed/scripts/` (framehash, identity, ntime, wtime, ir).
- `work/hevc-dec3/scripts/wir.sh`: deterministic WASM instruction counts.
- `tools/dev/jperf.py`: Jetson instruction and cycle counters.
- `tools/web/bench.py`: the six codecs with single-threaded references. AV2 now uses the pinned avmdec anchor.


Worktree `~/nanocodec-data/worktrees/wasm-perf`, targets `~/nanocodec-data/targets/wasm-perf*`,
evidence `~/nanocodec-data/work/wasm-perf/` (bench JSON/markdown, node CPU profiles under
`prof/`, `identity.py` decoded-output check, `ab.py` interleaved A/B of two modules).

## Benchmark tool

```sh
tools/web/build.sh                       # web/pkg (SIMD128) + web/pkg/relaxed (SIMD128 + relaxed SIMD)
PKG_DIR=/some/dir tools/web/build.sh     # same, elsewhere (A/B without touching web/pkg)
python3 tools/web/bench.py --bin <native release dir> --stream-bin <frozen encoder dir> \
    --pkg <pkg dir> [--codecs h264,...] [--res 720p,360p] [--skip-encode] [--repeat 5] [--json out]
node tools/web/bench-runner.mjs decode --pkg DIR --codec C --stream FILE [--repeat N] [--hash]
```

Published table (2026-11-10, [docs/results/wasm-speed.md](../results/wasm-speed.md)): `bench.py
--modules simd128,relaxed --targets 720p=600,360p=300 --presets default,fast --encode-res 720p|360p --rounds 3
--cpu 15 --csv` (interleaved rounds, both modules hash-checked, every timed process pinned to one core). Re-run it
the same way to refresh the README's browser table.

- Reference decoders: every decode row also times the codec's single-threaded reference decoder
  (`REFERENCE_DECODERS`: FFmpeg's own H.264/HEVC/VP9/VVC decoders with `-threads 1`, dav1d
  `--threads 1` for AV1, none for AV2) on the same core; the table's `Native/reference` column is
  our native decode time over it (goal: at or under 1.0x).
- Streams: our CBR encodes (peak 2x, 1 s buffer, default key interval) of crowd_mot17_09,
  pan_jaad_0117, static_chirla_s000c3; 720p at 300/1200 kbps, 360p at 150/300 kbps (360p
  stays within 50 % of its sources' bitrate), 150 frames. Cached under
  `work/wasm-bench/<encoder sha>` (or `--work`). Use a frozen `--stream-bin`
  (`work/wasm-perf/bin-base` = dd790b17) so A/B runs decode the same bytes.
- WASM decode = the demo worker's cost per frame: `BrowserDecoder.decode` plus the display
  hand-off (`rgba_frame` + copy into a reused buffer), split into decode and display columns.
  Every stream's WASM I420 output is hashed against the native decoder (`bit_exact`).
- Native = `nanocodec decode` wall time to /dev/null (includes process start; at 360p this
  matters). WASM/native compares WASM decode-only time with native.
- Encode: WASM `BrowserEncoder.encode` (RGBA to I420 + encode) at the demo's settings
  (640x360, 15 fps, 300 kbps CBR, 600 peak, 1 s buffer, 30 s keys, Default) vs the CLI.
- Timing is single-threaded wall time, best of `--repeat`. The host ran at load 20-40
  throughout, so absolute fps are pessimistic and noisy; compare ratios and interleaved A/Bs.
- Headless Chromium 148 (Playwright, as `web/tests/browser-product-smoke.py`) confirms the
  node numbers: the page's own decode metric for the default sample clip at 360p (H.264 /
  AV1 views, decode plus display) went from 6.3 / 8.8 ms per frame (dd790b17) to
  3.1 / 5.8 ms (relaxed build). No separate browser timing harness was built.

## Results

Baseline (dd790b17) vs landed (04ac9c3e), WASM demo-path decode fps (decode + RGBA hand-off),
best of 5, same streams, load ~40:

| Codec | Res | kbps | before | after | speed-up | after, decode only | native before | native after |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| H.264 | 720p | 300 | 62 | 173 | 2.80x | 289 | 308 | 603 |
| H.264 | 720p | 1200 | 54 | 132 | 2.43x | 192 | 187 | 291 |
| H.264 | 360p | 150 | 325 | 869 | 2.67x | 1246 | 1503 | 1941 |
| H.264 | 360p | 300 | 282 | 573 | 2.03x | 799 | 1265 | 1382 |
| HEVC | 720p | 300 | 60 | 107 | 1.78x | 149 | 217 | 254 |
| HEVC | 720p | 1200 | 48 | 81 | 1.70x | 99 | 133 | 157 |
| HEVC | 360p | 150 | 214 | 519 | 2.43x | 646 | 935 | 1082 |
| HEVC | 360p | 300 | 181 | 422 | 2.33x | 491 | 736 | 876 |
| AV1 | 720p | 300 | 46 | 91 | 1.96x | 117 | 184 | 197 |
| AV1 | 720p | 1200 | 36 | 66 | 1.84x | 78 | 111 | 141 |
| AV1 | 360p | 150 | 183 | 413 | 2.26x | 496 | 795 | 921 |
| AV1 | 360p | 300 | 158 | 328 | 2.07x | 390 | 639 | 889 |
| VP9 | 720p | 300 | 46 | 105 | 2.28x | 135 | 210 | 232 |
| VP9 | 720p | 1200 | 41 | 80 | 1.94x | 99 | 141 | 161 |
| VP9 | 360p | 150 | 229 | 521 | 2.28x | 639 | 1106 | 1279 |
| VP9 | 360p | 300 | 219 | 444 | 2.03x | 529 | 1073 | 1046 |
| AV2 | 720p | 300 | 47 | 65 | 1.38x | 86 | 165 | 166 |
| AV2 | 720p | 1200 | 38 | 50 | 1.29x | 63 | 110 | 99 |
| AV2 | 360p | 150 | 182 | 304 | 1.67x | 373 | 645 | 633 |
| AV2 | 360p | 300 | 157 | 230 | 1.47x | 274 | 550 | 515 |

WASM decode alone now runs at 1.5-2.3x native time (was 3-5x for the demo path).
The display hand-off still costs ~2.2-2.6 ms per 720p frame (0.35-0.5 ms at 360p);
see "Next".

WASM encode at the demo settings (640x360, 15 fps, 300 kbps CBR; best of 3, three clips,
load 27-31; native fps of one binary varied by up to 35 % between runs, so treat as
indicative). "After" is the relaxed module at c0e6b84a, which also includes upstream
encoder changes (notably HEVC):

| Codec | WASM fps before | WASM fps after | WASM/native time after |
|---|---:|---:|---:|
| H.264 | 119 | 135 | 2.4x |
| HEVC | 75 | 98 | 1.7x |
| AV1 | 53 | 65 | 1.8x |
| VP9 | 64 | 73 | 2.2x |
| AV2 | 47 | 51 | 2.1x |

Encode-side changes of this work: SIMD128 RGBA->I420 input conversion (was ~14 % of WASM
H.264 encode in a node profile) and the relaxed module; the encoders themselves are
untouched.

## What the profiles showed (node --cpu-prof, 720p, before)

1. Frame hand-off: 40-58 % of demo decode time. Scalar I420->RGBA with bounds checks in
   `BrowserDecoder::decode` (25-32 %) and wasm-bindgen's `.slice()` of the returned RGBA
   `Vec` into a fresh ArrayBuffer (20-26 %: allocation + zeroing + GC of 3.7 MB/frame; a
   `.set` into a reused buffer is ~50x cheaper).
2. Per-block zeroing in the decoders (visible natively too, callgrind): AV1 zeroed two
   4 KiB arrays per transform block (memset 45 % of native instructions), H.264 built a
   zeroed 2.6 KB `Residual` per macroblock and returned it by value (memset+memcpy 53 %),
   HEVC allocated four `Vec`s per transform block, VP9 zeroed a 1 KiB token cache per block
   and cloned the reconstruction into every refreshed slot (8 on a key frame).
3. Per-frame picture allocation (`Picture::new` zeroed, output clones): ~6-8 % in WASM.
   Not fixed yet.
4. Kernels: every NEON/AVX2 kernel table on the decode paths has a SIMD128 entry; no
   decode kernel falls back to scalar on wasm32. The heaviest remaining WASM kernels are AV1
   deblock (`av1_edge` 13 % after the fixes), VP9 loop filter, MC, CDEF, which run the
   same generic lane code as AVX2/NEON.

## Landed (variance-integration)

| Commit | Change | Effect |
|---|---|---|
| 6eb13276 | nc-dsp `i420_to_rgba` (scalar + SIMD128, checkasm `check_display`) | display conversion ~10x faster |
| 4799e707 | nc-web `rgba_frame` + recycled ArrayBuffers in worker/page | no per-frame frame-sized allocations |
| 106c3869 | nc-av1 decoder coefficient scratch | native 10.78G -> 6.39G Ir (-41 %) |
| 1fcde77f | nc-h264 decoder reuses one `Residual` | native 5.63G -> 3.08G Ir (-45 %) |
| efc4a26d | nc-hevc decoder block scratch, uncoded inter early exit | native 6.38G -> 5.03G Ir (-21 %) |
| 8aaaaa76 | nc-vp9 Rc reference slots, reused token cache | native 5.65G -> 5.02G Ir (-11 %) |
| 04ac9c3e | tools/web bench.py + bench-runner.mjs, build.sh `PKG_DIR` | |
| 23d0ae63 | relaxed-SIMD second module (web/pkg/relaxed), worker feature detection | decode -3 to -14 % |
| c0e6b84a | nc-dsp `rgba_to_i420` (scalar + SIMD128), browser encoder input | exact; encode input ~10x faster |

Native instruction counts: callgrind, crowd 720p 1200 kbps, 150 frames. All decoder
changes are exact: identical decoded output on all 60 bench streams vs the baseline, crate
tests, and `syntax_stress.py --quick` (256/256 streams match every decoder).

## Relaxed SIMD (second module)

`tools/web/build.sh` builds `web/pkg/` (SIMD128) and `web/pkg/relaxed/`
(`+simd128,+relaxed-simd`); each demo worker (`web/encode-worker.js`, `web/decode-worker.js`) loads the relaxed one when
`WebAssembly.validate` accepts a one-instruction relaxed-swizzle probe (Chromium
148 and node 22 do). Only `crates/nc-dsp/src/simd/simd128.rs` differs between the
builds (module `relaxed`): lane selects use `relaxed_laneselect` (exact: every mask is
a whole-lane compare result of the same width, so top-bit and full-bit selection
agree) and `mul_q15_round` uses `relaxed_q15mulr` (exact: the lane contract already
excludes `i16::MIN * i16::MIN`). These reach the generic H.264/HEVC/AV2 deblocking,
CDEF and transform lane code. checkasm runs for both builds under node (`check.sh`).

Interleaved A/B at 720p (30 streams, best of 3 rounds, decode-only ms/frame, relaxed vs
plain): H.264 -13.7 %, AV2 -5.5 %, AV1 -3.7 %, VP9 -2.5 %, HEVC +2.0 % (noise; load ~35).
Relaxed decode equals native on all 60 streams.

Candidates considered and not used: `relaxed_swizzle` (our swizzles rely on
out-of-range indices giving zero), `relaxed_dot_i8x16_i7x16` (MC taps exceed the i7
range and pixels are unsigned), `relaxed_madd` (floating point only).

## Kernel round 2 (2026-11-09 afternoon)

| Commit | Change | Effect |
|---|---|---|
| 51afb6e3 | SIMD128 HEVC 8/16/32 inverses on 16-bit coefficient pairs (`codec_txfm/simd128_inverse.rs`, `i32x4.dot_i16x8_s`; range proof in the module docs). The generic zero-skipping inverses stay in `generic.rs`, compiled for AVX2/NEON only. | 32x32 4.5-6.8 -> 2.4 us, 16x16 0.75 -> 0.41 us (node) |
| 9307dcc3 | nc-web hands every replaced frame back (`recycle`) to H.264, HEVC, AV1 and VP9 | with 51afb6e3: HEVC WASM -4 % (720p A/B) |
| d7459df8 | I420 to RGBA channels from `dot_i16x8_s` pairs | 720p frame 0.67 -> 0.57-0.62 ms |
| b0044dfd | SIMD128 8x8 byte transpose from standard unpacks (VP9/AV1 vertical loop-filter edges) | av1_deblock*_v 91-97 -> 38-43 ns; WASM decode AV1 -11.5 %, VP9 -16 % |
| a79a299d | nc-av1 loop filter lists transforms once per subsampling | `loopfilter::apply` 376M -> 269M Ir (native AV1 decode -1.6 %) |

Tried and dropped (slower under V8, kept out): fully unrolled bucketed HEVC inverse
(0.7x scalar at 32x32: 256 live terms spill), and CDEF `find_dir` lane shifts as constant
`i16x8.shuffle` against zero (74 -> 127-223 ns: V8 lowers them to pshufb pairs; the
run-time swizzle from a pattern table is cheaper). The SIMD128 CDEF filter is the same
packed-byte design as AVX2 at half the width (116 vs 45 ns per 8x8), with no obvious gap.

Profiles at 720p after these (decode-only ms/frame): H.264 4.2, HEVC 4.4, AV1 6.0.
Largest remaining: display (RGBA conversion plus the JS copy, ~2 ms per frame, the
WebGL question), HEVC `SegmentDecoder::block` (CABAC residual parsing, decoder code)
and HEVC luma deblocking (native 10 % of HEVC decode in the kernel: one 8-line edge per
call on 16-bit lanes; a packed-byte 16-line version like `lpf_bytes` is the candidate).

## HEVC residual parsing (2026-11-09 evening)

| Commit | Change | Effect |
|---|---|---|
| 65026668 | `sig_coeff_flag` contexts from a compile-time table (`SIG_TABLE`, built from the now-const `sig_ctx_inc`); last position via the inverse scan (`Scan::index_of`) instead of a linear search | native 4.410G -> 4.337G Ir (-1.6 %); WASM within noise |
| 9662b153 | branchless CABAC `DecodeDecision` (outcome selects by mask, renorm shift from leading zeros, one two-row state table) | WASM decode-only -1.5 % (720p), -3.5 % (360p); native +1.7 % Ir, wall neutral within noise; Jetson not measured |

Both exact: HEVC conformance 136/136 against HM, identical output on the bench streams,
identical HEVC encoder output. A split WASM profile of the old `SegmentDecoder::block`
(14 %): `residual::read` 3.5 %, intra prediction 2.7 %, CABAC `bin` 2.1 %,
`sub_block_levels` 1.9 %, the residual add loop 1.5 %, last position 1.3 %. HEVC output
also copies every frame into a recycled buffer (`Frame::output` + `copy_from` ~6 %): a
`decode_ref`-style borrowed output (as AV2) would remove it.

HEVC luma deblocking: replacing the scalar per-segment decisions with lane masks
(segment-broadcast shuffles) was slower on both ISAs (checkasm bench: AVX2 44-49 -> 66-75 ns,
SIMD128 55-60 -> 65-77 ns per 8-line edge), so the decisions are not the cost; the
16-line packed-byte rewrite (byte loads and transposes of 16 lines, i16 filter arithmetic
in two halves, decoder handing over 16-line runs) remains to be done.

## Borrowed output frames and Jetson CABAC timing (2026-11-09, wasm-perf2)

| Commit | Change | Effect |
|---|---|---|
| a5248940 | `decode_shown()` / `shown()` in the HEVC, H.264 and VP9 decoders (`nc_common::ShownPicture`: cropped plane views of the decoder's own picture, valid until the next decode); nc-web shows, converts, dumps and scores from the views | WASM decode-only, interleaved A/B best of 5 (load ~15): 720p H.264 -13.4 %, HEVC -9.2 %, VP9 -6.5 %; 360p -1.1 to -1.5 % |

- HEVC shows the DPB picture by id (every picture stays in the DPB at least until the
  next picture's RPS); H.264 now shares every decoded picture through its pool
  (non-reference ones too), so the shown `Arc` keeps it alive and the pool reuses it once
  released; VP9 holds the shown `Arc<StoredFrame>` and releases it at the next decode.
  The owned `decode()` is built on the same path (one copy), so the CLI and conformance
  runners are unchanged in behaviour. AV1 and AV2 still go through nc-web's own `last`
  (AV1 owned + recycle, AV2 `decode_ref` + copy): both could get `shown()` the same way.
- Exact: all 60 bench streams identical (WASM vs native both ways), shown-vs-decoded tests
  with cropping in each codec, conformance HEVC 136/136, H.264 65/65, VP9 303/303,
  Chromium product smoke passes.
- **9662b153 (branchless CABAC bin) on the Jetson:** HEVC decode CPU of the 12 bench
  streams, core 3 under `jetson-timed.sh`, 25 interleaved rounds: -1.5 % (best) / -1.6 %
  (median), every stream faster (-0.7 to -2.8 %). Kept: faster on the Jetson and in WASM,
  neutral on x86 wall time. Evidence `work/wasm-perf2/jetson-cabac-ab.txt`.

## 16-line HEVC luma deblocking: tried, not landed (2026-11-09, wasm-perf2)

Built as planned except the byte-transpose loads: `Dsp::hevc_deblock_luma_edge16` (one
`hevc_luma` kernel per ISA taking 8 or 16 lines, `HevcEdge::lines`; the 16-line call runs
two 8-line passes with full vectors; scalar reference = two 8-line calls in checkasm), the
kernel's loads/stores through pointers instead of per-sample slice checks, and the decoder
pairing adjacent 8-line pieces of an edge with equal `β` and no exempt side
(`LumaPiece` / `filter_pieces`, empty positions skipped inline in the loops). Exact:
conformance 136/136, checkasm AVX2/NEON/SIMD128/relaxed, the 12 bench streams identical.
Kept on the local branch `wasm-perf2` (commit "wip deblock16 v2") for reference.

| Platform | Result |
|---|---|
| x86 (callgrind) | crowd 720p 1200k 4.410G -> 4.271G Ir (-3.1 %), static 360p 150k -2.0 %; the AVX2 kernel was 555 Ir per 8-line call, ~160 of them slice checks |
| Jetson (time, 12 streams, core 3, interleaved) | +1.35 % (first version), +1.4 % with the kernel change alone (no pairing), +1.5 % with 64-byte function/loop alignment on both (so not layout); v2 (constant-line passes) +0.9 % |
| WASM (ab.py, 720p / 360p) | +0.2 % / -0.3 %: neutral |
| NEON checkasm (Jetson) | 8-line luma h 111 -> 116 ns, v 135 -> 152 ns (v2: 114 / 136); chroma 79 -> 70, 91 -> 80 ns; 16-line 189 / 238 ns (v2: 199 / 224) vs 2 x 111 / 2 x 135, yet whole decode is slower |
| SIMD128 checkasm (node) | 8-line h 56 -> 50, v 91 -> 76 ns; 16-line no better than two 8-line calls (noise ~15 %) |

Why it does not win:
- On A78 the pointer form is slower: without the bounds checks LLVM keeps every row
  address of the load live until the store (CSE), and the NEON kernel spills them
  (85 `ldur` + 69 `ldr` vs 33 `ldr` before). The x86 instruction win does not carry over.
- In WASM the engine's own bounds handling makes the slice checks nearly free, and the
  kernel is decision/shuffle bound: H.264's fully vectorised 16-line luma runs 36 / 65 ns
  (h / v) against HEVC's 56 / 91 ns for 8 lines. The scalar per-segment decisions with
  their array round trips (`Decisions`: five 8-lane arrays filled by slices, reloaded as
  vectors) are the likely cost; pairing only halves call overhead, which is small there.

What would: per-lane decisions without memory round trips (segment sums by two
`shuffle_bytes` broadcasts of lanes 0 and 3, compares as masks, as H.264's `generic`),
re-measured with pointer loads that keep addresses short-lived (e.g. a running row
pointer recomputed after the filter); then the 16-line pairing on top. Measure on the
Jetson first: x86 instruction counts misled here.

## AV1 / AV2 at head (2026-11-09 evening, wasm-perf2)

| Commit | Change | Effect |
|---|---|---|
| 532d6e21 | `decode_shown()` / `shown()` for AV1 (holds the shown `Rc<SavedFrame>`, upscaled size) and AV2 (current picture through the conformance window); nc-web shows every codec in place and keeps no picture | WASM decode-only A/B: AV1 720p -3.4 %, 360p -0.8 %; AV2 720p -2.9 %, 360p -1.0 %; exact (24 streams both ways) |

Node profiles at head (crowd 720p 1200k, relaxed module, demo path incl. display):

- AV1 (5.0 ms/frame decode): RGBA display 10 %, `av1_edge` deblock 7.6 %, CDEF 8x8 6.8 %
  (+4x4 3.1 %, `find_dir` 4.4 %), `txfm::simd128::inverse_16` 5.5 % (+`inverse_8` 1.4 %),
  coefficient `Levels::read` 5.2 %, MC w16/w8 8.9 %, symbol decoding 6.8 %.
- AV2 (6.7 ms/frame): deblocking ~20 % (`av2_chunk_ramps` 6.1 %, `av2_decide` 5.7 %,
  `Dsp::av2_deblock_line` 3.5 %, `filter_picture` 4.9 %), CDEF ~12 %, AV2 inverses 6.5 %.
  `tile_decoder::decode` builds a zeroed `Picture`, `BlockState`, a `Dsp` and five scratch
  vectors per frame (AV2 agent's code; small in the profile, worth a decoder-owned scratch).
- SIMD128 vs AVX2 kernel gaps (checkasm, loaded host, indicative): AV1 inverses 2.6-4x
  (16x16 397 vs 150 ns, 8x8 129 vs 32), CDEF primary-only 8x8 4.6x, `find_dir` 3.6x,
  AV2 inverse DCT 32x32 5.5x / 16x16 4.8x.

| e9992b20 | Guarded 16-bit AV1 inverse DCTs written once (`txfm/narrow_inverse.rs`, trait `NarrowLanes`) with NEON and SIMD128 lanes; SIMD128 rotations by `i32x4.dot_i16x8_s` on interleaved pairs, single/equal weights by the rounding Q15 multiply; SIMD128 table uses it for 16x16..64x64 and the sparse forms | WASM AV1 decode-only 720p -3.9 %, 360p -2.8 %; kernels 16x16 397 -> 263 ns, 32x32 3306 -> 1626, 64 low8 14831 -> 2201; Jetson AV1 decode unchanged (-0.04 %); exact (checkasm all ISAs, 60 streams) |

Next:
- AV1 4x4/8x8 and the non-DCT 1-D types still run the 4-lane i32 generic (8x8 DCT 94 ns vs
  AVX2 32); the narrow guard would need its own `range_probe` bound for idct8/adst.
- AV2: deblocking ~20 % of WASM decode (`av2_decide`, `av2_chunk_ramps`, the
  `av2_deblock_line` glue, `filter_picture`), then its inverses (32x32 5.5x / 16x16 4.8x
  slower than AVX2; the same narrow treatment if AV2's ranges allow) and the per-frame
  allocations in `tile_decoder::decode` (AV2 agent's code).
- CDEF on SIMD128: done for AV1's interior 8-bit kernel and `find_dir` (6d78dad4, see
  wasm-perf3 below); the 16-bit edge kernel (blocks near the frame border) is untouched.

## WebGL display (2026-11-09, webgl)

`web/renderer.js`: with a hardware GPU each view uploads the decoder's packed I420
(`BrowserDecoder.i420_frame`, rows without padding, 1.4 MB per 720p frame instead of 3.7 MB
RGBA) as three one-channel textures (R8 on WebGL2, LUMINANCE on WebGL1) and converts in a
fragment shader with nc-dsp's BT.601 integer arithmetic in highp floats: **bit-identical**
to the CPU path (every frame of 24 streams read back, WebGL2 and WebGL1: max difference 0).
Fallbacks: WebGL2 -> WebGL1 -> CPU (`rgba_frame` + `putImageData`). The automatic choice
uses `failIfMajorPerformanceCaveat`, so software GL (SwiftShader, llvmpipe) takes the CPU
path: SwiftShader GL was ~1.4x slower than the CPU path per 720p frame. A context lost for
more than 3 s (a restore normally follows within ~1 s) or a failed GL set-up moves that view
to the CPU path on a fresh canvas; the worker follows because each frame request names the
format. `?display=webgl2|webgl|cpu` overrides. The magnifier reads the canvas
(`preserveDrawingBuffer`) and now listens on the viewport, which outlives a replaced canvas;
"hold original" uploads the original as an RGBA texture.

Benchmark: `tools/web/display-bench.py` (headless Chromium 148, page + worker as the demo,
renderers interleaved per stream and round, best of 3, ANGLE/Vulkan on the RTX 5090 via
`--gpu vulkan`; load 12-16, so absolute numbers are noisy). Median over 3 clips of
end-to-end ms per frame (decode + hand-off + transfer + draw):

| Codec | Res | CPU path | WebGL2 (async) | change | WebGL2 (synced) | WebGL1 (synced) |
|---|---|---:|---:|---:|---:|---:|
| H.264 | 720p | 5.16 | 3.47 | -33 % | 4.06 (cpu 5.51) | 3.41 |
| HEVC | 720p | 6.74 | 4.55 | -32 % | 6.25 (cpu 6.91) | 5.50 |
| AV1 | 720p | 7.89 | 5.89 | -25 % | 7.06 (cpu 8.41) | 7.48 |
| VP9 | 720p | 6.17 | 4.54 | -26 % | 6.44 (cpu 7.24) | 6.24 |
| H.264 | 360p | 1.01 | 0.71 | -30 % | 0.98 (cpu 0.98) | 1.14 |
| HEVC | 360p | 1.40 | 1.07 | -24 % | 1.32 (cpu 1.25) | 1.33 |
| AV1 | 360p | 1.85 | 1.63 | -12 % | 1.82 (cpu 1.81) | 1.78 |
| VP9 | 360p | 1.51 | 1.16 | -23 % | 1.50 (cpu 1.42) | 1.54 |

"Async" is what the page pays (the GPU's work overlaps the next decode); "synced" adds a
one-pixel read-back per frame that waits for the draw, a ~0.3 ms round trip that hides the
gain at 360p. The hand-off in the worker drops from 1.1-1.5 to 0.15-0.3 ms at 720p and from
0.25-0.3 to 0.03 ms at 360p; the page's draw call from 0.3-0.7 to 0.15-0.25 ms at 720p.
Evidence: `work/webgl/vulkan-{synced,async}.{txt,json}`.

## AV2 decoder (2026-11-09 night, wasm-perf2)

| Commit | Change | Effect |
|---|---|---|
| 69a84cb8 | AV2 decoder `Workspace` (tile_decoder): recycled reconstructions, one `Dsp` and `CdefSource` across pictures; coefficient-free transforms store the prediction (no zero residual add) | Jetson AV2 decode -4.1 %; WASM 720p -2.6 %, 360p -1.6 %; x86 -2.5 % Ir; exact (poisoned-picture check, encoder streams unchanged) |
| c97fb683 | `deblock::edges`: runs without a q-side transform edge skip the p-side lookup; lines without a filtered segment skip `Dsp::av2_deblock_line` (shared with the encoder) | Jetson -0.65 %; WASM 720p -1.9 %; x86 -2.2 % Ir |

Deblocking after these (x86 callgrind, crowd 720p 1200k, 8.73G Ir): `av2_chunk_ramps` ~660M,
`av2_decide` ~590M, the `av2_deblock_line` glue ~400M, `filter_picture`'s run walk ~450M.

| 694fabad | Chunk ramps on 16-bit lanes: `Av2ChunkRamps` carries clamped i16 steps; each offset is one `mul_q15_round(step, 16 · weight · max(w − i, 0))` (exact: |step| <= 4080, weight · w <= 120); I16x8 on NEON/SIMD128, I16x16 for AVX2 horizontal edges | Jetson AV2 decode -2.94 %; x86 -0.6 % Ir; WASM neutral (720p +0.5 %, 360p -0.9 %, load ~10); exact, encoder streams unchanged |

Open: see "CDEF, ramps and decisions" below (the three open items there were answered).

## CDEF, ramps and decisions (2026-11-09 evening, wasm-perf3)

Worktree `~/nanocodec-data/worktrees/wasm-perf3`, evidence `~/nanocodec-data/work/wasm-perf3/`
(`wbench.sh` / `wbench2.sh`: SIMD128 + relaxed checkasm bench rows; `ab.py`, `identity.py`;
`pkg.sh` builds a module pair from a worktree; V8 machine code: `node --print-wasm-code
--no-liftoff --no-wasm-lazy-compilation tools/web/bench-runner.mjs ...`, release node 22 has
the disassembler; `perf` is not permitted on the PC or the Jetson). Jetson copies under
`~/nanocodec-tools/src/{wasm-perf3,wp3-base,wp3-pre,wp3-head}`, decode A/B script
`~/nanocodec-data/work/wasm-perf3/jab.py` with the 12 AV2 bench streams in `streams/`.

| Commit | Change | Effect |
|---|---|---|
| 6d78dad4 | SIMD128 CDEF: the interior filter's byte shift (`u8x16_shr`, which V8 widens, shifts and narrows) is a 16-bit shift plus byte mask (as AVX2); the direction search's lane shifts are `I16x8Shuffles::lanes_up` / `lanes_down`, constant `i8x16.shuffle`s of consecutive indices against zero on SIMD128 (one `palignr` / `ext`), the old pattern tables elsewhere (AVX2/NEON code unchanged) | `find_dir` 71 -> 52 ns, interior 8x8 120 -> 89-103 ns (primary-only 55 -> 43-50), 4x4 43 -> 37; WASM AV1 decode-only A/B (relaxed): 720p -1.4 %, 360p -3.1 %; exact (checkasm all ISAs incl. NEON, 12 AV1 streams vs native) |
| (with this note) | nc-checkasm `av2_deblock_line_{h,v}` / `av2_deblock_rough_{h,v}`: one whole AV2 edge line (batched decision + chunk ramps) per call, smooth (widest ramps) and rough (all segments leave at the first test) | first benchmark of the AV2 deblocking kernels |

The CDEF gap to AVX2 is now about the vector-width ratio (SIMD128 interior 8x8 ~90-100 ns vs
AVX2 47, which holds four rows per vector); `find_dir` 52 vs 22 ns. Tried and dropped: relaxed
`i16x8.relaxed_dot_i8x16_i7x16_s` for the tap accumulation (paired distances as AVX2's
`maddubs`): exact, but no faster than `extmul` under V8 (the interleaving shuffles cost what the
multiplies save).

**Why the 16-bit AV2 ramps (694fabad) looked neutral in WASM.** They are not. The new line
benchmark, 694fabad's parent vs 694fabad (best of 5 under load 20-30, ns per line):

| | NEON (Jetson core 3) | SIMD128 plain | SIMD128 relaxed |
|---|---|---|---|
| smooth h | 858 -> 641 (-25 %) | 442 -> 380 (-14 %) | 425 -> 338 (-21 %) |
| smooth v | 926 -> 670 (-28 %) | 441 -> 385 (-13 %) | 454 -> 364 (-20 %) |

and an interleaved WASM AV2 720p decode A/B (5 rounds, load ~11): relaxed module -2.2 %, plain
+0.3 %. The browser loads the relaxed module, so the ramps did pay in WASM; the earlier
"neutral" A/B was within noise. The plain module gains less because `i16x8.q15mulr_sat_s`
needs a saturation fix-up on x86 under V8 (`pmulhrsw` plus compare and xor; the relaxed form
is one `pmulhrsw`); the byte loads/stores (`v128.load8x8_u`, `narrow` + `store64_lane`) lower
to single instructions and were not the issue. So 16-bit lane work does pay in WASM, best
where it ends in `mul_q15_round` on the relaxed build.

**16-bit AV2 decision kernel: tried, not landed** (branch `wasm-perf3-av2-decide16`: commit
2fd6de59 "v1", ea61ef4d "v2"). One `I16x8` for all eight segments on every ISA (AVX2 too), a
new `I16x8Masks` trait (`or`, `and_not`, `any_set`, `load_u8_deinterleave4`: NEON `vld4`,
SIMD128/SSE shift-mask-narrow), vertical samples by eight row loads and the HEVC 8x8
transpose, thresholds capped (q <= 727, side <= 4095, AV2 gives <= 120 / 52; larger go to the
per-segment path), the now-unused `I32Lanes::{and, and_not, load_u8_quads}` removed. Exact
(checkasm AVX2/NEON/SIMD128/relaxed). Results:

| | v1 (lines in arrays) | v2 (lines by value) |
|---|---|---|
| NEON line h / v / rough h / rough v | 641 / 626 / 375 / 443 ns (base 641 / 670 / 370 / 466) | 697 / 745 / 467 / 515 (spills) |
| SIMD128 (plain / relaxed) | 372-394 / 368-379 / 247 / 275-289 (base 338-380 / 364-385 / 225 / 266-277) | about v1 |
| Jetson AV2 decode, 12 streams x 7 rounds | -0.12 % (neutral) | not run |
| x86 callgrind crowd 720p 1200k | `av2_decide` 567M -> 535M Ir, but `filter_picture` (with the inlined `av2_deblock_line` glue) +70M: total +0.02 % | |

Why: the decision's arithmetic is not its cost. Gathering eight segments' first and last lines
into 16-bit lanes (transposes on vertical edges, de-interleaves on horizontal ones) costs about
what the halved cascade saves, and the steps/filters set-up is scalar either way. The same
reason rules out item 4 (the parked vectorised HEVC deblocking decisions, `wasm-perf2-dbk`):
not attempted. The larger target is the glue: x86 `filter_picture` (nc-av2's edge walk with
`Dsp::av2_deblock_line` inlined: chunk set-up, `clamped_steps`, the `Av2ChunkRamps` build) is
864M Ir, more than `av2_decide` (568M) or `av2_chunk_ramps` (674M).

## AV2 deblocking walk and ramps (2026-11-09 night, wasm-perf3)

| Commit | Change | Effect |
|---|---|---|
| de32406b | nc-av2 `deblock::edges`: an `EdgeMap` per plane and direction built block by block (each block marks only its own transform edges; internal edges need no neighbour lookup), then filtered line by line in the same order. `EdgeGrid::record` asserts blocks never overlap; a test checks the map against the per-segment definition on random partitions | Jetson AV2 decode -3.76 %; x86 -1.75 % Ir |
| d7ebb495 | nc-dsp AV2 chunk ramps: Q15 factors and weights from const tables by width (`Q15_RAMP_FACTORS`, `_REVERSED`, `Q15_RAMP_WEIGHTS`) instead of per position | Jetson a further -3.97 %; SIMD128 relaxed edge line v 364 -> 283 ns |

Together: Jetson -7.6 % AV2 decode (12 streams, core 3, 5 interleaved rounds each), WASM
relaxed decode-only 720p -4.2 %, 360p -6.0 % (`ab.py`, 5 rounds), x86 crowd 720p 1200k
8.662G -> 8.256G Ir (-4.7 %). Exact: checkasm AVX2 / NEON (Jetson) / SIMD128 / relaxed,
the 12 AV2 streams identical natively and in both WASM modules, AV2 encoder output
identical (two clips, QP; the deblocking code is shared).

Where AV2 decode time goes on the Jetson (timing probes that skip work, wrong output;
`work/wasm-perf3/jprobe*.sh`, results `jprobe-ab.txt`, `jtab-ab.txt` on the Jetson): all
deblocking was 27.4 % of decode at 05da8cfd, of which the old edge walk 6.6 %. After both
commits the ramps are ~4 % and the decisions plus the `Dsp::av2_deblock_line` glue
(`LaneFilters` set-up, `Av2Segments` / `Av2ChunkRamps` builds, `clamped_steps` per segment,
the steps transpose at the end of `av2_decide::decide`) ~14 %.

Fused decision, tried and not landed: the decision kernel returned `Av2ChunkRamps` itself
(both widths by lane `min` / `select`, steps clamped by lane `max` / `min` against
`q · STEP_CLAMP[width − 1]`), which removed `Av2Decisions`, `clamped_steps` per segment and
the glue loop. Exact (checkasm AVX2, NEON), but Jetson AV2 decode +0.05 % (neutral, 12
streams x 5 rounds) and x86 line bench unchanged, so the glue is not where the 14 % goes:
it is the decision cascade itself (sample gathering, as the 16-bit attempt also found).
Patch kept at `work/wasm-perf3/av2-fused-decide.patch` (cleaner interface if the decision
kernel is reworked later).

16-bit CDEF border kernel (SIMD128 `block8` / `block4`, `generic::filter_any_dir` on I16x8):
not done, low value. It already runs at the vector-width ratio to AVX2 (8x8 100-109 vs 53 ns,
4x4 41-47 vs 35) and serves only blocks near the frame border (AV2 crowd 720p: 10.9k border
`block8` calls against 1.67M interior 8x8/4x4 calls), so it is ~1 % of CDEF time.

## VVC deblocking kernels and AV2 decision timing (2026-11-09 late, wasm-perf3)

| Commit | Change | Effect |
|---|---|---|
| 7a4685f3 | nc-dsp VVC luma decision from per-line `LineTerms` (scalar `decide` shared with the gather kernel); the in-place 8-line kernel (df5c8263, VVC CPU agent) computes the terms on 16-bit lanes instead of extracting each segment's lines byte by byte | x86 VVC decode -3.9 % Ir (crowd 720p 1200k 10.378G -> 9.976G); Jetson VVC decode neutral (-0.02 %, 12 streams x 5 rounds); exact (checkasm AVX2/NEON/SIMD128/relaxed, 12 VVC streams, encoder output) |

- VVC streams for timing: our CBR encodes of the 12 bench clips, `work/wasm-perf3/vvc/`
  (also on the Jetson); `jrunv.sh` is the VVC form of `jrun.sh`.
- VVC deblocking on x86 after this: `filter::apply` 1.78G inclusive (17.8 %), of which the
  luma edge kernel 1.01G and the chroma gather path (copies in `filter.rs` +
  `vvc_deblock_chroma`, i32 lanes, 203M). Next: an in-place chroma entry point (4:2:0, two-line chroma segments, 16-bit lanes as `inplace.rs`), then switch `filter::edge`'s
  chroma call (one hunk; tell the VVC CPU agent, which owns `filter.rs`). Measure on the
  Jetson: the luma decision change was neutral there.
- AV2 deblock NEON line bench on the Jetson at 725d13e6 (core 3, best of 3): smooth h/v 548
  / 569 ns, rough (every segment exits at the first test) 277 / 392 ns per 8 segments. Half
  of a smooth line is the decision's front end (filter set-up, address arithmetic, the
  first test); the A78 assembly of `neon::av2_decide` keeps ~20 row offsets live and
  spills them (2084 lines, 167 branches). Gathering bytes once can only bring vertical
  edges to the horizontal cost (v - h is 21-115 ns), so the next AV2 step is the front end:
  build `LaneFilters` once per chunk (not per lane insert), a running row pointer instead
  of per-position offsets, and no zero-initialised `Lines` arrays.

## VVC in the browser (2026-11-10, web-vvc)

VVC joined the browser build (see [browser-demo.md](browser-demo.md#vvc-2026-11-10-web-vvc)).
Kernel coverage on wasm32: every `Dsp` table nc-vvc uses has a SIMD128 entry (VVC intra
`vvc_intra`, deblocking `vvc_deblock` luma/edge/chroma, ALF `vvc_alf` all six kernels, the
shared HEVC quantise/dequantise/forward/inverse transforms that `vvc_inverse_dct` builds on,
SAO, MC `predict`, SAD/SATD/variance, residual add). Scalar on every ISA (not a WASM gap):
`vvc_forward_dct` (the encoder's rectangular blocks), `vvc_isp_predict` (ISP, Default key
pictures), and the rectangular inverse's square embedding. No SIMD128 work was needed: the
WASM/native time ratios match HEVC's.

`tools/web/bench.py --codecs vvc,hevc --pkg web/pkg/relaxed --repeat 5` (load ~11; native
includes process start; HEVC same run for scale; `work/web-vvc/bench.{txt,json}`), every
stream's WASM output equal to native:

| Codec | Res | kbps | WASM fps (decode + display) | WASM ms/f | Native fps |
|---|---|---:|---:|---:|---:|
| VVC | 720p | 300 | 220 | 4.55 | 250 |
| VVC | 720p | 1200 | 134 | 7.44 | 193 |
| VVC | 360p | 150 | 688 | 1.45 | 990 |
| VVC | 360p | 300 | 525 | 1.91 | 758 |
| HEVC | 720p | 300 | 351 | 2.85 | 700 |
| HEVC | 720p | 1200 | 234 | 4.28 | 419 |
| HEVC | 360p | 150 | 1222 | 0.82 | 2056 |
| HEVC | 360p | 300 | 958 | 1.04 | 1583 |

Encode, single-threaded, relaxed module, Default, CBR (peak 2x, 1 s buffer, 30 s keys, 15 fps),
mean of the three bench clips:

| Codec | Res | kbps | frames | WASM fps | Native fps |
|---|---|---:|---:|---:|---:|
| VVC | 360p | 300 (demo settings, bench.py) | 150 | 102 | 180 |
| VVC | 720p | 300 (`enc720.sh`) | 60 | 25.6 | 46.7 |
| VVC | 720p | 1200 | 60 | 16.8 | 28.9 |
| HEVC | 360p | 300 | 150 | 153 | 256 |
| HEVC | 720p | 300 | 60 | 52.7 | 103.7 |
| HEVC | 720p | 1200 | 60 | 30.3 | 53.2 |

720p per clip (WASM / native fps at 300 kbps): crowd 34.0 / 59.4, pan 33.3 / 61.5, static_chirla
9.5 / 19.3; at 1200: 21.8 / 33.7, 23.1 / 42.3, 5.5 / 10.7. The static clip is slow natively
too (its 60 frames are dominated by the Default key picture: ISP, full RD); that is the
encoder's cost, not WASM's. The node VVC decode profile (crowd 720p) is still to be taken;
the native one is in vvc.md "Decode profile of our streams".

## What V8 emits for SAD (2026-11-10, sad-accum)

Checked with `node --no-liftoff --no-wasm-lazy-compilation --print-wasm-code` (node 22.21
on the 5950X, node 20.20 on the Jetson; both builds include the disassembler) on the
TurboFan code of `pixel::simd128::sad::<16>`, before and after the narrow-accumulator
change (`sad-accum`). V8 does no idiom matching here: no `psadbw` appears anywhere in the
module (0 occurrences in the whole nc-checkasm dump), and `sat(a - b) | sat(b - a)` stays
three instructions (it is not turned into `uabd` on arm64 either). Hot loop per 16-pixel
row, besides two loads and loop control (V8 unrolls it twice):

| | x86-64 (AVX) | arm64 |
|---|---|---|
| `u8x16_sub_sat` x2, `v128_or` | `vpsubusb` x2, `vpor` | `uqsub` x2, `orr` |
| `u16x8_extadd_pairwise_u8x16` | `vpmaddubsw` with a splat(1) memory operand, plus a `movq r10, imm` to address it on every row | `uaddlp` |
| `u32x4_extadd_pairwise_u16x8` (before only) | `vpsrld 16` + `vpblendw` + `vpaddd` | folded with the add into `uadalp` |
| accumulate | `vpaddd` (before), `vpaddw` (after) | `uadalp .4s` (before), `uadalp .8h` (after: extadd + add fused) |
| SIMD ops per row | 8 + 1 address load -> 5 + 1 | 5 -> 4 |

So V8 does fuse "pairwise widen + add" into `uadalp` on arm64, but not on x86, where the
u16 -> u32 widen costs three instructions; keeping u16 accumulators across rows removes
it (SIMD128 module on the 5950X, scratch kernel bench at load ~22, best of 6 interleaved rounds: sad 16x16 24.0 -> 19.3
ns, sad_x4 16x16 59.4 -> 46.8, sad 32x32 55.2 -> 46.3, sad_x4 32x32 164 -> 136, sad 64x64
167 -> 141; the relaxed module gains alike). Other idioms seen:
`i16x8_shuffle` even/odd lane extraction lowers to `vpsrld`/`vpblendw`/`vpackusdw`
sequences (the SATD's pairwise stages), and on arm64 V8 emits an explicit bounds check
(`cmp` + `b.hs`) before every load, which x86 avoids with guard regions. The SIMD128 SATD
now does the last Hadamard stage as a pair maximum summed in u16 (NEON's `umaxp` trick):
the 8x8 tile code went from 410 to 391 instructions (12 `vpaddd` and 24 `vpsrld` /
`vpblendw` -> 1 and 19 / 19, plus 3 `vpmaxuw`); satd 8x8 32.0 -> 27.1 ns, 16x16 93.5 ->
79.7, 64x64 1278 -> 1084. The host was loaded (20-40) throughout; narrow blocks (4- and
8-wide) moved within the noise.

## Encode (2026-11-11, wasm-encode)

Worktree `~/nanocodec-data/worktrees/wasm-encode`, evidence and tools in
`~/nanocodec-data/work/wasm-encode/` (node profiles `prof/`, native callgrind `cg/`):

- `irab.sh A B OUT [codecs] [presets] [WxH]`: **instruction-count A/B of two modules**, the
  measurement to use on this loaded machine. Runs `enc.mjs` under callgrind with
  `node --no-liftoff --single-threaded` (lazy TurboFan only: counts repeat to 0.002 %),
  at 10 and 20 frames, and subtracts the JS set-up slope: encode instructions per frame.
  Four runs at a time, ~10 min for three codecs x two presets.
- `abproc.mjs A B codec W H preset frames yuv passes`: both modules in one node process,
  frames interleaved A/B, so load hits both alike (±2-4 % at load 30; separate processes
  pinned to one core swung ±10 %).
- `enc.mjs` (stream hash, `DUMP=` writes the packets, `--dump-i420` writes the I420 the
  browser encoder sees, for native identity checks), `prof.sh` (`node --cpu-prof`),
  `cmp.py` (WASM sample share vs native callgrind share per function).

Demo settings: 854x480 (the new default) of the Bar · shuffleboard clip's 720p file, 15 fps,
300 kbps CBR, 600 peak, 1 s buffer, 30 s keys.

| Commit | Change | Effect (WASM encode instructions per frame, 480p) |
|---|---|---|
| f787871d | nc-dsp SIMD128 `rgba_to_i420` in one pass (each pixel loaded once; `[R,B]`/`[G,A]` 16-bit lanes by mask and shift, `dot_i16x8_s` weights; was three two-input byte shuffles per channel, twice per row): 480p frame 684 -> 157 us. SIMD128 `nonzero_mask` and AV1 `coefficient_gain` (were scalar on wasm32) | H.264 -8.7 % / -10.7 % (Default / Fast), HEVC -6.0 / -7.0 %, AV1 -2.9 / -5.5 % |
| 7ae43ea7 | nc-encoder `nearest_quantizer` by binary search (block AQ took a software-libm `ln` per quantizer per leaf: ~1 % of WASM AV1, 0.7 % of H.264) | exact; native streams identical, all six codecs |
| 0d306ed5 | SIMD128 staged HEVC forward rows on eight 16-bit lanes (`txfm::simd128_forward`, port of NEON's packed rows; the presets stage 16/32-point rows) | HEVC -1.8 % / -2.2 % |

All exact: checkasm SIMD128 and relaxed under node, browser streams identical before/after;
H.264 and HEVC browser streams equal the native CLI's on the converted I420. AV1 cannot be
compared that way: the CLI signals colour in the sequence header (`StreamSignal`), the browser
encoder does not, so every AV1 stream differs from the first OBU on (before these changes too).

Tried, not landed (patch `k2-h264-16bit-and-pow-memo.patch`): H.264 forward 4x4/8x8 on 16-bit
lanes (NEON's design, `dot_i16x8_s` columns) and a last-offset memo for the `powf` per AQ cell
in `RateController::effective_block_offset`: exact, but +0.05 to +0.3 % instructions.

What the profiles showed (node `--cpu-prof` against native callgrind, after these):
- Many apparent WASM-only costs are artefacts: `Picture::new`/`alloc_zeroed`, GC and module
  instantiation come from the benchmark building encoders per pass; `extend_borders` and the
  plane copies are memory-bound (cold source frames) and callgrind's instruction share hides
  that natively (a hot-cache micro-benchmark: `extend_borders` 20 us WASM vs 13 us native).
- `passArray8ToWasm0` (2-3 %) is the unavoidable copy of the RGBA frame into WASM memory.
- Scalar RD code (trellis, coefficient cost walks, CABAC) has a smaller share in WASM than
  natively: no specific gap. The remaining kernel gaps are roughly the SIMD128/AVX2 width
  ratio (SATD, variance, SAD quads, HEVC 16/32 forwards).
- Largest WASM shares now: H.264 `TrellisQuantizer::quantize` 9 % (Default),
  `h264_forward_quantize_mb` 6-8 %, `sub_pixel_variance_w16` 5-6 %; HEVC `code_residual`
  17 %, `hevc_forward16_bounded` 8 %, `write_transform_node` 5 %; AV1 `CoeffCdfs::cost` 14-21 %.
- Per-function WASM instruction counts were not obtainable: V8 22's `--perf-basic-prof`,
  `--perf-prof` and `--print-wasm-code` addresses do not match the JIT code callgrind sees.

## AV1 encode ratio (2026-11-11, av1-wasm)

Why AV1 (and VP9/AV2) encode looked relatively slower in WASM: a benchmark bug. `bench-runner.mjs` passed
QP 32 as every codec's quantizer, which under rate control seeds the first key frame. On the 0..255
q-index scale of AV1/VP9/AV2 that is a very fine key (720p crowd: 123 KB against the CLI's 62 KB at its
seed 180; the demo also uses 180, `web/codecs.js`), 1-2 s of WASM work for one frame, and the rate
controller's repayment then made the following frames costlier too (WASM 853M against 374M instructions
per P frame). `bench-runner.mjs` now takes the seed from `web/codecs.js`. Same-session bench (720p, relaxed, 2 rounds,
load 22-30), WASM/native encode time before -> after: AV1 Default 2.15 -> 1.75, AV1 Fast 2.39 -> 2.05,
VP9 2.35 -> 1.79, AV2 2.53 -> 2.05; controls H.264 1.89/2.2, HEVC 1.5-1.6/1.86 (Default/Fast).

With matched streams no AV1 function is out of line with native any more (node `--cpu-prof` against
callgrind shares, `work/av1-wasm/prof/w2-*`): `CoeffCdfs::cost` is 1.8-2.7 % of WASM against 5-6 % of
native instructions. The remaining WASM extras are shared by every codec: the RGBA input (wasm-bindgen copy
plus `rgba_to_i420`, 7-9 % of AV1 Fast), memory-bound plane copies (`extend_borders`, `copy_from`,
`CdefSource::fill_from`, 5-6 %), and the SIMD128/AVX2 width gap of MC, SAD grids and variance (no AV1
kernel falls back to scalar in WASM). The symbol cost refill lost its `roundf` (exact table; -1.0 % WASM,
-0.9 % x86 instructions on AV1 Default).

## Next (by value)

- AV2 deblocking decisions: done by av2-cpu6 (115e04c4, see `av2.md` "Exact kernel cuts"):
  one packed-byte kernel per chunk decides and ramps (horizontal rows by `ld4`, vertical
  octets by byte transposes, one footprint check); Jetson AV2 decode -6.7 %, x86 decode
  -10.3 %. WASM decode not re-measured (SIMD128 + relaxed checkasm pass).
- VVC decode (in the browser build since web-vvc): see `vvc.md` "Decode profile of our
  streams". wasm-perf3 owns the nc-dsp `vvc_deblock` kernels' speed after the VVC CPU
  agent lands its in-place 8-line luma kernel (`vvc_deblock/inplace.rs`); the gather
  kernels (`generic.rs`, i32 lanes, scalar 4x16 gather/scatter) were 982M Ir luma + 203M
  chroma of 12.0G on crowd 720p 1200k.
- Decoder picture recycling: reuse evicted reference pictures as the next reconstruction and
  let the caller return the previous output (`Decoder::recycle`), avoiding ~2-3 zeroed
  frame allocations per frame in every decoder (~6-8 % of WASM decode).
- AV2 decode is the slowest (1.3-1.7x gain only): `residual_planes`, deblock
  (`filter_picture`, `av2_chunk_ramps`, `av2_decide`) dominate; hand to the AV2 agent.
- Encode: native callgrind at the demo settings shows memset <= 2.3 % and memcpy <= 3 % in
  every encoder, so per-block zeroing is mostly gone (VP9 `emit_tokens` cache sized to the
  transform: -1.3 %, identical streams). In WASM, `Plane::extend_borders` is 3-4 % of encode
  samples (memory.fill/copy inlined; native ~0.1-0.3 % plus memset/memcpy): analyzer ingest
  43 %, reference pool 21 %, pyramid 21 %, nc-web's source 11 %; the low-level agent is
  shrinking the borders it fills. The RGBA copy into WASM memory (wasm-bindgen
  `passArray8ToWasm0`, 2-3 %) is an unavoidable copy plus a malloc; an input buffer exposed
  by `BrowserEncoder` would save only the malloc. The rest is codec RD code (AV1/VP9
  coefficient cost walks 10-12 % of WASM encode).
- Benchmark noise: the PC never got below load ~25 during this work. Re-run
  `bench.py` (and `ab.py`) on a quiet machine for publishable absolute numbers.

## Decoder kernel coordination (2026-11-12, Astra)

**Landing scope:** `feature/decoder-kernels-ready` carries AV1 packed edges,
line/grid batching, CDEF, checked shared MC, DC/EOB inverse work, and VP9
fused averaging while preserving the independently landed strided-put API.
HEVC prep keeps the integration branch's existing scalar format in this
batch. The complete centered HEVC SIMD fix remains prepared separately on
`feature/decoder-kernels`, pending the HEVC owner's coordinated caller
switch; it is not silently enabled by this landing. Earlier combined-test
counts below include that prepared HEVC work. AV1 timing comparisons are
isolated from newer structural decoder changes.

Worktree `~/nanocodec-data/worktrees/decoder-kernels`, branch
`feature/decoder-kernels`, owns pure `nc-dsp` kernels per
`work/briefs/decoder-kernels-for-astra.md`. AV1/VP9 structural work remains
with `av1-dec-speed`; HEVC/H.264 remains with `hevc-wasm-speed`.

First change: replace AV1's four-line packed-filter scratch copy with direct
four-line loads/stores in AVX2, NEON and SIMD128. Existing
`Dsp::av1_loop_filter_edge` contract stays unchanged, so callers benefit
without any decoder edits.

Proposed next interface for the AV1 mask builder (awaiting coordination):
`Dsp::av1_loop_filter_line(dst, x, y, vertical, segments)` where each
`segments: &[Option<Av1EdgeFilter>]` entry describes four consecutive lines
along one edge; `None` is masked off. One validation/dispatch per line;
merge adjacent identical filters into eight-or-more-line runs, retain
segment order for differing filters. A 128-pixel SB edge uses 32 entries.
The structural agent retains scheduling between parallel edges, vertical
before horizontal, and transform/level decisions. If bitset length masks
plus a level array fit its builder better, record that layout here before
call-site integration. No structural decoder files are being edited by
Astra. The updated brief prioritises HEVC prep interpolation, then AV1
deblocking/CDEF, MC and transforms. Its VP9 additions should reuse the
shared drivers while retaining codec-specific arithmetic and edge tails.

### AV1 deblocking grid interface (agreed 2026-11-12, av1-dec-speed with Astra)

The decoder (av1-dec-speed) builds the grid. Astra's kernel consumes it. This replaces the per-edge
`Dsp::av1_loop_filter_edge` calls from the area walk in `nc-av1/src/decoder/deblock.rs`.

- **Grid.** One grid per plane and direction. Entry `segments[y4 * stride + x4]` is an
  `Option<Av1EdgeFilter>` for the edge at the left (vertical pass) or top (horizontal pass) of
  4x4 unit (`x4`, `y4`) of that plane:
  - the entry covers that edge's 4 lines;
  - `None` means no edge, or level 0;
  - `Av1EdgeFilter` carries length, limit, blimit and thresh, so the decoder still owns the
    §7.14 decisions (transform sides, skip, levels, sharpness).
  - `stride` is the plane's width in units, at least.
- **Call.** One call filters a rectangle of whole unit rows of one plane in one direction: in
  practice a superblock row of 16 or 32 unit rows (8 or 16 in chroma), full width. Proposed form:
  `Dsp::av1_loop_filter_grid(dst: &mut PlaneViewMut, vertical: bool, rows: Range<usize>,
  segments: &[Option<Av1EdgeFilter>], stride: usize)`.
- **Kernel's freedom.** Within that rectangle the kernel may batch however suits the ISA:
  - vertical edges: 4 units of one column (16 rows) together;
  - horizontal edges: 4 consecutive units (16 px) together.
  
  Batch only along an edge. Preserve increasing across-edge order: long filters
  can overlap neighbouring edge footprints, so arbitrary reordering is not exact.
- **Decoder's scheduling.** Per plane, every vertical-pass call for the frame, then every
  horizontal one, the same order as today. Superblock-row interleaving can come later; it needs
  no interface change.
- **Exactness.** The scalar reference is today's `filter_edge_reference` applied per non-`None`
  entry. Checkasm compares the SIMD kernels with it on random grids, including mixed lengths and
  levels within one 16-line batch.

## HEVC decoder speed (hevc-wasm-speed, 2026-11-12)

Worktree `~/nanocodec-data/worktrees/hevc-wasm-speed`, evidence `~/nanocodec-data/work/hevc-wasm-speed/`
(streams, callgrind `prof/`, `scripts/` for native-vs-ffmpeg timing, WASM timing, identity vs ffmpeg and the
Antare `.framehash` check). Goal: beat Antare's `hevc.wasm` on every row and native at or under
`ffmpeg -threads 1`.

**Shared kernel interface for HEVC bi-prediction / explicit weights (for Astra's SIMD kernels):**
`Dsp::predict_compound(Filter::HevcLuma | Filter::HevcChroma, size, window, (frac_x, frac_y), dst: &mut [i16],
dst_stride)`, the table `CompoundFns::hevc_prep: [[PrepFn; 5]; 2]` (luma, chroma by width class 4..64; any
height 4..64). Output: HEVC §8.5.3.3.3 `predSamplesLX` at 8-bit depth: horizontal-only = 8/4-tap sum,
vertical-only = sum, 2-D = (sum of taps x horizontal sums) >> 6, whole-sample = s << 6 (all fit i16).
Scalar reference `mc::scalar::hevc_prep` (the equations case by case); every ISA
table points at the scalar reference until its SIMD version lands; checkasm covers both filters
(`check_codec::COMPOUND_FILTERS`). The decoder (`nc_hevc::inter::predict_samples`) runs the next kernel size
up for 2/6/12/24/48 sides and combines with `Dsp::hevc_weighted_prediction` (already SIMD on AVX2/NEON/SIMD128).

| Commit | Change | Effect |
|---|---|---|
| 8f12bf88 | HEVC bi-prediction and explicit weights through `Dsp::predict_compound` (`CompoundFns::hevc_prep`, scalar reference in every ISA table for now) instead of `dec/mc.rs`'s per-sample clamped interpolation with per-call `Vec`s | native ms/frame (core 14, best of 2): x265 1080p B 30.1 -> 13.1, x265 4K B 37.9 -> 22.1 (ffmpeg -threads 1: 6.4 / 18.2); identical output to ffmpeg on both, Antare framehash clips unchanged |
| 23f99a36 | HEVC in-loop filters in CTB-row bands as decoding completes them (`dec/loop_filter.rs`): deblock row r once row r+1 is decoded, SAO row r once r+1 is deblocked (copying only the rows edge offsets read), then that row's reference border (`Plane::extend_border_rows`) | native (core 14, best of 3): Novatek 14.7 -> 13.6, Axis 5MP 10.7 -> 10.4, Hanwha 4K 19.0 -> 18.6 ms/frame, our 720p/1080p neutral; HEVC conformance 136/136, identical on all bench streams and framehash clips |
| 65c51fa2 | DC-only DCT blocks add a constant residual (`dc_residual`, test against the inverse); the CLI recycles HEVC output pictures | native -1 to -7 % |
| 3235aa33, f21003cc | branch-free SAO band offset; `Refs::gather` `Sides::Uniform` (one availability check per block side); no per-picture clearing of block info / motion (per-CTB `Progress` map) | callgrind Novatek -11 %, our 720p -5 %, Axis 720p -5 % |
| (this) | CABAC `LPS_RANGE` / `NEXT_STATE` indexed by the context byte (no bounds checks) | callgrind -1 to -2 % |

**Claimed (hevc-wasm-speed, 2026-11-12): HEVC bi-prediction average / weighted prediction kernel.** After
Astra's centred prep lands (with the one-line `dec/mc.rs` caller switch): a fused second-list prep + average
writing u8 (FFmpeg's `put_*_bi` shape) for default weights, and a faster explicit-weight path; SIMD128 first, then
AVX2 and NEON, scalar reference and checkasm including extreme half/half inputs. Reason: on x265 1080p B at
eca762f1, `hevc_weighted_prediction` is 1.77G of 10.26G instructions (17 %), the largest single item.

Tried and dropped: a per-picture bit map of deblocking-grid edges (`EdgeMap`) so the strength pass and the
luma loops visit only edges: +0.2 to +1.5 % instructions (marking cost and bit iteration outweigh the scan).
Remaining HEVC gap and owners: see `docs/results/wasm-speed.md` "HEVC vs Antare `hevc.wasm`". Timing on the
PC was unreliable late on 2026-11-12 (our binaries slowed ~1.6x against FFmpeg under load ~22 at the same
code); use callgrind for A/B there.

**hevc-dec3 (2026-11-13, takes over from hevc-wasm-speed).** Worktree `~/nanocodec-data/worktrees/hevc-dec3`,
evidence `~/nanocodec-data/work/hevc-dec3/` (`scripts/wtime.sh` interleaved WASM timing, `wprof.sh` node
`--cpu-prof`, `wir.sh` WASM instructions: callgrind over node, two passes). Owns deblocking (`deblock.rs`,
strengths and loops), SAO (`sao.rs`), `loop_filter.rs` and block info / edge marking in `picture.rs`.
**`prediction_unit` and MC placement overhead (`dec/mc.rs`, `inter.rs` callers) moved to hevc-cabac-speed
(coordinator, 2026-11-13)**, as does the motion-field layout (`set_motion`; deblocking reads motion only in
`deblock::strength`, which hevc-dec3 leaves alone until that API lands).

WASM profile of Novatek at f4680a7a (relaxed module, functions forced out of line for attribution):
`LoopFilter::advance` self time was 11 % of all samples (about 16 % of decode): the strength scan over every
8x8-grid position 2.5 %, `strength` 3.0 %, the luma/chroma loops re-scanning the strengths 2 %, SAO band
offset (`band_row`, scalar under wasm32) 2.7 %, SAO's band-buffer copy 2.6 %; `mark_edges` 1.2 %.

| Commit | Change | Effect |
|---|---|---|
| 437465e3 | SAO band offset through decoder-mc's shared `Dsp::sao_band_apply_masked` (SIMD on every ISA) | part of the row below |
| 37862bd3 | Deblocking visits listed edges only: `mark_edges` lists each 8-sample piece on the 8x8 grid per CTB row (`picture::EdgePieces`) as decoding marks it; one pass per piece derives both segments' bS and filters its luma and chroma lines (no strength array, no grid scans) | with the SAO change, native callgrind: Novatek -3.2 %, our 720p -5.0 %, our 1080p -2.0 %, x265 1080p B -2.9 %; WASM instructions per decode pass (node): Novatek -3.9 %, our 720p -7.2 % (pass includes the display hand-off) |

| (this) | `mark_edges` skips a side its coding block already marked (one flag test) and checks listing per piece, not per block row | native Novatek -0.9 %, our 720p -0.35 %, 1080p rows -0.1 %; WASM Novatek -0.4 %, 720p -0.1 % |
| (this) | Two adjacent chroma pieces of an edge (no exempt side) share one 8-line `hevc_deblock_chroma_edge` call | native Novatek -0.3 %, our 720p -0.2 %, 1080p rows within ±0.1 %; WASM Novatek -0.9 %, 720p -0.6 % |

Measured on a loaded PC (load ~28): WASM wall times swung 25 % between rounds even pinned to core 14 under
`host-timed.sh`, so A/B here is by instructions: `scripts/wir.sh` runs node under callgrind with
`--smc-check=all` and **`node --no-liftoff --single-threaded`** (without those flags tier-up and background
compilation make whole-process counts vary ~3 % run to run; with them two runs agree to 0.001 %). Per-pass
shares divide by (2 passes − 1 pass) of the same build; a pass includes the display hand-off.

Novatek after these (native, line tables): 1.15 M edge pieces in 25 pictures, 40 % with bS 0 on both
segments (transform edges inside uncoded prediction blocks), every piece's two segments of equal bS; the luma
kernel (Astra's) is now larger than the driver. Tried and dropped: SAO copying only the column span of the
band's edge-offset CTBs (on Novatek 32 % of luma, 9 % of chroma CTBs use edge offset): +0.2 % WASM
instructions, the span covers most of the width anyway. Remaining here: per-piece block-info loads and the
strength derivation (motion reads wait for hevc-cabac-speed's PU-table API), SAO's band copy.

### HEVC CABAC engine and residual path: hevc-cabac-speed (claimed 2026-11-12)

Worktree `~/nanocodec-data/worktrees/hevc-cabac-speed`, evidence `~/nanocodec-data/work/hevc-cabac-speed/`.
Owns `crates/nc-hevc/src/dec/cabac.rs`, `dec/residual.rs`, `dec/ctx.rs` and the transform-tree parse,
dequantisation and residual hand-off to the inverse transform in `dec/ctu.rs` (`transform_tree`,
`transform_unit`, `block`, `residual`). `hevc-wasm-speed` keeps deblocking, SAO, MC, bi-average and
availability. **Extended 2026-11-12 (coordinator):** also the rest of the slice-data syntax parse in
`dec/ctu.rs`: `quadtree`, `coding_unit`, `part_mode`, `intra_modes` (syntax and MPM), `cu_qp_delta`, and
the syntax half of `prediction_unit` (`merge_flag`/`merge_idx`, `inter_pred_idc`, `ref_idx`, `mvd`,
`mvp_flag`). Boundary: the parse may read `PictureState` block info and call `available`, `fill`,
`mark_edges`, `set_motion`, but never edits `picture.rs`, `mvpred.rs`, `mc.rs`, `inter.rs`, `predict.rs`,
`deblock.rs`, `sao.rs` or `loop_filter.rs` (hevc-wasm-speed's), nor `intra_predict` / `motion_compensate`.
Suggestions for those files go here, not into them. Goal: native at or under `ffmpeg -threads 1` on the transform-tree share of decode.

Profile before (callgrind, d9464602's parent): the transform tree (parse, dequant, inverse, add, plus intra
prediction, which is not ours) is 21-43 % of decode; inside it the CABAC bins are 1.6-3.6 %, the residual
parse 2-3 %, the scalar per-sample residual add 1-2 %, `nonzero_extent` scans in the inverse ~1 %. The
residual parse is the largest source of branch mispredicts in our code after deblocking (x265 1080p B: 8.7
of 52 M), and the inlined `block` causes most I1 misses.

**Shared CABAC engine: `nc_common::cabac::CabacReader`.** The H.264 and HEVC engines are the same
arithmetic and tables; this one is the H.264 decoder's 64-bit window with VVdeC's branch-free decision,
`decision(&mut u8)` for the 64-state model, `decide_lps(lps)` for models that compute the LPS range
themselves (H.266's two-rate contexts: the VVC decoder's bit-serial `decoder_cabac.rs` can use it),
`bypass_bits(n)` as one division, `bypass_unary`, `terminate`, and exact `next_byte()` for PCM and
substream restarts. HEVC uses it; H.264 (`nc-h264/src/decoder/cabac.rs`) and VVC owners can switch to
it (H.264 keeps its contexts inside its engine; only the engine half moves).

| Commit | Change | Effect (callgrind, native) |
|---|---|---|
| d9464602 | levels scaled in place, DCT/DST blocks reconstructed by `Dsp::hevc_inverse_add` (no residual buffer, no scalar add) | -1.4 to -3.2 % |
| 6d8feafa | shared engine; `sig_coeff_flag` contexts by scan index, branch-free significance and greater-1 state, one-read bypass runs | x265 1080p B -5.7 %, others -0.4 to -1.2 % |
| 7add9b71 | `Dsp::hevc_inverse_add` takes the nonzero extent (the parse knows it) instead of scanning the block | Novatek -3.6 %, our 720p -2.0 %, our 1080p -1.3 %, x265 1080p B -1.2 %, Axis -0.1 to -0.2 % |

Together (callgrind, same streams, d9464602's parent -> 7add9b71; FFmpeg `-threads 1` for scale): Novatek
2.649G -> 2.489G (FFmpeg 2.252G), our 720p 600k 2.756G -> 2.598G (2.463G), x265 1080p B 10.245G ->
9.323G (8.865G), Axis 720p -2.5 %, Axis 1080p -2.7 %, our 1080p 3M -5.4 %. Next in this area: the engine's
per-bin cost (~30 instructions; a flat `LPS_RANGE` by `state << 2 | qRangeIdx`), and moving the H.264 and
VVC decoders onto the shared engine (their owners).

| Commit | Change | Effect (callgrind, native) |
|---|---|---|
| (this) | coding-quadtree parse: split/skip/MPM neighbours inside the CTB without the availability process; a coding unit's block info stored as one row and row copies; the residual parse runs on a local copy of the engine (state in registers) | Axis 720p/1080p -3.0/-3.2 %, our 720p/1080p -2.9/-2.7 %, x265 1080p B -2.2 %, Novatek -2.0 % |

Tried and dropped: `Contexts` padded to 256 slots and indexed by `u8` (no bounds check per bin): +0.1 to
+0.3 % instructions. A whole-`BlockInfo` store for 2Nx2N intra modes is wrong: `mark_edges` has set the
coding unit's edge flags by then (only `intra_mode` may be written there).

**WASM profile of Novatek bodycam (2026-11-12, relaxed module at 3d639307, `node --cpu-prof`
50 us, 10 passes; display hand-off excluded).** Share of decode time, against native callgrind
instruction share for scale:

| Stage | WASM time | Native instr |
|---|---:|---:|
| parse (CU/TU tree, residual, CABAC) | 29.8 % | 28.6 % |
| deblocking | 27.9 % | 35.2 % |
| inter (MC kernels, PU, mvpred) | 24.8 % | 11.0 % |
| inverse + add | 4.7 % | 3.3 % |
| availability | 3.6 % | 5.6 % |
| intra prediction | 3.0 % | 5.2 % |
| SAO | 2.9 % | 4.2 % |
| picture setup, borders, alloc | 2.1 % | 4.1 % |

The WASM-specific loss is inter prediction (owners: MC kernels Astra / `nc-dsp::mc`, PU and
`predict_view` hevc-wasm-speed):
- `mc::simd128::separable_w{16,32,64}` (the generic `I16x8` lanes; HEVC luma 8-tap and chroma 4-tap) take
  ~14 % of WASM decode against ~4.3 % of native instructions for the AVX2 equivalents; a SIMD128
  kernel with `i16x8.extmul`/`i32x4.dot_i16x8_s` pairs (the HEVC prep's form) is the obvious step.
- Whole-sample vectors go through `generic::hevc` `(0, 0)`, one `copy_from_slice` per row, which is a
  `memory.copy` per row under wasm32. V8 runs it out of line: 11-17 ns per 16-64-byte row against
  6-9 ns for a `v128` load/store loop (`wat` microbenchmark, node 22).
- `prediction_unit` self time (with `predict_view` inlined) is 8.9 % of WASM decode against
  ~3 % native.

Intra prediction (hevc-wasm-speed, `predict.rs` / `Refs::gather`): each intra block runs
`memory.fill` of 129 bytes twice, `memory.copy` of 129 bytes, and a `memory.fill` of 1024 bytes on
stack scratch; the prediction is copied into the picture one `memory.copy` per row.

**Claimed (hevc-cabac-speed, 2026-11-12, coordinator):** the SIMD128 HEVC/H.266 separable prediction
kernels (`mc::simd128` `separable_*` for `fL`/`fC` and the VVC tables, new `mc/separable_simd128.rs`) and
the SIMD128 whole-sample block copy shared by the HEVC, H.266, AV1 and VP9 paths. Astra keeps the other
MC kernels.

| Commit | Change | Effect |
|---|---|---|
| (this) | `mc/separable_simd128.rs`: SIMD128 HEVC/H.266 separable prediction (16-bit tap sums, vertical pass of 2-D filters on `i32x4.dot_i16x8_s` tap pairs, two rows per step) replacing the generic `I16x8` `separable_*`; whole-sample blocks copied by vector loads/stores (HEVC, H.266, AV1 `put`; VP9's driver already did) | WASM instructions (callgrind on node, relaxed module, 2 passes incl. module compile and display): our 720p -7.5 %, Axis 720p -3.1 %, Novatek -1.8 %; Novatek MC kernel time 10.2 -> 8.2 % of samples |

Tried and dropped: a rolling window of widened rows for vertical-only filters (+0.1 to +1.6 % WASM
instructions: V8 spills the 8-tap window).

**HEVC prediction-unit overhead (hevc-cabac-speed, 2026-11-13; moved from hevc-dec3 by the
coordinator).** Boundary: hevc-cabac-speed takes `SegmentDecoder::prediction_unit` /
`motion_compensate`, `dec/mc.rs`, `inter.rs` (window placement) and `PictureState::set_motion`;
hevc-dec3 keeps deblocking strengths and loops, block info (`fill`, `mark_edges`,
`set_intra_motion`) and the rest of `picture.rs`.

Where the ~6 % of Novatek WASM samples in `prediction_unit` goes (relaxed module with these
functions kept out of line, `node --cpu-prof`, 10 passes): `set_motion` 4.5 %, `motion_compensate`
0.7 %, `fast_uni` 0.5 %, `with_window` 0.4 %, `Dsp::predict` 0.4 %, `mc::predict` 0.3 %,
`predict_into` 0.2 %, merge/AMVP 0.3 %. `set_motion` is memory-bound, not instruction-bound: it
writes the 10-byte `PuMotion` of every 4x4 block (2.8 MB per Novatek picture), and natively its
stores are 12 % of all D1 write misses (callgrind cache simulation) for under 1 % of instructions.
Two rewrites measured worse or mixed in WASM instructions (callgrind on node): first row plus row
copies +0.3 %; storing the fields as scalars +0.3 % (Novatek) / -0.8 % (our 720p). Neither was
kept. The real lever is the motion field's layout (a per-picture PU table indexed from a 2-byte
4x4 map, or 8x8 storage where every reader allows it), which changes the merge/AMVP, deblocking
and TMVP readers; the call layers between `prediction_unit` and the kernel (about 2.5 % with
everything out of line, less inlined) are the smaller part.

**HEVC motion-field layout (hevc-cabac-speed, 2026-11-13, approved by the coordinator; one landing
across both owners' files).** Reader API, agreed with hevc-dec3 through this entry:
- Writers: `PictureState::set_motion(region, motion)` appends the prediction block's `PuMotion` to the
  picture's table `pus` and fills its 4x4 blocks with the entry's `PuIndex` (u32: a 4K picture can
  hold 259,200 8x4 blocks, beyond 16 bits); `set_intra_motion(cb, size)` writes the "no motion" index
  at the 16x16 grid points, as before.
- In-picture readers (merge/AMVP neighbours, deblocking strengths): `PictureState::motion_at(i)` /
  `Blocks::motion_at(i)` by 4x4 block index, after their `flag::INTRA` test as before. An index never
  written in this picture (only after a decoding error) reads as no motion.
- TMVP: `into_motion` derives the DPB's field at picture end, one `PuMotion` per 16x16 cell (its
  top-left 4x4 block, the one §8.5.3.2.8 reads) and the cell's slice; `Motion::at(x, y)` takes
  grid-aligned luma positions as before. The index map and table go back to the pool.
- Effect (relaxed WASM, timing core 14 under `host-timed.sh`, interleaved, decode-only ms/frame): Novatek
  median 21.08 -> 18.88 (q1 18.32 -> 17.50, 20 rounds), our 720p median 2.51 -> 2.31 (10 rounds). WASM
  instructions +0.2 to +0.4 % (the extra indirection) and simulated first-level write misses -3 %: the
  gain is memory traffic, as expected. Exact: HEVC conformance 136/136, Antare framehash 5/5, identical
  to ffmpeg on our and x265 B-frame streams (1080p, 4K), identical WASM output.

Checked and not WASM-specific in the parse: `CabacReader::decision` shows out of line in two
callers, but forcing it inline changes WASM instructions by -0.1 % (callgrind on node, TurboFan
only, 2 passes); writing `BlockInfo` rows with `fill` instead of row copies costs +0.3 to +0.6 %
there. The engine's refill loads its 8 bytes without `memory.copy` (only the end-of-data tail copies).

## VP9 decoder speed (2026-11-12, vp9-dec-speed)

Worktree `~/nanocodec-data/worktrees/vp9-dec-speed` owns the VP9 decoder's
structure (`crates/nc-vp9/src/decoder`, `bool_coder.rs`, `coeff.rs` reading,
the CLI's VP9 path); evidence under `work/vp9-dec-speed/` (callgrind files,
streams, the per-stage scripts are described in `docs/results/wasm-speed.md`).

Profile before any change (callgrind, crowd 720p 600k, 150 frames; ours
3.90G Ir against libvpx `vpxdec --threads=1 --noblit` 1.84G):

| Stage | Ours | libvpx |
|---|---:|---:|
| Loop filter (kernel 654M, driver and masks 343M) | 1195M | 884M |
| Inter prediction (kernel 490M, `fill_window` 145M, packed copy and compound average) | 1130M | 285M |
| Coefficient reading (boolean decoder + tokens) | 213M | 187M |
| Dequantization, inverse transform and add | 365M | 85M |
| Mode info | 201M | 133M |
| Intra prediction (edges, packed copy) | 131M | 19M |
| Block store, partition, contexts | ~160M | 127M |
| CLI output allocation and copy (not WASM) | ~420M | 0 |

The boolean decoder itself is a few percent (a word-wide window, now landed,
was exact but -0.3 % Ir); the gap is in the kernels and in copies.

### Kernel interfaces wanted from Astra (proposals; shared with AV1)

The decoder can call each of these as soon as it exists; until then it keeps
the packed paths.

1. **MC into the picture:** `Dsp::vp9_convolve_into(kind, src, src_stride,
   phase, (w, h), dst, dst_stride, average)`; `average` is the compound
   second reference, `dst = (dst + pred + 1) >> 1` (libvpx `convolve8_avg`).
   Same validation contract as `vp9_convolve` (whole footprint in `src`,
   `w, h <= 64`). The AV1 put/avg family can share the row kernels.
2. **Intra into the picture:** `vp9_intra_predict` with a destination stride.
3. **Fused inverse + add:** `Dsp::vp9_inverse_add(log2, columns, rows,
   coefficients: &mut [i32], eob, dst, dst_stride)`: dequantized raster
   coefficients in (the decoder dequantizes while reading), zeroed on return
   (the decoder then needs no `clear`), the add clipped to 8 bits, and the
   zero region chosen from `eob` as libvpx does (8x8 eob <= 12: top-left 4x4;
   16x16 eob <= 10: 4x4, <= 38: 8x8; 32x32 eob <= 34: 8x8, <= 135: 16x16;
   eob 1 DCT: DC only). The scalar reference is today's
   `vp9_inverse_transform` plus the add in `nc-vp9/src/recon.rs` `add_block`.
4. **Loop filter row passes:** the same shape as the AV1 proposal above,
   one call per edge line of a superblock (or row), with 8-line VP9 segments:
   `Dsp::vp9_loop_filter_line(data, stride, (x, y), vertical, segments:
   &[Option<(Vp9FilterWidth, Vp9FilterLimits)>])`. The decoder already
   groups equal consecutive 8x8 units into runs and filters each superblock
   row as soon as the row below has decoded.

### HEVC prep range correction — caller coordination (Astra, 2026-11-12)

Adversarial SIMD review disproved the agreed claim that unbiased HEVC prep
always fits `i16`. For half-pel luma taps, positive coefficients sum to 88
and negative magnitudes to 24. An 8x8 0/255 sign-product pattern gives
`(88*88 + 24*24)*255 >> 6 = 33150`; the old decoder and new scalar prep
cast this to -32386. Saturating SIMD instead gives 32767. Neither retains
the correct intermediate for subsequent weighting. This is a latent scalar
corner case, not a SIMD rounding choice.

Proposed complete correction, being implemented in Astra's isolated DSP tree:

- HEVC prep stores `unbiased_prediction - 8192`. Its full range then fits
  `i16` (approximately -25022..24958); full-pel is `(sample << 6) - 8192`.
- New `Dsp::hevc_weighted_prediction_centered` compensates by adding
  `8192 * (w0 + w1)` to the rounding term, then uses the existing weighting
  kernel. Existing `hevc_weighted_prediction` stays unchanged: VVC also uses
  it, including CIIP on unscaled byte samples.
- **HEVC owner integration:** change the one call in `nc-hevc/src/dec/mc.rs`
  from `hevc_weighted_prediction` to `hevc_weighted_prediction_centered`
  together with the centered DSP patch. No VVC caller changes. Astra is
  preparing DSP/checkasm only and has not edited the owner's decoder files.
- A regression must compare extreme prep followed by weighting against an
  independent full-i32 calculation, not only against the old scalar cast.

The centered prep patch and the HEVC caller switch must land together.
The earlier interface note's unbiased-output description is superseded only
when that coordinated change lands; do not switch the caller prematurely.

The centered DSP correction is now committed in `decoder-mc` as `6c4a9711`
plus `175ffb9a` (also assembled in `decoder-kernels`); combined validation
is next. The one-line caller patch is prepared at
`~/nanocodec-data/work/decoder-kernels/hevc-centered-caller.patch`, without
editing the HEVC owner's worktree. HEVC owner: please coordinate that call
switch with this patch's landing; the existing VVC weighting entry remains
unchanged. The complementary extreme-prediction test expects 128 (old wrap
would give 0, saturating the unbiased intermediate would give 125).

### Shared edge emulation and reference borders (vp9-dec-speed, 2026-11-12)

`nc_dsp::emulate_edges((src, stride), visible, (left, top), (w, h), (dst, dst_stride))` copies
the `w` x `h` window at (`left`, `top`) (may be negative or past the edge) of a plane whose visible
size is `visible` into `dst`, every sample read at its coordinates clamped into the visible area
(VP9 §8.5.2.3, AV1 §7.11.3.3, HEVC/H.264 reference padding). Each row is one fill, one copy and
one fill (vector stores via the standard library); it allocates nothing. Use it for windows that
leave a reference's border; read windows inside the border in place.

VP9 references now carry a 32-sample luma border (16 chroma), extended once per reference frame
after decoding (`extend_reference`: beyond the visible size, then `Plane::extend_borders`). Measured
against 64 and 16 (pinned CPU, best of 7; callgrind; peak RSS by `/usr/bin/time`):

| Border | 720p crowd CPU | 1080p vpxenc CPU | 1080p Ir | 1080p peak RSS |
|---:|---:|---:|---:|---:|
| 64 | 0.239 s | 0.911 s | 8.674G | 28.0 MB |
| 32 | 0.240 s | 0.883 s | 8.653G | 25.9 MB |
| 16 | 0.241 s | 0.885 s | 8.658G | 27.6 MB (allocator noise) |

32 is chosen; the picture pool holds the referenced pictures, the one being decoded, the shown
one until the next call and at most four spares (`PictureRecycler`), so a 3-reference stream
peaks at about five bordered pictures (1080p: 5 x ~3.6 MB).

### VP9 inverse transform + add: vp9-dec-speed (claimed 2026-11-12, coordinator)

vp9-dec-speed builds the fused VP9 inverse transform and add in `nc-dsp/src/vp9_inverse/`
(DC-only, row-limited and full), reusing the AV1 inverse's conventions where they fit: the
decoder passes how many coefficient rows can be nonzero (from the token positions it read),
the first pass skips the 8-row groups beyond it, and the second pass adds straight into the
picture with rounding and an unsigned saturating narrow.

**Round 2 status and next steps (vp9-dec-speed2, 2026-11-12).** Results in
`docs/results/wasm-speed.md` ("Round 2"): Jetson 1.09-1.13x ffmpeg, x86 ~1.0-1.1x. Remaining gap
by stage (x86 callgrind crowd 720p, ours / libvpx): loop filter ~0.9G / 0.88G, of which the driver
(edge keys, runs, `Units::record` per block) ~0.25G against libvpx's ~0.15G masks; residual 0.43G
(coefficient reading ~0.19G is at parity; ~100 instructions of per-transform-block setup);
MC 0.33G / ~0.29G with ~250 instructions of per-plane setup per prediction (`predict_inter_block`);
mode info 0.15G / 0.11G. On the Jetson MC is ~40 % of the vpxenc 1080p decode: the NEON kernel
is bound by multiply throughput, not loads (two sliding-window variants cut instructions 2-4 %
but cost 1-3 % cycles, tried twice); a dot-product formulation with libvpx's multi-row transposed
vertical pass is the remaining NEON lever. Tools: `work/vp9-dec-speed2/tools/` (`identity.sh`
against vpxdec MD5s, `jet.sh` Jetson build + identity + jperf, `hotinstr.py` per-basic-block
callgrind costs with disassembly, `cputime.py` CPU time against ffmpeg).

**Per-stage gap against libvpx (vp9-dec-speed2, 2026-11-13).** x86 callgrind, crowd 720p 600k,
150 frames, at 76f22aa6 (stages outlined with `#[inline(never)]` in a measurement build, 2.42G
total; libvpx `vpxdec --threads=1` 1.84G):

| Stage | Ours | libvpx | Excess | Share of total |
|---|---:|---:|---:|---:|
| Loop filter (kernels + driver + per-block edge records) | 979M | 893M | +86M | 3.6 % |
| Inter prediction (setup 169M, kernels 327M) | 496M | 328M | +168M | 7.0 % |
| Tokens + per-transform-block overhead (excl. inverse) | 348M | 189M | +159M | 6.6 % |
| Inverse + add | 75M | ~85M | -10M | |
| Mode info (+ `set_offsets` / block store) | 250M | 205M | +45M | 1.9 % |
| Intra prediction (edges, kernel, store) | 87M | 22M | +65M | 2.7 % |
| Frame level (reference extension, memset, setup) | ~70M | ~35M | +35M | 1.4 % |

NEON MC, timed (Jetson core 3, CPU time best of 5): libvpx's own `convolve_8tap_vert_neon`
structure (seven widened rows in registers, four output rows per step, `vmlaq_lane_s16` by tap
with saturating centre taps) is 1-2 % slower than the per-row `umlal` kernel on every stream
(crowd 720p 530 vs 526 ms, vpxenc 1080p 2064 vs 2031 ms); not kept. With the two earlier sliding
variants, the A78AE favours independent per-row loads over register windows for this filter.

After 0b2ca7ed and the packed-records / out-of-line-prediction step: 2.33G (+26 % over libvpx,
from +31 %); Units::record and the per-plane prediction setup were the two largest movers. Tried
and not kept (Jetson jperf): the tree reader on a local reader copy (+0.3 % cycles) and row-sliced
unit reads in the deblocker's key building (+0.4 %).

**Handoff, next steps in order (vp9-dec-speed2, 2026-11-13; Jetson 1.07-1.10x ffmpeg at 6cf0eee1).**
1. Per-transform-block token setup (+159M): `decoder/recon.rs` `residual` spends ~380
   instructions per call (464k calls at 720p, most ending at the first token) against libvpx's
   ~70. Port `vp9_decode_block_tokens`: per block-plane resolve the coder (probabilities and
   counts), scan order, dequantizer and context pointers once, then per transform block only
   the word-wise context read, the token loop and the context store; skip `TxBlock` and view
   setup when the end of block is 0.
2. Inter-prediction setup (~90M over libvpx after 6cf0eee1): `predict_inter_block` per plane.
3. Loop-filter driver: replace the per-superblock key arrays and runs (`filter_superblock`) with
   libvpx's bit masks (`vp9_loopfilter.c` `build_masks`, `filter_selectively_vert_row2` /
   `_horiz`), built from the packed unit records.
4. Intra edges: `predict_intra` gathers left samples one by one and predicts into a packed buffer
   before storing; libvpx predicts in place.
Measurement: `work/vp9-dec-speed2/tools/` (`jet.sh TAG BASEBIN` with `WT=<worktree>`: Jetson build
in a per-tag target, identity, jperf; `cputime.py` for time against ffmpeg; `hotinstr.py` for
per-basic-block callgrind costs). Attribution builds: mark the stage functions `#[inline(never)]`
in a scratch worktree.

The token loop itself is at parity (bool decoder + `coeff.rs` 177M against `decode_coefs`
158M); the excess is ~380 instructions of setup and context handling per transform block (464k
blocks, most of them end-of-block at the first token) against libvpx's ~70.

**Interface for the shared itx owner (vp9-dec-speed2, 2026-11-12).** The shared AV1/VP9/AV2
inverse kernels now belong to the itx agent; VP9 keeps the dispatch and plumbing. The decoder
calls `Dsp::vp9_inverse_add(log2, (columns, rows), coefficients, (nonzero_rows,
nonzero_columns), (dst, stride))`: dequantized raster i32 coefficients, the exact extent of the
nonzero ones (the token reader tracks the last row and column), the add clipped into the
picture. The kernel picks the class from the extent, libvpx's eob classes made scan-independent:
DC only (`_1_add`, a byte-saturating constant add), a top-left 4x4 / 8x8 / 16x16 corner
(`8x8_12`, `16x16_10`/`_38`, `32x32_34`/`_135`) or the whole block; ADST mixes keep the
row-limited full graphs. The corner variants are not hand-written: `txfm::sparse_lanes::Sparse`
wraps any `InverseLanes` type and marks structural zeros, so the generated full graphs fold into
the partial ones (exact under every lane policy; one-zero butterflies become `mul_round`, which
the VP9 lanes do in one `mulhrs` / `vqrdmulh` / `q15mulr` by the doubled cosine). A dav1d-style
replacement can sit behind the same call; the extent argument is all it needs.

### VP9 MC kernels: vp9-dec-speed (claimed 2026-11-12, coordinator)

vp9-dec-speed owns `nc-dsp/src/vp9_mc_simd/` (Astra's brief item marked taken). Design, so
AV1 MC can build on it rather than start over:

- `driver.rs` `RowKernel` splits a row kernel into `load`/`store` (exactly N = 4, 8 or 16
  bytes), `horizontal` (N outputs from `src[0..N + 7]`) and `vertical` (N outputs from eight
  rows in registers); the pass schedule (`convolve`, `column`: copy, one-axis, 2-D through a
  stack temp of `h + 7` rows) is shared by every ISA and writes to a strided destination
  (`Dsp::vp9_convolve_into`).
- Measured and rejected (node probe on core 14, best of 3; x86 callgrind): a sliding eight-row
  window in the vertical pass (V8 up to 3x slower: rotating the row array spills; x86 +3-10 %
  instructions), and 16-lane SIMD128 rows via `extmul_high` (V8 +15-30 % at 16/32 wide:
  16 vector registers are not enough for 8 taps + 16 lanes). SIMD128 stays at 8 lanes, which
  matches the old kernel within noise; per-row reloads (now through `load`) cost x86 5-10 %
  fewer instructions than the old fused loads on vertical passes. The SIMD128 VP9 MC kernel
  is therefore near V8's register limit for this algorithm; a further gain needs a different
  formulation (e.g. fewer live filter registers via tap pairs), not scheduling.
- **Where WASM MC time goes, and why SIMD128 is closed (2026-11-12).** Instrumented decodes
  (pixels predicted per case): our crowd 720p stream copy 59 %, h-only 13 %, v-only 8 %, 2-D 18 %;
  the vpxenc 1080p stream copy 11 %, h 21 %, v 10 %, 2-D 58 % (mostly 16-64 wide). Block setup,
  edge emulation (rare since the 64-sample reference borders) and the copy path are minor: 16-byte
  copies measured equal to 8-byte ones, and `copy_nonoverlapping` (`memory.copy`) was 20 %
  slower. The cost is the filter arithmetic: ~1.3 ns/px at 8x8 2-D, ~0.6 ns/px at 32x32 under
  V8. By instruction count nothing beats one `u8 x |tap|` `extmul` + add per tap per 8 outputs:
  `relaxed_dot_i8x16_i7x16` needs an i7 operand (VP9 taps reach 127 and biased pixels span i8;
  splitting either costs as many dots as it saves); `i32x4.dot_i16x8_s` needs per-output
  reductions or shuffles (V8 lowers constant shuffles to `pshufb` pairs); a signed single chain
  with -128-biased pixels saves the `sub_sat` but adds a xor per load; a 16-bit 2-D intermediate
  removes no operation. libvpx's x86 speed comes from `pmaddubsw` (two taps per u8 x i8 lane
  pair), which WASM lacks. AVX2 already uses it; it now also packs two 4/8-wide rows per 256-bit
  vector (libvpx does the same; 8x8 2-D -13 % instructions). On NEON (Jetson, core 3, probe best
  of 3) 16-lane rows (`umull`/`umlal` + `_high`) with paired narrow rows were ~10 % slower at
  every size than the 8-lane `umull`/`umlal` kernel, which stays; a `udot`/`sdot` (A78AE
  dotprod) formulation would need a separate dispatch level and permute tables (libvpx's
  `vpx_convolve8_neon_dotprod`) and is the remaining NEON candidate.
- **NEON `sdot` (Armv8.2 dotprod) horizontal pass, after libvpx's `vpx_convolve8_neon_dotprod`
  (2026-11-12): tried and not kept.** Bit-exact (checkasm on the Jetson, 1.92M cases), but
  on the A78AE (core 3, probe best of 3) it was 1-3 % slower than the `umull`/`umlal` kernel at
  8-64 wide and 2-D, faster only for 4-wide horizontal (-15 %): per 8 outputs both need ~16-18
  operations (2 loads + bias + 3 `tbl` + 4 `sdot` + narrows against 8 loads + 8 `umlal`). A gain
  would need libvpx's multi-row structure (4 rows per step, transposed vertical), not the
  instruction alone.
- **libvpx's multi-row vertical schedule (vp9-dec-speed2, 2026-11-12).** `RowKernel::column`
  is now overridable. AVX2 slides interleaved row pairs as `vpx_filter_block1d{4,8,16}_v8_avx2`
  does: each two output rows load and interleave only the two new source rows; the window must
  be separate variables (a rotated array stayed on the stack). The full-sample copy runs at a
  constant row width (`copy::<COUNT>`): with a runtime width LLVM turned each row into a `memcpy`
  call. Together MC 404M -> 327M instructions at 720p. NEON: a four-row sliding window of raw
  rows (`vpx_convolve8_vert_neon`) cut instructions ~2 % but cost 1-3 % more cycles on the A78AE
  (Jetson, jperf best of 5), so NEON keeps per-row loads.
- **What AV1 shares and what it does not.** The 8-tap regular/smooth/sharp coefficient sets
  are the same, so the tap-sign layouts (`layout::ALTERNATING`/`OUTER`) and the
  magnitude/`maddubs` product schemes carry over. The arithmetic does not: VP9 rounds each
  pass by 7 bits to u8; AV1 (8-bit) rounds the horizontal pass by 3 bits into an i16
  intermediate and the vertical pass by 11 (put) or 7 (prep). An AV1 family should reuse the
  driver shape (`RowKernel` with its own `Row`/intermediate type, `column`'s sliding window,
  width dispatch, destination stride) with its own `horizontal`/`vertical` arithmetic;
  generalising `RowKernel` over the intermediate type is the natural next step when AV1 MC
  is ported.

## H.264 decoder (2026-11-12, h264-dec-speed)

Worktree `~/nanocodec-data/worktrees/h264-dec-speed`; evidence in `~/nanocodec-data/work/h264-dec-speed/`:
- `streams/`: ours 720p 600k and 1080p 3M; x264 CABAC/CAVLC and openh264 CABAC/CAVLC 1080p 3M
  (crowd_pp22_189, ≤ 50 % of its 6.3 Mbit/s source, no B frames).
- `ref/`: ffmpeg per-frame MD5s; `tools/identity.sh BIN` checks them.
- `tools/stages.py`: callgrind per-stage grouping; ffmpeg 8 is symbolized from Ubuntu debuginfod
  (`dbg/`).
- `tools/timeit.py`: interleaved CPU time vs `ffmpeg -threads 1`, run under `tools/dev/host-timed.sh`
  with `CPU=14`.

**Kernel ownership (coordinator, 2026-11-12):**
- h264-dec-speed writes the H.264 MC kernels (chroma w2/4/8, luma qpel) and the idct+add kernels
  (4x4/8x8, DC-only) in nc-dsp.
- H.264 deblocking stays with Astra's row-band deblock; the decoder's per-edge parameters are
  listed in Astra's brief ("H.264 kernels", item 2).

**Call sites:**
- MC: `decoder/inter.rs` calls `H264Predictor::predict` once per block and component, with the
  window inside the padded reference. Reference planes are resolved once per slice.
- Reconstruction: `decoder/transform.rs` calls `Dsp::h264_add_scaled_4x4` (16 luma blocks per call
  for inter/Intra16x16 MBs, one block for Intra4x4) and `h264_add_scaled_8x8`. Coefficients are
  already scaled while parsing (scaling matrices).
- Deblocking: `decoder/deblock.rs`, one MB row behind decoding (`RowDeblocker`); bS from
  coded-bit masks. A run-list driver (`EdgeRun<H264EdgeParams>` per MB, plane and direction)
  was measured (+2.8 % Ir, +1.5M mispredicts through the per-edge adapter) and kept out until
  a run kernel consumes it; traces in `work/runtraces/h264/` (FORMAT.md: H.264 filters per
  macroblock, so runs batch only within a macroblock or in interleaved row order).

**Results** (details in `docs/results/wasm-speed.md`, "H.264 decoder vs ffmpeg"). Landed
steps and their gains (callgrind 1080p 3 Mbit/s unless noted):

| Commit | Change | Effect |
|---|---|---|
| ffc57e25 | nc-common: strides an odd multiple of 64 B | D1 misses 100M -> 45M (ffmpeg 41M) |
| 48913463 | no output copy in decode_nal; full-pel MC via kernel | ours 1080p 1.21x -> 1.08x of ffmpeg |
| adfb92b1 | branchless 64-bit-window CABAC; MC addressing once per slice | CABAC mispredicts 20M -> 9M; MC 1966M -> 1646M |
| 4b125804 | deblock one MB row behind decode | neutral on x86 |
| ac66a29c, 9558100d | word-load bit reader, RBSP runs; intra edge line; slice-wide plane views | -4 to -9 % Ir |
| 089d0081 | nc-cli: Annex-B framing by chunk | -95M |
| e712ab49, 3de334c9 | chroma MC copy / 1-D paths; fused scaled idct+add (all ISAs) | idct+add -15 to -27 % |
| 5baac05b | nc-cli: 1 MiB I/O buffers | ~170 ms of write syscalls per 1080p stream |
| d5c713f2, 5bdd7a0d, 07fb7f80 | neighbours, constant-grid MC windows, 16x8/8x16 in one call | -2 to -3 % Ir |
| 000e2191 | nc-cli: vectored frame writes | no frame copy into the buffer |
| d4f62e5d, cb50462f, 685bce33 | intra gather, per-block dequant shift, mask bS | -1.3M mispredicts |

Tried and not landed: intra diagonals from precomputed averages (both a generic and an
openh264-style exact-size version measured neutral to +4 % on intra), the deblock run-list
driver (above).

### H.264 decoder round 3: h264-dec-speed3 (2026-11-12)

Worktree `~/nanocodec-data/worktrees/h264-dec-speed3`; evidence and tools in
`~/nanocodec-data/work/h264-dec-speed3/` (`tools/lines.py`: callgrind self cost per source line;
`tools/pcs.py` + `tools/sample.sh`: an x86 ptrace PC sampler, since `perf_event_paranoid` is 4).
Owns every `nc-h264/src/decoder` file now (h264-resid-speed stood down).

| Change | callgrind (x264 CAVLC / openh264 CAVLC / x264 CABAC 1080p) | CPU vs `ffmpeg -threads 1` |
|---|---|---|
| MC kernels per shape and phase (`mc::H264PhaseFns`, AVX2 + SIMD128; scalar/NEON keep width kernels); motion-vector cache (openh264 `WelsFillCacheInter` layout) with select-based median; partition fills by block mask | Ir -3.7 / -2.0 / -3.4 %, conditional mispredicts 28.2M -> 20.5M / 23.6M -> 19.3M / 38.6M -> 31.3M (indirect +1.4M / +1.0M / +1.3M: the phase is now an indirect call) | neutral within noise |

| Slice serial numbers instead of a 2 MB per-picture `MbState` reset; deblocking thresholds per slice by table; weighted prediction on fixed-width rows | Ir further -2.4 / -1.2 % (x264 / openh264 CAVLC) | about -1 to -2 % (serials), rest within noise |

Round-3 total vs its start (`nc-base` = 3d639307), CPU vs `ffmpeg -threads 1`, timing core 14, min of 9
interleaved (load 25-40, ±3 %): openh264 CABAC 1.03 -> 1.01, openh264 CAVLC 1.00 -> 1.00, ours 1080p
0.86 -> 0.86, ours 720p 0.80 -> 0.78, x264 CABAC 1.01 -> 1.04, x264 CAVLC 1.00 -> 1.04 (`time-final.txt`).
Instruction count down about 5 %, wall time unchanged within noise.

Deblocking control, round 3b (landed on the coordinator's call: bit-exact, CPU neutral
within noise at load 30-36): per macroblock, every edge's bS / alpha / beta / tC0 is resolved first
(openh264 `DeblockingMb` order) and filtered through `Dsp::h264_deblock_mb_luma` and
`h264_deblock_mb_chroma` (one `chroma_pair` call for both planes when Cb/Cr offsets match); bS by bit
tricks. Ir -4.6 % openh264 CAVLC (4.70G -> 4.48G vs ffmpeg 4.08G), -2.7 % x264 CAVLC.
**For Astra:** new nc-dsp entry `Dsp::h264_deblock_mb_chroma_plane(plane, (x, y), &H264MbEdges)` (one
chroma plane, for differing Cb/Cr QP offsets); `h264_deblock_mb_chroma` uses it for planes of
different geometry. Kernels and their contract are unchanged. Per-block inter overhead (about 1 % Ir,
spread thin) was left alone.

Next (by expected value): the remaining instruction gap vs ffmpeg (openh264 CAVLC 4.70G vs 4.08G Ir) is
mostly deblocking control (`filter_through` + `edge_strengths` about 0.9G Ir, the largest consumer)
and per-block inter overhead (`InterContext::block` about 0.35G); the per-macroblock `*cur =
MbState::EMPTY` copy and `Neighbours::of` are about 0.1G each.

Findings:
- Callgrind's branch model overstates our mispredicts: removing ~8M of them changed no wall time.
  Zen 3 already predicted those loops.
- The PC sampler puts 35-40 % of x264 CAVLC wall time in MC (luma w16 + chroma w8), against 5 % of
  instructions: MC is bound by reference-read and destination-write misses (D1 read and write misses
  in MC are 40 % of all), not by branches.
- Software prefetch of the next macroblock's reference windows (and/or its destination rows), the
  idea ffmpeg uses, was measured **slower**: +2 to +12 % CPU (reference, destination, both; `prefetcht0`
  through `nc_dsp::prefetch_block`). Not landed.
- ffmpeg 8's CLI decodes in a separate thread, so ptrace sampling of ffmpeg needs all threads (not
  done); its callgrind profile (`work/h264-dec-speed/cg/ffb.openh264_cavlc.out`) has 4.08G Ir vs our
  4.78G on openh264 CAVLC, so we win on IPC and lose on instructions.

### H.264 residual parsing: h264-resid-speed (claimed 2026-11-12, coordinator)

Worktree `~/nanocodec-data/worktrees/h264-resid-speed`; evidence in
`~/nanocodec-data/work/h264-resid-speed/`. Owns `decoder/{cavlc,vlc,reader,cabac,cabac_syntax,syntax}.rs`
(CAVLC and CABAC residual parsing, the CAVLC code tables and bit reader, the CABAC engine).
h264-dec-speed keeps the `Coeffs` hand-off in `transform.rs` and every other decoder file; an
interface change at `Coeffs` is agreed here first. H.264 decodes through the shared
`nc_common::cabac::CabacReader` (with HEVC); `decoder/cabac.rs` only holds the slice's contexts and
the H.264 binarisation helpers. Its `decision` wrapper is `#[inline(always)]`: out of line, the call
cost 3.6 % of all instructions on CABAC streams.

| Commit | Change | Effect (1080p 3 Mbit/s, CPU vs `ffmpeg -threads 1`) |
|---|---|---|
| 9b06f71a | CAVLC: one leading-zero-indexed lookup per code, block-local bit window, zero-length `run_before` | openh264 CAVLC 1.13x -> 1.08x, x264 CAVLC 1.15x -> 1.09x |
| d49c806d | CABAC decision always inlined; byte-indexed state tables | x264 CABAC 1.17x -> 1.12x, openh264 CABAC 1.13x -> 1.09x |
| (this) | H.264 CABAC on the shared engine | neutral (Ir +0.6 % / -0.1 %, CPU within noise) |

Tried, not kept: a `Bins` run holding the interval in locals so hot loops keep it in registers
(it did, but CPU was neutral: store-to-load forwarding is not the bottleneck on Zen 3).

### Inverse-transform DSP follow-up (Astra, 2026-11-12)

`Dsp::av1_inverse_add` already accepts EOB, so no decoder API change is
needed for DC and sparse transforms. The inverse DSP work keeps the tuned
square transforms, adds a DCT-only constant residual shortcut for all 19
sizes, and bounds the generic row pass using the normative scan class.
Mixed ADST/identity transforms retain their full 1-D graphs and rounding.
Checkasm compares sparse calls against scalar calls with a full EOB, so
both sides cannot accidentally share a bad sparse shortcut.

HEVC audit correction: `codec_txfm/simd128_inverse.rs` already finds the
nonzero extent and bounds both passes. A proposed fused inverse+add API
should reuse that design, take the decoder's row-major i32 coefficients and write the
clipped u8 prediction directly. Avoid adding another decoder-private
transform path. Exact API and call-site integration remain to coordinate
with `hevc-wasm-speed`; no HEVC decoder files are changed here.

### MC kernel handoff (decoder-mc, 2026-11-12)

Prepared separately (not enabled in this landing): the HEVC agent's
`CompoundFns::hevc_prep` interface has AVX2,
NEON and SIMD128 implementations at widths 4/8/16/32/64. These share the
existing rolling i16 horizontal / i32 vertical driver; they allocate no
scratch. Full-pel outputs are `(pixel << 6) - 8192`, h/v outputs are signed tap sums
minus 8192, and 2-D outputs shift by six **without rounding**, then subtract
8192 before narrowing. See the overflow correction below. AV1 compound retains its
`+32` rounding. The decoder owner handles narrower/non-power-of-two widths
through its agreed rounded kernel width; no decoder files were changed here.
AVX-512 instances inherit AVX2 prep and now also AVX2 weighted prediction
(the latter previously fell back to scalar).

AV1 put/prep/average and the common 2-D interpolation driver validate their
complete source/destination footprint before raw lane accesses, replacing
repeated inner-loop slice checks. The horizontal row helper must stay
`#[inline(always)]`: an ordinary closure was outlined across the ISA boundary
and called individual intrinsic helpers in the initial probe. This was
corrected before integration. No tap coefficients or rounding changed.

Checkasm adds all 80 HEVC luma/chroma phase pairs at every dispatched width,
using tight buffers and sentinel row gaps (400 deterministic cases per ISA),
in addition to the interface owner's randomized tests. Native AVX2 and WASM
SIMD128 full suites passed 1,308,501 cases before the final helper inlining
change; repeat final checks, relaxed-SIMD and NEON checks in the combined
kernel gate. Native DSP/checkasm all-target clippy passed. Bench entries now
cover every HEVC prep phase path and AV1 2-D prep. Native instruction probe
artifacts are in `~/nanocodec-data/work/decoder-mc/`; the initial scalar vs
AVX2 prep probe was 435.4M vs 38.3M instructions (before the inline-helper
fix), not an end-to-end decode-speed claim.

### Combined kernel measurement, pending landing gate (2026-11-12)

On the structural agent's `crowd_pp22_189_1080p.3000k.av1.ivf`, gate-profile
native AVX2 builds with identical decoder code (baseline `461ae318`, kernel
candidate `7a082de8`) use 15,836,693,706 versus 14,850,609,725 callgrind
instructions, a 6.23% reduction. This isolates DSP changes from the newer
symbol-reader work. Inclusive stage counts: MC `Dsp::predict` -29.09%,
`av1_inverse_add` -15.95%, `av1_edge` -2.92%, CDEF overall -2.11%
(direction kernel -10.95%; filtering -0.28%). These are instruction counts
on one stream, not elapsed-time or browser-speed claims. AV1 line batching
and new HEVC/VP9 fused APIs are not in this measurement. Artifacts:
`~/nanocodec-data/work/decoder-kernels/av1-{baseline,kernels}.callgrind`.
Combined native checkasm passed 1,310,918 comparisons; strict DSP/checkasm
clippy passed after documentation/import fixes. Full platform and landing
checks remain required before publishing results.

### AV1 masked edge-line DSP candidate (2026-11-12)

`Dsp::av1_loop_filter_line(dst, (x, y), vertical, segments)` now accepts
`&[Option<Av1EdgeFilter>]`: four consecutive lines per descriptor, `None`
leaves its segment untouched. The public entry validates the active footprint
once and dispatches once. Scalar visits each descriptor separately; AVX2,
NEON and SIMD128 merge adjacent equal descriptors into existing packed edge
runs, preserving differing descriptors' order. Empty/all-masked input is a
no-op, and trailing masked descriptors need no picture storage. No decoder
caller was changed: integration awaits the structural agent's mask builder.
The codec still schedules distinct edges and vertical/horizontal passes.

Source commit: `94c4ba3f`. Checkasm covers 0–32 descriptors, equal and mixed
thresholds/filter lengths, gaps, both orientations and boundary fallbacks;
whole planes match scalar batching and individual SIMD calls. Native AVX2,
Node SIMD128 and relaxed SIMD128 each passed 1,300,376 cases. Strict native
and AArch64 cross-clippy passed; two unit tests cover out-of-picture and
`usize::MAX` coordinates, empty input and trailing masks. Actual NEON
execution of this new entry remains for the combined Jetson run.

One native and one Node SIMD128 checkasm timing sweep used the shared host
timing lock, timing.slice and CPU 14. The following are ns per **64-line
kernel workload**, including input reset/copy, not decoder speedups:

| Descriptors | AVX2 batch / individual | SIMD128 batch / individual |
|---|---:|---:|
| Equal, horizontal | 160.31 / 435.54 | 219.18 / 828.80 |
| Equal, vertical | 206.10 / 479.05 | 245.75 / 878.63 |
| Masked, horizontal | 158.41 / 298.84 | 221.99 / 542.68 |
| Masked, vertical | 170.27 / 317.44 | 241.00 / 565.51 |
| Mixed, horizontal | 268.21 / 458.38 | 351.92 / 783.27 |
| Mixed, vertical | 314.74 / 491.61 | 411.77 / 828.64 |

Artifacts: `~/nanocodec-data/work/decoder-cdef/line-validation.log` and
`line-bench-{native,wasm}.log`. WASM lock acquisition timed out once without
running a benchmark; the subsequent bounded acquisition and sweep succeeded.
No end-to-end benefit is claimed until the structural caller is integrated.

### VP9 strided MC interface proposal (decoder-mc, 2026-11-12)

Pure DSP addition (decoder caller remains with the VP9 agent):

```rust
dsp.vp9_convolve_into(filter, window, source_stride, (frac_x, frac_y),
    (width, height), destination, destination_stride);
dsp.vp9_convolve_avg_into(filter, window, source_stride, (frac_x, frac_y),
    (width, height), destination, destination_stride);
```

`vp9_convolve_into` writes prediction directly to picture rows, preserving the
upstream API adopted by the decoder. `vp9_convolve_avg_into` combines that
prediction with the existing destination as `(a + b + 1) >> 1`, after
VP9's normal clipping. The existing packed `vp9_convolve` wrapper remains.
AVX2, NEON and SIMD128 fuse the average into their final row stores, including
full-pel; no packed final prediction is created. AVX-512 dispatch inherits
AVX2 instead of falling back to scalar. Source and destination must be disjoint
Rust slices; destination covers `(height - 1) * destination_stride + width`
bytes, and its row gaps are untouched. Footprint validation is shared with
AV1 MC. Scaled-reference interpolation is unchanged.

VP9's horizontal intermediate still clips to bytes. Its regular/smooth/sharp
coefficient tables differ from AV1 (including odd coefficients), so neither
AV1's halved coefficients nor its i16 intermediate rounding can be reused.
The shared design is checked source/output layout and final strided stores,
with codec-specific filter arithmetic retained. Checkasm adds all-phase
strided put and in-place average checks against the packed scalar prediction
and independent scalar byte averaging. Validation passed full AVX2 and SIMD128 checkasm (1,554,261 cases each), plus
strict native/WASM all-target clippy. A matched public-Dsp instruction probe
(4/8/16/32/64 blocks, copy/h/v/2-D, 100 calls each, same checksums) measured
packed put plus copy at 7,941,230 instructions versus 6,202,950 direct (-21.9%);
packed prediction plus separate average at 9,410,025 versus 6,369,245 fused
(-32.3%). These are microkernel-path counts, not whole-decode gains. Artifacts:
`~/nanocodec-data/work/decoder-mc/vp9-*.{log,callgrind}`.


### HEVC prep overshoot correction (decoder-mc, 2026-11-12)

The original uncentered i16 contract is insufficient: luma half-pel taps have
positive sum 88 and negative magnitude 24. An 8x8 sign-product 0/255 pattern
therefore yields `(88*88 + 24*24) * 255 / 64 = 33150`; its complement yields
-16830. The original scalar cast wrapped the first, while SIMD narrowing
saturated it. Neither preserves normative downstream prediction.

HEVC prep now stores `predSamplesLX - 8192`, bounding all 8-bit luma/chroma
outputs within -25022..=24958. The additive
`Dsp::hevc_weighted_prediction_centered` restores that bias algebraically:
`round += 8192 * (w0 + w1)` before invoking the existing weighting kernel.
**The existing uncentered weighting method is unchanged, because VVC uses it.**
The HEVC decoder owner must switch its single weighted-output call to the
new centered wrapper in the same integration as this correction. AV1 compound
and VVC prediction formats are unchanged.

The regression uses an independent i32 tap-product oracle for both extreme
predictors and downstream default uni/bi and explicit signed weights. Their
default bi-prediction's first pixel must be **128** (wrapped output was 0;
saturated output was 125). All dispatched widths are covered. Centering
validation is pending the next scheduled build slot; this correction must not
land without the coordinated HEVC caller switch.

### AV1 edge-grid kernel validation (2026-11-12)

Source `8e5aa5ba` implements the agreed
`Dsp::av1_loop_filter_grid(dst, vertical, rows, segments, stride)` interface.
It validates the selected descriptor storage and every active footprint before
writing. Scalar traverses row-major; SIMD preserves increasing across-edge
order and groups only along-edge descriptors, using contiguous horizontal
entries or strided vertical columns. The generic descriptor iterator is shared
with the line API. Partial final units filter their remaining 1–3 pixels with
the existing scalar equations. Grid padding and unselected rows are ignored.
No decoder call sites changed in this commit.

AVX2, Node SIMD128 and relaxed SIMD128 each passed 1,301,048 checkasm cases,
including mixed/overlapping filters, all partial-unit residues, selected row
ranges, exact descriptor storage and poisoned padding. Three unit tests cover
invalid storage/ranges, overflow and validation before writes. Strict native
and AArch64 cross-clippy passed. Actual grid NEON execution is being handled
by the combined Jetson validation; the preceding line API already passed
actual NEON checkasm and showed ~19–51% lower kernel time there.

One native and one Node SIMD128 checkasm sweep ran under the shared host
timing lock, timing.slice and CPU 14. These are **64×64 grid kernel workloads**,
including input reset/copy; they are not end-to-end decoder measurements:

| Descriptors | AVX2 grid / individual edges (ns) | SIMD128 grid / individual edges (ns) |
|---|---:|---:|
| Equal, horizontal | 1369.50 / 4705.75 | 1751.42 / 9919.18 |
| Equal, vertical | 1730.15 / 5109.62 | 2086.00 / 9850.38 |
| Masked, horizontal | 1352.79 / 3209.70 | 1734.24 / 6303.73 |
| Masked, vertical | 1435.17 / 3445.58 | 2020.47 / 6582.52 |
| Mixed, horizontal | 3056.81 / 5206.94 | 3702.04 / 9523.14 |
| Mixed, vertical | 3177.03 / 5585.75 | 4920.49 / 9828.31 |

Artifacts: `~/nanocodec-data/work/decoder-cdef/grid-validation.log` and
`grid-bench-{native,wasm}.log`. Structural mask-builder integration and its
end-to-end correctness/performance validation remain separate work.

### Combined browser/NEON checks before integration (2026-11-12)

The combined candidate (`08742a87`, unchanged decoder sources versus
`461ae318`) passes 1,559,714 native AVX2 and actual Jetson NEON comparisons,
including centered HEVC prep plus the independent i32 overshoot oracle.
The final single-graph AV1 inverse keeps full square-DCT timings at baseline:
4x4 61.94/61.92 ns, 8x8 228.70/228.70 ns, 16x16 530.42/525.22 ns
(before/after). Small generic transforms cost about 1–2 ns more; larger
full generic cases checked are within 0.5–1.4%. The temporary doubled
full/sparse graph was rejected for approximately 800 KiB of extra native
code; the adopted candidate keeps one graph and skips trailing row loads.

Actual NEON grid batch/individual ns (64x64, with the benchmark's reset):
equal horizontal 4192.94/12388.29, vertical 5818.00/13781.22;
masked horizontal 3477.86/8354.43, vertical 4810.81/9267.58;
mixed horizontal 8059.50/11730.72, vertical 9892.15/13498.82.
These are kernel gains, pending the structural grid caller.

The same 150-frame 1080p crowd stream was tested with gate-profile browser
modules, using `tools/web/bench.py::bench_decode` on reserved core 14 under
the host timing lock. Three interleaved rounds, each best of two passes:
median decode-only SIMD128 time 15.600 → 14.749 ms/frame (-5.46%);
relaxed SIMD 15.322 → 14.685 ms/frame (-4.16%). There is visible round-to-round
noise (the first relaxed pair regressed), so these are provisional single-stream
observations, not general browser-speed claims. Both modules match native
I420 hashes, and baseline/candidate native hashes match each other. The grid
API has no decoder caller in these builds. Artifacts:
`~/nanocodec-data/work/decoder-kernels/web-ab.{json,log}` and
`jetson-grid-centered-bench.log`. Landing conformance remains required.

### VVC precision follow-up (not changed)

Read-only audit found the same latent overshoot in
`nc-dsp/src/mc/precision.rs::interpolate`: it casts the final uncentered i32
sample to i16. VVC luma phase 8 uses the HEVC half-pel taps, so the sign-product
pattern above also produces 33150 there. This needs a separate coordinated
format review across VVC motion compensation, BDOF, DMVR and weighting. CIIP
also calls the existing weighting API with unscaled byte-valued inputs, so a
global bias adjustment would break it. No VVC format or caller was changed in
this work; the existing uncentered weighting API intentionally remains.


VP9 API coordination: upstream commit `57d7daeb` independently landed direct
strided put, including the public scalar `nc_dsp::vp9_convolve` function with
a destination-stride parameter. Both upstream signatures are retained.
In-place averaging is additive as `Dsp::vp9_convolve_avg_into`, without a new
boolean argument on the existing decoder API. The strided-put instruction
probe above compares against the earlier packed path; that gain is already
in integration. Fused averaging remains the incremental addition.

Final pre-rebase AV1 instruction comparison after the CDEF closure fix:
15,836,693,706 → 14,536,918,544 instructions (-8.21%). Inclusive MC -29.09%,
CDEF filtering -22.22% (overall CDEF -15.05%), inverse add -17.80%, packed
edge kernel -4.02%. The same 150-frame 1080p crowd input and decoder sources
were used, with matching output hashes. This still excludes a structural
grid caller. Artifact: `av1-final-kernels.callgrind` beside the earlier logs.

### HEVC fused inverse/add kernel

HEVC fused API proposal (kernel implementation, integration not yet enabled):
`Dsp::hevc_inverse_add(transform: HevcTransform, coeffs: &[i32], dst:
&mut PlaneViewMut)` takes the existing full row-major coefficient block,
clamps to i16 on load as `hevc_inverse` does, and adds to the prediction.
The kernel derives the nonzero extent, skips zero blocks, and handles DCT
DC separately; DST4 remains the full normative transform. The existing
residual-output API remains available. No decoder call sites change here.

The brief's original i16-input proposal predates the decoder's current i32
scaled buffer. Retaining that layout avoids a conversion pass, and the
SIMD kernels narrow only where useful. The HEVC structural owner should
adopt the shared API only after per-ISA measurements show a benefit.

HEVC decoder commit `65c51fa2` already detects DC from its parsed nonzero
positions and adds a constant. DC-vs-full-transform microbenchmarks do not
measure an additional decoder benefit. Low4/low8/dense comparisons decide
whether the fused path is worth integrating.

Native AVX2 probe (1,000 calls, zero-call startup subtracted) compares the
fused i32 entry with the existing inverse followed by clipped addition.
At picture stride 1280, instruction reductions for low4/low8/dense are
42.6%/32.2%/20.1% for 16x16 and 30.9%/19.9%/2.2% for 32x32. With tightly
packed stride N, 32x32 dense instead costs 2.7% more instructions; its
low4/low8 cases improve 21.5%/9.3%. These are kernel probes, not decoder
speedups. Logs: `work/decoder-kernels/hevc-itx-register-callgrind.log`.

The old inverse controls remained unchanged by transpose-helper extraction:
all six packed comparisons differ by the same 9.1 instructions/call from
the original probe (the added stride selection in the probe), and the old
16/32-point bounded functions retain their original probe code sizes.
Native AVX2 checks pass 487,354 cases; scalar checks pass 446,564 cases.
Cross-ISA validation and real decoder integration remain with the combined
kernel batch/HEVC owner.
### AV1 128-sample put coverage (decoder-mc, 2026-11-12)

The existing `Dsp::av1_predict` API now tiles unscaled regular/smooth/sharp
blocks with a 128-sample edge into the existing 64-sample kernels, writing
straight to destination subviews. No global `BlockSize` expansion, decoder
caller change, packed final scratch or new dispatch family is needed.
Whole-sample tile offsets shift the source window; fractional phases remain
unchanged. Narrow four-sample dimensions remain four samples, retaining the
normative short filter table. Unsupported shapes, mixed filters and scaled
references retain their existing paths. Scalar dispatch deliberately keeps
the independent full-block equation as the checkasm oracle.

Wide checkasm covers 330 cases: 128x128, transposed rectangular/narrow blocks,
random input, impulses on tile boundaries, all three families and copy/h/v/2-D
phases, with fractional low bits and tight strided outputs. Non-power-of-two
and two-sample shapes also verify scalar fallback. Benchmark entries cover
128x128, 128x4 and 4x128. Validation is pending the next scheduled build slot.

### Expanded decoder-kernel ownership and validation (Astra, 2026-11-12)

The updated brief puts HEVC deblocking and SAO ahead of further AV1 work.
Astra's filter agent is preparing HEVC row-band descriptors using the shared
AV1/VP9 descriptor machinery, with H.264 macroblock ordering retained as a
design constraint. The MC agent is adapting the already-prepared VP9 compound
average to the owner's landed `RowKernel` schedule (`85b29e09`), then takes
SAO band/edge kernels. VP9 MC scheduling belongs to `vp9-dec-speed`; no
replacement schedule is being developed by Astra. Structural decoder files
remain with their owners.

Actual Jetson validation of the additive HEVC fused inverse/add API passed
1,885,617 combined cases. The paired benchmark found its non-DC NEON path
slower than inverse plus add: roughly 3–5% at 16x16 and 5–10% at 32x32,
including picture strides. This is being corrected before adoption; the x86
instruction gains do not establish a NEON gain. Evidence:
`work/decoder-kernels/ready-fused-neon-bench.log`.

### SAO apply kernels (decoder-mc, proposed interface, 2026-11-12)

Pure DSP work is scoped to the existing shared `sao` module; HEVC decoder
callers remain owned by hevc-wasm-speed. Baseline includes decoder commit
3235aa33's branch-free band selection, not the earlier scalar lookup.

The existing `Dsp::sao_band_apply(position, offsets: [i8; 4], plane, bounds)`
will retain its contract and dispatch through the per-instance `SaoFns` table.
An additive `sao_band_apply_masked(position, offsets, plane, bounds, exempt)`
will accept either an empty mask or a tightly packed row-major `&[bool]`
covering the rectangle: `true` leaves the sample unchanged. Offsets are signed
8-bit, sufficient for normative 8-bit SAO. This matches the HEVC caller's
current PCM-exemption representation; adopting it only replaces its `band`
helper after coordination. VVC's existing unmasked call gains the same kernel.

Edge-offset optimization retains `sao_edge_apply` and its immutable classification
input; no new caller or boundary semantics. Existing stats kernels are unchanged.
Both operations will have scalar references, byte-exact all-ISA checkasm, and
compare instruction counts against the current implementation before adoption.

### VP9 masked edge-line DSP candidate (2026-11-12)

Source `932f6b0f` adds
`Dsp::vp9_loop_filter_line(dst: &mut PlaneViewMut, (x, y), vertical, segments)`.
Each `Option<Vp9EdgeFilter>` describes eight lines, with named `width` and
`limits` fields; `None` masks the entry. This uses AV1's shared
`deblock::line::Descriptors` traversal and VP9's existing per-ISA arithmetic.
The scalar reference handles every active entry separately. The final entry
clips to the picture's along-edge extent, preserving scalar tails of 1–7
pixels. Empty input and trailing masks need no picture storage.

**Caller contract:** every active entry must have its full across-edge
footprint (4 samples on each side for widths Four/Eight, 8 for Sixteen).
Unlike the legacy raw-slice per-edge API, this checked PlaneView entry does
not rely on lazy outer-tap access when that full footprint is absent. The
structural caller must use its appropriate padded view or valid filter
widths at frame borders. No decoder caller changed.

Native AVX2, Node SIMD128 and relaxed SIMD128 each passed 1,303,608 cases,
including exact storage, every tail size, gaps, mixed widths and threshold
extremes. Two coordinate/tail safety tests and strict native/AArch64 clippy
passed. Actual NEON execution remains part of combined validation.

Paired 64-line checkasm workloads used the host timing lock, timing.slice
and CPU 14, with fresh input each call. Both narrow and flat 16-tap content
were measured. AVX2 repeated/masked narrow cases reduce time by 12–39%;
mixed narrow is effectively neutral (+1.1% horizontal, −2.0% vertical).
Flat cases reduce AVX2 time by 4–15%. SIMD128 improves every measured case
by 8–32%. These are kernel timings, not decoder speedups. The decoder
already groups some equal units into runs, so actual incremental benefit
requires a caller benchmark and may be smaller.

Artifacts: `~/nanocodec-data/work/decoder-cdef/vp9-line-validation.log` and
`vp9-line-bench-{native,wasm}.log`. Initial native timing-lock acquisition
expired without running; the bounded retry and both sweeps succeeded.

AV1 wide MC instruction probe (decoder-mc, 2026-11-12): the previously scalar
128-wide/tall path now uses the existing checked tiled kernels. A matched
public-Dsp probe over 128x128, 128x4 and 4x128, copy/horizontal/vertical/2-D,
10 repetitions each, measured 81,820,934 scalar versus 4,346,033 AVX2 total
Callgrind instructions (-94.69%). Both checksums are 88,890,620. This is a
kernel probe including common harness overhead, not whole-decoder speed.
Source and logs: `work/decoder-mc/wide-probe.rs`, `wide-scalar.callgrind`,
`wide-avx2.callgrind` under nanocodec-data. The preceding all-ISA and golden
validation remains the correctness evidence; no decoder caller was changed.

The NEON HEVC inverse/add regression above is resolved by retaining the
existing bounded inverse plus an eight-pixel reconstruction step for 16/32,
while keeping the shared public API and DC shortcut. A locked Jetson rerun
measures picture-stride 16x16 low4/low8/full at 499/623/1020 ns versus
501/637/1016 ns split; 32x32 at 1876/2293/6139 versus 1937/2323/6194 ns.
The 0.4% dense-16 difference is within timing noise; the material regression
is removed. Combined NEON correctness passes 1,034,557 cases at 20 iterations,
including new VP9 line/average and wide AV1 cases. Evidence:
`work/decoder-kernels/ready-final-neon-bench.log` and the Jetson
`work/decoder-kernels-astra/ready-final-check.log`.

Node WASI validation caveat (2026-11-12): this larger checkasm module
reproduces a native Node 22.21.1/22.22.1 SIGSEGV in
`v8::internal::InnerPointerToCodeCache::GetCacheEntry` during GC while
returning through a WASI write. Temporary tracing narrowed it to formatting
before the border test's allocation, not the border kernel. Liftoff-only,
eager compilation and a larger WASM linear stack did not fix it.
`node --no-turbo-fast-api-calls tools/ci/wasi-run.mjs ...` passes the complete
944,417-case run at one iteration; the final combined runs use this host-call
workaround without changing the WASM SIMD kernels or skipping tests. All
trace edits were removed. Evidence under `work/decoder-kernels/`:
`wasm-gdb.log`, `wasm-border-trace.log`, `wasm-no-fast-api.log`.
`tools/ci/wasi-run.mjs` now re-runs itself with `--no-turbo-fast-api-calls`, so
every caller (check.sh, land.sh, by hand) gets the workaround.

Ownership update (owner request, 2026-11-12): Astra is landing the ready
kernel stack immediately to unblock the AV1 grid driver. The **full AV1 MC
rewrite belongs to the AV1 agent** on top of this stack: dav1d-style 8-tap
scheduling, AVX2 pmaddubsw, NEON dot products and SIMD128. Astra's existing
MC changes are checked footprints, shared interpolation improvements and
128-wide tiling; no further AV1 MC rewrite is underway in Astra's team.

### Immediate partial landing: AV1 inverse work excluded

The landing gate caught a libaom golden mismatch in scalar 8x8 VDct
(`av1_inverse_golden::every_size_and_type_matches_libaom`). All AV1 inverse
code and its added checkasm/bench changes are restored to current integration
for this landing. The inverse agent is investigating separately. The grid,
line, CDEF and MC improvements remain, so the AV1 grid driver can follow.
Earlier combined instruction figures include the now-excluded inverse work;
they are not measurements of this partial landed stack. SIMD-vs-scalar checks
alone did not detect this normative discrepancy; keep the libaom goldens in
the fix's acceptance checks.
### HEVC prep SIMD compatibility (decoder-mc, 2026-11-12)

The interim SIMD table preserves the landed scalar prep contract exactly:
uncentered 14-bit values cast to i16, including modulo wrap on rare 2-D
overshoot. It does not change any decoder caller or weighted-prediction format.
The shared vertical driver subtracts 8192 before saturating narrow, then restores
8192 with a wrapping i16 add. All centered values fit; this reproduces the
scalar cast and adds one vector add per output vector versus the centered
implementation. Copy/horizontal/vertical-only paths need no such conversion.

This is a performance compatibility change, **not** the normative precision
fix. The adversarial half-pel sign-product pattern gives 33150 (and complementary
-16830) before cast. Legacy default bi-prediction returns 0 for the first pixel,
where correct wide-precision prediction returns 128. Checkasm explicitly tests
this existing contract with independent i32 equations, plus every fraction and
width. The fully centered prep/weighting fix remains prepared separately and
still requires the HEVC owner's one-line caller switch. VVC's existing
unbiased weighting API remains unchanged.

HEVC prep compatibility validation on actual Jetson: `nc-checkasm --isa neon
--iterations 20` passed 1,034,978 cases, including every fractional phase and
the adversarial cast/weighting oracle. Timing under `jetson-timed.sh`, pinned
to core 3, 5,000 calls per shape/path and three alternating scalar/NEON runs:
all 40 cases improved against the current optimized scalar table. Median
16x16 luma copy/horizontal/vertical/2-D: 81.44/1057.75/3641.91/2261.50 ns
scalar versus 37.42/175.58/178.82/661.60 ns NEON. At 64x64 the 2-D gains are
smaller: luma 10833.31→9299.19 ns (-14.2%), chroma 5914.73→5019.38 ns
(-15.1%). These are kernel timings, not an end-to-end decoder claim. Source,
build/check log and raw timings are under `nanocodec-data/work/decoder-mc/`:
`prep-probe.rs`, `prep-compat-neon.log`, `prep-compat-neon-bench.log`.
Native AVX2 and browser checks remain pending the host landing gate.

After rebasing the compatibility patch onto landed 8b0abb24, native AVX2,
SIMD128 and relaxed-SIMD each pass 1,032,724 checkasm cases (20 iterations),
and strict all-target clippy passes on all three configurations. WASI uses
`--no-turbo-fast-api-calls` for the documented Node host-call workaround.
The lower count than the earlier NEON run reflects excluded AV1 inverse
checks; the HEVC implementation and its deterministic cases are unchanged.
A matched public-Dsp Callgrind probe of luma/chroma widths 4/8/16/32/64,
copy/horizontal/vertical/2-D, 100 calls each, measures 181,402,767 scalar versus
9,259,612 AVX2 total instructions (-94.90%). The baseline is the currently
landed optimized scalar prep, not its older naive per-pixel implementation.
Logs and Callgrind files: `work/decoder-mc/prep-compat-*` under nanocodec-data.

HEVC prep landing guard note: this intentionally restores the SIMD adapter
wiring deferred by `7f9557e9`, now with an output adapter that preserves the
current scalar cast contract. It does not restore the uncoordinated centered
format. The NEON lint fix moves the buffered helper from `0b7a7754` before
the test module and changes its fixed-eight iterators to `as_chunks`; the
buffered inverse algorithm and measured architecture selection are retained.
The guard classified the move plus iterator edit as a revert. This is an
explicitly reviewed helper relocation, not removal of that optimization.
### AV1 MC claimed by av1-dec-speed (2026-11-12)

AV1 single-reference prediction (`put`) belongs to av1-dec-speed. It is built on top of Astra's
landed MC changes:
- dav1d `put_8tap` structure (h, v and hv paths; 16-bit intermediates);
- AVX2 `pmaddubsw`, NEON dot products, SIMD128;
- a scalar reference, with checkasm through the existing `Filter::Av1*` cases.

Astra keeps the HEVC/VVC prep and the compound adapters. The AV1 deblocking grid (above) is on
hold. On real streams most units carry no edge, so the dense grid kernel measured +11.5%
(crowd720) / +7.9% (1080p) decoder instructions against per-run edge calls. Next is either a
sparse-aware kernel or a run-list interface.

**Boundary update (av1-dec-speed, 2026-11-13, coordinator):** the AV1 post-filter
scheduling now belongs to av1-cdef-speed. That covers `nc-av1/src/decoder/deblock.rs` (the
deblock driver and `EdgeMap`) and the per-superblock-row pipelining of deblock, CDEF and loop
restoration (dav1d-style: deblock row N, then CDEF row N-1, then LR). av1-dec-speed no longer
edits those. It keeps the per-block decode path: `mv_stack.rs` and `motion_field.rs` (the
temporal field is now built per superblock row by `TemporalField::project_rows`, called at the
top of each superblock row in `tile.rs`), `tile/inter.rs` and `tile/inter_pred.rs`, and the AV1
MC kernels (`nc-dsp/src/mc/av1_*.rs`, put and prep on AVX2, NEON and SIMD128). A pipelined
scheduler that moves the superblock-row loop of `tile.rs` must keep that `project_rows` call
ahead of each row's blocks.

### SAO byte-wide apply kernels (decoder-mc, 2026-11-12)

The shared `SaoFns` now has a band-offset entry. Existing `sao_band_apply`
keeps its API; additive `sao_band_apply_masked(position, offsets: [i8;4],
plane, bounds, exempt: &[bool])` accepts an empty mask or a tightly packed
rectangle in row order, with true leaving a PCM-exempt sample unchanged.
HEVC's caller remains owned by hevc-wasm-speed; it can replace its current
`band` helper with this method after coordination. VVC's existing unmasked
call gains the same dispatch. Edge-offset API and immutable classification
input are unchanged; encoder stats kernels are unchanged.

Band and edge share a byte-wide schedule (32 AVX2 lanes, 16 NEON/SIMD128),
selecting positive/negative offset magnitudes before unsigned saturating
add/subtract. Up-front checked plane/mask footprints allow raw vector accesses;
scalar tails and scalar references retain independent sample equations.
Checkasm adds all band positions, tails through width 65, packed exemption
masks, signed offset extremes and all four edge classes with guarded outputs.

Actual Jetson NEON checkasm passes 1,033,656 cases (20 iterations). Three
alternating baseline/candidate timing runs under `jetson-timed.sh`, core 3,
50,000 calls per run, measure a 64x64 rectangle including common source copy
and checksum: all four EO classes together 17,760.79→10,664.60 ns (-39.95%);
band offset 4972.55→3148.68 ns (-36.68%) against decoder 3235aa33's branch-free
band loop. These are kernel measurements, not whole-decoder speed. All probe
checksums match. Artifacts: `work/decoder-mc/sao-probe.rs`, `sao-neon-tails.log`.

NEON all-target clippy passes with allowances only for existing
`codec_txfm/neon.rs` warnings (`chunks_exact_to_as_chunks` and
`items_after_test_module`); those are reported to the transform owner. All
SAO lint findings are fixed. Native AVX2 and browser validation are pending.

The SAO edge driver retains the existing half-width SIMD implementation for
narrow blocks and right-hand tails. This prevents larger byte vectors from
turning previous SIMD work into scalar work at cropped picture edges. The
final locked NEON width sweep (same dynamic-width probe, three alternating
runs) measures EO deltas at widths 8/16/31/63/64 of -0.7%/-37.2%/-10.7%/
-19.6%/-40.0%; BO improves at every width by 5.2–37.3%. All outputs match.

Final SAO host validation: AVX2, SIMD128 and relaxed-SIMD each pass 1,033,656
checkasm cases, matching actual NEON, and strict all-target clippy passes on
all three host configurations. Matched 64x64 public-Dsp probes, including
common copy/checksum overhead, measure AVX2 instructions for four EO classes
at 14,024,086→9,147,711 (-34.77%), and BO against the owner's branch-free loop
at 16,177,898→4,338,950 (-73.18%). Locked V8 relaxed-SIMD medians over three
alternating runs are EO 12681.20→9547.70 ns (-24.71%) and BO
15655.48→7326.73 ns (-53.20%). All checksums match. Artifacts under
`nanocodec-data/work/decoder-mc/`: `sao-{check,clippy}-*.log`,
`sao-{edge,band}-{baseline,candidate}.callgrind`, `sao-probes.log`.

EO accelerates the existing HEVC/VVC caller automatically; VVC's existing
BO API now dispatches automatically too. **HEVC BO still needs its owner's
caller change**: `work/decoder-mc/hevc-sao-caller.patch` is prepared but not
applied, replacing `Kind::Band` with the shared masked method and removing
obsolete private band helpers/constants. No decoder file was changed here.

### CDEF lane shifts and invariant row check (2026-11-12)

NEON's shared `I16x8Shuffles` now implements lane shifts with immediate
`vext` against zero instead of loading byte-shuffle masks. Jetson checkasm
passes 1,033,656 cases. Locked ABBA `cdef_find_dir` probes across six input
patterns and strides 8/1280 improve by 2.25–3.24%, roughly 92 to 89–90 ns;
direction and variance match. The function's static instruction count falls
385 to 342; this is code size, not an executed-instruction measurement.
No whole-decoder gain is claimed. The shared explicit-unroll experiment is
not included: it was neutral/slightly slower on NEON and still needs WASM
validation. Evidence is in `work/decoder-kernels/cdef-readonly-audit.md` under
nanocodec-data. AVX2 and SIMD128 already implement direct lane shifts.

Both shared CDEF block drivers now compute `src.filled_rows()` once before
the block loop, retaining every per-block availability check but avoiding
repeated integer division. This applies to all ISA paths; no standalone
performance number is claimed for this small invariant hoist.

### Shared deblocking output tap slices (2026-11-13)

The shared HEVC/VVC horizontal sample store now iterates the checked
`values[from..to]` slice directly instead of a `take/skip` chain. This removes
an outlined `Iterator::nth` call seen in SIMD128 codegen. Tap indices,
footprint checks, filtering equations and vertical stores are unchanged;
other codecs using byte-tile stores do not share this iterator.

Standalone source change `06704dda`, measured against `536b619a`, passes
1,046,583 scalar-reference checkasm cases independently on AVX2, ordinary
SIMD128, relaxed SIMD128 and actual Jetson NEON, plus strict all-target
DSP/checkasm clippy. Matched native AVX2 Novatek decoding keeps identical
output hashes: total Callgrind instructions fall 2,452,217,282→2,388,442,695
(-2.60%); inclusive luma instructions fall 355,750,857→291,974,109 (-17.93%).
Simulated whole-program I1 misses increase 5.02%, so instruction reduction
alone is not a wall-time guarantee.

One corrected browser confirmation used the shared timing lock/reserved
core 14, six balanced orderings, twelve passes per process and six warmup
passes, retaining every pass independently of display time. All 36 process
hashes match. Direct-slice decode wins 5/6 pairs on each clip; paired medians
are -3.95% on Novatek and -1.18% on our 720p stream. **No precise browser
speed guarantee is claimed:** the host remained loaded (59–90%), kernel
work occasionally reached the reserved sibling, and Novatek timings varied
substantially within processes. This small cleaner shared iteration change
is retained for its exactness, native instruction reduction and directional
browser evidence. Constant-line IO, paired HEVC runs and chroma-store
experiments are not included.

Evidence under `nanocodec-data/work/decoder-hevc-runs/`:
`native-io-evidence/`, `relaxed-io-checks/`, `fixed-io-results.md`, and
`warmed-isolated-confirm/{results.json,summary.txt,load-audits.jsonl}`.
Actual NEON log: `work/decoder-cdef/neon-dslice-check.log`.

### HEVC strong decisions and decoder experiment handoff (2026-11-13)

The eight-line HEVC strong-filter predicate now expresses the two endpoints'
three strict tests as three endpoint maxima with eager boolean conjunction.
The measured source is `e4d5fd9a`, based on `0b2ca7ed`. It retains tC0,
curvature-rejection and `any_strong` early exits, the existing mask layout,
filtering arithmetic and independent scalar reference. It adds 216 cases
covering equality and either endpoint's failure at every strict threshold,
both orientations and disabled halves.

AVX2, ordinary SIMD128, relaxed SIMD128 and actual Jetson NEON each pass
1,079,239 scalar-reference checkasm cases. Host strict all-target DSP/checkasm
clippy passes on all three paths. NEON strict clippy is blocked by four
inherited unused H.264 macro/import warnings in `mc/generic.rs`; those were
reported to its owner, with no lint weakening or ownership edits.

Matched release SIMD128 codegen removes ten conditional branches (50→40),
replacing them with six additional selects; text shrinks 3711→3669 bytes.
Stack size (256 bytes), vector locals and load/store counts are unchanged.
Matched native AVX2 Novatek decoding keeps identical hashes. Total Callgrind
instructions rise 0.24% (2,273,152,076→2,278,624,863), while luma simulated
branch mispredicts fall 80.4% and whole-decoder conditional mispredicts fall
6.92%; whole simulated I1 misses fall 7.88%. Cache counts can reflect layout.
This exchanges slightly more arithmetic for fewer unpredictable branches.

One matched browser confirmation under the shared timing lock/core14 used
six alternating baseline/candidate pairs per clip, twelve passes per process
with six warmup passes, all-pass reporting and continuous CPU/frequency
monitoring. All 24 hashes match. Paired medians are -1.32% on Novatek (4/6
wins) and -3.45% on our 720p stream (5/6 wins). These are diagnostic loaded-host
results, not precise browser speed guarantees: background load varied
roughly 37–80%, and retained passes still drifted substantially. Evidence is
under `work/decoder-hevc-runs/strong-max/`, including `results.md`, codegen
WAT, native counters, and `browser-confirm/{results.json,summary.txt}`.

This completes the current decoder work. The shared AV1 sixteen-line run
path and direct tap-slice change are already landed (details above/below).
Keep these experiments private, not silently
revived as supported implementations: constant4/8-line IO had inconsistent
browser evidence; two-origin paired HEVC runs were exact but increased code
size/live state and changed narrow-kernel inlining; packed-byte luma and
compact-decision representations regressed earlier tests; chroma paired
stores removed shuffles without a reliable whole-decoder gain. Their source,
profiles and rejection notes remain under `work/decoder-hevc-runs/` and
`work/decoder-cdef/`. The standalone direct tap-slice iteration is already
landed (`fcd3b890`, evidence above). No broader vector-decision framework,
new paired kernel or private decoder pipeline is proposed. Future work
should start from fresh full-decoder profiles and the current owners' APIs.

### Sixteen-line AV1 runs (2026-11-12)

AVX2, NEON and SIMD128 `av1_loop_filter_runs` process sixteen lines through the same
byte-mask/word-smoothing graph, using paired eight-line tiles. Short tails
call the existing edge kernel rather than duplicating its graph. Paired
loads use an explicit loop so AVX instructions remain in the target-feature
caller. Architecture-specific evidence is recorded below (AVX2 and SIMD128)
and in the NEON follow-up under the sparse-filter interface section.

The full AVX2 prototype passed 1,918,214 checkasm cases, including different
decisions in the two halves and short tails. Captured crowd first-picture
and P-frame descriptors (frames37/99) on generated pixels reduce attributed
run instructions 6,746,478→4,716,443 (30.1%) and7,002,510→4,253,654 (39.3%).
The cost model Ir+15·branch-mispredicts+10·I1-misses improves29.1%/39.0%,
although I1 misses rise142→203 /131→184. The run function is11,356 bytes
versus16,527 for the eight-line implementation; the existing edge function
remains14,983 bytes. These are gate-profile generated-pixel kernel results,
not whole-decoder results. They preceded the AVX2-only extraction; its cross-target checks run
at landing. The AV1 driver already uses the run API (`c45c9636`); the owner
should measure these kernels in its actual decoder.

Matched native whole-decode follow-up compares clean `73358923` against
`fe2e441e` (the final wide-filter bundle including checked-view safety),
using the `profiling` profile's release codegen: fat LTO and one codegen unit.
`NC_DSP_ISA=avx2` is forced for both the streaming hash check and Callgrind.
The frozen `crowd_mot17_09.600k.av1.ivf` contains 150 frames at 720p; both decoded
I420 SHA-256 hashes are
`e61af83e3e6b15be8b26988306c3dd1ecd12c244ac45292303be923401cdcc84`.
Output is discarded through `/dev/null`; no decoded video is stored.

| Whole decode metric | Baseline | Final bundle | Change |
| --- | ---: | ---: | ---: |
| Instructions | 3,521,585,192 | 3,399,543,769 | −3.466% |
| I1 misses | 45,462,878 | 47,815,422 | +5.175% |
| Conditional branch mispredicts | 12,480,603 | 11,812,136 | −5.356% |
| Indirect branch mispredicts | 1,092,476 | 1,099,042 | +0.601% |
| Ir +15·mispredicts +10·I1 misses | 4,179,810,157 | 4,071,365,659 | −2.594% |

Inclusive run-kernel instructions fall 459,896,853→319,841,957 (30.45%),
including its old-edge tail calls. The net whole-decoder benefit remains
positive despite increased instruction-cache misses. This is one stream's
instruction/cache simulation, not measured native wall-time or a broad
codec speed claim. Callgrind uses `--cache-sim=yes --branch-sim=yes
--I1=32768,8,64`; each CLI decodes all 150 frames. Preserved binaries, source
and binary hashes, profiles, annotations and driver logs are under
`work/decoder-cdef/decode-avx2-*` in nanocodec-data; provenance is
`decode-avx2-provenance.json`.

`nc-checkasm --bench-av1-runs --isa avx2` runs only the existing AV1 filter
benchmark cases, with exactly the full suite's inputs and timing procedure.
This avoids repeatedly timing unrelated kernels during filter work.

Rejected: the ordinary eight-line AVX2 transpose rewrite18cd2d35. LLVM
already optimized the prior generic transpose to16 operations; the rewrite
increased spills and retained a store loop, regressing attributed filtering
instructions6–11%. It is not included.

The SIMD128 paired transpose follows the full-width byte/word/dword unpack
layout reviewed in dav1d 1.5.4 `src/x86/loopfilter_sse.asm`, then joins
corresponding columns from the two eight-line groups. This keeps the shared
filter arithmetic and tile driver. Preserving independent half-registers in
every shuffle was correct but slow in V8; the new layout intentionally uses
more WASM shuffle opcodes so the JIT can use cheaper native unpacks.

A locked ABBA sweep on host CPU 14, using the focused checkasm entry and
identical generated pixels, reduces paired vertical filtering time by 32–60%.
Against the existing eight-line edge calls, 64-line runs improve 10–18%
horizontally and 10–13% vertically across 4/6/8/14 taps. Sixteen-line cases
are neutral or faster (the flat horizontal eight-tap case is +0.1%). These
include identical reset cost and are **kernel timings, not whole-decoder
speedups**. The post-load-fix baseline and unpack candidate each passed
1,038,472 SIMD128 checkasm cases at 20 iterations. The exact integrated
normal and relaxed builds each passed the same 1,038,472 cases and strict
clippy. Run bytecode grows from 15,073 to 16,075 bytes for cheaper shuffle
lowering; linear-memory vector loads and stores remain unchanged.
Evidence: `work/decoder-kernels/wide-wasm-{baseline1,baseline2,unpack1,unpack2}.log`
and `wasm-wide-investigation.md`. The AV1 owner must measure whole decode on
real pixels using its already-landed run driver.

### Sparse AV1/HEVC filter interface and trace replay (2026-11-12)

`EdgeRun<F> { x, y, lines, filter }` is an ordered list within a plane and
direction. `Dsp::av1_loop_filter_runs`, `hevc_deblock_luma_runs` and
`hevc_deblock_chroma_runs` validate descriptors as consumed, with no dense
map, full-grid clear or separate validation sweep. Invalid later entries
may panic after earlier entries were applied. Zero-length entries are ignored.
The decoder retains all pass scheduling and PCM/lossless sample restoration.
HEVC luma uses `HevcLumaFilter { beta, tc }` per four-line segment; chroma uses
`HevcChromaFilter { tc }` per two-line segment. Split runs when these change;
zero tC remains disabled. Consecutive equal contiguous segments may be merged.

The AV1 owner confirmed this interface matches its driver. Keep the rejected
dense-grid driver disabled: it regressed real-stream instructions by 7.9–11.5%.
The initial run API at `7eb7d819` uses the eight-line/four-line filter kernels.
Shared AV1 smoothing widens with an explicit loop, avoiding outlined per-tap
helpers observed in native assembly. This also applies to existing per-edge calls.

The NEON sixteen-line follow-up (`a834780b`, separate from the initial AVX2
landing) reuses the same filter arithmetic and paired tile driver. Short tails
call the existing edge kernel. Paired loads stay inside the ISA caller, rather
than an outlined `Array::from_fn` helper. Its layout is reviewed against dav1d
1.5.4 `src/arm/64/loopfilter.S` and `util.S`; see `THIRD_PARTY.md`.
The coordinator confirmed the captured crowd720 trace has a true mean of
104.5 lines per run, with common lengths 16 (49k runs), 32 (21k), 8 (19k)
and 64 (11k). The earlier owner summary capped lengths at 64; the files and
parser were correct. Streaming sixteen-line groups therefore covers long
runs without assuming a maximum of 64 lines.
Actual Jetson strict clippy and full checkasm pass **1,918,214 cases**,
including different decisions in each eight-line half and exact-buffer tails.

With the Jetson timing lock held and execution pinned to core 3,
`nc-checkasm --isa neon --bench-av1-runs` compares the sixteen-line run
kernel with the existing eight-line edge kernel using identical generated
inputs and 6,400-byte resets. At 64 lines, horizontal cases improve 7–15%
and vertical cases 17–21% across 4/6/8/14 taps. Flat 14-tap cases measure
911.39 versus 1058.22 ns horizontally and 1100.21 versus 1353.57 ns vertically.
At 16 lines, horizontal cases are mostly neutral (the flat four-tap case is
1.5% slower); vertical cases improve 3–10%. These are one focused locked
sweep, including equal reset cost, **not whole-decoder speed measurements**.
No 14-tap fallback is indicated by these measurements. The NEON run entry's
text shrinks from 10,360 to 6,492 bytes through shared tail reuse.
A matched whole-decoder Jetson follow-up uses base `73358923` (including the
landed AV1 run driver `c45c9636`) plus the common AVX2/shared graph:
baseline `748344dd`, candidate `8a857289`, differing only by the NEON wide
adapter and dispatch. Both use the same gate profile, built with `-j4` and a
6 GiB memory limit. The existing `tools/web/bench.py` native hash/timing
helpers decode the frozen crowd720 600 kbps IVF (150 frames, 1280×720) to
`/dev/null`, under the exclusive Jetson lock on core 3. Three ABBA rounds
measure median native CLI wall time **0.89571 to 0.87686 seconds (-2.10%)**;
best times are 0.89389 to 0.87519 seconds (-2.09%). All six candidate runs
are faster than all six baseline runs. Full I420 SHA-256 matches:
`e61af83e3e6b15be8b26988306c3dd1ecd12c244ac45292303be923401cdcc84`.
This establishes a whole-decode gain for this stream, not a cross-stream
speed claim. No reconstructed pixels were saved.

The subsequent checked-view-constructor safety fix (`afe49dbd`, measured as
`e6dc4493` on the same wide candidate) preserves the gain. Three balanced
old8/wide/safe/safe/wide/old8 rounds give medians 0.896420, 0.877733 and
0.878455 seconds respectively: **wide plus safety is 2.00% faster than
old8 in the gate profile**. This is gate-profile evidence only: gate uses
16 codegen units without LTO; measured production releases use fat LTO and
one codegen unit. Release-profile whole-decode validation is separate.
The safety change versus wide alone is +0.082% median (+0.030% best),
within this run's timing variation. All three full I420 hashes match the
hash above; every final candidate run beats every old8 run. Evidence:
`work/decoder-cdef/decode-neon-safety-{build,ab}.log` under nanocodec-data.

**Production-codegen validation:** matched `release` builds (fat LTO, one
codegen unit), baseline `73358923` versus final wide-plus-safety bundle
`fe2e441e`, preserve the whole-decode gain. Clean embedded revisions were
checked after fresh archive extraction and source-mtime refresh. With
`NC_DSP_ISA=neon` forced for hashing and timing, the same locked core-3,
150-frame crowd720 comparison gives median **0.850394 to 0.838740 seconds
(-1.370%)**, best 0.849755 to 0.837614 seconds (-1.429%), over three ABBA
rounds. Every candidate run beats every baseline run; full I420 hashes
match the hash above. This is native CLI wall time for this stream, including
normal output to `/dev/null`, not a broader codec-speed claim. These are
the release-profile results; the earlier -2.00% figure is gate-only.
Evidence: `work/decoder-cdef/decode-release-neon-ab.log` and
`decode-release-neon-{before,after}-build.log` in that directory.
Artifacts under nanocodec-data: `work/decoder-cdef/wide-neon-checks.log`,
`wide-neon-bench.log`, `decode-neon-ab.log`, `decode-neon-provenance.log`,
and `decode-neon-{baseline,candidate}-build.log` in that directory.

`nc-checkasm --filter-runs FILE --run-dispatch batch|single` accepts the AV1
12-byte records or HEVC text traces (pipe `gzip -dc` to `--filter-runs -`).
It uses generated pixels and reports checksums, with parsing, construction
and reset outside the timer. HEVC single mode means singleton uniform
segments: two-line chroma uses the scalar tail, so merging can also introduce
SIMD. This is not a comparison against the old HEVC edge driver. Each phase
resets generated samples; full-picture vertical/horizontal dependencies and
exempt restoration are not reproduced. Use real decoder measurements for
adoption claims; replay measures kernel behavior on actual edge distributions.

Run/filter validation: AVX2, actual NEON, SIMD128 and relaxed each pass
1,890,062 checkasm cases; bounds-unit and native/NEON strict clippy pass.
First-picture captures from all seven AV1 and seven HEVC traces produce the
same generated-pixel checksum with scalar, native singleton and native batch
calls. Representative AV1 crowd and HEVC Novatek also match in SIMD128.

On the captured AV1 crowd first picture (8,124 runs, 195,104 lines, generated
samples), the smoothing-loop fix reduces attributed `av1_edge` instructions
6,849,829 to 6,007,002 (12.3%); the full per-edge DSP call including validation
falls 7,532,245 to 6,689,418 (11.2%). The common harness including generated
pixels/checksum falls 84,122,293 to 83,279,469 (1.0%). Batch API total is
83,231,184: essentially neutral versus the fixed singleton path, not a large
batching gain. None of these is whole-decoder evidence. Artifacts under
nanocodec-data: `work/decoder-cdef/runs-callgrind.log`,
`run-replay-checks.log`, and `runs-widen-checks.log` in that directory.

### AV1 coefficient reading claimed by av1-coeff-speed (2026-11-12)

The AV1 decoder's coefficient syntax belongs to av1-coeff-speed: `crates/nc-av1/src/decoder/coefficients.rs`
(`read`, `Levels::read`, eob, level map and contexts, signs, Golomb). Target: coefficient reading at or below
dav1d's `decode_coefs` in callgrind, native and WASM, bit-exact. The symbol reader (`decoder_range.rs`) stays
with av1-dec-speed.

### AV1 CDEF claimed by av1-cdef-speed (2026-11-12)

Worktree `~/nanocodec-data/worktrees/av1-cdef-speed` owns AV1 decoder CDEF end to end:
`crates/nc-dsp/src/cdef/` (all ISAs, the `Dsp::cdef_*` entry points and `CdefSource`) and
`crates/nc-av1/src/decoder/cdef.rs`. Goal: CDEF at or below dav1d's instruction count
(1080p 3 Mbit/s: 1.8G vs dav1d 1.3G) natively and in WASM, on AVX2, NEON and SIMD128.
Approach (borrow-and-share brief): a close idiomatic port of dav1d's CDEF (BSD-2): in-place
filtering by 8x8 block row with saved top lines and left columns instead of a plane copy,
the 12-wide padded 16-bit block, primary and secondary taps in one pass, and dav1d's skip
rules, as a shared nc-dsp piece the AV2 CDEF can call too. Others: please do not edit these
files; the AV2 CDEF caller (`nc-av2/src/cdef.rs`) and the AV1 encoder (`nc-av1/src/cdef.rs`)
keep their current `Dsp` API working until they move over.

## VVC and AV2 decoder speed (vvc-av2-dec-speed, 2026-11-12)

Worktree `~/nanocodec-data/worktrees/vvc-av2-dec-speed`, evidence `~/nanocodec-data/work/vvc-av2-dec-speed/`
(`prof/*.cg` callgrind with cache and branch simulation, `scripts/identity.sh` decoded per-frame MD5s,
`scripts/enc_identity.sh` VVC/AV2 Default+Fast encodes, `scripts/wasm_ab.py` interleaved WASM A/B).
Streams: our 720p CBR 600k encodes of crowd_mot17_09 and pan_jaad_0117 (`work/wasm-bench/5b7cbd469b375c27`).

Profile before any change (x86 callgrind, crowd 720p 600k, 150 frames):

| Stage | VVC (7.17G Ir) | AV2 (5.40G Ir) |
|---|---:|---:|
| Deblocking (kernels / control) | 1.63G (1.1G / 0.35G + chroma 0.19G) | 0.98G (kernel 0.46G) |
| Coefficient parsing | 1.31G (0.4G of it Vec growth) | 0.49G |
| Prediction copies + residual add (`recon::store`, `extract`) | 0.85G + 0.29G | 0.22G (`store`) |
| Inter prediction | 0.70G | 0.56G |
| memset / calloc / memcpy (all callers) | 0.75G / 0.39G / 0.33G | 0.57G / 0.22G / 0.35G |
| CLI output copy | 0.25G (and pool drained: 0.15G calloc) | 0.44G (`Picture` clone) |
| SAO / ALF / CDEF | 0.29G / 0.50G / - | - / - / 0.92G |

Landed (all bit-exact: our per-frame MD5s, VVC/AV2 encodes unchanged, landing conformance against
VVdeC + FFmpeg and avmdec + dav2d, VVC 8-bit Main official 9/9):

| Commit | Change | VVC Ir | AV2 Ir |
|---|---|---:|---:|
| 1d6c121b | CLI writes the decoder's shown window (`push_nal_shown`, AV2 `decode_shown`); VVC pool recycles again | -3.5 % | -8.2 % |
| 14d1f75b | VVC inter CUs predicted straight into the picture (`inter::predict_cu_view`), residual added in place; coefficient grids sized to the block, levels collected in one allocation | -18.5 % | |
| 971a9180 | VVC SAO by CTU row band (band copy, row above from the band before) instead of a whole-picture clone | -3.2 % (D1 -14 %) | |
| 0042ac6c | VVC DC-only blocks add a constant (tested against the inverse); dependent-quant indices sized to the block | -2.1 % (D1 -15 %) | |
| a9614d08 | AV2 inter prediction into the picture (`predict_into`); deblocking map kept in the workspace; window scratch sized to the block | | -4.9 %, -3.2 % |
| (this) | AV2 edge map only grows; VVC ALF padded copy without zeroing; both codecs' out-of-picture windows through the shared `nc_dsp::emulate_edges` | -1.2 % | -1.4 % |

Totals: VVC 7.17G -> 5.28G Ir (-26 %), I1 misses 55.9M -> 43.8M, D1 misses 88.5M -> 50.4M; AV2 5.40G ->
4.50G (-17 %), I1 27.7M -> 27.4M, D1 64.7M -> 46.2M. WASM decode (node, SIMD128, core 14, best of 5
interleaved rounds, ms/frame decode only): VVC crowd 5.72 -> 4.61, pan 5.77 -> 4.74 (-18 to -19 %); AV2
crowd 4.14 -> 3.99, pan 4.30 -> 4.13 (-4 %; AV2's biggest step, the output copy, was CLI-only: the
browser already used `decode_shown`). WASM I420 hashes equal the native decoder's.

Tried and dropped: AV2 vertical edges in 64-row bands (every edge column of a band before the next):
+1.2 % Ir for more kernel calls, deblock D1 read misses -17 % but write misses up, net -0.6 % D1. Not landed.

Remaining (by share, after the above): VVC deblocking 1.63G (31 %: luma in-place kernel 1.1G is nc-dsp,
for Astra; control 0.35G should move to the shared `EdgeRun` API so the kernels batch runs), coefficient
parsing 0.8G (port the 64-bit-window CABAC and VVdeC's context derivation), ALF 0.5G, inter 0.5G. AV2:
deblock 0.96G and CDEF 0.92G (row bands just behind decode, and the AV1 grid/`EdgeRun` drivers), per-TU
coefficient zeroing 81M (needs `read_typed` to return the eob and zero only what it wrote), `BlockState`
per picture 35M. Kernel requests for Astra: an in-place i32 residual add (`Residual32` onto the picture,
so AV2 inter transforms need not copy their prediction out first); VVC luma deblocking cost per edge.


### Shared CABAC engine: VVC on hevc-cabac-speed's `nc_common::cabac` (agreed 2026-11-12)

VVC will not get a third engine. vvc-av2-dec-speed moves `nc-vvc/src/decoder_cabac.rs` onto
hevc-cabac-speed's `nc_common::cabac::CabacReader` once it lands: H.266's two-rate model keeps its own
context (`contexts.rs`), takes `CabacReader::range()` to derive the LPS range (§9.3.4.3.2:
`((q >> 2) * (range >> 5) >> 1) + 4`, `q` the 8-bit mixed probability folded below one half) and calls `decide_lps(lps)`;
bypass runs use `bypass_bits` / `bypass_unary`, termination `terminate`, and malformed data is
reported once per slice through `overrun()` instead of a `Result` per bin. Requests to hevc-cabac-speed:
keep `range()` and `decide_lps` public and inlined; nothing H.266-specific is needed in nc-common.
ALF needs no new work: the AVX2 filter is ~1.6 instructions per luma sample and the classification
~0.7 (VVdeC's layout already: 16 columns per vector, symmetric tap pairs).
### VVC luma and AV2 line deblocking kernels: vvc-av2-dec-speed (claimed 2026-11-12)

vvc-av2-dec-speed owns `crates/nc-dsp/src/vvc_deblock/` (luma in place: AVX2, NEON, SIMD128, scalar
reference, checkasm) and then the AV2 `Dsp::av2_deblock_line` kernels (`deblock/av2*.rs`, `av2_chunk`),
porting VVdeC's (BSD-3-Clause-Clear) SIMD deblocking layout and reusing the AV1 kernels' structure
where AV2's filters match. The per-edge call form (`vvc_deblock_luma_edge` / `_segment`) stays;
EdgeRun batching waits for Astra's wider kernels. Others: please do not edit these files meanwhile.


Progress (later on 2026-11-12), callgrind crowd 720p 600k VVC / AV2:

| Commit | Change | Effect |
|---|---|---|
| 20cf76be | VVC coefficient walk skips the writer's source scans when reading (`Bins::READS`) | VVC 5.28G -> 5.15G |
| 42b6d2b2 | VVC luma kernel: a segment-uniform filter applies without lane masks; mixed segments blend only the positions each filter changes | VVC 5.15G -> 4.97G (luma kernels 0.80G -> 0.62G); checkasm AVX2, SIMD128, NEON (Jetson) |
| 8ea8c310 | VVC CABAC on the shared `nc_common::cabac::CabacReader` (`range` + `decide_lps`) | Ir +0.5 %, branch mispredicts -14 % (bin path 3.26M -> 1.19M) |

Tried, not kept: VVdeC's deblocking order (scalar decisions straight from the plane, no vector
loads for edges left alone): +6 % VVC Ir, since nearly every edge is filtered and the lane-parallel
decision terms of 8 lines cost less than two scalar lines per segment.

AV2 `av2_deblock_line`: a short last chunk of a line now goes batched as the last full chunk's
span, earlier segments masked off (AV2 4.50G -> 4.48G Ir; the scalar segment path, 0.1G, is gone).

Next (for whoever continues): AV2 lines within
`AV2_DECIDE_REACH` of the picture border still go segment by segment, which needs a kernel that
masks the outer reads; AV2 edge marking (`deblock/edges.rs` `mark`, ~0.3G: six block walks per
picture, one per plane and direction, could share one walk); AV2 CDEF onto av1-cdef-speed's shared
CDEF once it lands; VVC ALF needs nothing obvious (~1.6 Ir per luma sample).

### AV1 loop restoration: av1-lr-speed (claimed 2026-11-12)

Worktree `~/nanocodec-data/worktrees/av1-lr-speed` owns AV1 decoder loop restoration end to end:
`crates/nc-dsp/src/av1_restoration/` (Wiener and self-guided kernels for AVX2, NEON, SIMD128 with
scalar references and checkasm; the stripe driver) and `crates/nc-av1/src/decoder/restoration.rs`.
Starting point (SVT-AV1 preset 8 crowd 720p 1.2 Mbit/s, compound + LR, 150 frames): our decode
7.74G Ir vs dav1d 2.45G; `restoration::apply` 2.27G self / 2.53G inclusive, dav1d's LR 71M
(`--inloopfilters norestoration` difference). Approach: a close idiomatic port of dav1d 1.5.4's
(BSD-2) looprestoration: in place by 64-row stripe from a padded stripe window, Wiener as 7-row
ring of 16-bit horizontal rows, self-guided as row box sums, A/B and filter rows; row kernels in
nc-dsp behind `Dsp`, control in safe code. Others: please do not edit these files meanwhile.

Landed (bit-exact against dav1d and aomdec on SVT-AV1 preset 8 and libaom good-quality LR streams,
720p and 1080p, x86 and Jetson; libaom vectors 176/176; checkasm avx2/neon/simd128 incl.
`check_av1_restoration`):

| Commit | Change | SVT 720p restoration Ir | libaom 720p (Wiener + SGR) |
|---|---|---:|---:|
| 749e2849 | dav1d's in-place stripe design; Wiener and self-guided row kernels (scalar, AVX2, NEON, SIMD128) | 2.53G -> 205M | 1.14G -> 147M |
| 5e2b3e9a | `Av1LrScratch` kept by the decoder (no zeroed allocations per frame); unchecked Wiener rows, 32/16-wide vertical; SGR weights inlined | -> 141M | -> 80M |

dav1d's LR on the same streams: 71M / 30M Ir (about 2.3 instructions per Wiener pixel, its fused
`.hv` rows). Jetson wall time, SVT 720p 150 frames: 1.44 s -> 1.27 s (dav1d 0.80 s); LR is now
about 3 % of our decode there. Remaining LR gap (~70M): one kernel call per row and pass (about 130
instructions of call overhead each, 31M) and the unfused h/v passes; a region-level Wiener kernel
with dav1d's hv fusion would close most of it. Scheduling LR just behind CDEF needs the CDEF band
pipeline (av1-cdef-speed) to expose its bands; LR keeps its own stripe window, so it can move there
without kernel changes. AV2: our decoder has no LR yet (AVM's LR is non-separable Wiener /
PC-Wiener plus SGR); its self-guided part could reuse the box-sum, A/B and filtered-row kernels.

### AV1 inverse transform: speed-audit (claimed 2026-11-12, coordinator)

speed-audit owns `crates/nc-dsp/src/av1_inverse/` and the AV1 path of `Dsp::av1_inverse_add`:
a close port of dav1d's itx (BSD-2-Clause) design: EOB-driven zero regions for every size and type, a
DC-only path, row/column passes with intermediate clamping, AVX2, NEON and SIMD128 with a scalar
reference and checkasm, bit-exact with libaom (176/176 vectors, our streams, landing conformance).
The 1-D graphs and the 2-D driver are being kept codec-neutral so the AV2 and VP9 inverses can share
them later; VP9's inverse stays with vp9-dec-speed (claimed above) until its owner opts in. The only
nc-av1 change is at the transform call site (`decoder/tile/residual.rs`), coordinated with
av1-dec-speed. Others: please do not edit `av1_inverse/` meanwhile.

Step 1 restores Astra's deferred EOB row bound and DC-only path (2d8f40ba, 6f0798c3, 7a140f14,
reverted by 3248194e). The libaom golden mismatch was the fixture's metadata: its low-triangle
trials gave every type the 2-D end of block (36), but `H_*`/`V_*` scan column- or row-wise, so the
end of block of the same triangle is `7 * coded_height + 1` / `7 * coded_width + 1`. With those the
expected hashes are unchanged (libaom ignores the end of block). `nc-av1`'s `inverse_bounds` test
now checks `av1_inverse_nonzero_rows` against the real scan tables for every size, class and end of
block.
### AV1 coefficient reading: what AV2 can reuse (av1-coeff-speed, 2026-11-12)

`nc-av1/src/decoder/coefficients{.rs,/levels.rs}` now follow dav1d `decode_coefs` (see
av1-decoder.md "Coefficient reading against dav1d"). AV2 (AVM) uses the same 2-D neighbour
template (right, below, below-right, two right, two below) but region-dependent clips (3 or 5),
low-frequency regions and TCQ parity, so its contexts cannot be shared as code. The parts that
carry over, for the AV2 owner:
- the unpadded level map (index = storage position, two zero columns), valid because default
  scans run by anti-diagonal; `levels.rs`'s `unpadded_maps_read_the_same_neighbours_as_padded_ones`
  test is the proof to copy for AVM's scans;
- masked map indices and strides (`AT_MASK`, `STRIDE_MASK`) and zero-extended per-size offset
  tables, which remove every bounds check from the level loop;
- the token chain through the coefficient buffer (`token << 11 | next nonzero position`), so
  the sign/remainder pass walks only nonzero coefficients and the buffer stays zero between
  blocks;
- DC read after the AC loop, and the DC sign context derived only for a nonzero DC.
Nothing was moved to a shared crate: a generic driver over two context models would add an
abstraction layer in the hottest loop of both decoders for little shared code.
### AV1 CDEF step 1 (av1-cdef-speed): shared band driver, AVX2 direction search

- `nc_dsp::{CdefLines, CdefSets, CdefStrengths, CdefUnit, Dsp::cdef_filter_band}`
  (`nc-dsp/src/cdef/band.rs`): dav1d `cdef_brow` structure, shared for any codec with
  AV1's 8x8 units and 64x64 strength sets (**AV2 owner: `nc-av2/src/cdef.rs` can switch to
  it**; it removes the whole-plane `fill_from` copies). Picture filtered in place one 64-row
  band at a time from per-plane line buffers (band + 2 rows each side; `CdefSource` gained
  `drop_rows_before`), each unit's direction, luma and U+V together (U and V share one
  AVX2 two-block call), kernel arguments resolved once per frame (`CdefSets`).
- AV1 decoder: the coded-unit map is a byte mask per filter block and unit row (dav1d
  `noskip_mask`); bands list only coded units of filter blocks whose set filters.
- `cdef/direction_avx2.rs`: dav1d's `cdef_dir_8bpc` layout (row k / row 7-k in the two
  halves, no transpose, `phminposuw` best direction): 309 -> 164 instructions per call.
  The 128-bit search (NEON, SIMD128) keeps its own trait, `simd::DirectionLanes`.
- Callgrind CDEF (inclusive): crowd 720p 600k 988M -> 819M (dav1d 787M); 1080p 3M
  1712M -> 1344M (dav1d 1333M). Exact: 7 bench streams, 176/176 libaom vectors,
  checkasm AVX2 + SIMD128 incl. a new band-driver check against a per-block oracle.
  Jetson (jperf, whole decode): crowd 720p cycles -4.2 %, 1080p -2.6 %, instructions -0.8 / -0.7 %.
- Jetson PC samples (crowd 720p): CDEF 27.0 % of our decode (no `fill_rows_to` memcpy left;
  was 4.4 %) against 37.1 % of dav1d's: about 392M vs 448M cycles, so NEON CDEF is below dav1d.
- Step 2: chroma geometry checked once per band, `CdefSource` keeps its end row (no division
  per call): crowd 720p 799M, 1080p 1308M (dav1d 787M / 1333M).
- Tried and dropped: staging filtered blocks one unit row behind (no line buffer, kernels
  reading the picture): the per-block write-back cost more than the bulk row copy (x86 crowd
  720p CDEF 799M -> 897M). A port of dav1d's NEON `cdef_find_dir` (a horizontal add per row, no
  transpose): Jetson decode +0.9 % instructions, +0.8 % cycles against the 128-bit generic.
### HEVC centered prep: approved atomic decoder correction (12 November 2026)

The HEVC owner approved landing the centered prep format and the decoder caller
switch together. This supersedes the earlier compatibility-only/waiting notes.
The shared `predict_compound(HevcLuma/HevcChroma)` output now stores
`predSamplesLX - 8192`; scalar and every SIMD dispatch use the same format.
`hevc_weighted_prediction_centered` restores the bias algebraically in the
rounding term. The existing uncentered weighting API is unchanged for VVC's
inter/CIIP consumers. The HEVC decoder's sole weighting caller switches in the
same commit; its public `inter::predict_samples` documentation specifies the
centered representation.

The owner's decoder regression uses the half/half tap-sign pattern whose
unbiased prediction is 33150. Both lists predict it, so output must saturate to 255
(the old wrapping storage produced 0). Checkasm replaces the compatibility oracle
with independent i32 filter/weight equations, checking extreme positive/negative
prep and default/explicit uni/bi weighting; complementary extrema combine to 128.
The existing all-phase, guarded-stride scalar/SIMD prep checks remain.

The HEVC owner retains future fused second-list prep-and-average work and will
verify external decoder identity/conformance after this atomic correction lands.
No VVC intermediate-format conversion is part of this change.
- AV2 on the shared driver (`nc-av2/src/cdef.rs` `filter_picture`, encoder reconstruction and
  decoder): same unit selection, the band driver instead of whole-plane copies and per-plane
  passes. Identical AV2 streams (Default, AV2 Fast) and decodes; x86 callgrind AV2 crowd 720p
  600k: CDEF 849M -> 755M, decode 4.974G -> 4.859G (-2.3 %).

### AV1 CDEF in WASM (av1-cdef-speed, 2026-11-12 late)

Measure WASM on the timing cores, not under load: `tools/dev/host-timed.sh` with `taskset -c 14
node tools/web/bench-runner.mjs decode ...` (interleaved best of N; scripts `wasmab.sh`,
`wasmcg.sh`, `prof.py` under `work/av1-cdef-speed/`). A node `--cpu-prof` on core 14 (crowd 720p
600k, head ad464ef5): CDEF is 23 % of WASM decode: `simd128_interior::block::<8>` 7.4 %,
`find_dir` 5.9 %, `block::<4>` 5.2 %, `cdef_filter_block_at` 1.6 %, `fill_rows_to` 1.1 %, band
driver 0.9 %. The 2.9 % for the line-buffer copy seen earlier was load noise (that profile ran at
load ~45).

- Tried and dropped: line buffers at the plane's stride, filled by one copy per band instead of
  one per row: WASM 3.21 -> 3.24 ms/frame (720p), 11.93 -> 12.13 (1080p) on core 14. Note that
  callgrind counts glibc's `rep movsb` (large `memcpy`, also V8's `memory.copy`) per byte, so
  instruction counts mislead for copy-size changes; time them.
- Not done, by value: (1) deblock and CDEF interleaved per superblock row (dav1d
  `filter_sbrow`): CDEF then reads rows still in cache from the deblocker instead of a
  deblocked 720p/1080p picture that left L2; the band driver already takes one band at a time,
  but the deblock driver (av1-dec-speed) must hand over a band once the next band's deblocking
  has finished touching its bottom rows. (2) The SIMD128 kernels sit near their op floor:
  `find_dir` about 260 v128 ops (the 8x8 transpose is 24 of them; a byte transpose before
  widening or dav1d's NEON layout cost as much), the 8x8 filter about 195 ops per two rows,
  dominated by the nine-op byte constraint per tap.
- Landed: SIMD128 `block4_pair` (U and V of a unit in one call, one after the other: call,
  strength set-up and direction dispatch paid once). Core 14, best of 7-9 interleaved: crowd
  720p 3.17 -> 3.16 ms/frame, static 720p 2.305 -> 2.288, 1080p 3M 10.88 -> 10.81 (-0.3 to
  -0.7 %); identical I420 on the 7 bench streams, checkasm SIMD128 1,975,829 cases. The same
  entry is a candidate for NEON (also one 4x4 per vector).

### Shared inverse transforms (AV1, VP9, AV2): shared-itx (2026-11-12, coordinator)

shared-itx (worktree `~/nanocodec-data/worktrees/shared-itx`, evidence `work/shared-itx/`:
`cg.sh` callgrind decode runner, `fnsum.py` per-function totals) takes over speed-audit's claim above
and owns the shared inverse-transform kernels of AV1, VP9 and AV2 in nc-dsp (`txfm/*inverse*`,
`av1_inverse/`, `vp9_inverse/`, `av2_txfm/` inverse paths, `constant_add/`). VP9 decoder plumbing
stays with the VP9 owner (vp9-dec-speed2), which also has the VP9 eob classes (the `(rows, columns)`
extent API and `txfm::sparse_lanes`) in flight in its worktree: those land from there; this agent
does not duplicate them.

Predecessor's plan and code map (speed-audit, 21:15):

- **Where the time is** (x86 callgrind, 1080p): the AV1 inverse kernels take 3.5–5.5 % of decode;
  the Jetson's "transform_block 11–15 %" is mostly the coefficient reader inlined into it. VP9's
  residual path is 566M instructions against libvpx's 272M, mostly inverse plus add.
- **Code map:** AV1 square `DCT_DCT` in `txfm/` (`dct.rs` generated graphs, `narrow_inverse.rs`
  16-bit drivers); other AV1 sizes and types in `av1_inverse/generic.rs` (32-bit `I32Lanes`; ADST
  and identity in `one_d.rs`); VP9 in `vp9_inverse/packed/` with the oracle `vp9_txfm.rs` (libvpx
  `WRAPLOW` stage wrapping, not AV1's clamps: a shared core takes the stage rule as a parameter);
  AV2 in `av2_txfm/` (integer-matrix DCTs, `typed*.rs`, `avx2_paired.rs`).
- **Plan:** (1) VP9 eob classes on the packed kernels; (2) a dav1d-style 16-bit-lane core
  (`pmaddwd` pairs + rounding shift by 12, per-codec stage rule, 8 lanes SSE/NEON/SIMD128, 16
  AVX2) for every 1-D size and type; (3) AV1 2-D drivers on it (zero regions from
  `av1_inverse_nonzero_rows` plus a column bound, fused add), replacing `generic.rs`'s 32-bit path;
  (4) AV2 on the same core, keeping its typed and secondary-transform layers.
- **Validation:** `cargo-capped test --release -p nc-checkasm --test integration av1_inverse`
  (libaom golden); `NANOCODEC=<target>/release/nanocodec tools/ci/av1_conformance.sh` (176);
  checkasm on every ISA (WASM via `tools/ci/wasi-run.mjs`, NEON on the Jetson);
  `tools/ci/vp9_conformance.sh` (303); callgrind decode instructions; Jetson `jdec.py`.
- **Landing:** re-applied deferred inverse work names both deferrals in `Reverts:` (3248194e,
  8b0abb24).

**Landed here (step A, with speed-audit's step 1):**

- `txfm/narrow_inverse.rs` is generic over the lane count (`NarrowLanes::LANES`, 8 or 16; shuffles
  stay inside 8-lane groups) and also serves 8x8 (`idct8`, row shift 1; `range_probe` now proves
  `idct8` too). New `txfm/avx2_inverse.rs`: AVX2 16-bit lanes, `Narrow16` (256-bit, sixteen
  transforms per batch) for 16x16/32x32/64x64 and their EOB-sparse forms, `Narrow` (128-bit) for
  8x8. NEON and SIMD128 now run 8x8 on their 16-bit lanes too. The L1 guard and the exact 32-bit
  fallback are unchanged, so every input matches libaom.
- `constant_add/`: the DC-only residual add as saturating byte add/subtract (16 samples per
  instruction; AVX2, NEON, SIMD128, scalar). AV1's DC-only path uses it. VP9 (`nc-vp9` `recon.rs`
  `add_constant`, scalar), H.264/HEVC (`codec_txfm::generic::add_constant`, widening) and AV2
  (`block_coder::add_constant_residual`) have the same shape: their owners can switch to it
  (it is `pub(crate)` in nc-dsp; a `Dsp` entry point is a one-line wrapper when a decoder wants it).

Measured (callgrind, `crowd1080.3000k` 150 frames, x86; decode instructions excluding the CLI's
`--frame-md5` hashing; decoded frames identical): AV1 inverse kernels on our stream 436M -> 247M
(3.8 % -> 2.2 % of decode; 16x16 204M -> 88M, 8x8 114M -> 99M, DC-only 68M -> 34M), on SVT-AV1's
stream 535M -> 274M (7.7 % -> 4.1 %; 32x32 sparse 285M -> 127M); whole decode -1.6 % / -3.5 %.
NEON lib tests and checkasm pass on the Jetson.

**Step B (non-DCT and rectangular AV1 on the 16-bit drivers).** NEON and SIMD128 already ran
16x16–64x64 `DCT_DCT` on 16-bit lanes (eight per 128-bit register, the most those ISAs hold; AVX2
now uses sixteen). `narrow_inverse` is now a `W`x`H` driver over the kernel pair
(`narrow_inverse::Inverse`: kernels plus the nonzero row/column extent), so every AV1 size with both
sides at least 8 and every type defined there (DCT 8–64, ADST/flipADST 8/16, identity 8–32) runs on
16-bit lanes on all three ISAs; `one_d`'s ADST8/16 and identity graphs are generic over
`InverseLanes`. Each kernel has its own proved L1 guard (`l1_limit`, checked by `range_probe`): DCT
and ADST 23000, identity 16383/11583/8191 (8/16/32). 2:1 rectangles prescale with the rounding Q15
multiply. Sizes with a 4-sample side stay on the 32-bit generic driver (ADST4 has no stage clamps).

Step B measured where it matters (b28e4fc7 vs its parent 69d13602; decoded frames identical on
both platforms). Jetson, `tools/dev/jperf.py --rounds 3` under `jetson-timed.sh`, release builds:
SVT-AV1 crowd 1080p 3000k instructions 8.287G -> 8.248G (-0.47 %), cycles 3.378G -> 3.364G
(-0.41 %); our crowd 720p 600k -0.05 % instructions, +0.05 % cycles (neutral: our encoder emits only
square `DCT_DCT`, which step A already covered). WASM (SIMD128 module, callgrind on `node
--no-liftoff --single-threaded tools/web/bench-runner.mjs decode`, whole run including the RGBA
hand-off): our 720p 9.5457G -> 9.5451G, SVT 1080p 18.325G -> 18.331G (+0.03 %): neutral. These
transform types are about 1 % of an SVT decode, so step B is a small Jetson win and no WASM win;
the larger NEON/SIMD128 transform change was step A's 8x8 (274430de).

**Next:** 4-sample sides (4x4..16x4) on 16-bit lanes need an ADST4 range proof and a 4-lane
batch layout; AV2's matrix DCT is a different arithmetic (HEVC-like partial butterflies, already
`pmaddwd`-paired on AVX2): low priority per the coordinator.
**Next:** AV1 non-square and non-DCT types (`av1_inverse/generic.rs`, 32-bit) onto the 16-bit
drivers (ADST4/8/16 and identity need their own range proofs; SVT streams use them); AV2's
matrix DCT is a different arithmetic (HEVC-like partial butterflies, already `pmaddwd`-paired on
AVX2), so "AV2 on the same core" means the shared 16-bit lane types and drivers, not the graphs.

### HEVC SAO source buffer (hevc-wasm-speed, 2026-11-12)

Claimed by hevc-wasm-speed (coordinator, Astra informed): HEVC SAO's edge offsets classify from a band-sized
buffer (the CTB row, one line above, one below; `dec/sao.rs` `Work`) instead of a picture-sized copy of the
deblocked planes; the row above comes from the previous band's saved last line. `Dsp::sao_edge_apply`'s
contract is unchanged (input and output windows of the band's rows). WASM decode-only (relaxed, core 14,
5 rounds): Novatek -7.5 %, Hanwha 4K -2.5 %, our 720p/1080p within noise. A rolling-line kernel (previous and
current line plus each CTB's left column) would save the remaining band copy; not needed while this holds.
### Shared kernel: Gram rows (av1-lr-enc, 2026-11-12)

`Dsp::gram_rows` (`crates/nc-dsp/src/gram/`): the packed Gram matrix of up to
16 i16 rows (least-squares filter statistics), scalar + AVX2/NEON/SIMD128,
checkasm `check_gram.rs`. Used by the AV1 encoder's Wiener restoration
search; any symmetric least-squares filter fit (e.g. ALF-like statistics)
can share it.


### HEVC decoder: state at hand-over (hevc-wasm-speed → hevc-dec3, 2026-11-13)

Landed by hevc-wasm-speed (all bit-exact: HEVC conformance 136/136, the five Antare clips against their
`.framehash`, x265 B streams and our streams identical to FFmpeg): bi-pred through `predict_compound` (8f12bf88),
CTB-row in-loop filters (23f99a36), DC-only residual and CLI recycling (65c51fa2), branch-free SAO band, per-side
availability, no per-picture clearing (3235aa33, f21003cc), CABAC byte-indexed tables, chroma deblock loop, AVX2
16-lane weighting (7c9bc62e), shared output pictures (9a712333), 32-px border, centred prep with Astra (762c0c66),
fused bi (84278ce8), intra into the picture, intra motion on the TMVP grid, uni fast path (b086de4f), SAO band
buffer (f33f2119).

Tools (all under `~/nanocodec-data/work/hevc-wasm-speed/`): `streams/` (Antare clips as Annex-B, `*-150.hevc`
excerpts, x265 B encodes, our 720p 600k / 1080p 3M), `scripts/framehash.py BIN streams CLIPDIR` (per-picture
SHA-256 against the `.framehash` files), `scripts/identity.py BIN STREAM...` (ours vs FFmpeg, piped),
`scripts/ntime.py CPU ROUNDS BIN[,BIN2] STREAM...` (native vs `ffmpeg -threads 1`), `scripts/wtime.sh CPU ROUNDS
PKG,PKG2 STREAM...` (WASM decode-only via bench-runner; label column is the pkg dir's last component, so order
the A/B by line parity), `scripts/ir.sh BIN TAG STREAM...` (callgrind totals), `scripts/cpuprof.py` (node
`--cpu-prof` self time). WASM probes: rebuild nc-web with `#[inline(never)]` on the functions to split (see the
Novatek probe below), never commit them. `pkg-base` = WASM at abcf696b (Antare's "ours").

Last WASM measurements (relaxed, core 14, 5 interleaved rounds; Antare's own numbers from their retest):
our 720p 2.28 ms (Antare 1.84 on their machine; their run of our abcf696b 1.98 = our 2.48 here, so scale ~0.80),
our 1080p 8.9 (6.38), Novatek 13.8 → ~12.8 after the SAO buffer (7.9–8.4), x265 1080p B and 4K B well ahead.
Re-time all five rows with the current head (scaled by our base ratio, as in `docs/results/wasm-speed.md`).

Novatek WASM probe (self time, before the SAO buffer): `decode` (parse, inlined) 21 %, display conversion 16 %,
`sao::apply_band` 6.1 % (now buffer-fixed), `block` 6.4 %, `quadtree` 5.3 %, `prediction_unit` 5.2 %, MC kernels
~10 % (CABAC agent), deblock luma kernel 3.8 % (Astra), `deblock::strength` 2.5 %, `boundary_strengths` 1.9 %,
`available` 1.8 %, `PictureState::fill` (CU block info) 2.5 %, `mark_edges` 1.0 %.

Open items for hevc-dec3: deblocking strengths and loop overhead (tried and dropped: edge bit maps, one-pass
vertical+horizontal scan, the EdgeRun driver, all ≥ 0 % worse; the driver patch is at
`~/nanocodec-data/work/hevc-wasm-speed/hevc-deblock-runs-driver.patch` for when Astra's 16-line kernels land);
per-CU block-info fill and edge marking; `prediction_unit` / MC placement (one `Dsp::predict` per plane per
piece; per-call checks at three levels); SAO band offsets could use Astra's `Dsp::sao_band_apply_masked`
(the decoder still has its own branch-free scalar `band`). Timing on the PC is noisy (load 20–60): use
callgrind for native A/B and interleaved WASM rounds, and run every cargo build through `cargo-capped`.
### AV1 third-party-only tools: av1-lr-speed (claimed 2026-11-13)

On third-party streams the unowned gap is warped motion and the compound masks. On the SVT
preset 8 crowd 720p stream, `av1_warp` (scalar) plus `warp_samples` cost 72M Ir; dav1d's warp
costs about 5M. On a libaom good-quality 720p stream, `av1_warp` alone is 929M of our 2.71G, while
dav1d's warp is about 55M and its whole decode 908M. The wedge / difference-weight masks
(`av1_blend_mask` plus `Av1Mask::weight`) cost 165M there; dav1d's `w_mask` and `blend` cost under
10M. av1-lr-speed owns `crates/nc-dsp/src/av1_mc/warp.rs`, `warp_kernels.rs`, `blend.rs` and
`mask.rs` and their decoder call sites. The work is an 8x8 warp kernel (dav1d
`warp_affine_8x8`), then mask blending and the mask build (dav1d `blend`, `w_mask`). Other gaps
on these streams belong to their owners: motion-field projection, MC/compound and the temporal
MV stack to av1-dec-speed; coefficients to av1-coeff-speed; CDEF to av1-cdef-speed; deblock to
Astra.
### AV1 deblock + CDEF per superblock row: measured, not landed (av1-cdef-speed, 2026-11-13)

Built and verified exact (7 bench streams, 176/176 libaom vectors): `PlanePass` built the same runs,
a `DeblockBands` split them into 64-luma-row bands (vertical runs cut at band boundaries), and the
decoder deblocked band b then ran CDEF on band b − 1 (frames with loop restoration kept the
whole-frame order). No change to block decoding, so `TemporalField::project_rows` and the other
per-superblock work are untouched. Results against ad9e0112:

- Jetson (jperf, 5 rounds): cycles crowd 720p -0.13 %, pan -0.01 %, static -0.28 %, 1080p 3M
  -1.49 %; instructions +0.3 to +0.5 % (more, shorter runs and the band bucketing).
- WASM on core 14 (interleaved best of 5-9): 1080p 3M +4.8 to +5.7 % slower, 720p within ±2 %
  (crowd -0.7 / +1.9 %, pan -3.5 %, static +2.1 %).
- x86 callgrind (1080p): deblock + CDEF +140M instructions (`av1_loop_filter_runs` +62M from
  split runs), L1 data misses -8M; a 720p picture (1.4 MB) already stays in the Jetson's 2 MB L3,
  so the cache gain is small.

Not landed: no WASM gain and a WASM loss at 1080p. What would make it pay: deblocking runs built
per band in the first place (no splitting, no bucketing pass), and interleaving with the block
decode itself (dav1d filters each superblock row right after decoding it), which needs the AV1
owner's tile loop.

### VVC encoder edge loads retain ISA features (2026-11-13)

Candidate `a3792f2c`, based on clean `f6c4eac0`, changes only the eight-row
load construction in shared `vvc_deblock/inplace.rs::load_full`: an explicitly
initialized array and loop replace `array::from_fn`. The public API, checked
indices, transpose, arithmetic, scalar reference and write footprint are unchanged.
This shared loader serves both encoder and decoder callers; the motivating
profile is the fresh crowd encoder profile, not historical decoder timing.

The x86 closure was outlined outside the target-feature caller and invoked
`_mm_cvtepu8_epi16` separately eight times. The replacement removes that helper.
Matched release (fat LTO/one CGU) checker workload, AVX2, one iteration:

| Inclusive instructions, including helper calls | Before | After | Change |
| --- | ---: | ---: | ---: |
| VVC luma edge | 10,343,620 | 9,839,328 | −4.88% |
| VVC extended luma edge | 17,732,788 | 16,883,956 | −4.79% |

Do not add the removed helper's 3,534,000 instructions to these inclusive
figures. These are fixed checkasm kernel workloads, not whole-encoder gains.
Luma-edge text shrinks 11,855→11,772 bytes and stack references 560→542;
its own stack grows 32 bytes, but the removed helper used 136 stack bytes plus
saved registers. No memset call is introduced. The exactness workload is
identical on both binaries.

Actual NEON release checkasm passes 1,085,516 cases and strict all-target clippy.
Its edge/extended text sizes, instruction counts, instruction-type counts and
stack/memory-reference counts are unchanged (register allocation/order differs).
NEON had already inlined the closure, so no NEON speed claim is made.
Native AVX2 also passes 1,085,516 cases and strict release clippy.
Ordinary and relaxed SIMD128 each pass 1,085,516 cases and strict release
clippy. Matched ordinary WASM edge/extended bodies retain 8,800 operations
and identical instruction-type counts; branch/local ordering differs. No
new helper or memory-operation growth is observed. This is codegen neutrality
evidence, not a WASM timing claim.

Actual Jetson release CLI candidate and frozen clean baseline produce identical
compressed VVC bytes for 1/40 frames of crowd_mot17_09 at 1280×720p30, default
preset, QP 44, intra period 300, temporal layers 1, forced NEON. Source SHA256:
`9551ebd7c9866acb1c6bdd6faa49e3eae2bffd59c12ba823f2f91fcfd6340de5`.
Compressed 40-frame SHA256:
`f0aafe0ccdd9bba955ece88752f4af98cdd5fddb59e77d7194f4e38491421332`.
No decoded/reconstructed video was written.

Artifacts under nanocodec-data `work/decoder-cdef/`: `vvc-load-{before,after}`
checker binaries, Callgrind/annotated profiles, symbol/assembly dumps and build
logs; `vvc-load-neon-identity.log`. Remote exact snapshots/binaries/logs remain
under `work/decoder-cdef-neon/vvcload/`. Build/check stages use -j4, 6 GiB/no swap
and bounded scopes.

## Astra: VP9 token block-plane setup — 2026-11-13

Claimed `feature/vp9-token-plane-astra` from `0f2a708b` after CDEF trials produced no adoptable whole-encoder win. Read the parked `vp9-dec-speed3` salvage; do not cherry-pick its broad restructure. First confirm current per-transform setup cost, then hoist invariant coder/scan/dequant/context setup for inter block-planes using the shared reconstruction/DSP path. Preserve entropy ordering, contexts, frame-size/SVC handling and bit-exact output. No token arithmetic rewrite or private decoder pipeline.
## Astra: encoder NEON CDEF trials stopped — 2026-11-13

Three bounded approaches are shelved, **not landed**. No CDEF speedup is
claimed. Encoder/decoder BOTH-strength 8x8 interior filtering remains the
main unresolved hot path. Do not repeat these variants or start another
CDEF trial without new structural evidence; the next authorized queue item
is VP9 token block-plane setup.

1. **Signed-byte side sums with specialized directions.** Branch
   `feature/encoder-cdef-neon-byte` preserves the full-strength trial and
   subsequent single-strength-only trial; final source `c0b16ee8`, diagnostic
   handoff `bcf8f79d`, baseline `6d0f52b7`. Real Jetson strict clippy and
   2,266,843 scalar/NEON checkasm cases passed. The first full-strength version
   regressed BOTH directions 1/3/5 in instructions (+2.83/+2.42/+4.93%) and
   cycles (+1.77/+3.57/+5.76%), so was rejected. Restricting byte sums to
   single strengths, with direct dispatch, improved those kernel probes
   (primary -3.92..-4.64% instructions, -9.59..-13.03% cycles; secondary
   -1.77..-4.30%, -2.14..-7.89%) and left both/off instructions neutral.
   It did not improve whole encoding: paired 150-frame AV1 Fast/Default,
   crowd/bodycam, CBR 600 on core 3 gave instructions -0.00002..-0.00176%,
   cycles -0.675..+0.513%. Four 30-frame streamed checks had identical
   compressed bytes and all 120 reconstruction hashes. Shelved as negligible.
2. **Runtime-direction BOTH loop.** Fresh baseline branch
   `feature/encoder-cdef-neon-both-runtime`, source `5141a9be`, findings
   `12367659`. Strict Jetson clippy and 2,266,843 scalar/NEON cases passed.
   The intended compact two-distance loop did not survive LLVM: tap loads
   were hoisted, both loops unrolled, and range updates delayed. The emitted
   two-row loop had 255 instructions/15 vector stack accesses against baseline
   210–230/11–17; the separate function's frame was 368 bytes plus caller
   versus the original combined wrapper's 288. Text shrank, but live-register
   pressure did not. Rejected at codegen gate; no timing or CLI run.
3. **Shared-strength sequential 4x4 pair.** Branch
   `feature/encoder-cdef-neon-pair`, production source `ae16bc7a`, identical
   probe `2174dfd5`, findings `b8dce8be`; exact parent `d4367cbf`. It extracted
   existing narrow arithmetic and shared prepared strength vectors, preserved
   distinct directions and exact 4-byte row stores. Strict Jetson clippy and
   2,276,163 scalar/NEON cases passed, including 9,216 guarded deterministic
   pair cases. Codegen shared setup, but micro measurements rejected it:

| Public pair strength mode | Width 12 median instructions / cycles | Width 1280 median instructions / cycles |
| --- | ---: | ---: |
| Both | -2.42% / +9.10% | -2.40% / +9.85% |
| Primary | -5.49% / +20.67% | -5.42% / +21.01% |
| Secondary | -3.64% / +10.24% | -3.61% / +11.16% |
| Off | -13.34% / +3.10% | -13.11% / +6.55% |

The pair stage tested all 64 direction combinations × 4 strength modes × 2
source widths, 64 single 4x4 controls and 32 existing 8x8 controls: 608 cases.
Each used 20,000 calls, three interleaved AB/BA/AB rounds, identical output
checksums, user-space instruction/cycle counters via jperf on Jetson core 3
under the exclusive timing lock (40 seconds). Minima were taken separately
for each counter. Both same-direction and mixed-direction pairs regressed.
BOTH worst instructions were +0.43%, worst cycles +14.47%; primary-only worst
cycles +24.19%. Single4x4 controls had small mixed changes, worst +1.38%
instructions/+5.45% cycles; 8x8 controls were likewise mixed. Public driver
cost is included in both pair binaries: baseline fell back to singles. No
whole-encoder/CLI run or landing followed this failure.

Existing bodycam/crowd PC traces, attributed against byte-identical baseline
hot-body instructions, explain the lack of single-strength whole-encoder gain:
906/965 and 415/434 interior-kernel samples were BOTH-strength, versus three
secondary and zero primary samples in each. These are time-weighted samples,
not invocation frequencies or an exact strength histogram. All directions
matter; the full-byte trial's regressing directions accounted for 316/906
bodycam BOTH samples and 122/415 crowd samples. No direction-specific adoption.

Future opportunity needs evidence for a predictably scheduled, low-pressure
layout like dav1d/SVT, including scalar row-address dependencies, not another
syntactic Rust loop that the optimizer expands into the same live tap set.
The pair result also shows that lower instruction counts alone are not a
Jetson throughput win. No compiler barriers or duplicated arithmetic were
used to force a result. Direction-search and 4x4 lane-layout alternatives have
not been evaluated by these trials; CDEF is explicitly unresolved.

Artifacts remain in nanocodec-data `work/encoder-cdef-neon-byte/` and
`work/encoder-cdef-neon-pair/`, with source snapshots, binary hashes, exactness
logs, matched release assembly and measurement scripts. Pair full per-case
counts/deltas are `measure-cases.csv`; raw rounds/checksums are `measure.json`.
Whole-encoder identity/count data are `identity-cli.json`/`measure-cli.json`;
PC attribution is `existing-profile-classification.json`. All stages used
cargo-capped -j4, shared build/timing locks, persistent bounded units with
6 GiB/no swap. No active job remains. Preserve trial branches as negative
evidence; this documentation-only change carries none of their kernels.

## Astra: VP9 token-plane adoption evidence — 2026-11-13

Source `e839c5dd` plus `8abf0e15` hoists inter-plane setup without changing token
arithmetic or shared reconstruction. Native strict clippy, 34 unit and 10
roundtrip tests pass; all 303 official VP9 streams are bit-exact. Matched crowd
720p native profiling: 2,326,737,170 → 2,293,933,843 instructions (-1.41%).

Matched Jetson release baseline `0f2a708b` / candidate `8abf0e15`, three paired
rounds, core 3 under the exclusive lock, all five streamed reference MD5s exact:

| Stream | Instruction delta | Cycle delta |
|---|---:|---:|
| Crowd 720p | -0.88% | -0.85% |
| Pan 720p | -1.07% | -0.91% |
| Static 360p | -1.06% | -1.71% |
| Our crowd 1080p | -1.41% | -1.35% |
| libvpx crowd 1080p | +0.55% | +0.19% |

Adoption accepts the small external-stream regression for consistent gains on
our four streams; this is not an across-the-board speedup. Ordinary SIMD128
native/baseline/candidate hashes match on crowd720 and external libvpx1080.
Existing Node bench-runner, hash warm-up then seven passes, B/C/C/B core14
under the host timing lock: decode-only medians 2.249→2.234ms (-0.67%) and
10.9105→11.0065ms (+0.88%). Crossed pairs indicate approximate neutrality;
no material WASM timing gain claimed. The harness reports decode/display
components only for its best-total pass, not every pass; all totals retained.

Artifacts: `work/vp9-token-plane/{REPORT.md,WASM-REPORT.md,conformance.log}`,
`work/vp9-token-baseline/REPORT.md`, `work/vp9-token-jetson/REPORT.md` include
binary hashes, full protocols and logs. All jobs were bounded, memory capped,
used isolated targets, cargo-capped -j4 and resource locks. No decoded files.

## Astra: AV1 inter setup audit — 2026-11-13

Claimed `feature/av1-mv-frame-astra` after VP9 token-plane landing `aaf6b6b0`. Salvage audit confirms temporal row walks, packed duplicate comparisons and reference/sample resolution already landed. First candidate is frame-constant global-motion kinds/identity/translation vectors prepared with `MvFrame`; affine/rotzoom remain position-dependent. Establish current instruction attribution before implementation or speed claims; preserve normative translation coordinate ordering, precision and force-integer behavior. Shared decoder/engine path only.


Fresh `aaf6b6b0` instruction attribution (2026-11-13): SVT crowd p8
3,587,581,544 Ir; our crowd 2,897,536,495 Ir, both streamed hashes identical
to dav1d. All observed global models are identity. The entire identity setup
and repeated warped-kind check regions cost only 0.159% / 0.204%, including
unavoidable validation and result setup. The prepared-global cache proposal
is shelved; this is not a demonstrated saving. Existing temporal row walks,
packed duplicate comparisons and reference/sample resolution remain in place.
The old `im.asm` 222.31M inter_modes count was for our stream, not SVT; the
fresh matching-stream count is unchanged. Do not treat that difference as
stale code or a recovered optimization.

The next isolated trial `f26b4d38` stores direct block dimensions in unused
`MotionCell` padding, preserving its 16-byte size/alignment. Repeated dimension
unpacking accounts for 5.35M / 6.67M Ir, but direct loads and construction still
cost instructions, so these totals are not expected savings. Native validation passed: 144 AV1 unit tests and strict Clippy; both streamed
hashes match dav1d and the baseline. Whole-decode Ir falls 0.222% on SVT
crowd and 0.352% on our crowd. Optimized grid fills retain their 16-byte
vector stores and four-cell unroll. Added intra construction cost is outweighed
on these streams; indirect branch-miss simulation rises, while total branch
misses and I1 misses fall. No wall-clock speedup is claimed. Matched Jetson release validation also passes strict Clippy and both
streamed identities. Instructions fall 0.12% / 0.19%; cycles fall 1.55% /
0.29%, minima of three interleaved rounds under the exclusive timing lock.
These small cycle samples do not support a broad codec speed claim. Adopt
the exact layout change for the consistent instruction reduction on both
architectures, accepting the measured small intra construction increase. This is AV1 motion-store metadata; the other
codecs do not expose this packed `MotionCell` layout, so there is no shared DSP
kernel to port. Full baseline attribution and binary hashes:
`work/av1-mv-baseline/REPORT.md`.

Native trial evidence: `work/av1-mv-dim-candidate/REPORT.md` records source and
binary hashes, exact streamed outputs, instruction/cache/branch deltas and
code-generation checks.

Jetson scripts, binary hashes and round protocol:
`work/av1-mv-dim-jetson/REPORT.md`. This is a scalar decoder metadata change,
not a new SIMD kernel; it retains the shared decoder/DSP path and requires no
new ISA dispatch or checkasm entry.

## Astra: VVC encoder filter kernel claim — 2026-11-13

`feature/vvc-filter-kernels-astra` owns the coordinator's 13:55 shared DSP
luma-deblock lead after the bounded AV1 MotionCell trial. Scope is
`nc-dsp/src/vvc_deblock/`, an eventual shared EdgeRun entry, and only necessary
filter driver call sites. The VVC speed owner retains planner, motion_choice
and all other nc-vvc work. Current code already filters eight i16 lanes and
transposes vertical edges; first reconcile the 930-Ir edge measurement with
four-line/long/narrow entry paths and scalar segment decisions. Preserve
scalar reference, exactness tests and permissive VVdeC/VVenC attribution.
No kernel speedup is claimed from source inspection.

ALF is read-only until current profile attribution identifies a useful trial.
The initial report was sent to the coordinator before any build:
`work/vvc-kernel-audit/ALF-READONLY.md`. Four-row coefficient reuse and Jetson
SDOT already exist. A possible next step is fusing gradient-row reduction
into SIMD classification, retaining virtual boundaries and exact ties;
filter/classification/statistics/decision costs must be separated first.


### VVC shared decision boundary trial (2026-11-13)

Source `aea2c20a` (integrated as `92a2ee3f`) inlines the existing scalar
`vvc_deblock::decide` helper into its SIMD callers. No arithmetic, sample IO,
filter ordering, codec driver or ISA dispatch changes. This removes two
scalar calls per eight-line edge and their live-vector spill boundaries;
Other codecs have different decision helpers; no blanket inlining change is
applied without matching call-boundary evidence.
The scalar reference retains exactly the same decision logic.

Matched profiling checkasm builds, seed 1592594996, one iteration: 965,473
AVX2 comparisons pass. Eight-line luma inclusive Ir falls 6.229%
(1,024.93 to 961.08 per call); extended -4.771%, four-line -6.327%,
legacy gathered -4.803%. These are synthetic case averages, not the real-stream
930-Ir figure or evidence of meeting the HEVC target. Code grows on x86
and stack reservation stays 1,128 bytes, so static code size alone was not
a useful rejection criterion.

Fresh matched CLI builds at baseline `05b9adc8` / candidate `aea2c20a`,
720p CBR600, Default, one key, crowd/bodycam, 30-frame and key-only runs:
all four bitstreams and streamed reconstruction hashes match. P-picture
Ir `(30-frame total - key) / 29` falls 0.209% / 0.205%; key Ir falls
0.144% / 0.130%. These are modest instruction gains, not wall-clock claims.
Both NEON builds pass 965,473 cases; candidate strict Clippy and existing
VVC deblock unit tests pass. Ordinary and relaxed SIMD128 each pass 965,473 cases. The existing Jetson
`kernel_cost` probe, three interleaved rounds at 100k and 200k iterations,
shows startup-subtracted eight-line horizontal/vertical Ir down 8.00%/7.77%
and cycles down 9.94%/7.71%; four-line Ir down 4.78%/4.60%, cycles down
4.92%/4.89%. All checksums match. This covers only a smooth long-filter
case with an unchanged 768-byte copy included; rounded jperf output gives
approximately one-count-per-call precision. It is not a stream-weighted or
whole-Jetson-encoder speed result. Adopt the small exact boundary change
for positive whole-encoder x86 and focused real-NEON evidence.

Evidence: `work/vvc-inline-decide/REPORT.md`, `ENCODER-REPORT.md` in the same
directory, and `work/vvc-inline-decide-jetson/`. Existing ALF audit remains
read-only. This boundary improvement does not complete the requested short
filter specialization or a VVC EdgeRun interface.

## HEVC SIMD128 decision masks (2026-11-14)

[The HEVC segment-mask handoff](astra-wasm-hevc-deblock.md) records the vector decision schedule and the seven-pair Node whole-decoder screen: minimum-time saving 1.3375%, paired median 0.8782%, two regressing pairs, host load 33.13–37.65. Its claim is limited to the measured stream and selected minimum-time gate.
