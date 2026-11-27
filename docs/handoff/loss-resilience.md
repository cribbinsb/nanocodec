# Loss resilience: closed-loop packet-loss simulator (2026-11-11)

Owner request: measure quality under packet loss with our encoder, our
decoder and receiver feedback in a closed loop; check the resilience
mechanisms (`docs/ARCHITECTURE.md` §6: no slices, a frame arrives whole or
not at all, temporal layers, LTR + feedback, key on request) and fix what
is broken. Worktree `~/nanocodec-data/worktrees/loss-sim`, target dir
`~/nanocodec-data/targets/loss-sim`, results
`~/nanocodec-data/work/losssim/{matrix,ltr,startup,keycap}.jsonl` and
`checks.json` (binaries: matrix `targets/loss-sim`, the rest
`work/losssim/bin-dev`; both at this branch's code).

## The simulator

```
python3 -m nceval.losssim run --codec h264 [--preset medium|fast] [--clips a,b]
    [--kbps 600] [--loss burst5] [--feedback-delay-ms 50] [--feedback-loss same]
    [--ltr 15] [--layers 1|2|3] [--rtx 3] [--seed 1] [--frames 150]
    [--receiver transport|bitstream] [--param name=value]... [--no-metrics]
python3 -m nceval.losssim matrix | ltr | startup     (studies, resumable)
python3 -m nceval.losssim checks [--codecs a,b]      (mechanism checks (a)-(e))
python3 -m nceval.losssim table matrix|ltr|startup   (Markdown tables)
```

- **`nanocodec session`** (`crates/nc-cli/src/session.rs`): the encoder and
  our decoder in one process, stepped over stdin/stdout (`ack N`, `loss N`,
  `encode`, `receive N 0|1`, `show`). The receiver's screen (one picture per
  input frame: the last good picture while frozen) streams through a pipe
  into the GPU metrics (PSNR-YUV, VMAF v1, MS-SSIM on every frame). No YUV
  file is written.
- **Network** (`eval/nceval/lossnet.py`): ≤ 1200-byte RTP payloads, 48
  header bytes per packet counted in the wire rate (RTP 12, dependency
  descriptor 8, UDP 8, IPv4 20); a frame with any lost packet is lost (whole
  frames only, no partial concealment: Mark, most inter frames are one
  packet). Loss models, seeded: `bernoulli:R`, Gilbert-Elliott `ge:R:B`
  (mean rate R, mean burst B packets; Bad loses all, Good none, the
  simplified Gilbert model of ITU-T G.1050 / 3GPP MTSI test conditions),
  `trace:FILE`; presets `burst2/5/10` = `ge:0.02:2`, `ge:0.05:3`,
  `ge:0.10:4`, `uniform2/5/10`.
- **Loop** (`eval/nceval/lossloop.py`): feedback travels one round trip
  (2 × one-way delay) and is lost by its own model (default: the forward
  one). The receiver acknowledges every good frame, reports every lost
  frame, and repeats its newest loss report every round trip while frozen.
  Optional NACK + RTX: each round costs an RTT, request and resent packets
  can be lost again, the jitter buffer holds later frames meanwhile, and a
  frame is given up (and reported) after `--rtx` rounds.
- **Receiver**: `transport` (default) decodes a frame only if it holds
  every frame it references (`FrameMetadata::references`, the dependency
  signal a transport carries, like the AV1 RTP Dependency Descriptor);
  `bitstream` hands every arrived frame to the decoder. Every decoded frame
  is hash-checked against the encoder's reconstruction (`good` /
  `mismatch`).
- Statistics per run: frozen frames, stalls (longest, mean, p95), recovery
  time per loss event, time to first picture and to first good-quality
  picture (VMAF within 6 points, or PSNR-Y within 2 dB for PSNR-only
  runs, of the run's settled median), keys sent in
  response, recovery frames, recovery kbps (their bytes above a median
  inter frame), packets per frame (inter vs key), payload / wire kbps.

## What was broken, and the fixes

1. **HEVC decoder decoded garbage after a loss.** A missing reference of
   the slice's RPS was replaced by a generated mid-grey picture (§8.3.3,
   which is only for the skipped leading pictures of a CRA/BLA) and the
   picture decoded from it. Now `DecodeError::MissingReference` (new,
   `nc-common`): the RPS marking still applies, nothing is output, the
   caller keeps the last good picture. Test
   `frames_after_a_loss_are_refused_until_recovery` (nc-hevc, nc-h264).
2. **H.264** already inferred "non-existing" frames for `frame_num` gaps;
   predicting from one now returns `MissingReference` (was a generic
   `Malformed`), so a player can tell a loss from a corrupt stream.
3. **Key-frame storms with delayed / repeated feedback.**
   `Encoder::report_loss` acted on every report: a burst of N lost frames,
   or a receiver repeating its report while the repair was in flight, cost
   N keys (or N recovery frames). Now a report of a frame older than the
   last key or recovery frame is ignored (that frame already repairs it;
   `feedback.rs`, C API test `stale_loss_reports_need_no_second_key`).
4. **No dependency signal.** AV1, VP9 and AV2 headers carry no frame
   numbers (`frame_id_numbers_present_flag` 0), so their decoders cannot
   know a reference was lost and decode garbage. New
   `FrameMetadata::references`: the coded frames each frame predicts from,
   what a transport carries as its dependency descriptor (WebRTC's AV1 /
   VP9 practice). The session's `transport` receiver uses it for every
   codec; with it no codec ever showed a mismatching frame (below).

5. **Decoders now detect a loss from the stream itself** (H.264, HEVC,
   AV1; standard syntax only, see "In-band loss detection" below), so a
   browser receiver without the transport's dependency signal never shows
   a picture predicted from the wrong reference.
6. **One per-frame outcome everywhere** (`nc_common::outcome`): decoded,
   or frozen with a reason (`MissingReference`, `MissingKey`, `Corrupt`)
   and the frame to name in the loss report; see "Decoder outcomes".

Not fixed:

- **VP9 and AV2 need the transport's dependency signal.** VP9 has no
  frame numbers at all; AV2 (AVM v1.0.0) dropped AV1's
  `frame_id_numbers_present_flag` and only numbers key frames
  (`long_term_id`, for RAS frames). An order-hint gap in AV2 shows that a
  frame was lost but not which slots it refreshed, so refusing on it would
  also refuse every LTR recovery frame. Their decoders report what the
  stream shows (missing key, empty slot, corrupt data); a lost inter frame
  goes unnoticed in band.
