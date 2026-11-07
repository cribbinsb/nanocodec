# Browser codec comparison

The page is static HTML/CSS/ES modules. `nc-web` supplies Rust encoders and
independent Rust decoders compiled to `wasm32-unknown-unknown` with SIMD128.
There is no upload endpoint, analytics, server-side encoding, or runtime CDN.

Build and serve from the repository root:

```sh
tools/web/build.sh
python3 -m http.server 8765 --bind 127.0.0.1 --directory web
```

The build requires Rust's `wasm32-unknown-unknown` target and wasm-bindgen CLI
**0.2.105**, matching the crate version in Cargo.lock. `WASM_BINDGEN` can name an
existing executable; `CARGO_TARGET_DIR` selects the build cache, and `BUILD_JOBS`
defaults to2. The build reserves8MiB of WASM stack for codec transform kernels.
Generated assets are placed in `web/pkg/` and can be hosted by any static server.
Use HTTPS for a remotely hosted camera demo. No cross-origin isolation headers
are needed: each worker has its own ordinary WASM memory.

## Controls and behavior

- **Test scene / Webcam / Video file:** the file must be playable by the browser.
  The input is fitted into the selected resolution with letterboxing.
- **Two versions:** choose H.264, HEVC or AV1 independently. Both workers get
  byte-identical RGBA source frames. Their displays advance together only after
  both decoders finish; there is never an unbounded frame queue.
- **Compression / quality:** native fixed QP (0–51 for H.264/HEVC,1–255 AV1
  qindex). Lower values usually preserve more detail at a larger bitrate.
  QP numbers are not comparable between codecs. This is not target-bitrate mode.
- **Fast:** uses the checked-in `candidates/h264-joint-fast`, `hevc-fast`, or
  `candidates/av1-joint-fast` preset. These are explicit speed/quality tradeoffs.
- **Live changes:** changing a setting restarts both pipelines on a keyframe and
  clears statistics/download buffers. Video files continue from their current
  playback position; the test scene restarts its deterministic animation.
- **Hold to view original:** pointer or Space/Enter reveals the shared source
  in both views. Release returns to independently decoded pixels.
- **Stop:** ends both workers and releases camera tracks. Switching away from
  the tab also stops capture; press Start to resume.
- **Download:** AV1 is IVF with captured media timestamps; H.264/HEVC are Annex-B
  elementary streams. Each view retains at most16MiB of complete packets from
  the beginning of the current run. When full, playback continues and the saved
  prefix remains downloadable. Elementary streams do not carry the capture
  timestamp gaps that can occur when processing cannot keep up.

## Measurements

Numbers summarize the last90 compared frames (or all available frames).
Bitrate is mean compressed bytes/frame × target fps, not network throughput.
Encode time includes RGBA→limited-range BT.601 I420 conversion; decode time
includes I420→RGBA conversion. Both are worker wall timings, not single-core
native CPU benchmarks. PSNR uses the same6:1:1 average of per-plane PSNR as the
harness, capped at100dB, against the converted encoder input. VMAF and MS-SSIM
are deliberately not fabricated or estimated in the live page.

The worker calls `BrowserEncoder.encode`, passes the resulting compressed
bytes to a separate `BrowserDecoder`, and displays only that decoder's pixels.
`BrowserDecoder.decoded_i420` exposes raw decoded samples for conformance tests.
No WebCodecs implementation or reference decoder is used in this path.

## Checks

```sh
cargo test -p nc-web
cargo clippy -p nc-web --all-targets -- -D warnings
node --test web/tests/*.test.js
```

Codec decoder tests cover key/inter reference chains, relevant transforms and
prediction modes, malformed/truncated packets and reconstruction equality.
The browser demo was additionally exercised in Chromium with real WASM using
the test scene, simulated webcam, local video, all codec quantizer endpoints,
fast presets, downloads and mobile layout. Browser-produced default/fast
packets for all three codecs were decoded by both independent standard decoders
and compared byte-for-byte with browser-WASM decoded I420 output.
