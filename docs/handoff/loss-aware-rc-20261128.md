# Loss-aware CBR rate control (`rate.loss_aware`, default off)

## Overview
Gemini's **default-off** loss-aware CBR mode (`rate.loss_aware=1`, branch `feature/gemini-loss-aware-rc-20261128`, reviewed and landed 2026-11-28: see "Review" below) in `nanocodec-encoder`, wired into `nanocodec session` (`loss-rate P`), the C API (`nc_encoder_set_packet_loss_rate`), `nanocodec-web` (`BrowserEncoder::set_packet_loss_rate`) and the demo's link panel (`web/link-panel.js`, "Loss-aware CBR", unchecked by default). The owner's decision (2026-11-28): it stays optional, default off. When off (`rate.loss_aware=0`, default), output is **100% byte-identical to `main`** (`387/387` streams on `preset_identity.py --local`).

## Motivation
Under packet loss and delay, standard CBR plans keyframes up to 0.5–1.0 s of buffer (30–77 RTP packets at 1 Mbps). For independent packet loss $p$, an $N$-packet keyframe arrives intact with probability $(1-p)^N$ — under 10% uniform loss, a 49-packet keyframe has a **0.57% arrival probability**, causing keyframe storms (5–6 keys before first picture), 1.8–2.4 s startup stalls at 200 ms RTT, and 20–60% of 75-frame startup runs showing no picture at all.

## Implementation
- **`crates/nc-encoder/src/loss_rate.rs`** (`LossRateControl`, unit-tested):
  1. **Online loss tracker:** Deduplicates `acknowledge(idx)` and `report_loss(idx)` per coded frame index in a 64-frame history ring, maintaining an EWMA of `(lost_frames / resolved_packets)` (decay `0.94`, an 11-frame half-life) to estimate the effective per-packet loss hazard. Accepts an optional explicit transport hint via `Encoder::set_packet_loss_rate(f32)` or `rate.loss_rate` (`effective = max(estimated, hinted)`). At 0% loss with no hint, no caps are applied.
  2. **Loss-aware keyframe & inter-frame packet caps:** Targets whole-frame arrival probability `rate.loss_key_prob` (default `0.20`, ~$N = \ln(0.20)/\ln(1-p) \approx 15$ packets at 10% loss, floored at `max(2.0 * uniform_budget, min_key_packets)`) for keyframes and `rate.loss_inter_prob` (default `0.10`, floored at `2.5 * uniform_budget`) for inter/recovery frames to stop 25–40 packet spikes without starving normal P-frames.
  3. **Exponential backoff on consecutive lost keyframes:** Tracks the latest unacknowledged keyframe; if a loss or PLI (`request_keyframe` within 15 frames) arrives before acknowledgement, caps retries along `14 -> 9 -> 6 -> min_key_packets (4)` packets (and at most `0.65×` the previous lost key's size), terminating keyframe storms even without an explicit loss-rate hint. Resets immediately on any ACK $\ge$ keyframe index.
  4. **Saved-key-bit reinvestment:** Saves 80% of `(uncapped_key_budget - actual_key_bits)` and distributes it over the next `rate.loss_refine_frames` (default `6`) inter frames. Extra refinement bits actually spent are added to `scheduled_key_debt` (amortized over `repay_frames`), avoiding the bitrate underspend and debt-clawback trap of naive keyframe capping.
  5. **Hard enforcement:** Enforced in `key_bits_cap()`, `budget_at()`, and `strict_room()` (`1.15×` key / `1.20×` inter), so overshooting keyframes automatically trigger `RateController`'s overflow re-code pass.
- **`crates/nc-encoder/src/params.rs`**: Added default-off `RateParams`: `rate.loss_aware` (`0.0`), `rate.loss_rate` (`0.0`), `rate.loss_key_prob` (`0.20`), `rate.loss_inter_prob` (`0.10`), `rate.loss_min_key_packets` (`4.0`), `rate.loss_refine_frames` (`6.0`).
- **`crates/nc-encoder/src/rate_control.rs` & `encoder.rs`**: Integrated `LossRateControl` into `RateController`, forwarded `acknowledge` / `report_loss` / `request_keyframe` feedback, and added `Encoder::set_packet_loss_rate(f32)`.
- **`crates/nc-cli/src/session.rs`**: Added `loss-rate <f32>` stdin command alongside `--param rate.loss_aware=1`.
- **`crates/nc-web/src/lib.rs` & `web/link-panel.js`**: Exposed `BrowserEncoder::set_packet_loss_rate(f32)` and added a default-off **"Loss-aware CBR"** resilience checkbox in the browser demo's link panel (passing `rate.loss_aware=1` and the emulator's `rate.loss_rate`).

