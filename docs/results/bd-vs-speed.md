# Bitrate vs encode speed

<sub>Updated 2026-11-12, build 730e4e16 (H.264 Faster, AV1, AV1 Fast, AV1 Faster, H.264 Fastest: 31d1a480; H.264, H.264 Fast, HEVC, HEVC Fast, VP9, VP9 Fast, AV2, AV2 Fast, VVC, VVC Fast, HEVC Faster: 4ff6a3c1)</sub>

![bitrate vs speed](bd-vs-speed.svg)

The same on x86 (one Ryzen 9 5950X core):

![bitrate vs x86 speed](bd-vs-speed-x86.svg)

| Encoder | BD-J | BD-PSNR-YUV | BD-VMAF v1 | per-clip IQR (BD-J) | fps (Jetson, 1 core) | speed vs x264 medium | fps (x86, 1 core) | x86 speed vs x264 medium | clips | notes |
|---|---:|---:|---:|---|---:|---:|---:|---:|---:|---|
| **AV2** | -53.5% | -57.4% | -59.2% | -58.2 … -45.4 | 31.6 | 1.19× | 86.1 | 1.27× | 11/11 | Pareto; Pareto x86 |
| **VVC** | -53.4% | -53.9% | -59.4% | -59.3 … -45.4 | 25.5 | 0.96× | 57.9 | 0.86× | 11/11 |  |
| **AV1** | -50.9% | -55.0% | -54.8% | -53.3 … -43.5 | 40.1 | 1.50× | 99.3 | 1.47× | 11/11 | Pareto; Pareto x86 |
| **HEVC** | -48.8% | -49.5% | -55.2% | -54.7 … -42.0 | 48.4 | 1.81× | 100.1 | 1.48× | 11/11 | Pareto; Pareto x86 |
| **VP9** | -47.9% | -51.3% | -50.5% | -52.4 … -40.2 | 33.8 | 1.27× | 88.6 | 1.31× | 11/11 |  |
| **VVC Fast** | -46.4% | -45.8% | -53.2% | -52.2 … -38.6 | 45.1 | 1.69× | 100.0 | 1.48× | 11/11 |  |
| **AV2 Fast** | -45.6% | -48.7% | -50.1% | -52.1 … -37.3 | 41.4 | 1.55× | 109.6 | 1.62× | 11/11 | Pareto x86 |
| SVT-AV1 M8 | -45.5% | -49.4% | -44.5% | -48.3 … -40.1 | 14.3 | 0.53× | 45.2 | 0.62× | 11/11 | 2 rate-invalid pts |
| **AV1 Fast** | -45.2% | -46.5% | -51.4% | -48.7 … -36.2 | 62.9 | 2.36× | 130.2 | 1.93× | 11/11 | Pareto; Pareto x86 |
| **HEVC Fast** | -43.4% | -43.7% | -50.4% | -49.2 … -36.4 | 73.0 | 2.74× | 152.5 | 2.26× | 11/11 | Pareto; Pareto x86 |
| **VP9 Fast** | -42.5% | -45.2% | -47.5% | -47.3 … -34.6 | 46.9 | 1.76× | 108.8 | 1.61× | 11/11 |  |
| SVT-AV1 M10 | -41.3% | -43.9% | -43.0% | -42.9 … -34.1 | 39.3 | 1.47× | 106.6 | 1.58× | 11/11 | 2 rate-invalid pts |
| x265 medium | -40.7% | -40.2% | -43.2% | -43.3 … -33.2 | 8.0 | 0.30× | 25.6 | 0.37× | 11/11 |  |
| x265 superfast | -38.8% | -38.1% | -43.8% | -45.0 … -29.5 | 12.1 | 0.45× | 38.8 | 0.54× | 11/11 |  |
| **AV1 Faster** | -38.7% | -38.9% | -45.3% | -47.0 … -30.1 | 78.7 | 2.95× | 166.5 | 2.46× | 11/11 | Pareto; Pareto x86 |
| **HEVC Faster** | -36.0% | -34.2% | -41.8% | -44.2 … -28.7 | 89.8 | 3.37× | 155.9 | 2.31× | 11/11 | Pareto |
| x265 ultrafast | -35.6% | -33.8% | -41.2% | -42.6 … -25.0 | 17.1 | 0.64× | 53.5 | 0.78× | 11/11 |  |
| SVT-AV1 M12 | -34.9% | -35.7% | -39.8% | -42.5 … -24.7 | 70.9 | 2.67× | 154.1 | 2.37× | 11/11 | 2 rate-invalid pts |
| SVT-AV1 M13 | -33.2% | -33.7% | -38.8% | -41.8 … -23.2 | 79.2 | 2.96× | 170.6 | 2.57× | 11/11 | Pareto x86; 1 rate-invalid pts |
| libaom rt 10 | -29.8% | -29.9% | -32.3% | -31.3 … -23.1 | 22.3 | 0.83× | 49.2 | 0.74× | 11/11 | 8 rate-invalid pts |
| libaom rt 8 | -28.7% | -26.8% | -32.1% | -31.6 … -23.5 | 17.4 | 0.65× | 42.1 | 0.61× | 11/11 | 6 rate-invalid pts |
| **H.264** | -19.4% | -21.3% | -28.6% | -43.7 … -7.0 | 80.0 | 3.00× | 147.3 | 2.18× | 11/11 |  |
| **H.264 Fast** | -13.9% | -15.7% | -25.1% | -39.7 … -0.1 | 110.6 | 4.15× | 194.3 | 2.88× | 11/11 | Pareto; Pareto x86 |
| libvpx VP9 rt 9 | -5.7% | -1.2% | -11.9% | -10.3 … -0.8 | 47.8 | 1.78× | 113.0 | 1.53× | 11/11 | 16 rate-invalid pts |
| **H.264 Faster** | -4.1% | -6.9% | -15.8% | -36.7 … +13.9 | 132.2 | 4.96× | 242.7 | 3.59× | 11/11 | Pareto; Pareto x86 |
| libvpx VP9 rt 7 | -1.5% | +1.6% | -7.7% | -9.0 … +8.0 | 30.0 | 1.12× | 68.1 | 1.06× | 11/11 | 15 rate-invalid pts |
| **H.264 Fastest** | -0.8% | -3.1% | -12.4% | -34.2 … +17.2 | 147.5 | 5.53× | 276.3 | 4.09× | 11/11 | Pareto; Pareto x86 |
| x264 medium | +0.0% | +0.0% | +0.0% | +0.0 … +0.0 | 26.7 | 1.00× | 67.6 | 1.00× | 11/11 | 4 rate-invalid pts |
| x264 veryfast | +2.3% | +1.8% | -2.2% | -19.2 … +14.7 | 85.4 | 3.18× | 182.3 | 2.70× | 11/11 |  |
| openh264 | +24.6% | +22.2% | +21.8% | -27.9 … +62.5 | 111.5 | 4.17× | 195.4 | 3.23× | 11/11 | 22 rate-invalid pts |
| x264 ultrafast | +38.9% | +53.4% | +8.5% | -1.5 … +63.1 | 190.5 | 7.11× | 525.8 | 7.69× | 11/11 | Pareto; Pareto x86 |

