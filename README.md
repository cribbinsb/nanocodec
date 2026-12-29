# nanocodec

[![crates.io](https://img.shields.io/crates/v/nanocodec.svg)](https://crates.io/crates/nanocodec) [![docs.rs](https://img.shields.io/docsrs/nanocodec)](https://docs.rs/nanocodec) [![License: BSD-3-Clause](https://img.shields.io/badge/license-BSD--3--Clause-blue.svg)](LICENSE)

**WebAssembly decoders and a low-latency Rust encoder for H.264, HEVC, VVC, AV1, VP9 and AV2 (draft).**

Decode video from other encoders directly in a browser, even when the browser has no native decoder
for the format. You can play an HEVC camera feed, inspect individual frames or experiment with VVC
using the same JavaScript API. All six decoders also run natively.

For live video from drones, robots and cameras, one encoder engine shares motion search, rate control
and block decisions across the six formats. It targets limited bandwidth and a single CPU core.
By default it never waits for a future frame. You can also let it wait for exactly [one frame](#one-frame-of-delay),
which lets it use B-frames for better compression.

Experimental software, written by [AI coding agents under one person's direction](#how-it-was-built).

**[Try it in your browser](https://cribbinsb.github.io/nanocodec/)** · [Decoder speeds](#webassembly-decoding) · [Encoder results](#encoding-performance) · [Docs](https://cribbinsb.github.io/nanocodec/docs/) · [FAQ](docs/FAQ.md)

The demo compares a pre-encoded x264 clip with nanocodec H.264 running live. Choose **Blocks & PSNR map**
to see motion vectors, or **Packet loss + LTR** to watch the receiver recover after losing packets.
**One frame of delay** runs AV1 with and without B-frames side by side.
You can also try your webcam. All six formats encode and decode locally in WebAssembly.

## Encoding performance

<!-- readme_chart.py headline -->
We tested one thread, no B-frames or lookahead, and constant bitrate with a one-second buffer.
Rates ranged from 300 to 1200 kbps at 720p30, scaled for each clip.
The chart shows nanocodec 0.13.0 on AWS Graviton 4 across 92 held-out camera clips.
<!-- /readme_chart.py -->
The optional frame of delay is off in the chart.

We tuned nanocodec for the same objective metrics we report here (PSNR-YUV, VMAF and MS-SSIM).
We score them on the GPU with [our fork of VMAFx](https://github.com/cribbinsb/vmafx), checked against libvmaf.
These are our own measurements. We haven't run a viewing study.

![Bitrate versus encoding speed on held-out camera clips, AWS Graviton 4](docs/images/bd-vs-speed-bp4.svg)

Lower means fewer bits at equivalent measured quality. Further right means faster encoding.
The dashed lines trace the best speed and bitrate combinations for nanocodec (blue) and
the reference encoders (orange).

<!-- readme_chart.py behind -->
- **H.264 varies by dataset.** At equivalent measured quality, our `medium` preset used
  14.4% fewer bits on 92 camera clips, 4.7% more bits on 90 VC-1K video calls and
  6.4% fewer bits on 33 AOM-CTC clips compared with x264 `medium`.
- **Speed varies by format.** On the camera clips, our HEVC `medium` ran at
  4.17× the speed of x265 `medium`. Our AV1 `medium` ran at
  0.78× the speed of SVT-AV1 M10 and our VP9 `medium` at
  0.86× the speed of libvpx VP9 realtime 7.
<!-- /readme_chart.py -->

These comparisons include the effects of rate control. The presets have different speed targets.
Explore the full curves on [Arm and x86](https://cribbinsb.github.io/nanocodec/results/),
see [how we measure quality](https://cribbinsb.github.io/nanocodec/results/method.html)
or check the [encoder settings](docs/benchmark-fairness.toml) and
[limitations](https://cribbinsb.github.io/nanocodec/results/#limitations).

## WebAssembly decoding

Each decoder runs on one thread. The demo uses a Web Worker per decoder, picks a SIMD build
when supported and falls back to scalar WebAssembly. You can use the decoder on its own.
Your application supplies compressed packets and gets back I420 or RGBA pixels.

### How fast is it?

We measured nanocodec 0.13.0 with relaxed SIMD in Chrome 154 on a Ryzen 9 5950X.
Each cell shows the range of **decoded frames per second** across streams, with the stream
count in parentheses. We timed decoding from memory, excluding module loading, demuxing,
colour conversion and display.

| Format | 720p fps (streams) | 1080p fps (streams) |
|---|---:|---:|
| H.264 | 352–713 (5) | 198–223 (3) |
| HEVC | 287–675 (6) | 140–292 (3) |
| VVC | 135–443 (3) | 90 (1) |
| AV1 | 170–416 (9) | 122–202 (2) |
| VP9 | 374–688 (5) | 173–187 (2) |
| AV2 (draft) | 164–346 (3) | 118 (1) |

The sample includes streams from x264, x265, SVT-AV1, libaom, libvpx and an Axis camera.
The VVC and AV2 samples came from nanocodec. These are desktop measurements, with only
one 1080p sample each for VVC and AV2. [Compare individual streams, WebCodecs and native decoders](https://cribbinsb.github.io/nanocodec/results/decoders.html)
or [inspect the benchmark record](docs/results/decoder-speed-2026-12-11/README.md).

### Decode a frame in JavaScript

[Build the browser module](https://cribbinsb.github.io/nanocodec/docs/browser.html).
The browser package bundles all six encoders and decoders. The 0.13.0 relaxed-SIMD
`.wasm` file is 17.0 MiB (5.6 MiB with gzip). You only need to instantiate a decoder.

<details>
<summary>Show the AV1 decoding example</summary>

Run this ES module from the served `web/` directory. It reads the first frame of an
SVT-AV1 sample in the repository and draws it on a canvas.

```js
import init, { BrowserDecoder } from './pkg/nc_web.js';

const wasm = await init();
const response = await fetch('./streams-ref/mot17-mall-walk-svtav1-m12-1280x720-30fps-1000k.ivf');
const ivf = await response.arrayBuffer();
// This IVF file has a 32-byte header and a 12-byte header before each packet.
const size = new DataView(ivf).getUint32(32, true);
const decoder = new BrowserDecoder('av1');
try {
  decoder.decode(new Uint8Array(ivf, 44, size));
  if (decoder.frame_shown) {
    const { width, height } = decoder;
    const offset = decoder.rgba_frame('bt709');
    const pixels = new Uint8ClampedArray(wasm.memory.buffer, offset, width * height * 4);
    const canvas = document.createElement('canvas');
    canvas.width = width;
    canvas.height = height;
    canvas.getContext('2d').putImageData(new ImageData(pixels, width, height), 0, 0);
    document.body.append(canvas);
  }
} finally {
  decoder.free();
}
```

For playback, keep the decoder alive across packets. See the [browser API](https://cribbinsb.github.io/nanocodec/docs/browser.html#api)
and the demo's [decoder worker](web/decode-worker.js).

</details>

### Decoder conformance

These are selected **native decoder** checks. The browser tests cover a smaller set.
In headless Chromium, Firefox and WebKit on Linux, the main known browser-specific failure
is 10-bit VVC in WebKit. [Browser test coverage](https://cribbinsb.github.io/nanocodec/docs/browser.html#support)

| Format | Streams matched | Coverage and limitations |
|---|---|---|
| H.264 | 190/190 H.264.1 AVCv1, FRExt and Professional | Includes interlaced video. Four additional 4:2:2 / 4:4:4 MBAFF streams remain unsupported. |
| HEVC | 147/147 HEVC_v1 and 49/49 range extensions | Inter prediction above 12 bits remains unsupported. |
| VVC | 272/283 H.266.1 first edition | Nine multilayer streams and two single-layer exceptions. |
| AV1 | 3,343/3,343 AOM Argon | Profiles 0–2. Large-scale tiles remain unsupported. |
| VP9 | 314/314 libvpx vectors | All four profiles, with limited coverage of profiles 1–3. |
| AV2 (draft) | 117/128 project test streams | No official suite. Coverage is still evolving. |

[Full conformance results](docs/FAQ.md#conformance) · [Known decoder gaps](docs/decoder-compliance.md)

## Quick start

From [crates.io](https://crates.io/crates/nanocodec-cli):

```sh
cargo install nanocodec-cli
nanocodec encode --codec av1 --input input.yuv --width 1280 --height 720 \
  --fps 30 --frames 150 --bitrate 600 --buffer-ms 1000 --output video.ivf
nanocodec decode --codec av1 --input video.ivf --output decoded.yuv
```

Or from this repository:

```sh
cargo build --release
target/release/nanocodec encode --codec av1 --input input.yuv --width 1280 --height 720 \
  --fps 30 --frames 150 --bitrate 600 --buffer-ms 1000 --output video.ivf
target/release/nanocodec decode --codec av1 --input video.ivf --output decoded.yuv
```

`--codec h264 | hevc | vvc | av1 | vp9 | av2`. Building for x86_64, Arm and WebAssembly, every option, the C API
and the browser module: the [usage docs](https://cribbinsb.github.io/nanocodec/docs/).

## Use from Rust

`cargo add nanocodec` ([crates.io](https://crates.io/crates/nanocodec), [docs](https://docs.rs/nanocodec)).
Each codec is a cargo feature (`h264`, `hevc`, `vvc`, `av1`, `vp9`, `av2`; all on by default), and the crate
documentation has an encode and decode example. The engine, codecs, C API and browser bindings are also published
separately as `nanocodec-*` crates.

## Presets

Pick a speed with `--preset`: `ultrafast`, `veryfast`, `faster`, `fast`, `medium` (the default), `slow`, `slower`,
`veryslow`. Faster presets use less CPU for a few more bits; not every codec has every name
(`nanocodec params --codec C` lists them). They are our own ladder per codec, not x264's speeds: the
[results](https://cribbinsb.github.io/nanocodec/results/) show what each one measures. Spatial SVC for AV1 and VP9:
`--scalability L2T1` or `L3T1`.

## One frame of delay

By default every frame is coded as soon as it arrives, from earlier frames only. With one frame of delay the encoder may see
the next frame first, so it can use B-frames, which predict from both sides:

```sh
nanocodec encode --codec av1 --input input.yuv --width 1280 --height 720 \
  --fps 30 --frames 150 --bitrate 600 --param structure.delay_frames=1 --output video.ivf
```

- **Delay:** every frame leaves exactly one frame interval later (33 ms at 30 fps), never more.
- **When to use B-frames** is the encoder's choice, made again and again from recent frames.
- **Gain:** at `medium`, 4.2% (VVC) to 7.1% (AV1) fewer bits at equivalent measured quality, averaged over 33 held-out clips.
  Some fast scenes get worse, the worst by about 15%.
- **CPU:** with B-frames throughout, HEVC took 9–13% more CPU time and AV1 7–12% more on two Arm machines. We counted
  instructions only for the others: from 9% fewer (VVC) to 14% more (H.264).
- **Formats:** all six in the CLI, Rust and the browser, and the C API's four (H.264, HEVC, AV1 and VP9). H.264 with B-frames does not play in Chrome's WebRTC.

## Recordings that are read at any moment

For stored video that people or programs look into later, as stills or short clips, *anchors* make key frames rare and keep
every picture quick to reach. An anchor reads only the last key, so a reader decodes the key, one anchor and what follows it:

```sh
nanocodec encode --codec av1 --preset faster --input camera.yuv --width 1280 --height 720 --fps 5 --frames 9000 \
  --quality 120 --max-bitrate 2000 --intra-period 80 --param ltr.anchor_interval=5 --anchor-log marks.csv --output camera.ivf
```

- **Adaptive:** anchors come often where little changes, further apart where the picture moves, and a new scene gets a new key.
- **Quicker still:** `ltr.anchor_levels=2` adds small anchors between them: at most 7 pictures decoded for any still in this
  setting, not 21, for 1 to 2% more bits (3 to 5% on body-worn cameras).
- **Gain:** on 24 camera clips at 5 pictures a second, AV1 `faster` took 19.0% fewer bits than with a key every 4 seconds
  (PSNR; fixed cameras 30.7%, body-worn 1.1%), and decoded 5.8 pictures on average to show one instead of 10.4.
- **Clips without coding again:** the Rust muxer picks the packets a clip needs and hides those that are only decoded.

When to use it, how to read it back, what plays it and all the measurements: [the guide](docs/stored-video.md).

## Architecture

The shared engine calls each format through the [`CodecBackend` trait](crates/nc-encoder/src/backend.rs).
For example, the engine searches for motion using shared code, while the backend supplies
the rules for representing that motion in its bitstream.

| Shared engine | Format-specific backend |
|---|---|
| Motion estimation and rate control | Bitstream syntax and entropy coding |
| Block decisions and adaptive quantisation | Prediction modes and transform rules |
| Frame and reference management | Loop filters and codec-specific arithmetic |

The [pixel kernels](crates/nc-dsp/) include AVX2, AVX-512, NEON, SVE2 and WebAssembly SIMD
implementations. See the [architecture notes](docs/ARCHITECTURE.md) for details.

## Capabilities and limitations

| Feature | Support |
|---|---|
| Encoder | 8-bit 4:2:0, single-threaded. A choice of no lookahead (forward prediction only, the default) or [one frame of delay](#one-frame-of-delay) with B-frames |
| Scalable video | AV1 and VP9 spatial and temporal layers, including K-SVC |
| Transport | [RTP packetisation and depacketisation](crates/nc-rtp/src/lib.rs) for H.264, HEVC, VVC, AV1 and VP9. H.264 with a frame of delay (`structure.delay_frames=1`) does not play in Chrome's WebRTC: leave the delay off there (AV1 and VP9 play with it; HEVC is untested) |
| Recordings | [Rare keys with adaptive anchors](docs/stored-video.md), a held quality in place of a bitrate, MP4, Matroska and WebM writing, and clips cut without coding again |
| Loss recovery | Key frames on request and long-term references in all six formats. Intra refresh in H.264, HEVC, VVC and AV1 |
| Interfaces | Rust, C, CLI and WebAssembly |

## How it was built

One person set the goals, directed the experiments and made engineering decisions. AI coding agents
(mainly Claude, with Codex and Gemini) wrote the code, tests and benchmark tools.
The code hasn't had line-by-line human review.

We check SIMD kernels against scalar implementations. For each shipped preset we compare short
test streams frame by frame in two independent decoders and our own against the encoder's
reconstruction. The [conformance results](docs/FAQ.md#conformance) describe the coverage and gaps.

Unsafe Rust is confined to the DSP crate, the C API and the [CLI's memory-mapped input reader](crates/nc-cli/src/input/mapped.rs).

One experiment taught us how easily the tools could reward the wrong changes.
[Three days of improvements made our video encoder worse](docs/three-days.md) tells the story of
941 experiment records and a missing measurement.

[More about AI authorship and verification](docs/FAQ.md#ai-authorship)

## Built on others' work

nanocodec learned from, and in places ports, open-source codecs: above all
[SVT-AV1](https://gitlab.com/AOMediaCodec/SVT-AV1), whose real-time pipeline is our main guide, and also
[libaom](https://aomedia.googlesource.com/aom/), [dav1d](https://code.videolan.org/videolan/dav1d),
[libvpx](https://chromium.googlesource.com/webm/libvpx), [openh264](https://github.com/cisco/openh264),
[kvazaar](https://github.com/ultravideo/kvazaar), [VVenC](https://github.com/fraunhoferhhi/vvenc) /
[VVdeC](https://github.com/fraunhoferhhi/vvdec), [AVM](https://gitlab.com/AOMediaCodec/avm),
[libvmaf](https://github.com/Netflix/vmaf) and the JM / HM / VTM reference software, and on the experts who
wrote the standards. Details: [THIRD_PARTY.md](THIRD_PARTY.md).

## Licence and patents

BSD 3-Clause ([LICENSE](LICENSE)), a copyright licence only: **it grants no patent rights, and using nanocodec or
its demo does not license you under any patent on H.264, HEVC, VVC, AV1, VP9 or AV2.** Experimental software,
provided "as is". No GPL or LGPL code is in nanocodec's libraries, binaries or demo. Our
benchmark tools run x264, x265 and FFmpeg as separate programs, or link FFmpeg's libraries to time its decoders
(`tools/anchors/libavcodec_bench.c`, not shipped). Details: [Credits, licences, patents and disclaimers](docs/LEGAL.md). The demo's sample media are not BSD: see [MEDIA-LICENSES.md](MEDIA-LICENSES.md).

Contact: <bernandocribbenza@gmail.com>, or open an issue on GitHub.