## Verification
- `cargo test -p nanocodec-encoder loss_rate`: **4/4 passed**.
- `cargo clippy -p nanocodec-encoder -p nanocodec-cli -p nanocodec-web --all-targets -- -D warnings`: **clean (0 warnings)**.
- `python3 tools/dev/preset_identity.py --local`: **387/387 streams byte-identical** vs `main` (`e5775e70b`).

## Closed-Loop `nceval.losssim` Results (`1000 kbps`, 3 default 720p clips)

### Study A — Startup under Packet Loss & Delay (75 frames, 5 seeds × 3 clips = 15 runs/cell, `ltr=15`, PSNR-only)

| Codec | Loss | RTT | Arm | 1st Key Pkts | 1st Picture ms | 1st Good ms | No Picture % | Keys Before 1st | PSNR-YUV (dB) |
|---|---|---:|---|---:|---:|---:|---:|---:|---:|
| h264 | uniform10 | 200 ms | main | 49.3 | 1948 ms | 2417 ms | 60% | 5.80 | 18.70 |
| h264 | uniform10 | 200 ms | feedback-only | 49.3 | 1271 ms | 1540 ms | 7% | 4.07 | 21.40 (+2.70) |
| h264 | uniform10 | 200 ms | hinted (0.10) | 15.0 | **839 ms** | **1193 ms** | **0%** | **3.00** | **23.01 (+4.31)** |
| hevc | uniform10 | 200 ms | main | 44.7 | 1766 ms | 2055 ms | 33% | 5.33 | 19.68 |
| hevc | uniform10 | 200 ms | feedback-only | 44.7 | 1069 ms | 1345 ms | 7% | 3.67 | 22.08 (+2.40) |
| hevc | uniform10 | 200 ms | hinted (0.10) | 15.0 | **726 ms** | **1330 ms** | **0%** | **2.73** | **23.20 (+3.52)** |
| av1 | uniform10 | 200 ms | main | 48.7 | 1766 ms | 2238 ms | 40% | 5.33 | 19.68 |
| av1 | uniform10 | 200 ms | feedback-only | 48.7 | 852 ms | 1063 ms | **0%** | 3.07 | 23.04 (+3.36) |
| av1 | uniform10 | 200 ms | hinted (0.10) | 15.3 | **751 ms** | **874 ms** | **0%** | **2.80** | **23.56 (+3.88)** |
| vp9 | uniform10 | 200 ms | main | 53.7 | 1794 ms | 2044 ms | 20% | 5.40 | 19.65 |
| vp9 | uniform10 | 200 ms | feedback-only | 53.7 | 1075 ms | 1603 ms | 7% | 3.67 | 21.54 (+1.89) |
| vp9 | uniform10 | 200 ms | hinted (0.10) | 16.3 | **714 ms** | **1442 ms** | **0%** | **2.73** | **22.85 (+3.20)** |

At `burst10 @ 200 ms RTT`, hinted loss-aware CBR cuts 1st picture time roughly in half across all 4 codecs (`494->248 ms` H.264, `466->192 ms` HEVC, `521->220 ms` AV1, `549->248 ms` VP9) and lifts startup PSNR-YUV by **+0.90 to +1.27 dB**. At `uniform10 @ 50 ms RTT`, 1st picture time is halved (`373–428 ms -> 207–259 ms`) with **+0.39 to +0.80 dB** PSNR-YUV.

### Study B — Sustained 150 Frames with Full GPU Metrics (3 seeds × 3 clips × `h264`/`hevc`/`av1`, `1000 kbps`)

**Feedback-only (`rate.loss_aware=1`) vs `main`:**

