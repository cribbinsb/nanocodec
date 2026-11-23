# Decoder speed, decode alone on both sides (2026-11-23)

Re-measure for finding 10 of `docs/analysis/results-audit-2026-11-23.md`: the earlier records
(`decoder-speed-2026-11-19`, `wasm-yardstick-2026-11-19`) charged the reference its start-up.
Here neither side is charged process or module start-up, probing, demuxing or output.

- **Machine:** AWS c8a.large (AMD EPYC 9R45, Zen 5; one vCPU per physical core), eu-west-1, on
  demand, one session (10.0 min, $0.02, `tools/dev/aws_decode_speed.py`); every timed process
  pinned to CPU 1, run one after another. Our decoder dispatched to its AVX-512 tier.
- **Ours:** commit `1da4349e` (built as `3d37138a`, the same source before rebase), plain
  `--release` build (fat LTO, no PGO), and its browser module (`tools/web/build.sh`, `relaxed`:
  SIMD128 plus relaxed SIMD).

## Native: in process, `x86.json`

`tools/dev/decoder_speed.py`: 5 interleaved rounds (order reversed every other round), each
process decoding its stream 3 times: 15 timed passes per decoder and stream.

- Ours: `nanocodec decode --bench 3`: the stream read into memory, then per pass a fresh
  decoder over it, frames discarded. A pass includes the decoder's construction and the
  container framing over memory (IVF headers, Annex-B start-code scan).
- Reference: `libavcodec-bench --repeat 3` (`tools/anchors/libavcodec_bench.c`) against the
  pinned static FFmpeg n8.0.1 libraries (gcc 15.2, `-O3`, x86 assembly on: AVX2 and AVX-512
  kernels where FFmpeg has them; `tools/anchors/build_anchors.sh`). Packets demuxed and parsed
  by libavformat before timing; a pass is avcodec_send_packet / avcodec_receive_frame over
  every packet plus the flush, one thread, frames unreferenced. Decoder open is not timed.
  AV1 goes to dav1d 1.5.4 through libavcodec's libdav1d wrapper.
- Not covered: AV2 (no in-process reference), vpxdec, VVdeC and avmdec (no in-process harness;
  their whole-process times stay in `decoder-speed-2026-11-19`), the Jetson.

ms per frame: median of the 15 passes (min–max); ratio = ours median / reference median.

| codec | stream | frames | ours ms/frame | reference | reference ms/frame | ratio |
|---|---|---|---|---|---|---|
| av1 | `aom720_good4_1000k.av1.ivf` | 40 | 2.30 (2.28–2.44) | dav1d 1.5.4 (libavcodec libdav1d) | 1.62 (1.60–1.68) | 1.42 |
| av1 | `crowd1080.3000k.ours.av1.ivf` | 150 | 3.86 (3.86–3.94) | dav1d 1.5.4 (libavcodec libdav1d) | 3.28 (3.27–3.33) | 1.18 |
| av1 | `crowd1080.3000k.svt.av1.ivf` | 150 | 2.07 (2.06–2.25) | dav1d 1.5.4 (libavcodec libdav1d) | 1.74 (1.72–1.84) | 1.19 |
| av1 | `crowd_mot17_09.600k.av1.ivf` | 150 | 1.14 (1.14–1.15) | dav1d 1.5.4 (libavcodec libdav1d) | 0.96 (0.95–0.97) | 1.19 |
| av1 | `svt720_p8_1000k.av1.ivf` | 150 | 1.46 (1.45–1.56) | dav1d 1.5.4 (libavcodec libdav1d) | 1.09 (1.08–1.13) | 1.35 |
| h264 | `crowd1080.3000k.ours.h264.264` | 150 | 2.12 (2.11–2.39) | FFmpeg n8.0.1 | 1.97 (1.96–2.03) | 1.08 |
| h264 | `crowd1080.3000k.x264.h264.264` | 150 | 2.52 (2.52–2.58) | FFmpeg n8.0.1 | 2.18 (2.17–2.21) | 1.16 |
| h264 | `crowd_mot17_09.600k.h264.264` | 150 | 0.63 (0.63–0.65) | FFmpeg n8.0.1 | 0.58 (0.57–0.59) | 1.09 |
| h264 | `openh264_cabac_1080p.3000k.264` | 150 | 2.27 (2.26–2.35) | FFmpeg n8.0.1 | 2.00 (1.98–2.03) | 1.13 |
| hevc | `cam150.axis-m5074-720p.hevc` | 150 | 0.71 (0.71–0.72) | FFmpeg n8.0.1 | 0.87 (0.87–0.88) | 0.82 |
| hevc | `cam150.axis-p1375e-1080p.hevc` | 150 | 1.57 (1.55–1.78) | FFmpeg n8.0.1 | 1.97 (1.96–2.13) | 0.80 |
| hevc | `cam150.axis-p3267lv-5mp.hevc` | 150 | 3.27 (3.24–4.02) | FFmpeg n8.0.1 | 4.81 (4.76–5.27) | 0.68 |
| hevc | `cam150.hanwha-qnvc9011r-4k.hevc` | 150 | 6.86 (6.72–7.96) | FFmpeg n8.0.1 | 7.87 (7.80–8.16) | 0.87 |
| hevc | `crowd1080.3000k.ours.hevc.hevc` | 150 | 2.90 (2.88–3.00) | FFmpeg n8.0.1 | 3.42 (3.41–3.50) | 0.85 |
| hevc | `crowd_mot17_09.600k.hevc.hevc` | 150 | 0.78 (0.78–0.79) | FFmpeg n8.0.1 | 0.93 (0.93–0.94) | 0.84 |
| hevc | `novatek-bodycam-2460x1848-1s.hevc` | 25 | 3.99 (3.95–4.87) | FFmpeg n8.0.1 | 4.33 (4.28–4.85) | 0.92 |
| hevc | `x265-1080p-b.hevc` | 150 | 3.15 (3.15–3.54) | FFmpeg n8.0.1 | 3.54 (3.52–3.86) | 0.89 |
| hevc | `x265-4k-b.hevc` | 120 | 5.27 (5.17–5.71) | FFmpeg n8.0.1 | 6.97 (6.88–7.25) | 0.76 |
| vp9 | `crowd1080.3000k.ours.vp9.ivf` | 150 | 2.79 (2.77–2.82) | FFmpeg n8.0.1 | 2.84 (2.83–2.87) | 0.98 |
| vp9 | `crowd1080.3000k.vpxenc.vp9.ivf` | 150 | 2.64 (2.62–2.81) | FFmpeg n8.0.1 | 2.55 (2.54–2.62) | 1.04 |
| vp9 | `crowd_mot17_09.600k.vp9.ivf` | 150 | 0.73 (0.73–0.74) | FFmpeg n8.0.1 | 0.79 (0.79–0.80) | 0.92 |
| vvc | `crowd1080.3000k.ours.vvc.vvc` | 150 | 5.06 (5.03–5.12) | FFmpeg n8.0.1 | 11.15 (11.01–12.11) | 0.45 |
| vvc | `crowd_mot17_09.600k.vvc.vvc` | 150 | 1.27 (1.26–1.29) | FFmpeg n8.0.1 | 2.85 (2.83–3.02) | 0.45 |

