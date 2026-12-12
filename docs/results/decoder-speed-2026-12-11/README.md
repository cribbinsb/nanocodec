# Decoder speed of release 0.13.0, x86 and Arm (2026-12-11)

The results site's Decoders page (`web/results/decoders.html`, data built by
`tools/bench/preview_decoders.py` from this directory). It uses the same procedure, harnesses,
references and machines as `../decoder-speed-2026-11-27/` (release 0.7.0). Only our decoders'
build changed, plus the benchmark streams (see Streams below). Owner order, 2026-12-11.

- **Ours (the page):** the 0.13.0 PGO release build, the release's binaries
  (`~/nanocodec-data/release/builds/4a6c85e6/<arch>/nanocodec`; release commit `4a6c85e6f`
  on `a36cdea70`, `tools/dev/pgo_build.sh`). In the same rounds: the plain release build of
  that commit (`.../<arch>/plain/nanocodec`), as `ours-plain`. Version line on both boxes:
  `nanocodec 0.13.0 4a6c85e6f02d...`.
- **Browser:** `tools/web/build.sh` at the v0.13.0 tag, built on the build box. The page uses
  the relaxed-SIMD module (sha256 `5b903352...`).
- **Machines:** AWS c8i.2xlarge (Xeon 6975P-C, Granite Rapids) and c8g.2xlarge (Graviton 4),
  both spot in eu-north-1. `tools/dev/aws_decode_speed.py --cpus 1,2,3 --yardstick-rounds 5
  --skip table-decode,table-encode-360p,table-encode-720p`. One session per machine ran the
  jobs prepare, pipe-clean, decoders, yardstick, wasm-yardsticks and webcodecs. The references
  were re-timed in the same rounds as ours (paired ratios).
- **Method:** as 0.7.0. `decoder_speed.py` runs 5 interleaved rounds of 3 passes (median of
  15 passes). The browser runs (yardstick, wasm-yardsticks, webcodecs) use 5 rounds. The
  13-stream yardstick ran 5 rounds here, against 7 for 0.7.0's; that table is not on the page.
- **References:** unchanged pinned harnesses: FFmpeg n8.0.1, dav1d 1.5.4, libvpx v1.16.0,
  VVdeC d261469, AVM v1.0.0, dav2d 237229e, the WebAssembly builds
  (`wasm-build-flags.json`), ffmpeg.wasm 0.12.10 and node v22.21.1. Chrome on c8i is Google
  Chrome 159.0.8154.58; on c8g it is Playwright's Chromium 148.0.7778.0 (no H.264). The PC
  ran Google Chrome 154.0.8037.97.
- **Streams:** `streams.json`. The 25 yardstick streams are the same files as 0.7.0's.
  0.7.0's 77 BP-4 streams were not kept, and their clips were not recorded, so they were
  rebuilt with the same layout: 7 clips of the BP-4 "ours" held-out set, one per content
  class, at 0.7.0's size and length. That is 150 frames each, and 600 frames for the
  low-light clip.
  - **Clips:** bodycam `ho_ugc_vlog_vlog_720p_60f8...`, texture
    `ho_wm_texture_20180407_132600...` and videocall `hob_vcd2_983b4a77...` are the only
    clips of their class at that size, so they are 0.7.0's. For the other four, several
    clips fit, and the first by name was taken, so they may differ from 0.7.0's: crowd
    `ho_wm_festivals_63_xalqaro...`, drone `ho_wm_drone_3_29_2025_drone_dji_20250329115205_0003_`,
    static `ho_wm_city_lexington_av_63_st...` and low-light
    `ho_wm_night_fourth_of_july_murica_at_night`.
  - **Ours:** the 0.13.0 code's Medium streams at the 1200 kbps rung, from the 2026-12-11
    history run (`bench/bp4-hist3-ours-c8i`, binary `e00eb3b7`, the PGO build of a36cdea70).
  - **References:** x264 medium, x265 medium, libvpx VP9 rt 7, SVT-AV1 M10 and libaom rt 8,
    re-encoded with the BP-4 jobs' own command lines and staged binaries
    (`bench/bp4-ours-refs-c8i/jobs.json` and `stage/bin`). They are the benchmark's streams.
  - Numbers only: no stream is published.