| Loss | RTT | LTR | ΔVMAF | ΔPSNR-YUV | ΔMS-SSIM | ΔFrozen % | Δ1st Pic | Δ1st Good | Keys (B→C) | Key Pkts (B→C) | Payload kbps (B→C) |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| none | 50 | 15 | +0.00 | +0.00 | +0.00% | +0.0% | +0 ms | +0 ms | 1.0→1.0 | 47.6→47.6 | 921→921 |
| burst5 | 50 | 15 | -0.57 | -0.12 | -0.14% | -0.3% | -5 ms | -70 ms | 4.3→3.7 | 32.5→28.0 | 997→975 |
| burst10 | 50 | 15 | +0.52 | +0.17 | +0.15% | -2.2% | -14 ms | -56 ms | 7.0→5.9 | 28.7→24.4 | 1047→1015 |
| burst10 | 50 | 0 | -0.37 | -0.01 | -0.05% | -1.7% | -14 ms | -34 ms | 15.5→15.4 | 18.0→14.4 | 1087→1098 |
| uniform10 | 50 | 15 | -1.19 | +0.05 | -0.46% | +0.2% | -150 ms | +27 ms | 15.8→12.5 | 16.4→13.6 | 1078→1068 |
| uniform10 | 50 | 0 | -1.18 | +0.71 | +1.46% | -0.9% | -150 ms | -92 ms | 30.7→30.4 | 15.1→8.3 | 1057→1105 |
| **uniform10** | **200** | **15** | **+2.79** | **+1.78** | **+3.68%** | **-3.1%** | **-1174 ms** | **-1538 ms** | **11.3→10.1** | **20.9→14.0** | **1090→1077** |

**Transport-hinted (`rate.loss_aware=1, rate.loss_rate=<p>`) vs `main`:**

| Loss | RTT | LTR | ΔVMAF | ΔPSNR-YUV | ΔMS-SSIM | ΔFrozen % | Δ1st Pic | Δ1st Good | Keys (B→C) | Key Pkts (B→C) | Payload kbps (B→C) |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| burst5 | 50 | 15 | -0.13 | -0.10 | +0.10% | +0.4% | -28 ms | -220 ms | 4.3→3.5 | 32.5→23.3 | 997→979 |
| burst10 | 50 | 15 | -0.52 | -0.05 | +0.35% | +1.4% | -69 ms | -42 ms | 7.0→4.9 | 28.7→13.1 | 1047→1002 |
| burst10 | 50 | 0 | +0.16 | +0.04 | +0.59% | +1.2% | -69 ms | -94 ms | 15.5→15.3 | 18.0→10.6 | 1087→1092 |
| uniform10 | 50 | 15 | -0.83 | +0.19 | +0.17% | -0.3% | -213 ms | -16 ms | 15.8→11.8 | 16.4→9.9 | 1078→1055 |
| uniform10 | 50 | 0 | -1.58 | +0.78 | +1.31% | -0.1% | -194 ms | -251 ms | 30.7→31.1 | 15.1→7.1 | 1057→1106 |
| **uniform10** | **200** | **15** | **+2.28** | **+2.03** | **+3.85%** | **-3.1%** | **-1394 ms** | **-2010 ms** | **11.3→9.5** | **20.9→9.8** | **1090→1079** |

Per-codec breakdown at `uniform10 @ 200 ms RTT, ltr=15`:
- **H.264:** feedback-only `+2.93 VMAF / +1.51 dB / -4.0% frozen / -1033 ms 1stPic`; hinted `+0.57 VMAF / +1.70 dB / -1.3% frozen / -1417 ms 1stPic`.
- **HEVC:** feedback-only `+3.31 VMAF / +2.22 dB / -3.3% frozen / -1358 ms 1stPic`; hinted `+1.44 VMAF / +2.22 dB / -1.3% frozen / -1564 ms 1stPic`.
- **AV1:** feedback-only `+2.13 VMAF / +1.61 dB / -1.9% frozen / -1132 ms 1stPic`; hinted **`+4.82 VMAF / +2.17 dB / -6.7% frozen / -1200 ms 1stPic`**.

## Review (2026-11-28, Claude)