Low rungs (40 / 75 kbps, every encoder) on: static_otw_homes390, static_cam29, static_london_bus, bodycam_airport. Clips left out for every encoder: 0; chained (point, clip) pairs: 0.

## Selected pairs

Direct BD-rate of our encoders against the reference encoders and against each other, on the same points (no anchor in between; ours vs ours drops the rungs either arm overshot, as on the board).

| nanocodec | vs | BD-J | BD-PSNR-YUV | BD-VMAF v1 | per-clip IQR (BD-J) | clips |
|---|---|---:|---:|---:|---|---:|
| H.264 | openh264 | -30.5% | -30.8% | -38.2% | -37.1 … -22.0 | 11/11 |
| H.264 | x264 veryfast | -25.9% | -26.6% | -32.4% | -39.1 … -14.4 | 11/11 |
| H.264 | x264 medium | -19.4% | -21.3% | -28.6% | -43.7 … -7.0 | 11/11 |
| H.264 Fast | x264 veryfast | -21.0% | -21.7% | -29.1% | -33.4 … -9.4 | 11/11 |
| H.264 Fast | openh264 | -23.6% | -24.1% | -34.7% | -30.0 … -13.2 | 11/11 |
| H.264 Fast | H.264 | +8.0% | +7.8% | +5.8% | +6.0 … +9.8 | 11/11 |
| H.264 Faster | x264 ultrafast | -36.5% | -45.0% | -28.7% | -43.7 … -30.6 | 11/11 |
| H.264 Faster | H.264 Fast | +13.3% | +12.0% | +12.4% | +5.3 … +19.4 | 11/11 |
| H.264 Fastest | x264 ultrafast | -33.7% | -42.2% | -25.7% | -42.4 … -27.9 | 11/11 |
| H.264 Fastest | H.264 Faster | +4.8% | +5.3% | +3.8% | +2.8 … +6.0 | 11/11 |
| HEVC | x265 medium | -16.0% | -17.2% | -24.7% | -32.1 … -1.5 | 11/11 |
| HEVC Fast | x265 superfast | -9.7% | -10.6% | -15.3% | -20.6 … +2.6 | 11/11 |
| HEVC | SVT-AV1 M12 | -24.0% | -23.1% | -28.5% | -32.5 … -16.8 | 11/11 |
| HEVC Fast | HEVC | +13.5% | +14.1% | +12.8% | +11.5 … +15.3 | 11/11 |
| AV1 | openh264 | -57.3% | -59.3% | -59.8% | -67.7 … -45.6 | 11/11 |
| AV1 Fast | openh264 | -52.2% | -50.8% | -56.5% | -63.8 … -37.6 | 11/11 |
| AV1 | SVT-AV1 M8 | -9.2% | -9.0% | -19.6% | -14.0 … -4.6 | 11/11 |
| AV1 | SVT-AV1 M12 | -28.9% | -33.2% | -29.3% | -31.4 … -26.6 | 11/11 |
| AV1 Fast | SVT-AV1 M12 | -18.9% | -18.7% | -22.8% | -22.0 … -15.3 | 11/11 |
| AV1 | libaom rt 8 | -29.7% | -33.7% | -34.7% | -35.4 … -25.0 | 11/11 |
| AV1 Fast | AV1 | +14.7% | +23.2% | +9.3% | +10.4 … +18.0 | 11/11 |
| AV1 Faster | SVT-AV1 M12 | -7.4% | -5.3% | -11.5% | -19.1 … +5.4 | 11/11 |
| AV1 Faster | AV1 Fast | +15.5% | +19.0% | +15.7% | +4.9 … +19.0 | 11/11 |
| HEVC Faster | SVT-AV1 M13 | -4.4% | +1.0% | -6.8% | -13.3 … -0.2 | 11/11 |
| HEVC Faster | HEVC Fast | +17.1% | +20.8% | +21.2% | +8.7 … +23.4 | 11/11 |
| VP9 | libvpx VP9 rt 7 | -44.7% | -48.4% | -43.2% | -58.6 … -38.5 | 11/11 |
| VP9 Fast | libvpx VP9 rt 9 | -38.7% | -43.9% | -40.3% | -47.5 … -31.1 | 11/11 |
| VP9 Fast | VP9 | +13.3% | +15.6% | +6.8% | +8.7 … +16.6 | 11/11 |
| AV2 | SVT-AV1 M8 | -15.6% | -14.8% | -29.3% | -26.5 … -8.7 | 11/11 |
| AV2 | AV1 | -6.6% | -5.8% | -10.9% | -12.1 … -3.5 | 11/11 |
| AV2 Fast | AV2 | +25.3% | +26.0% | +26.7% | +16.7 … +28.1 | 11/11 |
| VVC | x265 medium | -25.4% | -25.9% | -33.4% | -39.0 … -13.2 | 11/11 |
| VVC | HEVC | -11.0% | -10.6% | -10.4% | -13.2 … -8.5 | 11/11 |
| VVC Fast | VVC | +19.3% | +22.1% | +17.8% | +15.9 … +22.0 | 11/11 |

