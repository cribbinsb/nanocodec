# Changelog

## 0.18.0 (2026-12-29)

Builds published on crates.io carry source only; no PGO. The command-line tool and C API attached
to the GitHub release (x86_64 and aarch64) are PGO builds.

**Check before upgrading:** `mux::PacketKind` has one more variant and `FrameMetadata` one more field.

- **Small anchors between the anchors of a recording** (`ltr.anchor_levels=2`, every codec, off by default): they read the last anchor
  alone, so with anchors 5 to 20 pictures apart no picture needs more than 7 decoded, not 21, for 1 to 2 % more bits on 24 camera clips
  (3 to 5 % on body-worn ones). `FrameMetadata::small_anchor`, `PacketKind::SmallAnchor` and the `small_anchor` rows of `--anchor-log` mark
  them; `mux::Clip::cut` uses them.
- **Fixed: H.264 with a second reference and a frame of delay** could name the wrong second reference after an anchor or a recovery.

## 0.17.0 (2026-12-28)

Builds published on crates.io carry source only; no PGO. The command-line tool and C API attached
to the GitHub release (x86_64 and aarch64) are PGO builds.

**Check before upgrading:** the command line now refuses options it does not know; `Encoder` asks its `RateControl` to be `Send`;
`RateControlConfig` has one more field; the AV1 decoder's `set_size_limit` is `set_limits`, and the AV2 decoder's `flush` returns
a `Result`. Details below.

- **Rare keys for recordings that are read at any moment** (`ltr.anchor_interval`, every codec, off by default): now and then a picture
  refers to the last key alone, so a reader decodes the key, that anchor and what follows it, and nothing between. Anchors come that many
  frames apart where they are cheap and up to `ltr.anchor_max_interval` where the picture moves, and a new scene brings a new key; each
  picture is measured before this is decided. `FrameMetadata::anchor` and `--anchor-log` say which pictures they are. Guide: `docs/stored-video.md`.
- **Clips from any picture of a stored stream, without coding again**: `mux::Clip::cut` takes the times, keys and anchors of the stored
  packets and names those a clip needs; an MP4 written from them with `Movie::start` hides the ones that are only decoded.
- **Fixed: H.264 with a frame of delay could show a repeated picture as the average of its neighbours.** Where nothing moved, the picture
  between two anchors could be coded as their average if that was close enough for the quantiser, though the picture before was exact. Only
  with `structure.delay_frames` 1; streams change there, and nowhere else.
- **Fixed: the H.264 decoder refused some valid files**, among them CABAC files from YouTube ("data after the CABAC slice end", "CABAC stop
  bit"), for what their encoder writes after the last macroblock of a slice. It is no longer looked at. A slice cut short is still an error.
- **Encoders and decoders can move to another thread** (Rust: `Encoder<B>` and every `Decoder` are `Send`, for all codecs), so a few
  threads can serve many streams. A stream comes out the same whichever threads its pictures are coded on. The trait `RateControl` now
  asks for `Send`: a controller of your own that holds an `Rc` or `RefCell` in one needs `Arc` and `Mutex`.
- **The H.264 decoder can begin at an open group of pictures**, as x264 makes with `--open-gop`: at an I picture that is no IDR picture,
  when its packet says that everything shown from it on is exact (a recovery point with `recovery_frame_cnt` 0). The pictures shown before
  that I picture need earlier ones and are left out without an error. It used to answer `MissingKey` until the next IDR picture. Decoding
  from the start of a stream is unchanged. The HEVC decoder did this already.
- **One decoder for every codec** (Rust: `nanocodec::Decoder`, crate `nanocodec-decoder`). Made from a codec and, for streams stored in MP4
  or Matroska, their configuration record (`avcC`, `hvcC`, `vvcC`, `av1C`, `vpcC`; packets are then length-prefixed). Push a packet with its
  time, take the pictures now due, in display order, each with the time of its own packet, its colour and its depth; `reset` jumps to
  another key frame and keeps the parameter sets. The C API and `nanocodec decode` use it. Each codec's own decoder stays, with new
  `restart`, `set_time` and (H.264, HEVC, VVC) `decode_access_unit`. The VP9 and AV2 decoders now report the colour a stream signals.
- **Limits for streams from strangers, the same in every decoder**: `set_limits(DecodeLimits { picture_samples, memory, kept_frames })` on
  `nanocodec::Decoder` and on each codec's decoder, `nc_decoder_set_limits` in C. A picture beyond one is an error
  (`DecodeError::LimitExceeded`, `NC_FROZEN_LIMIT`) before anything is allocated for it. Memory is counted at its worst case. The defaults
  are what they were. Replaces the AV1 decoder's `set_size_limit`; the AV2 decoder's `flush` now returns a `Result`.
- **Facts about a packet without decoding it**, for streams of any encoder: `nanocodec::PacketParser` (`nc_packet_parser_*` in C) reads a
  packet's headers and says whether decoding can begin there (at a key; at an open point such as an HEVC CRA picture or an H.264 I picture
  with a recovery point; no), whether every later packet decodes the same without it, and the size in pixels. Where the headers do not say,
  or name parameter sets not seen, the answer is "unknown".
- **Decode a packet only for later ones**: `Decoder::push_unshown` (`nc_decoder_decode_unshown` in C), to fetch one picture of a stored
  stream without paying for those before it. Such a packet's picture is not given out; it is skipped when nothing refers to it (in VP9,
  where the next frame may use its motion vectors, its syntax alone is read), and AV1 and AV2 film grain is left out. The wanted picture is
  the one a full decode gives. Each codec's own decoder has `set_wanted`, or in AV1 and VP9 `decode_unshown`.
- **A region of a decoded picture at any size, as I420 or RGB, in your own memory**: `nanocodec::RegionScaler` (`nc_scaler_*` in C). The
  region may lie anywhere, on odd positions too, and only its samples and the few around it that the filter reaches are read. Making
  smaller filters (Lanczos-3), so nothing aliases; any chroma format and depth goes in, 8 bits come out. RGB (3 bytes, or 4 with alpha)
  follows the matrix and range the stream signals (BT.601, BT.709, BT.2020; others are an error); a stream that signals none is taken as
  limited range, BT.709 above 576 rows and BT.601 up to there. In C, `nc_decoder_picture_colour` tells what a stream signals.
- **What a configuration record says, without decoding**: `nanocodec::stream_facts(codec, record)` takes an `avcC`, `hvcC`, `vvcC`, `av1C` or
  `vpcC` and tells the size, the shape of a pixel, range, primaries, transfer and matrix of the colours, bits, and how colour is sampled. What
  the record does not say is `None` (a `vpcC` has no size; an `av1C` no pixel shape).
- **MP4, Matroska and WebM writing as a library**: the new crate `nanocodec-mux`, in the `nanocodec` crate as `nanocodec::mux` (feature
  `mux`, on by default). It takes H.264, HEVC, VVC, AV1 or VP9 packets in decoding order with their times and writes whole files, or a start
  segment and one fragment (MP4) or cluster (Matroska, WebM) for each group of pictures, which need no seekable output. It copies an AAC or Opus
  track, writes rotation, marks droppable frames, and in MP4 can begin a clip between two keys. The configuration record (`avcC`, `hvcC`,
  `vvcC`, `av1C`, `vpcC`) and the packet in container form are public too. Packets
  copied from another file go in as they stand there, with that file's record (`VideoTrack::record`). The command line now writes its files with it; they are unchanged.
- **Hold a quality, with a bitrate ceiling** (for recordings): `--quality Q --max-bitrate KBPS [--max-bitrate-seconds S]`,
  `RateControlConfig::for_quality` in Rust, `nc_encoder_set_quality` in C. Every scene gets the quality of quantiser Q and takes the bits it
  needs, but never more than the ceiling over any S seconds, unless it needs more even at `--max-qp`. Quality and ceiling can change while the
  encoder runs. On 24 clips at 5 pictures a second it needs -3.4 to +0.7 % of the bits a fixed quantiser does at equal PSNR where the
  ceiling is roomy. Not with spatial layers. The Rust struct `RateControlConfig` has one more field, `quality_quantizer`.
- **The command line refuses options it does not know.** Every command of `nanocodec` now stops with an error on an unknown option, a
  stray argument or an option without its value. Before, all but `decode` ignored them, so a mistyped option left its default in force.
  Scripts that pass an option the command never read must drop it. Streams are unchanged.
- **The key interval can change while encoding**: `Encoder::set_key_interval`, `nc_encoder_set_key_interval` in C, and
  `--key-interval-change FRAME:N` (repeatable) on the command line. The new interval counts from the last key. The call codes no key by
  itself, but if that much has already passed, the next input is due and is the key. Rate control repays the last key over the new
  interval. Refused while intra refresh is on. Streams that do not use it are unchanged.
- **With a frame of delay, a requested key is always the first input given after `request_keyframe`.** Called between `encode_delayed` and
  `encode_waiting` while a scheduled key or a repeat was due, the request used to be met by that earlier input.

## 0.16.0 (2026-12-25)

Builds published on crates.io carry source only; no PGO. The command-line tool and C API attached
to the GitHub release (x86_64 and aarch64) are PGO builds.

**Check before upgrading:** `slower` now names a faster preset in AV1 and AV2, and what it was is `veryslow`; three
`planner.depth_removal_*` parameters are gone; and the Rust enum `Speed` has one more variant. Details below.

- **Fixed: HEVC `faster` to `slow` re-coded some frames with weaker choices.** Under rate control a frame that would overflow the buffer is
  coded again, coarser, repeating the first coding's decisions. In `fast`, `medium` and `slow`, blocks that had won as intra after a full
  mode search were re-coded with the coarse search; `faster` lost its early skips. Such streams were valid and decoded correctly; only the
  choices were not the ones made. Streams change only where a frame is re-coded; `slower`, `veryslow` and the other codecs are unchanged.
