/* tslint:disable */
/* eslint-disable */
/**
 * MS-SSIM of two `width` x `height` luma planes (rows without padding), as
 * the evaluation scores it (`nc_dsp::ms_ssim`); `None` for a plane too
 * small for five scales. The demo's metrics worker calls it with a source
 * luma and `BrowserDecoder::scored_luma`. Only in the analysis build.
 * # Errors
 * Rejects planes whose length is not `width * height`.
 */
export function ms_ssim_luma(reference: Uint8Array, distorted: Uint8Array, width: number, height: number): number | undefined;
/**
 * `codec`'s registered parameters, as a JSON array of `{name, default,
 * min, max, doc}` (defaults are the codec's own).
 * # Errors
 * Rejects unknown codec names.
 */
export function parameter_registry(codec: string): string;
/**
 * What the page may offer for `codec`, as JSON `{filmGrain, blockQp,
 * temporalLayers, secondReference}`.
 * # Errors
 * Rejects unknown codec names.
 */
export function codec_options(codec: string): string;
/**
 * The bad lines of a `name=value` override list for `codec`, as a JSON
 * array of `{line, message}` (empty when every line is valid).
 * # Errors
 * Rejects unknown codec names.
 */
export function check_parameters(codec: string, text: string): string;
/**
 * An independent subset decoder; no encoder instance or reconstruction is needed.
 */
