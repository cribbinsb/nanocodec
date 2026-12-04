# Handoff: real-deployment features ("realuse")

Out-of-band features a live-camera deployment needs, beyond compression.
Status 2026-11-08 (second realuse agent): LTR + loss feedback in all three
codecs, with flat, L1T2 and L1T3 structures; intra-refresh geometry fixed
(exact-period sweeps, smallest-block columns; refresh itself is low
priority now); mid-stream reconfiguration of rate, resolution and frame
rate (Rust API, C API, CLI). Details in the sections below.

Every feature is opt-in: with default settings streams are byte-identical to
before (checked against the previous build on crowd 720p, all codecs, with
intra period 10, two temporal layers, CBR 800k and the Fast presets).
Conformance of the opt-in paths: `tools/ci/realuse_conformance.sh` (JM/HM/
aomdec/dav1d/ffmpeg plus our own decoder, all bit-exact against the
reconstruction).

## Camera input formats (landed)

- `nc_common::RawFrame`: borrowed 8-bit 4:2:0 frames, I420 / YV12 / NV12,
  each plane with its own stride (V4L2, Android, AVFoundation, WebCodecs
  layouts). Dimensions are the visible size; odd sizes round chroma up.
  The frame-size agent builds visible-size/padding on this (one input type).
- `Encoder::encode_raw(&RawFrame)` reads the frame in place for the
  duration of the call and keeps nothing of it (docs/handoff/zero-copy-input.md;
  the `source_mut()` buffer it once converted into is removed). NV12 chroma
  is split a 32-row band at a time by `Dsp::deinterleave_uv` (nc-dsp
  `convert` family; scalar, AVX2, NEON, SIMD128; checkasm-verified).
- CLI `--input-format i420|yv12|nv12` (packed files). NV12/YV12 give
  byte-identical streams to the same I420 input.
- Kernel cost per 64x32 chroma block: AVX2 92 ns (scalar 2.2 µs) on the
  5950X; NEON = auto-vectorised scalar = 205 ns on the Orin.

## Colour signalling (landed)

- `EncoderConfig::colour: ColourInfo` (`nc_common::colour`): optional
  primaries/transfer/matrix (ISO/IEC 23091-2 code points; presets BT709,
  BT601_525, BT601_625) and full/limited range. Default: nothing signalled.
- Written as: H.264 VUI `video_signal_type` (§E.1.1; the VUI already
  existed for timing); HEVC SPS VUI (§E.2.1, present only when colour is
  set); AV1 `color_config()` description and `color_range` (§5.5.2).
  `video_format` is 5 (unspecified). The identity matrix is rejected
  (`ConfigError::Colour`): it needs 4:4:4.
- Our decoders parse it and expose `Decoder::colour()` (all three codecs,
  so the WASM path has it too); they do not convert samples (decoders output
  YUV; the RGB conversion belongs to the renderer).
- CLI `--colour bt709|bt601|bt601-625|P,T,M`, `--range full|limited`.
  ffprobe reports the signalled values (checked in the conformance script).

## Timestamps and variable frame rate (landed)

- `Encoder::encode_at` / `encode_raw_at` take the
  capture time in microseconds; `FrameMetadata::timestamp_us` carries it
  to the packet (untimed frames: previous + one nominal duration, from 0).
- Rate control budgets each frame for the time since the previous frame
  (`RateController::set_frame_interval`: per-frame `frame_fps` replaces
  `fps` in the uniform budget, peak allowance and buffer drain; the
  measured bitrate is bits / elapsed time). Intervals are clamped to
  [1 ms, 1 s] (`timeline.rs`): repeated/backward stamps never mean zero
  time, and a capture stall banks at most one second. Untimed frames use
  the nominal arithmetic exactly (byte-identical CBR streams).
- Measured (crowd 720p, 90 frames, 600 kbps, `--fps 30`): timestamps at
  15 fps code 612/611/619 kbps (H.264/HEVC/AV1) over the real 6 s, i.e.
  twice the bytes of the nominal run; a camera dropping two frames in ten
  codes 618/621/630 kbps over its 3.5 s.