- **One LTR slot.** A new mark replaces the acknowledged LTR, so for one
  round trip after every mark a loss can only be repaired by a key (see
  the LTR-interval sweep). Two alternating LTR slots would remove that
  window (flat and L1T2 have a spare slot; L1T3 does not).

## Mechanism checks (`python3 -m nceval.losssim checks`)

Per codec (H.264, HEVC, AV1, VP9, AV2; Default; 3 clips, 150 frames,
600 kbps at 720p30, burst5), four scenarios: LTR 15 + 50 ms one-way; key
only; L1T3 fixed + LTR + 25 ms; LTR + 150 ms one-way with 20% feedback
loss. Results `work/losssim/checks.json`. All pass:

- (a) LTR recovery frames follow reported losses (H.264 11, HEVC 11, AV1
  9, VP9 10, AV2 9 in the LTR scenario) and every one that arrived decoded
  bit-exactly from the acknowledged LTR.
- (b) Without LTR every repair is a key frame (0 inter recoveries).
- (c) With three layers, 5-9 top-layer losses per codec were reported and
  none caused a key or recovery frame.
- (d) 0 mismatching frames anywhere with the transport receiver (also 0 in
  all 450 matrix runs and 108 key-cap runs).
- (e) 1.2-1.9 repairs per loss event (a repair can itself be lost); the
  longest freeze stayed within 2 round trips + 3 frames except where the
  repair key was lost too (375 ms at 100 ms RTT). With 300 ms RTT and 20%
  feedback loss: 709 ms worst, no storms.

Bitstream-only receiver, before the in-band detection below
(`--receiver bitstream`, burst5, 3 clips, LTR on / off): HEVC 0 / 2
mismatching frames (lost IDR), H.264 9 / 2 (lost LTR mark, lost IDR), AV1
14 / 9, VP9 8 / 5, AV2 4 / 10. Now see "In-band loss detection".

## In-band loss detection (2026-11-11)

Branch `loss-detect`. Each decoder refuses (`MissingReference`) a frame
whose reference it does not hold, from standard syntax only:

- **AV1:** with loss resilience the sequence header sets
  `frame_id_numbers_present_flag` (when, and the field lengths: "AV1
  frame-id cost" below). Every frame codes
  `current_frame_id`, every reference `delta_frame_id_minus_1`; the
  decoder checks the expected id against the slot's `RefFrameId` (§5.9.2,
  §6.8.2), keeps `RefValid` (`mark_ref_frames`, §7.20) and checks
  `display_frame_id`. dav1d and libaom check the same ids, so they refuse
  the same frames. References are bounded to 256 frames back
  (`nc_encoder::MAX_REFERENCE_AGE`; the LTR policy re-marks before that
  and does not recover from an older LTR).
- **HEVC:** key frames after the first are CRA pictures with an empty
  RPS (IDR only when the VPS/SPS change), so POC keeps counting: after a
  lost key the next pictures name its POC, which the receiver lacks
  (§8.3.2 "no reference picture"). Before, a POC restart at an IDR named
  POC 0..n pictures the receiver still held.
- **H.264:** `frame_num` is 8 bits (was 4); gaps are inferred even where
  the SPS does not allow them (an unintentional loss, §8.2.5.2); a
  repeated `frame_num` is a wrapped loss (a lost IDR after a picture with
  `frame_num` 1); the long-term index alternates from mark to mark
  (MMCO 2 + 4 + 6), so a lost mark leaves the new index empty instead of
  the old LTR answering for it; marks use indices 1 and 2, index 0 is the
  IDR's alone, and a gap through `frame_num` 0 (a lost IDR) drops it
  (`max_num_ref_frames` +1 so `MaxLongTermFrameIdx` 2 is allowed); a list modification naming nothing is a
  missing reference. Residual: an IDR lost right after a picture with
  `frame_num` 0 (1 in 256), and two consecutive lost marks before a key.
- **All decoders:** pictures before the first key (lost key or parameter
  sets) are `MissingKey`; malformed data stays `Corrupt`. HEVC no longer
  finishes a picture whose slice failed (it entered the DPB and later
  pictures decoded from it); a failed AV1 unit changes nothing.
- The losssim receiver reports a refused frame as lost when no loss
  report is pending (`lossloop.py`), so feedback works without the
  transport signal.

Signalling cost at c3262fe8 (AV1 since reduced and made conditional,
below), fixed QP, crowd 720p, 150 frames, keys every 2 s: AV1
+62 bits per frame (65 per inter frame: `idLen` + 7 x 8-bit deltas; +0.07%
at 2.9 Mbit/s, about +1.5 kbit/s or 0.25% at 600 kbit/s 24 fps); H.264 +6
bytes in total (the 4 extra `frame_num` bits mostly fall into the CABAC
alignment); HEVC +3 bytes (CRA POC and empty RPS). Streams decode
bit-exactly with dav1d, aomdec and ffmpeg (and the landing conformance
check: JM, HM).

### AV1 frame-id cost (2026-11-11, branch `av1-frameid`)

The ids cost 65 bits per inter frame, ~1.3% at 150 kbit/s (AV1 Faster
chart BD-J −39.1 → −38.4). Now:

- **Conditional** (`nc-av1` `configured_frame_ids`): on with a long-term
  reference (`ltr.interval` > 0), with `av1.frame_ids` 1 (C API / CLI
  `--param`, stream-fixed: no `nonbase.` value), and in `nanocodec
  session` (it returns loss feedback; `--param av1.frame_ids=0` turns them
  off). Otherwise off: default AV1 streams are byte-identical to c3262fe8^
  (checked: c3262fe8 + this change vs c3262fe8^, 2 clips x Default / Fast /
  Faster CBR, fixed QP flat and L1T3, 90 frames, all 10 identical).
  A C API caller that sends loss feedback without an LTR and has no RTP
  dependency descriptor sets `av1.frame_ids`.
- **Shortest delta length** (`obu.rs` `FrameIdLengths::for_reach`):
  `delta_frame_id_length` = ceil(log2(reach)), at least 2. The reach is
  `nc_encoder::reference_reach`: the structure's longest distance (its
  period: 1, 2, 4 frames) and, with an LTR, its age limit, now
  `min(MAX_REFERENCE_AGE, intra_period + 1)` per stream (`ltr.rs`
  `long_term_age_limit`, enforced by the policy's re-mark / recovery
  checks). Periodic keys refresh the LTR slot first, so the policy behaves
  exactly as before; only the field shrinks.
