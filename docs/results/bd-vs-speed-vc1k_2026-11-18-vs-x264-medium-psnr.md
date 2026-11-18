# Bitrate vs encode speed, VC-1K phone video calls (vc1k_2026-11-18), zero line x264-medium~psnr

<sub>Updated 2026-11-18, build 730e4e16 (H.264 Fast, H.264 Faster, H.264 Veryfast, VP9 Faster, VP9 Veryfast: 478e8249; HEVC, VP9, HEVC Slow, AV1 Slow, VVC Slow: 77e93089; H.264, HEVC Fast, AV1, AV1 Fast, VP9 Fast, AV2, AV2 Fast, VVC, VVC Fast, AV1 Faster, AV1 Veryfast, HEVC Faster: b33ba3bb; H.264 Slow, VP9 Slow, AV2 Slow: bad14976; AV2 Faster: d7a605aa (the encoder of variance-integration 228579fd; AV2 Faster, added after release 0.3.0)); H.264 Fast, H.264 Faster, H.264 Veryfast, VP9 Faster, VP9 Veryfast, AV1 Slow, HEVC, HEVC Slow, VP9, VVC Slow, AV2 Slow, H.264 Slow, VP9 Slow timed on b33ba3bb (same streams)</sub>

**Zero line: x264 medium, metric-tuned (--tune psnr)** (the default-tuned x264 medium is a row of its own). The low rungs are the default chart's, so the points are the same.

Quality on the 100 clips of `vc1k_2026-11-18`. Speed is the main chart's: timed on its three timing clips (lowlight_city_night, crowd_mot17_09, bodycam_bc1; tools/dev/anchor_chart_timing.py), not on these clips.

![bitrate vs speed](bd-vs-speed-vc1k_2026-11-18-vs-x264-medium-psnr.svg)

The same on x86 (one Ryzen 9 5950X core):

![bitrate vs x86 speed](bd-vs-speed-vc1k_2026-11-18-vs-x264-medium-psnr-x86.svg)