export class BrowserDecoder {
  free(): void;
  [Symbol.dispose](): void;
  /**
   * Pack the latest frame's visible samples as I420 (Y, then Cb, then Cr,
   * rows without padding: `packed_frame_len` bytes) into the reused display
   * buffer and return its byte offset in WASM memory, read as for
   * `rgba_frame`. A WebGL display uploads the three planes and converts
   * them in a shader, moving 1.5 instead of 4 bytes per pixel.
   * # Errors
   * Rejects calls made before a frame has been decoded.
   */
  i420_frame(): number;
  /**
   * Show the next picture the decoder has output but not shown yet
   * (H.264, HEVC and VVC show in output order, so one packet of a
   * stream that reorders can output several pictures, and
   * [`Self::finish`] outputs the last ones, and an AV2 packet can show a
   * picture twice); `false` when there is none, as for AV1 and VP9, which
   * show one picture per packet.
   * # Errors
   * A deep picture without an even 4:2:0 window.
   */
  next_frame(): boolean;
  /**
   * Convert the latest frame to RGBA (`width * height * 4` bytes) with
   * `colour` (the matrix and range of the samples, `SourceFrame` names)
   * in a buffer this decoder reuses, and return its byte offset in the
   * module's WASM memory. JS reads it through a view of `memory.buffer`,
   * which is valid until the next call into the module (memory may grow);
   * copying from it into a reused canvas buffer avoids a per-frame
   * allocation. This is the CPU display path; `i420_frame` feeds a GPU
   * conversion.
   * # Errors
   * Rejects unknown colours, and calls made before a frame has been
   * decoded.
   */
  rgba_frame(colour: string): number;
  /**
   * Copy the luma of the latest decoded frame at the size the last `psnr`
   * call compared (a smaller spatial layer upscaled, as there) into a
   * reused buffer and return its byte offset in WASM memory
   * (`error_map_width * error_map_height` bytes, read as for
   * `rgba_frame`): the distorted plane `ms_ssim_luma` scores in the
   * metrics worker. Only in the analysis build.
   * # Errors
   * Rejects calls made before `psnr` has scored a decoded frame.
   */
  scored_luma(): number;
  /**
   * Decode coded frame `index` and report its outcome, never throwing
   * for stream problems. `references` is the transport's dependency
   * signal (the frames it predicts from; over RTP, the AV1 dependency
   * descriptor), which RTP receivers should pass; else empty: H.264 and
   * HEVC streams, and AV1 streams with frame ids (`av1.frame_ids`, or a
   * long-term reference), then reveal a missing reference themselves; VP9
   * and AV2 streams cannot (`docs/handoff/loss-resilience.md`).
   * # Errors
   * Rejects indices that are not non-negative integers.
   */
  decode_frame(packet: Uint8Array, index: number, references: Float64Array): DecodeOutcome;
  /**
   * Latest display I420 samples. Deep pictures are truncated to eight bits;
   * [`Self::decoded_i420_u16`] preserves the native samples for conformance.
   * # Errors
   * Rejects calls made before a frame has been decoded.
   */
  decoded_i420(): Uint8Array;
  /**
   * Switch coding-tool analysis on (from the next decoded picture) or
   * off; returns whether this codec's decoder supports it (every
   * codec). Only in the analysis build of the module; every
   * picture's block records are then kept for `analysis_frame`.
   */
  set_analysis(on: boolean): boolean;
  /**
   * Pack the latest decoded picture's analysis records
   * (`nc_common::stream_stats::pack_records`: `analysis_halfwords` `i16`
   * values per record) into a reused buffer and return its byte offset
   * in WASM memory, read as for `rgba_frame`; `analysis_length` is the
   * number of `i16` values. Without analysis the buffer is empty.
   */
  analysis_frame(): number;
  /**
   * Announce the stream's full size (the sender's configured picture
   * size), so a smaller layer decoded first is scored and shown against
   * it (`stream_width`, `psnr`) as it is once a full-size frame came.
   */
  set_stream_size(width: number, height: number): void;
  /**
   * Native I420 samples as u16 words, retaining every significant bit.
   * At eight bits, words contain the original 0..255 values. For deep
   * conformance checks use this method; display methods return eight bits.
   * # Errors
   * Rejects calls made before a picture has been decoded.
   */
  decoded_i420_u16(): Uint16Array;
  /**
   * Select the operating point (`0..=31` on AV1, `0..=2` on VP9; default `0`)
   * before or between packets.
   * # Errors
   * Rejects non-zero operating points on codecs other than AV1 and VP9, and
   * out-of-range operating points.
   */
  set_operating_point(op: number): void;
  /**
   * Create a decoder for per-frame Annex-B (H.264, HEVC, VVC), raw OBU
   * (AV1, AV2) or VP9 frame packets.
   * # Errors
   * Rejects codec names other than h264, hevc, av1, vp9, av2 and vvc.
   */
  constructor(codec: string);
  /**
   * PSNR-YUV of the latest decoded frame against the source frame it was
   * coded from, packed I420 (`SourceFrame::packed`; 6:1:1 weighting).
   * When the decoded frame is a smaller spatial layer or
   * adaptive-resolution picture of the same stream, it is upscaled to the
   * stream dimensions (`nc_dsp::display`) before scoring.
   * # Errors
   * Rejects calls made before a frame has been decoded, and a source
   * whose byte count matches neither the decoded frame nor the stream.
   */
  psnr(i420: Uint8Array): number;
  /**
   * Decode one packet; the picture becomes the latest decoded frame.
   * # Errors
   * Every packet that does not decode, with its freeze reason
   * (`missing-reference: ...`, `missing-key: ...`, `corrupt: ...`); a
   * player uses `decode_frame` instead.
   */
  decode(packet: Uint8Array): void;
  /**
   * The end of the stream: pictures still held for output order are
   * output, for [`Self::next_frame`] to show.
   * # Errors
   * As [`Self::decode`] for the last picture.
   */
  finish(): void;
  /**
   * The squared error of the latest decoded frame against the source frame
   * the last `psnr` call scored it against, per block of the PSNR map's
   * fixed grid (`error_map::block_sse`: luma blocks row by row, then Cb,
   * then Cr), at the size `psnr` compared (`error_map_width` x
   * `error_map_height`: a smaller spatial layer is upscaled to the stream
   * size, as there). Returns the byte offset of the `u32` sums in WASM
   * memory, read as for `rgba_frame`; `error_map_length` is their count.
   * Only in the analysis build of the module.
   * # Errors
   * Rejects calls made before `psnr` has scored a decoded frame.
   */
  error_map(): number;
  /**
   * The pictures up to label `due` are due: if the decoder still holds one, for
   * a picture before it that never came, it has waited long enough.
   * # Errors
   * As [`Self::finish`].
   */
  release_due(due: number): void;
  /**
   * Decode one packet of a stream with a frame of delay, which shows the
   * picture `label` names (its source tick: labels order the pictures).
   * [`Self::show_due`] puts it on display when its time comes.
   * # Errors
   * As [`Self::decode`].
   */
  decode_delayed(packet: Uint8Array, label: number): void;
  /**
   * Put the newest decoded picture labelled `due` or earlier on display;
   * `false` when there is no new one: the display keeps its picture.
   */
  show_due(due: number): boolean;
  /**
   * The `spatial_id` (`0..=3`) of the latest shown AV1 or VP9 frame (`0` on
   * single-layer streams and other codecs).
   */
  readonly spatial_id: number;
  /**
   * Whether the latest [`Self::decode`] or [`Self::decode_frame`] call
   * produced a new shown picture (`false` when the selected operating point
   * dropped all frames in the packet, retaining the previous shown picture).
   */
  readonly frame_shown: boolean;
  /**
   * Maximum visible width of the stream (`max_frame_width` on AV1, or the
   * current frame width on other codecs).
   */
  readonly stream_width: number;
  /**
   * Maximum visible height of the stream (`max_frame_height` on AV1, or the
   * current frame height on other codecs).
   */
  readonly stream_height: number;
  /**
   * The number of `i16` values `analysis_frame` packed.
   */
  readonly analysis_length: number;
  /**
   * Width of the picture `error_map` measured (the source's).
   */
  readonly error_map_width: number;
  /**
   * Native chroma sample depth, or zero before the first frame. HEVC may
   * signal a different chroma depth from [`Self::bit_depth`].
   */
  readonly chroma_bit_depth: number;
  /**
   * Height of the picture `error_map` measured (the source's).
   */
  readonly error_map_height: number;
  /**
   * The number of `u32` sums `error_map` wrote.
   */
  readonly error_map_length: number;
  /**
   * `i16` values per packed analysis record.
   */
  readonly analysis_halfwords: number;
  /**
   * Visible width of the latest decoded frame, or zero before the first frame.
   */
  readonly width: number;
  /**
   * Visible height of the latest decoded frame, or zero before the first frame.
   */
  readonly height: number;
  /**
   * Bit depth of the native luma samples, or zero before the first frame.
   */
  readonly bit_depth: number;
  /**
   * The label of the picture [`Self::show_due`] put on display (-1 before any).
   */
  readonly shown_label: number;
}
/**
 * One browser encoder. A separate decoder instance consumes only its packets.
 */