## Method

- **Anchor:** x264 0.165 `--preset medium --tune zerolatency --bframes 0
  --rc-lookahead 0 --no-scenecut --threads 1`, ABR with a 1 s VBV at each target.
  BD 0 % and speed 1× by definition.
- **Points:** every encoder in its own real-time rate control at the same targets:
  ours in CBR (`--bitrate`, 1 s buffer; build 730e4e16 (H.264 Faster, AV1, AV1 Fast, AV1 Faster, H.264 Fastest: 31d1a480; H.264, H.264 Fast, HEVC, HEVC Fast, VP9, VP9 Fast, AV2, AV2 Fast, VVC, VVC Fast, HEVC Faster: 4ff6a3c1), its presets), openh264
  realtime (medium complexity, CAVLC), SVT-AV1 v4.3.0 `--rtc --rc 2` (CBR, 1 s buffer),
  x264 / x265 4.2 as the anchor (zero latency, no B-frames, one thread / no pools),
  libvpx v1.16.0 VP9 and libaom v3.15.3 AV1 in realtime CBR (`--rt --end-usage=cbr
  --lag-in-frames=0 --threads=1`, `--cpu-used` as named, 1 s buffer, frame dropping off).
  Points that miss their target (a rate floor: no encoder here drops frames) or break the
  1 s buffer are counted as rate-invalid in the table but stay on their curve.
- **Ladder and clips:** 150 / 300 / 600 / 1200 kbps at 720p30, scaled by pixel rate and
  capped at half the source bitrate; 11 natural VAL clips in 5 content
  classes, 150 frames, one key frame. Metrics are scored on our encoder's
  reconstruction; the build passed the landing conformance check (standard decoders
  and ours bit-exact with the reconstruction on every shipped preset).
- **Quality axis:** BD-rate on the achieved-rate curves (PCHIP, reliable-overlap rule).
  BD-J = (CB(Q_full) + CB(Q_low)) / 2, Q = mean BD-rate over PSNR-YUV, VMAF v1 and MS-SSIM,
  CB = mean over content classes of the class means, Q_low = the lower-rate half of
  the overlap (the J_real quality composite, docs/PROCEDURES.md). BD-PSNR-YUV and BD-VMAF v1 are the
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
- **x86 speed (`bd-vs-speed-x86.svg`, `.csv`):** the same streams (same quantizers and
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
  so differences of a few percent are within the per-clip spread; the reference
  encoders' real-time modes are tuned for latency, not for these metrics.
