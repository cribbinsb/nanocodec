# RTP packetization (`nanocodec-rtp`)

Owner request 2026-11-27: carry our streams, including SVC and the resilience
features, over RTP/WebRTC, for edge devices streaming live video to the cloud or a
browser. This note is the design; the status section at the end says what has landed
and what was tested against which independent implementation.

## Scope

| format | spec | packetizer | depacketizer |
|---|---|---|---|
| H.264 | RFC 6184, `packetization-mode=1` | single NAL, STAP-A, FU-A | the same (no STAP-B/MTAP/FU-B: interleaved mode only) |
| AV1 | AOM "RTP Payload Format for AV1" v1.0 | aggregation header Z/Y/W/N, OBU elements, TD/tile-list removed, `obu_has_size_field = 0` | the same, back to low-overhead OBUs with a temporal delimiter |
| AV1 Dependency Descriptor | same spec, Appendix A | template structure from the layer structure, per-frame DTIs, frame diffs and chains | full parser; drives decodability and layer filtering |
| VP9 | RFC 9628 | flexible mode (default) and non-flexible mode, picture ID, layer indices, SS data | both modes |
| HEVC | RFC 7798, `sprop-max-don-diff = 0` | single NAL, AP, FU (no DONL) | the same; PACI rejected |
| VVC | RFC 9328, `sprop-max-don-diff = 0` | single NAL, AP, FU (no DONL) | the same |

AV2 is not carried: it has no RTP payload format yet.

## Crate and layering

`crates/nc-rtp` (`nanocodec-rtp`, layer 1) depends on nc-common only and never sees a
codec crate: it works on access units (Annex B), temporal units (low-overhead OBUs) and
VP9 frames. What only the encoder knows (spatial/temporal id per layer picture, the
pictures it predicts from, whether it is a key, the layer sizes and inter-layer mode)
comes in as plain `nc_rtp` types:

- `LayerStructure`: spatial layer count and sizes, temporal layer count, inter-layer
  mode (`Full`, `KeyOnly` (K-SVC), `Off` (S mode)).
- `LayerFrame`: one coded picture of one layer: `spatial_id`, `temporal_id`,
  `frame_number` (the encoder's coded-picture index), `references` (frame numbers it
  predicts from), `key`, `inter_layer`, its byte range in the unit.

`nc-encoder` maps an `EncodedFrame` to these (`EncodedFrame::rtp_layers`, one small
function in `rtp_frames.rs`); the C API, CLI and the browser module call that, so the
mapping exists once.

Modules (each one job):

- `packet`: RTP fixed header (RFC 3550 §5.1), one- and two-byte header extensions
  (RFC 8285), build and parse.
- `seq`: 16-bit sequence number and 32-bit timestamp unwrapping.
- `nal`: the NAL-unit family packetizer/depacketizer shared by H.264, HEVC and VVC.
  The three formats differ only in header size, the AP/FU type numbers and how the
  AP/FU headers are formed, which a small `NalFormat` table supplies (`h264`, `hevc`,
  `vvc` modules hold only those tables and the key-picture test).
- `annexb`: split an Annex-B unit into NAL units and join them back.
- `av1`: OBU element packetization and reassembly.
- `dependency_descriptor`: DD bit writer/reader, template structure, per-frame fields.
- `layering`: DTIs, chains and decode-target membership from `LayerStructure` and
  `LayerFrame` (shared by the AV1 DD and the VP9 descriptors).
- `vp9`: payload descriptor, SS data, fragmentation.
- `assembler`: the receiver: reorder window, frame assembly, loss detection,
  decodability and the keyframe request.
- `filter`: SFU-style layer dropping by DD decode target (renumbers sequence numbers,
  sets the marker on the last forwarded packet of a unit).
- `dump`: pcap (Ethernet/IPv4/UDP, LINKTYPE_ETHERNET; also reads Linux cooked and raw
  IP captures) and RFC 4571 framed streams (`.rtp`; what GStreamer's
  `rtpstreampay`/`rtpstreamdepay` read and write).

## Sender rules

- Timestamps: 90 kHz from the frame's capture time (`timestamp_us * 9 / 100`), one per
  temporal unit; all layer pictures of a unit share it.
- Marker: last packet of the access/temporal unit (VP9: of the picture's highest layer
  frame).
- MTU is the RTP payload budget including the header extension; default 1200 bytes.
- H.264/HEVC/VVC: NAL units that fit are aggregated (STAP-A/AP) in order until the
  next one would not fit; larger ones are fragmented (FU-A/FU) in equal-sized pieces.
