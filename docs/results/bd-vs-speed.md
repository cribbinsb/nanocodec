# Bitrate vs encode speed

![bitrate vs speed](bd-vs-speed.svg)

| Encoder | BD-J | BD-PSNR-YUV | per-clip IQR (BD-J) | fps (Jetson, 1 core) | speed vs x264 medium | clips | notes |
|---|---:|---:|---|---:|---:|---:|---|
| SVT-AV1 M8 | -45.2% | -46.3% | -49.9 … -42.0 | 14.3 | 0.53× | 10/11 | Pareto; 1 rate-invalid pts |
| **AV2** | -41.0% | -38.7% | -43.1 … -38.8 | 25.5 | 0.95× | 9/11 | Pareto |
| **HEVC** | -40.4% | -40.9% | -45.2 … -36.7 | 49.3 | 1.83× | 10/11 | Pareto |
| **AV1** | -40.4% | -44.8% | -44.0 … -38.5 | 45.0 | 1.68× | 7/11 | † no static clip with a reliable overlap: mean over the other classes |
| **VP9** | -40.2% | -43.1% | -43.8 … -36.4 | 37.3 | 1.39× | 9/11 |  |
| SVT-AV1 M10 | -39.7% | -39.5% | -46.0 … -33.3 | 39.3 | 1.47× | 10/11 | 1 rate-invalid pts |
| **HEVC Fast** | -37.7% | -38.1% | -40.2 … -37.0 | 63.9 | 2.38× | 10/11 | Pareto |
| x265 medium | -36.2% | -34.9% | -39.3 … -32.9 | 8.0 | 0.30× | 10/11 |  |
| **AV1 Fast** | -35.9% | -37.3% | -41.1 … -32.2 | 60.6 | 2.26× | 9/11 |  |
| x265 superfast | -35.7% | -36.0% | -38.5 … -29.4 | 12.1 | 0.45× | 10/11 |  |
| SVT-AV1 M12 | -32.4% | -29.7% | -38.4 … -28.1 | 70.9 | 2.67× | 10/11 | Pareto; 1 rate-invalid pts |
| x265 ultrafast | -31.7% | -31.0% | -37.2 … -22.9 | 17.1 | 0.64× | 10/11 |  |
| libaom rt 8 | -31.4% | -26.2% | -36.7 … -26.2 | 17.4 | 0.65× | 10/11 | 4 rate-invalid pts |
| SVT-AV1 M13 | -30.6% | -31.0% | -35.6 … -24.3 | 79.2 | 2.96× | 10/11 | Pareto; 1 rate-invalid pts |
| libaom rt 10 | -29.2% | -25.4% | -31.9 … -25.9 | 22.3 | 0.83× | 9/11 | 4 rate-invalid pts |
| libvpx VP9 rt 9 | -10.1% | -2.5% | -14.3 … -6.5 | 47.8 | 1.78× | 11/11 | 10 rate-invalid pts |
| libvpx VP9 rt 7 | -9.4% | -3.2% | -14.9 … +0.3 | 30.0 | 1.12× | 11/11 | 9 rate-invalid pts |
| **H.264** | -3.2% | -11.7% | -28.9 … +5.4 | 85.4 | 3.19× | 10/11 | Pareto |
| x264 medium | +0.0% | +0.0% | +0.0 … +0.0 | 26.8 | 1.00× | 11/11 | 2 rate-invalid pts |
| **VVC** | +2.3% | +11.8% | -25.7 … +13.6 | 11.9 | 0.44× | 10/11 | 8 rate-invalid pts |
| x264 veryfast | +7.3% | +6.3% | +1.8 … +12.2 | 85.4 | 3.18× | 11/11 | Pareto |
| openh264 | +23.1% | +23.1% | -23.3 … +58.1 | 111.5 | 4.17× | 11/11 | Pareto; 15 rate-invalid pts |
| x264 ultrafast | +40.1% | +58.9% | +17.7 … +56.3 | 190.5 | 7.11× | 11/11 | Pareto |

