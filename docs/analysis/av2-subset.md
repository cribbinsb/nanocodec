# AV2 native basic subset

Status: experimental syntax implementation, 2026-11-08. Reference is AVM
v1.0.0, commit `966a7d7cd6fcf60360caf5dc413b2aeeb65e144d`, under
BSD-3-Clause-Clear plus the separate AOM patent terms in `docs/licenses/avm`.
No complete native AV2 picture is claimed by these header modules.

## Sequence contract

`nc_av2::sequence::{write, parse}` implements complete sequence-header payloads,
including bounded field parsing and exact trailing-bit checks. The API supports
single-picture sequences and forward-video sequences; it does not silently turn
video into independent still pictures. Profile is Main 4:2:0 IP0 (profile 0),
8-bit planar 4:2:0 (`bit_depth_idc=1`, `chroma_format_idc=0`). AVM's
`av2_check_profile_interop_conformance` confirms this profile permits both eight
and ten bits despite “10” in its C enum name.

| Group | Emitted syntax and consequences |
|---|---|
| Identification | Sequence ID 0–15, level 0–21 or 31, main tier. Level field validity is checked; picture bitrate/dimensions still require level conformance checks. |
| Dimensions | Maximum coded dimensions 1–65536; no conformance crop window. Frame implementation imposes smaller resource/tile limits. |
| Ordering | One temporal layer, one embedded layer, monotonic output. Video order hints 1–16 bits; no display/decoder timing model or explicit LCR. |
| Partitions | 64×64 superblocks, shared luma/chroma tree; no extended/uneven partitions; maximum prediction-block aspect ratio 2. Baseline partition entropy syntax still needs implementing. |
| Intra | DIP, edge filter, multi-reference lines, CfL, MHCCP and IBP disabled. The ordinary baseline intra modes and their syntax remain necessary. CfL downsample filter index 0 is still signalled. |
| Inter | Simple translation is always enabled by the specification. No inter-intra, warps, masked compound, reference-MV fields/bank, DRL reordering, TIP, trajectories, BAWP, CWP, optical-flow/MV refinement, adaptive/sign-derived MVD, flexible MV resolution or global motion. |
| References | Video uses eight buffer slots, no long-term frame IDs, no explicit reference map, DRL maximum one and no per-frame override. Single pictures infer two slots and minimum DRL. No short refresh syntax. |
| Screen content | Video forces screen tools off. **Single pictures infer selectable screen tools**, so a frame must still signal `allow_screen_content_tools=0`; intra-block-copy permission is separately signalled in frame syntax. |
| Transforms | FSC, intra identity extension, secondary intra/inter transforms, inter DDT, cross-component transforms, TCQ and parity hiding off. Reduced transform partitions on; chroma DCT restriction on. This does not remove required transform selection syntax. |
| Quantization | Equal AC/DC steps; zero base UV AC delta (coded as 23 relative to −23); no per-frame delta-Q component flags and no separate U/V deltas. |
| Entropy | Video disables sequence average-CDF; **single pictures infer average-CDF enabled with type 1**. Per-frame adaptation is separately disabled by the initial frame-header writer. AV2's native baseline entropy coder is implemented; its CDF tables are not AV1 aliases. |
| Filters | CDEF, GDF, restoration and CCSO off. Video disables CDEF-on-skipped-transform; single pictures infer adaptive. Deblocking parameter width is two bits. Actual deblocking permission remains a frame-level choice. |
| Other | No sequence tile config, segmentation data, film grain or sequence extension. One tile is selected by frame syntax. |

Syntax order was audited against `av2_write_sequence_header_obu`, the seven
`write_sequence_*_group_tool_flags` functions and their decoder counterparts.
Unsupported tool bits are rejected with named errors rather than skipped under
an incorrect inferred layout. Parsing does not allocate picture buffers.

## Initial keyframe prefix

`nc_av2::frame_header::{write_keyframe, parse_keyframe}` implements the
byte-aligned header prefix for one `OBU_CLOSED_LOOP_KEY` (type 4) tile group:

