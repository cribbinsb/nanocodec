# nanocodec

**Real-time video streaming from edge devices to the cloud and the browser.** Fast, low-latency encoders for live
camera streams (H.264, HEVC, AV1, VP9 and AV2) on one shared Rust engine, with matching decoders that run in the
browser via WebAssembly.

**[▶ Try the live browser demo](https://cribbinsb.github.io/nanocodec/)**: compare any two codecs side by side on your
webcam or the built-in test scene. Everything, encoding included, runs locally in your browser via WebAssembly.

nanocodec is built for one job: getting live video from small, power-limited devices (cameras, bodycams, drones,
robots) to a server or straight into a web page, with low delay and few bits. That shapes everything:

- **Encode on the edge.** Single-core real time on embedded ARM (NVIDIA Jetson class) as well as x86, with forward
  prediction only, no lookahead, CBR within a strict buffer, and robustness features (temporal layers, long-term
  references, keyframe on request) for lossy links.
- **Decode anywhere, especially the browser.** Our own subset decoders compile to WebAssembly with SIMD, so a web page
  can decode our streams directly, with no plugin and no dependency on the browser's built-in codecs. Fast WASM
  decode is a first-class target. The encoders run in WASM too, which makes browser-to-browser or browser-to-cloud
  capture possible.
- **One engine, five codecs.** Every codec plugs into one shared engine for motion search, mode decision, rate
  control and temporal structure, so an improvement in the engine lands in every codec at once. All streams are
  strictly standard-conformant.

## Results

### Bitrate vs speed, all codecs on one scale

![Bitrate vs encode speed](docs/results/bd-vs-speed.svg)

Every encoder, ours and the references, runs its own real-time rate control on the same CBR ladder
(150–1200 kbps at 720p30, 11 held-out natural clips, 150 frames) and is compared with one neutral anchor,
x264 `medium --tune zerolatency` without B-frames. The vertical axis is class-balanced BD-rate on the achieved
rates (the J composite of PSNR-YUV, VMAF NEG and MS-SSIM; lower is better, bars are the per-clip interquartile
range); the horizontal axis is single-thread encode speed on one Jetson Orin Nano core at the 600 kbps rung.
Our AV1, AV2, VP9 and HEVC sit at −42 to −45% at 25–48 fps: level with SVT-AV1's best quality point (its slower
M8 preset, −45% at 14 fps) at two to three times its speed, and our AV1 and HEVC are on the Pareto front. The Fast
presets give −37 to −39% at 46–73 fps. Our H.264 is 7% ahead of x264 medium at 3× its speed and 24% ahead of
openh264; our young VVC is level with x265 medium and superfast at 1.7–2.5× their speed. Table, selected head-to-head pairs and the
method: [docs/results/bd-vs-speed.md](docs/results/bd-vs-speed.md).

The headline comparison is **real-use CBR**: every encoder, ours and the anchors, runs its own rate control at
150, 300, 600 and 1200 kbps (720p30, 150 frames, 11 held-out natural clips in five classes: bodycam, crowd, low
light, pan, static). BD-rate is computed on the rates actually achieved, averaged over the classes. Quality is
measured three ways: **PSNR-YUV, VMAF NEG and MS-SSIM**. **Negative means fewer bits than the comparison encoder
for the same quality.** Every stream is decoded and checked bit-exact by the reference decoders, and every point is
replayed through a strict 1-second buffer model.

We quote VMAF NEG (the "no enhancement gain" model) rather than plain VMAF. An independent adversarial review found
that plain VMAF's "enhancement gain" credits our encoders with roughly 20 points of BD-rate against SVT-AV1,
and that this advantage disappears under NEG. Plain VMAF is in the last column for reference only.

### Against the realtime baselines (CBR)