Fixed before landing:
- Named constants with reasons for every number (decay, packet size, warm-up, floors, backoff
  steps and shrink, PLI window, reinvest share, re-code slack, parameter ranges); the
  strict-room slack (1.15 key / 1.20 inter) moved from `rate_control.rs` into `loss_rate.rs`
  (`recode_room`, `budget_cap`); small functions; `u8` counters.
- Feedback for a frame index never coded is ignored (it used to clear a lost key's backoff).
- A first-key refinement frame (`last_refine_applied`) already schedules its bits beyond
  uniform as key debt; the loss reinvestment no longer adds them a second time.
- The duplicated loan-rescheduling arithmetic is one helper (`reschedule_key_loan`).
- C API setter (`nc_encoder_set_packet_loss_rate`, `NC_ERROR_INVALID_ARGUMENT` outside 0..0.5).
- Demo: the network's loss setting reaches a running encoder live (`loss-rate` message to
  `encode-worker.js`), not only at the start; the checkbox is offered off with spatial layers
  (each layer's controller sees no feedback); the rate line always says `loss-aware CBR on|off`
  over RTP; the product smoke checks the default, the parameters, the line and the live hint.

Known limits: spatial-layer streams take only the `rate.loss_rate` parameter; the packet
size is fixed at 1200 bytes whatever the link's MTU; a key request inside 15 frames of a not
yet acknowledged key backs off that key even when the application asked for it.

Checks on the landed code: `preset_identity` 387/387 identical off and with
`--new-param rate.loss_aware=1` (no feedback: identical too); static recovery passes; long
single-key runs (1200 frames 636x360, 500 kbps): off byte-identical to main, hinted 10 %
loss 489.7 vs 491.0 kbps (H.264) and 498.8 vs 499.4 (AV1); unit tests for dedup, unknown and
late feedback, bounded estimate over 100k frames, backoff and reset, PLI window,
reinvestment never above its share, engine-level 0-loss identity and a 900-frame lossy run
holding the rate with its key loans repaid.

`nceval.losssim` re-run on main + this (PSNR only, 1000 kbps, uniform 10 %, `ltr=15`,
3 default clips x 2 seeds, `work/losssim/loss-rc-review-20261128.jsonl`):

| codec | RTT | arm | PSNR-YUV | frozen % | 1st picture ms | key packets |
|---|---:|---|---:|---:|---:|---:|
| h264 | 200 | off | 25.11 | 78.1 | 924 | 16.1 |
| h264 | 200 | feedback | 26.19 | 71.6 | 508 | 12.3 |
| h264 | 200 | hinted | 26.36 | 71.9 | 445 | 9.8 |
| h264 | 50 | off | 28.18 | 55.7 | 370 | 18.5 |
| h264 | 50 | feedback | 27.49 | 60.3 | 278 | 12.2 |
| h264 | 50 | hinted | 28.50 | 57.1 | 111 | 9.6 |
| av1 | 200 | off | 25.95 | 82.0 | 728 | 17.0 |
| av1 | 200 | feedback | 26.36 | 79.4 | 488 | 11.9 |
| av1 | 200 | hinted | 26.69 | 79.4 | 325 | 9.4 |
| av1 | 50 | off | 28.84 | 55.0 | 378 | 15.6 |
| av1 | 50 | feedback | 28.99 | 58.9 | 181 | 12.9 |
| av1 | 50 | hinted | 29.35 | 55.7 | 131 | 9.3 |

Gemini's direction holds: at 200 ms RTT a clear gain in every arm; at 50 ms the first picture
still comes sooner, but feedback-only H.264 loses 0.7 dB and freezes 4.6 points more.

## Future Follow-Ups
- **Two alternating LTR slots (`ltr.slots=2`):** Would preserve the last acknowledged LTR during the 1-RTT window of a new LTR mark, eliminating most remaining mid-stream keyframe fallbacks (requires 2-slot long-term DPB/RPS signaling in H.264/HEVC/VVC backends).
- **Live RTT/loss feedback from `web/rtp-link.js`:** Currently the browser demo passes `rate.loss_rate` on stream start; calling `BrowserEncoder::set_packet_loss_rate` live when the user adjusts the network emulator's loss slider would adapt without restarting the stream.
