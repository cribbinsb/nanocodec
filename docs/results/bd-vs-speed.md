# Bitrate vs encode speed

<sub>Updated 2026-11-11, build 730e4e16 (AV1 Fast, VP9 Fast, AV2, AV2 Fast: 0c9c1d94; AV1 Faster: 2317eb5d (stream-identical to f56b06d5); AV1: 730e4e16 + 843a2d4a; H.264, H.264 Fast, H.264 Faster: d316e2d6 (stream-identical to landed 14fc126b))</sub>

![bitrate vs speed](bd-vs-speed.svg)

The same on x86 (one Ryzen 9 5950X core):

![bitrate vs x86 speed](bd-vs-speed-x86.svg)

| Encoder | BD-J | BD-PSNR-YUV | BD-VMAF v1 | per-clip IQR (BD-J) | fps (Jetson, 1 core) | speed vs x264 medium | fps (x86, 1 core) | x86 speed vs x264 medium | clips | notes |
|---|---:|---:|---:|---|---:|---:|---:|---:|---:|---|
| **VVC** | -54.4% | -53.9% | -59.4% | -60.2 … -47.0 | 25.2 | 0.94× | 56.3 | 0.83× | 11/11 | Pareto; Pareto x86 |
| **AV1** | -52.3% | -55.5% | -56.0% | -55.1 … -44.5 | 37.5 | 1.40× | 81.1 | 1.20× | 11/11 | Pareto; Pareto x86 |
| **AV2** | -52.2% | -54.4% | -55.1% | -55.8 … -45.1 | 29.2 | 1.09× | 67.3 | 1.00× | 11/11 |  |
| **HEVC** | -49.3% | -49.0% | -54.7% | -54.9 … -42.2 | 47.7 | 1.78× | 102.4 | 1.52× | 11/11 | Pareto; Pareto x86 |
| **VVC Fast** | -47.5% | -45.8% | -53.2% | -53.3 … -40.5 | 44.6 | 1.67× | 99.5 | 1.47× | 11/11 |  |
| **AV2 Fast** | -46.3% | -48.6% | -50.0% | -52.2 … -38.0 | 41.1 | 1.54× | 81.6 | 1.21× | 11/11 |  |
| **VP9** | -46.3% | -48.8% | -49.3% | -50.7 … -38.9 | 33.0 | 1.23× | 70.3 | 1.04× | 11/11 |  |
| SVT-AV1 M8 | -45.8% | -49.4% | -44.5% | -48.7 … -40.4 | 14.3 | 0.53× | 45.2 | 0.62× | 11/11 | 2 rate-invalid pts |
| **AV1 Fast** | -45.5% | -45.9% | -51.6% | -50.5 … -35.2 | 58.7 | 2.19× | 113.9 | 1.68× | 11/11 | Pareto; Pareto x86 |
| **HEVC Fast** | -44.3% | -43.3% | -50.5% | -49.1 … -37.4 | 70.3 | 2.63× | 142.7 | 2.11× | 11/11 | Pareto; Pareto x86 |
| **VP9 Fast** | -43.0% | -44.8% | -47.0% | -47.1 … -34.9 | 45.6 | 1.70× | 107.1 | 1.58× | 11/11 |  |
| SVT-AV1 M10 | -42.0% | -43.9% | -43.0% | -44.0 … -35.1 | 39.3 | 1.47× | 106.6 | 1.58× | 11/11 | 2 rate-invalid pts |
| **AV1 Faster** | -41.8% | -39.7% | -46.6% | -49.0 … -34.4 | 72.7 | 2.73× | 156.4 | 2.31× | 11/11 | Pareto; Pareto x86 |
| x265 medium | -40.6% | -40.2% | -43.2% | -43.3 … -33.1 | 8.0 | 0.30× | 25.6 | 0.37× | 11/11 |  |
| x265 superfast | -38.8% | -38.1% | -43.8% | -44.9 … -29.4 | 12.1 | 0.45× | 38.8 | 0.54× | 11/11 |  |
| SVT-AV1 M12 | -35.7% | -35.7% | -39.8% | -43.3 … -25.5 | 70.9 | 2.67× | 154.1 | 2.37× | 11/11 | 2 rate-invalid pts |
| x265 ultrafast | -35.5% | -33.8% | -41.2% | -42.4 … -25.1 | 17.1 | 0.64× | 53.5 | 0.78× | 11/11 |  |
| SVT-AV1 M13 | -34.0% | -33.7% | -38.8% | -42.6 … -23.6 | 79.2 | 2.96× | 170.6 | 2.57× | 11/11 | Pareto; Pareto x86; 1 rate-invalid pts |
| libaom rt 10 | -30.0% | -29.9% | -32.3% | -31.6 … -23.3 | 22.3 | 0.83× | 49.2 | 0.74× | 11/11 | 8 rate-invalid pts |
| libaom rt 8 | -28.9% | -26.8% | -32.1% | -31.7 … -23.6 | 17.4 | 0.65× | 42.1 | 0.61× | 11/11 | 6 rate-invalid pts |
| **H.264** | -22.2% | -20.9% | -28.2% | -43.2 … -13.6 | 78.9 | 2.96× | 154.6 | 2.29× | 11/11 |  |
| **H.264 Fast** | -18.4% | -16.1% | -25.5% | -41.8 … -7.4 | 109.2 | 4.09× | 218.7 | 3.24× | 11/11 | Pareto; Pareto x86 |
| **H.264 Faster** | -8.4% | -7.3% | -16.3% | -39.6 … +6.8 | 131.2 | 4.91× | 264.2 | 3.91× | 11/11 | Pareto; Pareto x86 |
| libvpx VP9 rt 9 | -5.9% | -1.2% | -11.9% | -10.4 … -0.9 | 47.8 | 1.78× | 113.0 | 1.53× | 11/11 | 16 rate-invalid pts |
| libvpx VP9 rt 7 | -1.7% | +1.6% | -7.7% | -9.1 … +7.9 | 30.0 | 1.12× | 68.1 | 1.06× | 11/11 | 15 rate-invalid pts |
| x264 medium | +0.0% | +0.0% | +0.0% | +0.0 … +0.0 | 26.7 | 1.00× | 67.6 | 1.00× | 11/11 | 4 rate-invalid pts |
| x264 veryfast | +2.1% | +1.8% | -2.2% | -19.3 … +14.3 | 85.4 | 3.18× | 182.3 | 2.70× | 11/11 |  |
| openh264 | +23.8% | +22.2% | +21.8% | -28.2 … +62.2 | 111.5 | 4.17× | 195.4 | 3.23× | 11/11 | 22 rate-invalid pts |
| x264 ultrafast | +38.6% | +53.4% | +8.5% | -1.5 … +62.7 | 190.5 | 7.11× | 525.8 | 7.69× | 11/11 | Pareto; Pareto x86 |