## Browser: node, `../wasm-yardstick-2026-11-23/wasm.json`

`tools/web/ffmpeg_wasm_yardstick.py` under node v22.21.1 (V8) on the same box and core, 7
interleaved rounds, one process per run, one decode per process: 7 values per side.

- Ours: the `BrowserDecoder.decode` calls (`decode_ms_per_frame`; the display hand-off,
  I420 to RGBA, is reported beside it and not included). Includes copying each packet into
  the module's memory.
- ffmpeg.wasm: `@ffmpeg/core` 0.12.10 (latest on npm on 2026-11-23; no SIMD
  variant is published: `@ffmpeg/core-mt` is the multi-thread build), FFmpeg 5.1.4 under
  emscripten with `--disable-asm` and `-O3 -msimd128`: compiler-generated SIMD128 only,
  FFmpeg's hand-written SIMD kernels are off. One thread. Time = the sum of its
  `decode_video` calls as FFmpeg's `-benchmark_all` logs them (`decode_ms`).
- Start-up (module instantiation) and the whole-run measure the earlier record used (start-up
  plus the whole `exec`, here also carrying `-benchmark_all`'s logging) are recorded beside.

ms per frame: median of 7 (min–max); ratio = ours median / ffmpeg.wasm median.

| codec | stream | ours ms/frame | ffmpeg.wasm decode ms/frame | ratio | ffmpeg.wasm start-up ms | ffmpeg.wasm whole run ms/frame |
|---|---|---|---|---|---|---|
| hevc | `axis720.cam.hevc` | 1.81 (1.78–1.86) | 2.02 (2.01–2.07) | 0.90 | 117 (115–119) | 3.55 (3.54–3.62) |
| h264 | `crowd_mot17_09.600k.h264.264` | 1.50 (1.47–1.54) | 1.82 (1.79–1.86) | 0.82 | 116 (114–120) | 3.51 (3.48–3.60) |
| hevc | `crowd_mot17_09.600k.hevc.hevc` | 1.94 (1.89–1.99) | 3.06 (3.04–3.13) | 0.63 | 117 (116–121) | 4.56 (4.54–4.68) |
| h264 | `crowd1080.3000k.x264.h264.264` | 5.12 (5.06–5.22) | 6.81 (6.78–7.11) | 0.75 | 117 (116–121) | 8.77 (8.74–9.15) |
| hevc | `crowd1080.3000k.ours.hevc.hevc` | 5.68 (5.62–5.87) | 11.36 (11.32–11.79) | 0.50 | 117 (116–119) | 13.13 (13.09–13.57) |
| vp9 | `crowd1080.3000k.vpxenc.vp9.ivf` | 5.00 (4.99–5.12) | 13.37 (13.23–13.64) | 0.37 | 116 (115–119) | 15.40 (15.26–15.65) |