- Signalling: `StreamSignal::timing` (`TimingSignal`): `Nominal` (default,
  historical headers: H.264 fixed-rate VUI timing, nothing in HEVC/AV1),
  `Constant` (HEVC VUI timing with POC proportional to time, AV1
  `timing_info` with equal picture interval), `Variable` (H.264
  `fixed_frame_rate_flag` 0; HEVC/AV1 timing without a constant interval).
  Our decoders accept all of these.
- `EncoderConfig::signal: StreamSignal { colour, timing }` groups the
  informative header options (one config field instead of one per option).
- CLI: `--timestamps FILE` / `--timestamps-out FILE` in mkvmerge "timestamp
  format v2" (ms per frame; mkvmerge muxes the VFR stream with it),
  `--timing nominal|constant|variable` (timestamped input defaults to
  variable). AV1 IVF switches to a microsecond time base and carries the
  input times as packet pts; Annex-B has no timestamps, use the v2 file.
- Gotcha: ffmpeg decodes a VFR stream as CFR unless `-fps_mode
  passthrough` (it duplicates frames into timestamp gaps).

## Encoder-side frame dropping (landed)

- `RateControlConfig::frame_drop` (default off; CLI `--frame-drop`). Before
  analysis, `RateController::should_drop(protected)` predicts the frame at
  the maximum quantizer (costliest observed inter model × last inter
  complexity) and drops it when it, plus the `protected` lower-layer frames
  that must follow before the next droppable one, would overflow either
  leaky bucket after its drain: the peak-rate one (VBV) or a target-rate
  one (what a strict-CBR receiver holds; added on the rate-control agent's
  request, read only by frame dropping). Below the maximum quantizer nothing is
  dropped. Keys (periodic or requested) and referenced frames never are.
- A drop emits nothing (`metadata.dropped`, empty `data`); `select()` and
  `feedback()` are not called (models untouched); `drop_frame()` drains
  the buffer and target debt for the interval. Flat chain: the coded index
  does not advance (frame_num/POC contiguous). Layered: only top-layer
  (non-reference) frames drop and the index advances, so the pattern is
  kept: it is partial sub-stream extraction. HEVC POC is now derived from
  the frame index (was a picture counter; identical without drops).
- Measured (crowd/pan 720p, 150 frames, 150 kbps target = peak, 1 s
  buffer): flat H.264 302→183 kbps, overflows 111→10, 71 frames dropped;
  HEVC 243→179 / 84→4; AV1 258→180 / 89→8. The remaining excess over the
  5 s run is the 150 kbit initial buffer fill the leaky bucket allows.
  With three temporal layers only top-layer frames can drop: H.264
  347→236 kbps, 118→41 overflows. With the default peak (2× target) the
  target-rate bucket now drives the drops: crowd 150 kbps H.264/HEVC/AV1
  183/179/180 kbps with 0 peak overflows (before it: no drops at all).
- Conformance: three dropped-frame cases per codec (flat, L1T2, L1T3) in
  `realuse_conformance.sh`; unit tests in rate control, structure and the
  HEVC decoder.

## Frame hold (landed 2026-11-11, default on)

- An input frame that would not change the picture is not coded at all
  (`nc-encoder` `hold.rs`, `hold.*` parameters, default on in every preset):
  `metadata.held`, empty `data`, nothing sent; the decoder keeps showing
  the last picture. It takes no place: no frame index, no rate-control
  `select`/`feedback`, no layer-pattern, key-period, LTR or analysis step.
  Only time passes: rate control drains the buffers for the held interval
  and repays its share of a key's loan, but does not credit its inter
  budget to the debt at once: the coded frames that follow spend it, over
  a running mean of 8 coded frames (`RateController::hold_frame`,
  `held_budget`), so the frame after a hold is budgeted like any other and
  a steady repeat (every other frame) settles at two frames' budget per
  coded frame. At fixed QP the stream is byte for byte the one for the
  input without the repeats (`frame_hold.rs`, all six codecs); under CBR it
  differs only by that spreading (sizes within 5% in the test).
