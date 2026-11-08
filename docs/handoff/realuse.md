# Handoff: real-deployment features ("realuse")

Out-of-band features a live-camera deployment needs, beyond compression.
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
- `Encoder::encode_raw(&RawFrame)` converts straight into the visible-size
  `source_mut()` buffer: luma and planar chroma are row copies, NV12 chroma
  goes through `Dsp::deinterleave_uv` (nc-dsp `convert` family; scalar,
  AVX2, NEON, SIMD128; checkasm-verified). No extra full-frame copy.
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

- `Encoder::encode_at` / `encode_raw_at` / `encode_written_at` take the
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
  that must follow before the next droppable one, would overflow the
  leaky bucket after their drain. Below the maximum quantizer nothing is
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
  bucket drains at the peak, so drops start only above the peak.
- Conformance: three dropped-frame cases per codec (flat, L1T2, L1T3) in
  `realuse_conformance.sh`; unit tests in rate control, structure and the
  HEVC decoder.

## Next (priority order)

5. Scene-change keyframes.
6. Intra refresh + LTR/feedback (design note to the coordinator first).
7. C API (nc-capi).
