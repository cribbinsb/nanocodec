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
| Engine callbacks | `backend.rs` | partition, mode bits, mv candidates, intra_leaf_cost, encode_block (TX and residual RD), filter, headers |
| Decoder | `decoder.rs`, `stream.rs` | the emitted subset only; clean errors outside it |
| Headers | `header.rs` | uncompressed + compressed header (coefficient updates), writer and parser |
| Probabilities | `probs.rs`, `subexp.rs`, `recorder.rs` | frame context, counts, backward adaptation; forward coefficient updates; the tile is recorded and written after them |
| Reference vectors | `mvref.rs` | libvpx `find_mv_refs`, previous-frame vectors |
| Contexts | `contexts.rs` | coefficient, partition, skip, intra/inter, single-ref, tx-size, key-frame mode contexts |
| Tokens | `coeff.rs` | every transform size and scan; writer, reader and bit cost share one emitter |
| Transforms | `transform.rs`, `hybrid.rs`, nc-dsp `vp9_txfm.rs` (+ generated `vp9_txfm/adst.rs`) | 4x4 DCT/ADST/WHT; 8/16/32 DCT and 8/16 ADST; forward DCT on the AV1 SIMD kernels |
| Prediction | `intra_pred.rs`, `inter_pred.rs`, `recon.rs`, nc-dsp `vp9_mc.rs` | all ten intra modes (libvpx above-right rule); 8-tap regular inter with VP9's vector clamp |
| Loop filter | `loopfilter.rs`, nc-dsp `vp9_deblock.rs` | masks of libvpx `vp9_filter_block_plane_non420`; filter4/8/16 kernels in nc-dsp |
| Stress | `stress.rs` | `debug.random_decisions`: filter level, inter-mode representation, intra modes, residual drop |
| Tables | `tables.rs` | generated: `tools/codegen/gen_vp9_tables.py` |

Coded subset (encoder and decoder): Profile 0, 8-bit 4:2:0, any even size
up to 4096 (the header carries it; decoding walks whole 8x8 units, inter
prediction replicates the visible edge, the output is cropped), one tile, not error resilient (backward
adaptation into context 0, previous-frame vectors), forward coefficient
updates (nodes 0/1), 64x64 superblocks with NONE/SPLIT partitions to 8x8,
`TX_MODE_SELECT` (4x4 WHT when lossless), all ten intra modes in key and inter
frames, LAST-only inter prediction with NEAREST/NEAR/ZERO/NEW and the 8-tap
regular filter, skip, one frame loop-filter level from the quantizer
(libvpx `LPF_PICK_FROM_Q`, key frames 4 lower), optional chroma delta-q.

Encoder decisions beyond the engine's: key-frame partitions by
`intra_leaf_cost` (transform RD of a DC leaf); intra modes by first-TX
prediction SSE + mode bits; transform size per block by RD (inter: down two
sizes, skipped when the largest codes nothing; intra: down two sizes);
inter residual dropped when skipping costs less; deadzone quantization
(1/3 intra and inter chroma, 1/6 inter luma). Parameters (all registered):
`vp9.lambda_per_step_squared` 0.09, `vp9.keyframe_step_permille` 240,
`vp9.chroma_delta_q` -8, `vp9.chroma_rounding` 2 (nearest),
`vp9.filter_level_scale` 1, `vp9.residual_rd` 1, `vp9.inter_tx_depth` 2,
`vp9.intra_tx_depth` 2, `vp9.coef_updates` 1, `vp9.chroma_sse_weight` 4,
`vp9.interp_filter` 3 (switchable per block), `vp9.tx_search_min_levels` 0, `vp9.skip_filter_off` 0 (segmentation: explicit map,
per-segment filter levels; see `segmentation.rs`).

Every stream checked decodes bit-exactly in vpxdec 1.16.0, FFmpeg's
native VP9 decoder and our decoder; `tools/ci/syntax_stress.py --codecs
vp9` passes. Tests: `crates/nc-vp9/tests/roundtrip.rs` and unit tests.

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

Staged TRAIN screens (proxy-4, 60 frames; candidate vs previous step):

| Step | PSNR-YUV BD | VMAF v1 BD | instructions (8 frames 720p crowd) |
| --- | ---: | ---: | ---: |
| 8-tap regular vs bilinear | -8.30% | -13.87% | +16.6% (scalar kernel) |
| backward adaptation + previous-frame vectors | -14.91% | -15.52% | +2.4% |

Demo scene with both: 38.5 dB PSNR-Y (HEVC 39.2). Stress hooks
(`stress.rs`, `debug.random_decisions`): random filter level, inter-mode
representation, residual drop; `tools/ci/syntax_stress.py --codecs vp9`
(flat structure, including 1884-wide) passes.

Later steps, on crowd 360p (30 frames) unless noted:

| Step | Effect |
| --- | --- |
| TX_MODE_SELECT, inter down one size | -2.4% bytes, +0.47 dB |
| inter down two sizes | -0.8% bytes, +0.27 dB more |
| intra TX search (key every 10) | -3.4% bytes, +0.11 dB |
| residual RD | -5.3% bytes, -0.17 dB |
| inter chroma intra deadzone | +1.0% bytes, +0.65 dB chroma |
| chroma nearest rounding (chroma_rounding 2) | crowd q219: +0.5% bytes, VMAF 52.6 -> 56.0; airport q200: +2.1% bytes, VMAF 69.1 -> 71.5, chroma +0.5 dB |
| forward coefficient updates | -0.1% (-0.3% with a key every 5) |
| key-frame planning | -6% key bytes, +0.1-0.36 dB |
| chroma_delta_q -8 (proxy-6 TRAIN screen, BETTER) | -1.7% PSNR-YUV, -1.0% VMAF BD |
| chroma_delta_q -15 (proxy-4 TRAIN screen, BETTER vs 0) | -3.4% PSNR-YUV, -3.6% VMAF BD |
| chroma_sse_weight 4 (crowd x2 + bodycam_airport, 60 f) | -2.5% PSNR-YUV, -1.3% VMAF BD (airport -4.5% / -1.9%) |
| chroma_delta_q -15 on bodycam (3 clips, 150 f) | airport +14.8% bits at matched QP, +10.3% PSNR-YUV BD: reverted to -8 |

Demo scene at 300 kb/s, VP9 vs HEVC at equal bytes: PSNR-Y 38.25 vs
38.28 dB, U/V 46.4/45.8 vs 47.5/46.9. Spot checks at 720p (lowlight,
bodycam) put VP9 luma at or above HEVC and chroma 0.3-0.6 dB either side.
5-clip VAL vs HEVC (150 frames, 2d53651, chroma_delta_q 0): +9.7% PSNR-YUV,
+32.5% VMAF BD (bodycam +22/+35, crowd +23/+79, lowlight +15/+35, pan
+19/+26, static -31/-12); before TX select it was +42% / +45%.

CPU (callgrind, 8 frames 720p crowd at qindex 200): 6.13G -> 2.85G after
buffer reuse, in-place MC, exact quantizer shortcuts and the AV1 SIMD
forward DCT; 3.42G with the transform searches. HEVC: 0.77G. Remaining hot
spots: the scalar deblocking filter, motion compensation and inverse
transforms (nc-dsp scalar references; SIMD by the kernel agent), and the
transform searches.

## Next steps

1. Switch to the dispatched nc-dsp kernels when the SIMD versions land
   (`vp9_filter_edge`, `vp9_convolve`, `vp9_inverse_transform`).
2. Confirm `vp9.chroma_delta_q` -8 on bodycam/VAL; a per-frame chroma
   offset that does not blow up bodycam_airport could take the -15 gain;
   tune lambda and the filter-level scale; find the crowd VMAF gap.
3. Cheaper transform search (model-based ranking instead of full coding).
4. 1/8-pel vectors,
   switchable filters.
5. Temporal layers, LTR and resolution changes (refresh flags, frame size
   with refs); any even size; segmentation for block QP.
6. With AV2 ported, delete `OWN_PICTURE_PIPELINE` and add a tools/ci check
   that every backend uses the engine's block path.

## Gotchas

- Coefficient contexts reset per superblock row (left) and frame (above);
  inter blocks with all-zero coefficients count as skipped afterwards (libvpx
  `decode_block`), which both skip contexts and the loop filter read.
- The 32x32 dequantizer halves (`dq_shift`); levels are capped so that the
  16-bit dequantized value never overflows.
- Partition syntax at the frame edge: SPLIT versus HORZ/VERT is one bit with
  `probs[1]` / `probs[2]`; 8x8 nodes always code the full tree.

## Crowd VMAF diagnosis (2026-11-08)

crowd_pp22_051 at matched rate (VP9 q219 123 kb/s, HEVC q47 124 kb/s at
8ca06ee, chroma offset -3): equal luma PSNR (31.2), VMAF 50.5 vs 61.4.
VMAF v1 (3d0h) features: speed_chroma_uv 18.4 vs 10.3, adm3 0.875 vs
0.891, cambi 0.79 vs 0.63. Swapping planes between the decodes (against
HEVC at -6) put about two thirds of the gap in chroma. Per frame, the key
frame already trails (VMAF 80 vs 84, chroma 8.4 vs 5.3) and the gap grows
over the P frames. Probes: deblocking off cuts the chroma feature to 14.3
but costs luma (BD +18% PSNR, -2.7% VMAF); no deblocking on zero-motion
blocks changes little; residual_rd 0 and HEVC SAO off are neutral for
VMAF; lambda 0.07 helps crowd (-1.8% PSNR, -3.2% VMAF). Candidates left:
chroma-aware RD in the
transform searches, lambda.