| Encoder | BD-J | BD-PSNR-YUV | BD-VMAF v1 | per-clip IQR (BD-J) | fps (Jetson, 1 core) | speed vs x264 medium | fps (x86, 1 core) | x86 speed vs x264 medium | clips | notes |
|---|---:|---:|---:|---|---:|---:|---:|---:|---:|---|
| **AV2 Slow** | -50.9% | -54.3% | -49.5% | -54.9 … -45.0 | 21.0 | 0.79× | 77.8 | 0.69× | 98/98 | Pareto; Pareto x86 |
| **AV2** | -49.6% | -53.1% | -48.4% | -53.5 … -43.6 | 35.7 | 1.34× | 152.1 | 1.35× | 98/98 | Pareto; Pareto x86 |
| **VVC** | -47.6% | -48.3% | -45.3% | -53.2 … -41.7 | 27.9 | 1.05× | 118.9 | 1.05× | 98/98 |  |
| **VVC Slow** | -47.1% | -47.8% | -45.1% | -52.7 … -40.5 | 24.3 | 0.91× | 92.7 | 0.82× | 98/98 |  |
| **AV1** | -46.0% | -49.8% | -42.8% | -50.0 … -39.9 | 44.1 | 1.65× | 172.7 | 1.53× | 98/98 | Pareto; Pareto x86 |
| **AV1 Slow** | -46.0% | -49.2% | -43.7% | -49.6 … -39.6 | 28.7 | 1.08× | 112.2 | 1.00× | 98/98 |  |
| SVT-AV1 M8 | -45.0% | -48.4% | -37.9% | -51.0 … -38.9 | 14.3 | 0.53× | 80.8 | 0.72× | 98/98 | 2 rate-invalid pts |
| **AV1 Fast** | -44.0% | -47.3% | -40.5% | -48.1 … -37.7 | 64.4 | 2.41× | 265.6 | 2.36× | 98/98 | Pareto; Pareto x86 |
| **VP9 Slow** | -43.0% | -49.6% | -35.5% | -46.6 … -36.9 | 36.3 | 1.36× | 145.2 | 1.29× | 98/98 |  |
| **VP9** | -42.5% | -49.3% | -35.3% | -45.8 … -36.8 | 42.9 | 1.61× | 168.8 | 1.50× | 98/98 |  |
| **HEVC Slow** | -41.8% | -42.2% | -39.3% | -48.0 … -35.9 | 30.1 | 1.13× | 117.1 | 1.04× | 98/98 |  |
| **AV2 Fast** | -41.5% | -43.6% | -41.9% | -45.5 … -35.5 | 47.8 | 1.79× | 204.8 | 1.82× | 98/98 |  |
| **HEVC** | -40.7% | -41.6% | -38.4% | -46.7 … -34.7 | 48.7 | 1.83× | 195.6 | 1.73× | 98/98 |  |
| x265 medium | -40.7% | -40.5% | -35.8% | -44.2 … -35.4 | 8.0 | 0.30× | 38.0 | 0.34× | 98/98 | 1 rate-invalid pts |
| SVT-AV1 M10 | -40.2% | -43.6% | -33.8% | -45.8 … -33.7 | 39.3 | 1.47× | 228.9 | 2.03× | 98/98 | 2 rate-invalid pts |
| **AV1 Faster** | -39.1% | -40.7% | -38.1% | -44.0 … -31.5 | 78.2 | 2.93× | 320.3 | 2.84× | 98/98 | Pareto; Pareto x86 |
| **VVC Fast** | -39.1% | -37.8% | -39.5% | -44.9 … -30.9 | 53.7 | 2.01× | 212.9 | 1.89× | 98/98 |  |
| **VP9 Fast** | -38.7% | -44.6% | -31.5% | -41.9 … -32.6 | 53.9 | 2.02× | 216.2 | 1.92× | 98/98 |  |
| **HEVC Fast** | -36.1% | -36.4% | -32.5% | -40.9 … -28.8 | 75.8 | 2.84× | 303.8 | 2.69× | 98/98 |  |
| x265 superfast | -36.0% | -35.9% | -32.2% | -41.4 … -29.7 | 12.1 | 0.45× | 57.9 | 0.51× | 98/98 |  |
| **AV2 Faster** | -34.2% | -34.2% | -34.8% | -40.7 … -26.2 | n/a | n/a | n/a | n/a | 98/98 |  |
| x265 ultrafast | -33.8% | -33.6% | -29.3% | -40.2 … -26.4 | 17.1 | 0.64× | 85.1 | 0.75× | 98/98 |  |
| **AV1 Veryfast** | -33.7% | -34.8% | -30.2% | -38.4 … -26.3 | 87.7 | 3.29× | 410.7 | 3.64× | 98/98 | Pareto; Pareto x86 |
| SVT-AV1 M12 | -30.6% | -31.3% | -27.9% | -36.4 … -22.8 | 70.9 | 2.67× | 408.7 | 3.62× | 98/98 | 2 rate-invalid pts |
| **HEVC Faster** | -28.7% | -26.5% | -25.6% | -33.3 … -20.1 | 98.9 | 3.71× | 399.6 | 3.54× | 98/98 | Pareto |
| SVT-AV1 M13 | -25.8% | -26.7% | -23.5% | -31.7 … -17.3 | 79.2 | 2.96× | 445.4 | 3.95× | 98/98 | Pareto x86; 2 rate-invalid pts |
| **VP9 Faster** | -25.5% | -25.7% | -25.2% | -29.6 … -16.7 | 90.4 | 3.39× | 355.5 | 3.15× | 98/98 |  |
| libaom rt 8 | -25.4% | -26.3% | -17.8% | -31.3 … -20.6 | 17.4 | 0.65× | 68.8 | 0.61× | 98/98 | 33 rate-invalid pts |
| libaom rt 10 | -23.6% | -25.9% | -16.3% | -28.0 … -19.0 | 22.3 | 0.83× | 90.5 | 0.80× | 98/98 | 29 rate-invalid pts |
| **VP9 Veryfast** | -3.7% | -0.3% | -10.7% | -13.5 … +7.0 | 102.7 | 3.85× | 358.2 | 3.18× | 98/98 | Pareto |
| libvpx VP9 rt 7 | -0.6% | -0.8% | +4.3% | -7.6 … +2.2 | 30.0 | 1.12× | 122.7 | 1.09× | 98/98 | 52 rate-invalid pts |
| x264 medium, metric-tuned (--tune psnr) | +0.0% | +0.0% | +0.0% | +0.0 … +0.0 | 26.7 | 1.00× | 112.8 | 1.00× | 98/98 | 16 rate-invalid pts; fps of the default-tuned run; re-timing pending |
| libvpx VP9 rt 9 | +0.8% | +2.1% | +6.1% | -5.7 … +5.4 | 47.8 | 1.78× | 204.4 | 1.81× | 98/98 | 52 rate-invalid pts |
| **H.264 Slow** | +6.0% | -0.0% | +8.5% | -3.1 … +15.5 | 46.4 | 1.74× | 138.1 | 1.23× | 98/98 |  |
| **H.264** | +7.8% | +2.1% | +10.3% | -1.4 … +17.7 | 75.5 | 2.83× | 237.6 | 2.11× | 98/98 |  |
| x264 medium | +13.4% | +7.3% | +27.7% | +9.3 … +17.0 | 26.7 | 1.00× | 112.8 | 1.00× | 98/98 | 15 rate-invalid pts |
| **H.264 Fast** | +20.1% | +14.6% | +17.6% | +12.6 … +30.1 | 118.8 | 4.46× | 389.6 | 3.45× | 98/98 | Pareto |
| **H.264 Faster** | +29.0% | +20.9% | +30.8% | +21.3 … +42.2 | 142.9 | 5.36× | 454.8 | 4.03× | 98/98 | Pareto; Pareto x86 |
| **H.264 Veryfast** | +35.5% | +27.8% | +39.8% | +26.9 … +47.2 | 164.0 | 6.15× | 542.7 | 4.81× | 98/98 | Pareto; Pareto x86 |
| x264 veryfast | +36.3% | +26.7% | +50.7% | +28.9 … +44.9 | 85.4 | 3.18× | 363.3 | 3.22× | 98/98 |  |
| x264 ultrafast | +76.3% | +79.9% | +59.3% | +70.0 … +90.9 | 190.5 | 7.11× | 1017.0 | 9.02× | 98/98 | Pareto; Pareto x86 |
| openh264 | +85.6% | +78.7% | +108.3% | +72.3 … +99.1 | 111.5 | 4.17× | 524.7 | 4.65× | 98/98 | 124 rate-invalid pts |