## Selected pairs

Direct BD-rate of our encoders against the reference encoders, on the same points (no anchor in between).

| nanocodec | vs | BD-J | BD-PSNR-YUV | per-clip IQR (BD-J) | clips |
|---|---|---:|---:|---|---:|
| H.264 | openh264 | -21.0% | -22.5% | -29.5 … -13.2 | 11/11 |
| H.264 | x264 veryfast | -14.1% | -20.0% | -32.2 … -1.6 | 10/11 |
| H.264 | x264 medium | -3.2% | -11.7% | -28.9 … +5.4 | 10/11 |
| HEVC | x265 medium | -8.4% | -9.8% | -22.3 … +1.8 | 11/11 |
| HEVC Fast | x265 superfast | -5.9% | -9.9% | -19.4 … +4.9 | 11/11 |
| HEVC | SVT-AV1 M12 | -13.0% | -18.2% | -20.3 … -10.1 | 11/11 |
| AV1 | openh264 | -52.0% | -55.3% | -62.4 … -34.4 | 10/11 |
| AV1 Fast | openh264 | -47.4% | -47.7% | -59.6 … -25.7 | 10/11 |
| AV1 | SVT-AV1 M8 | +3.7% | -0.7% | -3.8 … +12.5 | 11/11 |
| AV1 | SVT-AV1 M12 | -20.1% | -30.4% | -29.7 … -12.0 | 11/11 |
| AV1 Fast | SVT-AV1 M12 | -10.2% | -14.8% | -21.3 … -0.0 | 11/11 |
| AV1 | libaom rt 8 | -15.4% | -23.2% | -21.2 … -10.3 | 11/11 |
| VP9 | libvpx VP9 rt 7 | -33.0% | -41.8% | -37.8 … -29.5 | 10/11 |
| AV2 | SVT-AV1 M8 | +5.1% | +13.1% | -7.8 … +12.8 | 11/11 |
| VVC | x265 medium | +57.4% | +69.3% | +7.2 … +103.2 | 11/11 |

## Method

- **Anchor:** x264 0.165 `--preset medium --tune zerolatency --bframes 0
  --rc-lookahead 0 --no-scenecut --threads 1`, ABR with a 1 s VBV at each target.
  BD 0 % and speed 1× by definition.
- **Points:** every encoder in its own real-time rate control at the same targets:
  ours in CBR (`--bitrate`, 1 s buffer; build b24f626e (VVC: 772bc055), its presets), openh264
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
  range of the per-clip BD-J. A clip without a reliable overlap has no BD (never
  extrapolated): a point with BD on fewer than 50% of the clips is flagged,
  and one missing a whole content class is marked † (its class-balanced mean is over the
  classes it has; the clips column shows every unscored clip). The usual cause is a curve entirely above the anchor's: on the static clips the
  anchor undershoots its targets (about 90 kbps at the 150 kbps rung) while our encoders
  reach them, so the PSNR ranges barely overlap.
- **Speed axis:** Jetson Orin Nano, Cortex-A78AE core 3 at 1.728 GHz, one thread, encode CPU time per frame (rusage), median of three
  rotated rounds after a warm-up, each point paired with the anchor in the same lock
  window; fixed quantizer chosen on the PC to land each encoder at about 600 kbps
  (150 frames, 720p) on lowlight_city_night, crowd_mot17_09 and bodycam_bc1;
  fps = 1000 / geometric-mean ms per frame; speed = geometric mean of the per-clip
  anchor / point time ratios.
- **Caveats:** our VVC is a just-merged first version (772bc055), measured with its
  own build; speed is single-core on one ARM core (x86 ratios differ, mostly in
  SIMD coverage); fixed-QP timing switches x264/x265 adaptive quantisation off
  (cheaper than their CBR mode by a few percent); the quality axis is 11 short clips,
  so differences of a few percent are within the per-clip spread; the reference
  encoders' real-time modes are tuned for latency, not for these metrics.