- AV1: one packet never mixes layers (spec §5); the sequence header and other
  layer-less OBUs go first, with the base layer; `N = 1` on the first packet of a key
  temporal unit; `W` is set when the packet has 1-3 elements, so the last element has
  no length field.
- DD (AV1, and optionally any format via the generic extension id): one decode target
  per (spatial, temporal) pair, `dt = s * T + t`; one chain per spatial layer
  protecting that layer's targets; templates one per (s, t); every packet carries the
  frame's own fdiffs and chain fdiffs (custom fields, 2-4 extra bytes) so dynamic
  structures (LTR, key repair, decimated enhancement layers, held frames) are always
  described exactly; DTIs are custom only when they differ from the template. The
  template structure (with render resolutions) is sent on the first packet of every
  key unit, with a fresh `template_id_offset` each time.
- DTI per frame: Switch for keys, Discardable for top-temporal-layer frames (our
  encoder never references them) in their own spatial layer's targets, Required
  otherwise; a lower-layer frame belongs to a higher layer's targets only when a
  higher-layer picture predicts from it (`Full`: always; `KeyOnly`: key units; `Off`:
  never).
- Frame diffs beyond what the format can express (DD: 4096 frames; VP9 P_DIFF: 127
  pictures; a long-term reference that old) are left out. A VP9 frame left with no
  expressible reference is sent with `P = 0` (decoded on its own buffers), which is
  correct for a receiver that got every picture and only weakens loss detection.

## Receiver rules

- Packets go into a reorder window (default 64 packets); a gap that has not filled
  when the window overflows (or on `flush`) is loss. A caller with a clock sets a
  playout deadline (`set_playout_deadline`, an RTP timestamp): a gap before a packet
  that is due is loss at once (at low rates 64 packets are seconds of video).
- Delivered units carry the frame numbers of their layer frames (`ReceivedUnit::frame_ids`,
  from the descriptor), which loss feedback acknowledges.
- Units are assembled by timestamp; a unit ends at its marker or at the first packet
  of a later timestamp (the AV1 spec's rule for a missing marker).
- A unit with a gap is not delivered whole. AV1 (with DD) and VP9 units are split
  into layer frames by their start/end flags, and the complete frames whose
  references are all decodable are delivered (the base layer survives a lost
  enhancement packet).
- Decodability: with frame dependencies (DD fdiffs, VP9 flexible P_DIFF) a frame is
  decodable when every frame it references was delivered. Without them (H.264,
  HEVC, VVC, AV1 without DD, VP9 non-flexible) any lost frame that may be a
  reference (H.264 `nal_ref_idc != 0`; otherwise always) stops delivery until a
  key unit, unless the caller chose `deliver_after_loss` (intra refresh / LTR
  recovery streams, where the encoder repairs on loss feedback).
- Each loss raises `keyframe_request()` (the caller sends PLI/FIR) and is reported as
  the lost frame numbers where known, which a caller feeds to
  `Encoder::report_loss` for LTR recovery.
- Output: H.264/HEVC/VVC Annex-B access units; AV1 temporal units with a temporal
  delimiter and size fields; VP9 the picture's frames (packed into a superframe by the
  caller with `nc_vp9::pack_superframe` when there is more than one).

## Front ends

- Rust: `nc_rtp::{Packetizer, Depacketizer}`; `nanocodec::rtp` re-export.
- C: `nc_rtp_packetizer_*` (packetize a session's last frame, with its layer
  information) and `nc_rtp_depacketizer_*`, in `include/nanocodec.h`.