- **HEVC `slower` and `veryslow` predict from rectangular blocks**: a coding unit of 16x16 may be coded as two halves, side by side or one
  above the other, each with its own motion vector (`hevc.rect_partitions`; the standard's `PART_Nx2N` and `PART_2NxN`). Every Main profile
  decoder must support them. `veryslow` also tries 8x8 blocks only where the motion search says they pay, as `medium` to `slower` do, no
  longer everywhere. Bits at equal quality (J, 95 % range) and CPU, on two development sets of 16 clips, 150 frames, CBR:
  - `slower`: -1.4 % (±0.7) and -1.1 % (±0.8), for 9 % more instructions (9 % more cycles on a Jetson Orin Nano, five other clips).
  - `veryslow`: -2.4 % (±1.2) and -1.4 % (±1.3), with 9 % fewer instructions. The saving depends on the clip: on the Jetson's five clips
    it took 3 % more cycles.

  Streams of the other presets are unchanged.

- **The automatic pattern choice works with spatial layers** (AV1 and VP9 with `structure.delay_frames=1`). Such streams stayed in pairs, as
  did any stream of one fixed temporal layer (`--scalability L2T1`, `--temporal-layers 1`); the encoder now chooses among all patterns of the
  stream's layers. Against always pairs at medium, on 23 clips the choice was not fitted on: -0.2 ± 0.6 % (J plus instructions; AV1 L2T1
  -1.1 ± 1.1 %, no gain shown in VP9 or with three layers). Streams without a frame of delay are unchanged.
- **AV1 presets: a faster one, one more near the slow end, and evener steps.** Two names change meaning or are new; the streams of
  `medium` and `slow` are unchanged, `faster` codes within 0.3 % of before at the same speed.

  | before | now |
  |---|---|
  | - | `ultrafast` (new): 1.25 times the speed of `veryfast`, for 16 to 18 % more bits at equal quality |
  | `veryfast` | `veryfast`: about 7 % fewer bits (from two successive comparisons), 1 to 2 % more CPU time |
  | `fast` | `fast`: 3.5 to 4.5 % fewer bits, 11 to 15 % more CPU time (it sat too near `faster`) |
  | `slower` | **`veryslow`**: the same encoder settings plus a cheaper partition search, about 0.5 % fewer bits |
  | - | `slower` (new): 1.2 times the speed of the old one for 0.5 to 1 % more bits |

  Whoever passes `--preset slower` for AV1 gets the new, faster preset; pass `veryslow` for the old one. Bits are at equal quality (PSNR-YUV,
  VMAF v1 and MS-SSIM in equal thirds, constant bitrate) on two sets of about 43 development clips; CPU time is on Granite Rapids and Graviton4.
  In Rust, the public enum `Speed` gains the variant `Ultrafast`: a `match` over it without a wildcard arm needs one more arm.

- **AV1 streams that use warped motion decode with fewer instructions in the browser.** The WASM decoder has a
  SIMD kernel for the warp filter that works on bytes, as the native decoders had. Whole decode of two libaom streams
  (good quality, speed 5), WebAssembly under Node: 85.0 to 57.2 million instructions a frame at 540p (-33 %) and
  159.5 to 124.4 at 720p (-22 %). Elapsed time was not measured reliably. Our own AV1 presets do not code warped
  motion, so their streams gain nothing. The AV2 decoder uses the same kernel (gain not measured). Decoded pictures
  are unchanged.

- **AV2 presets: a faster one, and evener steps.** `veryfast` is new, 1.3 to 1.4 times the speed of `faster`. The old `slower` is now
  `veryslow`, and `slower` is a new preset between it and `slow`: whoever used `slower` gets about twice the speed for about 5 %
  more bits, and `--preset veryslow` for what they had. `faster` codes better at the same speed: chroma is rounded as at the slower presets, and small blocks
  in its light frames are skipped by weighing what they save against the bits they cost, as in all of `veryfast`'s. `slower` and `veryslow`
  search their levels faster, and the 64x64 transform is cheaper; streams of every AV2 preset change. Figures: development clips,
  `docs/handoff/av2.md`.

- **HEVC `faster` codes about 1 % better at about the same speed.** Its choice to skip small blocks now weighs what they save against the
  bits they cost. The same rule replaces the old one in VP9 `faster` and `veryfast` and VVC `faster` and `fast`, with no clear change in
  quality or speed; streams of these presets change. Figures: development clips, `docs/handoff/av2.md` "What veryfast lost". AV1's
  `veryfast` and `faster` use it too: their figures are in the table of AV1 presets above.

- **`--preset fast` with two or three spatial layers changes its streams in AV1 and VP9**, for the same reason. Bits at equal quality
  (J of the top layer, 95 % range) on 20 development clips, 150 frames, CBR, each for 2 % fewer instructions: AV1 -0.7 % (±1.1) with two
  layers and -0.2 % (±0.9) with three, VP9 +0.4 % (±0.5) and +0.2 % (±0.4). Not confirmed on the second development set.