- **Recurrence (2026-11-11, held-out fix).** A repeat is held only if
  another came at most `hold.recur_frames` (8) inputs before it. Many clips
  duplicate their first frame; holding that repeat after the first key
  shifts rate control and lost AV1 J_real on five of six held-out
  `broad_independent_v1` clips with one (`cevo_indoor_night` 6.3%,
  `nyc_crowd` 3.8%). Repeat sources lose only their first hold
  (`cevo_outdoor_crowd`, every 4th frame: +0.4% vs +2.8% with hold off).
  AV1 pool levels: L1 -0.04%, L2 -0.03%, L3 -0.08% [-0.20, +0.04] BETTER.
  - History: the first version gave the next frame an interval covering
    the held one; after an exact repeat following the first key,
    `bodycam_antare_0815` coded that frame at QP 27 instead of 30. Plain
    buffer smoothing instead (the held interval credited to the debt)
    underspent repeat sources by 18-29%: the correction is capped at 2x.
  - **Measurement trap (fixed 2026-11-11: MS-SSIM on every frame,
    `metrics.REAL_MS_SSIM_REVISION` 2):** J_real's MS-SSIM scored every 4th
    input frame. A hold shifts the QP cadence by one
    frame against the input, moving the sampled frames off the finer
    cadence frames: on `bodycam_antare_0815` (one hold, right after the
    first key) H.264 211 kbps MS-SSIM every 4th frame 0.8951 -> 0.8854,
    every frame 0.8885 -> 0.8887 (AV1: 0.9720 -> 0.9695 vs 0.9702 ->
    0.9705). That alone made the screen read +2.3% (H.264) / +3.3% (AV1)
    J_real there, with PSNR-YUV and VMAF v1 BD within ±1.5%.
- **Decision.** Against the last *coded* frame's source, never the
  previous input, so slow change cannot creep through a run of holds; from
  the frame's pre-analysis, computed ahead and reused by its analysis, so
  the test adds no pass over the picture (callgrind at landing, 2026-11-11,
  crowd_mot17_09 720p 30 frames 600 kbps: +8.6k instructions of 1.73G for
  H.264, +9k of 4.46G for AV1, i.e. noise). Only an exact repeat is held
  (since 81c79b7a3, 2026-12-03: the analysis' SADs are measured against the
  reconstruction and hold its coding error, so they do not say whether the
  source changed): every 8x8 block's sum and spread equal the last coded
  frame's, and the marks of its marked luma rows (a 64-bit hash of one
  8-line block row in four, `nc_analysis::row_marks`) equal that frame's
  too. No pixels of an input are kept for the test. Only a recurring repeat
  is held (`hold.recur_frames`), and a frame is coded instead when the last
  key or high-quality frame was coded much coarser than the inter level (a
  starved key must be refined by coded frames, `static_recovery.rs`). The
  rules are in the module doc of `crates/nc-encoder/src/hold.rs`.
- **Signalling.** Nothing, in every codec (simplest, and AV1/VP9/AV2
  `show_existing_frame` would need the last frame in a slot, which a
  top-layer frame never is). `TimingSignal::Constant` turns holds off; H.264
  writes `fixed_frame_rate_flag` 0 when holds are on. IVF packets keep the
  input times (CLI pts = input index or timestamp).
- **CLI / C API.** `--recon` = coded frames (what a decoder outputs);
  `--display-recon` = one picture per input frame (held/dropped frames
  repeat the last). Rate log rows `Held`. C API: `dropped` = 1 for held too.
- **Eval.** Our encoder's reconstruction is `--display-recon` everywhere
  (cbr, tune, fastbd, sweep adapter, syntax_stress): metrics see the picture
  shown at every input frame. The gate accepts decoders outputting fewer
  frames when they are the shown pictures minus repeats
  (`framepipe.shown_frames`); metrics streamed from a decoder get the
  repeats filled in (`framepipe.HeldFrameSink`); per-frame sizes/types are
  re-expanded (`framestats.with_held_frames`, `GateResult.coded`; the
  buffer replay reads the rate log); IVF payload counts the file's frames.
- Measured: see the frame-hold entry in `docs/STATUS.md`.

## Scene-cut key frames (retired 2026-12-04)

> **Retired 2026-12-04** (owner decision; source-history removal, `docs/handoff/source-history-removal.md`):
> live camera content; off in every preset. `scene.*` still load as deprecated inputs with no
> effect; a cut is coded as an inter frame, and a key comes only on schedule or on request
> (`--keyframe`). `realuse_conformance.sh` now checks a cut without a key and a requested key at
> the cut. The record below is history.

