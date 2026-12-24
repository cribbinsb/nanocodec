# Browser codec comparison

The page is static HTML/CSS/ES modules. `nc-web` supplies Rust encoders and
independent Rust decoders compiled to `wasm32-unknown-unknown` with SIMD128.
There is no upload endpoint, server-side encoding, or runtime CDN; the only
third-party request is the page-view count below.

The results pages (`web/results/`, linked from the demo's masthead) are static
too: plain SVG charts and tables drawn from `web/results/data/*.json`, which
`python3 tools/bench/preview.py` writes from the benchmark reports; never
edit the JSON by hand. `web/tests/results-pages.py` checks every figure they
show against that data.

Every published page loads `page-views.js`: it counts page views with GoatCounter
(the path only, without query string or fragment; no events) and adds the footer
line saying so. The demo uses an image request with no referrer, so no third-party JavaScript runs on the
page with camera access. On localhost it fetches nothing.

The demo and the results pages share one header (`site-header.css`: Demo ·
Results · Method · GitHub) and link to each other (`deep-link.js`, checked by
`tests/deep-link.test.js` and `tests/deep-links.py`):

- `?codec=av1&preset=fast&size=1280x720&fps=30&kbps=600` (`&delay=1` for one frame of delay) opens the demo with
  view B live at those settings and view A on the original source; with
  `&stream=ID` view A shows that pre-encoded stream and view B is matched to it
  first. `clip=ID` picks the sample clip. A results chart point links here.
- `results/?codec=av1&preset=fast` opens the results overview filtered to that
  preset with its point selected. Each live view's "How does this preset
  compare?" links here (SVC presets: the SVC page).

Build and serve from the repository root:

```sh
tools/web/build.sh
python3 -m http.server 8765 --bind 127.0.0.1 --directory web
```

The build requires Rust's `wasm32-unknown-unknown` target and wasm-bindgen CLI
**0.2.105**, matching the crate version in Cargo.lock. `WASM_BINDGEN` can name an
existing executable; `CARGO_TARGET_DIR` selects the build cache, and `BUILD_JOBS`
defaults to 3 (shared by the three side-by-side builds). The build reserves 8 MiB
of WASM stack for codec transform kernels.
Generated assets are placed in `web/pkg/` and can be hosted by any static server.
The build makes three modules: `web/pkg/` (SIMD128), `web/pkg/relaxed/` (SIMD128
plus relaxed SIMD) and `web/pkg/scalar/` (no SIMD, for engines without SIMD128).
Each worker loads the relaxed one when `WebAssembly.validate` accepts a
relaxed-SIMD probe, else the SIMD128 one where it accepts a SIMD128 probe, else
the scalar one; all decode bit-identically,
because nc-dsp only uses relaxed operations whose results are fully specified for
its inputs. Speed numbers and the benchmark (`tools/web/bench.py`) are in
our internal notes (not published).
Use HTTPS for a remotely hosted camera demo. No cross-origin isolation headers
are needed: each worker has its own ordinary WASM memory.

## Controls and behavior

- **The comparison always runs (`app.js`):** there is no Start or Stop. The page
  opens comparing, with no click needed: A plays the pre-encoded x264 medium stream
  of the Four People clip (854×480, 30 fps, 400 kbps) and B is live nanocodec H.264
  Default matched to it (`OPENING_STREAM`); the header sentence says what is
  compared, and follows every change. `?views=live` opens instead on two live views
  (H.264 and AV1, 854×480, 15 fps, 300 kbps) on the Bar clip, as the page tests that
  measure live encoders do. Any change to the source, the clip or a view's setting
  restarts the comparison by itself 300 ms after the last change of a burst
  (`RESTART_DELAY_MS`, one start per burst: `web/tests/auto-restart.py`); rate
  changes apply live instead (below). A hidden tab stops the comparison and the
  camera, and showing it again restarts. When a comparison stops by itself (a local
  file's end, a failure), the Pause button becomes Play again / Restart.
- **Top bar:** the source (Sample clip / Test scene / Webcam / Video file), the clip,
  ‹ Pause › (step back, play/pause, step on), Keys (the shortcut panel) and **More**:
  Request keyframes, Debug report…. Choosing the webcam asks for the camera at once;
  Video file opens the file chooser and starts on the chosen file (a file can also
  be dropped on the page). Sample clips loop; local files stop at their end and must
  be playable by the browser (if one refuses to autoplay, the notice says to press
  Restart). An MP4 file in H.264, HEVC, AV1 or VP9 is read frame by frame (mp4.js),
  so it steps exactly as the sample clips do, wherever the browser decodes the codec
  (`web/tests/mp4-formats.py`); otherwise it is sampled while it plays. The input is fitted into each version's resolution with letterboxing.
- **Status line:** frames compared and delivered fps, plus "running at 0.6× real
  time, so no frame is skipped" (a clip, slowed) or "below 30 fps: frames are
  skipped" (a webcam) only when it applies. Its tooltip, and the debug report
  (`state.pipeline`), name the busiest worker: "Limited by encode B (38 ms)" when
  delivery is more than 5 % short of the target rate, else "Keeping up · slowest …".
- **Sample clips** are excerpts of at least 10 s (or the whole source where it is
  shorter) in `web/clips/`, grouped in the picker as
  People / Motion / Hard texture / Animation: the public-domain JCT-VC/Vidyo
  conferencing sequences (Johnny, the default, KristenAndSara, FourPeople,
  vidyo1/3/4), Netflix El Fuente and Chimera scenes (CC BY-NC-ND 4.0), SVT's 2006
  Multi Format set (its own terms; its PDF ships alongside), SVT's 2022 Natural
  Complexity suite (CC BY 4.0), Tears of Steel / Big Buck Bunny (CC BY 3.0) and
  MOTChallenge MOT17-11, MOT17-04 and MOT20-05 (crowds; CC BY-NC-SA 3.0, made from the
  original JPEGs by `tools/web/make-mot-clips.py`), and three NASA b-roll shots (public
  domain; UHD originals, none used to tune or measure the encoder). Every clip plays each source frame
  once on the page's 30 Hz timeline: 24 and 25 fps sources are **retimed to 30 fps**
  (1.25x / 1.2x real time, timestamps only, `tools/web/retime-clips.py`; the source line
  says so), since repeated frames would judder and be nearly free to code
  (`tests/clip-cadence.py` checks one distinct frame per tick). They are loaded by relative URL, listed in `clips.js` and credited next to the
  picker; a clip's file is fetched only when it is selected. Each clip has a 360p
  file (used at 384×216 and 640×360) and a 720p file (854×480, the default, 960×540 and
  1280×720); the NASA clips also a 1080p file (1920×1080; other clips' 1080p views
  scale their 720p file up, `web/tests/full-hd.py` checks a 1080p comparison); each version codes, and is scored against, the file for its own size
  (the rendition the pre-encoded streams of that size were made from; two files are
  decoded when the versions straddle 360p, `exact-source.js` `ViewSources`), and the
  analysis statistics name it. Without WebCodecs the one playing video is the larger
  version's file. A resolution change that needs another file reloads it. Sources, segment times, changes and
  verbatim notices are in [`clips/ATTRIBUTION.md`](clips/ATTRIBUTION.md). Only add
  clips whose terms allow redistribution (never the evaluation sets in `/mldata`).
- **Two versions:** each shows **nanocodec live** (H.264, HEVC, AV1, VVC, VP9 or AV2,
  independently), a **Pre-encoded reference** stream (below), or the **Original
  (uncompressed)** source. A live version shows only Codec, Preset, Resolution
  (384×216 to 1920×1080: 216p, 360p, 480p, 540p, 720p, 1080p; the source is scaled
  to it before encoding), Frame rate (30, 15, 10, 6 or 5 fps) and Bitrate (kbps);
  everything else is under its collapsed Advanced section. Both are shown at the
  same on-screen size, so the views and their zoom line up.
- **Original (uncompressed)** (`original-worker.js`, pipeline.js `OriginalView`): the
  source pictures at the version's own size and frame rate, placed exactly as a
  live encoder is given them (`view-source-frame.js`, shared with the pre-encoded
  view's decode worker) and shown without coding: no encoder or decoder, every
  number n/a. `web/tests/original-view.py` checks the canvas equals the source frame
  of its tick regenerated offline, pixel for pixel, and the debug report keeps the
  SHA-256 of its last 10 pictures, which the replay checks against the regenerated
  frames.
- **One source timeline (`timeline.js`, `capture.js`):** every source is sampled on
  30 Hz ticks. A version at 30/N fps codes every Nth tick and holds its picture in
  between. A sample clip's frames map onto the ticks as a 30 Hz sampler sees them
  (a 25 fps clip repeats a frame every sixth tick); the page knows which frame it
  captured from `requestVideoFrameCallback`. Each version shows the newest tick it
  has coded; versions at the same rate show the same tick, and the badge gives
  each version's frame number and source time. At most four captures are in
  flight; when the pipeline is full the page skips capture instead of queueing
  (see "Pipeline" below).
- **PSNR when the versions differ:** each version's PSNR is against the source at
  its own resolution, so with different sizes the two are not directly comparable
  (the page says so under the session line); bitrate, timings and PSNR are each
  per version at its own frame rate.
- **Pre-encoded streams (`reference.js`, `streams-ref/`):** "Pre-encoded reference" at
  a version's top (disabled, with the reason, for the webcam, a file or the test
  scene: streams exist for the sample clips only). A
  reference stream is a clip coded offline by x264, openh264, x265, Kvazaar,
  SVT-AV1, libaom or libvpx with the BP-4 benchmark's exact CBR command for one of its
  families (`docs/benchmark-fairness.toml`) and its x86_64 encoder build, fetched with progress when chosen and decoded here
  by our WASM decoder (no encode worker). The picker lists the playing clip's streams
  grouped by encoder, each named by encoder, codec, size, frame rate and bitrate, then
  other clips' (choosing one switches the clip; a clip with none says so). A reference
  version hides the codec picker and the live settings. The panel labels it "pre-encoded offline"
  and shows the encoder, its version and source commit, the exact command (Copy),
  clip, size, frame rate, target and actual bitrate; Encode shows "n/a". Choosing a
  stream switches to its clip; it loops with the clip on the shared timeline, and its
  PSNR is against the same captured source frames as a live version's. **Match nanocodec to
  this stream** sets the other version live to the stream's size, frame rate,
  target (peak 2×), 1 s buffer and key interval, starting with the same codec (the
  preset is yours). The 77 streams (every clip has 3 or more, several at one size and rate
  across encoders; every preset of the benchmark's x264, x265 and SVT-AV1 ladders on
  Four People at 480p30 400 kbps; 1080p and 540p on the NASA clips; Xiph, Blender, SVT
  2022, NASA and MOTChallenge clips, the MOT streams under
  CC BY-NC-SA 3.0 with that notice in their panel; none from Netflix clips) and their commands are listed in
  [`docs/results/reference-streams.md`](../docs/results/reference-streams.md);
  `tools/web/make-reference-streams.py` regenerates them all and that table.
- **Bitrate (default):** a live version starts at 300 kbps, with a peak rate of
  twice the target (Advanced; it follows the target until set itself) and a
  one-second buffer. Compare equal targets after startup has
  settled; measured bitrate remains visible. The shared Rust controller chooses
  each frame's actual quantizer, including keyframes, from current-frame analysis
  and packet feedback. Buffer overruns are reported rather than hidden.
- **Live rate changes:** target, peak, buffer and rate-mode changes apply at the
  next frame without restarting references or clearing the download. The rolling
  measurement window restarts so it reflects the new setting.
- **Pause / Resume / Step:** Pause keeps capturing until the next tick both versions
  code (for 30 against 15 fps, the next 15 fps instant), then stops submitting frames
  and pauses playback while preserving codec references, rate-control history and
  downloads; the frames already submitted (at most four) finish, so both versions
  show the same instant. **Step** (while paused) moves both to the next common
  instant: a video seeks to that frame (the server must answer HTTP range
  requests, as static hosts do), the scene draws it; the webcam cannot step.
  Webcam capture resumes from the live feed. Step is in the More menu.
- **Keyboard shortcuts** (`shortcuts.js`; `?` lists them, as does the Pause button's
  tooltip): Space or K pause / play; → or . next frame, ← or , previous frame
  (the first press while playing pauses); Shift+arrows or ] / [ ten frames; Home the
  start (paused: the first instant both views show, frame 1 with a live view, whose
  encoder shows frame 0 only with frame 1); L the next layout; A analysis. Keys typed in a form field stay there.
  On a clip, the scene or a file read frame by frame, a step forward codes every tick
  up to its target unpaced (the pictures playing would show); a step back restarts the
  comparison and codes the stream again from its start up to the target, the only way
  to the encoders' state there (a looping clip's target is taken in its first loop:
  the same picture, fewer frames). A webcam steps forward only.
- **Settings while paused:** any change (rate included) re-encodes from the start up
  to the paused instant and shows it, still paused; a change while playing restarts
  playing, as before. A source change while paused pauses on the new source's first
  frame.
- **Keyframe interval** (Advanced): choose 1, 2, 5, 10 or 30 seconds independently per version
  (converted to frames using that version's frame rate).
- **Request keyframes** (More): refreshes both versions on their next input frame while
  retaining rate-control history.
- **Fixed quantizer** (Advanced, Rate control; the Bitrate field becomes a quality slider): native fixed QP (0–51 for H.264/HEVC, 0–63 for VVC, 1–255 AV1
  qindex; 0–255 VP9/AV2 qindex, where 0 is lossless). Lower values usually preserve more detail at a larger bitrate.
  QP numbers are not comparable between codecs. Lower QP generally means more data.
- **Preset:** the codec's speed ladder, the same presets as the CLI's `--preset`
  (`codecs.js` lists which rungs each codec has, as `nanocodec params --codec C`
  does). These are explicit speed/quality tradeoffs; layered (spatial SVC) streams
  are coded at Medium and Fast only.
- **Advanced** (per live version, collapsed by default): rate control, peak rate,
  rate buffer, keyframe interval, the SVC preset's shown layer, **Still-camera noise
  handling** (on by default; its tooltip explains it: nc-encoder `still_camera_params`,
  the CLI's `--still-camera`, off in the engine's presets), **Psychovisual RD** (Off by
  default, or strength 1, 2 or 4: nc-encoder `psy_rd.rs`, the CLI's `--psy-rd`; the rate
  line says `psy-rd off` or its strength), then settings over the
  chosen preset. Its codec toggles appear only where the codec supports them (the codec module
  says which, `codec_options`):
  - **Film grain** (AV1): the encoder's experimental film grain synthesis at its
    default strength (the CLI's `--film-grain`); the WASM decoder lays the grain over
    its output. The decoder's grain synthesis is still scalar code, so decode time
    rises (roughly doubling on textured clips; the tooltip says so), and PSNR,
    measured on the grained output, drops by construction.
  - **Persistence AQ** (codecs with block QP): `persist.strength=2`; the reuse term
    (`persist.reuse`) is on by default.
  - **Temporal layers** 1–3 (`layers.count`) and **Second reference**
    (`refs.second=1`, H.264, AV1 and VP9; not with layers).
  - **Frame delay** (among the view's main settings; `structure.delay_frames=1`, every codec, off by default): the encoder may wait for
    the next frame before it codes this one, which lets it use B frames. It chooses by itself, from the recent pictures,
    when to use them. Usually fewer bits at the same quality; some fast scenes get worse. Every view of the comparison is shown one frame later (33 ms at 30 fps), so the views stay on the
    same source picture (over a network, once the slowest packet has had time to arrive). Not combined with a
    fixed temporal layer count: that control says so while it is.
  - **Parameter overrides:** free-form `name=value` lines (the CLI's parameter-file
    format), applied after the toggles. The search box autocompletes the codec's
    registered parameters and shows each one's description, default and range;
    every line is checked against the engine's registry (`check_parameters`, the same
    check as encoder construction), and a bad name or value shows an inline error
    and is not applied. The registry comes from the module (`parameter_registry`), so
    the page never keeps its own copy. Opening Advanced the first time loads the
    codec module on the page as well (the same file the workers use, from the cache).
- **CLI command** (one line under each view, with Copy; a pre-encoded view's is its
  encoder's command, an Original view has none): the equivalent `nanocodec encode …`
  line (same codec, size, frame
  rate, key interval, quantizer seed, rate settings, preset and overrides), to run on
  an I420 file of the source (for a sample clip, `ffmpeg`'s decode of it, scaled
  as the pipeline below describes when the size differs; add `--colour bt709` to
  signal its colour as the page does). The effective preset and overrides are
  written under Advanced.
- **Other live changes:** codec, quantizer, preset, Advanced settings, GOP, resolution, frame rate and source changes
  restart both pipelines on a keyframe and
  clears statistics/download buffers. Video files continue from their current
  playback position; the test scene restarts its deterministic animation.
- **Zoom and pan (`view-zoom.js`), always on:** scroll or pinch on a picture to zoom
  (about the pointer, up to 32×), drag to pan; with a picture focused, + and − zoom
  and the arrow keys pan. Both views share one state in normalised picture
  coordinates, so they always show the same region, and once a picture pixel covers
  more than one screen pixel it is drawn nearest-neighbour, so blocking and ringing
  stay visible. Each view has − / + / fullscreen buttons in its top right corner,
  and while zoomed a "2.4× · Reset" chip; the chip, a double-click or Escape returns
  to the whole picture. At fit, scrolling down and
  touch drags scroll the page. (This replaces the magnifier, whose side-by-side
  panes of A, B and the original are now the views themselves, with Original as a
  version choice; its "pin" kept the magnified region fixed while the pointer moved,
  which the zoom does by itself.)
- **Showcases (`showcases.js`):** beside the title, one click sets up both views (and
  analysis) for one thing the demo does: x264 against nanocodec, AV1 with and
  without a frame of delay, packet loss with long-term-reference repair, AV1 spatial SVC, and the block and PSNR maps.
- **Comparing in one place (`mirror.js`, `deltas.js`):** hold 1 and both views show
  A, hold 2 and both show B (a quick tap keeps it until the next tap): flick to see
  what changes. Under B's metrics, how B compares with A ("vs A: −12 %", "1.4×
  faster", "+0.80 dB"; green better, red worse), when both code the same size and
  frame rate. A video file dropped on the page becomes the source.
  `web/tests/compare-tools.py` checks these, the wipe and the view buttons.
- **Layout (`layout.js`):** side by side, stacked, A large, B large, or the wipe (one
  large picture, A left and B right of a divider you drag, at any zoom), with or
  without analysis; remembered per viewer in localStorage (the page works the same
  where storage is refused); without a remembered choice a narrow screen opens
  stacked. `web/tests/view-layout.py` checks each layout, with and without analysis,
  with the zoom and the debug report.
- **Analysis** (`analysis.js`, `analysis-view.js`; off by default, and the page is
  unchanged while off): shows which coding tools each version's encoder used, from
  the decoder's own block records (nc-common `stream_stats`; H.264 and HEVC so far,
  other codecs show a notice). Overlay toggles: blocks coloured by prediction
  (intra, inter, skip, merge, with partitions), transform blocks (coded ones
  brighter), motion vectors, intra directions (P = planar, DC), and a QP or
  bits-per-pixel heat map on fixed scales so the two views compare. Each view gets
  a statistics table (this frame and the mean since analysis started, by area;
  each share row lists the same categories in both columns, every share is four
  characters wide, and the columns and rows keep their size, so the numbers never
  move the page). The page holds still as its numbers change: digits are all one
  width, the frame badge and link chips have fixed fields, and
  `web/tests/layout-stability.py` plays several comparisons (analysis on, an RTP
  link, a phone width, four codecs) and fails if any live element moves by more
  than 1 px.
  ⛶ puts a view fullscreen. The overlays draw through the views' zoom, so they stay
  sharp and line up at any zoom (`web/tests/analysis-smoke.py` checks the hovered
  block contains the picture point under the pointer, zoomed and panned). Hovering a
  block (or tapping it) shows its record. With analysis on, the
  decode worker copies the records out of WASM memory each frame: see
  `docs/handoff/stream-analysis.md` for the decode cost. Switching analysis on or
  off does not restart: the comparison keeps its instant (paused stays paused,
  playing continues) while each view gets a decoder recording or not, which
  decodes the view's stream again from its last key frame to the picture on
  screen (live encoders keep running; a live view keeps the packets since its
  last key frame for this, up to 64 MiB, past which the switch restarts).
  **PSNR map** (`error-map.js`; nc-web `error_map`): each
  block of a fixed grid (16×16 luma, 8×8 from 4× zoom; the same blocks for every
  codec, unlike each codec's own partition) coloured by its PSNR against the exact
  source frame the view coded, on a fixed scale (red 20 dB or less, blue 50 dB or
  more; identical blocks are 100 dB, the cap, drawn as the top), for Y, Cb or Cr.
  The statistics give the frame's PSNR of each plane and PSNR-YUV (6:1:1, the same
  formula as the PSNR-YUV number) and the source tick compared; the hover record
  gives the block's. The decode worker computes it (nc-dsp's SSE kernel per block,
  dB in JS). `web/tests/psnr-map.py` checks every value against a native decode
  of the same access units scored against the demo's own source frames.
  **MS-SSIM** (luma, the evaluation's definition: `eval/nceval/msssim.py` =
  libvmaf `float_ms_ssim`, reimplemented in nc-dsp `ms_ssim`) costs ~0.1 s per 720p
  frame in WASM, so with analysis on each view's decode worker hands it to its own
  metrics worker (`metrics-worker.js`), which scores the newest shown frame at most
  once a second: not every frame, but always the paused one. The statistics show the
  latest score with its tick and the mean of the scored frames; `psnr-map.py`
  checks every score against `msssim.py` within 0.001.
- **Debug report** (`debug-report.js`): More → "Debug report…" opens a dialog with
  one choice, "Include the coded streams", then Download or Cancel. It saves the page's whole
  state as one Markdown file (readable sections, then a JSON block, schema
  `nanocodec-debug-report/1`): the build commit (`pkg/build.json`, written by
  `tools/web/build.sh`), browser, source (clip id and file SHA-256, exact or sampled
  path, loop; a webcam or local file is described, never embedded), each view's
  effective configuration, every number shown in its panel and statistics, its
  recent coded frames (tick, source frame, type, quantizer, bytes, SHA-256 of the
  access unit, timings, PSNR), the bitrate and PSNR windows with their formulas,
  mid-run changes (rate, key frame requests), the layout and zoom, and the event log
  tail. "Include the coded streams" adds the access units since each view's last
  key frame (base64), so the exact bitstream can be decoded offline: a much larger
  file, and for a webcam it holds the camera's picture.
  `python3 tools/web/replay-debug-report.py REPORT.md [--nanocodec BIN]`
  regenerates a sample clip's source frames, re-encodes live views natively,
  checks every access unit's hash, decodes with ffmpeg and re-scores every
  frame's PSNR, and recomputes the shown bitrate, PSNR and times; any mismatch
  fails it. `web/tests/debug-report.py` runs it on reports the page saved.
- **Download:** AV1, VP9 and AV2 are IVF with captured media timestamps; H.264/HEVC/VVC are Annex-B
  elementary streams. Each view retains at most16MiB of complete packets from
  the beginning of the current run. When full, playback continues and the saved
  prefix remains downloadable. Elementary streams do not carry the capture
  timestamp gaps that can occur when processing cannot keep up.

## Measurements

The bitrate controller is one-pass and does not add filler bytes, drop frames or
re-encode a frame. Peak rate is a buffer-based burst allowance, not a limit on
each individual packet or a network packet pacer. Scene changes, restrictive QP
bounds or an unattainably low target can overrun that allowance; the displayed
counter makes this visible. Very simple content may undershoot the target even
at maximum quality. Native callers can set QP limits and smoothing through
`RateControlConfig`; the CLI exposes these controls too.


Numbers summarize the last 90 compared frames (or all available frames).
Bitrate is mean compressed bytes/frame × the version's frame rate, not network throughput.
Encode time includes the input conversion (placing the video's planes in the view,
or RGBA→BT.601 I420 for RGBA input); decode time is
the decoder alone (the display hand-off is not included). Both are worker wall timings, not single-core
native CPU benchmarks. PSNR uses the same 6:1:1 average of per-plane PSNR as the
harness, capped at 100 dB, against the encoder input itself: the YUV planes the
encoder coded (for a video or camera source, the decoded frame's own planes, at a
size other than the file's scaled as described under the pipeline), which the
encode worker passes on with the packet; squared errors come from a SIMD128 kernel
(`BrowserDecoder.psnr`, every frame). It is therefore the same number the offline
evaluation computes on YUV, with no colour conversion in between (before
2026-11-13 the page measured against a BT.709 → RGB → BT.601 round trip of the
video, which lowered PSNR by up to about 1.5 dB and made live and pre-encoded
views differ). VMAF and
MS-SSIM are deliberately not fabricated or estimated in the live page.

The session line shows the delivered frame rate and the busiest of the four workers:
"limited by encode B (38 ms)" when delivery falls below the target rate (more than
5 % short), else "keeping up, slowest …". A worker's time per frame is its encode, or its decode
plus PSNR plus display hand-off.

**Pipeline (`pipeline.js`).** The page captures each frame as a `VideoFrame` (an
`ImageBitmap` without WebCodecs) and hands it to `capture-worker.js`. A video or camera
frame in I420 or NV12 (what browsers decode H.264 to) goes to each version's encoder
over a `MessageChannel` as its own decoded YUV planes (`VideoFrame.copyTo` in its own
format, once for both versions: no YUV → RGB → YUV round trip, 1.5 bytes per pixel,
and a read-back 4-30x cheaper than RGBA when frames live on the GPU). The encode worker
places them in the version's size in WASM (`SourceFrame`): unchanged at the file's own
size, else scaled with the player-model bilinear filter (`nc_dsp::display`, each plane on
its own grid) into the largest centred rectangle of the source's shape, black bars
around. The stream signals the frame's colour (BT.709 limited range for the sample
clips; a webcam's own BT.601/BT.709 and range; AV2, whose subset has no colour syntax,
signals nothing), and both display paths convert with it. The sample clips are coded
exactly as `ffmpeg` decodes the files (`web/tests/capture-identity.py`), which is also
what the pre-encoded reference streams code, so a live and a pre-encoded view of a
clip see identical source frames. Other pictures (the test scene, other formats or
colour matrices, engines without `VideoFrame`) take the RGBA path: letterboxed and read
back as RGBA (`VideoFrame.copyTo` at the source's own size, else an `OffscreenCanvas`)
and converted to limited-range BT.601. Reading video back was the page's
largest cost (15-90 ms per 720p frame in headless Chromium under load), and while it ran
the page could not receive or draw results. Each version has two workers: `encode-worker.js` runs
`BrowserEncoder.encode` and posts the packet, with the source frame, straight to its
version's `decode-worker.js` over a `MessageChannel` (not through the page). The decode
worker runs a separate `BrowserDecoder`, measures PSNR, and posts the frame to display,
the packet and all timings to the page; only that decoder's pixels are shown. So the
encoder codes frame N+1 while the decoder decodes frame N, and the page captures the next
frame while earlier ones are still in flight. Up to four frames (`MAX_FRAMES_IN_FLIGHT`, one per stage)
are in flight; results are matched by frame id and released in capture order only when
both versions have decoded a frame. While the queue is full no frame is captured, so a
slow pipeline lowers the delivered rate instead of adding latency. Delivered fps is
therefore set by the slowest single worker, not by the sum of encode, decode and PSNR.
Display buffers circulate between page and decode workers; the source frame the
decode worker returns becomes the page's copy of the original (an analysis
re-decode scores against it; an Original view shows its own).

**Display (`renderer.js`).** With a hardware GPU each view draws with WebGL2
(else WebGL1): `BrowserDecoder.i420_frame` packs the decoded planes without row
padding into a reused WASM buffer, the worker copies them out (1.5 bytes per
pixel), and the page uploads them as three one-channel textures that a fragment
shader converts with the same integer arithmetic as the CPU path, in the source's
colour matrix and range (`colour.js`; BT.601 or BT.709, limited or full); the output
is identical (checked by `tools/web/display-bench.py`; the page's JS conversion of the
original frame against WASM's by `web/tests/colour-wasm.mjs`).
Otherwise (no WebGL, or only software GL such as SwiftShader, which
`failIfMajorPerformanceCaveat` refuses because it is slower than the CPU path)
`BrowserDecoder.rgba_frame` converts to RGBA in WASM (SIMD128) and the page
draws it with `putImageData`. A GL context lost for more than 3 s, or a failed GL
set-up, switches that view to the CPU path on a fresh canvas. `?display=webgl2`,
`webgl` or `cpu` overrides the automatic choice (the chosen renderer is in each
viewport's `data-display`). The GL canvas keeps its drawing buffer, so the page tests can read it.
`BrowserDecoder.decoded_i420` exposes raw decoded samples for conformance tests.
No WebCodecs implementation or reference decoder is used in this path.

**Start-up warm-up (`warmup.js`).** V8 compiles each WASM function on its first call, so
a fresh decode worker's first frames are slow. Right after `ready`, the decode worker
decodes a tiny built-in stream of its codec (`warmup/<codec>.ivf`: eight 256x144 frames
of the Big Buck Bunny clip, one key frame and seven inter frames, made by
`tools/web/make-warmup.sh`). It converts each frame for both display paths and scores it,
then discards everything. It yields before every frame and stops at the first real
packet, so a real frame waits for at most one tiny frame, with unchanged output
(`tests/warmup-interrupt.py`, in the landing smoke). It finishes in 30–70 ms, well
before the encoder's first packet. Headless Chromium, pinned, 720p, cold → warm
(`tools/web/warmup-bench.py`):
- **Frame 0 decode:** H.264 28 → 12–18 ms, HEVC 37 → 19–31, AV1 42 → 28–30, VP9 30 → 15,
  AV2 78 → 37–44, VVC 77 → 36–38.
- **First 30 frames:** 8–17 % faster.
- **Later frames:** unchanged.

The encode worker does the same (`encode-warmup.js`): after `ready`, while it has no
frame to code yet (the first captures, and frame 0 held for the start-up lookahead), a
throwaway encoder of the view's codec, preset and rate mode codes eight synthetic
256x144 frames (one key, seven inter with motion), yielding before each and stopping
once the first real frame is coded. Headless Chromium, default page, fresh profile per
load, 4 interleaved loads each (without → with): the first 10 encodes of H.264 take
509 → 234 ms in total, of AV1 903 → 509 ms; first frame on screen 1158 → 1241 ms
(within the loads' spread, 906–2162 ms).

## Receiving over a lossy network

Each live view has a **Link** setting (link-panel.js): **Bitstream** (the
encoder's packets go straight to the decoder), **RTP** (the encoder's output is
packetized by nanocodec-rtp with nc-web `RtpSender`, depacketized by
`RtpReceiver` and decoded) and **RTP · lossy network**, where the packets pass
an in-page network emulator (network.js: random or Gilbert-Elliott burst loss,
optionally on base or enhancement layers only, delay, jitter, reordering,
duplication, a bandwidth cap with a queue that drops on overflow; seeded, on the
source timeline, so a run repeats exactly). AV2 has no RTP payload format: its
buttons are disabled with the reason. Every other codec sends its spatial and
temporal layers over RTP (VP9 spatial SVC as RFC 9628 since 2026-11-27), and the
layer shown switches over the link as over the bitstream: down at once, back up
at the next key frame (`web/tests/rtp-layer-switch.py`, VP9 and AV1).

- Every codec's packets carry the AV1 **Dependency Descriptor** (nc-rtp writes it
  for any format): the receiver knows each frame's number and its references, so
  it delivers only frames it can decode and reports the lost ones by number. A
  lost top-temporal-layer frame is dropped and decoding goes on (a skip); a lost
  enhancement layer of a spatial stream leaves the base layer, shown upscaled
  and labelled "BASE LAYER" on the picture; a lost base-layer frame freezes the
  picture until a repair. The picture is what the decoder outputs: no
  concealment.
- The receiver's jitter buffer gives a missing packet up once the packet after
  it is due for playout (`RtpReceiver.set_playout_deadline`, one-way delay plus
  jitter), not only when the reorder window overflows.
- **Feedback** (rtp-link.js) reaches the encoder one feedback delay later (the
  round trip less the forward delay), applied before the first frame captured
  after it: with *Long-term reference + loss feedback* the receiver acknowledges
  decoded frames and reports lost ones (`BrowserEncoder.acknowledge_frame`,
  `report_lost_frame`), and the encoder repairs from the acknowledged long-term
  reference (`ltr.interval=15`); with *Key frame on request* a stopped receiver
  asks for a key frame, again every round trip while frozen. *Intra refresh* and
  *Temporal layers* are offered where the engine accepts them (nc-web
  `codec_options`), disabled with the reason elsewhere.
- Under the picture: packets sent / lost (per layer in the tooltip) / late,
  frames decoded / frozen / skipped, the last recovery time (first frozen frame
  to the next decoded picture), key requests, loss reports, the wire bitrate
  (RTP + UDP + IPv4 headers) and the layer on screen; and a 10 s event timeline:
  packet losses, feedback (with its way to the encoder), key or repair frames
  coded, frozen spans. PSNR over RTP averages the pictures decoded, each against
  its own source frame; frozen pictures are counted in the strip, not scored.
- Delay, jitter and loss settings apply live; the link mode, MTU, the SFU and the
  resilience toggles restart the view. The SFU (Network emulator) drops spatial
  or temporal layers by the descriptor alone (`RtpLayerFilter`), before the
  network.

A receiver without RTP uses `BrowserDecoder.decode_frame(packet, index,
references)`, which reports each frame as decoded or frozen (missing reference,
missing key, corrupt) with the frame to name in a loss report. Detecting losses
from the stream alone works for H.264 and HEVC, and for AV1 only when the
encoder codes frame ids (`av1.frame_ids`, on with a long-term reference); VP9
and AV2 cannot.

## Checks

```sh
cargo test -p nanocodec-web
cargo clippy -p nanocodec-web --all-targets -- -D warnings
node --test web/tests/*.test.js
node web/tests/reference-streams-wasm.mjs   # after tools/web/build.sh
NC_NANOCODEC_BIN=path/to/nanocodec python3 web/tests/one-frame-delay.py   # one frame of delay, all six codecs
python3 web/tests/one-frame-delay-files.py     # with a local file, to its last frame
python3 web/tests/one-frame-delay-sampled.py   # the same where the browser cannot read the file frame by frame
NC_NANOCODEC_BIN=path/to/nanocodec python3 web/tests/one-frame-delay-links.py   # over RTP and a lossy network
```

Codec decoder tests cover key/inter reference chains, relevant transforms and
prediction modes, malformed/truncated packets and reconstruction equality.
The browser demo was additionally exercised in Chromium with real WASM using
the test scene, simulated webcam, local video, all codec quantizer endpoints,
fast presets, downloads and mobile layout. Browser-produced default/fast
packets for the three codecs the demo had then (H.264, HEVC, AV1) were decoded by both independent standard decoders
and compared byte-for-byte with browser-WASM decoded I420 output.

## Initial VP9 and AV2

Both use native Rust encoders on the shared engine and independent decoders
(VP9 profiles 0 and 2; AV2 8-bit single-tile streams; gaps in docs/FAQ.md#conformance).
Their supported coding tools are listed in docs/handoff/vp9-av2.md.

## VVC

The same H.266 encoder and own-stream decoder as the CLI (`--codec vvc`, Default
or `--preset faster` (named `vvc-fast` when this was checked), 32x32 leaves, CTU 64): WASM packets are byte-identical to
native ones for the same input and settings, and the WASM decoder's output equals
the native reconstruction, which VVdeC and FFmpeg reproduce. Any even size is
coded (padded to 8, cropped by the conformance window). Downloads are Annex-B
(`.vvc`). The decoder accepts our own streams only.

After rebuilding the actual WASM module:

```sh
node web/tests/vp9-wasm-smoke.mjs
node web/tests/av2-wasm-smoke.mjs
node web/tests/vvc-wasm-smoke.mjs
node web/tests/sustained-wasm.mjs
python3 web/tests/browser-product-smoke.py
```

The last command requires Python Playwright and its Chromium installation
(`python3 -m pip install playwright`, then `python3 -m playwright install chromium`).
It starts an isolated local server/browser with a synthetic webcam and checks
both codec workers, pause/resume, live CBR changes, key requests and downloads.
The sustained test checks 9,600 encode/decode pairs for instance isolation and
memory stability. Neither test accesses a physical webcam or modifies another
demo server.