- **`idLen` stays 9** (`MIN_FRAME_ID_BITS`), not the legal minimum (delta
  length + 1): a receiver compares ids modulo 2^`idLen`, so a gap (lost
  plus refused frames) of a multiple of 2^`idLen` frames goes unnoticed.
  With 3-bit ids (flat stream) the AV1 `detect` rows without LTR at 100 ms
  one way showed 4 and 12 mismatching frames (burst5, uniform5); 9 bits
  push that to 512-frame gaps.
- **Bits per inter frame** (`idLen` + 7 x delta; key frames 9): flat or
  layered without LTR 9 + 7 x 2 = **23**; LTR with keys every 60 frames
  9 + 7 x 6 = **51**, every 64-127 frames 58, 128+ frames (the CLI default
  10 s) **65**. Without loss resilience: **0**. Seven deltas are
  unavoidable: the syntax codes one per `ref_frame_idx`, and short
  signalling needs order hints.
- Streams with ids decode bit-exactly in ours, dav1d and aomdec (flat with
  `av1.frame_ids`, CBR with LTR 15 / keys 60).
- **Decoder fix:** a failed AV1 unit now also restores `RefValid`
  (`decode_unit`): garbage whose header carried a random
  `current_frame_id` had marked every slot invalid (§7.20) before failing,
  so the next good frame was refused (`outcome_tests` AV1 garbage seed 7
  once the header layout changed).
- **`detect` study, AV1 rows** (16 configurations x 3 clips,
  `work/losssim/detect-av1-frameid.jsonl`): bitstream receiver equal to
  the transport receiver in every statistic, 0 mismatching frames, LTR on
  and off.
- **RTP receivers** should use the AV1 dependency descriptor (the
  transport signal, `FrameMetadata::references`) instead: it works for
  every codec and costs the stream nothing (`web/README.md`, `nc-web`
  `decode_frame`).

**Bitstream receiver vs transport receiver** (`python3 -m nceval.losssim
detect`, `work/losssim/detect.jsonl`; H.264 rows from the final binary,
`detect-h264.jsonl`): Default, flat, burst5 and uniform5, one-way 25 and
100 ms, 3 clips, 150 frames, 600 kbit/s; 12 runs per row. "Corrupt":
frames the decoder rejected as malformed (VP9/AV2 decoding from wrong
references run into invalid syntax).

| codec | LTR | receiver | PSNR-YUV | VMAF v1 | frozen % | resp. keys | recovery frames | mismatching frames | corrupt |
|---|---|---|---|---|---|---|---|---|---|
| h264 | off | bitstream | 30.03 | 54.0 | 24.0 | 9.6 | 0.0 | 0 | 0 |
| h264 | off | transport | 30.03 | 54.0 | 24.0 | 9.6 | 0.0 | 0 | 0 |
| h264 | 15 | bitstream | 30.75 | 57.7 | 23.6 | 3.5 | 5.4 | 0 | 0 |
| h264 | 15 | transport | 30.75 | 57.7 | 23.6 | 3.5 | 5.4 | 0 | 0 |
| hevc | off | bitstream | 30.80 | 58.3 | 25.5 | 10.2 | 0.0 | 0 | 0 |
| hevc | off | transport | 30.80 | 58.3 | 25.5 | 10.2 | 0.0 | 0 | 0 |
| hevc | 15 | bitstream | 31.35 | 61.3 | 24.8 | 3.1 | 6.4 | 0 | 0 |
| hevc | 15 | transport | 31.35 | 61.3 | 24.8 | 3.1 | 6.4 | 0 | 0 |
| av1 | off | bitstream | 31.42 | 59.9 | 25.7 | 10.6 | 0.0 | 0 | 0 |
| av1 | off | transport | 31.42 | 59.9 | 25.7 | 10.6 | 0.0 | 0 | 0 |
| av1 | 15 | bitstream | 31.85 | 62.0 | 24.3 | 5.3 | 4.3 | 0 | 0 |
| av1 | 15 | transport | 31.85 | 62.0 | 24.3 | 5.3 | 4.3 | 0 | 0 |
| vp9 | off | bitstream | 30.70 | 55.2 | 25.4 | 10.6 | 0.0 | 29 | 233 |
| vp9 | off | transport | 30.82 | 56.1 | 25.4 | 10.6 | 0.0 | 0 | 0 |
| vp9 | 15 | bitstream | 31.12 | 57.1 | 24.9 | 4.8 | 5.2 | 44 | 208 |
| vp9 | 15 | transport | 31.32 | 58.4 | 24.9 | 4.8 | 5.2 | 0 | 0 |
| av2 | off | bitstream | 31.57 | 60.7 | 24.9 | 10.2 | 0.0 | 112 | 142 |
| av2 | off | transport | 31.53 | 60.6 | 24.9 | 10.2 | 0.0 | 0 | 0 |
| av2 | 15 | bitstream | 31.97 | 63.1 | 25.3 | 4.7 | 4.8 | 65 | 200 |
| av2 | 15 | transport | 31.92 | 63.0 | 25.3 | 4.7 | 4.8 | 0 | 0 |

