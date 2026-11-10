# Bitrate vs encode speed

![bitrate vs speed](bd-vs-speed.svg)

The same on x86 (one Ryzen 9 5950X core):

![bitrate vs x86 speed](bd-vs-speed-x86.svg)

| Encoder | BD-J | BD-PSNR-YUV | per-clip IQR (BD-J) | fps (Jetson, 1 core) | speed vs x264 medium | fps (x86, 1 core) | x86 speed vs x264 medium | clips | notes |
|---|---:|---:|---|---:|---:|---:|---:|---:|---|
| **AV2** | -51.1% | -53.0% | -54.5 … -43.0 | 28.1 | 1.06× | 65.2 | 0.99× | 11/11 | Pareto; Pareto x86 |
| **AV1** | -49.8% | -53.6% | -53.2 … -43.5 | 39.5 | 1.49× | 79.9 | 1.13× | 11/11 | Pareto; Pareto x86 |
| SVT-AV1 M8 | -49.1% | -49.4% | -51.1 … -44.0 | 14.3 | 0.53× | 45.2 | 0.62× | 11/11 | 2 rate-invalid pts |
| **VVC** | -48.7% | -48.9% | -52.6 … -42.8 | 27.4 | 1.03× | 59.1 | 0.86× | 11/11 |  |
| **VP9** | -47.1% | -48.5% | -50.2 … -40.4 | 33.4 | 1.25× | 72.4 | 1.10× | 11/11 |  |
| **AV2 Fast** | -46.5% | -47.7% | -53.9 … -38.8 | 38.6 | 1.45× | 86.2 | 1.41× | 11/11 | Pareto x86 |
| **VVC Fast** | -46.3% | -45.9% | -50.4 … -38.9 | 41.6 | 1.57× | 81.3 | 1.15× | 11/11 | Pareto |
| **HEVC** | -45.7% | -45.8% | -48.5 … -40.8 | 49.0 | 1.84× | 96.9 | 1.45× | 11/11 | Pareto; Pareto x86 |
| SVT-AV1 M10 | -44.9% | -43.9% | -47.0 … -37.1 | 39.3 | 1.47× | 106.6 | 1.58× | 11/11 | Pareto x86; 2 rate-invalid pts |
| **VP9 Fast** | -43.8% | -44.2% | -48.4 … -36.5 | 46.6 | 1.75× | 96.6 | 1.49× | 11/11 |  |
| **AV1 Fast** | -43.4% | -44.1% | -49.4 … -33.7 | 61.2 | 2.30× | 125.8 | 1.91× | 11/11 | Pareto; Pareto x86 |
| **HEVC Fast** | -41.7% | -41.2% | -45.2 … -36.8 | 72.7 | 2.73× | 137.4 | 2.10× | 11/11 | Pareto; Pareto x86 |
| x265 medium | -41.3% | -40.2% | -45.0 … -34.2 | 8.0 | 0.30× | 25.6 | 0.37× | 11/11 |  |
| x265 superfast | -40.4% | -38.1% | -46.5 … -32.0 | 12.1 | 0.45× | 38.8 | 0.54× | 11/11 |  |
| SVT-AV1 M12 | -38.9% | -35.7% | -45.0 … -29.1 | 70.9 | 2.67× | 154.1 | 2.37× | 11/11 | Pareto x86; 2 rate-invalid pts |
| SVT-AV1 M13 | -37.2% | -33.7% | -45.0 … -27.8 | 79.2 | 2.96× | 170.6 | 2.57× | 11/11 | Pareto; Pareto x86; 1 rate-invalid pts |
| x265 ultrafast | -37.0% | -33.8% | -43.8 … -27.2 | 17.1 | 0.64× | 53.5 | 0.78× | 11/11 |  |
| libaom rt 10 | -33.8% | -29.9% | -34.9 … -26.4 | 22.3 | 0.83× | 49.2 | 0.74× | 11/11 | 8 rate-invalid pts |
| libaom rt 8 | -32.6% | -26.8% | -34.8 … -26.3 | 17.4 | 0.65× | 42.1 | 0.61× | 11/11 | 6 rate-invalid pts |
| **H.264** | -13.6% | -14.3% | -42.9 … +1.1 | 96.4 | 3.64× | 168.2 | 2.54× | 11/11 | Pareto |
| **H.264 Fast** | -12.1% | -13.2% | -40.3 … +3.0 | 102.0 | 3.84× | 175.6 | 2.52× | 11/11 | Pareto; Pareto x86 |
| **H.264 Faster** | -11.8% | -12.7% | -42.8 … +4.0 | 107.5 | 4.04× | 262.4 | 3.21× | 11/11 | Pareto; Pareto x86 |
| libvpx VP9 rt 9 | -11.0% | -1.2% | -14.3 … -6.1 | 47.8 | 1.78× | 113.0 | 1.53× | 11/11 | 16 rate-invalid pts |
| libvpx VP9 rt 7 | -6.8% | +1.6% | -13.4 … +0.3 | 30.0 | 1.12× | 68.1 | 1.06× | 11/11 | 15 rate-invalid pts |
| x264 medium | +0.0% | +0.0% | +0.0 … +0.0 | 26.7 | 1.00× | 67.6 | 1.00× | 11/11 | 4 rate-invalid pts |
| x264 veryfast | +2.0% | +1.8% | -16.4 … +12.2 | 85.4 | 3.18× | 182.3 | 2.70× | 11/11 |  |
| openh264 | +21.9% | +22.2% | -28.0 … +58.1 | 111.5 | 4.17× | 195.4 | 3.23× | 11/11 | Pareto; 22 rate-invalid pts |
| x264 ultrafast | +33.3% | +53.4% | -2.0 … +56.3 | 190.5 | 7.11× | 525.8 | 7.69× | 11/11 | Pareto; Pareto x86 |