Low rungs (40 / 75 kbps, every encoder) on: static_otw_homes390, static_cam29, static_london_bus, bodycam_airport. Clips left out for every encoder: 0; chained (point, clip) pairs: 0.

## Selected pairs

Direct BD-rate of our encoders against the reference encoders and against each other, on the same points (no anchor in between; ours vs ours drops the rungs either arm overshot, as on the board).

| nanocodec | vs | BD-J | BD-PSNR-YUV | BD-VMAF v1 | per-clip IQR (BD-J) | clips |
|---|---|---:|---:|---:|---|---:|
| H.264 | openh264 | -32.3% | -30.0% | -37.8% | -37.9 … -24.1 | 11/11 |
| H.264 | x264 veryfast | -28.2% | -26.2% | -31.9% | -38.9 … -20.8 | 11/11 |
| H.264 | x264 medium | -22.2% | -20.9% | -28.2% | -43.2 … -13.6 | 11/11 |
| H.264 Fast | x264 veryfast | -24.8% | -22.1% | -29.6% | -36.4 … -15.8 | 11/11 |
| H.264 Fast | openh264 | -27.5% | -24.3% | -34.9% | -32.0 … -18.0 | 11/11 |
| H.264 Fast | H.264 | +5.7% | +6.3% | +4.1% | +2.7 … +7.7 | 11/11 |
| H.264 Faster | x264 ultrafast | -39.6% | -45.4% | -29.4% | -46.6 … -34.2 | 11/11 |
| H.264 Faster | H.264 Fast | +14.1% | +12.0% | +12.3% | +5.3 … +20.3 | 11/11 |
| HEVC | x265 medium | -16.8% | -16.2% | -23.6% | -32.7 … -3.4 | 11/11 |
| HEVC Fast | x265 superfast | -11.4% | -10.1% | -15.3% | -23.4 … +0.3 | 11/11 |
| HEVC | SVT-AV1 M12 | -23.1% | -22.0% | -27.2% | -32.1 … -13.1 | 11/11 |
| HEVC Fast | HEVC | +12.6% | +13.7% | +11.4% | +10.4 … +14.2 | 11/11 |
| AV1 | openh264 | -57.5% | -59.0% | -59.9% | -67.8 … -46.0 | 11/11 |
| AV1 Fast | openh264 | -51.3% | -49.4% | -55.6% | -63.0 … -37.0 | 11/11 |
| AV1 | SVT-AV1 M8 | -11.4% | -9.7% | -22.3% | -18.3 … -5.9 | 11/11 |
| AV1 | SVT-AV1 M12 | -30.4% | -34.2% | -32.6% | -33.4 … -28.4 | 11/11 |
| AV1 Fast | SVT-AV1 M12 | -18.0% | -17.1% | -23.8% | -21.8 … -15.1 | 11/11 |
| AV1 | libaom rt 8 | -31.3% | -33.9% | -36.3% | -37.4 … -25.3 | 11/11 |
| AV1 Fast | AV1 | +17.9% | +26.7% | +12.3% | +12.7 … +20.4 | 11/11 |
| AV1 Faster | SVT-AV1 M12 | -11.4% | -6.0% | -14.3% | -20.3 … -3.4 | 11/11 |
| AV1 Faster | AV1 Fast | +8.9% | +14.6% | +12.9% | +0.7 … +13.1 | 11/11 |
| VP9 | libvpx VP9 rt 7 | -42.8% | -45.7% | -41.8% | -56.3 … -37.2 | 11/11 |
| VP9 Fast | libvpx VP9 rt 9 | -39.0% | -43.4% | -39.5% | -47.3 … -31.7 | 11/11 |
| VP9 Fast | VP9 | +7.9% | +10.0% | +5.2% | +4.5 … +9.8 | 11/11 |
| AV2 | SVT-AV1 M8 | -12.6% | -9.2% | -20.9% | -20.4 … -7.4 | 11/11 |
| AV2 | AV1 | -0.5% | +1.0% | +2.1% | -1.9 … +2.6 | 11/11 |
| AV2 Fast | AV2 | +18.5% | +17.5% | +12.9% | +7.8 … +22.9 | 11/11 |
| VVC | x265 medium | -27.3% | -25.9% | -33.4% | -41.2 … -14.4 | 11/11 |
| VVC | HEVC | -12.3% | -11.7% | -11.6% | -14.6 … -9.5 | 11/11 |
| VVC Fast | VVC | +19.5% | +22.1% | +17.8% | +16.1 … +22.2 | 11/11 |

## Method

- **Anchor:** x264 0.165 `--preset medium --tune zerolatency --bframes 0
  --rc-lookahead 0 --no-scenecut --threads 1`, ABR with a 1 s VBV at each target.
  BD 0 % and speed 1× by definition.
- **Points:** every encoder in its own real-time rate control at the same targets:
  ours in CBR (`--bitrate`, 1 s buffer; build 730e4e16 (AV1 Fast, VP9 Fast, AV2, AV2 Fast: 0c9c1d94; AV1 Faster: 2317eb5d (stream-identical to f56b06d5); AV1: 730e4e16 + 843a2d4a; H.264, H.264 Fast, H.264 Faster: d316e2d6 (stream-identical to landed 14fc126b)), its presets), openh264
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
