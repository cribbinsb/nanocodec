# nanocodec

[![crates.io](https://img.shields.io/crates/v/nanocodec.svg)](https://crates.io/crates/nanocodec) [![docs.rs](https://img.shields.io/docsrs/nanocodec)](https://docs.rs/nanocodec) [![License: BSD-3-Clause](https://img.shields.io/badge/license-BSD--3--Clause-blue.svg)](LICENSE)

An experimental, low-delay video encoder for live camera footage, with matching decoders, written in
Rust. One shared engine drives six formats: **H.264, HEVC, VVC (H.266), AV1, VP9 and AV2**. It aims at streaming
from small edge devices (cameras, bodycams, drones, robots) at low bitrate to the cloud or a browser, where our
own decoders run as WebAssembly.

**[Try the browser demo](https://cribbinsb.github.io/nanocodec/)** · **[Results, interactive](https://cribbinsb.github.io/nanocodec/results/)** ·
**[Usage docs](https://cribbinsb.github.io/nanocodec/docs/)** ·
[FAQ](docs/FAQ.md) · [Architecture](docs/ARCHITECTURE.md) · [Detailed results](docs/results/README.md) ·
[Credits, licences, patents](docs/LEGAL.md)

## Is this for you?

If you are looking for a low-delay video encoder and decoder for live camera streams at low bitrate, you may
be in the right place:

- **BSD-licensed:** BSD 3-Clause code (no patent licence; see [Licence and patents](#licence-and-patents)).
- **Safe Rust:** written in Rust; `unsafe` is confined to the SIMD kernels and the C API.
- **Six formats, one engine:** H.264, HEVC, VVC (H.266), AV1, VP9 and AV2 encoders, each with its own
  decoder; the same rate control, analysis and mode decision drive all six.
- **Decoders that run in any browser:** all six decoders compile to WebAssembly (SIMD128), so a web page can
  play H.264, HEVC, VVC, AV1, VP9 and AV2 streams without WebCodecs, a plug-in or a native decoder for the
  format. They decode other encoders' streams, 8-bit and 10-bit, natively and in the browser (10-bit output
  as 16-bit samples, or converted to 8-bit for display). Official conformance streams, decoded natively and
  compared picture by picture with the reference decoder named, on 2026-11-23 at 98069a8b3
  ([record](docs/results/conformance-2026-11-23/summary.json)):
  - **HEVC** (Main, Main Still Picture, Main 10): 147/147, the whole JCT-VC HEVC_v1 set (136 8-bit, 11
    10-bit), against HM.
  - **AV1** (Main, 8- and 10-bit): 242/242 libaom v3.15.3 test vectors (176 8-bit, 66 10-bit), against aomdec.
  - **VP9** (profiles 0 and 2, 8- to 12-bit): 305/305 libvpx v1.16.0 vectors (303 8-bit, one 10-bit, one
    12-bit), against vpxdec; profiles 1 and 3 are not listed.
  - **VVC** (Main 10 and Main 10 Still Picture, 4:2:0 and 4:0:0): 226/226 of the 283 first-edition H.266.1
    streams (9 8-bit, 217 10-bit), against VTM 24.0. The other 57 are 4:2:2 / 4:4:4, multilayer, palette and
    ACT streams, plus HRD_B_2 (VTM itself fails it) and VPS_C_2; STILL_B_1 is compared with VTM's output, which
    differs from the MD5 in its zip. Also 138 of 138 short 8-bit streams we coded with VTM and VVenC to cover
    the tools one by one ([what passes](docs/handoff/vvc-foreign-corpus.md)).
  - **H.264** (High and High 10, frames only): 110 of the 190 streams of the H.264.1 AVCv1, FRExt and High 10
    sets we fetch, against JM; the 80 others use field pictures, MBAFF, FMO or SP/SI slices, which are not
    supported. The suite's 4:2:2, 4:4:4, MVC and SVC streams are not fetched.
  - **AV2** (a draft standard): all 30 of 30 foreign test streams (12 dav2d 8-bit test vectors, 18 avmenc
    v1.0.0 streams), bit-exact against avmdec v1.0.0 and dav2d (re-run on 2026-11-23 against AVM's frame hashes: 30/30).

  In the browser (the WebAssembly module, plain and relaxed SIMD), on the suites' 4:2:0 progressive streams:
  HEVC 147/147, AV1 240/240, VP9 305/305 (10- and 12-bit included) and H.264 108/113 (same record), and VVC
  221/221 by whole-output MD5 against VTM (d010259d0: the record's 214/221 was a runner fault on seven streams
  whose picture size changes or whose fields are output as frames). The 5 H.264 streams not decoded use FMO or
  SP/SI slices, which the native decoder does not support either and which are not among the required
  streams.

  Browser decode time against ffmpeg.wasm 0.12.10 (the official build: FFmpeg 5.1.4 with `--disable-asm`, so
  without FFmpeg's hand-written SIMD kernels), decode alone on both sides, stream by stream, is on the
  [speed page](https://cribbinsb.github.io/nanocodec/results/speed.html). 10-bit decoding has SIMD on
  AVX2, AVX-512, NEON and WASM for AV1 and VP9, plus WASM for the kernels HEVC and VVC share; VVC's native (x86/Arm) and H.264's 10-bit paths
  are scalar so far.
- **Low-delay codecs:** single-thread, low delay (no B-frames, no lookahead, CBR with a 1 s buffer). Speed
  depends heavily on content: each preset's fps at 720p on one Jetson Orin Nano core and one Zen 5 core, timed
  on three development clips (not the charts' quality clips), are in [Headline results](#headline-results) and
  on the [speed page](https://cribbinsb.github.io/nanocodec/results/speed.html).
- **VVC and AV2:** single-thread, low-delay encoders and decoders for VVC (H.266) and AV2 (a draft,
  tracking the AOM reference software AVM), natively and in the browser.
- **Optimised for x86, Arm and WebAssembly:** hand-written SIMD kernels for AVX2 / AVX-512, NEON and WASM
  SIMD128; the encoders and decoders run in the browser ([demo](https://cribbinsb.github.io/nanocodec/)).
- **Error resilience:** temporal layers, long-term references, key frames on request and intra refresh (H.264,
  HEVC, VVC, AV1).
- **SVC:** spatial and temporal scalability for AV1 and VP9, including the WebRTC-style K-SVC and L1T2 / L1T3
  modes.
- **Standard bitstreams only:** on every landing, short purpose-made streams of every shipped preset (layers,
  holds, intra refresh, starved keys, the main coding tools) are checked to decode bit-exactly in two
  independent decoders per format. The encoders code 8-bit 4:2:0; the decoders also decode 10-bit
  (and VP9 12-bit) 4:2:0.

## Headline results

<!-- site:headline (generated by python3 -m nceval.site; do not edit) -->
- **Bits:** 25.7–50.6% fewer bits for the same score (BD-J: BD-rate on PSNR-YUV, VMAF v1 and MS-SSIM in equal thirds, the mean of the full overlap and its lower-rate half, class-balanced) for our `medium` presets than x264 0.165 `medium --tune zerolatency,psnr`, on 137 fresh held-out clips (22.5–47.6% on all 206 held-out clips). Every encoder in its own low-delay CBR: one-second buffer, no B-frames or lookahead, one thread, 150 frames with one key frame. Rate ladder 300/500/800/1200 kbps at 720p30, scaled down by pixel rate for smaller clips, plus 40/75 kbps (scaled the same way) on clips where a curve does not overlap the zero line's. Quality measured at development build 4fc9a1de (crate version 0.5.0). At each stream's own rate, 25-38 % of nanocodec's points in these CBR charts exceed one buffer, against 2-12 % of the buffer-bounded references' (209 held-out clips): see [Rate control and the buffer](https://cribbinsb.github.io/nanocodec/results/buffer.html).
- **Speed:** 25–66 fps for the same presets on one Jetson Orin Nano core, 102–198 on one AMD EPYC 9R45 (AWS c8a.large) core (x264 `medium`: 27 and 113). Timed at a fixed quantizer near 600 kbps on three 720p development clips, 150 frames, not on the clips above, at release 0.6.0, PGO build (207745d7). Our x86 times are scaled per clip to an earlier session's x264 `medium` time (bd-vs-speed-timing-x86.json).
- **Where we are behind:** the speed of six reference settings against our newer formats ([details](https://cribbinsb.github.io/nanocodec/results/codecs.html)).

**Rate control and the buffer.** Every encoder in the CBR charts is asked for a 1 s buffer at the target rate; openh264 has no buffer setting. Measured at each stream's own achieved rate (the rate it is plotted at), on the 209 held-out clips of the 0.6.0 charts nanocodec exceeds one buffer on 25-38 % of points, the other references on 2-12 % and openh264 on 42 %. From 0.6.1 nanocodec re-codes any frame that would leave more than 1.15 buffers queued, and --strict-buffer holds it to exactly one buffer. The CBR charts will be re-measured on 0.6.1; the Fixed QP charts have no rate control and are not affected. Against 0.6.0's buffer, on the medium presets, the 1.15-buffer default costs +0.49 to +0.99 % over 150 frames and -0.04 to +2.24 % over 600 frames in BD-J (bits at equal quality), and strict mode +1.23 to +1.92 % over 150 frames and +1.59 to +2.72 % over 600 frames (one run per arm, no confidence interval; medium presets only).
<!-- /site:headline -->

![Bitrate saving vs encode speed on held-out clips, against x264 medium --tune psnr, one Jetson Orin Nano core](docs/results/bd-vs-speed-independent_fresh_2026-11-13-vs-x264-medium-psnr.svg)

Lower is fewer bits for the same score than x264 `medium --tune zerolatency,psnr` (the zero line), on the fresh
held-out clips; right is faster on one Jetson Orin Nano core, timed on three development clips, not the plotted
ones. Blue: nanocodec presets; orange: the reference encoders at their real-time (`--rt`, `--rtc`,
`zerolatency`) settings. Bars are the per-clip interquartile range, not a confidence interval.
The same data on the PC core, on the development clips, per metric and with fixed QP instead of CBR is on the
**[results pages](https://cribbinsb.github.io/nanocodec/results/)**.

> **Read these numbers with their limits.** They are our own measurements, not an independent benchmark.
>
> - **Score:** BD-rate on PSNR-YUV, VMAF v1 and MS-SSIM in equal thirds; no subjective test was run. x264 and
>   x265 default to psychovisual tuning these metrics cannot judge, so the zero line is x264's PSNR tuning.
> - **Rates:** the savings are measured at low rates (the ladder in the headline) and are smaller over higher
>   rates; the [method page](https://cribbinsb.github.io/nanocodec/results/method.html) has the figures.
> - **Clips:** held-out camera clips that none of our tuning, screens or charts had used (a fixed, seeded draw);
>   most come from the same public datasets as the development clips. Shown beside a larger held-out set our
>   screens have since drawn on. 150-frame windows with one key frame, which favour our first-key investment
>   (over 20 s our savings shrink by several points).
> - **Settings:** every encoder in its own low-delay CBR, one thread. openh264 runs Constrained Baseline with
>   CAVLC (its CABAC mode needs fewer bits); libvpx and libaom run without cyclic-refresh AQ. The reference
>   projects are general-purpose and multi-threaded; their other modes (lookahead, B-frames, threads) may do
>   better. Ours is a PGO + LTO build for `x86-64-v3`; the references are their projects' stock release builds.
> - **Scoring:** the references' points, and ours scored on rented machines (the held-out charts), are scored
>   on a standard decoder's output; ours scored on our PC on the encoder's reconstruction, which equals the
>   decoders' output. VMAF is scored at each clip's own size (mostly below 720p), so it is not comparable with
>   1080p-protocol VMAF; PSNR-YUV weights Y:U:V 6:1:1.
> - **Machines:** one Arm Cortex-A78AE core of a Jetson Orin Nano, and one core of a rented AMD EPYC 9R45 (Zen 5,
>   AVX-512; AWS c8a.large, alone on its cores). Speed is timed on three development clips at one rate, not on
>   the clips the quality is measured on.
> - **Audit:** an adversarial review of these results and what is being fixed:
>   [results-audit-2026-11-23.md](docs/analysis/results-audit-2026-11-23.md).
> - **8-bit only.** Versions and exact command lines of every reference are on the
>   [method page](https://cribbinsb.github.io/nanocodec/results/method.html).

## Built on others' work

Most of what works here was learned from, or ported from, open-source codecs and the standards behind them:
above all [SVT-AV1](https://gitlab.com/AOMediaCodec/SVT-AV1), whose real-time pipeline is our main design guide,
and also [libaom](https://aomedia.googlesource.com/aom/), [dav1d](https://code.videolan.org/videolan/dav1d),
[libvpx](https://chromium.googlesource.com/webm/libvpx), [openh264](https://github.com/cisco/openh264),
[kvazaar](https://github.com/ultravideo/kvazaar), [VVenC](https://github.com/fraunhoferhhi/vvenc) /
[VVdeC](https://github.com/fraunhoferhhi/vvdec), [AVM](https://gitlab.com/AOMediaCodec/avm),
[Thor](https://github.com/cisco/thor), [libyuv](https://chromium.googlesource.com/libyuv/libyuv),
[libvmaf](https://github.com/Netflix/vmaf) and the JM / HM / VTM reference software; and on the ITU-T, ISO/IEC
and Alliance for Open Media experts who wrote the standards. x264, x265, FFmpeg, libaom, libvpx, SVT-AV1,
openh264 and NVENC are our comparison points, and with JM, HM, VVdeC, dav1d, dav2d and aomdec, the independent
decoders that check our streams. Module-by-module credits: [THIRD_PARTY.md](THIRD_PARTY.md).

The code was written and is maintained by AI coding agents (mostly Anthropic's Claude, also OpenAI's Codex and
Google's Gemini) under the direction of one person. All of it was written in fifteen days, from the first commit on
6 November 2026 to release 0.5.0 on 20 November 2026: about 4,000 commits and about 510,000 lines of Rust,
tests and tables included, in the development history. How it is checked is in the [FAQ](docs/FAQ.md#ai-authorship). The rules the agents work under are in [docs/agent-rules.md](docs/agent-rules.md), and what they tried
is summarised in [docs/ideas-ledger-summary.md](docs/ideas-ledger-summary.md).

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

On x86_64, builds in this repository use `-C target-cpu=x86-64-v3` (`.cargo/config.toml`: AVX2/BMI2/FMA code
generation, Haswell or Zen 1 and later; SIMD kernels are still chosen at run time). Cargo does not apply that file
to `cargo install` or to crates that depend on ours: set `RUSTFLAGS="-C target-cpu=x86-64-v3"` (or `native`)
yourself to get the same code. For an older CPU, build here with `RUSTFLAGS="-C target-cpu=x86-64"`.

`--codec h264 | hevc | vvc | av1 | vp9 | av2`. The [usage docs](https://cribbinsb.github.io/nanocodec/docs/)
cover building for x86_64, aarch64 and wasm32, every command-line option, the C API, the Rust API, the browser
module and the presets; more CLI detail: [crates/nc-cli/README.md](crates/nc-cli/README.md).

## Use from Rust

`cargo add nanocodec` ([crates.io](https://crates.io/crates/nanocodec), [docs](https://docs.rs/nanocodec)).
Each codec is a cargo feature (`h264`, `hevc`, `vvc`, `av1`, `vp9`, `av2`; all on by default), and the crate
documentation has an encode and decode example. The engine, codecs, C API and browser bindings are also published
separately as `nanocodec-*` crates.

## Presets

One preset ladder for every codec, chosen with `--codec X --preset NAME`:

| Preset | Codecs | Preset file |
|---|---|---|
| `veryslow` | HEVC, VVC | `presets/slowest.toml` (shared) then `presets/<codec>/veryslow.toml` |
| `slower` | all six | `presets/<codec>/slower.toml` (the slowest rung of H.264, AV1, VP9 and AV2, after `presets/slowest.toml`) |
| `slow` | all six | `presets/<codec>/slow.toml` |
| `medium` (the default when no `--preset` is given) | all six | built in (each codec's Default) |
| `fast` | all six | `presets/<codec>/fast.toml` |
| `faster` | H.264, HEVC, VVC, AV1, VP9, AV2 | `presets/<codec>/faster.toml` |
| `veryfast` | H.264, AV1, VP9 | `presets/<codec>/veryfast.toml` |

The names rank our own presets for each codec relative to that codec's Default (`medium`). They are **not**
speed-equivalent to x264's presets of the same name, and the ladders of different codecs do not line up with
each other; the [results pages](docs/results/README.md) give absolute speeds. A codec's rungs are points on its
own speed/quality front, spaced roughly evenly in log(speed); a name is a position on that codec's ladder, always
in the order veryfast, faster, fast, medium, slow, slower, veryslow, and a codec may lack some names (`nanocodec
params --codec C` lists them). The slowest rungs trade the most CPU for compression, still low delay. Renames of
2026-11-21: `slow` became `slower` in every codec; HEVC and VVC then gained a rung between `slow` and `slower`, so their old
`slower` is `veryslow`; VVC and H.264 `fast` became `faster` (H.264's old `faster` was retired).

Spatial SVC (AV1 and VP9) is a mode, not a speed: `--scalability L2T1` or `L3T1` (also L2T3, L3T3 and the
`_KEY` variants) with `--preset medium` or `--preset fast`, from `presets/<codec>/{l2,l3}-{medium,fast}.toml`.

Old names (2026-11-15 and earlier) are rejected with a list of the new ones; there are no aliases:

| Old `--preset` | New |
|---|---|
| `default` | `medium` (or no `--preset`) |
| `h264-fastest`, `vp9-fastest` | `--preset veryfast` |
| `<codec>-faster` (av1, hevc, vp9, h264) | `--preset faster` |
| `<codec>-fast` (all six) | `--preset fast` |
| `av1-svc`, `vp9-svc` | `--scalability L2T1 --preset medium` |
| `av1-svc-fast`, `vp9-svc-fast` | `--scalability L2T1 --preset fast` |
| `av1-svc3`, `vp9-svc3` | `--scalability L3T1 --preset medium` |
| `av1-svc3-fast`, `vp9-svc3-fast` | `--scalability L3T1 --preset fast` |
| `h264-balanced` | removed (a stale snapshot of an old H.264 Default) |
| `hevc-better` | `--preset slower` (the old file was tuned against a much older Default) |
| `slow` (until 2026-11-21) | `--preset slower` (HEVC, VVC: `--preset veryslow`) |
| VVC and H.264 `fast` (until 2026-11-21) | `--preset faster` |
| H.264 `faster` (until 2026-11-21) | retired; nearest `--preset veryfast` or `--preset faster` |

## Licence and patents

BSD 3-Clause ([LICENSE](LICENSE)), a copyright licence only: **it grants no patent rights, and using nanocodec or
its demo does not license you under any patent on H.264, HEVC, VVC, AV1, VP9 or AV2.** Experimental software,
provided "as is". GPL and LGPL tools (x264, x265, FFmpeg) are only run as separate programs for comparison; none
of their code is in nanocodec. Details: [Credits, licences, patents and disclaimers](docs/LEGAL.md).

Contact: <bernandocribbenza@gmail.com>, or open an issue on GitHub.
