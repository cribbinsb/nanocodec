# Gemini review of the browser demo (`web/`): triage (2026-12-01)

Source: Gemini's code, performance and UX review of the demo page
(`~/.gemini/antigravity-cli/brain/94cc5bac-…/web_demo_review.md`), checked against `main` at
`907336a1c` (line numbers had drifted). Each finding is classed **real**, **partly** (real
but smaller or different from the claim), **not a bug**, or **minor** (real, cosmetic), with
the evidence: a unit test (`web/tests/*.test.js`), a headless Chromium reproduction (before
and after, on the same build of the codec module), or the code read. Owner additions in the
same work: the layout "jiggle" (`43f8a9cc4`) and VP9 spatial SVC over the RTP link.

Reproductions (headless Chromium 148, `?views=live` unless said; before = `43f8a9cc4`):

| Check | Before | After |
|---|---|---|
| `change` listeners on view B's operating-point control after 6 starts (CDP `getEventListeners`) | 7 | 2 (the panel's own + the running view's) |
| View B (H.264) over RTP with analysis on: its statistics | "Analysis: loading the analysis decoder…" for ever | the statistics table |
| View B's decode time over RTP vs view A's over the bitstream link, same codec (H.264) | 3.0 vs 2.3 ms (the RTP figure timed PSNR + display copy, not the decoder) | 2.4 vs 2.4 ms |
| AV1 two spatial layers shown at the base, analysis overlay extent | 51 % x 50 % of the picture (top-left quarter) | 100 % x 100 % |
| Switching back up to the full layer over RTP (`rtp-layer-switch.py`, VP9 and AV1) | never happens (the waiting operating point was applied only on the bitstream path) | at the next key frame |
| Layout: live elements moving during 300 frames (`layout-stability.py`, opening page) | 125 | 0 |

## Section 1: bugs, leaks and races

