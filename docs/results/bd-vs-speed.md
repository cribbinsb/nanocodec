# Bitrate vs encode speed

![bitrate vs speed](bd-vs-speed.svg)

The same on x86 (one Ryzen 9 5950X core):

![bitrate vs x86 speed](bd-vs-speed-x86.svg)

| Encoder | BD-J | BD-J direct only | BD-PSNR-YUV | per-clip IQR (BD-J) | fps (Jetson, 1 core) | speed vs x264 medium | fps (x86, 1 core) | x86 speed vs x264 medium | clips | notes |
|---|---:|---:|---:|---|---:|---:|---:|---:|---:|---|
| SVT-AV1 M8 | -47.5%‡ | -45.2% | -48.8% | -51.1 … -42.6 | 14.3 | 0.53× | 45.2 | 0.62× | 11/11 | Pareto; Pareto x86; ‡ 1 clip chained; 1 rate-invalid pts |
| **VVC** | -47.5%‡ | -44.7% | -48.2% | -48.8 … -43.5 | 27.4 | 1.03× | 59.1 | 0.86× | 11/11 | Pareto; Pareto x86; ‡ 1 clip chained |
| **AV2** | -47.5%‡ | -44.4% | -50.3% | -50.4 … -43.0 | 28.1 | 1.06× | 65.2 | 0.99× | 10/11 | Pareto; Pareto x86; ‡ 3 clips chained |
| **AV1** | -45.7%‡ | -45.3% | -50.9% | -50.5 … -43.0 | 39.5 | 1.49× | 79.9 | 1.13× | 10/11 | Pareto; Pareto x86; ‡ 2 clips chained |
| **HEVC** | -45.4%‡ | -42.2% | -46.0% | -47.0 … -41.0 | 49.0 | 1.84× | 96.9 | 1.45× | 11/11 | Pareto; Pareto x86; ‡ 1 clip chained |
| **VVC Fast** | -45.1%‡ | -42.3% | -45.3% | -47.7 … -40.8 | 41.6 | 1.57× | 81.3 | 1.15× | 11/11 | ‡ 1 clip chained |
| **AV2 Fast** | -44.2%‡ | -41.6% | -45.7% | -48.8 … -38.8 | 38.6 | 1.45× | 86.2 | 1.41× | 11/11 | ‡ 2 clips chained |
| **VP9** | -43.1% |  | -45.1% | -46.2 … -39.6 | 33.4 | 1.25× | 72.4 | 1.10× | 10/11 |  |
| SVT-AV1 M10 | -42.2%‡ | -39.7% | -42.4% | -47.0 … -33.6 | 39.3 | 1.47× | 106.6 | 1.58× | 11/11 | Pareto x86; ‡ 1 clip chained; 1 rate-invalid pts |
| **VP9 Fast** | -42.0%‡ | -39.2% | -42.2% | -43.2 … -36.5 | 46.6 | 1.75× | 96.6 | 1.49× | 11/11 | ‡ 1 clip chained |
| **HEVC Fast** | -41.0%‡ | -37.7% | -41.3% | -42.0 … -36.8 | 72.7 | 2.73× | 137.4 | 2.10× | 11/11 | Pareto; Pareto x86; ‡ 1 clip chained |
| x265 medium | -38.4%‡ | -36.2% | -37.5% | -42.8 … -33.2 | 8.0 | 0.30× | 25.6 | 0.37× | 11/11 | ‡ 1 clip chained |
| **AV1 Fast** | -38.3%‡ | -37.1% | -40.0% | -42.1 … -32.9 | 61.2 | 2.30× | 125.8 | 1.91× | 10/11 | ‡ 1 clip chained |
| x265 superfast | -37.6%‡ | -35.7% | -35.7% | -41.9 … -30.2 | 12.1 | 0.45× | 38.8 | 0.54× | 11/11 | ‡ 1 clip chained |
| SVT-AV1 M12 | -35.5%‡ | -32.4% | -32.8% | -39.4 … -28.4 | 70.9 | 2.67× | 154.1 | 2.37× | 11/11 | Pareto x86; ‡ 1 clip chained; 1 rate-invalid pts |
| libaom rt 8 | -34.7%‡ | -31.4% | -30.5% | -41.3 … -27.2 | 17.4 | 0.65× | 42.1 | 0.61× | 11/11 | ‡ 1 clip chained; 4 rate-invalid pts |
| libaom rt 10 | -34.4%‡ | -29.2% | -31.4% | -39.9 … -26.4 | 22.3 | 0.83× | 49.2 | 0.74× | 11/11 | ‡ 2 clips chained; 4 rate-invalid pts |
| x265 ultrafast | -33.6%‡ | -31.7% | -30.7% | -38.7 … -23.2 | 17.1 | 0.64× | 53.5 | 0.78× | 11/11 | ‡ 1 clip chained |
| SVT-AV1 M13 | -33.4%‡ | -30.6% | -30.3% | -37.2 … -25.4 | 79.2 | 2.96× | 170.6 | 2.57× | 11/11 | Pareto; Pareto x86; ‡ 1 clip chained; 1 rate-invalid pts |
| **H.264** | -12.8%‡ | -7.1% | -14.2% | -36.8 … +1.1 | 96.4 | 3.64× | 168.2 | 2.54× | 11/11 | Pareto; ‡ 1 clip chained |
| **H.264 Fast** | -11.3%‡ | -5.4% | -13.2% | -35.8 … +3.0 | 102.0 | 3.84× | 175.6 | 2.52× | 11/11 | Pareto; Pareto x86; ‡ 1 clip chained |
| **H.264 Faster** | -10.6% |  | -12.2% | -34.4 … +4.0 | 107.5 | 4.04× | 262.4 | 3.21× | 11/11 | Pareto; Pareto x86 |
| libvpx VP9 rt 9 | -10.1% |  | -2.5% | -14.3 … -6.5 | 47.8 | 1.78× | 113.0 | 1.53× | 11/11 | 10 rate-invalid pts |
| libvpx VP9 rt 7 | -9.4% |  | -3.2% | -14.9 … +0.3 | 30.0 | 1.12× | 68.1 | 1.06× | 11/11 | 9 rate-invalid pts |
| x264 medium | +0.0% |  | +0.0% | +0.0 … +0.0 | 26.7 | 1.00× | 67.6 | 1.00× | 11/11 | 2 rate-invalid pts |
| x264 veryfast | +7.3% |  | +6.3% | +1.8 … +12.2 | 85.4 | 3.18× | 182.3 | 2.70× | 11/11 |  |
| openh264 | +23.1% |  | +23.1% | -23.3 … +58.1 | 111.5 | 4.17× | 195.4 | 3.23× | 11/11 | Pareto; 15 rate-invalid pts |
| x264 ultrafast | +40.1% |  | +58.9% | +17.7 … +56.3 | 190.5 | 7.11× | 525.8 | 7.69× | 11/11 | Pareto; Pareto x86 |