- `scene.*` params (`scene.rs`; off by default, `--param scene.detect=1`).
  A scheduled inter frame becomes a key when the change motion
  compensation leaves per pixel (`Scene::noisy_still_residual`, since
  81c79b7a3) exceeds `scene.cut_ratio` (1.8) × the
  intra-activity estimate (pre-analysis deviation as a SAD against block
  means) and jumps `scene.history_ratio` (3) × above the running average
  for the same reference distance, at least `scene.min_key_interval` (8)
  frames after the last key. No extra analysis pass.
- The frame type is now decided after analysis: `TemporalStructure::peek`
  gives the inter link for analysis, and a cut re-plans the frame as a key.
- False positives (39 cut-free TRAIN+VAL clips, 11,001 frames, flat and
  L1T3): two fires, both in `bodycam_antare_0815` (frames 47 and 140: an
  abrupt exposure change and a whip pan, motion SAD 3.6–9.8× intra);
  every other clip none.
- Detection (32 pairs of different 720p clips joined at frame 60): flat
  32/32 on the cut frame, no other fires. L1T3 with the cut at frame
  60–63 (every layer position, 8 pairs): 31/32; the miss is a pan → night
  cut landing on a T0 frame predicted 4 frames back, whose history is
  already high on panning content (the next frames reference the new
  scene, so it is never seen).
- Effect at fixed QP 32 (4 pairs, flat): +1.6–14% bytes for +0.12–1.43 dB
  sequence PSNR and +0.9–5.6 dB over the 15 frames after the cut (the key
  carries the key QP boost). Not tuned for BD-rate; this is the feature,
  default off.
- Conformance: a synthetic cut (scrolling pattern → colour bars) gets its
  key exactly at the cut, flat and L1T3, all decoders bit-exact.

## Intra refresh (landed; design approved by the coordinator)

- `Encoder::set_intra_refresh(Some(IntraRefresh { period }))`, param
  `refresh.period` (0 = off), CLI `--intra-refresh N`. Replaces periodic
  keys (only the first frame, requests and scene cuts are keys; rate
  control gets `set_key_period(u32::MAX)`). Flat structures only
  (`ConfigError::IntraRefresh` with temporal layers).
- `refresh.rs`: each inter frame codes an intra range sweeping left to
  right; a sweep takes exactly `period` frames (boundary k at
  `ceil(k × columns / period)` columns of the smallest block, so HEVC/AV1
  ranges end inside superblocks and nodes across either range edge split; fixed QP crowd_mot20 vs IDR30: HEVC
  +18.2% → +12.4%, AV1 +23.9% → +20.5%). Sub-superblock ranges first
  exposed an AV1 reference-MV scan bug (aomdec/dav1d desync, our decoder
  shared it), fixed in 5afca23. The range starts
  `loop_filter_reach` samples (aligned to 8) before the previous range's
  end, so the zero vector (a copy) is always legal for clean blocks.
  Until 2026-11-08 it refreshed `ceil(columns / period)` per frame (a
  period-30 720p H.264 sweep finished in 27 frames) with an extra 8-sample
  interpolation margin in the overlap: 1.5× an IDR's intra area per period.
  Clean blocks (left of the range) must keep their whole prediction
  footprint (8 samples of interpolation reach unless the vector is whole-
  sample in luma and chroma) left of `previous end − loop_filter_reach`.
  `loop_filter_reach`: 8 (H.264, HEVC: deblocking 3 + SAO 1, margin), 16
  (AV1: deblocking 6 + CDEF's 8x8 direction and taps ≈ 11).
- Engine: forbidden vectors measure as `FORBIDDEN_STATS` (u32::MAX SSE) in
  `Measurer`, so every ranking path avoids them; static skips need an
  allowed skip vector; H.264 sub-block search vectors are filtered; nodes
  across the clean edge split; leaves overlapping the range are intra.
  Backends (`FrameContext::refresh`): H.264 drops Intra_4x4 on the dirty
  edge (above-right MB) and refined sub-partition vectors that leave the
  clean area; HEVC codes DC on the dirty edge (planar/angular read
  above-right) and turns TMVP off (`slice_temporal_mvp_enabled_flag` 0:
  after a loss the decoder's collocated motion differs, so merge indices
  would select other vectors; our decoder now honours the flag); AV1 inter
  intra is DC only already, and ref-MV projection is off.
- Tests: in each codec crate, `intra_refresh_recovers_from_wrong_references`
  overwrites the decoder's references after frame 5 (test-only hook) and
  requires bit-exact output again after two sweeps, on a texture panning
  20 px/frame towards the dirty region. Negative control: with the vector
  constraint disabled all three fail. Conformance: `--intra-refresh` at
  fixed QP and CBR, all decoders bit-exact.
- Price (staged CBR screen, proxy-4 TRAIN, 150 frames, refresh period 30
  vs an IDR every 30 frames, same rate controller; report
  `work/ratecontrol/cbr/f150-ip30/report-refresh30-proxy-4.json`): BD-rate
  PSNR-YUV/VMAF v1 H.264 +30.6%/+27.9%, HEVC +30.7%/+41.4%, AV1
  +42.2%/+43.1%; static_cam22 is worst (H.264 +61%). In exchange the
  peak buffer fullness halves (H.264 1.22 → 0.70, AV1 1.35 → 0.63) and
  overruns go to 0 (H.264 15, AV1 37 with IDRs). The cost is mostly the
  intra column's quality: inter-frame intra is DC-only in AV1 (and the
  column is coded at the P-frame quantizer, without the key's QP boost or
  mode search), so static content re-codes its background poorly every
  sweep (numbers above are before the geometry fix below).