Low rungs (40 / 75 kbps, every encoder) on: vc1k_android_indoor_fastmotion_darklight_720x1280_30_3683766447, vc1k_android_outdoor_fastmotion_mediumlight_720x1280_30_3685120542, vc1k_android_outdoor_mediummotion_darklight_720x1280_30_3685195149, vc1k_android_outdoor_mediummotion_darklight_720x1280_30_3685120604, vc1k_ios_indoor_mediummotion_goodlight_1280x720_30_3685486349, vc1k_android_indoor_mediummotion_lowlight_720x1280_30_3688853878, vc1k_ios_outdoor_mediummotion_lowlight_720x1280_30_3685586878, vc1k_android_outdoor_mediummotion_lowlight_720x1280_30_3684302390, vc1k_android_indoor_slowmotion_darklight_1280x720_30_3688244638, vc1k_android_indoor_slowmotion_darklight_1280x720_30_3689905294, vc1k_android_outdoor_slowmotion_darklight_1280x720_30_3689905293, vc1k_ios_indoor_slowmotion_goodlight_1280x720_30_3687390482, vc1k_ios_indoor_slowmotion_goodlight_720x1280_30_3683837796, vc1k_ios_indoor_slowmotion_lowlight_720x1280_30_3685486350, vc1k_android_indoor_slowmotion_lowlight_720x1280_30_3684329765, vc1k_android_indoor_slowmotion_lowlight_720x1280_30_3683570068, vc1k_android_indoor_slowmotion_lowlight_1280x720_30_3689905288, vc1k_android_outdoor_slowmotion_lowlight_1280x720_30_3685800581, vc1k_ios_outdoor_slowmotion_mediumlight_720x1280_30_3683837800. Clips left out for every encoder: 2; chained (point, clip) pairs: 0.

## Class-weighted and clip-weighted BD-J

The chart's BD-J weights every content class equally (videocall 98 clips); clip-weighted counts every clip equally. Same clips and rungs; the clip-weighted mean is over the directly compared clips (no chained rows).

