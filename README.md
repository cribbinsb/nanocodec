# nanocodec

Low-latency H.264, HEVC, AV1, VP9 and AV2 encoders with independent Rust subset decoders.
The codecs share analysis and DSP kernels and build natively or for WebAssembly.

## Browser comparison demo

Use a webcam, a local video, or the built-in motion scene. Two independent
encoder/decoder workers process the same source frames. Each version has its
own codec, bitrate target or fixed quantizer, speed preset and keyframe interval. The page shows
actual decoded pixels, bitrate, encode/decode timing and PSNR-YUV, and downloads
real compressed streams. Camera and video data stay in the browser.

```sh
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version 0.2.105 --locked
tools/web/build.sh
python3 -m http.server 8765 --bind 127.0.0.1 --directory web
```

Open **http://localhost:8765**. Camera access needs localhost or HTTPS. A browser
with WebAssembly SIMD is required; WebCodecs is not required. The Rust decoders
read compressed packets independently, not the encoder's reconstruction buffer.
Generated `web/pkg/` files are excluded from git; rebuild after Rust changes.
For an existing matching bindgen executable, set `WASM_BINDGEN=/path/to/wasm-bindgen`.

These decoders support the syntax emitted by nanocodec, not arbitrary H.264,
HEVC, AV1, VP9 or AV2 files. Input video files in the demo are opened by the browser,
then their frames are re-encoded by nanocodec. See [the demo guide](web/README.md)
for controls, timing interpretation and development checks.

## Native development

```sh
cargo build --release
cargo test --workspace
```

The command-line encoder reads raw I420, YV12 or NV12. Realtime rate control uses packet-size
feedback, current-frame complexity and a configurable buffer, with no lookahead:

```sh
nanocodec encode --codec av1 --input input.yuv --width 640 --height 360 \
  --fps 15 --frames 150 --bitrate 500 --peak-bitrate 1000 --buffer-ms 1000 \
  --output video.ivf
```

The native decoder writes raw I420:

```sh
nanocodec decode --codec av1 --input video.ivf --output decoded.yuv
```

H.264 and HEVC accept Annex-B input; see [CLI usage](crates/nc-cli/README.md).
Codec libraries expose `Decoder::decode(packet)` returning `nc_common::Picture`;
AV2 uses `Decoder::default()` for construction.
See [project status](docs/STATUS.md), [procedures](docs/PROCEDURES.md), and
[design notes](DESIGN_NOTES.md) for formats, conformance checks and performance
work. Reference benchmarks and native CPU measurements are separate from browser
wall-time measurements.

VP9 and AV2 are initial native subsets on `feature/vp9-av2`: 8-bit 4:2:0,
image dimensions divisible by eight, and one temporal layer. Both support
forward pictures, realtime rate control and browser decoding. Their compression
and speed are still being developed; see the [implementation handoff](docs/handoff/vp9-av2.md)
for supported tools, limits and independently checked results.