- Cost split (2026-11-08, crowd_mot20_02 H.264, 150 frames, 4-point BD
  PSNR-YUV vs a single-IDR stream; diagnostic builds without the column or
  without the vector restriction; script and rate logs in
  `~/nanocodec-data/work/realuse2/ratelogs/`): IDR30 +8.9% fixed QP / +4.7%
  CBR, refresh30 +17.8% / +21.4%; the vector restriction costs +0.1% /
  +0.4%, the column everything else. Intra MBs in P slices are not
  inefficient (≈10 bytes/MB vs 12 for an IDR MB at QP 30): the old geometry
  coded 1.5× an IDR's intra area per period (fixed below). Rate control
  makes it worse (refresh P frames +2.1 QP vs single IDR at 600k, same
  bytes per frame: the column takes ≈17% of them) — handed to the
  ratecontrol agent (block-QP accounting hook 625c2b1/8c641f5).
- Geometry fix (landed 75f398c, d2e8629): exact-period sweeps, overlap of
  the filter reach only, smallest-block columns. Fixed QP vs IDR30:
  H.264 +7.1% → +6.0%, HEVC +18.2% → +12.4%, AV1 +23.9% → +20.5%.
  Confirmation CBR screens (refresh30 vs old refresh30, targets
  350–1500, `work/realuse2/geom3-*.log`): HEVC −9.3%/−11.9% and AV1
  −10.7%/−10.6% PSNR-YUV/VMAF ('better'), H.264 −1.1%/−2.0% (ambiguous;
  the low targets are unreachable for refresh streams, so use
  `--targets 350,600,1000,1500` for refresh-vs-refresh screens).
- Rejected: longer periods do not cut the relative cost (refresh 60 vs IDR
  every 60: +29.8%, like period 30); a column QP offset of −4 under the old
  rate control (H.264 worse by 4–5 points on crowds). A frame-level
  offset for HEVC/AV1 is pointless (every refresh frame has a column; CBR
  cancels a uniform shift). Column offset on the block-QP accounting hook
  (`refresh.intra_qp_offset`, expected-bits weights; branch
  `realuse2-colqp`, not landed): H.264 refresh30 vs offset 0, targets
  350–1500, proxy-6: −3 → +1.9%/+2.0% (150 frames, IDR30) and
  +2.2%/+2.7% ('worse', 240 frames, single key); −6 → +6.5%/+7.5%
  (proxy-4 'worse'). A finer column does not pay even when rate control
  stops penalising the frame for it.

## C API (landed)

- `crates/nc-capi` (lib `nanocodec`: staticlib, cdylib, rlib),
  `include/nanocodec.h`, `examples/encode.c`. Functions:
  `nc_encoder_config_default`, `nc_encoder_create` (config + optional
  `nc_param` overrides), `nc_encoder_encode` (I420/YV12/NV12 with strides,
  optional µs timestamp; packet borrowed until the next call; `dropped`),
  `nc_encoder_flush` (no lookahead: always empty), `nc_encoder_request_keyframe`,
  `nc_encoder_set_bitrate`, `nc_encoder_set_intra_refresh`,
  `nc_encoder_destroy`. Config covers codec, size, rate, quantizer, GOP,
  layers, refresh, bitrate/peak/buffer, frame drop, colour, timing.