| Point | BD-J class-weighted | BD-J clip-weighted |
|---|---:|---:|
| x264 medium | +13.4% | +13.4% |
| H.264 Slow | +6.0% | +6.0% |
| H.264 | +7.8% | +7.8% |
| H.264 Fast | +20.1% | +20.1% |
| H.264 Faster | +29.0% | +29.0% |
| H.264 Veryfast | +35.5% | +35.5% |
| HEVC Slow | -41.8% | -41.8% |
| HEVC | -40.7% | -40.7% |
| HEVC Fast | -36.1% | -36.1% |
| HEVC Faster | -28.7% | -28.7% |
| AV1 Slow | -46.0% | -46.0% |
| AV1 | -46.0% | -46.0% |
| AV1 Fast | -44.0% | -44.0% |
| AV1 Faster | -39.1% | -39.1% |
| AV1 Veryfast | -33.7% | -33.7% |
| VP9 Slow | -43.0% | -43.0% |
| VP9 | -42.5% | -42.5% |
| VP9 Fast | -38.7% | -38.7% |
| VP9 Faster | -25.5% | -25.5% |
| VP9 Veryfast | -3.7% | -3.7% |
| AV2 Slow | -50.9% | -50.9% |
| AV2 | -49.6% | -49.6% |
| AV2 Fast | -41.5% | -41.5% |
| AV2 Faster | -34.2% | -34.2% |
| VVC Slow | -47.1% | -47.1% |
| VVC | -47.6% | -47.6% |
| VVC Fast | -39.1% | -39.1% |
| openh264 | +85.6% | +85.6% |
| x264 ultrafast | +76.3% | +76.3% |
| x264 veryfast | +36.3% | +36.3% |
| x265 ultrafast | -33.8% | -33.8% |
| x265 superfast | -36.0% | -36.0% |
| x265 medium | -40.7% | -40.7% |
| SVT-AV1 M8 | -45.0% | -45.0% |
| SVT-AV1 M10 | -40.2% | -40.2% |
| SVT-AV1 M12 | -30.6% | -30.6% |
| SVT-AV1 M13 | -25.8% | -25.8% |
| libvpx VP9 rt 7 | -0.6% | -0.6% |
| libvpx VP9 rt 9 | +0.8% | +0.8% |
| libaom rt 8 | -25.4% | -25.4% |
| libaom rt 10 | -23.6% | -23.6% |

## Against x264 medium (default tuning)

The same points with x264 medium (default tuning) as the zero line instead of the chart's own: direct BD-rate on the chart's clips and rungs (a clip without a direct overlap is left out of that row).

| Encoder | BD-J | BD-PSNR-YUV | BD-VMAF v1 | BD-MS-SSIM | clips |
|---|---:|---:|---:|---:|---:|
| **AV2 Slow** | -61.0% | -63.8% | -65.3% | -53.8% | 98/98 |
| **AV2** | -59.9% | -62.9% | -64.6% | -52.2% | 98/98 |
| **VVC** | -58.1% | -58.2% | -62.4% | -53.7% | 98/98 |
| **VVC Slow** | -57.8% | -57.8% | -62.4% | -53.2% | 98/98 |
| **AV1** | -56.6% | -59.6% | -60.0% | -50.1% | 98/98 |
| **AV1 Slow** | -56.5% | -59.0% | -60.8% | -49.6% | 98/98 |
| SVT-AV1 M8 | -55.9% | -58.2% | -56.3% | -53.4% | 98/98 |
| **AV1 Fast** | -54.9% | -57.4% | -58.3% | -48.9% | 98/98 |
| **VP9 Slow** | -54.2% | -59.1% | -54.6% | -48.8% | 98/98 |
| **VP9** | -53.7% | -58.9% | -54.4% | -47.9% | 98/98 |
| **HEVC Slow** | -53.0% | -52.6% | -57.6% | -48.7% | 98/98 |
| **HEVC** | -52.1% | -52.0% | -56.9% | -47.2% | 98/98 |
| **AV2 Fast** | -52.0% | -52.8% | -60.0% | -43.2% | 98/98 |
| SVT-AV1 M10 | -51.7% | -53.9% | -53.1% | -48.1% | 98/98 |
| x265 medium | -51.6% | -50.3% | -54.4% | -50.1% | 98/98 |
| **VP9 Fast** | -50.5% | -55.0% | -51.7% | -44.8% | 98/98 |
| **VVC Fast** | -50.4% | -48.2% | -57.9% | -45.0% | 98/98 |
| **AV1 Faster** | -50.3% | -50.8% | -56.7% | -43.3% | 98/98 |
| **HEVC Fast** | -47.9% | -47.0% | -52.5% | -44.2% | 98/98 |
| x265 superfast | -47.5% | -46.0% | -51.6% | -44.9% | 98/98 |
| x265 ultrafast | -45.5% | -43.7% | -49.4% | -43.4% | 98/98 |
| **AV2 Faster** | -45.5% | -43.5% | -54.8% | -38.0% | 98/98 |
| **AV1 Veryfast** | -45.3% | -44.5% | -50.7% | -40.9% | 98/98 |
| SVT-AV1 M12 | -42.9% | -42.3% | -48.7% | -37.8% | 98/98 |
| **HEVC Faster** | -40.5% | -36.3% | -46.4% | -38.9% | 98/98 |
| SVT-AV1 M13 | -38.6% | -37.6% | -45.3% | -32.8% | 98/98 |
| **VP9 Faster** | -37.8% | -36.1% | -46.9% | -30.4% | 98/98 |
| libaom rt 8 | -37.4% | -35.6% | -40.0% | -36.7% | 98/98 |
| libaom rt 10 | -36.1% | -35.8% | -39.2% | -33.3% | 98/98 |
| **VP9 Veryfast** | -15.6% | -8.9% | -34.4% | -3.6% | 98/98 |
| libvpx VP9 rt 7 | -13.6% | -10.0% | -20.8% | -10.1% | 98/98 |
| libvpx VP9 rt 9 | -13.0% | -7.9% | -20.2% | -10.9% | 98/98 |
| x264 medium, metric-tuned (--tune psnr) | -10.6% | -6.5% | -20.8% | -4.3% | 98/98 |
| **H.264 Slow** | -5.5% | -7.5% | -14.6% | +5.5% | 98/98 |
| **H.264** | -3.9% | -5.4% | -13.3% | +6.9% | 98/98 |
| **H.264 Fast** | +8.1% | +7.7% | -7.6% | +24.3% | 98/98 |
| **H.264 Faster** | +16.4% | +14.5% | +2.9% | +31.8% | 98/98 |
| x264 veryfast | +20.9% | +19.0% | +18.1% | +25.7% | 98/98 |
| **H.264 Veryfast** | +22.8% | +22.1% | +10.2% | +36.0% | 98/98 |
| x264 ultrafast | +60.9% | +73.1% | +25.7% | +83.8% | 98/98 |
| openh264 | +62.4% | +63.8% | +62.5% | +61.1% | 98/98 |