## Chained clips (‡)

Clips without a reliable overlap with x264 medium, measured through one intermediate encoder (see Method).

| Encoder | clip | via | BD-J vs via | via vs x264 medium | chained BD-J |
|---|---|---|---:|---:|---:|
| SVT-AV1 M8 | bodycam_airport | libvpx VP9 rt 7 | -50.9% | -32.2% | -67.0% |
| VVC | bodycam_airport | H.264 Faster | -48.4% | -35.7% | -67.7% |
| AV2 | static_cam29 | AV1 Fast | -16.1% | -41.4% | -50.8% |
| AV2 | static_london_bus | VP9 Fast | -23.9% | -40.9% | -56.3% |
| AV2 | static_otw_homes390 | VP9 | -22.4% | -64.2% | -72.2% |
| AV1 | static_cam29 | AV1 Fast | -16.7% | -41.4% | -51.1% |
| AV1 | static_otw_homes390 | VP9 | +6.8% | -64.2% | -61.7% |
| HEVC | bodycam_airport | H.264 Faster | -48.7% | -35.7% | -68.1% |
| VVC Fast | bodycam_airport | H.264 Faster | -44.8% | -35.7% | -65.4% |
| AV2 Fast | bodycam_airport | H.264 Faster | -28.5% | -35.7% | -51.1% |
| AV2 Fast | static_otw_homes390 | VP9 | -20.0% | -64.2% | -71.3% |
| SVT-AV1 M10 | bodycam_airport | libvpx VP9 rt 7 | -47.6% | -32.2% | -65.2% |
| VP9 Fast | bodycam_airport | libvpx VP9 rt 7 | -47.3% | -32.2% | -64.1% |
| HEVC Fast | bodycam_airport | H.264 Faster | -44.6% | -35.7% | -65.6% |
| x265 medium | bodycam_airport | libvpx VP9 rt 7 | -43.1% | -32.2% | -63.0% |
| AV1 Fast | static_otw_homes390 | VP9 | +0.4% | -64.2% | -64.2% |
| x265 superfast | bodycam_airport | libvpx VP9 rt 9 | -36.4% | -31.2% | -57.2% |
| SVT-AV1 M12 | bodycam_airport | libvpx VP9 rt 7 | -39.8% | -32.2% | -60.1% |
| libaom rt 8 | bodycam_airport | libvpx VP9 rt 7 | -37.3% | -32.2% | -58.5% |
| libaom rt 10 | bodycam_airport | libvpx VP9 rt 9 | -39.4% | -31.2% | -59.5% |
| libaom rt 10 | static_otw_homes390 | libvpx VP9 rt 9 | -49.5% | -31.2% | -65.1% |
| x265 ultrafast | bodycam_airport | libvpx VP9 rt 9 | -33.6% | -31.2% | -55.4% |
| SVT-AV1 M13 | bodycam_airport | libvpx VP9 rt 7 | -34.2% | -32.2% | -56.4% |
| H.264 | bodycam_airport | H.264 Faster | -4.7% | -35.7% | -38.4% |
| H.264 Fast | bodycam_airport | H.264 Faster | -3.4% | -35.7% | -37.9% |