- **PC (Chrome's hardware decoders):** run as in 0.7.0: 2 rounds on vCPU 14 (host-timed).
  Chrome drew into a private headless Wayland compositor (`gnome-shell --headless`), with
  the same flags. Hardware AV1 again failed on every stream, with a decoding error. The GPU
  was shared: 0 % busy at the start and 100 % at the end (other work). `nvidia-smi dmon`
  shows decoder use in 20 of 348 two-second samples, at most 49 %.
- **Cost:** c8i 48.7 min, $0.06; c8g 51.8 min, $0.09; both spot. Builds took 5 min of one
  build-box slot. The reference re-encodes took 1.5 min on the PC, and the PC Chrome run took
  11 min of one timing core.

## Summary

Decode time, ours ÷ reference, as a geometric mean over streams. Below 1, ours took less
time. In brackets: 0.7.0's figure on its streams.

| format | reference | streams | c8i PGO | c8i plain | c8i Mpx/s ours / ref | c8g PGO | c8g plain | c8g Mpx/s ours / ref |
|---|---|---|---|---|---|---|---|---|
| H.264 | FFmpeg | 18 | 1.10 (1.23) | 1.16 | 663 / 729 | 0.90 (0.99) | 0.96 | 645 / 582 |
| HEVC | FFmpeg | 23 | 0.82 (0.87) | 0.83 | 561 / 461 | 0.84 (0.89) | 0.86 | 551 / 460 |
| VVC | FFmpeg | 9 | 0.42 (0.47) | 0.44 | 338 / 142 | 0.32 (0.34) | 0.34 | 318 / 101 |
| VVC | VVdeC | 9 | 0.49 (0.67) | 0.51 | 338 / 166 | 0.62 (0.65) | 0.66 | 318 / 196 |
| AV1 | dav1d | 26 | 1.20 (1.25) | 1.22 | 395 / 473 | 1.02 (1.03) | 1.04 | 331 / 337 |
| VP9 | FFmpeg | 17 | 0.90 (0.98) | 0.95 | 570 / 516 | 1.06 (1.11) | 1.09 | 480 / 507 |
| VP9 | libvpx | 17 | 1.03 (1.11) | 1.07 | 570 / 586 | 1.05 (1.10) | 1.08 | 480 / 503 |
| AV2 | dav2d | 9 | 1.19 (1.39) | 1.25 | 337 / 403 | 0.73 (0.82) | 0.74 | 295 / 214 |
| AV2 | AVM | 9 | 0.33 (0.41) | 0.34 | 337 / 110 | 0.28 (0.31) | 0.28 | 295 / 82 |

In these rounds the PGO build took 1-6 % less time than the plain build on every format and
both machines. For 0.7.0 it was the other way round: plain was 1-6 % faster.

Browser, ours ÷ yardstick as a geometric mean over streams (0.7.0 in brackets):

| format | yardstick | c8i | c8g |
|---|---|---|---|
| H.264 | FFmpeg n8.0.1 WASM SIMD | 0.66 (0.67) | 0.67 (0.71) |
| H.264 | ffmpeg.wasm 0.12.10 | 0.57 (0.58) | 0.57 (0.60) |
| HEVC | FFmpeg n8.0.1 WASM SIMD | 0.65 (0.63) | 0.80 (0.81) |
| HEVC | ffmpeg.wasm 0.12.10 | 0.42 (0.41) | 0.45 (0.46) |
| VVC | FFmpeg n8.0.1 WASM SIMD | 0.35 (0.36) | 0.43 (0.43) |
| AV1 | dav1d 1.5.4 WASM SIMD | 0.38 (0.36) | 0.46 (0.45) |
| VP9 | FFmpeg n8.0.1 WASM SIMD | 0.38 (0.37) | 0.54 (0.55) |
| VP9 | libvpx v1.16.0 WASM SIMD | 0.24 (0.24) | 0.33 (0.34) |
| VP9 | ffmpeg.wasm 0.12.10 | 0.27 (0.30) | 0.35 (0.35) |

Ours in Chrome ÷ Chrome's own decoder (WebCodecs), in the same browser (0.7.0 in brackets):

| format | c8i software | c8g software | PC software | PC hardware (NVDEC) |
|---|---|---|---|---|
| H.264 | 1.67 (1.55) | not in this build | 1.58 (1.51) | 0.81 (0.55) |
| HEVC | no software decoder | no software decoder | no software decoder | 1.00 (0.88) |
| AV1 | 1.61 (1.62) | 1.58 (1.53) | 1.47 (1.39) | failed on all 26 streams |
| VP9 | 1.33 (1.33) | 1.57 (1.59) | 1.29 (1.27) | 0.70 (0.59) |

On the PC, both sides ran faster than in 0.7.0's run. Geometric means in Mpx/s, ours and
then Chrome's hardware decoder:
- H.264: 406 / 327 (0.7.0's run: 341 / 189)
- HEVC: 381 / 383 (306 / 271)
- VP9: 394 / 277 (324 / 192)

The hardware path's throughput depends on the shared GPU's state, which was not controlled.