## Excluded clips

Left out for every encoder, so that all points are averaged over the same clips: on these, some encoders' curves have no reliable overlap with x264 medium, metric-tuned (--tune psnr)'s (even with its extra rungs, which the 50% source cap limits).

- **vc1k_android_indoor_slowmotion_darklight_1280x720_30_3688244638** (videocall): no reliable overlap for VP9 Veryfast, AV2 Fast, AV2 Faster.
- **vc1k_android_indoor_slowmotion_darklight_1280x720_30_3689905294** (videocall): no reliable overlap for AV2 Fast.

Direct BD-J vs x264 medium, metric-tuned (--tune psnr) on them, where it exists:

| Encoder | vc1k_android_indoor_slowmotion_darklight_1280x720_30_3688244638 | vc1k_android_indoor_slowmotion_darklight_1280x720_30_3689905294 |
|---|---:|---:|
| AV2 Slow | -22.2% | -53.1% |
| AV2 | -19.0% | -51.5% |
| VVC | -44.4% | -54.3% |
| VVC Slow | -44.5% | -55.4% |
| AV1 | -34.0% | -57.6% |
| AV1 Slow | -46.1% | -58.3% |
| SVT-AV1 M8 | -40.3% | -53.5% |
| AV1 Fast | -25.5% | -58.0% |
| VP9 Slow | -39.9% | -60.4% |
| VP9 | -24.4% | -57.9% |
| HEVC Slow | -50.4% | -56.4% |
| AV2 Fast | n/a | n/a |
| HEVC | -51.3% | -55.5% |
| x265 medium | -58.4% | -48.6% |
| SVT-AV1 M10 | -6.4% | -47.0% |
| AV1 Faster | -30.9% | -54.3% |
| VVC Fast | -5.8% | -47.5% |
| VP9 Fast | -30.8% | -54.8% |
| HEVC Fast | -38.6% | -52.5% |
| x265 superfast | -57.7% | -45.8% |
| AV2 Faster | n/a | +38.8% |
| x265 ultrafast | -56.5% | -44.2% |
| AV1 Veryfast | -40.0% | -48.0% |
| SVT-AV1 M12 | -33.1% | -38.5% |
| HEVC Faster | -39.6% | -49.1% |
| SVT-AV1 M13 | -43.4% | -32.2% |
| VP9 Faster | -40.4% | -56.3% |
| libaom rt 8 | -42.8% | -52.6% |
| libaom rt 10 | -41.0% | -49.2% |
| VP9 Veryfast | n/a | -22.5% |
| libvpx VP9 rt 7 | -32.0% | -29.8% |
| libvpx VP9 rt 9 | -12.3% | -18.8% |
| H.264 Slow | -16.5% | -26.8% |
| H.264 | -16.8% | -25.8% |
| x264 medium | +23.0% | +4.5% |
| H.264 Fast | -8.3% | -31.6% |
| H.264 Faster | +2.9% | -15.7% |
| H.264 Veryfast | +8.2% | -7.1% |
| x264 veryfast | -1.2% | +1.2% |
| x264 ultrafast | +9.2% | -10.1% |
| openh264 | -12.1% | +17.5% |

