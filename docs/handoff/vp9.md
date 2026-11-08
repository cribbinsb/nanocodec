# VP9 handoff

Updated 2026-11-08. Owner: the VP9 quality agent (worktree
`~/nanocodec-data/worktrees/vp9-quality`, branch `vp9-quality`).
The objective is in `docs/STATUS.md`: VP9 BD-rate about equal to our own
HEVC (`nanocodec-hevc`), CPU like HEVC's bar.

## State: VP9 runs on the shared engine

`Vp9Backend` (crates/nc-vp9) is an ordinary `CodecBackend` (no
`OWN_PICTURE_PIPELINE`). The engine supplies partition planning, motion
estimation, mode decision, rate control, QP cadence and scene detection;
the backend writes VP9 syntax.

| Area | Module | Notes |
| --- | --- | --- |
| Engine callbacks | `backend.rs` | partition, mode bits, mv candidates, encode_block, filter, headers |
| Decoder | `decoder.rs`, `stream.rs` | the emitted subset only; clean errors outside it |
| Headers | `header.rs` | uncompressed + compressed header, writer and parser |
| Reference vectors | `mvref.rs` | libvpx `find_mv_refs` (no previous-frame vectors: error resilient) |
| Contexts | `contexts.rs` | coefficient, partition, skip, intra/inter, single-ref, key-frame mode contexts |
| Tokens | `coeff.rs` | every transform size, scans by transform type |
| Transforms | `transform.rs`, `hybrid.rs`, nc-dsp `vp9_txfm.rs` | 4x4 DCT/ADST/WHT; 8/16/32 DCT on the shared AV1 graphs with VP9 cosines |
| Prediction | `intra_pred.rs`, `inter_pred.rs`, `motion.rs`, `recon.rs` | DC/V/H/TM intra; bilinear inter with VP9's vector clamp |
| Loop filter | `loopfilter.rs` | mask rules of libvpx `vp9_filter_block_plane_non420`, 4/8/16-wide filters |
| Tables | `tables.rs` | generated: `tools/codegen/gen_vp9_tables.py` |

Coded subset (encoder and decoder): Profile 0, 8-bit 4:2:0, dimensions that
are multiples of 8 up to 4096, one tile, error-resilient frames with default
probabilities, 64x64 superblocks, square NONE/SPLIT partitions down to 8x8,
the largest transform per block (`ALLOW_32X32`; 4x4 WHT when lossless),
DC intra (key and inter frames), LAST-only inter prediction with
NEAREST/NEAR/ZERO/NEW and a fixed `BILINEAR` filter, skip, and one frame
loop-filter level from the quantizer (libvpx `LPF_PICK_FROM_Q`, key frames 4
lower). Deadzone quantization: rounding 1/3 (intra) and 1/6 (inter) of the
step. Fixed-QP key frames use a finer step (`vp9.keyframe_step_permille`,
default 240 as AV1). Lambda: `vp9.lambda_per_step_squared` (0.135, AV1's).

Every stream checked so far decodes bit-exactly in vpxdec 1.16.0, FFmpeg's
native VP9 decoder and our decoder. Tests: `crates/nc-vp9/tests/roundtrip.rs`
and unit tests per module.

## Measurements

Browser demo scene (web/scene.js rendered in Chromium, 640x360, 15 fps,
CBR 300 kb/s / 600 peak / 1 s buffer, 150 frames, 30 s key interval), mean
PSNR-Y over every 15th frame at equal bytes:

| Encoder | Bytes | PSNR-Y |
| --- | ---: | ---: |
| old picture-owning VP9 | 377,852 | 29.0 dB |
| engine VP9 | 373,345 | 36.9 dB |
| nanocodec HEVC | 371,150 | 39.2 dB |

The old encoder's gap was structural: no RD skip check (quantized-zero blocks
skipped regardless of distortion, so errors accumulated on moving thin
lines), nearest-integer quantization, 8x8/16x16 blocks only, no intra blocks
in inter frames, and no probability adaptation. Drift and rate control were
ruled out (vpxdec matched; the controller met its target at qindex 218-255).

## Next steps (agreed plan)

1. Stress hooks (`enable_random_decisions`): random NEAREST/NEAR/ZERO/NEW
   representation (NEWMV with a zero difference is legal), forced skip
   with residual, filter level, partitions. Add VP9 to
   `tools/ci/syntax_stress.py` / `eval/nceval/stress_matrix.py`.
2. The scoreboard VP9 row vs `nanocodec-hevc` (VAL-150).
3. 8-tap regular/smooth/sharp interpolation (needs a VP9 MC kernel in
   nc-dsp: two passes rounded to 8 bits; the AV1 taps differ) and 1/8-pel.
4. All ten intra modes (directional edges need above-right rules) with
   8/16 ADST, key-frame intra_leaf_cost.
5. Probability adaptation: refresh_frame_context without error resilience
   (then previous-frame vectors enter `find_mv_refs`), and forward
   coefficient/mode updates.
6. RD skip / residual drop, TX_MODE_SELECT, chroma delta-q, segmentation for
   block QP, loop-filter level search.
7. Temporal layers and LTR through refresh flags; any even size.
8. With AV2 ported, delete `OWN_PICTURE_PIPELINE` and add a tools/ci check
   that every backend uses the engine's block path.

## Gotchas

- Coefficient contexts reset per superblock row (left) and frame (above);
  inter blocks with all-zero coefficients count as skipped afterwards (libvpx
  `decode_block`), which both skip contexts and the loop filter read.
- The 32x32 dequantizer halves (`dq_shift`); levels are capped so that the
  16-bit dequantized value never overflows.
- Partition syntax at the frame edge: SPLIT versus HORZ/VERT is one bit with
  `probs[1]` / `probs[2]`; 8x8 nodes always code the full tree.