H.264, HEVC and AV1 with the stream alone now equal the transport
receiver in every statistic, with no mismatching frame. VP9 and AV2 show
wrong pictures after a loss without the transport signal (as expected:
no in-band syntax). The first H.264 pass still had 36 mismatching frames
(a lost key in an adaptive-layered stream with LTR: the T0 picture after
it named long-term index 0, still the receiver's previous IDR); fixed by
reserving index 0 for the IDR and dropping it on a gap through
`frame_num` 0.

## Decoder outcomes

`nc_common::outcome`: `FrameOutcome::{Decoded, Frozen {reason, report}}`
with `FreezeReason::{MissingReference, MissingKey, Corrupt}` (from
`DecodeError`; parsing errors are `Corrupt`, kept apart from the two
missing cases). `report` is the coded-frame index to pass to
`report_loss`: the missing reference when the transport's dependency
signal named it (`ReceivedFrames`, which also covers VP9/AV2), else the
refused frame itself (the encoder repairs everything a reported frame
depends on). Surfaced in:

- **Rust:** every decoder's `DecodeError`; `ReceivedFrames::receive`
  wraps any decoder.
- **C API:** `nc_decoder_create / decode / picture / destroy`
  (H.264, HEVC, AV1): `nc_decode_result {outcome, report_index}`, the
  picture stays the last decoded one while frozen; a frozen packet returns
  `NC_OK`.
- **Browser:** `BrowserDecoder.decode_frame(packet, index, references)`
  returns `DecodeOutcome {decoded, reason, report_index}` and never throws
  for stream problems; `decode()` still throws, the message starting with
  the reason. The demo player is loss-free and still uses `decode()`.
- **`nanocodec session`:** statuses `missing-reference`, `missing-key`,
  `corrupt` (was `error`).

Tests per codec (`nc-cli/src/outcome_tests.rs`: H.264, HEVC, AV1, VP9,
AV2; `nc-capi` ABI test for its three): a dropped key (`MissingKey`), a
dropped inter frame (`MissingReference`, in band for H.264/HEVC/AV1 and
with the dependency signal for all), a truncated frame (`Corrupt`, nothing
after it decodes wrongly) and random garbage (refused, and the next frame
still decodes exactly; garbage that happens to parse as a header naming a
reference the receiver lacks is refused as `MissingReference`).

## Matrix (`python3 -m nceval.losssim matrix`, 450 runs)

Every codec's Default and Fast, flat; loss none / burst2 / burst5 /
uniform5; one-way delay 25 / 100 ms (RTT 50 / 200); LTR 15 vs off; plus
L1T3 on burst5 / 25 ms. 3 pool clips (external_nyc_crowd_720p,
fit_pan_jaad_0127, fit_lowlight_police), 150 frames, 600 kbps (720p30
reference rate), seed 1, feedback lost at the forward model's rate.
Full tables: `python3 -m nceval.losssim table matrix`.

All codecs and both presets pooled (30 runs per row):

| loss | RTT ms | LTR | PSNR-YUV | VMAF v1 | MS-SSIM | frozen % | recovery ms | longest stall ms | resp. keys | recovery frames | recovery kbps |
|---|---|---|---|---|---|---|---|---|---|---|---|
| none | 50 | off | 34.55 | 76.5 | 0.9581 | 0.0 | – | 0 | 0.0 | 0.0 | 0 |
| burst2 | 50 | off | 33.32 | 71.6 | 0.9470 | 3.2 | 127 | 157 | 2.4 | 0.0 | 64 |
| burst2 | 50 | 15 | 33.80 | 73.7 | 0.9520 | 3.0 | 107 | 122 | 0.7 | 1.6 | 30 |
| burst2 | 200 | off | 33.29 | 71.9 | 0.9482 | 6.4 | 249 | 299 | 1.8 | 0.0 | 51 |
| burst2 | 200 | 15 | 33.60 | 72.9 | 0.9504 | 6.0 | 245 | 290 | 1.1 | 0.6 | 37 |
| burst5 | 50 | off | 32.51 | 65.6 | 0.9281 | 9.5 | 154 | 273 | 6.0 | 0.0 | 116 |
| burst5 | 50 | 15 | 33.28 | 69.6 | 0.9408 | 9.5 | 131 | 214 | 2.2 | 3.7 | 65 |
| burst5 | 200 | off | 32.16 | 64.2 | 0.9152 | 19.2 | 360 | 576 | 5.0 | 0.0 | 115 |
| burst5 | 200 | 15 | 32.62 | 66.5 | 0.9193 | 18.4 | 317 | 538 | 2.7 | 1.9 | 83 |
| uniform5 | 50 | off | 30.16 | 53.2 | 0.8933 | 24.3 | 153 | 346 | 17.0 | 0.0 | 271 |
| uniform5 | 50 | 15 | 30.56 | 56.3 | 0.9000 | 24.5 | 107 | 296 | 5.7 | 9.6 | 139 |
| uniform5 | 200 | off | 28.48 | 46.4 | 0.8320 | 47.3 | 393 | 870 | 12.9 | 0.0 | 248 |
| uniform5 | 200 | 15 | 28.78 | 47.7 | 0.8405 | 45.1 | 281 | 601 | 6.5 | 5.7 | 162 |

Per codec, burst5 (3 runs per cell, one seed: ±1 key is noise):

| codec | preset | RTT ms | LTR | PSNR-YUV | VMAF v1 | frozen % | resp. keys | recovery frames | recovery kbps |
|---|---|---|---|---|---|---|---|---|---|
| h264 | default | 50 | off | 31.77 | 63.4 | 10.0 | 5.7 | 0.0 | 143 |
| h264 | default | 50 | 15 | 32.96 | 69.0 | 11.1 | 1.3 | 5.7 | 77 |
| h264 | default | 200 | off | 31.58 | 62.4 | 16.7 | 4.7 | 0.0 | 120 |
| h264 | default | 200 | 15 | 31.58 | 62.9 | 20.7 | 1.7 | 2.0 | 84 |
| h264 | fast | 50 | off | 31.36 | 60.5 | 8.4 | 5.0 | 0.0 | 108 |
| h264 | fast | 50 | 15 | 32.57 | 67.9 | 10.9 | 1.3 | 4.3 | 70 |
| h264 | fast | 200 | off | 30.79 | 60.0 | 21.1 | 5.0 | 0.0 | 137 |
| h264 | fast | 200 | 15 | 31.48 | 63.3 | 17.1 | 3.0 | 2.0 | 101 |
| hevc | default | 50 | off | 32.46 | 66.4 | 10.0 | 6.0 | 0.0 | 95 |
| hevc | default | 50 | 15 | 33.48 | 71.1 | 10.4 | 2.0 | 4.0 | 64 |
| hevc | default | 200 | off | 32.10 | 64.0 | 20.0 | 4.7 | 0.0 | 89 |
| hevc | default | 200 | 15 | 32.73 | 66.8 | 18.9 | 1.7 | 2.7 | 39 |
| hevc | fast | 50 | off | 32.39 | 66.3 | 9.3 | 6.3 | 0.0 | 98 |
| hevc | fast | 50 | 15 | 33.20 | 70.3 | 8.7 | 2.0 | 3.7 | 61 |
| hevc | fast | 200 | off | 32.00 | 63.4 | 19.3 | 5.3 | 0.0 | 105 |
| hevc | fast | 200 | 15 | 32.56 | 66.4 | 17.1 | 2.3 | 2.3 | 57 |
| av1 | default | 50 | off | 33.18 | 68.1 | 10.9 | 6.7 | 0.0 | 117 |
| av1 | default | 50 | 15 | 34.41 | 73.7 | 9.6 | 2.0 | 4.3 | 53 |
| av1 | default | 200 | off | 32.98 | 67.2 | 18.2 | 5.0 | 0.0 | 113 |
| av1 | default | 200 | 15 | 33.41 | 69.4 | 17.1 | 3.3 | 1.3 | 100 |
| av1 | fast | 50 | off | 32.57 | 67.5 | 8.9 | 5.7 | 0.0 | 112 |
| av1 | fast | 50 | 15 | 32.82 | 69.2 | 7.6 | 3.0 | 2.0 | 60 |
| av1 | fast | 200 | off | 32.11 | 64.7 | 18.2 | 5.0 | 0.0 | 121 |
| av1 | fast | 200 | 15 | 32.61 | 67.7 | 18.2 | 3.3 | 1.7 | 107 |
| vp9 | default | 50 | off | 32.78 | 65.8 | 8.4 | 6.3 | 0.0 | 118 |
| vp9 | default | 50 | 15 | 33.24 | 67.9 | 10.7 | 3.0 | 4.0 | 84 |
| vp9 | default | 200 | off | 32.23 | 63.5 | 19.3 | 5.3 | 0.0 | 112 |
| vp9 | default | 200 | 15 | 32.89 | 66.9 | 17.1 | 3.3 | 1.3 | 97 |
| vp9 | fast | 50 | off | 32.31 | 64.0 | 9.6 | 6.0 | 0.0 | 121 |
| vp9 | fast | 50 | 15 | 32.69 | 67.0 | 8.0 | 2.0 | 3.3 | 56 |
| vp9 | fast | 200 | off | 32.08 | 64.0 | 18.2 | 5.0 | 0.0 | 116 |
| vp9 | fast | 200 | 15 | 32.72 | 67.0 | 17.1 | 3.3 | 1.3 | 105 |
| av2 | default | 50 | off | 33.44 | 69.4 | 8.0 | 6.0 | 0.0 | 122 |
| av2 | default | 50 | 15 | 34.16 | 73.1 | 8.2 | 2.3 | 3.3 | 60 |
| av2 | default | 200 | off | 33.08 | 67.8 | 19.3 | 5.3 | 0.0 | 117 |
| av2 | default | 200 | 15 | 33.39 | 69.0 | 19.8 | 3.3 | 1.7 | 89 |
| av2 | fast | 50 | off | 32.80 | 64.3 | 11.8 | 6.3 | 0.0 | 126 |
| av2 | fast | 50 | 15 | 33.26 | 66.6 | 10.2 | 3.0 | 2.7 | 68 |
| av2 | fast | 200 | off | 32.61 | 64.7 | 21.1 | 5.0 | 0.0 | 119 |
| av2 | fast | 200 | 15 | 32.88 | 65.9 | 21.1 | 2.0 | 3.0 | 55 |

L1T3 (burst5, 25 ms, all codecs): LTR off 32.86 dB / VMAF 67.0 / 9.2%
frozen / 5.9 keys; LTR on 33.20 / 68.9 / 9.8% / 2.4 keys + 4.1 recovery
frames. Flat at the same settings: 32.51 / 65.6 / 9.5% and 33.28 / 69.6 /
9.5%.

Packets per frame (Default, uncapped keys; 720p30 reference rates scaled
to each clip; matrix and start-up runs):

| codec | kbps | inter mean / median / p95 / max | key mean / max | first key kB |
|---|---|---|---|---|
| h264 | 350 | 1.66 / 1.0 / 4.2 / 27 | 18.6 / 31 | 22.8 |
| h264 | 600 | 2.27 / 1.3 / 6.1 / 33 | 24.4 / 44 | 37.3 |
| h264 | 1000 | 3.44 / 1.8 / 10.7 / 52 | 41.9 / 79 | 56.9 |
| hevc | 350 | 1.72 / 1.0 / 4.6 / 31 | 18.3 / 31 | 22.6 |
| hevc | 600 | 2.32 / 1.6 / 5.9 / 47 | 20.4 / 35 | 36.1 |
| hevc | 1000 | 3.78 / 2.4 / 11.8 / 71 | 41.8 / 54 | 55.6 |
| av1 | 350 | 1.63 / 1.3 / 3.5 / 21 | 19.4 / 28 | 24.6 |
| av1 | 600 | 2.27 / 1.7 / 5.1 / 34 | 23.1 / 42 | 39.8 |
| av1 | 1000 | 3.72 / 2.8 / 10.5 / 30 | 46.2 / 64 | 61.8 |
| vp9 | 600 | 2.25 / 1.7 / 5.2 / 27 | 22.5 / 45 | 41.9 |
| av2 | 600 | 2.23 / 1.6 / 5.6 / 44 | 23.7 / 48 | 43.9 |

At 350 kbps the median inter frame is one packet; at 1 Mbps two to three.
Keys are 10-20x an inter frame: 20 packets at 350 kbps, 40-50 at 1 Mbps.

What it says:

- **LTR pays in quality and bits, not in freeze time.** At burst5 / 50 ms
  RTT: +0.8 dB PSNR-YUV, +4 VMAF, responses 6 keys → 2.2 keys + 3.7
  recovery frames, recovery spend 116 → 65 kbps. The freeze is the same
  (9.5%): it is set by detection + one round trip, whatever repairs it.
  At 200 ms RTT the gain halves (the one-slot LTR is unacknowledged for
  longer, more repairs fall back to keys; see the LTR sweep).
- **Freeze time ≈ loss events × (RTT + a frame or two).** 5% uniform loss
  at 200 ms RTT freezes 45-47% of the time with either repair; only fewer
  loss events (FEC, smaller frames) or not freezing (concealment) would
  change that. Temporal layers did not reduce freezes here: at 600 kbps
  the T0 frames are the big ones and most lost packets belong to them.
- Default vs Fast behave alike; codecs differ by their clean quality, not
  in resilience.

## LTR interval (`python3 -m nceval.losssim ltr`, 144 runs)

H.264, HEVC, AV1 Default, burst5, 3 clips × 2 seeds, interval 0 (off) /
15 / 30 / 60 frames:

| RTT ms | LTR | PSNR-YUV | VMAF v1 | MS-SSIM | frozen % | resp. keys | recovery frames | recovery frame kB | recovery kbps |
|---|---|---|---|---|---|---|---|---|---|
| 50 | off | 32.53 | 66.9 | 0.9312 | 9.1 | 5.9 | 0 | – | 128 |
| 50 | 15 | 33.23 | 70.4 | 0.9424 | 10.7 | 1.9 | 4.3 | 3.8 | 64 |
| 50 | 30 | 33.41 | 71.1 | 0.9433 | 10.7 | 0.6 | 6.1 | 4.4 | 48 |
| 50 | 60 | 33.47 | 71.2 | 0.9435 | 10.4 | 0.5 | 5.8 | 4.8 | 43 |
| 200 | off | 32.01 | 64.5 | 0.9208 | 20.9 | 4.6 | 0 | – | 105 |
| 200 | 15 | 32.36 | 66.2 | 0.9216 | 21.3 | 2.4 | 2.0 | 3.4 | 74 |
| 200 | 30 | 32.65 | 67.4 | 0.9284 | 20.2 | 1.3 | 3.0 | 4.3 | 55 |
| 200 | 60 | 32.65 | 67.3 | 0.9282 | 20.7 | 1.0 | 3.4 | 5.2 | 51 |

The one-slot window shows: at 15 frames a third to half of the repairs
are still keys (the newest mark unacknowledged), at 30-60 frames few are,
while a recovery frame from a 2 s old LTR costs only ~1 kB more. **Use
`ltr.interval` ≈ 1 s (30 at 30 fps) or more**, at least several RTTs;
two LTR slots would get the remaining keys too.

## Requested-key cap (tried, not landed)

A cap on keys sent in response to a loss (`rate.requested_key_cap_buffer`,
0.1 / 0.2 of the 1 s buffer; H.264, HEVC, AV1; burst5 and uniform5 at
200 ms RTT; LTR on and off; 108 runs). Keys shrank from 15-20 kB to 6-7
kB and mean recovery time fell 10-40%, but frozen time did not change and
quality fell: at 0.1, PSNR-YUV −0.2..−0.6 dB, VMAF −1.7..−4.1 (the viewer
watches the coarse key and its refinement); at 0.2 about half that. It
saves 15-35 kbps, which nothing spent. Removed again.

## Start-up through loss (`python3 -m nceval.losssim startup`, 1368 runs)

The first key must arrive whole, and every retry is another big key. H.264,
HEVC, AV1 Default; 3 clips × 4 seeds per row (36 runs); 60 frames (2.5 s
at 24 fps); 50 ms one-way delay (RTT 100 ms), feedback lost at the forward
rate; LTR 15 (no acknowledged LTR at start, so every repair is a key);
PSNR-only scoring. "First good picture": PSNR-Y within 2 dB of the run's
settled level. Arms (all standard, no custom syntax):

- **baseline**: today's start (first key with its 2.5x boost);
- **keycap0.25 / keycap0.1** (a): every key, the first and those answering
  a loss, at most 0.25 / 0.1 of the 1 s buffer (`rate.key_cap_buffer`,
  `rate.first_key_boost_scale=1`); quality then rises through the P
  frames (the startup cadence);
- **rtx** (c): NACK + RTX in the transport, up to 3 rounds of one RTT;
- **keycap0.1+rtx**.

| kbps | loss | start | key packets | first picture ms mean / p90 / max | first good picture ms mean / p90 | keys sent before it | PSNR-YUV, first 2.5 s |
|---|---|---|---|---|---|---|---|
| 350 | burst2 | baseline | 20 | 0 / 0 / 0 | 15 / 0 | 1.00 | 32.51 |
| 350 | burst2 | keycap0.25 | 9 | 0 / 0 / 0 | 114 / 334 | 1.00 | 31.82 |
| 350 | burst2 | keycap0.1 | 4 | 0 / 0 / 0 | 115 / 334 | 1.00 | 31.44 |
| 350 | burst2 | rtx | 20 | 0 / 0 / 0 | 10 / 0 | 1.00 | 32.62 |
| 350 | burst2 | keycap0.1+rtx | 4 | 0 / 0 / 0 | 115 / 334 | 1.00 | 31.51 |
| 350 | burst5 | baseline | 20 | 21 / 125 / 125 | 36 / 125 | 1.17 | 31.64 |
| 350 | burst5 | keycap0.25 | 9 | 21 / 125 / 125 | 112 / 334 | 1.17 | 31.21 |
| 350 | burst5 | keycap0.1 | 4 | 10 / 0 / 125 | 100 / 334 | 1.08 | 30.65 |
| 350 | burst5 | rtx | 20 | 21 / 125 / 125 | 27 / 125 | 1.00 | 32.02 |
| 350 | burst5 | keycap0.1+rtx | 4 | 10 / 0 / 125 | 125 / 334 | 1.00 | 31.02 |
| 350 | burst10 | baseline | 20 | 109 / 125 / 1210 | 118 / 125 | 1.56 | 30.10 |
| 350 | burst10 | keycap0.25 | 9 | 49 / 125 / 250 | 142 / 375 | 1.39 | 30.35 |
| 350 | burst10 | keycap0.1 | 4 | 10 / 0 / 125 | 89 / 334 | 1.08 | 29.72 |
| 350 | burst10 | rtx | 20 | 105 / 167 / 1293 | 120 / 167 | 1.06 | 30.39 |
| 350 | burst10 | keycap0.1+rtx | 4 | 14 / 0 / 250 | 133 / 459 | 1.00 | 29.94 |
| 1000 | burst2 | baseline | 49 | 18 / 100 / 200 | 18 / 100 | 1.17 | 35.24 |
| 1000 | burst2 | keycap0.25 | 22 | 14 / 0 / 200 | 107 / 334 | 1.14 | 34.90 |
| 1000 | burst2 | keycap0.1 | 10 | 0 / 0 / 0 | 126 / 334 | 1.00 | 34.40 |
| 1000 | burst2 | rtx | 49 | 17 / 125 / 133 | 17 / 125 | 1.00 | 35.70 |
| 1000 | burst2 | keycap0.1+rtx | 10 | 0 / 0 / 0 | 139 / 459 | 1.00 | 34.96 |
| 1000 | burst5 | baseline | 49 | 92 / 250 / 501 | 113 / 250 | 1.78 | 33.40 |
| 1000 | burst5 | keycap0.25 | 22 | 35 / 125 / 200 | 79 / 209 | 1.31 | 33.65 |
| 1000 | burst5 | keycap0.1 | 10 | 21 / 125 / 125 | 110 / 250 | 1.17 | 33.01 |
| 1000 | burst5 | rtx | 49 | 69 / 200 / 250 | 69 / 200 | 1.00 | 34.36 |
| 1000 | burst5 | keycap0.1+rtx | 10 | 24 / 125 / 250 | 227 / 584 | 1.00 | 33.74 |
| 1000 | burst10 | baseline | 49 | 291 / 501 / 1502 | 303 / 834 | 2.75 | 30.58 |
| 1000 | burst10 | keycap0.25 | 22 | 111 / 250 / 834 | 186 / 375 | 1.81 | 31.72 |
| 1000 | burst10 | keycap0.1 | 10 | 49 / 125 / 250 | 163 / 667 | 1.39 | 31.63 |
| 1000 | burst10 | rtx | 49 | 187 / 333 / 792 | 218 / 333 | 1.06 | 31.84 |
| 1000 | burst10 | keycap0.1+rtx | 10 | 81 / 417 / 417 | 236 / 667 | 1.00 | 31.42 |
| 1000 | uniform5 | baseline | 49 | 326 / 501 / 1042 | 378 / 834 | 3.47 | 29.00 |
| 1000 | uniform5 | keycap0.25 | 22 | 162 / 300 / 1251 | 177 / 300 | 2.39 | 29.96 |
| 1000 | uniform5 | keycap0.1 | 10 | 82 / 250 / 300 | 158 / 300 | 1.72 | 30.18 |
| 1000 | uniform5 | rtx | 49 | 182 / 333 / 708 | 182 / 333 | 1.00 | 31.80 |
| 1000 | uniform10 | baseline | 49 | 859 / 1333 / 2500 | 923 / 1460 | 8.19 | 23.85 |
| 1000 | uniform10 | keycap0.25 | 22 | 906 / 1502 / 2294 | 911 / 1502 | 8.25 | 23.96 |
| 1000 | uniform10 | keycap0.1 | 10 | 155 / 375 / 751 | 161 / 400 | 2.33 | 27.75 |
| 1000 | uniform10 | rtx | 49 | 432 / 709 / 1251 | 537 / 1000 | 1.00 | 29.03 |

(b), a gradual-refresh start, was not built: HEVC, AV1, VP9 and AV2
decoders (ours, browsers', the reference ones) start decoding only at an
IRAP / key frame, and an H.264 recovery-point start is not something
WebCodecs or our decoder accept. The keycap0.1 arm is the conformant
equivalent in bits: one ~4-10 packet key, the picture refined by the next
frames.

What it says:

- **At ≤ 5% burst loss the start is not a problem**: ≤ 0.1 s mean, ≤ 0.25
  s p90 to the first picture with today's keys, 1.0-1.8 keys sent. Capping
  the key only makes the first *good* picture later (+0.1 s); keycap0.1
  costs 0.4-1.1 dB over the first 2.5 s.
- **Large keys on bad links storm**: 1 Mbps (49-packet keys) at 10% burst:
  2.75 keys sent, first picture 0.29 s mean, 1.5 s worst; at 5% uniform
  3.5 keys, 0.33 s / 1.0 s; at 10% uniform 8.2 keys, 0.86 s mean, 2.5 s
  worst, 3% of starts with no picture in 2.5 s.
- **RTX fixes the storm** (always 1.0-1.06 keys) and gives the best first
  good picture up to 5% loss; it costs round trips on the worst links
  (10% uniform: 0.43 s mean, 1.25 s worst).
- **A capped key starts fastest on bad links**: keycap0.1 at 10% uniform:
  first picture 0.16 s mean, 0.75 s worst, 2.3 keys, and +3.9 dB over the
  first 2.5 s (the baseline spent them re-sending keys). keycap0.25 did not
  help at 10% uniform (22 packets is still too many).
- Combining cap and RTX was not better than either alone here.

**Recommendation.** Encoder default unchanged: a smaller first key loses
at the loss rates we expect and costs clean-start quality (an all-keys cap
also lost 2-11% BD on crowd in the earlier rate-control screens). Run NACK
+ RTX in the transport by default (WebRTC does): it removes key storms at
every loss rate and is free when nothing is lost. Where the link is known
to be bad (≥ 10% loss, or ≥ 5% uniform with keys of ~50 packets), the
application should set `rate.key_cap_buffer` 0.1 with
`rate.first_key_boost_scale` 1. An encoder-side version of that (a key cap
driven by the loss rate the receiver reports) is the natural next step.

## Intra refresh after a dropped frame (2026-11-15)

Probe: a 194x98 panning texture, 40 frames at fixed qindex 120,
`--intra-refresh 5`, frame 12 removed from the IVF, each stream decoded by
two standard decoders against our reconstruction. VP9 and AV2 had accepted
`--intra-refresh` silently since they moved to the shared block path (the
engine's picture-pipeline guard was dead, audit 2026-11-15 §6.2):

- VP9: vpxdec refuses every frame after the gap ("keyframe / intra-only
  frame required"); FFmpeg decodes them at 12-15 dB PSNR and never
  recovers (backward-adapted frame contexts, `use_prev_frame_mvs`).
- AV2: avmdec outputs nothing after the gap.
- AV1 (supported): dav1d and aomdec also stop at the gap, since inter
  frames load the CDFs their reference saved. AV1's refresh recovers a
  decoder whose reference *pictures* are wrong (the decoder tests'
  `corrupt_references`), not a dropped frame in a standard decoder.

The engine now refuses intra refresh unless the backend opts in
(`CodecBackend::INTRA_REFRESH`: H.264, HEVC, AV1, VVC); VP9 and AV2
refuse it (`nc-cli` `intra_refresh_cli`). Making them recover needs
error-resilient inter frames under refresh (VP9) or `primary_ref_frame`
none (AV2), a bit cost not worth paying while refresh is low priority.

## VVC LTR; intra refresh with layers and with LTR (2026-11-27)

- **VVC LTR** (`nc-vvc` `references.rs`): the long-term slot's picture stays
  listed (inactive) in every picture's RPL0 (a long-term entry since the
  section below); a recovery picture lists it alone. No TMVP on a recovery picture (the long-term slot
  keeps no motion field). Our own decoder's fast path now accepts POC gaps
  (lost pictures) instead of refusing them.
- **Intra refresh with fixed temporal layers** (`nc-encoder` `refresh.rs`,
  `Encoder::encode`): the sweep advances on base-layer frames only, over
  `ceil(period / mini-GOP)` of them (at least two). Upper-layer frames code no
  window: nothing in the base layer predicts from them, so they are clean once
  the base layer is.
- **Intra refresh with LTR**: a recovery frame restarts the sweep (a receiver
  that never lost a frame may hold the LTR partly dirty).
- Checked in `tools/ci/realuse_conformance.sh`, which now covers VVC (VVdeC +
  ffmpeg) and VP9 (vpxdec + ffmpeg) too; the resilience matrix is in
  docs/FAQ.md.

## LTR as a long-term reference picture in HEVC and VVC (2026-11-27)

Owner decision: signal the LTR with the standards' long-term mechanism, not
as an inactive short-term entry. Engine behaviour is unchanged (which picture
is held, when it recovers); only the syntax and the motion-vector rules that
follow from it changed.

- **HEVC** (`nc-hevc` `headers.rs` `KeptSlot`, `LongTermEntry`; `backend.rs`
  `long_term_set`): with `ltr.interval` the SPS sets
  `long_term_ref_pics_present_flag` (`num_long_term_ref_pics_sps` 0) and each
  slice codes the LTR as `num_long_term_pics` 1, `poc_lsb_lt`,
  `used_by_curr_pic_lt_flag` (1 on a recovery picture), and
  `delta_poc_msb_present_flag` / `delta_poc_msb_cycle_lt` only once the
  picture is a whole LSB cycle back (§7.3.6.1, §7.4.7.1; within one cycle no
  picture of `setOfPrevPocVals` can share its LSBs). CRA slices code
  `num_long_term_pics` 0. The second reference (`refs.second`) stays a
  short-term entry (`KeptSlot::ShortTerm`), its 16-bit LSBs when held
  unchanged.
- **VVC** (`nc-vvc` `references.rs`, `headers.rs` `write_reference_list`):
  `sps_long_term_ref_pics_flag` 1; every RPL0 entry codes `st_ref_pic_flag`,
  the LTR entry's `poc_lsb_lt` follows the list (`ltrp_in_header_flag` is
  inferred 1 for a local list), `delta_poc_msb_cycle_present_flag` 0
  (H.266 §7.3.9, §7.3.10, §7.4.11, §8.3.2). The POC LSBs go back to 8 bits
  with an LTR (they were 16 only for it); a held second reference keeps 16.
- **When the LTR is long-term:** the pictures right after a mark predict
  from it as their short-term reference (and a T0 picture keeps it as T0),
  so it is a short-term entry until no short-term entry names it; then it is
  long-term and stays so (§8.3.2: no return to short-term) until a key frame
  empties the sets. A recovery picture names it long-term (it replaces
  slot 0).
- **Long-term MV rules** (HEVC §8.5.3.2.7-8, H.266 §8.5.2.12): a long-term
  reference is never scaled, and a temporal (or HEVC spatial AMVP) candidate
  is unavailable when exactly one of its reference and the target is
  long-term; an unavailable bottom-right collocated candidate falls back to
  the centre one. The encoders keep, with each saved motion field, which of
  its references were long-term (`collocated.rs` `ListKinds`, VVC
  `ActiveReferences::long_term`). In our streams this drops the temporal
  candidate on an HEVC recovery picture (its collocated picture, the LTR, points
  at short-term pictures) and on the picture after a recovery picture in both
  codecs (its collocated vectors point at the LTR); VVC codes recovery
  pictures without TMVP, as before.
- **Decoders:** HEVC's (one path) already handled long-term pictures. VVC's
  own-stream path reads `st_ref_pic_flag` / `poc_lsb_lt` (no MSB cycle in our
  streams); layered streams go to the general path, which already did.
  Tests: `nc-hevc` `long_term_reference_recovers_*`, new `nc-vvc` `ltr_tests`
  (flat = own path, two and three layers = general path, and an LTR 140
  frames back, beyond what 8-bit LSBs reach as a short-term entry).

Checked: `preset_identity` HEVC + VVC 108/108 streams identical (LTR is off
in every preset). `landing_conformance.py --codecs hevc,vvc --param
ltr.interval=4`: 122/122 streams bit-exact (HM + ffmpeg, VVdeC + ffmpeg,
ours). `realuse_conformance.sh hevc vvc`: every stream bit-exact in every
decoder, all LTR/loss rows (flat, L1T2, L1T3, with intra refresh) recover
with an inter frame; the 6 failures are the known resize key-position
expectation (`0 10 18`, pre-existing, see above).

Bit effect (gate builds 0dc748fb9 vs this change; 3 clips: base_clip1 720p,
bdd100k 720p, antare 540p; 150 frames, `--ltr-interval 30`, keys off,
`--simulate-loss 100` or no loss; CBR 600 kbit/s and `--qp 32`):

| | HEVC | VVC |
|---|---|---|
| header bits, fixed QP, no loss (whole stream, all 3 clips) | +29 B (+0.19 B/frame) | −136 B (−0.91 B/frame) |
| same, CBR | −144 … +33 B | −181 … +13 B |
| recovery frame, fixed QP | +4, +16, −80 B (0.2-0.6 %) | −1 B each |
| frame after recovery, fixed QP | −11, −8, +23 B | +3, +10, −58 B |
| whole stream with the loss | −0.06 … +0.11 % | −0.12 … +0.08 % |

HEVC's header grows a little (`num_long_term_pics` + 8-bit `poc_lsb_lt` +
flags, against a short-term delta); VVC's shrinks by about a byte a picture
(8-bit instead of 16-bit POC LSBs, less the long-term entry). Differences in
the recovery frame (HEVC: no temporal candidate from the long-term
collocated picture) and the frame after it (both codecs: no temporal
candidate pointing at the long-term picture) are within ±1-2 % per frame and
of either sign; the frames after them diverge, so whole-stream totals with
a loss move by at most ±0.12 %, noise-sized. Per-frame sizes:
`~/nanocodec-data/scratch/lt-sizes.csv` (not kept).

## Summary and next steps

- Works: closed loop for all five codecs, Default and Fast, LTR and
  key-only recovery, temporal layers, delayed and lost feedback, RTX; no
  decoded frame ever differed from the encoder's reconstruction with the
  transport receiver (2,100+ runs).
- Fixed: HEVC decoding from a grey stand-in after a loss; key storms from
  repeated / late loss reports; no dependency signal for AV1/VP9/AV2;
  H.264, HEVC and AV1 decoders now detect a loss from the stream alone,
  and every front end reports one per-frame outcome.
- Use LTR with an interval ≥ 1 s; it buys +0.5-1.2 dB and halves recovery
  bits at 2-5% loss. Freeze time is RTT-bound either way.
- Next (by value): two LTR slots (removes the keys left in the
  one-RTT-after-mark window); the web player using `decode_frame` with
  loss feedback (the dependency signal is required for VP9/AV2); a
  loss-driven key cap.