export class BrowserEncoder {
  free(): void;
  [Symbol.dispose](): void;
  /**
   * Hand over the second source frame before encoding the first; both
   * are still encoded in order afterwards.
   * # Errors
   * Rejects a frame of another size or colour than the configuration's.
   */
  look_ahead(source: SourceFrame): void;
  /**
   * The current picture's packet, handed over: empty when its input coded
   * nothing ([`BrowserEncoder::repeat`]).
   */
  take_packet(): Uint8Array;
  /**
   * Hand over the next source frame of any stream, captured at
   * `timestamp_us` if given (as [`BrowserEncoder::encode_at`]).
   * [`BrowserEncoder::next_picture`] then has what is to be sent: one
   * picture, or with a frame of delay none, one or two, each at most one
   * input after its own.
   * # Errors
   * Rejects a frame of another size or colour than the configuration's.
   */
  encode_input(source: SourceFrame, timestamp_us?: number | null): void;
  /**
   * Go on to the next picture to send, in the order a receiver takes them,
   * which [`BrowserEncoder::take_packet`], [`BrowserEncoder::input_index`],
   * [`BrowserEncoder::key`] and the other getters then describe; `false`
   * when there is none.
   */
  next_picture(): boolean;
  /**
   * Request a keyframe on the next input, preserving rate-control history.
   */
  request_keyframe(): void;
  /**
   * Enable or update realtime bitrate control without restarting references.
   * # Errors
   * Rejects invalid targets, peak rates or buffer durations.
   */
  set_rate_control(target_kbps: number, peak_kbps: number, buffer_ms: number): void;
  /**
   * Loss feedback: the receiver decoded layer picture `frame_number`,
   * which acknowledges a long-term reference marked on it
   * (`Encoder::acknowledge_layer`).
   * # Errors
   * Rejects numbers that are not non-negative integers.
   */
  acknowledge_frame(frame_number: number): void;
  /**
   * Loss feedback: the receiver is missing layer picture `frame_number`
   * (the 16-bit number `RtpReceiver` reports, `RtpReceiver::lost_frames`,
   * matched against the encoder's recent frames). The
   * next frame repairs it from the acknowledged long-term reference, or
   * is a key frame (a lost enhancement layer: an enhancement repair);
   * a lost top-temporal-layer picture needs nothing
   * (`Encoder::report_loss`, `Encoder::report_layer_loss`).
   * # Errors
   * Rejects numbers that are not non-negative integers.
   */
  report_lost_frame(frame_number: number): void;
  /**
   * Return to the fixed quantizer supplied at construction.
   */
  disable_rate_control(): void;
  /**
   * Supply an explicit transport packet-loss rate hint (`0.0..=0.5`) for
   * loss-aware CBR (`rate.loss_aware=1`).
   */
  set_packet_loss_rate(loss_rate: number): void;
  /**
   * Create a fixed-quantizer encoder. Dimensions and buffering are bounded.
   * `preset_name` is a rung of the speed ladder: "medium" (the codec's
   * Default), "slow", "fast", "faster" (every codec), "slower" (every codec
   * but H.264), "veryslow" (HEVC, VVC, AV1 and AV2), "veryfast" (H.264, AV1, VP9 and AV2)
   * or "ultrafast" (AV1) ([`nc_encoder::speeds`]
   * lists a codec's rungs); `spatial_layers` (optional, default 1) picks the
   * rung's file for two or three spatial layers (AV1 and VP9, at "medium"
   * and "fast");
   * `overrides` (optional) holds `name=value` lines applied over the
   * preset ([`check_parameters`] reports bad ones); `film_grain` (AV1 only)
   * turns on film grain synthesis, which the decoder applies to its
   * output. `colour` (optional, [`SourceFrame`] names, default `bt601`)
   * is the matrix and range of the input, which the stream signals
   * (AV2, whose subset has no colour syntax, signals nothing).
   * `still_camera` (optional, default off) adds the still-camera noise
   * handling over the preset, under `overrides`: it lowers the bitrate on
   * still noisy scenes, is off in every preset, and on AV1 may run a long
   * still stream slightly over target (`still_camera.rs` in nc-encoder).
   * `psy_rd` (optional, default off) is the psychovisual RD strength
   * (`psy.rd_strength`, 0-8, over `overrides`; `psy_rd.rs` in
   * nc-encoder): mode decision keeps the source's texture energy, at a
   * cost in PSNR/VMAF/MS-SSIM.
   * `temporal_layers` (optional) asks for exactly that many temporal
   * layers on every frame (1 flat, 2 L1T2, 3 L1T3), as the CLI's
   * `--temporal-layers`; absent, the preset's own structure applies.
   * # Errors
   * Rejects invalid codecs, presets, overrides, configurations, film
   * grain outside AV1, unknown colours, a negative or non-finite `psy_rd`,
   * or dimensions outside 64x64 to 1920x1080.
   */
  constructor(codec: string, width: number, height: number, qp: number, fps: number, key_interval: number, preset_name: string, overrides: string | null | undefined, film_grain: boolean, colour?: string | null, still_camera?: boolean | null, spatial_layers?: number | null, psy_rd?: number | null, temporal_layers?: number | null);
  /**
   * Encode one source frame as an access unit / AV1 temporal unit:
   * empty when the input repeated the picture ([`BrowserEncoder::repeat`]).
   * # Errors
   * Rejects a frame of another size or colour than the configuration's, and
   * a stream with a frame of delay (`structure.delay_frames`), whose inputs
   * give no packet or two ([`BrowserEncoder::encode_input`]).
   */
  encode(source: SourceFrame): Uint8Array;
  /**
   * The end of the stream: with a frame of delay
   * [`BrowserEncoder::next_picture`] then has the last input's picture too.
   */
  finish(): void;
  /**
   * [`BrowserEncoder::encode`] for a frame captured at `timestamp_us`
   * (microseconds, any origin): a live source whose frames may be skipped.
   * Rate control budgets the frame for the time since the previous one, so
   * the bitrate holds in real time.
   * # Errors
   * As [`BrowserEncoder::encode`].
   */
  encode_at(source: SourceFrame, timestamp_us: number): Uint8Array;
  /**
   * The bytes that code the current picture. With a frame of delay AV1 and
   * VP9 send a picture shown second in the packet of the one before it, so
   * this can differ from the packet's size; over a stream the two sums agree.
   */
  readonly coded_bytes: number;
  /**
   * Which source frame the current picture shows: its place, from 0, among
   * all given.
   */
  readonly input_index: number;
  /**
   * Temporal layer (`0..=2`) of the last encoded packet (`0` on flat streams).
   */
  readonly temporal_layer: number;
  /**
   * Fraction of the configured bitrate buffer currently occupied.
   */
  readonly buffer_fullness: number;
  /**
   * Number of frames that exceeded the modeled bitrate buffer capacity.
   */
  readonly buffer_overflows: number;
  /**
   * Whether the encoder wants the second frame before the first
   * (`look_ahead`): only before the first frame, under rate control, for
   * codecs whose rate model sizes the first key from start-up camera
   * motion. The caller then holds frame 0 back one frame.
   */
  readonly wants_look_ahead: boolean;
  /**
   * Whether the last encoded packet is a key frame.
   */
  readonly key: boolean;
  /**
   * The colour (`SourceFrame` names) the encoder expects and signals.
   */
  readonly colour: string;
  /**
   * Whether the last input coded nothing (its packet is empty): it
   * repeated the picture (frame hold) or rate control dropped it. Send
   * nothing; the decoder keeps showing its last frame, which is the
   * picture for this input.
   */
  readonly repeat: boolean;
  /**
   * Whether pictures leave one input after their own
   * (`structure.delay_frames`): [`BrowserEncoder::encode_input`].
   */
  readonly delayed: boolean;
  /**
   * Quantizer reported for the latest frame, in the codec's native scale.
   */
  readonly quantizer: number;
}
/**
 * One packet's outcome (`nc_common::outcome::FrameOutcome`): decoded, or
 * frozen. On a frozen packet the page keeps showing the picture it shows
 * (the decoder may no longer hold it) and sends a loss report naming
 * `report_index`.
 */
