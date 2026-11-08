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

The headline comparison is **real-use CBR**: every encoder, ours and the anchors, runs its own rate control at
150, 300, 600 and 1200 kbps (720p30, 150 frames, 11 held-out natural clips in five classes: bodycam, crowd, low
light, pan, static). BD-rate is computed on the rates actually achieved, averaged over the classes. Quality is
measured three ways: **PSNR-YUV, VMAF NEG and MS-SSIM**. **Negative means fewer bits than the comparison encoder
for the same quality.** Every stream is decoded and checked bit-exact by the reference decoders.

We quote VMAF NEG (the "no enhancement gain" model) rather than plain VMAF. An independent adversarial review found
that plain VMAF v1 rewards our encoders' contrast-preserving tuning by roughly 20 points of BD-rate against SVT-AV1,
and that this advantage disappears under NEG. The plain VMAF v1 numbers are in the last column for reference only.

### Against the realtime baselines (CBR)

| nanocodec | vs | PSNR-YUV | VMAF NEG | MS-SSIM | (VMAF v1) |
|---|---|---:|---:|---:|---:|
| H.264 | openh264 (realtime) | **−24.0%** | **−26.7%** | **−15.5%** | −30.3% |
| HEVC | SVT-AV1 M12 `--rtc` | **−15.3%** | +1.4% | **−16.8%** | −23.4% |
| AV1 | SVT-AV1 M12 `--rtc` | **−16.9%** | −2.4% | **−9.0%** | −21.9% |

Our H.264 is clearly ahead of openh264 on every metric. Our HEVC and AV1 beat SVT-AV1's realtime mode by 15–17% on
PSNR and 9–17% on MS-SSIM, and are **level with it on VMAF NEG**. Our worst frames are also much better than SVT's
(worst-1% PSNR BD about −35%).

### Against x264 and x265 (CBR)

All runs are single-threaded, low-latency (`--tune zerolatency`) and use no B-frames.

| nanocodec | vs | PSNR-YUV | VMAF NEG | MS-SSIM | (VMAF v1) |
|---|---|---:|---:|---:|---:|
| H.264 | x264 `veryfast` | **−18.0%** | **−23.9%** | **−4.8%** | −24.3% |
| HEVC | x265 `superfast` | **−10.4%** | +3.3% | **−11.3%** | −15.2% |

Our H.264 beats x264 `veryfast` at lower CPU (0.83× in fixed-QP timing). Our HEVC beats x265 `superfast` on PSNR and
MS-SSIM at **about a fifth of its CPU**, but is slightly behind it on VMAF NEG (median clip +8%).

### Where we are still weak

- H.264 on static scenes: the worst 1% of frames are worse than openh264's, and quality pulses at key frames.
- HEVC and AV1 key frames on panning content stand out more than SVT-AV1's (a visible pulse every key frame).
- H.264 rate control overshoots at least one ladder target by more than 10% on 9 of 11 clips.

These are being worked on; the scoreboard in [docs/STATUS.md](docs/STATUS.md) is updated as they land.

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