- `session.rs` is safe Rust (one engine per codec); `ffi.rs` holds all
  `unsafe` (pointer checks, borrowed plane views, SAFETY comments) and
  catches panics (`NC_ERROR_INTERNAL`).
- The header is hand-written (cbindgen is not installed and the workspace
  has no external build dependencies); `tools/ci/capi_check.sh` compiles the
  example with `-Wall -Wextra -Werror` against it, links the static
  library, and requires byte-identical output with the CLI for NV12 and
  I420 input, fixed QP and CBR, all codecs (plus an ffmpeg decode).
- Feedback functions (acknowledge / report_loss) arrive with B.

## Long-term reference + loss feedback (B; landed in all three codecs)

- Param `ltr.interval` (0 = off), CLI `--ltr-interval N`; API
  `Encoder::acknowledge(index)` / `report_loss(index)` (coded-frame
  indices), C API `nc_encoder_acknowledge` / `nc_encoder_report_loss` and
  `nc_encoder_config.ltr_interval`. Without LTR, `report_loss` requests a
  key frame (all codecs).
- `ltr.rs`: slot 1 beside the flat chain's slot 0. Every `interval` frames
  (and at keys) the frame is also stored in slot 1, unless the previous
  mark is still unacknowledged (one slot: re-marking would discard the only
  frame the receiver might hold). After a loss the next frame predicts from
  slot 1 if its frame is acknowledged and older than the loss (recovery
  frame, refreshes slot 0 only); otherwise a key frame. Marked frames are
  never dropped. Not with intra refresh.
- With temporal layers (2026-11-08; L1T2 and L1T3, fixed or adaptive):
  the LTR slot is the one after the structure's (`long_term_slot(layers)`
  = `reference_slots(layers)`: slot 1 for flat and L1T2, slot 2 for L1T3;
  `MAX_REFERENCE_SLOTS` is 3, H.264 decoder `max_num_ref_frames` ≤ 3,
  HEVC decoder sets of up to 3 pictures and `max_dec_pic_buffering` ≤ 4).
  Only T0
  frames are marked (every sub-stream keeps the LTR); a recovery frame
  restarts the layer pattern as a T0 frame (`TemporalStructure::next(index,
  restart)`, like a key) predicting from the LTR and refreshing every
  short-term slot. A reported loss of a non-reference (top-layer) frame is
  ignored, with or without LTR (the encoder remembers its last 64
  non-reference frames). HEVC slice sets keep slot 0's T0 picture and the
  LTR unless the picture replaces them (a mark frame now drops the old
  LTR; flat LTR streams changed, still conforming); H.264 models its DPB
  (`LongTermDpb`: short-term pictures, sliding window over
  `max_num_ref_frames` = slots + 1, MMCO 1 for every short-term picture no
  slot keeps when marking).