## Selected pairs

Direct BD-rate of our encoders against the reference encoders and against each other, on the same points (no anchor in between; ours vs ours drops the rungs either arm overshot, as on the board).

| nanocodec | vs | BD-J | BD-PSNR-YUV | per-clip IQR (BD-J) | clips |
|---|---|---:|---:|---|---:|
| H.264 | openh264 | -24.0% | -24.7% | -31.6 … -14.9 | 11/11 |
| H.264 | x264 veryfast | -17.4% | -22.2% | -33.7 … -5.7 | 10/11 |
| H.264 | x264 medium | -7.1% | -14.2% | -30.5 … +1.8 | 10/11 |
| H.264 Fast | x264 veryfast | -16.1% | -21.3% | -32.2 … -4.2 | 10/11 |
| H.264 Faster | openh264 | -21.6% | -22.5% | -29.9 … -12.3 | 11/11 |
| H.264 Fast | H.264 | +2.1% | +1.3% | +1.4 … +2.9 | 11/11 |
| H.264 Faster | H.264 | +3.0% | +2.8% | +2.0 … +4.4 | 11/11 |
| HEVC | x265 medium | -11.0% | -12.6% | -22.8 … +0.4 | 11/11 |
| HEVC Fast | x265 superfast | -5.6% | -9.2% | -19.1 … +4.7 | 11/11 |
| HEVC | SVT-AV1 M12 | -16.4% | -21.4% | -26.5 … -12.2 | 11/11 |
| HEVC Fast | HEVC | +10.3% | +10.8% | +7.9 … +13.0 | 11/11 |
| AV1 | openh264 | -53.3% | -56.7% | -64.0 … -37.7 | 10/11 |
| AV1 Fast | openh264 | -48.2% | -48.5% | -60.4 … -25.7 | 10/11 |
| AV1 | SVT-AV1 M8 | -0.6% | -4.9% | -7.6 … +8.1 | 11/11 |
| AV1 | SVT-AV1 M12 | -23.5% | -33.6% | -33.1 … -15.2 | 11/11 |
| AV1 Fast | SVT-AV1 M12 | -11.5% | -16.3% | -20.9 … -2.6 | 11/11 |
| AV1 | libaom rt 8 | -18.4% | -25.9% | -23.6 … -12.3 | 11/11 |
| AV1 Fast | AV1 | +18.1% | +28.1% | +13.4 … +24.1 | 11/11 |
| VP9 | libvpx VP9 rt 7 | -35.1% | -42.3% | -39.1 … -32.9 | 10/11 |
| VP9 Fast | libvpx VP9 rt 9 | -34.5% | -40.1% | -41.9 … -28.4 | 11/11 |
| VP9 Fast | VP9 | +10.8% | +14.9% | +5.9 … +12.2 | 11/11 |
| AV2 | SVT-AV1 M8 | -5.0% | -6.8% | -16.4 … +2.4 | 11/11 |
| AV2 | AV1 | -4.3% | -2.6% | -6.6 … -1.2 | 11/11 |
| AV2 Fast | AV2 | +10.7% | +13.6% | +4.4 … +14.2 | 10/11 |
| VVC | x265 medium | -14.8% | -16.1% | -27.5 … -6.4 | 11/11 |
| VVC | HEVC | -4.3% | -3.9% | -6.3 … +0.2 | 11/11 |
| VVC Fast | VVC | +5.8% | +7.0% | +4.4 … +7.3 | 11/11 |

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
  range of the per-clip BD-J. A clip without a reliable overlap with the anchor is the
  usual case of a curve entirely above the anchor's: on the static clips the anchor
  undershoots its targets (about 90 kbps at the 150 kbps rung) while our encoders reach
  them, and on bodycam_airport (three rungs) most encoders sit 3–10 dB above x264.
  Such a clip is **chained** (‡) through ONE intermediate encoder with a reliable overlap
  with both: BD(point→anchor) = (1 + BD(point→intermediate)) × (1 + BD(intermediate→anchor))
  − 1, per metric and for the full and low-rate terms, both legs on all points (as the
  direct comparison), the second leg always a direct one (never two hops). The
  intermediate is, among those with both legs reliable, of the point's own codec lineage
  (H.264; HEVC/VVC; VP9/AV1/AV2) first, then of its own side (ours or a reference
  encoder), then the best overlap (the smaller of the two legs' headline-metric overlap
  fractions), then by name. The "BD-J direct only" column is the mean over the direct
  clips alone, and the "Chained clips" table lists every chained clip with both legs.
  A clip no intermediate reaches has no BD (never extrapolated): a point with BD on
  fewer than 50% of the clips is flagged, and one still missing a whole
  content class is marked † (its class-balanced mean is over the classes it has; the
  clips column shows every unscored clip). A chain compares the point and the anchor
  over quality ranges their curves do not share, so a chained clip is less certain than
  a direct one.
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
