# nanocodec

**Fast, low-latency video encoders for live camera streams: H.264, HEVC and AV1 (with VP9 and AV2 in progress).
One shared Rust engine, five standard-conformant codecs, single-core real time, and Rust decoders that run in the
browser.**

**[▶ Try the live browser demo](https://cribbinsb.github.io/nanocodec/)**: compare any two codecs side by side on your
webcam or the built-in test scene. Everything runs locally in your browser via WebAssembly.

nanocodec targets live, low-bitrate camera video (bodycams, CCTV, crowds, low light, pans) with forward prediction
only and no lookahead. Every codec plugs into one shared engine for motion search, mode decision, rate control and
temporal structure, so an improvement in the engine lands in every codec at once.

## Results

All numbers are BD-rate on 11 held-out natural clips (150 frames each), using native VMAF v1 and PSNR-YUV. Every
stream is decoded and checked bit-exact by the reference decoders. **Negative means fewer bits than the comparison
encoder for the same quality.** CPU is single-core time on an NVIDIA Jetson Orin Nano (Cortex-A78AE), with stream
sizes matched within 10%.

### Against the realtime baselines

| nanocodec | vs | PSNR BD | VMAF BD | CPU vs baseline |
|---|---|---:|---:|---:|
| H.264 | openh264 (realtime) | **−25.5%** | **−32.3%** | 1.15× |
| HEVC | SVT-AV1 M12 `--rtc` | **−13.3%** | **−17.9%** | 1.20× |
| HEVC Fast | SVT-AV1 M12 `--rtc` | **−12.2%** | **−17.8%** | 1.15× |
| AV1 | SVT-AV1 M12 `--rtc` | **−13.5%** | **−19.2%** | 1.44× |
| AV1 Fast | SVT-AV1 M12 `--rtc` | **−10.8%** | **−13.5%** | 1.21× |

Our **HEVC beats SVT-AV1's realtime mode**, an AV1 encoder, by 13–18%. Our AV1 beats it by 13–19%.

### Against x264 and x265

All runs are single-threaded, low-latency (`--tune zerolatency`) and use no B-frames.

| nanocodec | vs | PSNR BD | VMAF BD | CPU vs theirs |
|---|---|---:|---:|---:|
| H.264 | x264 `veryfast` | **−9.4%** | **−11.5%** | **0.83×** |
| H.264 | x264 `ultrafast` | **−45.3%** | **−33.8%** | 1.89× |
| HEVC | x265 `superfast` | **−7.0%** | **−7.8%** | **0.20×** |
| HEVC | x265 `ultrafast` | **−17.4%** | **−12.8%** | **0.28×** |
| HEVC | x264 `veryfast` | **−35.9%** | **−39.2%** | |
| AV1 | x265 `superfast` | **−6.9%** | **−11.0%** | |

Our H.264 matches x264 `veryfast` on moving content and wins by a wide margin on static scenes (the median clip is
about even), while using less CPU. Our HEVC is likewise close to x265 `superfast` on moving content and ahead on static
scenes, at **about a fifth of its CPU**. The averages above are pulled down by large wins on two static clips.

These are fixed-QP comparisons. Our encoders vary QP across frames (a temporal QP cadence) while x264 and openh264 at
fixed QP do not, which favours us somewhat; SVT-AV1 uses a similar cadence, so the SVT comparisons are like for like. A
real-use CBR comparison and an independent adversarial review (new clips, metrics and methods) are under way; results
will replace these numbers where they differ.

Methodology, per-clip results and how to reproduce them are in [docs/STATUS.md](docs/STATUS.md) and the
[procedures](docs/PROCEDURES.md). Anchor versions and command lines are in
[tools/anchors/README.md](tools/anchors/README.md).

## What's inside

- **One engine, many codecs.** Pre-analysis, hierarchical motion estimation, mode decision, rate control,
  temporal layers and reference management are shared. Each codec supplies only its syntax, transforms, entropy
  coding and loop filters through a `CodecBackend` trait.
- **Built for live video.**
  - Real-time CBR with buffer control and a quality ceiling.
  - Adaptive hierarchical-P temporal layers (L1T2/L1T3) for seeking and scalability.
  - Long-term references with loss-feedback recovery.
  - Intra refresh and keyframe on request.
  - Mid-stream changes of bitrate, resolution and frame rate.
  - Variable frame rate, odd frame sizes, and NV12/I420 input.
- **Standards-strict.**
  - No custom syntax, ever.
  - Each codec is checked bit-exact by its standard decoders:
    - H.264: JM and FFmpeg.
    - HEVC: HM and FFmpeg.
    - AV1: aomdec and dav1d.
    - VP9: vpxdec and FFmpeg.
    - AV2: avmdec and dav2d.
  - Checks compare per-frame hashes against the encoder's reconstruction.
  - A randomized syntax-stress test forces random legal coding decisions (partitions, modes, motion vectors,
    transforms, filter parameters), together with every real-use feature, and checks every stream against every
    reference decoder.
- **Fast kernels, safe code.**
  - Written in Rust.
  - `unsafe` is confined to the SIMD kernel crate (AVX2, NEON and WebAssembly SIMD128).
  - Every kernel is checked bit-exact against a scalar reference.
- **Decoders in the browser.** Our own subset decoders compile to WebAssembly, so the demo needs no WebCodecs.
- **Embeddable.** C API (static or dynamic library) plus a command-line encoder and decoder.

## Browser comparison demo

**Live: https://cribbinsb.github.io/nanocodec/**

Compare two encoders side by side on your webcam, a local video, or the built-in motion scene. Two independent
encoder/decoder workers process the same frames. Each side has its own codec, bitrate target or fixed quantizer,
preset and keyframe interval. The page shows the actual decoded pixels, bitrate, encode/decode timing and PSNR, and
can download the real compressed streams. Camera and video never leave the browser.

```sh
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version 0.2.105 --locked
tools/web/build.sh
python3 -m http.server 8765 --bind 127.0.0.1 --directory web
```

Open **http://localhost:8765**. Camera access needs localhost or HTTPS. A browser with WebAssembly SIMD is
required. The decoders read the compressed packets independently of the encoder. They support the syntax nanocodec
emits, not arbitrary H.264/HEVC/AV1/VP9/AV2 files. See [the demo guide](web/README.md).

## Native use

```sh
cargo build --release
cargo test --workspace
```

The command-line encoder reads raw I420, YV12 or NV12:

```sh
nanocodec encode --codec av1 --input input.yuv --width 640 --height 360 \
  --fps 15 --frames 150 --bitrate 500 --peak-bitrate 1000 --buffer-ms 1000 \
  --output video.ivf
nanocodec decode --codec av1 --input video.ivf --output decoded.yuv
```

H.264 and HEVC use Annex-B; AV1, VP9 and AV2 use IVF. See [CLI usage](crates/nc-cli/README.md). Codec libraries
expose `Decoder::decode(packet)` returning `nc_common::Picture`.

## Status

H.264, HEVC and AV1 are the production codecs. **VP9 and AV2** were recently moved onto the shared engine and are
improving fast:
- VP9 is within about 10% of our HEVC on PSNR.
- AV2 is within 0.1–0.8 dB of our AV1 at 300 kbps and ahead on static and bodycam content.

See [docs/STATUS.md](docs/STATUS.md) for current numbers, [DESIGN_NOTES.md](DESIGN_NOTES.md) for the architecture,
and [docs/handoff/](docs/handoff/) for per-area notes.

## License

BSD 3-Clause; see [LICENSE](LICENSE). Third-party attributions (ideas and code reimplemented from BSD-licensed
projects) are in [THIRD_PARTY.md](THIRD_PARTY.md). GPL tools (x264, x265, FFmpeg) are used only as external
comparison and verification binaries; no GPL code is included.
