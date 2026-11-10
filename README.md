# nanocodec

**Real-time video streaming from edge devices to the cloud and the browser.** nanocodec encodes live camera video
on small, power-limited devices (cameras, bodycams, drones, robots) with low delay and few bits, and decodes it
anywhere, including in a web page through our own WebAssembly decoders.

Six codecs share one Rust engine: **H.264, HEVC, AV1, VP9, AV2 and VVC (H.266)**.

**[Try the live browser demo](https://cribbinsb.github.io/nanocodec/)**: compare two codecs side by side on your
webcam or a built-in scene. Encoding and decoding both run locally in your browser.

## Why it exists

- **Encode on the edge.** Real time on one core of an embedded ARM CPU (NVIDIA Jetson class) as well as x86.
  Forward prediction only, no lookahead, CBR within a strict 1 s buffer, and resilience for lossy links
  (temporal layers, long-term references, intra refresh, keyframe on request).
- **Decode anywhere, especially the browser.** Our decoders compile to WebAssembly with SIMD, so a page can play our
  streams with no plugin and no dependence on the browser's own codecs. Fast WASM decode is a first-class target.
- **One engine, six codecs.** Motion search, mode decision, partitioning, rate control and temporal structure are
  shared; each codec adds only its syntax, transforms, entropy coding and loop filters. An engine improvement lands
  in every codec at once.
- **Standards-strict.** No custom syntax, ever. Every stream we report decodes bit-exactly in the standard decoders.

## Quality and speed

![Bitrate saving vs encode speed, one Jetson Orin Nano core](docs/results/bd-vs-speed.svg)

![Bitrate saving vs encode speed, one Ryzen 9 5950X core](docs/results/bd-vs-speed-x86.svg)

**How to read the charts:** up is fewer bits for the same quality (BD-rate against x264 `medium`, lower is better),
right is faster (single-thread encode frames per second at 720p). Top: one Jetson Orin Nano ARM core; bottom: one
Ryzen 9 5950X x86 core. Every encoder, ours and the references, runs its own real-time CBR on the same ladder
(150–1200 kbps at 720p30, 11 natural validation clips that are never used for tuning); quality is the mean of PSNR-YUV, VMAF NEG and MS-SSIM.

| Codec | Preset | Bits vs x264 medium | Jetson fps | PC fps | Head to head (same points) |
|---|---|---:|---:|---:|---|
| H.264 | Default | −12.8%‡ | 96 | 168 | −24.0% vs openh264 |
| H.264 | Fast | −11.3%‡ | 102 | 176 | −16.1% vs x264 `veryfast` |
| H.264 | Faster | −10.6% | 107 | 262 | −21.6% vs openh264 (111 / 195 fps) |
| HEVC | Default | −45.4%‡ | 49 | 97 | −11.0% vs x265 `medium`; −16.4% vs SVT-AV1 M12 `--rtc` |
| HEVC | Fast | −41.0%‡ | 73 | 137 | −5.6% vs x265 `superfast` |
| AV1 | Default | −45.7%‡ | 40 | 80 | −23.5% vs SVT-AV1 M12 `--rtc`; level with SVT-AV1 M8 (−0.6%) |
| AV1 | Fast | −38.3%‡ | 61 | 126 | −11.5% vs SVT-AV1 M12 `--rtc` |
| VP9 | Default | −43.1% | 33 | 72 | −35.1% vs libvpx realtime (cpu-used 7) |
| VP9 | Fast | −42.0%‡ | 47 | 97 | −34.5% vs libvpx realtime (cpu-used 9) |
| AV2 | Default | −47.5%‡ | 28 | 65 | −4.3% vs our AV1; −5.0% vs SVT-AV1 M8 |
| AV2 | Fast | −44.2%‡ | 39 | 86 | +10.7% vs AV2 Default |
| VVC | Default | −47.5%‡ | 27 | 59 | −4.3% vs our HEVC; −14.8% vs x265 `medium` |
| VVC | Fast | −45.1%‡ | 42 | 81 | +5.8% vs VVC Default |

For reference (Jetson / PC fps): SVT-AV1 M12 `--rtc` −35.5%‡ at 71 / 154, SVT-AV1 M8 −47.5%‡ at 14 / 45, x265
`medium` −38.4%‡ at 8 / 26, x264 `medium` 0% at 27 / 68, openh264 +23.1% at 111 / 195. Negative means fewer bits than
the comparison for the same quality. ‡ Some clips (bodycam_airport for most encoders, static clips for AV1 and AV2)
have no reliable rate overlap with x264 `medium`; they are measured through one intermediate encoder that overlaps
both, and the direct-only means are in [bd-vs-speed.md](docs/results/bd-vs-speed.md). Builds: 21e57063.

Full tables, per-class results, results on content we never tuned on, the method and the caveats:
**[docs/results/](docs/results/README.md)**.

## Presets

Each codec has a **Default** (quality point) and a **Fast** preset (speed point):
`--preset h264-fast | hevc-fast | av1-fast | vp9-fast | av2-fast | vvc-fast`. H.264 also has `h264-faster`, a speed
point close to openh264's speed that still uses about 22% fewer bits ([details](docs/handoff/h264-faster.md)).

## Decoders

Our own Rust decoders, natively and in WebAssembly. 8-bit only (no 10-bit).

| Codec | Status |
|---|---|
| H.264 | Constrained High profile: 65/65 conformance streams MD5-exact |
| HEVC | Main profile: 136/136 conformance streams exact |
| AV1 | Main profile, 8-bit 4:2:0: 176/176 libaom conformance vectors |
| VP9 | Profile 0: 303/303 conformance vectors |
| AV2 | Our streams, bit-exact with avmdec and dav2d |
| VVC | Our streams, bit-exact with VVdeC and FFmpeg; Main-profile conformance in progress |

Encoder output is also checked against the standard decoders (H.264: JM and FFmpeg; HEVC: HM and FFmpeg; AV1: aomdec
and dav1d; VP9: vpxdec and FFmpeg; AV2: avmdec and dav2d; VVC: VVdeC and FFmpeg) by per-frame hashes against the
encoder's reconstruction, plus a randomized syntax-stress test that forces random legal coding decisions.

## Quick start

```sh
cargo build --release
cargo test --workspace
```

Encode raw I420 (or `--input-format yv12|nv12`) in real-time CBR, then decode:

```sh
target/release/nanocodec encode --codec av1 --input input.yuv --width 1280 --height 720 \
  --fps 30 --frames 150 --bitrate 600 --buffer-ms 1000 --output video.ivf
target/release/nanocodec decode --codec av1 --input video.ivf --output decoded.yuv
```

`--codec h264 | hevc | av1 | vp9 | av2 | vvc`. H.264, HEVC and VVC use Annex-B; AV1, VP9 and AV2 use IVF. Fixed
quantizer, temporal layers, timestamps, intra refresh and the rate-control options are in
[CLI usage](crates/nc-cli/README.md). Libraries expose `Decoder::decode(packet)`; a C API (static or dynamic
library) is in `crates/nc-capi`.

### Browser demo

**Live: https://cribbinsb.github.io/nanocodec/**. Two independent encoder/decoder workers process the same frames
(webcam, local video or the built-in scene), each with its own codec, bitrate or quantizer, preset and keyframe
interval. It shows the decoded pixels, bitrate, timing and PSNR, and can download the real streams. Nothing leaves
the browser. H.264, HEVC, AV1, VP9 and AV2 run in the demo; VVC is native-only for now.

```sh
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version 0.2.105 --locked
tools/web/build.sh
python3 -m http.server 8765 --bind 127.0.0.1 --directory web   # open http://localhost:8765
```

See [the demo guide](web/README.md).

## Project layout

```
crates/
  nc-common/     planes, bit I/O, YUV I/O, errors
  nc-dsp/        pixel kernels: scalar reference + AVX2 / NEON / WASM SIMD128 (the only unsafe code)
  nc-analysis/   pyramid, motion estimation, pre-analysis, adaptive quantisation
  nc-encoder/    shared engine: mode decision, rate control, references, the CodecBackend trait
  nc-h264/ nc-hevc/ nc-av1/ nc-vp9/ nc-av2/ nc-vvc/   one backend + subset decoder per codec
  nc-capi/       C ABI          nc-cli/  command line          nc-web/  WASM bindings
  nc-checkasm/   SIMD-vs-reference tests and kernel benchmarks
eval/   evaluation harness       tools/   build, CI and dev scripts       web/   browser demo
```

Design: [DESIGN_NOTES.md](DESIGN_NOTES.md). Current state: [docs/STATUS.md](docs/STATUS.md). Per-area notes:
[docs/handoff/](docs/handoff/). How to build, measure and land changes: [docs/PROCEDURES.md](docs/PROCEDURES.md).

## Licence

BSD 3-Clause; see [LICENSE](LICENSE). Ideas and code reimplemented from BSD-licensed projects are attributed in
[THIRD_PARTY.md](THIRD_PARTY.md). GPL tools (x264, x265, FFmpeg) are used only as external comparison and
verification binaries; no GPL code is included.