export class DecodeOutcome {
  private constructor();
  free(): void;
  [Symbol.dispose](): void;
  /**
   * The coded-frame index to report lost (the missing reference when
   * the dependency list named it, else this frame), or -1 when decoded.
   */
  readonly report_index: number;
  /**
   * Why the picture froze: `missing-reference` (an earlier frame was
   * lost or refused), `missing-key` (no key frame yet) or `corrupt`
   * (malformed or truncated packet); empty when decoded.
   */
  readonly reason: string;
  /**
   * Whether a new picture was decoded.
   */
  readonly decoded: boolean;
}
/**
 * Forwards the packets of one decode target, as a selective forwarding
 * server does (by the Dependency Descriptor alone).
 */
export class RtpLayerFilter {
  free(): void;
  [Symbol.dispose](): void;
  /**
   * Forward spatial layers up to `spatial` and temporal layers up to
   * `temporal`, reading the descriptor at `dependency_descriptor_id`.
   */
  constructor(dependency_descriptor_id: number, spatial: number, temporal: number);
  /**
   * The packet to forward (renumbered), or `None` to drop it.
   * # Errors
   * A packet that does not parse.
   */
  filter(packet: Uint8Array): Uint8Array | undefined;
}
/**
 * Turns RTP packets into units for `BrowserDecoder::decode`.
 */