- Backends opt in with `CodecBackend::supports_long_term_reference`:
  - AV1: slots map to `ref_frame_idx` / `refresh_frame_flags`.
  - HEVC: with `ltr.interval` set, every P slice codes its own reference
    picture set (`short_term_ref_pic_set_sps_flag` 0, `SliceReferenceSet::
    Explicit`): {reference used, LTR kept} nearest first; a recovery slice
    lists only the LTR (the previous picture leaves the DPB). The LTR stays
    a short-term picture with a growing POC distance (≤ 2^15; `ltr.rs`
    re-marks an unacknowledged LTR at that age). SPS DPB size 3, motion
    store 2 slots. Our decoder parses slice-level sets (distance limit
    raised from 128 to 2^15).
  - H.264 (`references.rs`): `max_num_ref_frames` 2 and
    `gaps_in_frame_num_value_allowed_flag` 1 (a stream missing lost frames
    stays conforming: the receiver infers non-existing frames for the gap,
    §8.2.5.2, and its DPB matches the encoder's). The IDR sets
    `long_term_reference_flag` (long-term frame 0, `MaxLongTermFrameIdx` 0,
    so MMCO 4 is never needed); a marked P picture carries
    `adaptive_ref_pic_marking_mode_flag` 1 with MMCO 1 (release the previous
    short-term picture) + MMCO 6 (current → long-term 0) + 0; all other
    pictures use the sliding window. A recovery slice moves the long-term
    picture to index 0 with `modification_of_pic_nums_idc` 2. Our decoder
    (`decoder/dpb.rs`) now has long-term frames, MMCO 1/2/3/4/6 (5 rejected)
    and list modification idc 2.
    Recovery cost (crowd 720p, QP 30, frame 33 lost): key frame 150.6 kB vs
    LTR recovery frame 26.0 kB (normal P frames 13–17 kB).
- Tests: AV1 decoder test drops frame 9, reports it, and decodes every
  later frame bit-exactly (recovery frame is inter); C API session test;
  conformance: `--simulate-loss 9` (CLI: acknowledge every frame, report
  frame 9 lost, leave it out of stream and recon) decodes bit-exactly in
  every decoder — key recovery in all codecs, LTR recovery (inter) in AV1
  (dav1d/aomdec/ffmpeg), HEVC (HM/ffmpeg) and H.264 (JM/ffmpeg; also
  checked on crowd 720p, 60 frames across `frame_num` wraps). HEVC decoder unit test as
  for AV1, on a panning texture. H.264: two losses across a `frame_num`
  wrap, plus DPB unit tests (window keeps the long-term frame, MMCO ranges).
  Layered: each decoder's tests lose a reference frame (recovered from the
  LTR) and a top-layer frame (nothing to recover) with two and three fixed
  layers; conformance cases L1T2 fixed and adaptive and L1T3 fixed with
  LTR and a reference-frame loss, and a T1 loss without LTR (inter, no
  key); stress matrix structures `layers2-fixed-ltr-loss`,
  `layers3-fixed-ltr-loss`.

## Mid-stream reconfiguration (2026-11-08)

- Rate (landed): `Encoder::set_rate_control` at any frame (it existed);
  C API `nc_encoder_set_rate(target, peak, buffer_ms)` beside
  `nc_encoder_set_bitrate`; CLI `--rate-change FRAME:KBPS[:PEAK[:BUFFER_MS]]`
  (repeatable). `RateController::reconfigure` now scales the target debt
  and the key loan with the target (debt kept as time at the target rate;
  a buffer change alone keeps it in bits). Before, the debt stayed in bits
  and a 2x down step corrected twice as hard.
- Step response (`work/realuse2/step/step.py`: 300 frames, change at 150,
  single key, crowd_mot20_02 and pan_jaad_0117 720p, all codecs):
  - 2x up (600→1200): the first full 1 s window after the change is within
    10% of the target, QP settles within 10 frames, no overflow;
    the 5 s after code 1124–1151 kbps.
  - 2x down (1200→600), before → after the debt scaling: convergence
    55–67 → 30 frames (the first window), QP overshoot +3 (H.264) → none,
    first-10-frame PSNR dip 0.7–1.6 dB below settled → none, 509–534 →
    562–565 kbps over the next 5 s.
  - Buffer 1000→250 ms and peak 1200→600 + buffer 500→2000 ms: no QP
    step, no overflow.
  - The ≈−6% after a change is the pre-change overspend (first key) being
    repaid; with an IDR every 30 the post-change segment is +4–5%.
- Frame rate (2026-11-08): timestamped input already follows its real
  intervals (`set_frame_interval`); measured (`step/fps_step.py`,
  pan_jaad_0117 720p, 600 kbps, 30 → 15 fps and 15 → 30 at frame 150,
  all codecs): bytes per frame double / halve, QP settles within 15 frames
  (frames 0–15 after the change equal 15–45), per-second rates stay at
  550–650 kbps, no overflow after the change. For untimed input,
  `Encoder::set_frame_rate` / C API `nc_encoder_set_frame_rate` change the
  nominal interval (timeline and rate control; signalled timing unchanged,
  use `TimingSignal::Variable`). Conformance: a 30 → 15 fps timestamp file
  (`ts-rate.txt`).
- Conformance: rate-change cases (flat and L1T3) and resolution-change
  cases (fixed QP, CBR, L1T3, LTR) bit-exact everywhere;
  stress matrix rate variant `cbr-step` (generous → starved at frame 6)
  and structure `resize` (half size at frame 5, back at 9). The harness
  takes switched streams: `nceval.yuv.SwitchedFormat` (per-frame sizes in
  `pump_frames`), JM via `nceval/jm_split.py` when a stream has more than
  one distinct SPS, ffmpeg with `-noautoscale`.
