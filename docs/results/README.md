# Results

Detailed results behind the [README](../../README.md) charts: how the comparison is run, the full numbers, the
results on content we never tuned on, and the known weaknesses. Negative BD-rate always means fewer bits than the
comparison encoder for the same quality.

- [Bitrate vs speed](#bitrate-vs-speed)
- [In the browser (WebAssembly)](#in-the-browser-webassembly)
- [Per metric](#per-metric)
- [Real-use scoreboard (J_real)](#real-use-scoreboard-j_real)
- [Per content class](#per-content-class)
- [Content we never tuned on](#content-we-never-tuned-on)
- [Known weaknesses](#known-weaknesses)
- [Method](#method)
- [Caveats](#caveats)

## Bitrate vs speed

![Bitrate saving vs encode speed, one Jetson Orin Nano core](bd-vs-speed.svg)

![Bitrate saving vs encode speed, one Ryzen 9 5950X core](bd-vs-speed-x86.svg)

**How to read the charts:** up is fewer bits for the same quality (class-balanced BD-rate against x264 `medium`,
lower is better; bars are the per-clip interquartile range), right is faster (single-thread encode frames per
second at 720p). Top: one Arm Cortex-A78AE core (NVIDIA Jetson Orin Nano); bottom: one x86-64 core (AMD Ryzen 9
5950X). Every encoder, ours and the references, runs its own real-time CBR on the same ladder (150–1200 kbps at
720p30, 11 natural validation clips that are never used for tuning); quality is the mean of PSNR-YUV, VMAF v1 and
MS-SSIM.

<sub>Updated 2026-11-11, build 730e4e16 (H.264 rows d316e2d6 = landed 14fc126b; AV1 Default 730e4e16 + 843a2d4a)</sub>

| Codec | Preset | Bits vs x264 medium | Jetson fps | PC fps | Head to head (same points) |
|---|---|---:|---:|---:|---|
| H.264 | Default | −22.2% | 79 | 155 | −32.3% vs openh264; −28.2% vs x264 `veryfast` |
| H.264 | Fast | −18.4% | 109 | 219 | −27.5% vs openh264; −24.8% vs x264 `veryfast`; +5.7% vs H.264 Default |
| H.264 | Faster | −8.4% | 131 | 264 | −39.6% vs x264 `ultrafast`; +14.1% vs H.264 Fast |
| HEVC | Default | −49.3% | 48 | 102 | −16.8% vs x265 `medium`; −23.1% vs SVT-AV1 M12 `--rtc` |
| HEVC | Fast | −44.3% | 70 | 143 | −11.4% vs x265 `superfast`; +12.6% vs HEVC Default |
| AV1 | Default | −52.3% | 37 | 81 | −30.4% vs SVT-AV1 M12 `--rtc`; −11.4% vs SVT-AV1 M8 |
| AV1 | Fast | −45.1% | 58 | 117 | −17.6% vs SVT-AV1 M12 `--rtc`; +18.7% vs AV1 Default |
| VP9 | Default | −46.3% | 33 | 70 | −42.8% vs libvpx realtime (cpu-used 7) |
| VP9 | Fast | −42.7% | 45 | 93 | −38.8% vs libvpx realtime (cpu-used 9); +8.4% vs VP9 Default |
| AV2 | Default | −52.0% | 29 | 69 | level with our AV1 (−0.0%); −12.3% vs SVT-AV1 M8 |
| AV2 | Fast | −46.5% | 41 | 94 | +17.6% vs AV2 Default |
| VVC | Default | −54.4% | 25 | 56 | −12.3% vs our HEVC; −27.3% vs x265 `medium` |
| VVC | Fast | −47.5% | 45 | 100 | +19.5% vs VVC Default |

For reference (Jetson / PC fps): SVT-AV1 M12 `--rtc` −35.7% at 71 / 154, SVT-AV1 M8 −45.8% at 14 / 45, x265
`medium` −40.6% at 8 / 26, x264 `medium` 0% at 27 / 68, openh264 +23.8% at 111 / 195. Negative means fewer bits than
the comparison for the same quality. Every encoder is scored directly on all 11 clips: on the four clips where some
curve did not overlap x264's (the three static clips and bodycam_airport), every encoder also ran 40 and 75 kbps
rungs (see [Caveats](#caveats)). On this score H.264 Default is behind the Pareto front only because SVT-AV1 M13 is
as fast on the Jetson.

**Builds (refresh of 2026-11-11, new score: PSNR-YUV, VMAF v1, MS-SSIM in equal thirds).** Frozen build 730e4e16
for HEVC, VP9, AV2, VVC and AV1 Fast. AV1 Default: 730e4e16 + 843a2d4a (engine chroma policy off). H.264 rows (all
three presets) measured at d316e2d6, stream-identical to landed 14fc126b (gated temporal layers in Default, static
recovery under layers), with its `h264-fast` / `h264-faster` presets. Reference encoders' points and timings are
from the earlier sessions, re-scored on the new score. PC fps: our points re-timed that night, scaled to the
reference session's x264 `medium` times (the PC ran ~9% faster; [bd-vs-speed.md](bd-vs-speed.md#method)).

The full table for every encoder and preset, the head-to-head pairs measured on the same points and the exact
command lines are in **[bd-vs-speed.md](bd-vs-speed.md)** (data:
[bd-vs-speed.csv](bd-vs-speed.csv)); see also [Caveats](#caveats).

## In the browser (WebAssembly)

The browser build (`tools/web/build.sh`, what the [demo](../../web/README.md) runs) on one core of the PC (AMD Ryzen 9
5950X), single-threaded: the WebAssembly module has no threads. Decode: our own CBR streams at 600 kbps (720p) and
300 kbps (360p). Encode: the demo's settings (15 fps, CBR 300 kbps at 360p, 600 kbps at 720p, 2x peak, 1 s buffer).
fps are frame-weighted over three clips (crowd, pan, static; 150 frames each). WASM/native is the time ratio
against our native build of the same code on the same core (the range over the two resolutions).

<sub>Updated 2026-11-10, builds f2f7a221 (H.264–AV2) and bcbc5601 (VVC)</sub>

| Codec | Decode 720p | Decode 360p | WASM/native | Encode 720p | Encode 360p | WASM/native |
|---|---:|---:|---:|---:|---:|---:|
| H.264 Default | 650 | 1774 | 1.35–1.36x | 89 | 283 | 1.90–2.01x |
| H.264 Fast² | | | | 96 | 333 | 2.07–2.33x |
| HEVC Default | 428 | 1177 | 1.36–1.37x | 47 | 150 | 1.70–1.83x |
| HEVC Fast | | | | 72 | 260 | 1.95–2.16x |
| AV1 Default | 276 | 727 | 1.49–1.54x | 26 | 75 | 2.33–2.36x |
| AV1 Fast | | | | 46 | 160 | 2.71–2.96x |
| VP9 Default | 336 | 942 | 1.43x | 24 | 70 | 2.46–2.59x |
| AV2 Default | 224 | 677 | 1.64–1.78x | 18 | 56 | 2.47–2.74x |
| VVC Default (experimental) | 214 | 585 | 1.17–1.32x | 35 | 112 | 1.71–1.91x |
| VVC Fast (experimental) | | | | 50 | 170 | 1.76–2.09x |

Decode is a stream's decode alone (fps); the demo's CPU display path adds an I420-to-RGBA hand-off of about 0.7 ms
per 720p frame and 0.2 ms per 360p frame (WebGL: 0.15–0.3 ms at 720p). The demo has no Fast preset for VP9 and AV2.
² Measured with the earlier H.264 Fast settings (the Default without trellis); since 2026-11-10 Fast also
takes the two speed levers of [h264-fast.md](../handoff/h264-fast.md), so it encodes a few percent faster.
Every module's decoded output is bit-exact with the native decoder on every stream.

- **Module.** The figures are for the relaxed-SIMD module, which the page loads where the browser supports relaxed
  SIMD (Chromium, node 22). The plain SIMD128 module is mostly within ±4 % of it; the largest gaps are AV1 720p
  decode (10 % slower), H.264 720p Default and AV1 360p Fast encode (7 % slower) and AV2 720p decode (5 % faster).
  Both modules are in [wasm-speed.md](wasm-speed.md).
- **Engine.** Timed under node 22 (V8, the engine in Chrome). A headless Chromium 148 cross-check, with the demo's
  module worker, matches node's decode within −5 to +9 % at 360p and runs 20–29 % slower at 720p, where the pinned
  core also carries the page's frame transfer and software-GL drawing.
- **Method.** Every timed process (node and native) pinned to one core, three interleaved rounds (every stream once
  per module and once natively per round), best round counts; native is process wall time. The PC was shared (load
  8.7–17.9; VVC was measured later at 4.0–11.0 and at a later build, bcbc5601 vs f2f7a221 for the rest), so absolute
  fps carry about ±10 %; an HEVC control in the VVC run repeated decode within 2 % and encode 7–11 % faster.
- **Raw data:** [wasm-speed.md](wasm-speed.md) (both modules, demo-path fps, per clip, Chromium cross-check,
  commands) and [wasm-speed.csv](wasm-speed.csv).

## Per metric

> **Previous score.** This table is from before the 2026-11-11 refresh: an earlier build and the old score, which
> used VMAF v0.6.1 NEG in place of VMAF v1. Do not compare it with the charts above; it is being re-measured on the
> new score at the charts' builds and will be replaced.

The chart's head-to-head pairs split by metric: class-balanced full-overlap BD-rate on the same points as the
charts (build 21e57063, 11 VAL clips, CBR ladder plus the 40/75 kbps rungs on four clips, full gate). Ours-vs-ours rows drop any rung either side overshot.

<sub>Updated 2026-11-10, build 21e57063 (previous score)</sub>

| Ours | vs | PSNR-YUV | VMAF NEG | MS-SSIM | worst-1% Y | (VMAF v1) |
|---|---|---:|---:|---:|---:|---:|
| H.264 | openh264 | **−24.6%** | **−30.5%** | **−17.5%** | −14.7% | −35.7% |
| H.264 Fast | openh264 | **−22.2%** | **−27.8%** | **−14.2%** | −11.5% | −34.4% |
| H.264 | x264 `veryfast` | **−19.8%** | **−28.0%** | **−10.6%** | −29.5% | −29.1% |
| HEVC | SVT-AV1 M12 `--rtc` | **−16.8%** | −1.4% | **−16.5%** | −46.3% | −23.0% |
| HEVC | x265 `superfast` | **−14.7%** | **−4.4%** | **−13.6%** | −22.6% | −18.8% |
| HEVC Fast | x265 `superfast` | **−5.8%** | +4.4% | **−6.1%** | −16.8% | −11.4% |
| AV1 | SVT-AV1 M12 `--rtc` | **−31.2%** | **−8.7%** | **−21.5%** | −44.9% | −30.5% |
| VP9 | our HEVC | −5.6% | −4.0% | +2.3% | −1.0% | +8.7% |
| AV2 | our AV1 | +0.1% | −4.4% | −6.0% | −5.0% | +1.8% |
| AV2 | SVT-AV1 M12 `--rtc` | **−31.5%** | **−14.3%** | **−27.9%** | −49.0% | −28.8% |
| VVC | our HEVC | −5.4% | −8.2% | −4.3% | −8.8% | −7.0% |
| VVC | x265 `medium` | **−14.6%** | **−17.8%** | **−7.7%** | −29.1% | −25.9% |

Plain VMAF v1 is shown for reference only (see [Method](#method)). Against SVT-AV1 our worst frames are much
better (worst-1% −45 to −49%).

## Real-use scoreboard (J_real)

> **Previous score.** This table is from before the 2026-11-11 refresh: an earlier build and the old score, which
> used VMAF v0.6.1 NEG in place of VMAF v1. Do not compare it with the charts above; it is being re-measured on the
> new score at the charts' builds and will be replaced.

The scoreboard each encoder change is judged against (it adds the low-rate half, flicker and key-frame pulse
terms, and the Fast presets). Each of our encoders is compared with its bar: openh264 for
H.264, SVT-AV1 M12 `--rtc` for HEVC and AV1, and our own encoders for VP9 (vs our HEVC), AV2 (vs our AV1) and VVC
(vs our HEVC, same preset class). x264 `veryfast` and x265 `superfast` rows are context.

Board of 2026-11-10 07:32: 11 natural VAL clips, 150 frames, CBR ladder, full conformance gate. Builds: 58b3314
(2026-11-09) for H.264, HEVC, AV1, VP9, AV2; H.264 Fast (today's `h264-fast` settings, then named `h264-faster`) built 2026-11-09 21:39; VVC 025a6184 and `vvc-fast`
d0dc83ab (2026-11-10). Class-balanced BD-rate:

<sub>Updated 2026-11-10, builds 58b3314, VVC 025a6184 / d0dc83ab (previous score)</sub>

| Ours | vs | J_real | PSNR-YUV | VMAF NEG | MS-SSIM | worst-1% Y | Δflicker | rate-invalid (ours / theirs) |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| H.264 Default | openh264 | **−21.2%** | −23.8% | −27.1% | −15.4% | −14.1% | +0.19 dB | 0 / 15 |
| H.264 Default | x264 `veryfast` | −12.8% | −18.9% | −20.0% | −6.8% | −24.0% | +0.25 dB | 0 / 0 |
| H.264 Fast | openh264 | **−21.6%** | −22.8% | −28.5% | −15.2% | −12.2% | +0.18 dB | 0 / 15 |
| H.264 Fast | x264 `veryfast` | −15.6% | −18.7% | −23.2% | −7.8% | −25.8% | +0.23 dB | 0 / 0 |
| HEVC Default | SVT-AV1 M12 | **−11.7%** | −16.7% | −0.3% | −18.4% | −38.5% | +0.01 dB | 0 / 1 |
| HEVC Default | x265 `superfast` | −9.6% | −12.1% | +0.9% | −13.6% | −12.0% | +0.13 dB | 0 / 0 |
| HEVC Fast | SVT-AV1 M12 | **−9.1%** | −14.6% | +1.2% | −15.0% | −36.0% | +0.02 dB | 0 / 1 |
| HEVC Fast | x265 `superfast` | −6.5% | −9.6% | +2.6% | −9.7% | −9.1% | +0.15 dB | 0 / 0 |
| AV1 Default | SVT-AV1 M12 | **−12.0%** | −18.9% | −4.9% | −11.2% | −35.5% | +0.01 dB | 0 / 1 |
| AV1 Fast | SVT-AV1 M12 | **−9.9%** | −13.5% | −6.4% | −9.0% | −33.0% | +0.03 dB | 2 / 1 |
| VP9 Default | our HEVC | +1.6% | −3.0% | −2.8% | +7.5% | +0.4% | −0.02 dB | 0 / 0 |
| AV2 Default | our AV1 | **−7.9%** | −1.3% | −6.9% | −17.1% | −11.0% | +0.08 dB | 0 / 0 |
| VVC Default | our HEVC | **−4.6%** | −3.5% | −6.4% | −2.8% | −9.3% | −0.01 dB | 0 / 0 |
| VVC Fast | our HEVC Fast | **−9.0%** | −8.4% | −11.2% | −7.0% | −15.3% | −0.02 dB | 0 / 0 |

J_real is the mean of the full-range and low-rate-half BD of (PSNR-YUV + VMAF NEG + MS-SSIM) / 3; see
[Method](#method). Δflicker is ours minus theirs in mean frame-to-frame PSNR-Y change (positive = more flicker).
Against SVT-AV1 our worst frames are much better (worst-1% −33 to −39%), and our key frames pulse less (periodic-key
pulse 1.8–2.8 dB smaller). VP9 is level with our HEVC: ahead on PSNR and VMAF NEG, behind on MS-SSIM.

## Per content class

> **Previous score.** This table is from before the 2026-11-11 refresh: an earlier build and the old score, which
> used VMAF v0.6.1 NEG in place of VMAF v1. Do not compare it with the charts above; it is being re-measured on the
> new score at the charts' builds and will be replaced.

J full / J low (class-balanced BD-rate against the bar anchor above), same board:

<sub>Updated 2026-11-10, builds 58b3314, VVC 025a6184 / d0dc83ab (previous score)</sub>

| Ours | bodycam | crowd | lowlight | pan | static |
|---|---|---|---|---|---|
| H.264 Default | −25.5 / −24.9 | −26.3 / −27.8 | −21.5 / −27.8 | −28.2 / −30.7 | −9.1 / +9.4 |
| H.264 Fast | −24.4 / −24.8 | −26.2 / −28.4 | −21.3 / −28.7 | −31.8 / −35.2 | −7.2 / +11.8 |
| HEVC Default | −11.8 / −11.9 | −10.7 / −14.1 | −14.1 / −15.6 | −11.7 / −10.7 | −10.8 / −5.3 |
| HEVC Fast | −10.0 / −9.8 | −8.0 / −11.0 | −9.6 / −10.1 | −7.7 / −6.0 | −12.0 / −6.2 |
| AV1 Default | −16.0 / −17.1 | −6.9 / −11.7 | −4.1 / −6.2 | −8.8 / −6.0 | −22.6 / −20.5 |
| AV1 Fast | −11.8 / −12.9 | −4.2 / −9.1 | +0.4 / −1.3 | −7.8 / −5.2 | −24.9 / −22.7 |
| VP9 Default | −1.2 / +0.5 | +6.8 / +8.2 | +4.9 / +6.2 | +10.3 / +15.6 | −18.0 / −17.5 |
| AV2 Default | −12.4 / −10.5 | −2.9 / −1.5 | −11.9 / −10.7 | −0.2 / −1.3 | −14.8 / −12.2 |
| VVC Default | −2.1 / −2.0 | −6.0 / −7.1 | +0.6 / −0.7 | −10.8 / −11.2 | −2.8 / −4.2 |
| VVC Fast | −4.3 / −4.6 | −9.9 / −10.4 | −10.1 / −8.9 | −13.8 / −15.0 | −6.0 / −6.7 |

H.264's static-class low-rate loss is against an openh264 that breaks the 1 s buffer on all three static clips
(its first key frame takes 1.4–2.6 s of target rate); the board ranks such cells after every compliant one.

## Content we never tuned on

> **Previous score.** This table is from before the 2026-11-11 refresh: an earlier build and the old score, which
> used VMAF v0.6.1 NEG in place of VMAF v1. Do not compare it with the charts above; it is being re-measured on the
> new score at the charts' builds and will be replaced.

12 pristine AOM test sequences that nobody tunes or screens on (CrowdRun, ParkJoy, Riverbed, RushFieldCuts,
MountainBike, TreesAndGrass, MeridianTalk, DinnerScene, Johnny, DrivingPOV, TouchdownPass, FourPeople; 270p to
1080p, 130 frames), same real-use CBR method and full conformance gate, all six codecs at Default. **Dated: build
89ea5568, 2026-11-10** (`reports/realboard-adv12-2026-11-10-1006.md`). VMAF is plain VMAF v1, for reference only.

<sub>Updated 2026-11-10, build 89ea5568 (previous score)</sub>

| Ours | vs | PSNR-YUV | VMAF NEG | VMAF | MS-SSIM |
|---|---|---:|---:|---:|---:|
| H.264 | openh264 | **−20.5%** | **−32.3%** | −33.7% | **−14.9%** |
| H.264 | x264 `veryfast` | **−7.2%** | −2.9% | −9.4% | +3.0% |
| HEVC | SVT-AV1 M12 | **−16.7%** | +8.2% | −18.3% | **−5.2%** |
| HEVC | x265 `superfast` | **−14.5%** | +17.0% | +2.1% | **−6.4%** |
| AV1 | SVT-AV1 M12 | **−23.9%** | **−8.3%** | −14.2% | **−14.9%** |
| VP9 | SVT-AV1 M12 | **−25.3%** | +6.6% | −0.5% | **−7.5%** |
| VP9 | our HEVC | −2.3% | +5.0% | +22.8% | −0.5% |
| AV2 | SVT-AV1 M12 | **−21.3%** | **−20.1%** | −24.2% | **−21.8%** |
| AV2 | our AV1 | −2.2% | **−17.4%** | −8.9% | **−18.7%** |
| VVC | SVT-AV1 M12 | **−30.2%** | **−11.0%** | −36.3% | **−12.0%** |
| VVC | our HEVC | **−13.9%** | **−17.9%** | −22.0% | **−16.7%** |

The wins against openh264 and SVT-AV1 held: on J_real all five codecs compared with SVT-AV1 M12 beat it (HEVC
−5.3%, VP9 −10.3%, AV2 −14.9%, VVC −17.1%, AV1 −18.2%), though all five still lose Riverbed to it (+5 to +21%).
Since 2026-11-09 AV1 vs SVT-AV1 doubled (J_real −9.1% → −18.2%, CrowdRun −4% → −25%) and H.264 vs openh264 grew (−19.8% → −22.5%);
HEVC vs SVT-AV1 slipped (−7.3% → −5.3%, VMAF NEG +1.1% → +8.2%), mostly on DinnerScene (−14.6% → −1.0%), where
AV1 also lost ground (−27% → −18%). Against x264 and x265 the split by content remains: large wins on studio and
conference content (MeridianTalk, Johnny, FourPeople: −27 to −45%), losses on fine moving texture (Riverbed
+20 / +28%, ParkJoy +7 / +22%, TreesAndGrass +8 / +11%), though the x264 losses shrank (TreesAndGrass +23% →
+8%). VVC is far ahead of our HEVC here (J_real −17.4%, against −4.6% on VAL), better on all 12 clips and most on
texture and dim content (MountainBike −25%, DinnerScene −21%, Riverbed −17%). AV2 leads our AV1 by −13.7%, but
unevenly: −42% on DinnerScene and −21% on MountainBike, behind on TouchdownPass (+12%) and FourPeople (+8%); its
row against SVT-AV1 has no reliable BD on DinnerScene. VP9 is level with our HEVC (J_real +0.4%: ahead on ParkJoy
and TreesAndGrass, −17% and −13%, behind on MountainBike, +9%).

## Known weaknesses

- **Fine pristine texture** (water, foliage, grass), above all against x264 and x265; HEVC, AV1, VP9, AV2 and
  VVC also lose Riverbed to SVT-AV1 M12 (+5 to +21%).
- **Dim pristine content:** on DinnerScene HEVC and AV1 lost much of their 2026-11-09 lead over SVT-AV1 (J −1%
  and −18%, VMAF NEG +10% and +4%).
- **Flicker:** our H.264 flickers more than openh264 and x264 (+0.2 to +0.25 dB mean frame-to-frame PSNR-Y change); HEVC and
  AV1 flicker slightly more than SVT-AV1 on low-light content (+0.14 to +0.18 dB in that class).
- **Panning key frames** stand out more than SVT-AV1's (pan-class periodic-key pulse +3 to +4 dB, against an anchor
  that breaks the buffer on one of the two pan clips).
- **Bodycam worst frames under CBR:** on bodycam_bc1 our worst-1% P-frame PSNR-Y is 20–24% worse than SVT-AV1 M12's
  (AV1 and HEVC, Default and Fast; 2026-11-09), while the class average wins.
- **VP9** still trails our HEVC on crowd and pan (fast motion at low rates).
- **VVC** is young: rate control and quality work are ongoing, and its decoder is a subset decoder for our own
  streams (Main-profile conformance in progress).

Current status and work in progress: [STATUS.md](../STATUS.md).

## Method

**Real-use rate control.** Every encoder runs its own real-time rate control at the same targets: 150, 300, 600 and
1200 kbps at 720p30, scaled by pixel rate for other sizes and capped at half the source bitrate (many clips are
already compressed); the charts add 40 and 75 kbps rungs for every encoder on four clips (see [Caveats](#caveats));
1 s buffer; intra period 300, 150 frames (one key frame per clip). Ours in CBR; openh264 realtime (medium
complexity, CAVLC, frame skip off); SVT-AV1 `--rtc --rc 2` with a 1 s buffer; x264 / x265
`--tune zerolatency --bframes 0 --rc-lookahead 0 --no-scenecut` ABR with a 1 s VBV, one thread; libvpx VP9 and
libaom AV1 in realtime CBR (`--rt --end-usage=cbr --lag-in-frames=0 --threads=1`). Anchor versions: openh264
v2.7.0, x264 0.165, x265 4.2, SVT-AV1 v4.3.0, libvpx v1.16.0, libaom v3.15.3; command lines in
[tools/anchors/README.md](../../tools/anchors/README.md).

**Metrics.** Per frame PSNR (per plane) and VMAF v1 (the `vmaf_v1.0.16` 3d0h model, at native geometry), MS-SSIM every 4th
frame. Since 2026-11-11 (owner decision) the score uses VMAF v1 in place of the legacy VMAF v0.6.1 NEG: v1's ADM
already caps the enhancement gain (`adm_enhn_gain_limit` 1.0). NEG is no longer measured or reported.

**BD-rate** on the rates actually achieved (PCHIP, reliable-overlap rule, at least three points; never extrapolated).
**J_real** = (CB(Q_full) + CB(Q_low)) / 2, where Q is the mean BD of PSNR-YUV, VMAF v1 and MS-SSIM (equal thirds), Q_low uses only
the lower-rate half of the overlap (we target low rates), and CB is the class-balanced mean: the mean over content
classes (bodycam, crowd, lowlight, pan, static) of the mean over each class's clips, so no single class dominates.
The chart's BD-J is the same quantity against x264 `medium`.

**Guards** (an encoder change is rejected whatever J_real says): any class worse than +3%; worst-1% frames worse
than +2%; flicker worse than +0.05 dB; periodic-key pulse worse than +0.25 dB; more buffer-non-compliant points than
the anchor. Worst-1% is the lowest 1% of P-frame PSNR-Y and VMAF v1; the periodic-key pulse comes from an extra pass
with 2 s key periods.

**Rate validity and buffer.** Every point is replayed through a strict 1 s leaky bucket (drain = target). A point is
rate-invalid when its bucket peaks above 1.5× the buffer, or its average overshoots the target by more than 10% plus
the buffer's share of the window (+30% at 150 frames, 30 fps). Against external anchors a rate-invalid point stays on
its curve (it is a real rate/quality point, usually a rate floor) and is counted in the table; between two of our own
builds, the rung is dropped from both curves.

**TRAIN, VAL and held-out.** Changes are tuned and screened on TRAIN clips (15 camera clips plus a pristine texture
class), confirmed on 11 natural VAL clips that screens never see, and every number on this page comes from VAL or
the held-out pristine set above, which is never used for tuning or screening.

**Conformance.** Every stream on the board passed the full gate: both standard decoders, bit-exact with our
encoder's reconstruction and our own decoder (per-frame hashes).

**Speed.** Single-thread encode CPU time per frame (rusage), 150 frames of 720p, on the same streams as the quality
axis: each encoder runs at a fixed quantizer chosen to land it at about 600 kbps on three clips
(lowlight_city_night, crowd_mot17_09, bodycam_bc1). fps = 1000 / geometric-mean ms per frame; speed relative to
x264 `medium` is the geometric mean of the per-clip time ratios.
- **Jetson** Orin Nano: one Cortex-A78AE core, clock locked at 1.728 GHz; median of three rotated rounds after a
  warm-up, the anchor timed in the same lock window (or reused across windows, since it repeats within ~0.3 ms/frame).
- **PC** Ryzen 9 5950X (AVX2), a shared machine: each run pinned to one core and paired with an x264 `medium` run on
  the same core in interleaved rounds, so machine load slows both; the minimum of five rounds per clip, after a
  warm-up.

Exact settings are in [bd-vs-speed.md](bd-vs-speed.md).

Full procedures: [PROCEDURES.md](../PROCEDURES.md), "Adoption rule: J_real".

## Caveats

- 11 short clips (150 frames): differences of a few percent are within the per-clip spread.
- The charts (2026-11-11 refresh, new score) and the tables marked "previous score" (earlier builds, VMAF NEG)
  use different builds and scores; compare within one table, not across them.
- Where some encoder's curve had no reliable rate overlap with x264 `medium` on the real-use ladder (the three
  static clips, where x264 undershoots its targets, about 90 kbps at the 150 kbps rung, and bodycam_airport, where
  most encoders sit 3–10 dB above x264 at the same rate), **every** encoder, ours and the references alike, also
  ran 40 and 75 kbps rungs on that clip, so that every curve reaches down into x264's quality range. With them all
  encoders are scored directly on all 11 clips (nothing chained or left out; the fallbacks are described in
  [bd-vs-speed.md](bd-vs-speed.md)). The low rungs also enter the head-to-head pairs on those four clips.
- Several reference encoders have rate-invalid points (openh264 22, libvpx 15–16, libaom 6–8; the low rungs added
  up to seven each): they cannot reach the lowest rungs or break the 1 s buffer. They stay on their curves.
- Speed is timed at a fixed quantizer, which switches x264/x265 adaptive quantisation off and is a few percent cheaper
  than their CBR mode.
- The reference encoders' real-time modes are tuned for latency, not for these metrics.