| # | Finding | Verdict | Evidence | Fix |
|---|---|---|---|---|
| 1.1 | `LiveView` leaks its `change` listener (and its replay packets, up to 64 MiB) per restart | real | 7 listeners after 6 starts (table above). | `AbortController`, aborted in `terminate`; `sinceKey` dropped. |
| 1.2 | Display buffer recycling wedges after an SVC switch or GL→CPU fallback | real | `pixel-pool.test.js`: with the old rule (keep while fewer than 5) five stale-size buffers shut out every buffer of the new size, so every later frame allocated one. | `pixel-pool.js` `PixelPool`, shared by `decode-worker.js` and `original-worker.js`: stale sizes are dropped when passed over, the oldest dropped when full. |
| 1.3a | RTP `decodeMs` excludes the decode | real | Table above. | Each unit's `decode` timed; the stage adds scoring and the display copy. |
| 1.3b | No analysis over RTP (statistics stuck on "loading") | real | Table above; the layout test timed out on it. | `receiveOverRtp` posts the records, the PSNR map and queues MS-SSIM, as `decodeAndPost`. |
| 1.3c | Raising delay or jitter live gives a false freeze and a PLI with 0 % loss | partly | Read: after a delay increase of Δ no frame arrives for Δ ms, so the picture really does stop (a real receiver stalls too) and counts as frozen once Δ ≥ 3 frames. A PLI needs the freeze to outlast a round trip plus a frame, which at the new delay (RTT = 2 × delay) is longer than Δ: no PLI. | None (the freeze is real). |
| 1.3d | A freeze adds a bar per frame; a freeze longer than 10 s vanishes | real (minor) | `link-timeline.test.js`. | `timelineEvents`: an ongoing freeze replaces its bar; events leave by their end. |
| 1.4a | `openExact` race leaks a newer source's `VideoDecoder`s; partial `ViewSources` failures leak | real | Read: no generation check after `await`; `Promise.all` dropped the opened ones on a rejection. | Generation checked, a stale open closed; `allSettled`, all closed on any failure. |
| 1.4b | `ClipSource` output/error of a replaced decoder; duplicate index overwrite | partly | A closed `VideoDecoder` emits no more outputs (WebCodecs), so the race is theoretical; a duplicate index (two samples rounding to one frame) did leak a `VideoFrame`. | Both guarded. |
| 1.4c | `capture.js` staged/candidate `VideoFrame`s not closed on stop / switch to an exact source | real (minor: two frames held) | Read: `reset` runs only for sampled sources. | `FrameSource.release`, called by `stop`. |
| 1.4d | `Comparison.terminate` during `switchDecoder` orphans the new worker; encode worker keeps the old port | real | Read: the replacing worker is in no list until the replay ends. | `View.terminate` also ends `this.decoder`; a terminated view drops the replay; the old port is closed. |
| 1.4e | `closeShots` no-op on a promised `ImageBitmap` | real (engines without `VideoFrame`) | Read. | Closes through the promise. |
| 1.5a | `compiledModule` / `loadOptions` cache a rejected promise | real | Read. | Cleared on failure. The fallback's second fetch is kept: the HTTP cache serves it and teeing the 17 MB response would hold it twice. |
| 1.5b | `mp4.js` throws a `TypeError` on a non-standard MP4 | real | `mp4.test.js` fails before (TypeError), passes after. | `readMp4` returns null for a file it cannot parse (the `<video>` path takes it). |
| 1.5c | `webglcontextlost` timer not cleared; `onLost` twice; shaders not deleted | real (minor) | Read. | Timer cleared, `onLost` at most once, `deleteShader` after attach. |
| 1.6 | Stale record offsets on hovered/pinned blocks (and a `TypeError` once records are null) | real | Read: `update` reused offsets into the previous frame's `Int16Array`. | The block under the hovered point is looked up again in each new frame's records; no records hides the tip. |
| 1.7 | Overlays and hit-testing misaligned on a smaller spatial layer | real | Table above (AV1 L2, base layer). | Records drawn and hit-tested through `recordScale` (canvas size / decoded size). |
| 1.8 | VVC 1/16-pel vectors named "undefined" | real | `analysis.test.js` "VVC sixteenth-sample vectors". | `PRECISION_NAMES` gains "sixteenth". |
| 1.9a | Running means divide by all frames | real | `analysis.test.js` "running means". | Each value averaged over the frames that have it. |
| 1.9b | `drawIntra` uses `w`; negative widths on 4×4 blocks zoomed out | real (minor) | Read. | `min(w, h)`; sub-blocks under two screen pixels skipped. |
| 1.9c | Unbounded `msSsimScores` / `recoveries` | real (slow growth) | Read. | Sum and count; the last 20 recoveries. |
| 1.9d | `reset` keeps the tip and timer | real (minor) | Read. | Cleared, tip hidden. |
| 1.10 | Zoom chip and fullscreen button overlap; fullscreen click pins a record | real | Read (both top right, `z-index` 3; no `pointerdown` stop). | Fullscreen moved top left; its `pointerdown` stops. |
| 1.11 | `#keyframe` styling in the More menu; menu never closes on outside click / Escape | real | Read. | Stale rule removed; outside click and Escape close it. |
| 1.12 | Pinch zooms about the centre; lifting a finger jumps the pan | real | Read. | Zoom about the two pointers' midpoint; the remaining pointer takes over the drag. |
| 1.13a | Deep link without `stream` leaves A at 854×480 15 fps | real | Read: `showOriginal` kept A's defaults. | A takes B's linked size and rate. |
| 1.13b | Space/K during a decoder switch | real (minor) | Read: `togglePlayback` lacked the guard the Pause button has (it is disabled meanwhile). | Same guard. |
| 1.13c | `sourceChanged` after the list loads; stale `prepare` status | real (minor) | Read. | Re-checked; only the stream the view still wants reports. |
| 1.13d | "Video file" stops the comparison before a file is chosen | real | Read. | The picker opens first; a choice switches (a file chosen before plays again at once). |
| 1.13e | Copy has no `.catch` or confirmation | real (minor) | Read. | "Copied", or the command selected when the clipboard refuses. |
| 1.13f | CSS: `.detail-grid` columns, phone overflow, focus styles, contrast | see section 4 | | |

## Section 2: performance

