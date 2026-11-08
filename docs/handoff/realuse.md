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

## Next (priority order)

3. Timestamps and VFR: per-frame PTS through the API to packets/containers;
   rate control budgets on the real frame interval.
4. Encoder-side frame dropping (rate-control option, default off).
5. Scene-change keyframes.
6. Intra refresh + LTR/feedback (design note to the coordinator first).
7. C API (nc-capi).