export class RtpReceiver {
  free(): void;
  [Symbol.dispose](): void;
  /**
   * Frames found lost or undecodable since the last call, by frame
   * number, for loss reports to the encoder.
   */
  lost_frames(): Float64Array;
  /**
   * True once after decoding stopped for want of a key frame: ask the
   * sender for one (a PLI or FIR).
   */
  keyframe_needed(): boolean;
  /**
   * Playout deadline (the page's jitter buffer): packets of RTP
   * timestamp `timestamp` or older are due, and a gap before one of
   * them is loss now.
   */
  set_playout_deadline(timestamp: number): void;
  /**
   * Whether the last popped unit is a key unit.
   */
  key(): boolean;
  /**
   * A receiver for `codec` ("h264", "hevc", "vvc", "av1", "vp9").
   * `dependency_descriptor_id`: the negotiated extension id of the
   * Dependency Descriptor (0: none). `deliver_after_loss`: keep
   * delivering after a loss instead of waiting for a key frame.
   * # Errors
   * Rejects other codec names.
   */
  constructor(codec: string, dependency_descriptor_id: number, deliver_after_loss: boolean);
  /**
   * The next unit for `BrowserDecoder::decode`, if one is ready.
   */
  pop(): Uint8Array | undefined;
  /**
   * Take one RTP packet (header included), in any order.
   * # Errors
   * A malformed packet (it is dropped; the stream goes on).
   */
  push(packet: Uint8Array): void;
  /**
   * End of stream: release what is held for reordering.
   */
  flush(): void;
  /**
   * The frame numbers of the last popped unit's layer frames, when its
   * packets carry them (the Dependency Descriptor's 16-bit numbers): the
   * encoder's frame numbers modulo 2^16, which a receiver acknowledges
   * (`BrowserEncoder::acknowledge_frame`).
   */
  frame_ids(): Float64Array;
  /**
   * RTP timestamp of the last popped unit.
   */
  timestamp(): number;
  /**
   * Packets that arrived after their place was given up.
   */
  readonly late_packets: number;
  /**
   * Packets declared lost (their gap outlived the reorder window).
   */
  readonly lost_packets: number;
  /**
   * Units (or their layer frames) not delivered.
   */
  readonly dropped_units: number;
  /**
   * Packets accepted so far.
   */
  readonly packets: number;
}
/**
 * Turns a `BrowserEncoder`'s units into RTP packets.
 */