Measured in headless Chromium 148 with the GPU disabled (software canvas and SwiftShader, as
every page test since the 2026-12-01 driver crash), on this PC under other agents' load
(load average 13-22), so medians of interleaved runs; `~/nanocodec-data/scratch/web-review/perf.py`
(fresh context per load; a traced 8 s window on the default page with analysis and the PSNR map
on, both views 854×480 30 fps) and the overlay micro-benchmark beside it. Decoded pictures,
streams and scores are unchanged (the colour and MS-SSIM inputs were checked equal).

| # | Finding | Verdict | Measured | Action |
|---|---|---|---|---|
| 2.1 | Cold-start waterfall (stream list → 300 ms debounce → clip → stream → only then the WASM module) | real | Time to first frame, 5 interleaved loads: median 765 → 516 ms (the quiet three: 589-765 → 349-516 ms) from a local server; over a real network the overlap saves more (the 17 MB module now downloads beside the clip and the stream). | Module download and compile start at page load; clip and pre-encoded stream fetched side by side; the opening start skips the debounce. |
| 2.2a | `queueScore` allocates two luma copies every frame | real (smaller than claimed here: 854×480) | With 2.2b: heap freed by GC 47.9 → 32.3 MB/s at the same 29.6 fps (1.61 → 1.09 MB a frame), GC time 39 → 28 ms/s, all page threads. | The copies go into two reused buffers, which travel to the metrics worker once a second and come back with the score (same frames scored). |
| 2.2b | `errorPixels` allocates per block | real | In the figure above. | Colours written in place; identical bytes over 110 000 values. |
| 2.2c | Recycle capture and packed-source buffers (or a SharedArrayBuffer ring) | real, not done | Most of the remaining ~1.1 MB a frame. The packed source travels encode → decode → page, which keeps it as the view's `original` (magnifier, debug log), so a pool needs a return path through three workers. | Follow-up, about half a day. |
| 2.3 | `ReferenceView` routes capture through the main thread | real, small | `pipeline-profile.py`, default page: all worker-message handling on the main thread is 0.98 ms of its 8.3 ms a frame (commit, paint and layout dominate). | Not done: under 1 ms a frame. |
| 2.4a | `preserveDrawingBuffer: true` | not changed | Matters only on a hardware GL path, which page tests must not use now; the page tests and screenshots read the canvas back. | Kept. |
| 2.4b | `LINEAR` texture filtering for scaled frames | rejected | The shader repeats nc-dsp's display scaling in exact integer arithmetic so both display paths show the same pixels; GPU bilinear filtering would not. | None. |
| 2.4c | CPU renderer resizes its scratch canvas every scaled frame | real | Exact. | Resized only on a size change. |
| 2.4d | SIMD RGBA conversion in the Original worker | real, not done | Original view on the CPU display path only; needs an nc-web export. | Follow-up. |
| 2.5a | `innerHTML` rebuilds every 250 ms (statistics, link chips) | real | Part of the layout fix (`43f8a9cc4`): built once, cells and chips updated in place, tooltips no longer drop. | Done. |
| 2.5b | Batch the overlay's Canvas2D calls | real | Synthetic 720p frame (3600 coding blocks, 30 % split), min of 3×40 draws: blocks 2.17 → 1.61 ms, blocks + vectors 3.89 → 3.48 ms, five layers 7.24 → 5.42 ms. Pixels equal except where two outlines' anti-aliased edges meet (at most 16/255 alpha); per-type opacity, no zero vectors and length-weighted vectors kept (`9fbbd71dd`). | One `Path2D` per style (`b0edcc650`). |
| 2.5c | Draw the test scene in the capture worker | real, not done | Test scene source only. | Follow-up, about half a day (OffscreenCanvas). |

## Section 3: presentation ideas (not built; the owner chooses)