- **Removed: `planner.depth_removal_th_32_16`, `planner.depth_removal_th_16_8` and `planner.depth_removal_qp_scale`** (also with a frame
  role's prefix, such as `light.`): setting any of them, even to 0, is now an unknown parameter. Use `planner.depth_removal_leaf_bits`
  instead: the bits each extra small block must save, 20 in the fast presets, 0 for no removal. Its unit differs, so old values do not carry over.

## 0.15.0 (2026-12-24)

Builds published on crates.io carry source only; no PGO. The command-line tool and C API attached
to the GitHub release (x86_64 and aarch64) are PGO builds.

### Encoders

- **Fixed: HEVC streams with temporal layers broke a rule of the standard.** They set the temporal
  nesting flags in the VPS and SPS (and so in MP4 and MKV headers), which require the pictures above the
  base layer to be marked as temporal sub-layer access pictures (NAL types TSA_N and TSA_R, H.265
  §7.4.2.2); they were marked as ordinary trailing pictures (TRAIL_N, TRAIL_R). Affected: every HEVC
  stream coded with two or three temporal layers (`--temporal-layers`, `--scalability L1T2` or `L1T3`,
  `layers.count`, fixed or adaptive) by every release from 0.1.0 to 0.14.0. No HEVC preset turns layers
  on by itself. They decode correctly in the decoders we test with, but a strict stream checker may
  reject the streams, and a server could not see from the NAL types where a receiver may switch up a
  layer. Only the NAL unit type of those pictures changes; HEVC streams without layers are unchanged.
  `nanocodec extract` and `packetize` of 0.14.0 and earlier refuse the new types.

- **Fixed: the H.264 level left out the decoded picture buffer.** `level_idc` was chosen from the picture size,
  the frame rate and the bitrate, not from the reference frames the stream keeps (`MaxDpbMbs`, H.264
  Table A-1). With the default four, small pictures at low frame rates were labelled level 1.1 and need
  1.2: more than 225 macroblocks (320x180 to 352x288) at up to 10 frames per second (7.5 at 352x288), at a fixed
  quantizer or a bitrate under about 240 kbit/s. Only that one byte of the sequence parameter set changes; at
  larger sizes or higher rates nothing does.

- **First-key refinement runs again wherever it is set.** Shortly after the first key frame, the encoder
  re-spends bits on well-predicted blocks. Switching the reuse term off (0.14.0) had also switched this
  off in many presets. CBR streams change at HEVC faster, fast, medium and slower; H.264 and VP9 faster and
  up; AV2 faster and fast; VVC faster, fast, slower and veryslow. On 16 development clips with one key frame in
  150: J -0.6 to -1.4 % at the six presets checked, from about three of the clips. It acts once per
  stream, so long streams gain less.

- **Fixed: `--frame-drop` in a stream whose temporal pattern changes.** An input dropped just where frames
  without layers follow a layered section moved the old section's place on, so the next frames were coded in
  the old pattern instead of the one chosen. In H.264 the encoder can then stop with an error, as a frame
  refers to a picture the decoder no longer holds. Affected: 0.13.0 to 0.14.0, streams with adaptive
  temporal layers, a bitrate and `--frame-drop` (or the libraries' `frame_drop`). The presets with such
  layers are H.264 veryfast, faster and fast, AV1 veryfast and faster, and AV2 faster and fast; in other
  presets and codecs, `layers.count` 2 or 3. It is rare: of 182 streams at those presets and very low rates
  one changed (H.264 faster), and none stopped. Streams without frame dropping are unchanged.

- **Fixed: `--simulate-loss` left out two frames** where it named one that `--frame-drop` had dropped in a layered
  AV1 or VP9 stream without delay.

- **New, off by default: one frame of delay, with B frames, in H.264, HEVC, AV1, AV2, VP9 and VVC**
  (`structure.delay_frames=1`). Frames can be coded in pairs, the second first, so that the first can predict from
  both sides; the encoder chooses by section between pairs, layered pairs, plain order and temporal layers. Every frame leaves exactly one frame interval later than without it. Streams that leave it off are unchanged.
  - **Gain** against no delay at medium, CBR, first second included, on 33 held-out clips (J, 95 % range, negative is better):
    AV1 -7.1 % (-9.7 to -4.6), HEVC -6.8 % (-10.8 to -3.2), H.264 -6.4 % (-8.9 to -4.2), AV2 -4.7 % (-6.6 to -2.8),
    VP9 -4.7 % (-7.0 to -2.5), VVC -4.2 % (-7.5 to -1.1). By set: our own clips -5.0 to -10.1 %, VC-1K -2.5 to -5.1 % (AV2 not clear of zero),
    AOM-CTC -1.8 to -7.9 % (not clear of zero there in HEVC and VVC). Some fast outdoor scenes lose, the worst by about 15 % (VVC).
    CPU is not in these figures, and only medium was measured on held-out clips.
  - **The automatic choice** gains another 1.2 ± 0.9 % over pairs throughout (J plus instructions; 54 clips, six codecs). This is a second
    look at clips first used with an earlier table, which gave 1.2 ± 1.0 %. Clear on VC-1K (-1.8 %) and in AV1 (-3.0 %), AV2 (-3.3 %) and
    H.264 (-1.2 %); on our own clips (-0.5 ± 1.2 %) and in HEVC, VP9 and VVC no gain is shown, nor
    on five streams of two to three minutes (-0.6 ± 2.1 %; a fixed surveillance camera lost 1.5 %). Choosing costs at most 0.15 % of the
    instructions. After a scene cut it learns afresh.
  - **Limits of the choice:** streams with spatial layers stay in pairs. A light that blinks every few pictures keeps it from deciding, so the
    pattern in force stays; blinking every 10 pictures made it switch often and lose 0.6 to 0.8 dB against pairs (synthetic). Shake that moves
    every picture independently of the last makes it leave pairs where pairs are better (synthetic; real shaking clips gain, by an offline estimate).
  - **CPU at medium, measured with pairs throughout:** HEVC +9 % and AV1 +7 % cycles on an Apple M4, +13 and +12 % on a Jetson. By instruction counts
    only: H.264 +14 %, VP9 level, AV2 -4 %, VVC -9 %.
  - **Works with** a new stream size (`Encoder::set_resolution`, `--resize`), long-term references with loss reports,
    intra refresh (H.264, HEVC, VVC, AV1), AV1's adaptive coded size, spatial layers (AV1, VP9), frame dropping, MP4 and Matroska files and
    `nanocodec session`. A lost frame that others need freezes two pictures instead of one.
  - **Limits:** Chrome's WebRTC does not play H.264 with B frames: leave the delay off there. HEVC is untested in
    Chrome's WebRTC. NVIDIA's own bitstream parser (`vp9_cuvid`) leaves out frames shown by `show_existing_frame`, so it does not
    play VP9's pairs. A fixed B pattern (`structure.pattern` 4 or 5) is refused in streams with temporal layers.
  - **For callers:** `structure.pattern` fixes one pattern (pairs, layered pairs, flat, L1T2, L1T3), and a caller's own rate
    controller may change it at every mini-GOP. Rust callers use `Encoder::new_delayed` and `encode_delayed`. With frame dropping, VP9, AV1
    and AV2 return a few bytes for a dropped frame that must be sent (`FrameMetadata::stands_in`; `dropped` still
    means nothing to send).
- **One frame of delay in the browser demo and module.** Each live view has "One frame of delay" under Advanced, off by
  default, for all six codecs (`delay=1` in a link). A comparison with such a view shows all its views one frame
  later, on the same source picture. It goes with long-term references, intra refresh and spatial layers, not with a
  fixed number of temporal layers.

### Libraries

- **B frames in the C API and over RTP** (`structure.delay_frames`, off by default as above; H.264, HEVC, AV1 and VP9 in the C API, VVC
  too with `encode --rtp`). An encode call may then give no packet, or two: `nc_encoder_next_packet` fetches the
  second, and `nc_encoder_flush` the last ones at the end. The decoder gives pictures in display order through
  `nc_decoder_next_picture`; `nc_decoder_release` shows what waits for a lost picture, so that a loss adds no delay.
  Existing callers need no change but must be recompiled: `nc_picture` has a new last field, `index`.
  Chrome's own WebRTC receiver plays AV1 and VP9 streams with B frames, and not H.264 ones (docs/handoff/rtp.md).
- **Our H.264, HEVC and VVC decoders show pictures sooner in streams with B frames that reorder by one
  picture:** as soon as nothing can come before them, not one picture later. The order is the same. In other encoders' streams of
  this kind, a picture that a later key frame tells the decoder to discard may now have been shown already.
- **H.264 with B frames counts pictures one apart** (`pic_order_cnt_lsb`), so that a decoder knows at once that none is missing.
- **Rust:** `nc_encoder::SentUnits` turns the frames of any encoder into units to send; `rtp_layer_frames` takes one.
  `nc_rtp::LayerFrame` has a new field, `disposable`.
- **RTP receiver:** a unit may be older than the one before it. The playout deadline looks at the two units after a gap.
  With a Dependency Descriptor, a damaged frame that no other needs (the top layer of L1T2) no longer asks for a key frame.
- **RTP, a known departure:** in AV1 and VP9 streams with B frames a hidden picture shares the RTP frame of the picture
  shown with it. RFC 9628 §4.2 requires a VP9 picture ID of its own for it, and the AV1 format's Appendix A one coded frame in an
  RTP frame; Chrome plays only the form we send (docs/handoff/rtp.md).
- **Fixed: VVC pictures around a key picture inside a sequence (CRA, GDR)** are output in order; those waiting left early.

### Configuration

- **H.264 `slower` is removed.** It coded slightly worse than `slow` and took about 1.2 times its
  time; use `slow`, whose streams are unchanged. `--preset slower` with H.264 is now an error that
  lists the codec's presets. The other codecs keep theirs.

## 0.14.0 (2026-12-22)

Builds published on crates.io carry source only; no PGO. The command-line tool and C API attached
to the GitHub release (x86_64 and aarch64) are PGO builds.

### Results

- Figures below are from our development checks (J = PSNR-YUV, VMAF v1 and MS-SSIM in equal
  thirds, CBR benchmark conditions), against the build before the change at the same preset;
  negative is better. They are not the benchmark pages' results.
- **Measured against 0.13.0** by the benchmark procedure on 30 held-out clips, on AWS x86 and
  Graviton, all presets of a codec averaged (the history page): encoding takes 1.3 to 2.0 % less
  CPU over all codecs. At equal quality, bits change by -1.4 % for H.264, about -0.2 % for VVC, VP9, AV1
  and AV2 and +0.3 % for HEVC with one key frame in 600; with a key every 150
  frames by -0.2 % for H.264, -0.1 % for AV1, 0.0 % for AV2, +0.1 % for VP9 and VVC and
  **+0.7 % for HEVC** (medium +1.4 %, slower +1.6 %). HEVC's and VVC's PSNR-YUV improves and their
  MS-SSIM gets worse, by about 2 to 3 %.
- 0.13.1 was 0.13.0 with fixes only, so this is the first release with the engine changes made
  after 0.13.0's code (2026-12-11).

### Encoders

- **One chroma policy for H.264, HEVC, VVC and AV1:** the chroma step follows luma's and the last
  picture's luma/chroma error ratio, measured in the shared engine (`chroma.policy` 2, AV1's since
  0.11.0, now the default). Streams change at every preset of H.264, HEVC and VVC:
  J -1.5 to -2.3 % at the nine presets screened, CPU within about 1 %. Known costs: HEVC veryslow
  trades luma (PSNR-Y +1.5 %) for chroma; chroma itself is worse on most AOM-CTC clips, where luma
  gains; a colour-only change on still luma is followed up to about 4 levels behind in H.264
  (before: under 3). VP9 and AV2 keep their own chroma settings.
- **H.264: one static path at every preset** (`decision.refined_skip`) in place of the early skip
  test. That test left a faint edge moving over a still background behind at 24 of 65 preset and
  quantizer points from veryfast to slow; the new path does at 2. J -0.1 to -0.6 % from veryfast to slow
  for +0.4 to +2.4 % CPU; slower, which had no early test, takes 1.3 % less CPU for J +0.2 % and
  leaves the edge at two quantizers.
- **AV2:** flexible motion-vector resolution at every preset, the intra edge filter from medium to
  slower, intra bi-prediction at slower. Held-out clips: J -1.1 % at medium for the first, then
  -0.3 % (medium) and -0.7 % (slower) for the rest.
- **The temporal reuse term is off in every codec and preset** (`persist.reuse`,
  `persist.reuse_keys`, `persist.reuse_level_price` 0): it did not price what it spent. 1.9 to
  4.3 % fewer instructions at faster and fast, J -0.4 to +0.5 %.
- **Rate control:** when the encoder changes between flat and layered frame structures, the
  quality level is carried over at an unchanged spend. Before, the eight frames after a switch
  took from 0.45 to 1.5 times the bits they should have.
- **VVC:** cheaper motion-vector pricing, streams unchanged by it: 2 to 6 % fewer instructions at
  faster and medium.

### Fixes

- **Streams no longer depend on the machine:** the encoder's transcendental functions come from one
  portable implementation instead of the platform's maths library, whose last bit differs between
  systems and could change a decision.
- **HEVC and VP9:** the final intra decision no longer reads samples left in the picture by an
  earlier coding of the same block.
- **AV1:** a stream with `--intra-refresh` recovers from a lost frame (decoders stopped at the next
  one); a frame larger than one tile is refused when the encoder is created.
- **AV2:** recovery from a long-term reference that is the key frame is decodable; no delta-q syntax
  on frames without block offsets.
- **VVC:** intra refresh never predicts from samples not yet refreshed; block quantizers are coded in
  layered streams too.
- **Spatial layers** use the preset's psychovisual, light-superblock and filter settings, as
  single-layer frames do.
- **Per-frame parameters** (`key.`, `nonbase.`): a value that belongs to the whole stream is refused
  when the encoder is created. Before, some wrote streams no decoder accepts.
- **RTP receiver:** a sender that restarts at a lower sequence number is followed at once (its
  packets were dropped as late until it caught up), and what one unfinished unit may hold is
  bounded (16,384 packets, 64 MiB).
- **C API:** after a panic an encoder or decoder returns `NC_ERROR_INTERNAL` from every later call,
  instead of running on half-updated state. No ABI change.
- **Command-line decoder:** a picture may be preceded by every parameter set H.264 can name (288);
  more than 16 was refused. H.264 keys now carry one picture parameter set per chroma offset,
  about 18.
- **AV2 decoder:** four- and eight-sample motion-vector precisions in streams like our own.

### Configuration

- **Removed: `analysis.predict_audit`** (off in every preset): setting it is now an unknown
  parameter. Also removed, none of them set differently by any preset: the rate controllers 1, 2
  and 5 of `rate.controller`, `rate.base_mc_aq_qp`, `rate.key_aq_qp`, `rate.recode_replay`, `rate.key_hold_still`, `rate.key_repay_still_from`,
  `rate.key_level_mean`, `rate.key_level_finer`, `hold.refine_after_cadence`,
  `layers.propagation_gate`, `decision.nonbase_disposable_only` and
  `vvc.trellis_key_lambda_scale` (use `quant.trellis_key_lambda_scale`).
- `rate.aq_strength` acts at a fixed quantizer only; under rate control it has no effect.
- Settings that would have no effect for the codec or rate mode are refused when the encoder is
  created, instead of being ignored.
- With `chroma.policy` 2 the per-codec chroma offsets of H.264, HEVC and VVC
  (`h264.chroma_qp_offset` and its HEVC and VVC counterparts) have no effect; set
  `chroma.policy` 0 to use them.

### Known issue

- **VVC with an explicit adaptive two-layer structure (L2, adaptive):** the temporal-layers
  conformance case `L2-200x120-40-key300-adaptive` decodes 21 frames where 40 are expected
  (`tools/ci/vvc_temporal_layers.py`). Present since 0.7.0; the shipped presets do not use it.

## 0.13.1 (2026-12-17)

0.13.0 with fixes only. Encoded streams are unchanged unless `--frame-drop` is on.

- The crates build on every rustc from the declared minimum, 1.90. 0.13.0 did not compile on
  rustc 1.97.1 (`nanocodec-encoder`) and, in `nanocodec-dsp` and `nanocodec-av1`, on 1.90
  (issue #1, reported by KidIkaros).
- **`--frame-drop`** (`RateControlConfig::frame_drop`) no longer drops every later frame after one
  bad size forecast: a frame is coded once the buffer has drained (issue #2).
- The command-line tool says when a target bitrate is out of reach at `--max-qp`, which is a hard
  limit (issue #2, reported by KidIkaros).

## 0.13.0 (2026-12-11)

The code of main at a36cdea70 (2026-12-11). Builds published on crates.io carry source only; no
PGO. The command-line tool and C API attached to the GitHub release (x86_64 and aarch64) are PGO
builds.

### Results

- The results site measures this code (the PGO build of a36cdea70) on VC-1K and AOM-CTC, and on
  the "ours" held-out set, on both timing machines (c8i.metal-48xl and c8g.metal-24xl), against
  the same reference runs and x264 medium zero line as 0.6.0's pages.
- The history page shows the builds of 2026-12-09, -10 and -11 on the whole VC-1K and AOM-CTC
  sets as well as the 30-clip fast subset. Their speed-quality fronts are level overall: on
  AOM-CTC the mean front BD-J is -33.60 / -33.65 / -33.64 % (x86), and on VC-1K the 12-09 build
  is 0.2-0.25 points ahead, so this release takes the most recent.

### Encoders

- **One structure chooser** for every rate-controlled stream in every codec: a learned choice
  of the temporal structure per section (flat, L1T2, L1T3 and their cadences) replaces the
  adaptive layer rule; one QP cadence, one key-rate set and one block-term set for every codec
  and preset.
- **Disposable pictures** (those no later frame reads) skip work that cannot reach the output:
  no loop filter, SAO / ALF or CDEF search on an unread picture, no statistics fed forward.
- **Slowest rungs:** the second reference (without its full decision and hold) for every codec.
- **Rate control:** the first key is planned no finer than the bits-per-pixel prior and is coded
  again past its cap x 1.3; undershoot credit only under the strict buffer's headroom line.
- **H.264:** early skip on at veryfast, faster and fast; a macroblock coded without residual is
  reported as skipped; long-term reference slots are checked where they are predicted from.
- **AV2 / VP9:** chroma changes on still luma are coded (AV2); VP9 codes no segmentation on a
  frame where no block took a non-zero offset.

### Configuration

- **`rate.cadence_period` and `rate.cadence_startup_period` accept only 1, 4 or 8** (0 also
  for the start-up period, meaning none), after rounding to the nearest integer as before (3.6
  is 4 and 8.1 is 8; 5.6, which is 6, is refused; the raw range stays 1 to 16). The QP cadence now runs on a grid of four-coded-frame
  chunks from each key: 4 boosts the first frame of every chunk, 8 that of every other chunk.
  Any other period, which the range allowed before (1 to 16, e.g. 2, 3, 5, 6 or 16), is
  refused when the encoder is configured, through every path that takes named parameters
  (CLI `--param`, Rust `ParamOverrides`, the C API's named float parameters, the web module's
  textual overrides). Every configuration that is still accepted codes exactly as before; every
  shipped preset and codec default is one of them.

- **Behaviour change: an explicit temporal layer count is now coded exactly.** `--temporal-layers
  N` and `--scalability LxTN` (CLI), `nc_encoder_config.temporal_layers` 1 to 3 (C API) and the
  demo's layer choice now code exactly N layers on every frame (`layers.count=N`,
  `layers.adaptive=0`): 1 is flat, 2 is L1T2, 3 is L1T3. Without a count (no option; C API 0;
  the demo's new default "Preset's own") the preset's own structure applies, as before. A
  `--param` / `--params` / `nc_param` setting of `layers.count` or `layers.adaptive` still wins
  over the count. Before, 1 meant the same as no count (H.264 at every rung and AV1
  faster/veryfast, AV2 fast/faster kept their adaptive three layers), 2 and 3 went through the
  adaptive rule and often coded flat, and a preset's `layers.count` won (H.264 veryfast asked
  for 2 coded 3). Who is affected: a CLI caller passing `--temporal-layers 1` to H.264 or to
  those AV1/AV2 rungs now gets a flat stream (drop the option to keep the preset's structure);
  callers passing 2 or 3 get fixed layers instead of adaptive ones; a C caller that set
  `temporal_layers = 1` explicitly (the old default value) now gets a flat stream:
  `nc_encoder_config_default` now fills 0 (the codec's own structure), so a caller that keeps
  the default is unchanged. The C struct's layout is unchanged. The web module's
  `BrowserEncoder` takes the count as a new optional last argument, `temporal_layers`
  (absent: the preset's own structure).

- **`layers.adaptive_max_noise_residual` and `layers.adaptive_noise_compensable` are
  deprecated:** the noisy-still layer gate now reads a share of coherently moving blocks,
  `layers.adaptive_noise_max_motion` (0 switches it off). The old names still load: a
  residual limit of 64 or a compensable limit of 0 (v0.12.0's off settings) switch the new
  gate off, and the former defaults (residual 1.3 or 1.8, compensable 0.03 or 0.2) have no
  effect. Any other value is refused when the encoder is configured, since its units no
  longer exist: set `layers.adaptive_noise_max_motion` instead.
- **Removed: the zero-gate network and the noise-relative quality floor** (both off in every
  preset; shipped streams are unchanged). The nine `analysis.zero_gate_net_*` parameters
  (`weight`, `h0` to `h7`) and the three `rate.noise_floor_scale`, `rate.noise_floor_max_qp` and
  `rate.noise_floor_max_qp_starved` are gone: setting any of them, even to 0, is now an
  unknown parameter. There is no replacement.
- **`scene.detect`, `scene.cut_ratio`, `scene.history_ratio` and `scene.min_key_interval` are
  deprecated and have no effect:** the scene-cut detector is retired (it was off in every preset;
  shipped streams are unchanged). The names still load with any value in range; a cut is coded as
  an inter frame, and a key comes only on schedule or on request. `SceneParams` stays exported
  with its fields, which nothing reads.

### Rust API

- **Removed:** `RateControlConfig::temporal_noise_stat` and `RateControlStats::residual_sigma`
  (public in v0.12.0); code that reads or sets them no longer compiles. The temporal-noise
  statistic they carried is no longer computed.

### Diagnostics

- **Rate log (`--rate-log`):** the `residual_sigma` column (column 12) is removed; every later
  column moves left by one. Readers that select the remaining columns by header name are
  unaffected; a reader that asks for `residual_sigma` needs updating.
- **Label dump:** the superblock columns `sb.gate_inputs`, `sb.has_gate_inputs` and
  `sb.gate_sads` (the zero-gate network's training data) are removed.

### Known issue

- **VVC with an explicit adaptive two-layer structure (L2, adaptive):** the temporal-layers
  conformance case `L2-200x120-40-key300-adaptive` decodes 21 frames where 40 are expected
  (`tools/ci/vvc_temporal_layers.py`). Present since 0.7.0; the shipped presets do not use it.
  Every other conformance suite passes (docs/results/conformance-2026-12-11).

## 0.12.0 (2026-12-02)

Builds published on crates.io carry source only; no PGO. The command-line tool and C API attached
to the GitHub release (x86_64 and aarch64) are PGO builds.

### Results

- Figures below are from our development checks (the day's rotating clip draw, J = PSNR-YUV, VMAF v1
  and MS-SSIM in equal thirds, CBR benchmark conditions), against the build before the change at the
  same preset; negative is better. They are not the benchmark pages' results.
- Release check for AV1 (local screen, this release's code against the build before its two rate
  control reader fixes): fast score -0.18 [-0.49, +0.13] over 62 clips (dJ +0.02 %, CPU -1.33 %);
  medium +0.20 [-0.17, +0.66] over 16 clips (dJ +0.29 %, CPU -0.63 %). Neither differs from zero
  at 95 %.

### Encoders

- **AV1 and VP9:** per-quadrant motion search on from medium to slower.
- **Analysis on the reconstruction:** the engine's static test and reference-error measurement now
  read the reconstruction (one shared static test, H.264's, in the engine for every codec); rate
  control's temporal hint and the noise estimate read the scene's own change (defect fixes).
- **In-loop filtering per superblock row** now also in AV1, HEVC and VVC (VVC's ALF on the last
  row), so the reconstruction is filtered while still in cache.
- **Zero-copy input:** the caller's frame is read in place, area by area, instead of copied into an
  encoder buffer first.
- **Exact speed-ups (identical streams):** chroma residuals proven to quantise to nothing skip the
  transform (AV1); a vectorised VVC dependent-quantisation trellis; H.264 skip runs and AV2 CDF
  adaptation in fewer passes; the whole-input source taken once per frame.

### Decoders

- Every decoder checks the coded end of each slice and tile, so truncated packets are refused. The
  H.264 CABAC slice-end check accepts the extra end bit x264 writes.

### Build and code

- Large modules across every codec, the engine and nc-dsp are split into smaller ones (pure moves).

## 0.11.0 (2026-12-01)

Builds published on crates.io carry source only; no PGO.

### Results

- The history page adds this release's PGO build as its 2026-12-01 point, on the 30-clip fast subset, on
  Arm (AWS Graviton 4) and x86 (Intel Granite Rapids): https://cribbinsb.github.io/nanocodec/results/.
- Figures below are from our development checks (the day's rotating clip draw, J = PSNR-YUV, VMAF v1
  and MS-SSIM in equal thirds, CBR benchmark conditions), against the build before the change at the
  same preset; negative is better. They are not the benchmark pages' results. Since this release,
  changes to shared encoder code are adopted on a local screen (the same draw and rule, encodes timed
  on quiet cores and cross-checked by instruction counts); SIMD and dispatch changes still use both chips.

### Encoders

- **H.264:** disposable (top-layer) frames run their own coarse motion search instead of reusing
  rescaled vectors from an earlier frame (veryfast dJ -0.78 % at CPU +1.2 %, faster -1.33 % at +1.2 %);
  a cheaper key frame at veryfast (dJ -0.77 %); the zero-residual bound at veryfast and the key-frame
  setup at medium to slower brought in line with the other codecs.
- **AV2:** tools and settings brought to parity with our AV1 where the two codecs share them
  (faster dJ -1.0 %, medium -1.4 %, slower -2.1 %); the shared energy zero bound at every rung.
  Chroma-from-luma is available (`av2.cfl`) but off: it did not pass at medium.
- **AV1:** switchable interpolation filters at medium to slower; a chroma mode policy change.
- **VVC:** AMVR on every rung, a chroma QP offset, the shared zero bounds. Intra multi-type tree
  (`vvc.intra_mtt`) and a rebuilt dependent quantisation are available but off.
- **Exact speed-ups (identical streams):** the engine's luma statistics of a block's prediction are
  reused instead of measured again in VP9 (faster -1.1 % instructions) and AV2 (-0.8 %); the shared
  zero-residual test is answered from statistics the caller already has (AV1 -0.2 to -0.3 %); several
  AV1 and VVC kernels.
- **In-loop filtering per superblock row:** the engine filters each superblock row as soon as coding
  is far enough ahead, so the reconstruction is filtered while still in cache; H.264 first (identical
  streams), the other codecs keep their whole-frame filter for now.
- **Temporal layers:** the adaptive structure can code two-layer mini-GOPs inside a three-layer stream
  (`layers.adaptive_deep_max_camera_motion`), off by default.
- **Correctness:** fixes from a full code review (rate control, AQ, planning, analysis; AV2 TCQ with
  quantiser matrices and skip mode at picture edges; VVC LFNST conformance and long-term pictures;
  bit reader edge cases).

### Build and code

- PGO now trains on the benchmark's conditions with a new public-domain training set (NASA/NOAA cuts).
- The AV1 backend and the shared mode decision are split into smaller modules (pure moves); a CI check
  now limits source files to 1,500 non-test lines.
- Research options are hidden from `help` (`help --developer` lists them).

### Known issues

- Two browser demo page tests failed at release time (a warm-up interrupt test and a 2.7 px label shift
  at phone width); the codecs' own tests and stream conformance passed.

## 0.10.0 (2026-11-30)

Builds published on crates.io carry source only; no PGO.

### Results

- The BP-4 benchmark pages (CBR, low delay, one thread) still measure development build 23c962d8b. The
  history page adds this release's PGO build as its 2026-11-30 point, on the 30-clip fast subset, on Arm
  (AWS Graviton 4) and x86 (Intel Granite Rapids): https://cribbinsb.github.io/nanocodec/results/.
- Figures below are from our development checks (the day's rotating clip draw, J = PSNR-YUV, VMAF v1
  and MS-SSIM in equal thirds, CBR benchmark conditions, CPU timed on c8i and c8g from the same encodes),
  against the build before the change at the same preset; negative is better. They are not the benchmark
  pages' results.

### Encoders

- **Replay and remediation of 11-23 to 11-28:** the encoder's preset and default values went back to
  their 11-23 state, and each later adoption was replayed one at a time through a timed speed-quality
  gate on both chips, kept only where it moved the rung's front forward, and switched on along a
  contiguous range of each codec's preset ladder (no rung left out between two that take it). Changes
  that did not pay were left out or kept off with a fix to try. Among the outcomes: cold-start temporal
  scaling is off in every codec (its gain came mostly from one clip); periodic-key caps that shrink keys
  on still content (H.264 0.85 on every rung; VP9, AV1, AV2 and VVC per rung).
- **One first-key setup for every codec:** the same first-key cap and refinement in the engine defaults
  on every rung, with each codec's first-key size estimate calibrated so that it spends about its plan
  (HEVC and VVC had spent 75-86 %). Medium adoption checks: H.264 dJ -0.11 %, HEVC -0.07 %, VVC -0.50 %,
  AV1 -0.66 %, AV2 +0.01 %, all passing the gate; VP9 joined after the replayed re-codes below (dJ
  -0.77 %, CPU +1.7 to +2.2 %). H.264 and AV1 veryfast keep their earlier first key (they failed there).
- **Replayed re-codes:** a frame re-coded because it overflowed the rate buffer now keeps the previous
  coding's decisions (partitions, vectors, modes) and redoes only quantisation, reconstruction, filters
  and entropy coding at the new quantiser; AV1, AV2 and VP9 also keep some of their own leaf choices.
  Engine default in every codec. Time in re-coded frames, medium: VP9 -24 %, HEVC -24 %, H.264 -13 %,
  VVC -12 %; medium checks dJ -0.13 to +0.09 % with CPU -0.7 to +0.5 %, all passing.
- **Unification:** per-rung differences that did not pay were removed, each through the gate on 62
  clips: one chroma offset per codec in AV1, AV2 and VP9; the contrast-sensitivity trellis with
  SSIM-weighted RD from slow down in AV1 and AV2 and at slower in H.264 and VP9; H.264's psychovisual
  decision term off and scaling lists on at every rung (medium -0.54 on the gate's score, CPU -2 %); a
  shared lambda-scaled intra-split gate (H.264 faster to slower); VP9's non-base loop-filter switch gone.
- **8x8 inter blocks gated on the motion search's 8x8 gain** (HEVC and AV1 medium to slower, VVC medium
  and slow, VP9 slow): HEVC medium dJ -1.25 %, VVC medium -1.59 %, AV1 slower -1.09 %, at +2 to +6 % CPU.
- **Psychovisual RD as a switch** (`--psy-rd STRENGTH`, the C API's `psy_rd`, the browser module and the
  demo; default off): a texture-energy term in the mode decision, in all six codecs.
- **Fixes:** VP9 no longer offers a new motion vector outside the decoders' vector bound (latent: no
  shipped preset's stream changed); in-frame rate control no longer steers a frame by its own discarded
  coding. The key-size re-code and its plan-first coding were removed (off on every rung).
- **Speed:** further exact hot-path speed-ups (streams unchanged) across the six codecs.

### Decoders

- Further exact kernel speed-ups (output unchanged), mostly AV1 and AV2: inverse transforms, palette,
  super-resolution rows, motion projection, loop restoration and intra prediction, on AVX2, AVX-512 and
  NEON.

### Platforms

- **WebKit (Safari):** the browser module's SIMD128 build decodes every VP9 (305/305) and VVC (222/222)
  conformance stream correctly in WebKit again. Both were WebKit JIT miscompiles (exact with its
  optimizing tier off), avoided by restructuring our VP9 and VVC intra kernels; output unchanged.

### Demo

- Keyboard shortcuts: frame step, ten-frame jumps, play/pause, Home, layout, analysis, and `?` for the
  list; a paused comparison stays paused when a setting changes. The psychovisual RD switch on the page.

## 0.9.0 (2026-11-28)

Builds published on crates.io carry source only; no PGO.

### Results

- The BP-4 benchmark pages (CBR, low delay, one thread) still measure development build 23c962d8b. The
  history page adds this release's PGO build as its 2026-11-28 point, on the 30-clip fast subset, on Arm
  (AWS Graviton 4) and x86 (Intel Granite Rapids): https://cribbinsb.github.io/nanocodec/results/.
- Figures below are from our development checks (the day's rotating clip draw, J = PSNR-YUV, VMAF v1
  and MS-SSIM in equal thirds, CBR benchmark conditions), against the previous build of the same preset;
  negative is better. They are not the benchmark pages' results.

### Encoders

- **Psychovisual tools:** HEVC default scaling lists and H.264 8x8 psychovisual lists on every rung
  (medium: J -1.4 % HEVC, -0.8 % H.264 on the quick check; 600-frame check on 12 clips -2.5 % and -1.7 %);
  a contrast-sensitivity-weighted trellis with SSIM-weighted RD on HEVC slow, slower and veryslow and on
  VVC slow, slower and veryslow (HEVC -1.4 to -1.8 %, VVC -0.5 to -0.8 %, at +5 to +9 % CPU). This is a
  perceptual trade: PSNR is worse on every rung (HEVC medium +2.7 %, H.264 medium +1.6 % BD-rate on
  PSNR-YUV), VMAF and MS-SSIM better.
- **High rates on the fast rungs** (rate-scaling audit, `docs/analysis/rate-scaling-audit-2026-11-28.md`):
  speed shortcuts on H.264 Veryfast, Faster and Fast, HEVC Faster, AV1 Faster, VP9 Veryfast and Faster,
  AV1/VP9 two- and three-layer Fast and AV2 Faster stop below half the quantiser range, where they capped
  quality. At 4-9 Mbit/s on five 720p clips, BD-rate (PSNR-YUV and MS-SSIM) improves by 4 to 16 % on these
  rungs; at 300-800 kbit/s by 0 to 1.5 %.
- **AV1 and VP9 chroma:** the finer chroma quantiser offset now ramps in with the quantiser, so chroma no
  longer takes luma's bits at high rates (AV1 medium J -0.5 %; BD-rate at 4-9 Mbit/s -2.7 % AV1, -8.8 %
  VP9).
- **AV1 key frames:** a key-frame intra bundle (transform-type search, chroma modes by coded cost,
  key-only loop restoration) on veryfast to slower (J -0.5 to -1.0 % on the quick check), and up to four
  CDEF strength sets per block on key frames on every single-layer rung.
- **H.264:** base-frame motion-confidence AQ off on every preset: 1.9 to 4.6 % less CPU on c8i and c8g, J
  -0.6 % (medium) and -0.2 % (fast).
- **Loss-aware CBR** (`rate.loss_aware`, off by default): frame caps from the packet-loss estimate,
  backoff of lost key frames and reinvestment of their saved bits; in the CLI session, the C API
  (`nc_encoder_set_packet_loss_rate`), the browser module and the demo. In our loss simulator (1000 kbit/s,
  10 % uniform loss, 3 clips x 2 seeds, loss feedback only): at 200 ms round trip, H.264 +1.08 dB PSNR-YUV
  and first picture 924 to 508 ms, AV1 +0.41 dB and 728 to 488 ms; at 50 ms round trip H.264 is 0.69 dB
  worse (+0.32 dB with the transport's loss hint).
- **Speed:** further exact hot-path speed-ups (streams unchanged) across the six codecs.

### Decoders

- **AV2:** faster inverse transforms (packed word paths on x86 and NEON, shared fixed butterflies,
  reused transform scratch) and a fix to the inverse DST's dimensions at dispatch.

### Platforms

- The browser module's SIMD128 build no longer crashes rustc (an LLVM fault in one AV2 forward-transform
  kernel, avoided by moving its row pass into its own function; output unchanged).

### Tooling

- Every measurement job states its expected wall time and cost before launch; heartbeats and one watchdog
  report failed or stalled jobs; GPU scoring overlaps encoding; data retention and cleanup are automatic.

## 0.8.0 (2026-11-27)

Builds published on crates.io carry source only; no PGO.

### Results

- The BP-4 benchmark pages (CBR, low delay, one thread) still measure development build 23c962d8b, as
  for 0.7.0. The history page adds this release's PGO build as its 2026-11-27 point, on the 30-clip fast
  subset, on Arm (AWS Graviton 4) and x86 (Intel Granite Rapids): https://cribbinsb.github.io/nanocodec/results/.

### Encoders

- **Rate control:** a stillness-adaptive cap on periodic key frames on every codec and preset
  (`rate.key_cap_buffer` 1.0, was 0.4): a key frame in still content may take more of the buffer;
  periodic keys of H.264, HEVC, AV1 and VP9 Default without the reuse offsets (`persist.reuse_keys` 0).
- **Mode decision:** one shared split test past every early no-split exit (`planner.split_override`, on by
  default; off on the presets where the final check found it worse).
- **Presets:** VVC variance AQ (`rate.aq_strength` 0.25), H.264 key-frame intra trellis and a leaner
  Slower, H.264 Fast key trellis, HEVC Slow with four intra RD candidates.
- **Transport and output:** RTP payload formats for H.264, HEVC, VVC, AV1 (with the Dependency
  Descriptor) and VP9 (`encode --rtp`, the C API and the browser module); VP9 spatial SVC in libvpx's
  layout; MP4, MKV and WebM output; levels chosen from picture size and bit rate; frame timing in every
  codec's headers; a recovery-point SEI; VVC long-term references and intra refresh starting with a GDR
  picture.
- **CLI:** options that would do nothing are refused.
- **Speed:** many exact hot-path speed-ups across all six codecs (streams unchanged): trellis and
  coefficient coding, candidate searches, packed H.264 8x8 luma elimination (AVX2, NEON, SIMD128), AV2
  CCSO search, NEON / SVE2 quantisation.

### Decoders

- **H.264:** interlaced coding (field pictures and MBAFF), High 4:2:2 and High 4:4:4 Predictive (up to
  14 bits, separate colour planes, lossless), Extended profile (slice data partitioning, SP and SI slices),
  slice groups (FMO), arbitrary slice order and redundant pictures.
- **HEVC:** range extensions (4:0:0, 4:2:2 and 4:4:4 at 8 to 16 bits); screen content coding is refused
  rather than misdecoded.
- **VVC:** 4:2:2 and 4:4:4, palette mode, adaptive colour transform, the 12-bit range extension profiles.
- **AV1:** every Main-profile frame tool, High and Professional profiles (4:4:4, 4:2:2, 12-bit, RGB, film
  grain of every format); `--unbounded 1` lifts the level 6.3 frame-size guard.
- **VP9:** profiles 1 and 3 (4:2:2, 4:4:0, 4:4:4).
- **AV2:** 10- and 12-bit streams, monochrome, references of another size, several tiles, bridge frames,
  multi-frame headers and layer syntax, and fixes from upstream dav2d.
- Faster decoding: high-bit-depth AV1 loop filters on Ice Lake, VVC ALF, AV2 CCSO and warp.
- The suites each decoder passes, and the valid streams not decoded yet, are listed per suite in the
  decoder compliance register (`docs/decoder-compliance.md`).

### Platforms

- The browser module in Chromium, Firefox and WebKit, with a scalar (no SIMD) build for engines without
  SIMD128.
- The C API catches panics (its build profile unwinds).

## 0.7.0 (2026-11-27)

### Corrections

- Earlier entries (0.6.0) called the AV1 and VP9 streams "official streams". They are the libaom and libvpx
  encoder projects' test vectors, not official conformance suites; only the HEVC (HEVC_v1), VVC (H.266.1)
  and H.264 (H.264.1) suites are official ITU-T/ISO ones. AV2 has no suite. Our decoders do not yet decode
  every valid stream of their codecs' main profiles: H.264 interlace (field pictures, MBAFF) and pictures
  above level 5.2; AV1 quantizer matrices, block loop-filter deltas, segment features other than the
  quantizer, lossless segments in mixed frames, odd frame sizes and switch frames; VVC reserved NAL types,
  `nuh_layer_id` above 0 and a VPS id above 0 (rejected instead of ignored); VP9 profiles 1 and 3; AV2
  10-bit, monochrome, several tiles, reference scaling, multi-frame headers, bridge frames and layers.
  Monochrome decoding in the browser is untested. Details: [Conformance](docs/FAQ.md#conformance).

Builds published on crates.io carry source only; no PGO.

### Results

- Benchmark procedure BP-4 (CBR, low delay, one thread) measured development build 23c962d8b (187 commits
  before the release; the 0.7.0 encoder changes after it, listed below, are not in these numbers), on Arm (AWS Graviton 4) and x86 (Intel Granite Rapids):
  https://cribbinsb.github.io/nanocodec/results/.

### Encoders

- **Rate control:** strict 1 s buffer handling for the first and periodic keys (first-key hysteresis,
  key buffer caps), temporal-persistence AQ on later keys, MC-confidence QP concentration on cadence base
  frames, spare-budget refinement of held frames on by default.
- **Presets:** retuned ladders across all six formats (among them AV1 period-8 QP cadence, AV1 trellis
  lambda 0.8, HEVC key trellis lambda 0.5, H.264 slower intra searches, VP9 and AV1 fast-rung gates).
- **Streams:** an encoder-information SEI / metadata on every key frame (`stream.encoder_info`, on by
  default).
- **Speed:** many exact kernel speed-ups (streams unchanged), including NEON I8MM and SVE2 paths on Arm
  (H.264, VP9 and AV1-family interpolation, SSE, SAD), AVX2 / AVX-512 kernels ported from dav1d, rav1e and SVT-AV1,
  and fused H.264 residual, transform and quantisation paths.

### Decoders

- Faster high-bit-depth decoding: AV1 film grain, CDEF and motion compensation (AVX-512 Ice Lake and NEON),
  HEVC / VVC SAO and Main 10 prediction (NEON, SVE2), AV2 guided detail and CCSO.
- Browser decoding in output order for H.264 and VVC.
- Fuzzing fixes: AV2 rejects band-only CCSO beyond 64 bands; VP9 caps the picture area at level 6.2.

### Platforms

- Linux AArch64 SVE2 dispatch alongside NEON (selected at run time).

## 0.6.0 (2026-11-21)

### Breaking: preset names moved

**`--preset slow` now picks a faster, lower-quality rung than it did in 0.5.0.** The rung 0.5.0
called `slow` is `slower` in H.264, AV1, VP9 and AV2, and `veryslow` in HEVC and VVC. `slow` is a
new rung between `medium` and `slower`. VVC's and H.264's old `fast` is now `faster`. If a
script pins `--preset slow` or `--preset fast` to get 0.5.0's settings, change the name using
this table. A name is a position on that codec's own ladder, always in the order veryfast,
faster, fast, medium, slow, slower, veryslow. `nanocodec params --codec C` lists a codec's
rungs.

| 0.5.0 name | H.264 | HEVC | VVC | AV1 | VP9 | AV2 |
|---|---|---|---|---|---|---|
| `veryfast` | `veryfast` | - | - | `veryfast` | `veryfast` | - |
| `faster` | retired (nearest: `veryfast` or `faster`) | `faster` | - | `faster` | `faster`, re-pointed (about 1.2x 0.5.0's time) | `faster` |
| `fast` | **`faster`** | `fast` | **`faster`** | `fast` | `fast` | `fast`, re-pointed (about 1.25x 0.5.0's time) |
| `medium` | `medium` | `medium` | `medium` | `medium` | `medium` | `medium` |
| `slow` | **`slower`** | **`veryslow`** | **`veryslow`** | **`slower`** | **`slower`** | **`slower`** |
| new in 0.6.0 | `fast`, `slow` | `slow`, `slower` | `fast`, `slow`, `slower` | `slow` | `slow` | `slow` |

"Same name" means the same position on the ladder. It does not mean the same streams: the
day's other changes (below) also changed several rungs.

The ladders in 0.6.0, fastest first:

| codec | rungs |
|---|---|
| H.264 | veryfast, faster, fast, medium, slow, slower |
| HEVC | faster, fast, medium, slow, slower, veryslow |
| VVC | faster, fast, medium, slow, slower, veryslow |
| AV1 | veryfast, faster, fast, medium, slow, slower |
| VP9 | veryfast, faster, fast, medium, slow, slower |
| AV2 | faster, fast, medium, slow, slower |

What the new rungs are:
- `slow` is medium plus the RD partition search (nodes decided by coded cost) with its context
  gate on HEVC, VVC, AV1, VP9 and AV2. AV1 and VP9 `slow` also hold a long-lived second
  reference. H.264 `slow` is medium plus slower's final decision stage and winner walk.
- HEVC and VVC `slower` sit between `slow` and `veryslow`.
- VVC `fast` is `faster` plus the adaptive loop filter and trellis quantisation.
- H.264 `fast` is `faster` plus trellis quantisation and wider intra and vector searches.

Results published for 0.5.0 keep their 0.5.0 labels (`Slow`, `Fast`): they name what the 0.5.0
binary calls each rung. The 0.6.0 charts re-measure every rung under its new name.

### Speed figures
- The results site's speeds are measured on this release's profile-guided (PGO) builds of the
  command-line tool and C API (x86_64 and aarch64, attached to the GitHub release). crates.io
  carries source: a crate built by cargo is a plain release build, which took 1.4-3.2 % more CPU on
  x86 than PGO (AV1, HEVC and H.264 Faster, 2026-11-11). The browser (WASM) module is a plain build.
- `medium` encode speed, measured 2026-11-21 on one Jetson Orin Nano core with the CBR chart's
  method (720p, the chart's three clips, 150 frames), the 0.5.0 release build against a plain
  build of this release: H.264 65.9 -> 61.6, HEVC 45.0 -> 43.5, AV1 45.3 -> 42.5, VP9 41.8 -> 35.0,
  AV2 39.0 -> 33.0, VVC 29.7 -> 24.8 fps. The release (PGO) build measured 4-7 % faster than a
  plain build on all codecs but VVC (0.4 %). The results site has the release build's figures.
  Speed depends heavily on content.
- **VVC `medium` is slower than in 0.5.0**, for about 4 % better quality: it now runs the final
  decision stage, temporal lambda and ALF statistics on every row of key and base pictures. VVC
  `fast` is the faster VVC point (0.5.0's `fast` is now `faster`).
- **VP9 `medium` and AV2 `medium` are also slower than in 0.5.0** (figures above). VP9 `medium` now ranks candidates on VP9's own filter and walks
  the winner; AV2 `medium` gained the motion-vector bank with a four-entry reference list,
  temporal lambda on flat streams and the split selector. `fast` is the faster point in each.

### Encoders
Measured per change on the day it landed (J is PSNR-YUV, VMAF v1 and MS-SSIM in equal thirds,
negative is better; final check = 34 clips, 600 frames; CPU = whole-encode cycles on rented
Graviton3 / Graviton4 / Zen 5). The charts re-measure every preset as a whole.

- **RD partition search** (`planner.rd_split`): at each inter block the planned coding and a split
  one level either side are coded and the cheaper kept. On the slowest rungs (0.5.0's `slow`),
  final check: VVC -9.85 % (with the final decision stage), HEVC -8.37 %, VP9 -8.76 %, AV2 -5.71 %,
  AV1 -3.24 % J. A context gate (trials only where neighbouring decisions suggest another size)
  gives the new `slow` rungs: J -3.6 to -4.7 % against `medium` at 1.32-1.48x its time (HEVC, VVC,
  AV1, VP9, AV2; AV1 and VP9 `slow` include the held second reference). H.264 `slow` is `medium`
  plus the final decision stage and winner walk: J -2.57 % at 1.31x.
- **Split selector** (`planner.split_selector`): the planner's split bias at each node shifts by a
  fitted function of its residual, quadrant and motion-search evidence, with no coding work. On
  the `medium` rungs of HEVC, VVC, AV1, VP9 and AV2, and on faster AV1 and AV2 rungs.
- **Held second reference** (`refs.second_hold`): the last high-quality frame kept as the second
  reference for up to 255 frames (VP9, AV1), moved to a later high-quality frame coded at least as
  well, and released when the camera moves. On AV1 and VP9 `slow`.
- **Temporal lambda on flat streams** (`layers.propagation_flat`): blocks that later frames reuse
  are coded finer, under rate control only. J -0.3 to -1.5 % (L3 and final check) on HEVC
  `slow`/`veryslow`, VVC `medium`/`slow`, AV1 `slow`/`slower`, AV2 `medium`, for +1.2 to +3.4 %
  cycles.
- **Loop-filter search by usage** (`filter.usage_*`): SAO and ALF search effort on non-base
  pictures follows how much of the unit the reference coded as skip. HEVC and VVC `medium`, VVC
  `fast`: about -0.3 to -2.4 % cycles at equal or better J.
- **Cheap coefficient trimming** (`quant.rd_trim`), where the trellis is off: final check J -0.1 to
  -1.7 % on VP9 `veryfast`/`fast`/`faster`, VVC `faster` and AV1 `veryfast`/`faster`/`fast`, for
  -0.7 to +2.3 % cycles.
- **Sub-pel**: the quarter-sample step predicted from the half-sample costs
  (`decision.subpel_quarter_predict`) on VVC and VP9 `fast` and VP9 and HEVC `faster`.
- **Speed, streams identical**: fewer copies in RD-trial bookkeeping (undo journals, row
  snapshots), coefficient coding for AV2 and VP9, VVC long deblocking.
- **Kernels**: NEON 16-bit quantise for H.264, AV1, VP9 and AV2; NEON VP9 motion compensation in
  16-byte rows; AV1 smooth intra per mode on NEON and 16-wide on WASM SIMD128; NEON high-precision
  VVC motion compensation.
- **Fixes**: VVC `slow` reconstruction now matches the decoded stream on still content with the
  partition search (the block-QP map was missing from the trial snapshot; found before release);
  VP9 never offers a NEWMV difference outside the coded range, and H.264 vectors stay within the
  level's range (Table A-1); `nanocodec extract` accepts HEVC streams with CRA pictures (broken in
  0.5.0).

### Decoders
- Conformance (official streams decoded bit-exactly, 2026-11-21): HEVC 147/147, VP9 305/305, AV1
  242/242, VVC 226/226, H.264 110/190.

### Housekeeping
- A raw video file (`rec.yuv`, a reconstruction made while testing the VVC decoder) had been
  committed by mistake. It has been removed, and raw video (`*.yuv`, `*.y4m`) is now ignored.

### Known issues
- AV2 with `--frame-drop` does not drop frames: on a 202x98 test pattern at an 8 kbps target the
  stream came out at about 14.7 kbps (24 frames, at the highest quantizer). The same in 0.5.0.

## 0.5.0 (2026-11-20)

- **Speed figures.** The results site's speeds are measured on this release's profile-guided (PGO)
  builds of the command-line tool and C API (x86_64 and aarch64, attached to the GitHub release).
  crates.io carries source: a crate built by cargo is a plain release build, which took 1.4-3.2 % more
  CPU on x86 than PGO (AV1, HEVC and H.264 Faster, 2026-11-11). The browser (WASM) module is a plain
  build.
- **x86-64-v3 builds.** The repository's `.cargo/config.toml` now builds x86_64 with
  `-C target-cpu=x86-64-v3` (Haswell / Zen 1 or later): encode instructions -2.7 to -4.4 %, decode
  -0.4 to -1.7 %, streams identical. It does not reach crates built by cargo from crates.io; set
  `RUSTFLAGS` yourself (README, "Build").

### Presets: a better-spaced ladder
- **Slow** was re-picked for every codec (everything heavy on, then cut back to the knee), measured
  against each Default at fixed QP: H.264 J -4.4 %, HEVC -6.6 %, VVC -4.2 %, AV1 -5.5 %, VP9 -2.0 %,
  AV2 -7.0 %, at 1.6-2.5x the Default's P-frame instructions. The old Slow presets were within
  -2.1..+0.2 % of their Defaults.
- **Fast, Faster and Veryfast** take the Defaults' cheap levers where they pay at the faster rungs'
  CPU weighting (pool screens, J with CPU credit): VVC Fast -10.3 %, HEVC Fast -6.4 %, HEVC Faster
  -5.5 %, H.264 Fast -5.9 %, Faster -3.9 %, Veryfast -3.9 %, VP9 Fast -2.2 %, Faster -3.7 %,
  Veryfast -5.9 %, AV1 Fast -1.9 %, Faster -1.2 %, AV2 Fast -0.3 %, Faster -2.9 %; each within
  about +-2 % of its old CPU.

### Encoders
- **Keys in rate control.** A key now matches the quality the inter frames hold on the unchanged part
  of a still picture, an earlier key's unpaid loan carries into the next key, and with key periods up
  to 5 s the frames before a key no longer save for it (the key's loan is repaid after it). 600-frame
  final-checks J -0.01 to -0.73 % across 11 presets; with keys every 2 s, BD PSNR-YUV -0.3 to -1.0 %
  and the frames before a key up to 2.7 dB better on still scenes. On still scenes with 2 s keys the
  first 2.5 s can run up to 1.17x the target; every later window and the long-term rate stay at or
  under it.
- **VVC 64-point transform units** in the Default, with the planner pricing the detail a 64-point unit
  cannot code (H.266 zero-out above frequency 32): pool J -0.9 %, 600-frame final-check -0.75 %.
- **Still-scene level damping** on in the AV1, VVC and AV2 Defaults (VVC final-check -0.65 %).
- **Encode speed (exact, streams identical):** AV2 Default -7.3 % and Faster -15.2 % instructions
  against 0.4.0 (measured 2026-11-20 morning); AV1 Faster -6.4 % and VP9 Faster/Veryfast -2.3/-2.8 %
  from per-block work, then 16-bit forward DCTs (AV1/VP9 16-64 points, one driver for AVX2, NEON and
  SIMD128): VP9 -4.5 %, AV1 -2.6..-2.8 %; HEVC Faster -1.4 %, VVC Fast -1.9 %. Every change kept was
  also faster on the Jetson.

### Decoders
- **AV1 decode** on a libaom 720p stream: 1259 M -> 1193 M instructions (-5.2 %, dav1d 909 M).
  Deblocking moved to dav1d's lane layout (its kernel now runs fewer instructions than dav1d's);
  self-guided restoration, filter intra, small-block directional prediction, edge reading and inverse
  transforms ported from or modelled on dav1d. On the Jetson (NEON) the directional, self-guided and
  Wiener kernels followed: about -2 % cycles.

### Measurement
- **PSNR is capped at 60 dB per plane** (libvmaf's 8-bit cap; was 100 dB). A perfectly coded flat plane
  no longer counts as 100 dB, which swung grayscale clips by several dB. Published J moves by more
  than 0.1 on 7 rows, all on two flat-chroma clips. Results before 2026-11-20 used 100 dB.
- **History page:** the results site animates our Pareto front, 2026-11-07 to 2026-11-20, every preset
  re-measured on a fixed 28-clip slice and timed on AWS c8a.

## 0.4.0 (2026-11-19)

- **Speed figures.** The results site's speeds are measured on this release's profile-guided (PGO)
  builds of the command-line tool and C API (x86_64 and aarch64, attached to the GitHub release).
  crates.io carries source: a crate built by cargo is a plain release build, which took 1.4-3.2 % more
  CPU on x86 than PGO (AV1, HEVC and H.264 Faster, 2026-11-11). The browser (WASM) module is a plain
  build.

### New results set
- **VC-1K phone video calls.** A CBR chart (100 clips) and a Fixed QP view from Meta's VC-1K dataset
  (CC BY-NC 4.0; numbers only). A further 30 VC-1K clips, disjoint from the measurement set, joined the
  development pool as a "videocall" class. Most changes below came from fixing what this set exposed.

### Encoders
- **RD final decision (H.264 Default and Slow).** A shared engine stage weighs the ranking's winner, the
  skip vector and the best 16x16 intra prediction by luma coded cost (CABAC bits) where the cheap ranking
  cannot separate them. VC-1K six worst clips J -9.8 % (fixed QP); CBR pool J -2.5 % (108 clips),
  600-frame final-check -2.7 %; about +7-11 % instructions on Default, ~0 on presets with it off.
- **Winner walk (H.264 Default).** The ranking's winning vector is refined over its quarter-sample
  neighbours (never the skip vector or a static block): pool J -0.3 %, final-check -1.9 %, +1 % CPU.
- **Moving-camera keys at fixed QP (HEVC, AV1, VP9, AV2 Default).** Under camera motion a fixed-QP key is
  coded up to 6 QP coarser, ramping with motion; a fixed camera keeps its fine key. Fixed-QP pool J
  -0.8 % (HEVC), -1.5 % (AV1, AV2), -1.9 % (VP9); about -4 % on each codec's worst VC-1K clips. CBR is
  unchanged.
- **AV2 Fast and Faster CDEF.** A measured probe (off, the old curve and a short strength ladder on
  sampled rows) replaces the quantiser-only strength model, which was far too weak on dark and flat
  video: VC-1K J -14.0 % / -15.7 %, CBR final-check -5.5 % / -6.3 %, +4 % time.
- **AV2 coefficient rate model.** Mode-decision trials price coefficients with a fitted model in AV2
  Default, Fast and Faster; Default codes 7.7 % faster at the same quality.
- **Shared SAO for HEVC and VVC** (HM's encoder structure, exact context rates, band offset available):
  VVC CBR J -0.3 to -0.5 %, HEVC level.
- **VP9 Veryfast** takes 16x16 inter transforms and a lower pre-transform skip threshold: CBR pool J
  -6.2 % (CPU-credited), +3 % instructions.
- **AV1 Faster** uses causal layer propagation (an MB-tree within the layer period) on base blocks.
- **Rate control (H.264 Default).** On still pictures the level's per-frame step is damped by the share of
  unchanged blocks, so tiny decision changes no longer swing a still clip's bitrate by up to 14 %.

### Decoders
- AV1 10-bit decode closer to dav1d (1.64x -> 1.21x its time); VVC Main 10 CABAC and kernel speed-ups;
  VP9 10-bit deblock, MC and inverse transforms in SIMD on every tier.

## 0.3.0 (2026-11-18)

- **Speed figures.** The results site's speeds are measured on this release's profile-guided (PGO)
  builds of the command-line tool and C API (x86_64 and aarch64, attached to the GitHub release).
  crates.io carries source: a crate built by cargo is a plain release build, which took 1.4-3.2 % more
  CPU on x86 than PGO (AV1, HEVC and H.264 Faster, 2026-11-11). The browser (WASM) module is a plain
  build.

### Decoders
- **VVC Main 10 SIMD.** The 10-bit VVC kernels (ALF and CC-ALF, MC with RPR and GPM, DMVR/BDOF/PROF,
  transforms, dequantisation, LMCS, deblock, SAO, intra) have AVX2, AVX-512, NEON and WASM tiers beside
  the scalar reference, each checked bit-exact against it.
- **Faster, output unchanged:**
  - AV1 decode -2.5 % cycles from the shared block copies (Jetson, fixed clock, 90 frames, all frames
    identical);
  - VP9 decode -0.8 % instructions (packed inverse transform);
  - H.264, HEVC and VVC deblocking filter independent edges together in SIMD lanes;
  - AV1/AV2 CDEF on NEON (below).

### Encoders
- **New preset: AV1 Veryfast**, below Faster. Its keys and base frames take Faster's values of its four
  per-block shortcuts, and temporal layers switch on camera jitter alone. On the Fixed QP lens (against x264 medium)
  its last change took it from +7.7 / -6.2 to +3.3 / -10.4 (Weighted / J BD-rate) at 1024-1044 fps
  on the c8a fixed-QP chart path (SVT-AV1 M13: 979-987 fps in the same sessions).
- **Fast presets code keys and base frames with the Default's per-block tools** (base-only effort);
  Fixed QP lens, Weighted / J against x264 medium, before -> after:
  - VP9 Fast +0.5 / -13.7 -> -7.6 / -18.2;
  - AV2 Fast -11.7 / -20.6 -> -16.1 / -24.7;
  - HEVC Fast -3.1 / -11.9 -> -6.0 / -15.5 (intra NxN and trellis stay off);
  - AV1 Faster takes Fast's per-block tools the same way.
- **Adaptive tool thresholds** (`adapt.*`): per clip and frame role, a gate's threshold follows the
  blocks just inside it. On in AV1 Faster, HEVC Fast and Faster and VVC Fast: CBR pool J -0.6 to
  -1.4 % (L3, 2026-11-17 draw, CPU-credited).
- **Rate control.** Two engine defaults now on: `rate.key_reserve` (the frames before a periodic key
  leave room for it; H.264 Default J -0.06 %, AV1 Default -0.01 %, 600-frame final-check) and
  `rate.key_quality_match` (a key is planned at its inter frames' measured quality where the inter
  level asks less; only with the quiet run-up before keys). Every rate-controlled preset with
  periodic keys codes different streams. `rate.key_level_mean` is new and off by default.

The fixed-QP and CBR results are on the
[results site](https://cribbinsb.github.io/nanocodec/results/).

### Speed
All exact (every shipped preset of every codec codes identical streams):
- **CDEF on NEON** ported from dav1d (BSD-2-Clause): byte filters and one-pass direction search, shared
  by AV1 and AV2. Whole AV1 encode on the Jetson (720p, 150 frames, five pairs): Faster -0.90 %,
  Veryfast -0.26 % cycles.
- **One block-copy family** (plain, rounded average, byte to i16) for prediction, reconstruction and
  decoder MC in AV1, VP9 and AV2, on every ISA tier. Jetson AV1 encode -0.66 % (Faster) and -0.64 %
  (Veryfast) cycles.
- **AV1 coefficient coding and pricing** (per-size scan tables, a level map saturated at the base
  levels as in libaom, a one-interval symbol replay): x86 instructions AV1 Default -3.0 %, Fast -1.8 %,
  Faster -2.0 % (40 frames, one 720p clip).
- **AVX-512 (Ice Lake / Zen 4) forward transforms and VVC ALF row:** Zen 5 (c8a) encode throughput
  AV1 Default +1.4 %, Fast +1.5 %, VP9 +4.3 %, HEVC +1.3 %, VVC +2.7 %; H.264 measured 0.96 %
  slower in the same run, with no change in its executed instructions.
- **Deblocking edge batches** for H.264, HEVC and VVC on every tier (patterns from dav1d, BSD-2-Clause):
  Jetson Default encode cycles H.264 -0.90 %, VVC -0.42 %, HEVC level; Zen 5 H.264 time +1.4 %.
- **Picture borders** with ordinary stores on every ISA: Zen 5 encode -3.2 to -4.0 % CPU with AVX2,
  Zen 3 -0.6 %.
- AVX-512 keeps the AVX2 kernels where they are faster (small-block variance and sums, guarded 16-bit
  AV1 inverses), and AVX2 fallbacks are compiled for AVX2.

### Tools
- **Release builds.** Releases ship PGO builds of the CLI and C API for x86_64 and aarch64, trained on
  public Xiph 720p sequences that no chart uses, with identical streams to the plain build checked for
  every preset (`tools/release/release.py`).
- **Results site:** speed series on AWS c6a (Zen 3, AVX2 only) and c8g (Graviton4) beside Zen 5 (c8a)
  and the Jetson Orin Nano.
- **nc-checkasm:** benchmarks for the VVC rectangular and approximate 64x64 forward transforms and
  rectangular variance and sums.

### Breaking
- **nc-common:** the `BorderStores` trait and the `*_with` border-extension variants of `Plane` and
  `Picture` are removed; `extend_borders` / `extend_border_rows` take no dispatch table.

## 0.2.0 (2026-11-16)

### Decoders
- **10-bit decoding.** HEVC Main 10, AV1 Main 10 (also 10-bit monochrome and film grain), VP9 profile 2
  (10 and 12-bit), VVC Main 10 and H.264 High 10, chosen per sequence. Deep pictures are returned as
  `DecodedPicture` with u16 samples. The existing 8-bit calls stay 8-bit only.
- **Conformance:**
  - HEVC_v1 147/147.
  - AV1 libaom 242/242 (66 of them 10-bit).
  - VP9 libvpx 305/305.
  - VVC official 224/226 (field-pair output missing).
  - H.264 ITU-T H.264.1 110/190: every progressive Main, High and High 10 stream, plus B slices. Interlace,
    FMO/ASO and SP/SI are not supported.
  - AV2 30/30 foreign streams (inter prediction, segmentation, film grain).
- **10-bit SIMD.** AV1 has AVX2, AVX-512, NEON and WASM tiers, at about 1.64× dav1d's instructions on a
  1080p 10-bit stream. VP9 has AVX2 and NEON. HEVC/VVC have WASM for their shared kernels.
- **nc-web** decodes 10-bit streams: native u16 output, depth getters, and 8-bit display conversion.

### Encoders
- **New presets:**
  - AV1 Fast, Faster and Default re-pointed.
  - HEVC Fast re-pointed.
  - H.264 Default prices 5 Intra_4x4 modes.

  The fixed-QP and CBR results are on the
  [results site](https://cribbinsb.github.io/nanocodec/results/).
- **Rate control.** A quiet second before periodic keys is now the engine default, which bounds the
  key-frame dip on still scenes. `decision.exact_rank_margin` now defaults to 0.
- **Speed, all exact** (streams identical):
  - shared SIMD kernels across codecs: quantiser, intra, MC, reconstruction, end of block, deblock, CABAC
    encoder, butterfly transforms;
  - AVX-512 (Ice Lake / Zen 4 feature set) MC, deblock and CDEF;
  - AV1/VP9/VVC entropy coding and pricing;
  - mode decision;
  - pre-analysis statistics.
- **New default-off controls:** per-superblock effort budget (`effort.*`, `light.*`), frame-level filter
  gates (`filter.*`), quantizer/energy work gates (`gate.*`).

### Breaking
- **AVX-512 tier:** it now requires the Ice Lake / Zen 4 feature set (GFNI, VBMI, VBMI2…). Older AVX-512
  CPUs use the AVX2 tier.
- **Decoder API:** frame-by-frame decoding goes through `push_nal` / `next_output` / `flush` (H.264, VVC,
  AV1, VP9), which return `DecodedPicture`.

## 0.1.0 (2026-11-15)
- First release on crates.io.