- Resolution (2026-11-08): `Encoder::set_resolution(w, h)`, C API
  `nc_encoder_set_resolution`, CLI `--resize FRAME:WxH` (repeatable; the
  input file's frames change size there). The encoder is rebuilt for the
  new size (backend, references, analysis, refresh sweep; a long-term
  reference restarts) and the next frame is a key frame with new headers;
  the frame index, timestamps, key schedule, intra refresh setting and rate
  control carry over (`CodecBackend::continue_from`: H.264 continues the
  `idr_pic_id` alternation and switches the SPS/PPS id 0 ↔ 1). VP9/AV2
  reject it (`ConfigError::Resolution`).
  - The pinned JM cannot change picture size mid-stream (it misdecodes an
    x264 stream with a size change too): `realuse_conformance.sh` decodes
    such streams in JM per coded video sequence (split before each SPS,
    `JM_SPLIT=1`); HM, ffmpeg (`-noautoscale`), aomdec, dav1d and ours
    decode them whole. Our decoders accept a new size at a key frame
    (H.264: parameter set ids 0 and 1; the CLI's IVF reader no longer
    requires the header size).
  - Rate control: the models are bits per unit of the complexity hint
    (which sums over the cells), so they carry over;
    `RateController::set_picture_size` fixes the first-frame guess, and
    `schedule_key` gives the switch key the configured boost with its loan
    amortized like a periodic key. Measured (`step/resize_step.py`: 720p →
    640x360 at 40% and back at 70%, 800 kbps, crowd_mot20_02 and
    pan_jaad_0117, all codecs): before `schedule_key` the switch key took
    the first-GOP boost (40–58 kB at 360p) and the next 10 P frames
    starved to ≈40% of their settled size; after, the 360p key is 26–29 kB,
    the next P frames 50–60% ramping to settled within 30 frames, segment
    rates 731–810 kbps for 800, no overflow, max buffer fullness 0.85–0.89
    (was 0.96). Back at 720p the first 10 P frames are 3–5 QP above their
    settled level while the inter model re-learns (PSNR over them equals
    the settled level: the key carries the quality).

## Next (priority order) — for the next agent

1. LTR with intra refresh stays rejected (ConfigError): skipped, intra
   refresh is low priority (Mark).
2. A second LTR candidate slot so marking never waits for an
   acknowledgement.
3. Reconfiguration follow-ups: resolution changes for VP9/AV2 (rejected
   now); a frame-rate change under `TimingSignal::Nominal` still signals
   the original rate until the next key (use Variable timing); after a
   switch up in resolution the first ~10 P frames run 3–5 QP above their
   settled level while the inter model re-learns.
4. Intra refresh is parked (Mark, 2026-11-08: low priority): AV1 column
   blocks with the key-frame intra mode search and key planner gave fixed-QP
   −5.8% PSNR-YUV / −4.5% VMAF-NEG at +16% instructions (mode search alone
   +11.6%), branch `realuse2-av1intra`, not landed; HEVC column blocks
   already use the full intra mode search (DC on the dirty edge only).

## Gotchas

- The pinned JM cannot decode a picture-size change mid-stream (x264's
  neither): decode per coded video sequence (`nceval/jm_split.py`,
  `JM_SPLIT=1` in `realuse_conformance.sh`).
- `tools/dev/land_guard.py` can flag a false "revert" when a new block is
  appended next to text an upstream commit also appended (a test at the
  end of a file, a C function before the same anchor): move the insertion.

- Byte-identity checks: `identity.sh`-style A/B of the CLI (crowd 720p, 12
  frames; GOP 10, two layers, CBR 800k, the Fast presets) against a build
  of the parent commit; every feature here was checked that way.
- ffmpeg decodes VFR/dropped-frame IVF as CFR (duplicating frames) unless
  `-fps_mode passthrough`; ffmpeg's rawvideo output keeps full-range
  pixel formats only without `-pix_fmt`.
- The test-only decoder hook `corrupt_references` (`#[cfg(test)]`) exists
  in all three decoders for recovery tests.