## Selected pairs

Direct BD-rate of our encoders against the reference encoders and against each other, on the same points (no anchor in between; ours vs ours drops the rungs either arm overshot, as on the board).

| nanocodec | vs | BD-J | BD-PSNR-YUV | BD-VMAF v1 | per-clip IQR (BD-J) | clips |
|---|---|---:|---:|---:|---|---:|
| H.264 | openh264 | -39.6% | -40.0% | -45.9% | -44.2 … -34.9 | 99/100 |
| H.264 | x264 veryfast | -22.6% | -23.0% | -27.7% | -27.9 … -16.6 | 100/100 |
| H.264 | x264 medium | -4.5% | -5.8% | -14.0% | -13.4 … +6.2 | 100/100 |
| H.264 Fast | x264 veryfast | -13.8% | -12.8% | -23.3% | -19.5 … -5.5 | 100/100 |
| H.264 Fast | openh264 | -31.1% | -30.7% | -42.5% | -37.2 … -26.1 | 99/100 |
| H.264 Fast | H.264 | +13.0% | +15.0% | +6.7% | +8.2 … +16.2 | 100/100 |
| H.264 Faster | x264 ultrafast | -29.8% | -38.3% | -20.4% | -35.0 … -23.5 | 100/100 |
| H.264 Faster | H.264 Fast | +9.6% | +7.6% | +12.3% | +3.9 … +13.6 | 100/100 |
| H.264 Veryfast | x264 ultrafast | -25.4% | -33.6% | -14.6% | -31.6 … -20.1 | 100/100 |
| H.264 Veryfast | H.264 Faster | +7.2% | +8.7% | +7.5% | +4.6 … +9.2 | 100/100 |
| HEVC | x265 medium | -0.5% | -2.9% | -5.2% | -10.2 … +9.9 | 100/100 |
| HEVC Fast | x265 superfast | +0.8% | -0.2% | -0.7% | -13.7 … +11.0 | 100/100 |
| HEVC | SVT-AV1 M12 | -16.9% | -18.2% | -16.3% | -27.6 … -8.8 | 99/100 |
| HEVC Fast | HEVC | +11.8% | +14.0% | +13.2% | +9.0 … +14.1 | 100/100 |
| AV1 | openh264 | -70.8% | -72.3% | -72.4% | -74.9 … -68.1 | 82/100 |
| AV1 Fast | openh264 | -70.0% | -71.4% | -71.2% | -73.8 … -67.4 | 90/100 |
| AV1 | SVT-AV1 M8 | +2.3% | +1.8% | -7.6% | -9.2 … +10.1 | 99/100 |
| AV1 | SVT-AV1 M12 | -27.1% | -33.8% | -24.1% | -33.9 … -22.9 | 99/100 |
| AV1 Fast | SVT-AV1 M12 | -23.8% | -29.8% | -20.5% | -28.8 … -20.0 | 99/100 |
| AV1 | libaom rt 8 | -27.2% | -29.7% | -33.0% | -34.8 … -23.7 | 100/100 |
| AV1 Fast | AV1 | +5.2% | +6.7% | +5.5% | +2.5 … +7.6 | 100/100 |
| AV1 Faster | SVT-AV1 M12 | -14.2% | -16.2% | -17.5% | -23.3 … -8.4 | 99/100 |
| AV1 Faster | AV1 Fast | +13.8% | +20.6% | +3.9% | +7.9 … +18.9 | 100/100 |
| AV1 Veryfast | SVT-AV1 M13 | -13.1% | -13.4% | -11.5% | -23.7 … -4.7 | 99/100 |
| AV1 Veryfast | AV1 Faster | +13.3% | +17.9% | +16.2% | +6.8 … +18.6 | 100/100 |
| HEVC Faster | SVT-AV1 M13 | +0.1% | +7.5% | -0.4% | -12.1 … +7.8 | 100/100 |
| HEVC Faster | HEVC Fast | +19.0% | +26.8% | +15.8% | +14.5 … +23.9 | 100/100 |
| VP9 | libvpx VP9 rt 7 | -43.8% | -49.7% | -39.1% | -48.4 … -39.1 | 100/100 |
| VP9 Fast | libvpx VP9 rt 9 | -42.7% | -49.1% | -38.2% | -46.8 … -37.0 | 100/100 |
| VP9 Fast | VP9 | +9.0% | +11.9% | +7.1% | +6.1 … +11.4 | 100/100 |
| VP9 Faster | libvpx VP9 rt 9 | -28.0% | -28.6% | -31.7% | -35.5 … -19.6 | 100/100 |
| VP9 Faster | VP9 Fast | +36.4% | +56.8% | +12.7% | +24.4 … +45.2 | 99/100 |
| VP9 Veryfast | libvpx VP9 rt 9 | -0.6% | +3.4% | -14.2% | -16.0 … +13.7 | 98/100 |
| VP9 Veryfast | VP9 Faster | +59.1% | +75.1% | +35.3% | +32.4 … +75.9 | 91/100 |
| AV2 | SVT-AV1 M8 | -8.7% | -8.6% | -20.4% | -15.7 … -0.9 | 99/100 |
| AV2 | AV1 | -9.2% | -10.6% | -12.3% | -11.7 … -6.0 | 99/100 |
| AV2 Fast | AV2 | +25.8% | +37.9% | +15.7% | +15.6 … +28.0 | 92/100 |
| AV2 Faster | SVT-AV1 M12 | -2.1% | +2.9% | -14.3% | -20.7 … +5.4 | 99/100 |
| AV2 Faster | AV2 Fast | +21.7% | +30.9% | +15.9% | +7.0 … +29.2 | 98/100 |
| VVC | x265 medium | -14.2% | -16.2% | -17.9% | -21.7 … -5.8 | 100/100 |
| VVC | HEVC | -14.1% | -13.9% | -13.6% | -18.3 … -11.5 | 100/100 |
| VVC Fast | VVC | +25.7% | +32.2% | +14.1% | +19.1 … +28.0 | 100/100 |