Low rungs (40 / 75 kbps, every encoder) on: static_otw_homes390, static_cam29, static_london_bus, bodycam_airport. Clips left out for every encoder: 0; chained (point, clip) pairs: 0.

## Selected pairs

Direct BD-rate of our encoders against the reference encoders and against each other, on the same points (no anchor in between; ours vs ours drops the rungs either arm overshot, as on the board).

| nanocodec | vs | BD-J | BD-PSNR-YUV | per-clip IQR (BD-J) | clips |
|---|---|---:|---:|---|---:|
| H.264 | openh264 | -23.0% | -23.7% | -32.8 … -14.4 | 11/11 |
| H.264 | x264 veryfast | -19.3% | -20.4% | -36.7 … -8.1 | 11/11 |
| H.264 | x264 medium | -13.6% | -14.3% | -42.9 … +1.1 | 11/11 |
| H.264 Fast | x264 veryfast | -17.9% | -19.3% | -33.7 … -6.7 | 11/11 |
| H.264 Faster | openh264 | -20.6% | -21.6% | -29.9 … -11.7 | 11/11 |
| H.264 Fast | H.264 | +2.0% | +1.3% | +0.8 … +2.7 | 11/11 |
| H.264 Faster | H.264 | +2.6% | +2.3% | +1.1 … +3.6 | 11/11 |
| HEVC | x265 medium | -8.6% | -10.4% | -19.0 … +0.4 | 11/11 |
| HEVC Fast | x265 superfast | -2.4% | -5.6% | -12.9 … +4.7 | 11/11 |
| HEVC | SVT-AV1 M12 | -9.3% | -15.3% | -21.7 … +3.6 | 11/11 |
| HEVC Fast | HEVC | +9.6% | +10.7% | +7.4 … +10.7 | 11/11 |
| AV1 | openh264 | -53.2% | -56.3% | -64.5 … -43.2 | 11/11 |
| AV1 Fast | openh264 | -48.1% | -48.2% | -61.1 … -32.3 | 11/11 |
| AV1 | SVT-AV1 M8 | +1.2% | -5.5% | -7.7 … +8.1 | 11/11 |
| AV1 | SVT-AV1 M12 | -19.1% | -30.8% | -25.3 … -14.1 | 11/11 |
| AV1 Fast | SVT-AV1 M12 | -7.7% | -14.2% | -11.2 … -2.6 | 11/11 |
| AV1 | libaom rt 8 | -21.5% | -31.0% | -24.8 … -14.6 | 11/11 |
| AV1 Fast | AV1 | +15.6% | +24.7% | +13.2 … +17.5 | 11/11 |
| VP9 | libvpx VP9 rt 7 | -39.8% | -45.3% | -50.7 … -33.3 | 11/11 |
| VP9 Fast | libvpx VP9 rt 9 | -35.6% | -42.8% | -43.5 … -28.4 | 11/11 |
| VP9 Fast | VP9 | +7.8% | +10.4% | +3.8 … +11.2 | 11/11 |
| AV2 | SVT-AV1 M8 | -3.7% | -6.0% | -11.8 … +2.4 | 11/11 |
| AV2 | AV1 | -4.1% | -0.2% | -5.7 … -1.5 | 11/11 |
| AV2 Fast | AV2 | +15.8% | +16.2% | +3.3 … +16.8 | 11/11 |
| VVC | x265 medium | -15.2% | -16.5% | -25.6 … -6.6 | 11/11 |
| VVC | HEVC | -6.7% | -6.3% | -9.4 … -4.0 | 11/11 |
| VVC Fast | VVC | +5.6% | +6.8% | +4.1 … +7.5 | 11/11 |