export class RtpSender {
  free(): void;
  [Symbol.dispose](): void;
  /**
   * Spatial id of packet `index`'s frame.
   */
  packet_spatial_id(index: number): number;
  /**
   * Temporal id of packet `index`'s frame.
   */
  packet_temporal_id(index: number): number;
  /**
   * A sender for `codec` ("h264", "hevc", "vvc", "av1", "vp9"), with
   * RTP packets of at most `mtu` bytes. `dependency_descriptor_id`: the
   * extension id of the Dependency Descriptor (0: none; any format may
   * carry it, which gives every codec frame numbers and dependencies).
   * # Errors
   * Other codec names, an extension id outside 1-14, a tiny MTU.
   */
  constructor(codec: string, mtu: number, dependency_descriptor_id: number);
  /**
   * Packet `index` of the latest [`Self::packetize`] (empty past the end).
   */
  packet(index: number): Uint8Array;
  /**
   * Packetize `unit`, the packet `encoder` just returned for a frame
   * captured at `timestamp_us` (microseconds), with the encoder's layer
   * information; returns the packet count (0 for a held or dropped
   * frame), read with [`Self::packet`].
   * # Errors
   * A unit that does not parse as its format.
   */
  packetize(encoder: BrowserEncoder, unit: Uint8Array, timestamp_us: number): number;
}
/**
 * A source frame converted for one view: the encoder's input picture
 * (`BrowserEncoder::encode`) and, packed, the reference the decode worker
 * scores and the page shows as the original.
 */
export class SourceFrame {
  free(): void;
  [Symbol.dispose](): void;
  /**
   * Fill the frame from a `width` x `height` YUV picture in `data`, laid
   * out as `WebCodecs` `VideoFrame.copyTo` reports it: `layout` holds each
   * plane's byte offset and stride (`[offset, stride, ...]`); `format` is
   * its `VideoPixelFormat` (`I420`, `I420A` or `NV12`) and `colour` its
   * matrix and range (`bt601`, `bt709`, `bt601-full`, `bt709-full`).
   * # Errors
   * Rejects other formats or colours, and layouts that do not fit `data`.
   */
  from_planes(data: Uint8Array, format: string, colour: string, width: number, height: number, layout: Uint32Array): void;
  /**
   * An empty (black, BT.601) frame of the view size.
   * # Errors
   * Rejects sizes the encoders refuse (`BrowserEncoder::new`).
   */
  constructor(width: number, height: number);
  /**
   * Pack the frame as I420 (Y, then Cb, then Cr, rows without padding) in
   * a buffer this frame reuses and return its byte offset in the module's
   * WASM memory, read as for `BrowserDecoder::rgba_frame`
   * (`packed_length` bytes).
   */
  packed(): number;
  /**
   * Fill the frame from packed RGBA of the view size (already letterboxed
   * by the page's canvas), as limited-range BT.601.
   * # Errors
   * Rejects input whose byte count differs from the view size.
   */
  from_rgba(rgba: Uint8Array): void;
  /**
   * Byte count of `packed`.
   */
  readonly packed_length: number;
  /**
   * The colour (`from_planes` names) of the samples.
   */
  readonly colour: string;
}

export type InitInput = RequestInfo | URL | Response | BufferSource | WebAssembly.Module;

