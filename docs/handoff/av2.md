# AV2 handoff

Updated 2026-11-08. Owner: AV2 quality agent (worktree `av2-quality`).
Objective (STATUS): AV2 no worse than our own AV1 (BD ≤ 0 vs `nanocodec-av1`,
same preset class), CPU at AV1's bar (≤ SVT M12 `--rtc`).
Syntax: final AVM v1.0.0 (see [AV2 subset](../analysis/av2-subset.md)).
The earlier standalone picture encoder and its evidence are in
[vp9-av2.md](vp9-av2.md); its AV2 sections describe superseded code.

## Diagnosis (2026-11-08)

Mark reported AV2 "comically bad" in the demo. There was no drift and no rate
control bug: wasm-encoded demo streams decode identically in our decoder,
avmdec and dav2d, and CBR held 300 kb/s. The gap was structural. The old
backend was a standalone picture encoder (`OWN_PICTURE_PIPELINE`) with:

- zero-motion prediction by default;
- uniform 8×8 blocks;
- no loop filters;
- no shared motion search, mode decision or partitioning.

Fixed-qindex comparisons with AV1 mislead, because AV2's qindex scale is much
coarser: the step doubles every 24 qindex, so AV2 q160 is roughly AV1 q230.

Native CLI, CBR 300 kb/s, 90 frames at 15 fps, PSNR-YUV (dB):

| Clip | AV1 Default | AV2 old (zero motion) | AV2 motion (1c65dfa) | AV2 engine, 8×8 (I1a) |
|---|---:|---:|---:|---:|
| demo scene 640×360 | 30.56 | 25.55 | 29.35 | 30.60 |
| crowd_mot17_09 | 31.41 | 25.31 | 27.36 | 30.59 |
| pan_jaad_0117 | 29.36 | 22.28 | 27.35 | 28.74 |
| static_chirla | 44.14 | 42.82 | 42.84 | 44.94 |

Reproduction scripts (scene re-render, wasm driver, quick encode/PSNR, three-decoder md5 gate)
are in the session scratchpad `av2q/`; the decoder gate is `nceval` (`conformance.py`).

## Increments

Each increment lands through `tools/dev/land.sh`, with streams bit-exact in
avmdec, dav2d and our decoder.

- **I0 (landed 1c65dfa):** `av2.motion_search=1` default. Proxy-4: PSNR −12.75%, VMAF −6.14%.
- **I1a (this branch):** AV2 on the engine's block path (`OWN_PICTURE_PIPELINE`
  off). The pieces:
  - `backend.rs`: CodecBackend hooks;
  - `block_coder.rs`: block syntax, residual RD skip and reconstruction;
  - `block_state.rs`: neighbour contexts;
  - `tile_decoder.rs`: the matching decoder;
  - `packet.rs`: OBU packaging;
  - `partition.rs` `PartitionWriter`/`PartitionReader`: engine quadtree to
    AV2 binary partitions.

  New syntax: NEARMV, intra blocks in inter pictures, all four `intra_inter`
  contexts. Leaves are 8×8 only (`max_leaf_log2 = 3`, a new nc-encoder hook)
  until 16×16 has chroma TX8. Proxy-4 screen vs 1c65dfa (60 frames, sample
  gate): PSNR −15.30%, VMAF −13.48%. Per clip (PSNR/VMAF): crowd_mot20
  −10.0/−0.7, crowd_pp22 −21.9/−17.2, pan −27.4/−41.0, static −1.9/+5.0.
  Callgrind: −9% instructions (crowd 360p, q180, 10 frames). `mode_bits`
  must price `intra_inter` and the DC modes: with intra priced at zero bits,
  47% of P blocks went intra and BD was +25..+99%.
- **I1b+I2 (branch `av2-leaves`):** square leaves 8×8..64×64 on the engine path.
  - `tx_partition.rs`: luma one transform per block (TX8..TX64) or the 4-way
    split (AVM `read_tx_partition`, all `do_partition`/4-way groups; CDFs
    extracted by `gen_coeff_tables.py`/`check_av2_cdf_models.py`); chroma one
    transform at the chroma block size (≤ TX32); lossless TX4 everywhere.
    `av2.tx_split` (0 never, 1 RD, 2 always; default 1: RD on D + λ·bits).
  - `mv_refs.rs`: AVM `setup_ref_mv_list` scan for any size (left bottom/top,
    above last/first column, bottom-left, top-right, top-left, non-adjacent
    column with `is_valid_candidate`), mode context per `av2_find_mode_ctx`.
  - intra at tx granularity; luma V/H only where the large-block derived-mode
    list keeps them at index 5/6 (`intra_modes::DirectionalList`).
  - `partition_bits` from the partition CDFs; `debug.random_decisions` also
    randomises the transform split and skip.
  - Deblocking (I3) records each block's real layout: luma tx per block
    (half side after the split), chroma at the chroma block size, a skipped
    inter block its largest transforms (4×4 when lossless). The TX16+ luma and
    chroma TX8+ long filters match avmdec and dav2d (leaf 4 and 6, 640x360,
    72x40, 128x136, q60..255, CBR, random seeds: 48/48 streams).
  - `av2.max_leaf_log2` default 4 (16×16). Every size passes the three-decoder
    gate (6 geometries × q0/1/60/120/200/255, CBR, 6 random seeds, all sizes
    to 64×64). Quick CBR 300 kb/s, 90 f at 15 fps, PSNR-YUV vs 22e0315:
    crowd_mot17_09_360p 27.19 → 27.94 (leaf 32/64: 27.67), pan_jaad_0117_360p
    27.02 → 27.44 (leaf 64: 27.01). At q120 (crowd 360p, 30 f) leaves above
    16×16 cost +20..45% bytes at equal PSNR: the engine's inter partition
    planner over-picks large blocks on AV2's quantizer scale. Tune it (or map
    `relative_quantizer`) before raising the default.