- Browser (nc-web): `RtpSender` (packetizes a `BrowserEncoder`'s unit with the encoder's
  layer information; each packet's spatial/temporal id read back from its descriptor),
  `RtpReceiver` (push RTP packets, pop decoder-ready units with their 16-bit frame numbers,
  `lost_frames()`, `keyframe_needed()`, `set_playout_deadline(ts)`, counters) and
  `RtpLayerFilter` (the SFU filter); `BrowserEncoder.report_lost_frame` /
  `acknowledge_frame` take the receiver's feedback by frame number. The demo's RTP link
  uses them all (web/README.md "Receiving over a lossy network").
- CLI: `nanocodec packetize` (stream file to pcap / `.rtp`, no DD unless the stream
  is single-layer), `nanocodec depacketize` (pcap / `.rtp` to a stream file), and
  `nanocodec encode ... --rtp OUT` (the encoder's own metadata: DD for SVC).

## Tests

- Unit tests per module: header round trips, every packet type, the DD against the
  spec's worked examples, loss and reorder injection.
- Interop, both directions, decoded bit-exact by a reference decoder:
  GStreamer 1.28 (`rtph264pay/depay`, `rtph265pay/depay`, `rtpvp9pay/depay`) and
  Pion (Go: H.264, H.265, VP9, AV1) (`tools/rtp/interop.py`).
- SVC layer dropping through the DD filter; every operating point decodes.
- Browser end to end: a Pion sender into headless Chrome over WebRTC; Chrome's own
  WebRTC stack decodes, and every decoded frame is hashed (`MediaStreamTrackProcessor`,
  I420 `copyTo`) and compared with our decoder's pictures (`tools/rtp/webrtc/`).

## Status (2026-11-27)

Landed: the crate with all five formats, the receiver, the layer filter, captures; the encoder
mapping; `encode --rtp`, `packetize`, `depacketize [--layers S:T]`; the C API
(`nc_rtp_sender_*`, `nc_rtp_receiver_*`, `examples/roundtrip.c rtp`); the browser module's
`RtpReceiver`. Not carried: AV2 (no payload format), VP9 spatial SVC (our VP9 SVC hides lower
layers and shows them with `show_existing_frame`, which RFC 9628's picture model does not carry;
VP9 temporal layers are carried), H.264 interleaved mode, HEVC/VVC DONL and PACI.

Checks, on a 352x288 synthetic pan (`tools/rtp/interop.py`, ~1 min on the PC; GStreamer 1.28,
Pion rtp v1.10.6 / webrtc v4.2.29, ffmpeg 8.0 decoding, Chrome 154 headless):

| check | H.264 | HEVC | VVC | AV1 | VP9 |
|---|---|---|---|---|---|
| ours -> ours (RFC 4571 and pcap) | pass | pass | pass | pass | pass |
| ours -> GStreamer depay (RFC 4571 and pcap) | pass | pass | n/a | n/a | pass |
| GStreamer pay -> ours | pass | pass | n/a | n/a | pass |
| ours -> Pion depacketizer | pass | pass | pass | pass | pass |
| Pion payloader -> ours | pass | pass | pass | pass | pass (both modes) |
| reorder (shuffled within 8) | pass | pass | pass | pass | pass |
| one P-frame packet lost: exact until it, exact again from the next key | pass | pass | pass | pass | pass |
| 3 % random loss: every shown picture exact, in order | pass | pass | pass | pass | pass |
| top-temporal-layer frame lost (L1T2): no wait for a key | pass (with DD) | | | pass | pass |
| Chrome over WebRTC (Pion sender, Chrome's own depacketizer and decoder), every picture bit-exact | pass | | | pass (L1T1, L1T3, L2T2) | pass (L1T1, L1T2) |

"pass" means every decoded picture equals the stream's own (ffmpeg `framemd5`; Chrome: SHA-256
of each `VideoFrame`'s I420 planes from `MediaStreamTrackProcessor`). GStreamer 1.28's
good/bad sets have no AV1 or H.266 payloader (AV1's is in gst-plugins-rs), so those two are
checked against Pion only; Chrome's WebRTC has no HEVC/VVC receive path here.

AV1 SVC forwarding by the Dependency Descriptor alone (`depacketize --layers S:T`, what an SFU
does): L2T2 to S1T1, S0T1, S0T0; L3T1 to S1T0, S0T0; L2T1 K-SVC to S0T0: each decodes (dav1d
via ffmpeg) exactly as `nanocodec extract --operating-point` of the same point.

Found on the way: Pion's `VP9Packet` keeps P_DIFFs across `Unmarshal` calls (it appends without
resetting), so a reused depacketizer fails on flexible-mode streams with references after a few
packets; the interop tool parses each VP9 packet with a fresh one.

Known limits:
- Without frame dependencies (H.264/HEVC/VVC without the descriptor) a wholly lost unit stops
  delivery until a key (a lost H.264 `nal_ref_idc = 0` slice does not, when its unit was partly
  received); the DD fixes this for any format, as the L1T2 H.264 check shows.
- The first unit of a stream is released when the next one begins (one frame of start-up
  latency), since earlier packets of it may still arrive.
- Frame diffs beyond 4096 frames (DD) or 127 pictures (VP9 P_DIFF) are left out (see "Sender
  rules").