export interface InitOutput {
  readonly memory: WebAssembly.Memory;
  readonly __wbg_browserdecoder_free: (a: number, b: number) => void;
  readonly __wbg_browserencoder_free: (a: number, b: number) => void;
  readonly __wbg_decodeoutcome_free: (a: number, b: number) => void;
  readonly __wbg_rtplayerfilter_free: (a: number, b: number) => void;
  readonly __wbg_rtpreceiver_free: (a: number, b: number) => void;
  readonly __wbg_rtpsender_free: (a: number, b: number) => void;
  readonly __wbg_sourceframe_free: (a: number, b: number) => void;
  readonly browserdecoder_analysis_frame: (a: number) => number;
  readonly browserdecoder_analysis_halfwords: (a: number) => number;
  readonly browserdecoder_analysis_length: (a: number) => number;
  readonly browserdecoder_bit_depth: (a: number) => number;
  readonly browserdecoder_chroma_bit_depth: (a: number) => number;
  readonly browserdecoder_decode: (a: number, b: number, c: number, d: number) => void;
  readonly browserdecoder_decode_delayed: (a: number, b: number, c: number, d: number, e: number) => void;
  readonly browserdecoder_decode_frame: (a: number, b: number, c: number, d: number, e: number, f: number, g: number) => void;
  readonly browserdecoder_decoded_i420: (a: number, b: number) => void;
  readonly browserdecoder_decoded_i420_u16: (a: number, b: number) => void;
  readonly browserdecoder_error_map: (a: number, b: number) => void;
  readonly browserdecoder_error_map_height: (a: number) => number;
  readonly browserdecoder_error_map_length: (a: number) => number;
  readonly browserdecoder_error_map_width: (a: number) => number;
  readonly browserdecoder_finish: (a: number, b: number) => void;
  readonly browserdecoder_frame_shown: (a: number) => number;
  readonly browserdecoder_height: (a: number) => number;
  readonly browserdecoder_i420_frame: (a: number, b: number) => void;
  readonly browserdecoder_new: (a: number, b: number, c: number) => void;
  readonly browserdecoder_next_frame: (a: number, b: number) => void;
  readonly browserdecoder_psnr: (a: number, b: number, c: number, d: number) => void;
  readonly browserdecoder_release_due: (a: number, b: number, c: number) => void;
  readonly browserdecoder_rgba_frame: (a: number, b: number, c: number, d: number) => void;
  readonly browserdecoder_scored_luma: (a: number, b: number) => void;
  readonly browserdecoder_set_analysis: (a: number, b: number) => number;
  readonly browserdecoder_set_operating_point: (a: number, b: number, c: number) => void;
  readonly browserdecoder_set_stream_size: (a: number, b: number, c: number) => void;
  readonly browserdecoder_show_due: (a: number, b: number) => number;
  readonly browserdecoder_shown_label: (a: number) => number;
  readonly browserdecoder_spatial_id: (a: number) => number;
  readonly browserdecoder_stream_height: (a: number) => number;
  readonly browserdecoder_stream_width: (a: number) => number;
  readonly browserdecoder_width: (a: number) => number;
  readonly browserencoder_acknowledge_frame: (a: number, b: number, c: number) => void;
  readonly browserencoder_buffer_fullness: (a: number) => number;
  readonly browserencoder_buffer_overflows: (a: number) => number;
  readonly browserencoder_coded_bytes: (a: number) => number;
  readonly browserencoder_colour: (a: number, b: number) => void;
  readonly browserencoder_delayed: (a: number) => number;
  readonly browserencoder_disable_rate_control: (a: number) => void;
  readonly browserencoder_encode: (a: number, b: number, c: number) => void;
  readonly browserencoder_encode_at: (a: number, b: number, c: number, d: number) => void;
  readonly browserencoder_encode_input: (a: number, b: number, c: number, d: number, e: number) => void;
  readonly browserencoder_finish: (a: number) => void;
  readonly browserencoder_input_index: (a: number) => number;
  readonly browserencoder_key: (a: number) => number;
  readonly browserencoder_look_ahead: (a: number, b: number, c: number) => void;
  readonly browserencoder_new: (a: number, b: number, c: number, d: number, e: number, f: number, g: number, h: number, i: number, j: number, k: number, l: number, m: number, n: number, o: number, p: number, q: number, r: number, s: number) => void;
  readonly browserencoder_next_picture: (a: number) => number;
  readonly browserencoder_quantizer: (a: number) => number;
  readonly browserencoder_repeat: (a: number) => number;
  readonly browserencoder_report_lost_frame: (a: number, b: number, c: number) => void;
  readonly browserencoder_request_keyframe: (a: number) => void;
  readonly browserencoder_set_packet_loss_rate: (a: number, b: number) => void;
  readonly browserencoder_set_rate_control: (a: number, b: number, c: number, d: number, e: number) => void;
  readonly browserencoder_take_packet: (a: number, b: number) => void;
  readonly browserencoder_temporal_layer: (a: number) => number;
  readonly browserencoder_wants_look_ahead: (a: number) => number;
  readonly check_parameters: (a: number, b: number, c: number, d: number, e: number) => void;
  readonly codec_options: (a: number, b: number, c: number) => void;
  readonly decodeoutcome_decoded: (a: number) => number;
  readonly decodeoutcome_reason: (a: number, b: number) => void;
  readonly decodeoutcome_report_index: (a: number) => number;
  readonly ms_ssim_luma: (a: number, b: number, c: number, d: number, e: number, f: number, g: number) => void;
  readonly parameter_registry: (a: number, b: number, c: number) => void;
  readonly rtplayerfilter_filter: (a: number, b: number, c: number, d: number) => void;
  readonly rtplayerfilter_new: (a: number, b: number, c: number) => number;
  readonly rtpreceiver_dropped_units: (a: number) => number;
  readonly rtpreceiver_flush: (a: number) => void;
  readonly rtpreceiver_frame_ids: (a: number, b: number) => void;
  readonly rtpreceiver_key: (a: number) => number;
  readonly rtpreceiver_keyframe_needed: (a: number) => number;
  readonly rtpreceiver_late_packets: (a: number) => number;
  readonly rtpreceiver_lost_frames: (a: number, b: number) => void;
  readonly rtpreceiver_lost_packets: (a: number) => number;
  readonly rtpreceiver_new: (a: number, b: number, c: number, d: number, e: number) => void;
  readonly rtpreceiver_packets: (a: number) => number;
  readonly rtpreceiver_pop: (a: number, b: number) => void;
  readonly rtpreceiver_push: (a: number, b: number, c: number, d: number) => void;
  readonly rtpreceiver_set_playout_deadline: (a: number, b: number) => void;
  readonly rtpreceiver_timestamp: (a: number) => number;
  readonly rtpsender_new: (a: number, b: number, c: number, d: number, e: number) => void;
  readonly rtpsender_packet: (a: number, b: number, c: number) => void;
  readonly rtpsender_packet_spatial_id: (a: number, b: number) => number;
  readonly rtpsender_packet_temporal_id: (a: number, b: number) => number;
  readonly rtpsender_packetize: (a: number, b: number, c: number, d: number, e: number, f: number) => void;
  readonly sourceframe_colour: (a: number, b: number) => void;
  readonly sourceframe_from_planes: (a: number, b: number, c: number, d: number, e: number, f: number, g: number, h: number, i: number, j: number, k: number, l: number) => void;
  readonly sourceframe_from_rgba: (a: number, b: number, c: number, d: number) => void;
  readonly sourceframe_new: (a: number, b: number, c: number) => void;
  readonly sourceframe_packed: (a: number) => number;
  readonly sourceframe_packed_length: (a: number) => number;
  readonly __wbindgen_add_to_stack_pointer: (a: number) => number;
  readonly __wbindgen_export: (a: number, b: number) => number;
  readonly __wbindgen_export2: (a: number, b: number, c: number, d: number) => number;
  readonly __wbindgen_export3: (a: number, b: number, c: number) => void;
}

export type SyncInitInput = BufferSource | WebAssembly.Module;
/**
* Instantiates the given `module`, which can either be bytes or
* a precompiled `WebAssembly.Module`.
*
* @param {{ module: SyncInitInput }} module - Passing `SyncInitInput` directly is deprecated.
*
* @returns {InitOutput}
*/
export function initSync(module: { module: SyncInitInput } | SyncInitInput): InitOutput;

/**
* If `module_or_path` is {RequestInfo} or {URL}, makes a request and
* for everything else, calls `WebAssembly.instantiate` directly.
*
* @param {{ module_or_path: InitInput | Promise<InitInput> }} module_or_path - Passing `InitInput` directly is deprecated.
*
* @returns {Promise<InitOutput>}
*/
export default function __wbg_init (module_or_path?: { module_or_path: InitInput | Promise<InitInput> } | InitInput | Promise<InitInput>): Promise<InitOutput>;