- **I1b (superseded plan):** 16×16 leaves, with:
  - chroma TX8, through the general coefficient coder (branch `av2-coeff`, 3ce189b);
  - the inter transform partition at 16×16;
  - the general MV-reference scan (AVM `setup_ref_mv_list` positions for larger blocks);
  - intra restricted to DC/Paeth at 16×16, whose mode index does not depend on
    the large-block derived-mode list.
- **I2:** TX16/32/64 (branch `av2-tx`, helper), 32×32 and 64×64 leaves.
- **I3 (branch `av2-deblock`):** AVM deblocking, normative, in the encoder
  reconstruction and our decoder.
  - Pieces: `nc-dsp/src/deblock/av2.rs` (scalar per-segment kernel:
    `filt_choice_highbd` + `filt_generic_asym_highbd`, `Dsp::av2_deblock_edge`);
    `nc-av2/src/deblock.rs` (header syntax `DeblockParams`, encoder choice),
    `deblock/thresholds.rs` (`df_quant/side_from_qindex`), `deblock/edges.rs`
    (`EdgeGrid` per 4×4 + `filter_picture`).
  - Encoder: AVM `LPF_PICK_FROM_Q` (all four channels on, zero offsets), off
    where thresholds vanish (qindex < 89) and on lossless frames;
    `av2.deblock=0` disables it.
  - Gates: recon, our decoder, avmdec and dav2d md5-identical on q0 (recon ==
    source), 1/60/100/120/180/200/230/255, CBR 300/1500 kb/s,
    `debug.random_decisions` 1..7, `av2.tx8=0`, and 8×8/16×16/72×40/128×136/
    640×360/1280×720.
  - Proxy-4 screen vs 22e0315 (60 frames, sample gate): PSNR −9.39%, VMAF
    −4.34% (crowd_mot20 −12.0/−7.1, crowd_pp22 −8.4/−3.7, pan −8.9/−3.0,
    static −8.2/−3.6). BETTER.
  - Callgrind (crowd_mot17_09 360p, q180, 10 frames, CLI encode, which also
    decodes to verify): 275.0M → 293.5M instructions/frame (+6.7%);
    `filter_picture` is 21M/frame of that (encoder + verify decoder).
  - Larger blocks: record each block with `block_coder::block_edges` (or a
    `BlockEdges` with the block's real luma/chroma `TxSize`; a skipped inter
    block records its largest transform). `edges.rs` already implements the
    14/18-tap luma, 6/8/10-tap chroma, superblock-row asymmetric lengths and
    border clipping, but only TX4/TX8 luma and TX4 chroma have been checked
    against AVM so far: the first 16×16+ stream must pass the three-decoder
    gate. Non-square or HORZ5/VERT5 transform partitions need per-transform
    origins in the grid.
  - Next: SIMD kernel (batch segments; needs a checkasm test), and a
    per-frame offset search (`delta` −2..1 per channel, SSE on a subsample).
- **I4:** CDEF.
- **I5:** decision refinements:
  - regular 8-tap luma interpolation instead of bilinear, if AVM's regular
    filter equals AV1's (likely a large, cheap gain);
  - smooth intra and CfL;
  - delta-q / block QP;
  - key-frame intra planning;
  - transform RD.
- **I6:** delete the standalone picture encoders (`intra.rs`/`inter.rs`
  picture paths, `search.rs`, `motion.rs` search, `stream::Encoder`) and the
  `OWN_PICTURE_PIPELINE` hook (with the VP9 agent), plus a CI check that no
  backend bypasses the block path.

## Gotchas

- Engine vectors are quarter-sample (x, y); AV2 vectors are eighth-sample (row, col): multiply by two.
- `luma_filter` is `H264Chroma`: AV2 bilinear quarter-pel luma equals H.264
  chroma bilinear at eighth positions (`prediction.rs`).
- `relative_quantizer` is qindex/255 on AV2's coarser scale, so engine
  thresholds tuned on AV1 see a finer quantizer than intended. Tune or map it.
- The audit (2026-11-08) recommends rejecting engine params that do nothing.
  On the engine path, planner/motion params now take effect.
- dav2d is pinned to a main-branch commit; the conformance claim rests on avmdec.