- First tile group, no multi-frame header, explicit sequence ID.
- Immediate output in video, no frame-size override; dimensions equal sequence
  maximum. Closed-loop keys infer refresh of every slot for the single layer.
- Screen tools and intra block copy off; CDF adaptation disabled.
- Uniform one-tile layout, at most 4096 pixels wide and 2304 64×64 superblocks
  in area, conservatively satisfying minimum tile limits at every level.
- Eight-bit qindex; no segmentation, quantizer matrices or delta-Q.
- Qindex zero infers lossless 4×4 transforms and omits filter/transform-size bits.
  Lossy coding turns deblocking off and signals selected or largest transform sizes.
- Reduced luma transform set 2 (DCT/identity); zero byte-alignment bits.

This prefix **must be followed by a valid entropy-coded tile**. Returning its
length is useful for a tile decoder but is not evidence of picture conformance.
There are no general inter frame headers, reference state, general tile coding, inverse
transforms, native picture decoding, rate control, CLI or WASM integration yet.


## Entropy implementation

`nc_av2::entropy` now supplies fixed/adaptive multi-symbol coding for 2–16 symbols,
true bypass literals, and a bounded independent arithmetic reader. CDFs retain
AV2's three trained adaptation-rate offsets and the count transitions at 16/32;
they are not passed through AV1 adaptation. Probability scaling uses AV2's
seven-bit precision reduction, symbol increment and range rounding to multiples
of eight. A 25,099-byte oracle stream of 20,000 adaptive symbols mixed with
0–16 bypass bits matches the original AVM writer exactly. AVM's scalar decoder
and the native reader both recover every event. Additional unit tests cover all
alphabet sizes and full 32-bit bypass values. The decoder permits at most 15
implicit termination zero bits before reporting truncation.

`examples/gray_keyframe.rs` is an unverified tile probe emitting a single 64×64
DC-predicted, all-zero-residual frame at qindex 100 using extracted default CDFs.
It is not a general image encoder and is not yet external picture conformance
evidence. Reference decoder validation is the next step.

## Validation and next gate

Rust tests cover both sequence forms, dimension boundaries, truncation, malformed
trailing bits, invalid field ranges, hostile short payloads, quantizer extremes,
and frame/tile prefix boundaries. These are internal structural tests only.

`crates/nc-av2/examples/sequence_oracle.c` fills the original AVM `SequenceHeader`
and calls **AVM's actual `av2_write_sequence_header_obu`**; it contains no copied
codec function and no stand-in writer. `sequence_vectors.rs` emits the matching
native fixtures. Compile the C driver against the pinned build's generated
headers and library and compare all output bytes before claiming external
sequence conformance. The C driver is a test executable, never a runtime or
WASM dependency. **Eight complete sequence payloads now match the original pinned AVM writer
byte-for-byte:** video/still at 1×1, 64×48, 1920×1080 and 65536×65536. Golden
payloads are retained in `crates/nc-av2/tests/data/avm-sequence-headers.hex`.
The comparison compiles the original `bitstream.c` with linker section garbage
collection plus three original dependencies, using configured AVM headers;
it needs no function stubs or full library build. Reproduce with:

```sh
python3 crates/nc-av2/examples/check_sequence_oracle.py \
  --source ~/nanocodec-data/anchors/vp9-av2/src/avm-v1.0.0 \
  --build ~/nanocodec-data/anchors/vp9-av2/build/avm-v1.0.0 \
  --vectors "$CARGO_TARGET_DIR/debug/examples/sequence_vectors"
```

Next milestones:

1. Trace keyframe headers through AVM, including
   inferred single-picture screen/CDF settings.
2. Populate exact default CDF state and connect the native entropy coder to tile syntax.
3. Implement baseline partition/intra/residual paths and normative transforms;
   obtain pixel equality with AVM on textured keyframes.
4. Validate final-version compatibility of an independent dav2d-family decoder.
   AVM alone cannot satisfy the two-family shipping gate.
5. Add forward inter, reference refresh/context state, subpixel interpolation,
   shared rate control and CLI/WASM integration, then benchmark.
