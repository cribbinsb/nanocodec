# nanocodec

[![crates.io](https://img.shields.io/crates/v/nanocodec.svg)](https://crates.io/crates/nanocodec) [![docs.rs](https://img.shields.io/docsrs/nanocodec)](https://docs.rs/nanocodec) [![License: BSD-3-Clause](https://img.shields.io/badge/license-BSD--3--Clause-blue.svg)](LICENSE)

**One low-latency video encoder engine for six formats: H.264, HEVC, VVC, AV1, VP9 and AV2.**

For live camera video (drones, robots, cameras) streamed at low bitrate to the cloud or straight into a
browser, where all six decoders run in WebAssembly. Rust, BSD-3-Clause, written by AI coding agents under
one person's direction.

**[Try it in your browser](https://cribbinsb.github.io/nanocodec/)** · **[Interactive results](https://cribbinsb.github.io/nanocodec/results/)** ·
[Docs](https://cribbinsb.github.io/nanocodec/docs/) · [FAQ](docs/FAQ.md)

![Bitrate vs encode speed on the held-out clips (audited once, never tuned on), Arm (Graviton 4)](docs/images/bd-vs-speed-bp4.svg)

*Lower = fewer bits for the same quality; right = faster. Blue is nanocodec, orange the established encoders;
each dashed line is that side's Pareto front (its best trade of bits against speed);
all single-thread, low-delay CBR, timed on Arm (AWS Graviton 4); x86 and the other datasets are on the
[results pages](https://cribbinsb.github.io/nanocodec/results/), with
[how we measured](https://cribbinsb.github.io/nanocodec/results/method.html) and the
[known limitations](https://cribbinsb.github.io/nanocodec/results/#limitations). Ours: 0.13.0
(a36cdea70).*

## Why it's interesting

<!-- readme_chart.py headline -->
- **About a third fewer bits than x264 in live, low-delay encoding.** In single-thread, low-delay CBR (1 s
  buffer, 300–1200 kbps at 720p30, scaled per clip) on our 128 held-out camera clips (audited once, never
  tuned on), our VVC, AV2, AV1 and HEVC `medium` presets need 34–38 % fewer bits than x264 `medium` (tuned for
  PSNR) for the same quality (BD-rate on PSNR-YUV, VMAF and MS-SSIM), at 1.0–1.8× its speed on Graviton 4.
  Against each format's own encoders in the same setting: x265 `medium` needs 15 % fewer bits than x264, at
  0.24× our HEVC's speed; SVT-AV1 M10 7 % fewer bits than x264, at 1.28× our AV1's speed; libvpx VP9 rt 7
  about the same bits as x264, at 1.16× our VP9's speed (our VP9: 30 % fewer bits than x264). ([All
  results](https://cribbinsb.github.io/nanocodec/results/))
<!-- /readme_chart.py -->
- **One engine, six formats.** Rate control, motion search and the mode-decision framework are shared; each
  format plugs in its own syntax, transforms, prediction modes and loop filters, so an improvement to the
  shared engine reaches every format at once.
- **Plays in the browser.** All six decoders compile to WebAssembly, so a page can play HEVC, VVC or AV2
  without the browser's own codecs. Checked in headless Chromium, Firefox and WebKit (Safari's engine) on the
  official conformance streams of five formats, with one known gap (10-bit VVC in WebKit); browsers without WebAssembly SIMD
  get a slower scalar build ([details](https://cribbinsb.github.io/nanocodec/docs/browser.html)).
- **Standard streams, checked.** After every landing, short test streams of every shipped preset of every
  format (layers, holds, intra refresh, starved keys and the main coding tools) must decode bit-exactly in
  two independent decoders per format and in ours. That checks the presets' coding paths, not every stream
  an encoder can make; the benchmark itself does not cross-decode. Our decoders also decode other encoders'
  streams, but not yet every valid one ([counts and every gap](docs/FAQ.md#conformance)):

  | Format | Suite passed | Not yet |
  |---|---|---|
  | HEVC | official HEVC_v1 (Main, Main 10) and the RExt set | inter prediction above 12 bits |
  | VVC | official H.266.1: every single-layer stream but two; its 12-bit RExt streams | 16-bit; reserved NAL types are refused, not ignored; multilayer |
  | H.264 | official H.264.1, interlaced included; its 4:2:2 / 4:4:4 sets but the 4 MBAFF streams | MBAFF in 4:2:2 / 4:4:4 |
  | AV1 | official AOM Argon (profiles 0, 1, 2) and the libaom vectors | large-scale tiles |
  | VP9 | libvpx vectors, all four profiles (no official suite exists) | |
  | AV2 (draft) | our check corpus (no suite exists) | 4:2:2, 4:4:4, extended layers |

  Every known gap and its status: [decoder compliance register](docs/decoder-compliance.md).
- **Scalable video (SVC).** Spatial and temporal layers for AV1 and VP9 in the WebRTC-SVC modes (L1T1–L3T3
  and K-SVC), so one stream can serve viewers at different resolutions and bitrates; every layer is checked in
  the standard decoders.
- **RTP / WebRTC transport.** Packetizers and depacketizers for all five standard formats (`nanocodec-rtp`;
  AV1 with the Dependency Descriptor for SVC forwarding), tested against GStreamer and Pion. Headless Chrome
  decodes our H.264, AV1 (including SVC) and VP9 packets (including two- and three-layer spatial SVC and K-SVC,
  whole or forwarded to a lower layer by the payload descriptor alone) over a real WebRTC session, bit-exact
  ([details](docs/handoff/rtp.md)).
- **Built for loss.** Temporal layers and key frames on request (all six formats), long-term references with
  loss feedback (all six) and intra refresh (H.264, HEVC, VVC, AV1), combinable with each other and with
  temporal layers. Recovery from a lost frame is tested with the standard decoders for all six formats
  ([which tool on which codec](docs/FAQ.md)).
- **Fast on x86, Arm and the web.** Hand-written SIMD for AVX2, AVX-512, NEON, SVE2 and WebAssembly.
- **Built by AI.** About 4,000 commits and half a million lines of Rust written by AI coding agents
  (mostly Anthropic's Claude) in its first fifteen days, directed by one person ([how it's checked](docs/FAQ.md#ai-authorship)).
- **Permissive licence.** BSD 3-Clause; safe Rust except the DSP crate (SIMD kernels, assembly and their dispatch) and the C
  API; every other crate has `#![forbid(unsafe_code)]`.

<!-- readme_chart.py behind -->
**What these numbers are:** nanocodec was developed and tuned by machine against measured, objective quality
(PSNR-YUV, VMAF and MS-SSIM, the metrics scored here), while x264, x265, SVT-AV1 and the other established
encoders were tuned over many years for how the picture looks to people. No viewing test has been run: the
figures say fewer bits for the same measured quality, not a better-looking picture. **Where we're behind:**
our H.264 is close to x264 rather than ahead of it: 14 % fewer bits than x264 on the held-out clips, 5 % more
bits than x264 on the 94 VC-1K phone-call clips (our other formats save 25–36 % there too). The fastest
settings of SVT-AV1 and openh264 run faster than any of our `medium` presets. These are our own measurements,
not an independent benchmark.
<!-- /readme_chart.py -->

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

Pick a speed with `--preset`: `veryfast`, `faster`, `fast`, `medium` (the default), `slow`, `slower`,
`veryslow`. Faster presets use less CPU for a few more bits; not every codec has every name
(`nanocodec params --codec C` lists them). They are our own ladder per codec, not x264's speeds: the
[results](https://cribbinsb.github.io/nanocodec/results/) show what each one measures. Spatial SVC for AV1 and VP9:
`--scalability L2T1` or `L3T1`.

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