| # | Idea | Effort |
|---|---|---|
| 3.1 | Videos and live metrics above the fold (legal note to the footer, tighter intro) | ~1 h: markup and CSS only; the notice slot keeps its no-jump rule; check the layout test and the phone width. |
| 3.2a | Split / wipe view (one canvas, draggable divider) | ~1 day: a third layout drawing both views' pictures into one canvas (both renderers, GL and CPU), the divider input, zoom and analysis overlays through it. |
| 3.2b | A/B flicker (hold a key or tap 1/2) | ~2-3 h: toggles which view's picture shows in one viewport (both already share zoom); a shortcut and a badge. |
| 3.3 | Live logarithmic bitrate slider in CBR; loss slider and "Drop burst now" over RTP | ~3-4 h: rate changes already apply live; a burst needs a one-shot drop in `network.js` (seeded runs stay repeatable). |
| 3.4 | A vs B metric deltas (+0.8 dB, 1.4× faster, −12 % kbps) | ~1-2 h: from the panels' running averages, with the not-comparable cases (different size or rate) said instead of a delta. |
| 3.5 | One-click showcase presets | ~2-3 h: deep links already set most of it (`deep-link.js`); add a strip and the RTP / SVC / analysis states to the link format. |
| 3.6a | Analysis and PSNR map over RTP | done here (1.3b). |
| 3.6b | A − B PSNR delta heat map | ~0.5 day: both views' maps exist; needs one shared grid when the sizes differ and a diverging scale. |
| 3.6c | QP / bits scale bars; HiDPI and tooltips on the link timeline | ~2 h. |
| 3.6d | Permanent fullscreen and +/− buttons; drag-and-drop files; `hvc1`/`av01`/`vp09` in `mp4.js` | ~2 h for the buttons and drop; ~0.5 day for the sample entries (each needs its codec string and config box, and a test clip). |

## Section 4: cleanups

| Item | Action |
|---|---|
| `styles.css`: one minified line plus appended overrides, repeated rules, redundant `[hidden]` rules | Formatted one declaration per line with a header; 274 → 258 rules (a repeated rule of one media width merged into its first place where no rule between sets the same property; every `X[hidden]{display:none}` under the global `[hidden]{display:none!important}` dropped). Checked equal by the computed style of every element in three page states (908-1392 elements each; the only difference was a cached `::before` of the Step button re-enabled during the pause). Then the deliberate changes: muted text `#666f6b` (4.74:1 on the page, was 2.9-4.2:1 for four greys), the details grid two columns for its two items, a focus outline for links and text areas, and at 320 px the metrics in two rows and the view's source buttons wrapping. |
| Duplicate helpers | `html.js`: `escapeHtml` (three copies) and `options` (two; panel.js's did not escape labels); `PRECISION_NAMES` exported once; `UDP_IP_OVERHEAD_BYTES` used by `rtp-link.js`; the encode worker converts through `ViewSourceFrame.load` like the other workers; the analysis record conventions (`CODEC_UNITS`, `ANALYSIS_CODECS`) moved into `codecs.js`. |
| Small fixes (`Object.hasOwn` layout, `rendition` guard, `crypto.subtle` on plain HTTP, `qpRange` without blocks, `frame = null` after `free`) | Done in `b0edcc650`. |

## Owner additions

- **Layout jiggle** (`43f8a9cc4`): `web/tests/layout-stability.py` (four scenarios, 300
  frames each, fails on any live element moving more than 1 px): 125 → 0 moving elements on
  the opening page, 73 → 0 with a lossy RTP link; fixed-width statistics columns and share
  rows that list the same categories, tabular digits, fixed badge fields and link chips.
- **VP9 spatial SVC over RTP** (`b0edcc650`): the stale gate removed; a VP9 layer frame
  arrives alone over RTP, so the decoder now gets the stream size from the view
  (`BrowserDecoder.set_stream_size`); `web/tests/rtp-layer-switch.py` (VP9 and AV1 down to the
  base and back up over RTP) and VP9 L2T1 with enhancement loss in the product smoke.

## Commits

`43f8a9cc4` layout jiggle; `b0edcc650` section 1 fixes and VP9 over RTP; the performance and
cleanup commits after it. Page tests run with the GPU disabled. `browser-product-smoke.py`'s
last check (the automatic display choice is the CPU path) fails only under `--disable-gpu`,
where Chromium offers SwiftShader WebGL without the performance caveat, before and after
these changes alike.