| nanocodec | vs | PSNR-YUV | VMAF NEG | MS-SSIM | (VMAF) |
|---|---|---:|---:|---:|---:|
| H.264 | openh264 (realtime) | **−25.4%** | **−31.3%** | **−18.2%** | −34.3% |
| HEVC | SVT-AV1 M12 `--rtc` | **−21.6%** | **−8.6%** | **−20.7%** | −26.8% |
| AV1 | SVT-AV1 M12 `--rtc` | **−33.2%** | **−13.8%** | **−24.0%** | −30.3% |
| VP9 | our HEVC | **−4.8%** | **−3.4%** | +3.7% | +10.8% |
| AV2 | our AV1 | +4.0% | +0.7% | +0.8% | +3.5% |

Our H.264 is clearly ahead of openh264 on every metric. Our HEVC and AV1 beat SVT-AV1's realtime mode by 22–33% on
PSNR, 21–24% on MS-SSIM and 9–14% on VMAF NEG. Our worst frames are much better than SVT's (worst-1% PSNR BD
−40 to −45%), and none of our points breaks the 1 s buffer.

VP9 and AV2 are compared against our own HEVC and AV1, since matching those is their goal. **Our AV2 is level with
our AV1** (0.7–4% behind): our AV1 gained more than our AV2 in the latest round of work. **Our VP9 is about level
with our HEVC** overall: ahead on PSNR and VMAF NEG, behind on MS-SSIM, and still weaker on fast motion at low rates.
On the fixed-QP scoreboard, our AV2 beats SVT-AV1 M12 by about 16% on PSNR.

### Against x264 and x265 (CBR)

All runs are single-threaded, low-latency (`--tune zerolatency`) and use no B-frames.

| nanocodec | vs | PSNR-YUV | VMAF NEG | MS-SSIM | (VMAF) |
|---|---|---:|---:|---:|---:|
| H.264 | x264 `veryfast` | **−21.1%** | **−25.5%** | **−10.5%** | −24.7% |
| HEVC | x265 `superfast` | **−17.2%** | **−6.6%** | **−16.2%** | −21.6% |

Our HEVC runs at **about a quarter of x265 `superfast`'s CPU** (48 vs 12 fps on one Jetson core).

### On content we never tuned on

The same comparison on 12 pristine AOM test clips that were never used for tuning (CrowdRun, ParkJoy, Riverbed,
MountainBike, TreesAndGrass, talking heads, 270p to 1080p):

| nanocodec | vs | PSNR-YUV | VMAF NEG | MS-SSIM |
|---|---|---:|---:|---:|
| H.264 | openh264 | **−18.5%** | **−28.6%** | **−11.5%** |
| H.264 | x264 `veryfast` | −3.3% | +2.8% | +8.6% |
| HEVC | SVT-AV1 M12 | **−13.5%** | +1.1% | **−9.5%** |
| HEVC | x265 `superfast` | **−11.5%** | +15.1% | **−9.4%** |
| AV1 | SVT-AV1 M12 | **−19.7%** | **−8.8%** | **−6.8%** |

The wins against openh264 and SVT-AV1 hold. Against x264 and x265 the picture is mixed: we win big on studio and
conference content but lose on fine moving texture (water, foliage, grass).

### Where we are still weak

- Fine pristine texture (Riverbed, TreesAndGrass, ParkJoy), against x264 and x265 in particular.
- Frame-to-frame flicker is higher than x264's and x265's on most clips.
- Key frames on panning content stand out more than SVT-AV1's.
- On a few bodycam clips our worst frames are worse than SVT-AV1's.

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

All five codecs run on the shared engine and are checked bit-exact against their standard decoders. H.264, HEVC and
AV1 are the most mature. AV2 now beats our AV1 on quality at about 1.4x its CPU on the PC (about 2x on ARM, being worked on);
VP9 is about level with our HEVC on quality and costs about 1.5x its CPU on ARM.

See [docs/STATUS.md](docs/STATUS.md) for current numbers, [DESIGN_NOTES.md](DESIGN_NOTES.md) for the architecture,
and [docs/handoff/](docs/handoff/) for per-area notes.

## License

BSD 3-Clause; see [LICENSE](LICENSE). Third-party attributions (ideas and code reimplemented from BSD-licensed
projects) are in [THIRD_PARTY.md](THIRD_PARTY.md). GPL tools (x264, x265, FFmpeg) are used only as external
comparison and verification binaries; no GPL code is included.