## Method

- **Anchor:** x264 0.165 `--preset medium --tune zerolatency --bframes 0
  --rc-lookahead 0 --no-scenecut --threads 1`, ABR with a 1 s VBV at each target.
  BD 0 % and speed 1× by definition.
- **Points:** every encoder in its own real-time rate control at the same targets:
  ours in CBR (`--bitrate`, 1 s buffer; build 730e4e16 (H.264 Fast, H.264 Faster, H.264 Veryfast, VP9 Faster, VP9 Veryfast: 478e8249; HEVC, VP9, HEVC Slow, AV1 Slow, VVC Slow: 77e93089; H.264, HEVC Fast, AV1, AV1 Fast, VP9 Fast, AV2, AV2 Fast, VVC, VVC Fast, AV1 Faster, AV1 Veryfast, HEVC Faster: b33ba3bb; H.264 Slow, VP9 Slow, AV2 Slow: bad14976; AV2 Faster: d7a605aa (the encoder of variance-integration 228579fd; AV2 Faster, added after release 0.3.0)); H.264 Fast, H.264 Faster, H.264 Veryfast, VP9 Faster, VP9 Veryfast, AV1 Slow, HEVC, HEVC Slow, VP9, VVC Slow, AV2 Slow, H.264 Slow, VP9 Slow timed on b33ba3bb (same streams), its presets), openh264
  realtime (medium complexity, CAVLC), SVT-AV1 v4.3.0 `--rtc --rc 2` (CBR, 1 s buffer),
  x264 / x265 4.2 as the anchor (zero latency, no B-frames, one thread / no pools),
  libvpx v1.16.0 VP9 and libaom v3.15.3 AV1 in realtime CBR (`--rt --end-usage=cbr
  --lag-in-frames=0 --threads=1`, `--cpu-used` as named, 1 s buffer, frame dropping off).
  A point is counted as rate-invalid (it stays on its curve) when its 1 s leaky bucket,
  drained at the target, peaks above 1.5x the buffer, or its average rate exceeds the
  target by more than 10% plus the buffer's share of the window (+30% at 150 frames);
  ours are judged without the first key frame's outstanding loan (up to about 1.4
  buffers, repaid over the following seconds), the references with a strict 1 s VBV.
  The BD axis uses every bit. No encoder here drops frames; ours do not code input
  frames that would not change the picture (holds: no bits, scored as the repeated
  picture), the references code every frame.
