# Status (updated 2026-11-06 ~18:00)

Read with `docs/PROCEDURES.md` (how) and `ENCODER_PLAN.md` (why). Per-area
detail and next steps are in `docs/handoff/<area>.md`.

## Decisions so far

- Language: Rust workspace, maintained only by AI.
- Codecs: H.264, HEVC and AV1. EVC was rejected.
- Bitstreams are strictly conformant.
- Live camera input: no scene cuts, no slices, frame-level resilience.
- **SVT-AV1 M12 `--rtc` is the primary guide and bar.** Reach rough parity first, then improve.
- Motion estimation follows SVT's design.
- Noise is removed, not reproduced (no film grain).
- 720p30 is the main operating point. Intra period 2–15 s is normal; the GOP of 5 in the preview config is a low-end case.
- Anchors: openh264-baseline (the bar) and openh264-high; SVT M12/M13 as reference lines.

## Measured anchor facts (quick suite, 720p30)

- **SVT M12:** about −49% BD (PSNR-YUV) vs openh264-baseline, at 1.24–1.65× its CPU (PC and Jetson).
- **At 360p:** −43% at 1.4–1.8×.
- **Jetson single core, SVT M12:** about 10.5 ms/frame at 720p, 20–31 ms at 1080p, 48–74 ms at 5 MP.
- **openh264-baseline:** about 2.0 ms/frame at 720p on the PC, about 7.2 ms on the Jetson; 44.3M instructions/frame (crowd, QP 36).

## Speed snapshot (tip 2b78b74, callgrind, 20 frames crowd 720p)

| Encoder | Instructions/frame |
|---|---|
| openh264-baseline | 44.3M |
| SVT-AV1 M12 rtc | 57M (at a lower rate: 61 KB vs ours 165–247 KB) |
| nanocodec-h264 | 96M |
| nanocodec-av1 | 123M (was 492M before the SIMD loop filters) |
| nanocodec-hevc | 127M (was 357M) |

## Where each codec stands (quick suite, 10 s IP, PSNR-YUV BD)

| Codec | vs openh264-baseline | vs SVT M12 | Speed | Notes |
|---|---|---|---|---|
| HEVC | −39% | **+1.8% (≈ parity)** | far above openh264 (filters now SIMD; re-measure) | SAO bug fixed; key-QP offset follows IP |
| AV1 | −16% (partial re-sweep) | +38% | 45.8 ms/frame on the Jetson before SIMD CDEF | λ ×4 too small and static splitting being fixed; CDEF now SIMD |
| H.264 | **−8.4%** | — | 96M instr/frame vs openh264 44.3M (target ≤53M) | next lever: shared half-pel planes (engine) |

## Components

| Crate | State |
|---|---|
| nc-common | buffers, views, bit writer, NAL |
| nc-dsp | SAD/SATD, prediction (AV1/HEVC/H.264), transforms and quantisers (all three), variance, CDEF, SAO, deblocking. Scalar + AVX2/NEON/SIMD128, checkasm. At kernel parity with SVT except 32-point transforms, NEON prediction and sub-pixel variance (see `tools/bench-svt/ASM.md`) |
| nc-analysis | pyramid, pre-analysis, SVT-style motion estimation; 15–32% of openh264's time on the Jetson |
| nc-encoder | frame loop, SVT VLPD0-style 64/32/16 partition, light-PD1-style candidate ranking, sub-pel refinement of the winner |
| nc-av1 / nc-hevc / nc-h264 | P frames, filters, conformant |

## Not started

- hierarchical-P and temporal layers;
- LTR, intra refresh, the feedback API;
- real-time rate control (CBR/VBV, cyclic refresh);
- decoders;
- WASM builds of the codec;
- the C API;
- the `explain` drill-down tool;
- the full (main and long) suite with the current encoders.

## Harness gotchas learned

- Results are keyed by a fingerprint of the binary and the clip, so rebuilding invalidates them. Measure your own build (`NC_NANOCODEC_BIN`).
- The disk budget guard stops sweeps. Transient YUVs from concurrent sweeps are large.
- SVT needs `--rtc 1`. kvazaar needs `--no-bipred`. aomenc needs `--disable-warning-prompt` (it otherwise hangs).
- BD-rate on synthetic-noise clips is meaningless (scored vs clean); use best-quality and fixed-rate quality instead.
