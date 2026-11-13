# Spatial scalability (SVC): 720p30 + 360p30

<sub>Updated 2026-11-13, build 6c9538c8, av1-svc at 7baf08f8, av1-svc+L2T3 at 7baf08f8, av1-svc-fast at 7baf08f8; libaom svc_encoder_rtc v3.15.3; paired-timed x86 speed (see the notes)</sub>

![SVC chart](svc-chart.svg)

Two-layer AV1 streams (360p base, operating point 1; 720p, operating point 0) on the main chart's clips, rungs, length and key interval. **Rate is the total stream rate (both layers); quality is J_real of the 720p output**, so BD-J is against single-layer x264 medium at 720p, on the same scale as [the main chart](bd-vs-speed.md). The single-layer AV1 Default line shows what the base layer costs at 720p.

| Encoder | BD-J op 0 | BD-PSNR-YUV | BD-VMAF v1 | per-clip IQR (BD-J) | base op BD-J | base share of rate | fps (Jetson, 1 core) | fps (x86, 1 core) | x86 speed vs x264 medium | clips |
|---|---:|---:|---:|---|---:|---:|---:|---:|---:|---:|
| **AV1 Default 720p (single layer)** | -49.5% | -54.4% | -54.2% | -54.2 … -43.4 |  |  | 40.1* | 92.4 | 1.37× | 10/10 |
| **AV1 SVC L2T3** | -42.4% | -47.1% | -47.7% | -47.9 … -34.3 | -7.1% | 23% | 25.5 | 57.9 | 0.86× | 10/10 |
| **AV1 SVC L2T1** | -41.0% | -46.4% | -45.9% | -50.3 … -33.2 | -4.2% | 22% | 24.0 | 54.8 | 0.81× | 10/10 |
| **AV1 SVC Fast L2T1** | -35.5% | -37.8% | -42.4% | -43.9 … -26.1 | +8.6% | 22% | 42.4 | 78.4 | 1.16× | 10/10 |
| **AV1 simulcast 720p+360p** | -29.1% | -34.4% | -34.2% | -37.9 … -20.5 |  | 35% | 32.1* | 72.3 | 1.07× | 10/10 |
| libaom SVC L2T1 rt 10 | -0.8% | -6.3% | -1.5% | -15.4 … +14.0 | +41.7% | 32% | 30.6 | 68.6 | 1.01× | 10/10 |
| libaom SVC L2T1 rt 8 | -0.8% | -4.4% | -0.8% | -13.7 … +13.8 | +44.8% | 32% | 24.0 | 54.2 | 0.80× | 10/10 |
| x264 medium (720p) | +0.0% | +0.0% | +0.0% | +0.0 … +0.0 |  |  | 26.7 | 67.6 | 1.00× | 10/10 |
| libaom SVC L2T3 rt 8 | +54.8% | +56.6% | +49.2% | +20.9 … +79.5 | +94.9% | 30% | 26.0 | 59.4 | 0.88× | 10/10 |
| libaom SVC L2T3 rt 10 | +55.1% | +55.7% | +48.6% | +22.6 … +74.0 | +92.2% | 30% | 32.8 | 77.1 | 1.14× | 10/10 |

Speed: x264 medium's timed fps (the main chart's) over the point's median per-round time ratio to x264 medium, timed in pairs on one reserved core (`time-host`, the 600 kbps rung, lowlight_city_night, crowd_mot17_09, bodycam_bc1; the Jetson's with the same pairing on its core 3).

\* Estimated, not timed (no paired timing on that platform yet). Each point's fps is the main chart's timed fps of the same program coded single-layer (ours: AV1 Default; libaom: libaom rt at the same speed, aomenc) times that command's instructions over the point's (callgrind instructions per frame (x86-64, AVX2 build), both layers; ours and libaom at the 600 kbps rung in CBR, the single-layer commands the main chart's rate-matched fixed-QP ones; lowlight_city_night, crowd_mot17_09, bodycam_bc1). Ratios within one program carry across machines far better than between programs; the Jetson column applies the x86 ratio to the Jetson's timed fps.

## Base layer (operating point 1)

360p output against the source downscaled to 360p (ffmpeg Lanczos), at the base layer's own rate (what a base-only receiver gets), as BD-J against our AV1 Default coded alone at 360p (AV1 Default, 360p alone, the simulcast baseline's low stream).

| Encoder | base BD-J | base BD-PSNR-YUV | base BD-VMAF v1 | base share of total rate | mean base PSNR-YUV | mean base VMAF v1 | clips |
|---|---:|---:|---:|---:|---:|---:|---:|
| AV1 SVC L2T3 | -7.1% | -5.3% | -8.1% | 23% | 32.28 dB | 57.6 | 10/10 |
| AV1 SVC L2T1 | -4.2% | -4.6% | -3.9% | 22% | 32.13 dB | 57.1 | 10/10 |
| AV1 SVC Fast L2T1 | +8.6% | +16.5% | +6.3% | 22% | 31.33 dB | 55.0 | 10/10 |
| libaom SVC L2T1 rt 10 | +41.7% | +47.9% | +51.9% | 32% | 32.73 dB | 64.2 | 10/10 |
| libaom SVC L2T1 rt 8 | +44.8% | +51.6% | +54.3% | 32% | 32.65 dB | 64.5 | 10/10 |
| libaom SVC L2T3 rt 10 | +92.2% | +100.4% | +105.5% | 30% | 31.62 dB | 58.8 | 10/10 |
| libaom SVC L2T3 rt 8 | +94.9% | +106.6% | +104.6% | 30% | 31.56 dB | 58.8 | 10/10 |
| AV1 Default, 360p alone | +0.0% | +0.0% | +0.0% | 35% | 33.63 dB | 65.5 | |

## Method

- Every two-layer point targets the total rung with 35% for the base layer (our `spatial.base_rate_share` default; our encoder adapts it per frame, libaom and simulcast keep it).
- Ours: `presets/av1-svc.toml` (AV1 Default plus `spatial.layers = 2`), `--temporal-layers 1` (L2T1) or `3` (L2T3, with `layers.adaptive=0`), and `presets/av1-svc-fast.toml` (AV1 Fast's levers, a 2x2-mean base downscale and a bilinear search proxy) in L2T1; CBR, 1 s buffer. Operating point 0 is scored from the encoder's reconstruction; the base layer is decoded by dav1d at operating point 1 and must equal the encoder's base reconstruction.
- libaom: `examples/svc_encoder_rtc` of the pinned libaom (tools/anchors `aomsvc`), layering mode 5 (L2T1) or 7 (L2T3), CBR with its 1 s buffer (600 ms start/optimal), no lag, cyclic-refresh AQ (`-aq 1`, as WebRTC), no frame drops, one thread, its own 2:1 downscale; L2T3 temporal split 40/20/40. Decoded by dav1d (scored) and aomdec (equal hashes) at each operating point.
- Simulcast: AV1 Default at 720p and, on the ffmpeg-Lanczos 360p downscale, at 360p, two independent streams with the rate summed per frame.
- Rate validity flags (realuse.rate_valid) are not shown: our points carry no key-loan adjustment here.
- Clips left out for every point (no reliable overlap): pan_bdd_00cef86b.
- Low rungs (40/75 kbps at 720p30, every point) on: static_otw_homes390, static_cam29, static_london_bus, pan_bdd_00cef86b, bodycam_airport.