- **Ladder and clips:** 150 / 300 / 600 / 1200 kbps at 720p30, scaled by pixel rate and
  capped at half the source bitrate; 100 natural VAL clips in 1 content
  classes, 150 frames, one key frame. Metrics are scored on our encoder's
  reconstruction (the references' on their standard-decoded output); the build passed
  the landing conformance check (short streams of every shipped preset decoded by two
  standard decoders and ours, bit-exact with the reconstruction); the chart streams
  themselves are not each decoded.
- **Quality axis:** BD-rate on the achieved-rate curves (PCHIP, reliable-overlap rule).
  BD-J = (CB(Q_full) + CB(Q_low)) / 2, Q = mean BD-rate over PSNR-YUV, VMAF v1 and MS-SSIM,
  CB = mean over content classes of the class means, Q_low = the lower-rate half of
  the overlap (the J_real quality composite, eval/nceval/jreal.py). BD-PSNR-YUV and BD-VMAF v1 are the
  same with PSNR-YUV or VMAF v1 alone. The bars are the interquartile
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
- **x86 speed (`bd-vs-speed-vc1k_2026-11-18-vs-x264-medium-psnr-x86.svg`, `.csv`):** the same streams (same quantizers and
  binaries' x86 builds) on a Ryzen 9 5950X, a shared machine, so each run is pinned
  to one logical CPU (one per physical core) and every point is paired with an x264
  medium run on the same CPU in interleaved rounds (machine load slows both); the
  minimum of 5 rounds per clip, after a warm-up.
  Refresh of 2026-11-11: only our points were re-timed (the reference encoders' timings
  are from the earlier session). The PC ran about 9% faster that night (paired x264 medium
  73 vs 67.6 fps), so each of our per-clip times is scaled by the reference session's x264
  medium time over its paired x264 medium time; speed ratios are unchanged and the raw
  times are kept in `bd-vs-speed-timing-x86.json` (`raw_ms_per_frame`).
- **Caveats:** our VVC and AV2 are young (rate control and quality work are
  ongoing); the main speed axis is single-core on one ARM core (x86 ratios differ,
  mostly in SIMD coverage); fixed-QP timing switches x264/x265 adaptive quantisation off
  (cheaper than their CBR mode by a few percent); the quality axis is 11 short clips,
  so differences of a few percent are within the per-clip spread, and these VAL clips
  were also used to rank our candidate changes (see heldout-chart-*.md for 71 other
  clips); the reference encoders' real-time modes are tuned for latency, not for these
  metrics, and their other modes (threads, lookahead, B-frames) may do better.
- **Metric-tuned references:** x264 and x265 default to psychovisual optimisations
  (psy-rd, psy-rdoq, adaptive quantisation) tuned for how the picture looks, which
  PSNR, VMAF and MS-SSIM cannot judge, and no subjective test was run here. So each of
  them is also shown at the metric-oriented tuning its own documentation provides,
  choosing the one that scores best for it on our composite; our encoders are tuned
  to that composite. x264 0.165 `--tune zerolatency,psnr` (`--aq-mode 0 --no-psy`) and
  `--tune zerolatency,ssim` (`--aq-mode 2 --no-psy`); x265 4.2 `--tune psnr`
  (`--aq-strength 0 --psy-rd 0 --psy-rdoq 0`) and `--tune ssim` (`--aq-mode 2
  --psy-rd 0 --psy-rdoq 0`), with `--bframes 0 --rc-lookahead 0 --no-scenecut
  --no-cutree --frame-threads 1` restoring x265's zero-latency settings (it applies
  one `--tune`; checked: the same encoder settings as zerolatency with those psy and AQ
  values set by hand, decoded pictures identical); every other setting as above. Only
  x264 and x265 run at visually tuned defaults on this chart: SVT-AV1 `--rtc` already
  runs its PSNR tune (it offers no other in low delay), libaom and libvpx default to
  `--tune psnr` with AQ off, and openh264 and NVENC run with adaptive quantisation off. They are scored on the chart's clip set and rungs and never change
  it. The libaom and libvpx `--tune ssim` and openh264 adaptive-quantisation variants
  are measured the same way. A variant is plotted only where it is distinguishably
  better for its encoder than the charted setting: its direct paired BD-J against that
  setting, on the same clips and rungs, is negative and the 95% bootstrap interval
  (clips resampled within content class) excludes zero; with two tunes, the larger
  gain. No variant is distinguishably better than its charted setting. The others stay in the table with their intervals
  (openh264's adaptive quantisation produced byte-identical streams in our harness).
  This direct comparison and the BD-J columns (each setting against the x264 anchor)
  can differ by a few tenths; small disagreements between them are within the
  per-clip noise. Each plotted variant is
  drawn in its default twin's shape, lightly filled, joined to it by a dashed line;
  every variant is in the "Metric-tuned references" table, and every point against
  the better-scoring x264 medium tune is in the table after it. Until they are
  timed themselves they take their default twin's fps (noted in the table).
