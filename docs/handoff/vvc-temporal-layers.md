# VVC temporal layers

Worktree: `~/nanocodec-data/worktrees/vvc-temporal-layers`. Scope: VVC encoder
hierarchical P through the shared engine, plus CLI substream extraction and
streamed conformance coverage. No private picture pipeline or scheduler.

## Implementation

`--temporal-layers 1|2|3` uses the existing shared reference manager, source
analysis, reconstruction slots, QP ladder and rate controller. The VVC backend
advertises support and consumes `FramePlan::references`. Fixed and adaptive
structures use the same implementation.

- SPS sublayer count and DPB capacity cover the configured structure. Sublayers
  inherit the highest layer's level and DPB limits; output is never reordered.
- Slice and picture-local ALF APS NALs carry the shared plan's TemporalId.
  Disposable pictures set `ph_non_ref_pic_flag`; keys remain reference pictures.
- Local RPL0 names the selected slot at its actual committed POC distance.
  When a leaf predicts from the middle layer, the base picture is also listed
  as an inactive reference, keeping it available for the next base picture.
  Exactly one reference is active; block syntax and shared mode selection are
  unchanged. RPL1 is empty.
- TMVP remains enabled. Motion fields live per reference slot and refresh only
  on commit; disposable pictures and failed recodes cannot overwrite them.
  Temporal scaling shares the general decoder's normative arithmetic.
- Flat streams retain their existing SPS/slice syntax and canonical decoder
  path. Layered streams use the existing general decoder's DPB, reference-list
  handling and POC derivation.
- `nanocodec extract --codec vvc --temporal-layers N --max-layer M` keeps complete
  access units, including their ALF APS. `--list` prints each picture's layer.

The compact POC state stores 8-bit POC LSBs, as before. Shared forward structures
have bounded reference distances (at most four committed pictures); wrapping
subtraction gives their exact distances across the LSB wrap. Source frames
that are dropped do not advance this coded-picture counter.

## Validation

2026-11-10: all **12 cases / 30 operating points pass**, with each kept
picture MD5-exact against encoder reconstruction in our decoder, VVdeC and
FFmpeg 8.0.1. Evidence: `~/nanocodec-data/work/vvc-temporal-layers/`
`vvc-temporal-layers-conformance/report.json` and the corresponding bitstreams.

The integration test `temporal_layers_decode_every_extracted_substream` checks
both structures against reconstruction in every own-decoder operating point,
including keys interrupting mini-GOPs and a 262-picture POC-wrap case.
Reference-state unit tests cover recode/discard semantics and wrapped distances.

Run the independent conformance matrix with an isolated build:

```sh
NANOCODEC="$CARGO_TARGET_DIR/gate/nanocodec" \
  tools/ci/temporal_layers_conformance.sh vvc
```

The VVC entry delegates to `tools/ci/vvc_temporal_layers.py`, which uses
`nceval.point.encode_streamed`, shared CPU slots, and `nceval.conformance`.
Synthetic sources are bounded anonymous memfds. Reconstruction and all three
decoders are streamed into per-frame MD5s; no raw YUV files are written.
The standard decoders are pinned VVdeC and FFmpeg >= 8.0. The matrix covers
cropping, interrupted mini-GOPs, long GOPs, POC wrap and adaptive structures.
Each lower-layer stream must equal the corresponding full-stream recon frames.

This adds capability, not a quality or speed claim. LTR and B-picture encoding
remain outside this change.