## Method

- **Anchor:** x264 0.165 `--preset medium --tune zerolatency --bframes 0
  --rc-lookahead 0 --no-scenecut --threads 1`, ABR with a 1 s VBV at each target.
  BD 0 % and speed 1× by definition.
- **Points:** every encoder in its own real-time rate control at the same targets:
  ours in CBR (`--bitrate`, 1 s buffer; build 21e57063, its presets), openh264
  realtime (medium complexity, CAVLC), SVT-AV1 v4.3.0 `--rtc --rc 2` (CBR, 1 s buffer),
  x264 / x265 4.2 as the anchor (zero latency, no B-frames, one thread / no pools),
  libvpx v1.16.0 VP9 and libaom v3.15.3 AV1 in realtime CBR (`--rt --end-usage=cbr
  --lag-in-frames=0 --threads=1`, `--cpu-used` as named, 1 s buffer, frame dropping off).
  Points that miss their target (a rate floor: no encoder here drops frames) or break the
  1 s buffer are counted as rate-invalid in the table but stay on their curve.
- **Ladder and clips:** 150 / 300 / 600 / 1200 kbps at 720p30, scaled by pixel rate and
  capped at half the source bitrate; 11 natural VAL clips in 5 content
  classes, 150 frames, one key frame. Every stream passed the full conformance
  gate (both standard decoders; ours also bit-exact with its reconstruction and our
  decoder).
- **Quality axis:** BD-rate on the achieved-rate curves (PCHIP, reliable-overlap rule).
  BD-J = (CB(Q_full) + CB(Q_low)) / 2, Q = mean BD of PSNR-YUV, VMAF NEG and MS-SSIM,
  CB = mean over content classes of the class means, Q_low = the lower-rate half of
  the overlap (the J_real quality composite, docs/PROCEDURES.md). BD-PSNR-YUV is the
  same with PSNR-YUV alone. Plain VMAF v1 is not used. The bars are the interquartile
  range of the per-clip BD-J. **Low rungs:** x264 medium undershoots its targets and has
  lower quality than most points at a given rate, so on some clips (static,
  bodycam_airport) their whole curves lay above its quality range, with no reliable
  overlap. On every clip where some point has no reliable overlap on the ladder above,
  EVERY encoder (ours and the references, the anchor too) also runs 40 / 75 kbps (720p30,
  scaled the same way), which reaches down into the anchor's range; BD is then direct
  over the overlap. **One clip set for all:** every point is averaged over the same clips,
  those on which every point overlaps the anchor directly; a clip where some point still
  has none is left out for every point (listed, with each point's direct BD there, under
  "Excluded clips"), unless that would remove a whole content class: then its clips are
  kept by chaining (‡) every unscored point through ONE intermediate encoder that
  overlaps both, BD(point→anchor) = (1 + BD(point→intermediate)) × (1 + BD(intermediate→
  anchor)) − 1, per metric and term, the second leg always direct (never two hops), the
  intermediate of the point's own codec lineage first, then of its own side, then the best
  overlap, then by name, and only when every unscored point chains.
  Nothing is extrapolated; a point with BD on fewer than 50% of the clips is
  flagged.
- **Speed axis:** Jetson Orin Nano, Cortex-A78AE core 3 at 1.728 GHz, one thread, encode CPU time per frame (rusage), median of three
  rotated rounds after a warm-up, the anchor timed in the same lock window as the point
  or, since the core's clock is locked and the anchor repeats within ~0.3 ms/frame
  across lock windows, one fresh anchor timing reused for several points; fixed
  quantizer chosen on the PC to land each encoder at about 600 kbps
  (150 frames, 720p) on lowlight_city_night, crowd_mot17_09 and bodycam_bc1;
  fps = 1000 / geometric-mean ms per frame; speed = geometric mean of the per-clip
  anchor / point time ratios.
- **x86 speed (`bd-vs-speed-x86.svg`, `.csv`):** the same streams (same quantizers and
  binaries' x86 builds) on a Ryzen 9 5950X, a shared machine, so each run is pinned
  to one logical CPU (one per physical core) and every point is paired with an x264
  medium run on the same CPU in interleaved rounds (machine load slows both); the
  minimum of 5 rounds per clip, after a warm-up.
- **Caveats:** our VVC and AV2 are young (rate control and quality work are
  ongoing); the main speed axis is single-core on one ARM core (x86 ratios differ,
  mostly in SIMD coverage); fixed-QP timing switches x264/x265 adaptive quantisation off
  (cheaper than their CBR mode by a few percent); the quality axis is 11 short clips,
  so differences of a few percent are within the per-clip spread; the reference
  encoders' real-time modes are tuned for latency, not for these metrics.
