# AV1 backend (`crates/nc-av1`) — handoff

> Removed 2026-12-03 (dormant-parameter clean-up, `docs/handoff/uniform-settings.md`):
> `av1.coeff_rate_linear`, `av1.inter_tx_split_concentration`, `av1.key_linear_rate_eob_share`,
> `av1.keyframe_mode_tx_type`, `av1.loop_filter_sharpness` and
> `av1.cdef_local_strong_variance_min` (with `cdef::picture_variance`). Mentions below and in
> the other AV1 handoffs are history.

## Switchable interpolation filters (2026-12-01, toolsearch): built, off

`av1.interp_switchable` (0 off, the default; 1 regular+smooth, 2 regular+smooth+sharp, 3
regular+sharp, as `av2.interp_switchable`) writes `is_filter_switchable` on inter frames and an
`interp_filter` per inter block (§5.11.30, one filter for both directions; compound blocks code
regular). Single-reference blocks choose by the engine's shared search,
`nc_encoder::InterpFilterSearch` (`crates/nc-encoder/src/interp_search.rs`), which VP9 and AV2
now use too (VP9 and AV2 streams unchanged: `preset_identity` 225/225 for AV1, VP9, AV2). Its
gate is the shared `gate.interp_search_max_gain` (default 1: exact, every candidate tried; it
replaces `av2.interp_search_max_gain`). Code: `crates/nc-av1/src/backend/interp_filter.rs`.
Conformance arms `interp` and `interpgate` in `tools/ci/landing_conformance.py`; random
decisions switch filters on half the inter frames.

**Free window measurement** (30 history clips, 150-frame CBR windows on the benchmark ladder and
conditions, the build box; J = BD-rate of PSNR-YUV, VMAF v1, MS-SSIM dB, median [mean], negative
better; instructions = callgrind, two 960x540 clips, 30 frames incl. the key; scripts
`~/nanocodec-data/scratch/toolsearch/`):

| rung | arm | J median [mean] | PSNR / VMAF / MS-SSIM | instructions |
|---|---|---|---|---|
| faster | 2 | -0.77 [-1.86] | -2.70 / -1.60 / -1.27 | x1.042 |
| faster | 2, gate 0.05 | -1.19 [-2.03] | -2.73 / -2.01 / -1.34 | |
| faster | 3 | -0.48 [-1.44] | -1.14 / -2.73 / -0.46 | x1.029 |
| faster | 3, gate 0.05 | -0.52 [-1.26] | -1.06 / -2.31 / -0.41 | x1.014 |
| medium | 1 (smooth only) | +0.12 [+0.18] | -0.74 / +1.10 / +0.16 | |
| medium | 2 | -0.43 [-0.92] | -1.61 / -0.51 / -0.64 | x1.034 |
| medium | 3 | -0.78 [-1.23] | -0.91 / -2.11 / -0.68 | x1.021 |
| medium | 3, gate 0.25 | -0.78 [-1.24] | -0.91 / -2.11 / -0.69 | |
| medium | 3, gate 0.05 | -0.52 [-1.06] | -0.79 / -1.85 / -0.55 | x1.006 |
| slower | 2 | -0.72 [-1.15] | -1.73 / -1.02 / -0.70 | x1.037 |
| slower | 3 | -0.50 [-1.20] | -0.93 / -1.94 / -0.73 | x1.023 |
| slower | 3, gate 0.25 | -0.58 [-1.20] | -0.91 / -1.97 / -0.71 | |

Reading: sharp is what pays (every metric agrees); smooth alone loses VMAF (as AV2 found).
Gate 0.25 keeps the exact search's gain at medium. Moving clips gain -1.4 to -2.3, still clips
-0.3. Proposed: `av1.interp_switchable = 3`, `gate.interp_search_max_gain = 0.25` on every rung
(a CPU-costing feature that passes at both ends and medium: on throughout), after the sized
screen. AV2 at medium with the exact gate: 2 -0.43 [-1.07], 3 -0.61 [-1.12] (VMAF -2.09, PSNR
-0.79, MS-SSIM -0.50, time x1.00): worth screening too.

## Local warped motion (2026-12-01, av1-warp): implemented, off

`av1.local_warp` (`backend/local_warp.rs`; the model derivation shared with the decoder in
`warp_samples.rs`) fits the causal warp on the engine's vector and codes `WARPED_CAUSAL`
where a one-transform RD estimate says so. Conformant (landing conformance with it on,
254/254), streams identical when off. It does not pay yet: medium -0.76 % PSNR-YUV BD at
+20 % instructions (the warp is tried inside every partition trial); gated -0.36 % at +3.6 %.
Off on every rung. Next: refine the vector under the warp (libaom `av1_refine_warped_mv`).
Numbers and gates: docs/analysis/av1-local-warp-2026-12-01.md.

## Key frames against SVT-AV1 v4.3: chroma modes, key restoration (2026-11-28, av1-key-intra)

Full record: `docs/analysis/av1-key-intra-2026-11-28.md`.

- **The fast key loop** (`~/nanocodec-data/scratch/av1-key-intra/`: `kloop.py`, `krep.py`,
  `kstat.py`, `run.sh N`): ten clips' key frames coded alone at nine quantizers on the build box,
  J of PSNR-YUV / VMAF v1 / MS-SSIM, key CPU, SVT-AV1 v4.3.0 (the benchmark's `SvtAv1EncApp`) and
  optionally a dav1d decode check; 10-60 s an iteration. Use it before any pool screen of a key
  idea. SVT v4.3 p8's key is level with our medium on J; its lead is at 1.4-3x our key CPU, in luma.
- **`nanocodec stat` tallies AV1 tools** (`decoder/tile/analysis.rs`): y/uv modes, angle deltas,
  filter intra, palette, CfL, block and transform sizes and types, coefficient bits per plane,
  header tool flags, area-weighted: compare two encoders' keys tool by tool.
- **`av1.keyframe_chroma_modes`** (`backend/key_chroma.rs`, default 0): key chroma among DC, CfL
  and the luma mode, by the transform-domain estimate (`plane_residual_rd`, any plane); 2 offers
  every luma mode (chroma edges take the luma block's availability,
  `LumaIntra::subsampled_edges`). CfL then competes on coded cost, not prediction gain.
- **`av1.restoration` 2**: Wiener restoration on key frames only; 5 luma taps
  (`restoration_luma_taps` 5) beat 7 on keys.
- **`av1.cdef_key_sets`** (default 4 in medium and slow, 0 elsewhere): key frames search up to
  four CDEF strength sets per 64x64 block with AV2's multi-set search (shared
  `nc_encoder::select_joint_strength_sets`, `CdefStrengthSets` in the header). Not a gain at the
  speed rungs. `planner.key_rd_shape_leaves` and `av1.keyframe_tx_type_ranked` exist default off
  (`quant.trellis_key_states` removed 2026-12-02, param purge round 2); why they are off: the
  analysis doc section 6.
- Candidate bundle (stage 3 at the time of writing): `keyframe_tx_type_search` 1,
  `restoration` 2, `restoration_luma_taps` 5, `keyframe_chroma_modes` 2 on every rung, slower also
  key rectangles.

## RD partition search: node trials (2026-11-21, `rd-split-carry`)

The engine's RD partition search (`planner.rd_split`, `nc-encoder/src/rd_split.rs`; VVC Slow
gained fixed QP J -9.1 % with it, docs/handoff/vvc.md) needs nested node trials: code a node,
price it, undo it, keep the best coding and put it back. HEVC and VVC record syntax and code it
after the frame, so their trials truncate a record. AV1 codes symbols as it goes and adapts its
CDFs symbol by symbol (why the whole-CU pricing was never wired for AV1). Design
(`backend/node_trial.rs`):

- **Symbols: logged, not coded, from the frame's first trial.** `SymbolWriter::start_logging`
  switches the writer to the deferred log the per-block CDEF frames already use; the log is
  coded at `finish_frame` from the coder's state at that point, so the bytes are those of coding
  at once. A trial is a mark in the log: undone by truncating, kept as a copy of the run after
  the mark, priced as the sum of `-log2` of each logged interval's probability (the adapted
  CDFs' real cost, without the coder's range rounding). No carry handling, no coder snapshot.
- **CDFs: an undo journal (2026-11-21, `rd-cdf`).** `nc_encoder::undo_journal` (shared, for any
  codec that adapts CDFs symbol by symbol), kept by the `SymbolWriter`: from the first full trial
  until the outermost one closes, the writer records each CDF's whole state (probabilities,
  counter, cost cache, widened to 16 symbols) before it adapts, with its byte offset in the boxed
  `CdfContext`; `journaled_fields!` finds a CDF by offset (field offsets, array strides). A trial
  is a mark. Undo exchanges the entries after the mark newest first; a kept coding's undone
  entries (then holding the states its writes produced) are set aside in the trial and, if it
  wins, exchanged back oldest first, which redoes them and makes them undo entries again. Exact:
  `PricedCdf` (vector costs) drops its cost memo when exchanged; CDFs outside the context are
  not journaled (a whole copy never restored them either). Outside trials the writer tests one
  more state (`Adaptation::Journaled`); the record is out of line.
  Before it, `CdfContext` (tens of KiB) was cloned at each trial and undo with a pointer swap for
  the kept coding (AV1 Slow + search without larger leaves, KristenAndSara 4 f: copying
  everything +14.6 % instructions, memcpy 345 M of the 375 M added; priced-only trials +5.7 %;
  the swap +5.2 %). Journal measured (box callgrind, release, KristenAndSara 720p, qindex 180,
  7 f incl. the key frame, same box for both builds):

  | config | before | after | change | memcpy before → after |
  |---|---|---|---|---|
  | AV1 Default (no search) | 1006.1 M | 1006.7 M | +0.06 % | 19.4 → 19.3 M |
  | Default + `planner.rd_split=1` | 1215.0 M | 1069.7 M | -12.0 % | 174.0 → 24.0 M (14.3 → 2.2 %) |
  | Default + search + `rd_split_context=1` | 1095.7 M | 1048.9 M | -4.3 % | 71.5 → 21.0 M |
  | AV1 Slow (search on) | 1933.9 M | 1781.2 M | -7.9 % | 188.1 → 28.3 M (9.7 → 1.6 %) |

  The search's added instructions over the Default fell from 209 M to 63 M (-70 %). Callgrind
  counts glibc's `rep movsb` copy byte by byte, so it overstates the copies; on hardware
  (`aws_cpu_ab.py`, base 03487f309, cand f2dd70360, the quick clips, 5 rounds) cycles:
  Default + search graviton3 -3.71 % [-3.86, -3.56], graviton4 -3.73 % [-3.86, -3.60], zen5
  -1.47 % [-1.70, -1.24] (hardware instructions -0.79 / -0.79 / +3.08 %); AV1 Slow -1.77 %
  [-1.91, -1.62], -1.79 % [-1.95, -1.63], -0.73 % [-0.95, -0.51] (-0.26 / -0.26 / +2.00 %).
  AV2 Slow and VP9 Slow copy their trial state too, but there the search's memcpy is 1.9 % and
  1.6 % of instructions (same callgrind setup: AV2 48 M with the search against 22 M without,
  of 1374 M; VP9 280 M against 220 M, of 3837 M), so they keep their copies. Streams
  identical: `preset_identity`, the forced-on comparison (every AV1 preset with
  `planner.rd_split=1`, three CTC clips, qindex 120/200 and CBR 600, 30 f: 45/45) and landing
  conformance with the search forced on.
  Nodes with one candidate and shape parts are priced-only trials
  (`CodecBackend::begin_node_pricing`: node and mark, no square copy, no journal mark).
- **The square.** Reconstruction (three planes), mode-info cells and secondary vectors
  (`nc_common::cell_grid::save_square`, shared), coefficient and transform-size contexts above
  and left, CDEF coded-unit masks and the filter block's `cdef_idx` literal slot (reserved in
  the log, so a kept run keeps its place), segment ids, the superblock delta-q state, the
  per-block hints (`current`, `luma_copy`); the position-keyed block caches are dropped.
- **Price:** SSE of the three planes over the node, chroma weighted by (luma step / chroma
  step)² (the inverse of the trellis's chroma λ scaling), plus λ times the bits.
- **Skip exit:** the planned leaf coded as a skipped inter block (`skip`, no residual).

**Shipped in AV1 Slow** (`planner.rd_split` 1: quadtree, one level either side, 16x16 smallest
inter block). Fixed QP against AV1 Slow (draw fixedqp-2026-11-21, 24 clips): J -4.5 % [-5.0,
-4.0] (PSNR -5.0, VMAF -3.5, MS-SSIM -5.5); with 8x8 blocks (`inter_min_log2` 3) -5.4 %; no deeper
split -1.9 %, no larger leaf -1.3 %. P instructions: on the pool cost clips before the copy
savings (`nceval.fixedqp cost`) +214 % (8x8: +420 %); on three CTC 720p clips after them (box
callgrind, key frame subtracted) +103 % (8x8 +205 %, no deeper split +62 %, no larger leaf +34 %);
the 8x8 variant's -0.9 J was not worth its second doubling. CBR k 0 (draw 2026-11-21): L1 -4.24 %
[-4.77, -3.73] n24, L2 -3.77 % [-4.24, -3.33] n48. final-check against 3fd9068cb (34 clips, 600 f,
ladder) J **-3.24 % [-4.22, -2.33]** (PSNR -3.9, VMAF v1 -1.7, MS-SSIM -3.7; drone +0.7 % on its
one clip, VMAF +2.7 % there, PSNR 0.0). The periodic-key pulse guard (+0.58 dB, long +0.68) was
overridden on judgement as for VVC and HEVC: keys unchanged on most clip-rungs with the P frames
before them better (meva_bus_detail +0.41..+0.77 dB, keys +0.00), keys worse on static_chirla_seq_024
-0.38 / -0.65 dB at 93 / 187 k (all frames -0.04 / +0.01) and chad_4_109 -0.17 at 300 k; better on
otw_homes_00323 (+0.27..+0.67). `preset_identity` 297/306 (only AV1 Slow); `landing_conformance
--codecs av1` 233/233 (still cases at every preset).

Tests: `decoder::tests::rd_split_streams_roundtrip_and_differ` (72x40 and 192x136; delta-q AQ,
segment ids, compound second reference); a crowd stream with AV1 Slow + the search decodes
identically in aomdec, dav1d and the encoder's reconstruction.

## Kernel leads from AV1 Fast vs SVT M12 (av1-fast-speed, 2026-11-13; for Astra)

Measured on the chart's timing clips (720p, CBR 600, 150 f on the Jetson,
60 f callgrind on x86); details in [av1-fast.md](av1-fast.md).

- **CDEF luma 8x8, NEON (largest):** `nc_dsp::cdef::neon::block8_interior`
  is 8.4% of AV1 Fast's Jetson samples on bodycam_bc1 (4.7% crowd, 3.9%
  lowlight); SVT M12's `svt_av1_cdef_filter_block_8xn_8_native_neon` is
  2.2% of a run of about the same length, for about the same number of
  filtered blocks (x86 counts: ours 476k luma blocks / 60 f, M12 443k).
  About 4x per block. Also `block4_interior` 3.8% vs SVT 4xn 2.2% (NEON
  has no two-block 4x4 kernel), `find_dir` 3.5% vs `cdef_dir_from_lines`
  2.0%, and dispatch glue (`cdef_filter_block_at` 1.3%,
  `cdef_filter_each_block` 0.8%). CDEF in all is 19% of our bodycam
  Jetson time vs 8% of SVT's: matching SVT per block would save about 12%
  on bodycam and 5-6% on the chart's mean.
- **CDEF luma 8x8, AVX2:** `avx2_interior::block::<8>` 729 instructions per
  call plus 147 in `Dsp::cdef_filter_block_at`, vs SVT `cdef_8xn_native_s1`
  442 (and 162 for its secondary-only `s4` variant): 2.2 M per frame on
  bodycam (3% of x86 instructions).
- Smaller: `quantize_levels` 862-937 instructions per call vs SVT
  `svt_aom_quantize_b_avx2` 542-800; `variance<32>` (NEON dotprod) 5.7% of
  lowlight Jetson samples (mode decision and the planner) vs SVT's
  `variance32x32` 1.6% + `variance64x64` 4.7%.

## Loop restoration in the encoder (2026-11-12, av1-lr-enc): off, does not pay

`av1.restoration` (default 0) turns on a Wiener loop restoration search
(`src/restoration.rs`, ported from libaom `pickrst.c` with SVT-AV1's
real-time restrictions as parameters): least-squares separable symmetric
taps per unit from source vs deblocked+CDEF recon, quantized, optional ±1
refinement, RD switch per unit against `RESTORE_NONE` with taps coded
against the previous unit's, unit size 64/128/256 chosen per frame (or
fixed), luma and optionally chroma. Statistics fold the window by symmetry
(≤ 16 columns incl. the error) into a Gram matrix (`Dsp::gram_rows`, nc-dsp
`gram/`, AVX2/NEON/SIMD128 + checkasm); a filter's error comes from the
statistics, never by filtering. Unit syntax goes before each superblock's
partition through deferred spans (`SymbolWriter::reserve_span`). No
self-guided filter, no AV2 port (it does not pay here).

Streams decode bit-exactly in dav1d, aomdec and our decoder
(`nc-cli/tests/restoration_cli.rs`; `static_recovery` covers
`av1.restoration = 1`).

Evidence (2026-11-12 draw, Default + `restoration=1, luma_taps=5,
unit_size=256, row_step=4, refine=0`, chroma on, vs Default):

| Level | J | 90% CI | PSNR-YUV / VMAF v1 / MS-SSIM BD (mean) |
|---|---|---|---|
| L1 (24, single) | +1.01% | [+0.19, +1.45] | |
| L2 (47, ladder) | +0.38% | [-0.46, +1.27] | -0.14 / +0.24 / +0.61% |
| L3 (126 pooled) | +0.37% | [-0.48, +1.25] AMBIGUOUS | -0.47 / +1.08 / +0.13% (L3 clips) |

Wiener smoothing buys MSE (PSNR-YUV slightly better) and loses VMAF v1 and
MS-SSIM detail; J does not improve. Long single-key run (chirla static,
900 f, 600 kbps): no drift, Y -0.05 dB / U -0.03..-0.14 dB per 150-frame
segment vs off (first segment +0.07 dB Y). Fixed QP 30 f (crowd, bodycam,
static, q120/q200): Y +0.04..+0.28 dB, chroma mixed, bytes +0..+6.5%.

Cost (callgrind, crowd_mot17_09 720p, 800 kbps, 15 f, x86; Default encode
197M Ir/frame, our decode 31M Ir/frame): with av1-lr-speed's SIMD
restoration kernels the cheap config adds +9.0% encode (search ~6%, filter
~3%) and +13.2% to our native decode (WASM decode runs 1.5-2.3x native, so
roughly the same share there); with the earlier scalar filter it was +20% /
+112%. The full config (7-tap, chroma, size search, refine 1, row step 2)
added +105% encode (scalar filter). SVT-AV1 RTC
(`svt_aom_get_wn_filter_level_rtc`, `..._sg_filter_level_rtc`) turns
restoration off entirely, consistent with this result.

Revisit only with a perceptual reason to (e.g. a VMAF-aware unit
decision); the parameters are registered for the tuner.

## Inter-frame intra search (p-intra, 2026-11-10)

Inter frames coded every intra block DC. The Default now turns on the
engine's directional intra estimate (`decision.intra_directional`) and
`av1.inter_intra_search` 1 (`backend/p_intra.rs`): blocks the estimate sent
to intra rank DC, V, H, D45, D135, smooth and Paeth by prediction SATD +
√λ·bits (inter-frame `y_mode` costs), transform-cost the best
`av1.inter_intra_rd_candidates` (2) with the key-frame search's
`rd_best_luma`, then compare the winner with the engine's inter vector
(one transform's residual RD + λ·mode bits) and code the cheaper. Intra
refresh dirty-edge blocks keep DC.

Measured (binary with the original every-other-row estimate): cost-clip P
frames +1.1% (2: every inter-frame intra block searched, +2.0%; the
estimate alone with DC only, +0.24%). Fixed QP 60 f: Riverbed -4.0% PSNR /
-1.4% VMAF, ParkJoy -0.9%, TreesAndGrass -0.2%. J_real k 0.1: TRAIN BETTER
-0.2% (quality -0.3% full / -0.3% low, no guard, pulse -0.02 dB), VAL
BETTER -0.2% (-0.3% / -0.4%, pulse +0.01 dB). Single-key 600 f CBR thirds
(off -> on): chirla 150 kbps 35.77/37.77/38.34 -> 35.71/37.74/38.48,
crowd_mot20 400 kbps +0.01/+0.04/+0.04 dB, pan_bdd 600 kbps
+0.01/+0.02/0.00 dB. AV1 `fast` keeps both off. Logs:
`~/nanocodec-data/work/p-intra/jr_av1_s1*.log`; overview in
[h264.md](h264.md), "P-frame intra: directional estimate".

## Decoder conformance (2026-11-09, AV1 decoder-compliance agent)

Goal: AV1 Main 8-bit 4:2:0 compliance for our decoder (also the WASM
path), without slowing decode of our own streams. Suite:
`tools/ci/av1_conformance.sh [--fetch]`, the 176 libaom `av1-1-b8-*`
vectors MD5-compared per frame; **0 / 176** so far. Full sequence and frame
header syntax is parsed (`decoder/sequence.rs`, `decoder/frame_header/`);
`decoder/subset.rs` names the first tool the block layer lacks (today:
loop restoration in 136 vectors; intra blocks of every size decode). Gap table with effort, order, speed
log: [av1-decoder.md](av1-decoder.md).

## Trellis (2026-11-09, trellis agent)

The Default trellis-quantises P frames (cdd7bfba). The shared trellis
(`nc-encoder` `trellis.rs`) runs with the exact AV1 coefficient contexts
(`coeff_trellis.rs`) at λ×0.6, one survivor per position, chroma at 0.25,
key frames off.

| screen | quality (full / low) | J_real at k 0.1 | decision |
|---|---|---|---|
| TRAIN | −2.2% / −2.2% | −0.7 | BETTER, no guard |
| VAL | −2.4% / −2.6% | −1.0 | BETTER, no guard |

- **Cost:** P-frame CPU +15% host, +20% Jetson.
- **Static clips are the weak class:** london_bus +3.3%, homes390 +1.1%.
- **Fast** pins `quant.trellis` = 0.
- Details, rejected settings and next steps: [trellis.md](trellis.md).

## Key-frame intra toolset (2026-11-09, av1-keyintra agent)

SVT M8-M10's fuller key-frame intra set (preset-toolsets §3b), each tool a
registered param, default off and byte-identical when off (Default and
AV1 Fast streams checked against 04ac9c3e). All numbers below were measured
on that base, before the P-frame trellis Default (cdd7bfba):

- `av1.keyframe_directional` 1: the six oblique directions (D45/D67/D113/
  D135/D157/D203; AV1 §7.11.2.4). Prediction reads above-right/below-left
  as §5.11.35 makes them available (`crates/nc-av1/src/intra.rs`
  `edge_extension`: Z order inside the superblock, exact for our square
  quadtree with one transform per intra block). `enable_intra_edge_filter`
  stays 0, so the kernel is the plain 2-tap one (no edge filter or
  upsampling; SVT has the filter on, a possible follow-up).
- `av1.keyframe_angle_deltas` 1 (±2, then ±1/±3 beside the better side, as
  AV2's coarse-to-fine) or 2 (all six) around the best SATD direction.
- `av1.keyframe_filter_intra` 1: sets `enable_filter_intra` in the sequence
  header, so every DC intra block up to 32x32 codes `use_filter_intra`
  (key and inter frames; P intra blocks code 0 and `mode_bits` prices it).
- `av1.keyframe_directions` K (8 = all): only the K likeliest directions by
  a histogram of oriented gradients (`nc_encoder::directions_by_orientation`,
  shared engine) are predicted.
- `av1.keyframe_intra_rd_candidates` N (3): the extras are ranked by SATD +
  √λ·bits and the best N join the `keyframe_intra_modes` set in the
  existing transform-cost ranking (that set itself is unchanged, so the
  search can only gain in its own metric).
- Kernels: `nc-dsp/src/intra_prediction/{directional,filter}.rs`, scalar,
  directional checked sample-by-sample against a §7.11.2.4 oracle at every
  angle. SIMD (AVX2/NEON/simd128 + checkasm) requested from the SIMD agent.
- Decoder: nonzero angle deltas, every directional mode, filter intra. The
  syntax stress randomises mode, delta and filter intra (new AV1 axis
  `filter_intra` in `nceval/stress_matrix.py`); 192/192 AV1 streams over
  seeds 1-48 match aomdec, dav1d and our decoder.

**Key-frame-only BD** (one frame, 8 clips incl. texture x2 and homes390,
q90-240, matched bits, every point through both standard decoders;
`~/nanocodec-data/work/av1-keyintra/keybd.py`), vs Default:

| tool | PSNR-YUV | PSNR-Y | VMAF NEG |
|---|---|---|---|
| directional | −0.37% | −0.37% | −0.65% |
| + deltas 1 | −2.21% | −2.20% | −3.61% |
| + deltas 2 | −2.24% | −2.24% | −3.78% |
| filter intra | −0.76% | −0.85% | −1.73% |
| key CfL (`keyframe_cfl` 1) | −0.90% | −0.54% | −0.62% (crowd +3.7%, bodycam +1.9% PSNR-YUV: mixed) |
| dir + deltas 1 + filter | −2.64% | −2.68% | −4.32% |
| all four | −3.46% | −3.16% | −4.97% (CfL mixed per clip) |

Deltas carry most of it (they include V/H ± deltas). Exhaustive deltas buy
nothing over coarse-to-fine. Key CfL hurts camera clips (crowd, bodycam,
homes390) and helps lowlight/texture: its decision compares prediction SSE
against λ·bits, not coded cost; left out of the bundle.

**Key CPU** (x86 callgrind, q200, 720p, key = 1-frame run, P = mean of 12):

| clip | Default key / P | dir+d1+fi (K 8) | K 3 | key/P |
|---|---|---|---|---|
| crowd_mot17_09 | 973M / 106.9M (9.1x) | 1822M (17.2x, scalar kernel v1) | 1621M | 15.2x |
| bodycam_airport | 327M / 27.2M (12.0x) | 805M (29.5x, v1) / 638M (v2) | 604M | 22x |
| bodycam_bc1 | 710M / 85.7M (8.3x) | | 1243M | 14.5x |

The scalar directional kernel is the main cost (23% of the bodycam key at
K 2 after the row-wise rewrite, 49% before); the rest is transform-costing
three more candidates. Default already sits at 8-12x key/P, so the ~10x
key guard cannot hold for any key tool until the kernels are SIMD.
Amortised over a 10 s GOP (300 frames) the bundle costs +1.9% CPU
(crowd09 +1.5%, bodycam_bc1 +2.2%).

**J_real, AV1 Default + bundle** (directional 1, deltas 1, filter intra
1, directions 3; staged TRAIN, real-use CBR ladder, 150 f, `--dcpu 1.9`):
proxy-4 quality −2.1%, proxy-6 −1.25% (0/6 clips worse), full TRAIN-18
quality −0.6% full / −0.6% low (PSNR-YUV −0.5%, NEG −0.9%, MS-SSIM
−0.6%; static −1.9%, texture −0.6%, pan −0.6%, crowd −0.4%, lowlight
−0.3%, bodycam −0.1% (low +0.5%: bodycam_bc1 low +1.8%)); no guard
trips; key pulse +0.02 dB. homes390 (VAL, alone): quality +0.5% (full
+0.2%, low +0.8%; PSNR-YUV +1.3%, NEG −1.2%, worst-1% NEG −4.3%), no
guard. J_real at the Default's k 0.1: **−0.4%**
(the screen prints +0.5% at its built-in K_CPU 0.6). Logs:
`~/nanocodec-data/work/av1-keyintra/screen_c1{,b}.log`.

**Adopted into the Default (2026-11-09, presets3 agent):** directional
1, angle deltas 1, filter intra 1, 3 RD candidates, all 8 directions
(Fast pins the three off). The coordinator relaxed the key/P guard to
~15x for the Default only (Fast keeps ~10x).

- **Key/P with today's kernels** (zone-2 directional f8aba615, filter intra
  27af47db/92614e13; q200, 720p, key = 1-frame run, P = mean of 12):

  | clip | x86 instr. Default | bundle (K 8) | K 3 | Jetson CPU Default | bundle (K 8) |
  |---|---|---|---|---|---|
  | crowd_mot17_09 | 949M / 114.8M (8.3x) | 1527M (13.3x) | 13.1x | 6.6x | 9.8x |
  | bodycam_bc1 | 694M / 89.8M (7.7x) | 1168M (12.8x) | 12.7x | | |
  | bodycam_airport | 324M / 27.0M (12.0x) | 560M (20.8x) | 20.3x | 8.7x | 13.3x |

  K 3 no longer saves anything, so the Default keeps all 8 directions.
  Airport stays over 15x on x86 (Default itself is 12x there): fewer RD
  candidates do not fix it (1: 18.7x, 2: 19.7x), because the scalar
  `IntraEdges::predict_angle` was 26% of that key frame (146M); its SIMD
  version is below. P frames are unchanged within noise (filter intra
  adds a flag on DC blocks: +0.2% crowd, +1.4% bc1, −0.4% airport).
- **Key/P after the directional SIMD kernels** (2026-11-09,
  av1-angle-simd; `Dsp::av1_intra_predict_angle`, exact, identical
  streams; same protocol, base 44b62ea4; Jetson = core 3, 5 interleaved
  rounds, median user+sys; scripts `~/nanocodec-data/work/av1-angle-simd/
  {keyp.sh,jkeyp.sh}`):

  | clip | x86 key before → after | x86 key/P | `predict_angle` Ir | Jetson key ms | Jetson key/P |
  |---|---|---|---|---|---|
  | crowd_mot17_09 | 1524M → 1404M (−7.9%) | 13.2x → 12.2x | 180M → 58M | 253 → 244 | 9.8x → 9.4x |
  | bodycam_bc1 | 1165M → 1044M (−10.4%) | 12.8x → 11.4x | 167M → 45M | 196 → 187 | 9.1x → 8.7x |
  | bodycam_airport | 560M → 439M (−21.5%) | 20.6x → 16.2x | 148M → 27M | 99 → 90 | 13.2x → 11.9x |

  P frames unchanged (directional prediction is key-only in the Default).
  Airport is still above the ~15x guard on x86 (16.2x; the Default
  without the bundle is 12x there); the Jetson is under it everywhere. The
  next airport key costs: `forward_64` 16%, the non-directional
  `IntraEdges::predict` (smooth/Paeth, scalar) 10%, `quantize_levels` 7%,
  `CoeffCdfs::cost` 7%; directional is now 6%.
  The AV1 decoder takes the same kernels (`Dsp::av1_intra_predict_block`
  in `decoder/tile/intra.rs`); its output matches dav1d and aomdec.
- **Key/P after the smooth/Paeth SIMD kernels** (2026-11-09,
  `Dsp::av1_intra_predict`, exact, identical streams; base 2a44c10e, same
  protocol): the airport key frame's smooth/Paeth cost fell from 44M to 7M
  instructions.

  | clip | x86 key before → after | x86 key/P | Jetson key ms | Jetson key/P |
  |---|---|---|---|---|
  | crowd_mot17_09 | 1404M → 1348M (−4.0%) | 12.2x → 11.7x | 243 → 240 | 9.3x → 9.2x |
  | bodycam_bc1 | 1044M → 995M (−4.7%) | 11.4x → 10.9x | 187 → 184 | 8.8x → 8.6x |
  | bodycam_airport | 439M → 404M (−8.1%) | 16.2x → **14.9x** | 91 → 88 | 12.1x → 11.7x |

  All three clips are now under the ~15x Default guard on both machines
  (airport on x86 only just). P frames unchanged. Next airport key costs:
  `forward_64` 17%, `quantize_levels` 8%, `CoeffCdfs::cost` 8%,
  directional 7%, `predict_plane` 6%, `dc_value` 4% (computed eagerly for
  every edge set).
- **J_real, staged TRAIN at head** (k 0.1, dCPU 2.5% host, full gate,
  `--all-stages`): proxy-4 −1.9 (ambiguous), proxy-6 −1.1 BETTER, TRAIN-18
  **J −0.3, BETTER**: quality −0.6% full / −0.4% low (PSNR-YUV −0.5%, NEG
  −0.8%, MS-SSIM −0.5%), static −1.3%, every class better on the full
  curve; bodycam low +0.7% (bodycam_bc1 low +4.0%, under the +3% class
  guard as a class); worst-1% Y / NEG −0.5% / −0.9%, flicker 0, no rate
  or buffer losses, periodic-key pulse +0.18 dB (guard +0.25). Log:
  `~/nanocodec-data/work/presets3/screen_k8.log`.
- **Long GOP** (one key): 300 f cqp, 5 clips: PSNR-YUV −0.67%, VMAF v1
  −1.98% (bc1 +0.66%, crowd09 −0.43%, lowlight_city_night −0.91%,
  pan0223 −0.79%, homes390 −1.87%). CBR per third, YUV PSNR vs Default
  at equal rate: long_bodycam_airport_seg2 600 kbps 811 f −0.00 / −0.02 /
  +0.00 dB; long_static_chirla_s024c2 150 kbps 1800 f +0.05 / −0.02 /
  −0.06 dB: no drift beyond noise
  (`~/nanocodec-data/work/presets3/{long_k8.log,trend/}`).

## Defaults chosen on VMAF v1, rechecked under J_real (2026-11-09, vmafneg-recheck agent)

Why: the realboard review (`reports/realboard-2026-11-08-2256.md`) found
that our lead over SVT under VMAF v1 is mostly VMAF's enhancement gain.
Under VMAF NEG we are about level with SVT. So defaults adopted on VMAF v1
(alone, or with PSNR) were re-screened.

Metric: J_real throughout (`nceval.screen`, real-use CBR ladder; PSNR-YUV,
VMAF NEG and MS-SSIM BD; worst-1%, flicker and pulse guards), staged on
TRAIN. Values below are class-balanced J_real / PSNR-YUV / NEG / MS-SSIM,
and PSNR-Y is luma-only BD from the same cached points. The fixed-QP proxy
(`--mode cqp`) was not used, because it scores VMAF v1, the very metric
in doubt.

Binaries: 9b55ae3 (old) or 644e8c1 / 1b59d89 (new). Each screen compares
two settings on one binary.

- **`av1.loop_filter` 0 → 1: ADOPTED in Default.** It was rejected
  before only because VMAF v1 penalised it (TRAIN v1 +0.2% here;
  bodycam_airport VAL v1 +103% while every other metric gains).
  - Full TRAIN, 18 clips, 150 frames: quality −5.1% (J_real full
    −5.0%, low −5.2%), PSNR-YUV −6.8%, NEG −1.2%, MS-SSIM −6.9%,
    worst-1% Y −5.9%. 0/18 clips worse; every class better (bodycam
    −10.3%, texture −2.7%); flicker +0.00 dB, key pulse −0.11 dB, no
    guard trips.
  - Periodic-key (2 s) pulse: −0.20 dB.
  - VAL (full gate, all 11 natural clips): quality −6.6%, PSNR-YUV
    −9.3%, NEG −1.3%, MS-SSIM −8.9%. 0/11 clips worse, no guard trips,
    J_real −5.1% at k 0.2. Every class better; homes390 −4.7% (PSNR
    −7.1%, NEG −2.3%). VMAF v1 +12.0% (bodycam_airport +103%): that is
    the artefact the old verdict rested on.
  - Long GOP: one key frame, CBR 300/600 kbps, on
    long_bodycam_airport_seg3 (720 frames) and long_crowd_mot20_02 (900
    frames). Same rate; PSNR-Y +0.2 to +0.6 dB in every tenth of the clip
    with no decay, and NEG and MS-SSIM up at every point.
  - Evidence: `~/nanocodec-data/work/vmafneg/` holds the screen logs
    (`av1_lf1_h.log`, `av1_lf1_val.log`), `av1_lf1_longgop.log`, and the
    scripts `longgop.py` and `luma_bd.py` (luma-only BD from cached
    points).
  - Cost after the SIMD kernel (fd0d0c8) and edge-walk refactor (16ee850):
    callgrind on 20 frames at q200 (720p), Default +4.5% on crowd_mot17_09
    and +10.5% on bodycam_airport (mean +7.5%), so J_real at k 0.2 is
    −3.6%. Streams from 1b59d89 and 7f2766c are byte-identical, so the
    quality terms carry over.
  - Fast: +5.4% / +12.6% (mean +9.0%). With a similar quality gain, J_real
    at k 0.6 is about +0.3%, so Fast pins `av1.loop_filter = 0`. This was
    not screened on the Fast preset itself.
  - Earlier screens on the portable kernel agree (proxy-4 −4.8% old,
    −4.4% new).
- **`av1.inter_rounding_q7` 48 (exact old default):**
  - → 32 (old, proxy-6): −1.8 / −3.1 / +2.2 / −3.9. Worst-1% NEG +5.2%
    (bodycam +14%) trips a guard, so WORSE.
  - → 56 (new, proxy-4): +3.6, with six class/worst guards. KEEP 48.
- **`av1.chroma_delta_q` −32 (Default; Fast −24):** neither direction
  pays. The trade is chroma bits (PSNR-YUV) against luma (NEG, MS-SSIM,
  PSNR-Y):

  | value | stage | J_real | PSNR-YUV | NEG | MS-SSIM | PSNR-Y |
  |---|---|---|---|---|---|---|
  | −40 (new) | proxy-6 | +0.3 | −1.6 | +1.4 | +1.0 | +1.1 |
  | −24 (old) | proxy-6 | −0.2 | +1.8 | −1.2 | −1.4 | −1.1 |
  | −16 (new) | proxy-4 | +1.1 | +5.7 | −1.5 | −1.1 | −1.3 |
  | 0 (new) | proxy-4 | +2.5 (pan class guard) | +12.7 | −3.4 | −2.6 | −2.7 |

  KEEP −32. A −24 Default would be neutral, within the proxy-6 sigma
  (1.0%).
- **`av1.cdef_local_strong_secondary` 2 → 1** (old, proxy-4): +1.0, the
  worst-1% Y guard trips (+2.7%). KEEP 2.
- Not run (queue stopped for the loop-filter re-screen):
  `av1.cdef_per_superblock` 1 → 0. Callgrind −1.7% / −1.9%.

## Fine-quantiser level cap (2026-11-08, av1-fineq agent)

Bug (adversarial review): flat frames alternating Y=0/255 reconstructed white
P frames as 128..255 (7 dB) at qindex 1-2, 11 dB at 5, 25 dB at 10. Cause: a
fixed quantised-level cap of 8191 (`nc-av1/src/quant.rs`). A ±255 residual
in a 64x64 transform needs levels up to `2^(15 + dqDenom) / step` (32768 at
step 8), so the DC was halved. Fix: the cap is now the level at which the
dequantised value saturates (AV1 §7.12.3 clips to 16 bits for 8-bit), at the
finer of the dc/ac steps; it stays below the 24-bit wrap and libaom's 20-bit
Golomb length. Our decoder had the same 8191 "subset" limit (it errored, so
the CLI printed a truncated decode) and now accepts any 20-bit Golomb code.
Real clips are byte-identical at every qindex 1-255 (5 quick clips, 30 f), so
BD and CPU are unchanged. Tests: `full_swing_inter_residuals_reconstruct_at_
fine_steps` (q1/5/10) and `av1-full-swing` in `nanocodec_conformance.sh`.
The scene-cut-to-noise 74 dB at 20 Mb/s is not this bug: it is unchanged by
the fix, and is AV1's finest lossy step (qindex 1, step 8; qindex 0 is
lossless and not offered), about 53 dB on the noise frames.

## AV1 CPU, ME and analysis vs SVT on the Jetson (2026-11-08, av1-cpu2 agent)

**Current ratios** (ours/SVT M12 `--rtc`, native, core 3, 150 f, 3 rotated
rounds, native15 QPs; rows in `jetson-timing.jsonl`):
- 0c9c76d (integer CDF costs) vs da03ef9: city 1.612 → 1.592, crowd 1.204 →
  1.204, bodycam 1.038 → 1.034.
- 2d825c4 (landed, exact): city 1.592, crowd 1.199, bodycam 1.034 (within
  noise of 25d0986).

**Jetson category profile at 0c9c76d** (perf `cycles:u`, Gc, ours / SVT; the
previous agent's `cat.py`, its regex fixed for perf output without the
`- -` columns; copy and data in `~/nanocodec-data/work/av1-cpu2/prof0`, Jetson
`~/nanocodec-data/work/av1cpu2/prof0`, script `prof.sh` beside it):

| Category | city ours | city SVT | crowd ours | crowd SVT |
|---|---|---|---|---|
| Entropy/rate | 0.445 | 0.137 | 0.353 | 0.196 |
| ME | 0.577 | 0.302 | 0.696 | 0.572 |
| CDEF | 0.339 | 0.148 | 0.550 | 0.296 |
| Transform/quant | 0.825 | 0.657 | 0.770 | 0.867 |
| Mode decision | 0.595 | 0.474 | 0.752 | 0.655 |
| Analysis | 0.147 | 0.054 | 0.151 | 0.044 |
| memcpy/memset | 0.199 | 0.114 | 0.223 | 0.149 |
| total | 3.64 | 2.30 | 4.09 | 3.43 |

**Where the ME category's gap really is.** It is not the motion search:
- Our analyzer's search (`sad_grid_best_64x64` 0.066, `motion::search`
  0.038, `sad_scan_16x16` 0.027, `keep_min` 0.016 Gc on city) costs about the
  same as SVT's ME (`all_sad_calculation_8x8_16x16` 0.060, `nxm_sad_kernel`
  0.051, `motion_estimation_b64` 0.037, `sad_loop` 0.013).
- The gap is the **decision-side bilinear sub-pel variance**
  (`Measurer::measure` → `neon_dotprod::subpel::<64|32|16>`): 0.235 Gc vs
  SVT's `fused_subpel_variance_*` ≈ 0.07 Gc on city, about 6% of our CPU.
  Per P frame (host callgrind, city q195) that is 431 64x64, 897 32x32 and
  1264 16x16 calls, from `code_node` (≈2/3) and the planner (≈1/3).
  It is algorithmic: the kernel already specialises the 2/4/6 offsets and
  runs about 1000 ns per 64x64 call. The next agent should cut the
  evaluation count, e.g. per-size refinement gates. The motion line's
  parked branches go the other way (more sub-pel).

**Analysis stage times** (Jetson, `nc-analysis --example analyze`, core 3,
ms/frame, city / crowd): ingest 0.09 / 0.09, pyramid 0.125 / 0.129,
pre-analysis 0.52 / 0.54, motion 0.60 / 1.16, global 0.04 / 0.04.
- Pre-analysis is the part SVT does not have. Disabling pieces one at a
  time on city: chroma SADs 0.136 ms, luma SADs 0.138, moments 0.043 (it
  only looks cheap because the SAD pass then pays the cold reads), the rest
  0.127.
- It is memory-bound. Software prefetch (`prfm` 512 B ahead) was slower
  (+0.02 ms). A `udot` quadrant-SAD kernel was no faster. A second
  cache-warm pass cost as much as the first (the frames, about 2.8 MB, do
  not fit in cache).
- Only fewer bytes will help: even-row pre-analysis SADs (approximate:
  static flags change); ME's zz SAD and the static-SB zero grid derived
  from pre-analysis (exact only if pre-analysis also uses even rows);
  chroma SADs only for luma-static blocks (exact, but small on static
  content). Ceiling about 0.2–0.25 ms/frame (1.5%).

**Landed (exact, byte-identical: 6 clips on the host, 3 timing clips on the
Jetson; NEON checkasm and the nc-dsp/nc-analysis tests pass on the Jetson):**
- 70389b7 pre-analysis rows built with `extend` over zipped slices, with
  static count and integer luma sum per row. Pre-analysis 0.522 → 0.498
  ms/frame (city).
- 2d825c4 `cost_variance_8x8` in integers. The f64 value is provably the
  same (every term of both forms is exact for SADs below 2^14), and a test
  checks bit equality. Motion 0.603 → 0.598 ms.
- End to end both are within noise (Jetson after/before 1.004 / 0.998 /
  1.002).

**Rejected:**
- Per-column `udot` accumulators in `neon_dotprod::block` (branch
  `av1-cpu2-percol`). checkasm was 2–7% faster (variance 64x64 312 → 303
  ns), but the encoder was 0.8–1.0% slower on all three clips.
  Dot-product latency is not the bound there.
- Software prefetch and the `udot` SAD in pre-analysis (above).

**Sub-pel evaluation count (approximate, both rejected; params kept off
for Pareto/Fast presets, 939b6ad).** Refinement already runs only on the
planner's final leaves (the planner measures only the search vector and
zero), so there is no cross-level waste to prune exactly.
- `decision.codec_subpel_seed_lambdas_large` = 0.1 (seed gate for leaves of
  32x32 and larger). Host P instructions −4.9% (city), −5.0% (crowd).
  Proxy-4 WORSE: crowd +4.4% / +5.0% PSNR, +3.8% / +3.7% VMAF. Large crowd
  blocks need sub-pel.
- `decision.subpel_quarter_needs_half_move` = 1 (no quarter stage around an
  unmoved start). Jetson −2.5% / −1.4% / −1.7% (city / crowd / bodycam).
  Proxy-6: mean +1.02% PSNR, +1.10% VMAF, so J ≈ −0.1, but `pan_jaad_0223`
  is +3.6% / +3.8%, over the class guard.

**Next:**
1. Sub-pel: the cheap gates are spent. What remains is cheaper evaluations,
   e.g. half-pel on a subsampled grid, or the parked quality branches in a
   Pareto preset.
2. Entropy/rate on key frames (city 0.31 Gc gap, `CoeffCdfs::cost`).
3. CDEF (0.19–0.25 Gc).
4. Pre-analysis byte reduction (≤1.5%).

Gotchas:
- An `std::env::var_os` inside a kernel loop costs more than the kernel.
  Hoist experiment switches out of the loop.
- `perf report --sort srcline` on the Jetson takes more than 10 minutes on
  a 20 kHz profile. Use `perf annotate` instead.

## AV1 CPU vs SVT on the Jetson; CDEF and rate-estimation speed (2026-11-08, av1-ratecost agent)

**Where the Jetson gap is.** perf `cycles:u` on core 3 (1.728 GHz), 150
frames, IP300, the native15 QPs of `~/nanocodec-data/work/neon-tx-timing.py`
(ours qindex / SVT M12 `--rtc` qp: city 195/47, crowd 228/56, bodycam
229/56), symbols mapped to categories by
`~/nanocodec-data/work/av1-ratecost/jetson/cat.py` (host; `EO`/`ES` = event
counts, `PFX` = file prefix). Gcycles, ours vs SVT:

| Category | crowd ours | crowd SVT | city ours | city SVT |
|---|---|---|---|---|
| CDEF | 0.768 | 0.290 | 0.347 | 0.153 |
| Entropy/rate | 0.364 | 0.201 | 0.509 | 0.143 |
| ME | 0.666 | 0.521 | 0.551 | 0.321 |
| Mode decision | 0.769 | 0.650 | 0.581 | 0.456 |
| Analysis | 0.143 | 0.055 | 0.149 | 0.046 |
| Transform/quant | 0.778 | 0.928 | 0.833 | 0.671 |
| MC | 0.391 | 0.450 | 0.305 | 0.283 |
| memcpy/memset | 0.138 | 0.151 | 0.211 | 0.132 |
| total | 4.22 | 3.41 | 3.68 | 2.30 |

(crowd before the CDEF work, city after it.) City's entropy/rate is
`CoeffCdfs::cost`, 97% of it key-frame `residual_rd_cost` (planner and key
mode search; ~600M host instructions per 720p key frame at q195). On host
P frames `cost` is only ~3.5%.

**Landed (exact, byte-identical streams, own decoder + dav1d):**
- 0d89d2e padded level map for coefficient contexts (host city −10.4%).
- 0a7016f pruned AVX2/SIMD128 forward 64x64; f59a506 picture variance from
  the moments kernel; eca6008 boxed CDF contexts (debug stack ≤192 KiB).
- 844e423 8-bit CDEF interior signature + scalar reference
  (`Dsp::cdef_filter_interior`, `CdefFns.block{8,4}_interior`, checkasm
  against the padded 16-bit reference).
- 9af86b2 NEON 8-bit CDEF (`cdef::narrow` over `U8FilterLanes`: u8
  saturating constraint, sign in the byte, `vmlal_s8` accumulation) and
  `CdefSource` as an 8-bit plane copy (edge blocks: padded 16-bit window).
  AVX2/SIMD128 still run the 16-bit kernel on a per-block window (Astra is
  writing their 8-bit kernels). Jetson CDEF 0.764 → 0.578 Gc on crowd.
- 4587ad1 `Dsp::cdef_filter_blocks` (one dispatch per plane) and a row-wise
  unit list.
- Integer per-context symbol costs (approximate, landed by J): each `Cdf`
  caches 1/512-bit costs, dropped on adapt; `BitCounter` sums integers.
  Full TRAIN −0.02% / −0.06%; host city key frame −3.1%, 13 frames −2.2%.
  Not yet timed on the Jetson (the f32 add chain it removes is latency-bound
  there, so the native gain may be larger).

Jetson native CPU vs SVT, AV1 Default: city 1.653 → 1.601, crowd 1.248 →
1.197, bodycam 1.103 → 1.032 (9af86b2 then 4587ad1, 3 rotated rounds each).

**Tried and rejected / parked:** sampled-row luma CDEF trial (the strong
candidate wins ~70–90% of units at q180, so the trial is not waste); chroma
CDEF from the luma decision (small); frame-level BILINEAR interpolation
(TRAIN proxy-4 +12.8% PSNR / +23.2% V1, crowd +21–35%; plumbing on branch
`av1-bilinear`); a vectorised all-contexts coefficient pass (cost unchanged:
context derivation is no longer the cost); the detector on HEVC (+3.35% /
+8.13%; patch `~/nanocodec-data/work/av1-ratecost/parked/`).

**Next (for the next agent):**
- ME: 1.28× (crowd) to 1.7× (city) SVT. Our SAD grid / subpel variance /
  mv-stack symbols vs SVT's `svt_ext_all_sad_calculation_8x8_16x16`,
  `svt_aom_variance*`, `md_subpel_search_fixed_stage`.
- Analysis: 2.6–3.3× SVT (`Analyzer::analyze_written_timed`,
  `moments_8x8_row`, `downscale_2x`, `quality_cap::residual_sigma`).
- CDEF remaining 2×: luma is algorithmic (strong-15 on most units);
  chroma 4x4 per-call setup; the AVX2/SIMD128 8-bit kernels.

**Profiling setup.** Jetson: perf at
`~/nanocodec-tools/profiling/perf/extracted/usr/lib/linux-tools-5.15.0-203/perf`;
clips `~/nanocodec-data/work/{adopted-fast-reference-native,av1-cdef-joint-native15}/*-150f.yuv`;
work dir `~/nanocodec-data/work/av1-ratecost-prof` (perf data, symbol lists);
native A/B timing `python3 ~/nanocodec-data/work/neon-tx-timing.py BEFORE
AFTER OUT.json av1`. Build on the Jetson from an rsync of the worktree into
`~/nanocodec-tools/src/<name>` with `CARGO_TARGET_DIR=~/nanocodec-tools/targets/<name>`.
Gotcha: never wait with `pgrep -f <pattern>` inside an ssh/bash command
line that contains the same pattern (it matches itself).

## Pre-transform skip on Default; zero-residual detector (2026-11-08, av1-ratecost agent)

**Landed.** Default runs the light-PD1 luma pre-transform skip (`pre_tx_skip`
1, score 70, energy 15, RD 50; 3147aec), and its RD signal is the shared
zero-residual test (`pre_tx_skip_model` 1, `pre_tx_texture_scale` 8). Fast
keeps SVT's 70/30/100 with the fixed RD guess (`pre_tx_skip_model = 0`).

| Step (proxy-6, 150f, vs previous) | PSNR-YUV BD | V1 BD | worst clip | P-frame instr |
|---|---|---|---|---|
| skip on, SVT gates 70/30/100 | +3.11% | +0.87% | antare +10.26% | −8.4% |
| skip on, 70/15/50 (landed) | +0.82% | +0.86% | antare +2.10% | −5.5% |
| + zero-residual test, scale 8 (landed) | +0.54% | +0.61% | antare +2.69% | −3.8% |

Why antare lost: clean video (noise sigma ~0.02); the skipped blocks were
low-energy texture (SSE 8–31 per sample at q205, crowd 16–74), mostly
triggered by the RD signal, whose coded alternative is a fixed guess
(distortion 1 per sample, 11.7 bits). Noise sigma does not separate the
clips (pan/static are 0–0.015 too). `pre_tx_skip_score` lower skips *more*.
Antare-only screens (PSNR/V1): rd50 +3.9/+0.15, rd25 +4.4/+1.1, e15
+7.0/+1.6, score 100 +6.5/+1.2, rd50+e15 +2.1/+0.34; detector scale 4/8/16
+0.90/+2.69/+3.45 for −0.8/−3.8/−6.3% CPU (scale 1 costs +1.3% CPU).

**Detector** (`nc-encoder/src/zero_residual.rs`, codec-agnostic): in
orthonormal-DCT units (AV1 coefficients are 8x orthonormal once `dqDenom`
is applied; test `forward_dct_is_eight_times_orthonormal_after_dq_denominator`)
a residual is negligible when the exact block DC (`sum / n`), the
mean-removed energy of every 8x8 sub-block and the energy of the sub-block
means all stay below the zero limits `(1 − rounding/128) · step / 8`
(texture energies times `texture_scale`). One 8x8 variance call per
sub-block, no transform. Offered to H.264/HEVC static-skip paths next.

**How other encoders skip before the transform** (sources in
`~/nanocodec-data/tools/ref`):
- Thor (BSD-2, `enc/encode_block.c`): `check_early_skip_block` loops over
  sub-blocks up to 32x32; `check_early_skip_sub_block` transforms 2x2
  averages and `check_early_skip_transform_coeff` requires every coefficient
  below `early_skip_thr` (configs 0.3/0.8/1.0) x the first quantiser level
  `2^(21 − log2 N + qp/6) / gquant_table[qp%6]`, so it scales with QP
  exactly; chroma uses column sums (`calc_cbp`). Local and
  quantiser-relative: the model for our sub-block test.
- libaom (BSD-2, `av1/encoder/tx_search.c` `predict_skip_txfm`): MSE gate
  `(dc_q/8)^2/8` per pixel, then a real transform with every coefficient
  below `skip_pred_threshold[bsize]` x DC/AC step (Q7).
- SVT-AV1 (BSD-3-Clear, `product_coding_loop.c` light-PD1 tx-skip score,
  levels in `enc_mode_config.c` `set_lpd1_tx_skip_decision_ctrls`): energy
  `dist_energy_th`, neighbour skip/NEAREST bonuses and an RD check with a
  fixed coded-cost model; our `pre_tx_skip` is its port.
- openh264 (BSD-2, `svc_base_layer_md.cpp` `WelsMdPSkipEnc`): skip when the
  skip SAD is at most the neighbours' median skip SAD or the co-located one;
  relative to context, not to the quantiser.

## AV1 Default CPU, decision side (2026-11-08)

**P-frame profile at 82f3ec5:** bodycam_bc1 720p q229, callgrind 31 f minus 1 f, 73.1M instructions per P frame (84.6M before this day's landings).

| Area | Share | Notes |
|---|---|---|
| Transform, quant, prediction (`code_plane`) | 29% | forward_32 8.1%, quantize 5.1%, prediction 5.1%, inverse ~2%; pre_tx_skip territory (rate-cost owner) |
| CDEF | 28% | filter kernels 16%, direction search 4.8%; owned by the deblocking/CDEF agent |
| Analysis | 16% | ME 8.8% (sad_grid_best_64x64 4.5%, sad_scan_16x16 3.3%); pre-analysis about 4–5% spread over moments, SAD quads, chroma SADs, pyramid, borders |
| Decision bilinear `Measurer::measure` | 7.9% | |
| Exact ranking | 4.0% | |
| Partition planner | 5.7% | |

**Landed:** `decision.codec_subpel_seed_lambdas` 0.03 as an AV1-only `DEFAULT_PARAMS` entry (82f3ec5).
- CPU: −7.0% bc1, −4.0% crowd09.
- Staged proxy-6: +0.59%/+0.52%.
- Full-TRAIN confirmation: +0.37%/+0.33%, J ≈ −2.95, every class within +0.8%.
- The 0.1 setting saved −9.6% (J −3.3) but put crowd and pan over +3%.

**Exhausted, with reasons:**
- **Planner** `depth_removal_qp_scale` 8: −2.0%/−1.8% CPU, but WORSE at proxy-4 (+2.82%/+3.00%, crowd +5% to +6%). `planner.lambda_scale` 4: −1.5%/−1.2% CPU and visibly smaller streams.
- **ME:** level-0 and full-pel already follow SVT M12. HME L1 off costs +0.4%; mixed_motion off saves only 0.1–0.3%.
- **Noise estimation:** no pixel work (it reads pre-analysis and the ME 8×8 SADs). Subsampling pre-analysis would save at most about 1–1.5% and would change the static flags.
- **CDEF search period** (dropped; CDEF belongs to the other agent): period 2 −1.4%/−1.1%, period 4 −2.9%/−1.7%.

**Remaining large shares:** CDEF (28%) and the transform path (29%) belong to other owners.

**Parked quality branches** (motion line, see above): `av1-subpel-fractional` and `av1-refine-cheap`. They are candidates for a future quality-first preset.

## Motion: sub-pel move margin (2026-11-08)

**Finding.** Our P-frame vectors cluster on integer and half positions.
- Ours (int/¼/½/¾): 0.66/0.07/0.21/0.06. SVT: 0.53/0.17/0.16/0.14.
- NEWMV share: ours 13%, SVT 35%.
- Cause: the legacy sub-pel cross needs every half- and quarter-step to win by 10% (`decision.subpel_move_bias*` 1.1).

**Arms** (all staged; J = mean BD + 0.6·dCPU):

| Arm | Proxy-6 PSNR / VMAF | CPU | J | Verdict |
|---|---|---|---|---|
| no margin (`subpel_move_bias=1`, `subpel_move_bias_nonzero=1`) | −2.28% / −1.26% | +6.4% | ≈ +2.1 | rejected |
| SVT walk (`subpel_walk=2`) | −1.19% / −0.46% | +1.75% | ≈ +0.2 | rejected |
| exact 8-tap refinement | — | +30% | — | dropped |
| `new_rate_scale=0.5` | +0.24% / +0.80% | — | > 0 | rejected |
| fractional-only margin 1.0 (`subpel_fractional_bias`) | −0.83% / −0.39% | +1.0% | ≈ −0.01 | parked on branch `av1-subpel-fractional` (6f6a24f), not landed |

Where the CPU goes:
- **No-margin arm:** the extra cost is 8-tap MC of more fractional predictions (+184M instructions in `av1_w32` on bodycam_bc1, 30 f), not extra candidate evaluations.
- **memset/memcpy:** only about 3.5% of all instructions, and less than 1% of it is avoidable.

**Conclusion.** The quality is there (about −1.8% BD without the margin), but at our J weight it doesn't pay for the MC cost.

**Cheap-vector refinement** (refine the best NEAREST/NEAR vector to sub-sample precision as a NEW candidate). Parked on branch `av1-refine-cheap`, not landed.

| Variant | Stage reached | PSNR / VMAF | CPU | J |
|---|---|---|---|---|
| ungated | proxy-4 | −1.25% / −1.76% | +11.5% | > 0 |
| energy gate k = 0.05 | proxy-6 | −1.44% / −1.37% | +3.7% bc1, +6.1% meva | ≈ +1.5 |

Single encodes, k = 0.05:
- meva: −2.1% bytes, +0.06 dB.
- airport: +0.07 dB.

Most of the cost is the refinement's own bilinear evaluations at every block size; the exact ranking of the extra candidate is about 15%.

**Exact sub-pel savings were tried and closed (2026-11-08):**
- Scratch refactor: landed (fce47a0), about −0.2% CPU.
- Per-block refinement memo: exact but a net loss of +0.5% to +0.8%.
- Half-pel-only pass for small blocks: under 15% of the added cost, so not screened.

**Motion line closed.** The parked branches `av1-subpel-fractional` and `av1-refine-cheap` buy about −1.4% to −2.3% BD for +1.75% to +6% CPU. That is a fair trade for a future quality-first preset (Pareto search), not for Default at J's 0.6 CPU weight.

**Recurring memset/memcpy.** Both this and the no-margin arm add about +92M instructions of memset/memcpy on bc1 (30 f). The largest single source is the zero-initialised `[0u8; AREA]` scratch in `Measurer::predict_and_measure`. Reusing one scratch (an exact refactor) would lower the cost of every prediction-side tweak that adds sub-sample work, so it may be worth doing before revisiting these arms.

## CDEF default change (2026-11-08)

Strong per-64x64 luma CDEF is now the default:
- `av1.cdef_per_superblock=1`
- `av1.cdef_local_strong_luma=1`
- `av1.cdef_local_strong_variance_min=0`

**Cause.** P-frame CDEF had been nearly off at high quality, and coding noise
accumulated over P frames. bodycam_airport and static content lost about
0.5 dB/frame; SVT M12 drifts the same way with `--enable-cdef 0`. The old 350
variance gate excluded exactly that clean content.

**Results** (BD vs the previous Default, PSNR-YUV / VMAF v1):

| Run | PSNR | VMAF v1 | Notes |
|---|---|---|---|
| 6-clip TRAIN screen | −3.52% | −2.43% | worst clip bodycam_bc1 +0.5 / +1.1 |
| Follow-up VAL, 10 natural clips, full length | −7.39% | −4.38% | details below |

VAL details:
- bodycam_airport improves most: −47.8% / −15.1%.
- static_otw_homes390 is the worst clip: PSNR +12.8%, though VMAF −10.4%.
- Noise clips improve at matched rate: +0.2–0.6 dB PSNR, +0.8–2.9 VMAF.
- VAL vs SVT M12 is now −3.0% / −8.6%, previously +10.6% / −4.0%.

Both runs used the metrics protocol before METRICS_REVISION 5 (VMAF at the 1080p
display geometry) for both anchor and candidate. Callgrind cost: +2.3% to +5.9%.

**Evidence:** `docs/analysis/av1-heldout-gap.md` §6; `work/av1-heldout/land/`.

**Not yet checked:**
- The Fast preset keeps its cap3 gate of 300 until its arm (gate 0) finishes.
- Long single-keyframe chains are still running.

**Remaining gap and next work:**
- Against SVT on bodycam_airport at matched quality we still need +28% rate: key frame about 45%, P frames about 55%.
- Next here: CDEF strength selection. SVT M12 searches more on low-variance P frames (level 7: secondary pass and UV search), and on key frames (level 5: primaries 0/7/15).

## Inter transform trees (2026-11-08, av1-partitions agent)

`av1.inter_tx_split` (default 0) codes inter frames with `TX_MODE_SELECT`
(AV1 §5.11.15–17): `tx_partition.rs` (contexts, trees, leaves; shared by encoder
and our decoder), `TXFM_PARTITION_CDF`/`TX_SIZE_CDF` in the generated
tables, per-leaf coefficient contexts, `ModeInfo::tx_log2` (used by the loop
filter's transform edges), intra `tx_depth` 0. The single decision point is
`Av1Backend::choose_tx_split` (one-level split by an RD estimate: CDF
coefficient bits + quantised distortion + the split flag; the decision's
levels are reused by `code_plane`/`code_luma_tree`). Our decoder also
handles depth 2 and 8x8→4x4 (the stress hooks drive it). Bit-exact with
aomdec/dav1d/ffmpeg; three conformance cases.

Why: on meva our HEVC codes 85% of inter residual in 16x16 TUs, AV1 82% of
P luma in 32x32. Ungated the split gives proxy-6 PSNR-YUV/V1 −3.19/−2.66%
(all clips better) but costs +15–25% instructions. Gates (staged, 60f; CPU
crowd q200 vs split off; J = mean BD + 0.6 · CPU):

| gate | screen | PSNR / V1 | CPU | J |
|---|---|---|---|---|
| energy 0.1 | proxy-6 | −2.48 / −2.06 | +6.2% | +1.4 |
| **energy 0.25** | proxy-6 | −1.86 / −1.84 | +3.6% | +0.3 |
| energy 1 | TRAIN15 | −0.13 / −0.17 | +1.8% | +0.9 |
| energy 2 | TRAIN15 | +0.03 / −0.05 | +1.3% | — |
| concentration 2 | proxy-6 | −1.85 / −1.65 | +6.7% | +2.3 |
| concentration 3 | TRAIN15 | −0.39 / −0.39 | +2.3% | +1.0 |
| energy 0.25 + conc. 1.5 | proxy-6 | −1.67 / −1.51 | +3.5% | +0.5 |

Params `av1.inter_tx_split_energy` (prediction SSE per sample, × λ) and
`av1.inter_tx_split_concentration` (largest quarter SSE over the quarter
mean) are registered for the joint search; **energy 0.25 is the
quality-first candidate**. The gain lives in low-energy inter blocks, which
is why stronger gates lose it. SVT's linear EOB rate in place of CDF costing
saved only 1.5 CPU points (dropped). Not adopted as a default.

## Session summary (2026-11-08, av1-partitions agent)

Landed defaults: key-frame transform planner (`planner.intra_plan=2`),
step-domain key chroma (`av1.keyframe_chroma_scaled`), key intra mode search
(`av1.keyframe_intra_modes=2`), exact key-frame CPU savings (2522da6,
144d21d), Fast `cdef_local_search_period` 4→1 (e3faec0), and the MV-ref
scan fix (5afca23: `useStep16` only for 64-wide blocks, AV1 §7.10.2.2; it
desynced aomdec/dav1d wherever 8x8 inter blocks sat next to 16/32 ones).
Registered, default off: deblocking (`av1.loop_filter`, level scale,
sharpness), inter transform trees and their gates. Rejected: P-frame intra
modes + CfL, same-vector merge, default-CDF partition pricing, key-planner
luma-only / linear rate, mode prefilter, inter rounding 56/40/32, residual
RD on all vectors. Parked: AVX2 deblocking kernel, CDEF cost (now with the
av1-ratecost agent), P-frame prediction quality (motion agent).

## Deblocking loop filter (2026-11-08, av1-partitions agent)

`av1.loop_filter` (default 0) enables the AV1 loop filter (AV1 §7.14):
nc-dsp `deblock/av1.rs` (4/6/8/14-tap filters, batched 16-lane portable
kernel, per-line test reference), nc-av1 `loopfilter.rs` (edge walk, filter
length, thresholds, header syntax) in the encoder and our decoder, before
CDEF. Levels: libaom pick-from-Q, `av1.loop_filter_level_scale`,
`av1.loop_filter_sharpness`. Bit-exact with aomdec/dav1d/our decoder; four
conformance cases. Cost: about +20% instructions (crowd 720p q200).

Superseded 2026-11-09: adopted in Default under J_real (see the recheck section at the top);
the loss below is VMAF v1 only. Original verdict, not adopted: it wins PSNR everywhere but loses VMAF on textured/noisy clips
at every strength. Staged TRAIN 60f PSNR-YUV/V1 BD: full level −5.46/+1.53,
×0.5 −4.64/+1.85, sharpness 4 −3.94/+2.37, ×0.5+sharp4 −3.36/+2.10; meva
+8 to +12% V1, pan0223/pp22_004/bdd_c497 +5 to +8%. ×0.25 on meva+pp22 still
+7.0%; with strong CDEF off or per-SB CDEF off +8.9/+8.7% (so not CDEF
stacking). Level 0 with the flag on is byte-identical (no side effect).
Analysed noise sigma does not separate winners from losers (crowd_mot17_09
0.20 wins, meva 0.15 loses). An AVX2 kernel is parked until a variant is
worth adopting.

Earlier diagnosis that led here (meva, AV1 q200 vs our HEVC q44 at matched
rate, PSNR equal): AV1 shows block-edge excess at 16/32 boundaries and
smoother interiors; HEVC deblocks and keeps more interior texture. The
VMAF result says interior texture, not edges, is what V1 rewards there.

## Key frames: partition planning and chroma (2026-11-08, av1-partitions agent)

Default since this landing: `planner.intra_plan = 2` and
`av1.keyframe_chroma_scaled = 1`.

- **Why key frames were weak.** They coded the CLI's fixed 16x16 DC grid
  (`DEFAULT_BLOCK_LOG2`). SVT's M12 RTC key frames are DC + CfL too, but
  32x32/64x64 where flat. The old variance planner (`intra_plan = 1`) was
  worse than the fixed grid: source variance ignores coefficient cost and the
  fact that TX_64X64 never codes the upper 32 frequencies (text superblocks at
  `--block 64` reach MSE ~280; that is the transform's definition, not a bug).
- **Transform planner** (`nc-encoder/src/key_plan.rs`,
  `CodecBackend::intra_leaf_cost`): each 64/32/16/8 leaf is costed by DC
  prediction from the source neighbours, forward transform, quantisation,
  CDF coefficient bits and the distortion left (`coefficient_gain`, which keeps
  uncoded 64x64 energy), plus λ · mode and partition bits (SVT I-frame
  PD0_LVL_5). HEVC/H.264 have no leaf cost and keep the fixed size.
- **Key chroma.** `chroma_delta_q` (−24) was subtracted from the boosted key
  qindex, where the AC table is steep: key chroma step 0.13–0.35× luma
  (0.68× on P frames); at q108 chroma qindex clamped to 0 and the airport key
  was 70.6 KB vs 26.2 KB without the offset (same luma PSNR). The key now keeps
  the inter chroma/luma step ratio, under fixed QP and rate control.
- **Numbers** (bodycam_airport key, q120): old 30.2 KB Y 53.26; +chroma
  24.4 KB; +planner 19.5 KB Y 53.46 / UV 56.75. SVT q28: 20.95 KB Y 53.68 /
  UV 56.0. TRAIN6 150f screen (calibrated QPs, gated, CDEF-fix params on):
  chroma alone PSNR-YUV/V1 BD −0.01%/+0.26% (high-q grid on pp22 −0.57/−0.52);
  chroma + planner −3.78%/−5.04%, every clip better on both (meva −8.2/−10.9,
  pan −7.2/−7.2, pp22 −3.2/−6.7, crowd −1.5/−2.1, bc1 −1.5/−1.3, handheld
  −1.1/−2.0). Cost: +110–215M instructions per 720p key frame (key ~2.2–3.4×).
  **VAL confirms** (12 clips, 150f, full gate, native VMAF rev 5; defaults
  vs both off): PSNR-YUV/V1 BD −6.75%/−5.82%, 11/12 better on both (airport
  −20.0/−21.4, cam29 −7.6/−8.0, london_bus −5.9/−9.4); the one loss is
  pan_bdd_00cef86b +1.85/+1.31. Long GOP (long_bodycam_airport_seg2, 811f,
  one key): +0.41/−0.50, no drift. (The TRAIN VMAF above is the older
  display protocol.)
- **P-frame partitions (not landed).** Half our split superblocks keep four
  children at the parent's own vector: variance removes each quadrant's mean,
  and the adapted partition CDF then prices NONE at 64x64 ~3.2 bits vs ~0.3
  for SPLIT. Tried on branch `av1-partitions-p-wip`: a same-vector merge with
  an energy gate (proxy-6 −0.6%/−0.6%, within sigma) and default-CDF
  partition pricing (proxy-6 +0.15%/+1.24%, rejected). The bigger P-frame
  gap is coefficient-block overhead: airport `coeffs_txb` 1159 vs SVT 647
  bits/frame against level bits 722 vs 886, i.e. many tiny residual blocks.
- **Key intra modes** (`av1.keyframe_intra_modes`) rank modes by the same
  transform estimate (SATD had picked SMOOTH/PAETH at +7% bytes, −1.6 dB).
  Default 2 since 2026-11-08: staged full TRAIN15 60f PSNR-YUV/V1 BD
  −1.28%/−2.19%, 13/15 better on both; +172M instructions per 720p key frame
  (q200). meva texture retention 0.778 → 0.783. Key CfL stays off.
- **P-frame intra modes + CfL** (prototype on a dropped branch): with the AV1
  default `decision.intra_test_dc=0` neutral (proxy-6 +0.05/+0.06%); with
  `intra_test_dc=1` full TRAIN −0.85/+0.02% and with gate 0 −1.72/+0.72%, both
  WORSE by the screen's J. Not landed.
- **Texture retention** (meva, `work/av1-partitions/retain.py`): AV1 and HEVC
  key frames retain equally at matched rate (0.969 vs 0.964 at ~45 Mb/s); the
  P-frame gap (0.773 vs 0.801 at ~930 kb/s) moves with quantiser rounding
  (`inter_rounding_q7` 64: 0.805 at +21% rate) and CDEF (per-SB + strong off:
  0.798 at the same rate), not with partition or skip settings.
- **Next:** planner CPU (CDF coefficient cost 20%, quantise 11%; an exact
  child lower bound or dropping chroma from the leaf cost are candidates);
  P-frame partitions (ours ~68% 64x64 vs SVT 92% on airport; half of our
  split superblocks end with four identical child vectors).
- Tools: `work/av1-partitions/kp.py` (key/P split per encode, dav1d-gated),
  `ksum.py` (aom-inspect key-frame summary), `screen.py` (curve screen over
  `tune.measure_curve`).

## Current continuation state (2026-11-07 evening)

Use [overnight.md](overnight.md) for live process ownership and frozen evidence.
The notes below are historical: the 100-trial noise study stopped at47 COMPLETE
and25 FAIL, with no RUNNING trials; it must not be restarted as though pending.
Per-superblock CDEF is now implemented and decoder-tested, default off.
Realtime rate control and the WASM demo are integrated; see [rate-control.md](rate-control.md).

Integrated `3cc437f` (from `3c10451`) prunes
unused forward64 output dependencies on NEON. Host1536-case coefficient
comparison, all34DSP tests, ARM all-target strict clippy and native1D/2D
coefficient checks pass. Native static240f three-pair CPU median improves1.045%,
allpairs faster; stream/recon identical and own/dav1d/aomdec gates exact. Full
scalar graph remains the oracle; generation remains reproducible. Evidence
`work/overnight/av1-forward64-low32/native-results.json`.

Unattenuated chroma−24 remains experimental; the noise-aware default is described below. Original21 TRAIN/native720p150f:15natural
mean PSNR-YUV/V1 BD−8.9769%/−7.1600%, every natural clip improves both; six
noise families expose worstfixedV1−3.6287points/PSNR−.13035dB. All90points
legal/gated,20reused points proven current-byte-identical. Do not launch prepared
67point VAL before resolving this TRAIN noise tradeoff. Evidence
`work/av1-post-demo-speed/chroma24-fulltrain/`.

Integrated `ca57558` adds optional fractional `av1.chroma_noise_scale`
(default0), linearly fading the offset with analyzed noise. Fixed−24/scale2
completed original21 TRAIN:15natural mean PSNR-YUV/V1 BD−7.7726%/−6.2779%,
every natural clip improves both. Five noise families retain default output;
pan-low has best PSNR−.00417dB, fixed200/400kbps PSNR+.04685/+.07075dB and
V1+.6941/+.7443points. Evidence `work/av1-post-demo-speed/noise-chroma-fulltrain/`:
53 fresh decoder-gated points plus37 documented reuses (4 pilot,8 sigma-zero
constant-offset,25 effective-zero default noise). Reused metrics are not fresh
decoder measurements. Native source geometry is720-height with variable width,
not uniformly1280x720. Quantization/header share one cached effective offset;
58units and host/ARM/WASM strict checks pass.

Held-out12 VAL completed with the frozen−24/scale2 policy and no retuning:
56 fresh natural points passed own/libdav1d/aomdec/reconstruction checks and
source caps;11 effective-zero noise scores were reused with full300frame sigma
proof plus a fresh byte/reconstruction sample. Natural10 mean PSNR/V1 BD is
−7.1333%/−11.3107% versus old default. All10 V1 improve; airport PSNR+3.2893%
is the one PSNR regression. Every class mean improves both metrics. V1 median
is−7.0937%; excluding static_otw_homes390 gives−7.3496%. Its−46.96% V1 BD
occurs over a narrow saturated range and must not be presented as typical.
Direct same-cohort SVT M12 comparison: PSNR+10.5792%,V1−4.0306%; without the
static outlier V1−.3333%. This is not broad-suite or CPU parity.
Evidence `work/av1-post-demo-speed/noise-chroma-val/verification.json`.

Default allocation is now chroma_delta_q−24/noise_scale2. Historical candidate
presets explicitly retain0/0; explicit `av1.chroma_delta_q=0` restores the old
allocation. The promotion accepts the airport PSNR tradeoff, supported by all
natural TRAIN and VAL V1 gains and neutral measured native CPU. Host58 AV1 and
9 CLI tests plus AV1/CLI/web strict lint pass. Release default and explicit old
allocation reproduce the saved certified90frame CBR streams. Rebuilt WASM
(default and historical fast,12frames each with periodic keys/CBR) matches native
packets; WASM/native/dav1d/aomdec outputs all match native reconstruction.
Evidence `work/overnight/chroma-default-integration/`. Browser source `e7bfd05`
is built and served; HTTP module hash equals the tested local module. No GPU run.

Current corrected-RC native cost is neutral: body CPU−.14318%,crowd+.09253%
(three paired batches each,36 timed sessions total). Actual rate changes<.03%,
all four variants pass own/dav1d/aomdec/reconstruction gates and timed hashes,
zero buffer overflows. This is360p90f200CBR, not matched-quality or SVT parity.
Evidence `work/overnight/cdef-agent/adaptive-chroma-native-current/`.

Current AV1 `fast` is integrated as an explicit speed/quality preset and is
used by the browser Fast option. Full TRAIN/VAL and current native cost are
in [av1-fast.md](av1-fast.md): native body/crowd CPU−13.421%/−16.667%, held-out
PSNR/V1 BD+5.310%/+3.447% versus the adopted adaptive default. Historical
candidate0/0 files remain frozen. Integer probing is integrated but disabled;
rate-cost skipping remains private. See [overnight.md](overnight.md) for ownership.

Optional shared integer-candidate probing is integrated through `6a31a31`,
`decision.codec_fullpel_probe=0` by default. It tests four integer neighbors
on the reconstructed reference while retaining the original candidate pool.
Checked offsets preserve whole-sample precision at i16 limits; zero variance
stops probes exactly without changing strict ties. Full original21 TRAIN:
natural PSNR/V1 BD−1.2261%/−1.6524% versus adaptive default; every class mean
improves, with small staticOTW/lowlightPP per-clip tradeoffs. Worst fixed noise
loss .02330dB/.37354V1points.90 points comprise84fresh+6measuredreuses, all gated.
Evidence `work/av1-post-demo-speed/recon-integer-natural/aggregate.json`.

Final integration passes27encoder+10CLI tests and host/ARM/WASM strict checks;
enabled/disabled150frame Antare stream/reconstruction match prior certificates,
fresh own decode matches, and enabled shared HEVC passes own/ffmpeg/HM on a
five-frame synthetic case. Before the new variance kernel, native enabled CPU
costs+.978%body/+3.154%crowd/
+4.096%static; disabled screening is neutral. Defaults and fast preset stay off.
Held-out67point run is prepared but unlaunched while a TRAIN-only fractional
minimum seed-variance threshold is investigated. Evidence
`work/av1-post-demo-speed/recon-integer-integration/` and
`work/overnight/cdef-agent/integer-integration-native/`.

The optional minimum seed-variance gate is integrated in `1176c9b`:
`decision.codec_fullpel_probe_min_lambdas` defaults to0 (unrestricted when
probing is enabled). A TRAIN oracle selected0.0094 before the three-clip pilot.
All three150f pilot streams pass own/dav1d/aomdec/reconstruction checks. At
interpolated equal rates versus adaptive default, PSNR/V1 changes are
body+.0930dB/+1.7466points, crowd+.0417/+.8088, static+.0222/+.2290.
These are point comparisons, not BD-rate or held-out results.

Native `1176c9b` includes the adopted dot-product variance kernel. Three
balanced150f rounds compare baseline, unrestricted probes and gated probes in
the SAME binary. Gated CPU versus baseline is−1.4984%body,−.1361%crowd (neutral),
+1.1855%static; versus unrestricted probes it is−.4191%,−.9983%,−.7826%.
All nine warmups match host-certified packets/reconstruction plus fresh own
decode; all27 timed packets match. The previous pre-kernel probe overhead is
superseded for these operating points. Neither default nor Fast enables probes.
Next is a three-point interaction with Fast, before broader quality evaluation.
Evidence `work/av1-post-demo-speed/recon-integer-gated/` (host `screen.json`,
frozen native manifest, source1176 archive and native timing results).

The RCfix+−24 fiveclip200CBR interaction gainsmeanV1+1.838points/YUV+.281dB,
withY−.110dB; staticstartup physical overflow grows3.6→8.3kbits. Isolated oldRC
native chroma cost shows no material penalty onbody/crowd (three paired batches).
Six-frame CPU LPIPS-AlexNet sample mean improves1.93/4.17/4.24% body/crowd/static;
small per-frame regressions remain, not downstream-task accuracy evidence.
See `work/overnight/lpips-r3-chroma/` and `av1-chroma-native/`.

## Historical overnight update 2026-11-07 04:49 UTC

Read docs/handoff/overnight.md first for active jobs and frozen identities.
Accepted77ed9b7 reduces AV1 legal-QP host P instructions5.80% beyond earlier
speed work. Cumulative native ARM speed versus starting2e1d875 is−4.66% CPU
on bodycam/−8.28% crowd (5 alternating runs,300frames, same stream bytes).
Native numbers measure77ed9b7 before the subsequent optional feature code.

Optional CfL and quantizer controls landed0b7dee7. CfL remains off by default;
keyframe_step_permille240 and both rounding_q7 values48 preserve old output.
Host/ARM tests, host/ARM/WASM lint, default all-codec byte parity, full decoder
CI, checkasm and17 enabled cases pass; enabled bytes match across all3 ISAs.
An inspected correlated case actually selects CfL throughout both keyframes.
Disabled host GOP300 overhead0.125%; enabled full slope-search cost+2.14%
at GOP300/+9.8% at GOP60, so key cost matters when selecting settings.

Frozen100-trial AV1 study av1-noise-20261107-v1 now uses15 natural and6
clean-reference noise TRAIN clips. Do not change measurement code or rebuild
its binary. No VAL selection or default promotion yet; TEST stays sealed.

An uncompiled per-SB CDEF prototype is isolated in worktrees/overnight-cdef:
optional two luma strengths(off/model), modeled chroma shared, local sampled
SSE, and deferred frozen entropy intervals with literal placeholders chosen
post-reconstruction. It has only format/parse checks, not unit/build evidence.
Wait for the active study to end before heavy validation. Prototype manifest
and patch: work/overnight/cdef-prototype*. Its unit cases are written but not
run; syntax placement was checked against pinned libaom read_cdef.


Last updated 2026-11-06 late (round 6 in progress), on top of `10b177a`.

## Where things are

- **Worktree:** `~/nanocodec-data/worktrees/av1` (detached; rebase onto `phase0-harness`).
- **Build dir:** `CARGO_TARGET_DIR=~/nanocodec-data/targets/av1`. Harness: `NC_NANOCODEC_BIN=~/nanocodec-data/targets/av1/release`.
- **Diagnostics:**
  - libaom `inspect` with bit accounting: `~/nanocodec-data/anchors/x86_64/build/libaom-inspect/examples/inspect <ivf> --limit=12 -a -bs -s -m -mv`. It is built with `CONFIG_INSPECTION=1 CONFIG_ACCOUNTING=1` and `-D_FORTIFY_SOURCE=0`; with fortify on, its snprintf use aborts. Each length-3 entry in `symbols` is `[symbol index, bits × 8, count]`.
  - Summariser script: `~/nanocodec-data/work/diag/summarize.py <json>...` (block-size area, skip area, modes, bits per symbol per P frame).

## What the backend does

- **Stream:** AV1 Main 8-bit 4:2:0, SB64.
- **Partitions:**
  - Key frames: DC_PRED intra at a fixed block size.
  - Inter frames (single reference, LAST): blocks of 64/32/16, chosen by the engine's VLPD0 planner. NEAREST/NEAR/GLOBAL/NEW signalling.
- **Transforms:** DCT_DCT only, transform size = block size, no RDOQ. 64×64 transforms code only the top-left 32×32.
- **SVT light-PD1 shortcuts (`mds3`):** coefficient shaving and the chroma energy skip.
- **CDEF:** strength chosen SVT level-9 style, SIMD in nc-dsp; the loop-filter agent owns `cdef.rs`. No deblocking (as SVT does at M11+); no loop restoration.
- **Entropy:** adaptive CDFs (`cdf.rs`, commit `c60b990`) with frame-end update. `primary_ref_frame` = LAST on inter frames; key frames start from the default tables.
- **Key frames:** quantiser step × 0.24 (SVT fixed-QP rule).

## Round 6 — historical handoff and current disposition

The original branch commit `d0dd165` was integrated as `e23eaa5`; their
stable patch IDs are identical. The old statements below saying the code is
not landed are historical, not current. Subsequent tests, lint, decoder gates
and default-byte comparisons cover the integrated code. The full experiment
programme is not complete: defaults remain neutral, optional richer key modes
and CfL are implemented, and the corrected SVT subpel walk is under held-out
validation. The original absolute-zero interpretation of SVT's subpel bias
was incorrect; see the current source audit and `docs/handoff/overnight.md`.

### Original round-6 notes (2026-11-06)

**Settings under test** (all registered params whose defaults keep the old behaviour,
bit-exact; conformant with them on: dav1d + aomdec for AV1, HM + ffmpeg for HEVC):

| Param | Default | What it does | Status |
|---|---|---|---|
| `decision.subpel_move_bias_nonzero` | 1.1 | sub-pel step margin when the centre is not the zero vector; SVT biases only moves off (0,0), so 1.0 | **AV1 winner in screen**; HEVC/H.264 screen pending; then full-length confirm |
| `planner.intra_plan` (+ `intra_bias`, `intra_min_log2`) | 0 | key frames planned by source variance (VLPD0-style, uncapped) instead of the fixed size | AV1 screen mixed (static −25, pan +8, crowd +5); needs full length |
| `decision.base_period`, `decision.base_lambda_scale`, `decision.lambda_scale` | 4, 1.0, 1.0 | every 4th frame gets a lower decision/planner λ (SVT pseudo-layer cadence) | AV1: neutral at 0.8/0.6, dropped for AV1 |
| `decision.new_rate_scale` | 1.0 | NEW's mode+MV bits scaled in the ranking | AV1: worse (0.5 +0.4/+1.0, 0.25 worse), dropped |
| `av1.chroma_delta_q` | 0 | DeltaQUDc/UAc chroma offset | coarser hurts; −16 gains PSNR-YUV 3.9 but loses VMAF-NEG 3.3: kept 0 |
| `av1.skip_bias_pct_base` | 60 | `skip_bias_pct` on every 4th frame | 75/90 ±0.2: kept 60 |

**AV1 screen** (`FASTBD_FRAMES=150`, vs svtav1-m12, PSNR-YUV / VMAF-NEG; approximate vs
full-clip anchors, compare rows only): base +17.7 / +6.0; subpel_nonzero=1.0 +14.7 / +5.2;
intra_plan=1 +16.5 / +4.2; base_lambda_scale 0.8 +17.5 / +6.1, 0.6 +17.6 / +6.3;
new_rate_scale 0.5 +18.1 / +7.0.

**Findings this round:**
- **Bodycam PSNR BD is a narrow high-quality overlap.** SVT's 4 points span only 45.4–47.2 dB
  where we need ~2× the rate; VMAF-NEG is only +17%. Quality decays over the GOP: SVT holds
  ~47.1 dB on P frames, we fall from 51 to ~45.2 dB at the same bytes (the stream analyser:
  gap 0.2 dB in frames 1–10 → 2.7 dB in 201–299). Low-light: the gap grows with rate
  (0.2 dB at 128 kbps → 1.4 dB at 950 kbps).
- **Not structural differences** (checked against `docs/reference/svt-av1-m12-rtc.md`):
  high-precision MVs (SVT only ≤480p; the quick clips are 720p), interpolation filter (both
  REGULAR fixed), deblocking (both off), KF quantiser (both ×0.24), P-frame QP (flat, both).
- **NEW vectors, block by block** (bodycam, both streams at matched size, every 4x4 unit
  predicted with each encoder's vector on the *same* reference; script
  `~/nanocodec-data/work/av1diag/newcmp/newcmp.py`; note aom-inspect's `motionVectors` are
  (col, row)): where SVT chose NEW and we did not (we chose NEAREST 61%, NEAR 24%), SVT's vector
  predicts better: MSE 15.1 vs 18.1 (frames 150–169), 1.34 vs 1.62 (frames 5–24); 82% of
  those units differ by 1/8–1 sample. Where we chose NEW ours is better. So the gap is NEW
  candidate quality at sub-sample level, not NEW's price — hence the subpel-bias test, which
  wins in the screen.
- SVT gives every 4th frame +75% bytes (low-light) at the same q; a lower λ there
  (`decision.base_lambda_scale`) does not reproduce the gain.

**Next steps:**
1. Screen HEVC and H.264 on the same settings (`~/nanocodec-data/work/av1diag/screen.sh
   CODEC ANCHOR`; anchors svtav1-m12 / openh264-baseline), then full-length fastbd on the
   winners; adopt per codec only if PSNR-YUV and VMAF-NEG both hold (per-codec default
   otherwise); instruction cost; official sweep; land.
2. Keyframes: SVT's are mostly 32x32/64x64 with intra modes, 13–16% larger and +0.8–1.4 dB;
   ours are DC-only. The richer AV1 intra set (SVT I-frame set + CfL) is the AV1-only item.
3. **The code for all of the above is NOT on `phase0-harness`.** It is committed on branch
   `av1-round6-wip` (one commit on top of the docs commit). It builds, and the conformance spot
   checks above pass, but `cargo test`, clippy and a bit-exact check of the defaults against the
   tip have not been run. Do those, then rebase it onto `phase0-harness` and land it. The params
   are documented in `crates/nc-encoder/src/params.rs` and `crates/nc-av1/src/backend.rs`.
4. The HEVC/H.264 screen was stopped at the session end before any result (step 1 is still open).

## Numbers

**Official harness, tip `c7f19fd`** (quick suite, 10 s IP, all conformant), vs svtav1-m12:

| Codec | Metric | Bodycam | Crowd | Low-light | Dashcam | Static | Overall |
|---|---|---|---|---|---|---|---|
| AV1 | PSNR-YUV | +110.1% | +0.2% | +26.5% | +4.5% | +18.4% | **+31.9%** |
| AV1 | VMAF-NEG | +15.3% | −2.4% | +21.9% | −7.4% | −6.5% | **+4.2%** |
| HEVC | PSNR-YUV | −11.3% | −10.7% | +14.2% | −10.0% | −20.4% | **−7.7%** |
| HEVC | VMAF-NEG | +40.0% | +7.0% | +27.6% | +1.5% | −13.0% | **+12.6%** |

**Official harness, tip `ad1b23c`** (quick suite, 10 s IP, flat P, all conformant), vs svtav1-m12:

| Codec | Metric | Bodycam | Crowd | Low-light | Dashcam | Static | Overall |
|---|---|---|---|---|---|---|---|
| AV1 | PSNR-YUV | +117.9% | +0.8% | +25.4% | +8.5% | +18.0% | **+34.1%** |
| AV1 | VMAF-NEG | +16.0% | −1.8% | +22.4% | −5.9% | −6.1% | **+4.9%** |
| HEVC | PSNR-YUV | −7.4% | −10.3% | +14.3% | −7.6% | −20.4% | **−6.3%** |
| HEVC | VMAF-NEG | +41.4% | +7.1% | +27.6% | +2.9% | −12.4% | **+13.3%** |

Previous milestone (`7424d66`) below for comparison.

**Official harness, tip `7424d66`** (quick suite, 10 s IP, flat P; all streams conformant):

| vs | Metric | Bodycam | Crowd | Low-light | Dashcam | Static | Overall |
|---|---|---|---|---|---|---|---|
| svtav1-m12 | PSNR-YUV | +121.8% | +1.2% | +25.8% | +8.6% | +17.8% | **+35.0%** |
| svtav1-m12 | VMAF-NEG | +16.7% | −2.2% | +22.8% | −6.0% | −6.2% | **+5.0%** |
| openh264-baseline | PSNR-YUV | −16.2% | −13.6% | −41.0% | −41.9% | (unreliable) | −28.1% |
| openh264-baseline | VMAF-NEG | −55.0% | −34.1% | −52.7% | −44.1% | −47.4% | **−46.7%** |

Same harness at `dfa13b4` (before the biased skip): vs svtav1-m12 PSNR +38.7%, VMAF-NEG
+8.0%; at `ac3cd9d` (start of these rounds): PSNR +32.6% with bodycam excluded as
unreliable. XPSNR reads +83.5% vs SVT and is unreliable on the clean near-static clips
(bodycam +267%, static +80%), as noted below.

**Latest (tip `906b43f`)**, fast check (`tools/dev/fastbd.py av1 <anchor> <binary>`,
quick clips, 10 s IP, PSNR-YUV BD from our verified reconstruction, qindex
40..240). The fast check reads different rate points from the harness, so
compare only like with like:

| vs | Static | Crowd | Dashcam | Bodycam | Low-light | Mean |
|---|---|---|---|---|---|---|
| svtav1-m12, this round's start (`2b78b74`) | +61.9% | +3.2% | +11.8% | ~+690% (low overlap) | +54.7% | — |
| svtav1-m12, now | **+28.9%** | **+1.2%** | **+8.5%** | **+159%** | **+45.8%** | **+48.7%** |
| openh264-baseline, now (before the planner change) | −58.9% | +3.7% | −25.2% | −46.5% | −50.5% | −35.5% |

The harness numbers (earlier round, tip `ac3cd9d`, vs svtav1-m12) were PSNR-YUV +32.6% / VMAF-NEG +13.3%;
re-sweep the tip with `nceval sweep` for official figures.

**Speed** (callgrind, crowd 720p, qindex 180, 20 frames): 123 M (round start) → 132.8 M
(sub-pel refinement on every block) → **113.7 M instructions/frame** (64x64 transforms
on nc-dsp SIMD). SVT M12 on the same command: 57 M (at a lower rate).

## Findings

**Round 5 (2026-11-07):**
- **NEW refinement was rate-blocked.** The SVT flow refined the search vector with
  λ·mode-bits in the cost, so moving off a search vector equal to NEAREST paid a whole MV
  difference. Refining on distortion alone (SVT's `svf` has no rate term; rate enters in the
  ranking) → official AV1 +34.1% → +31.9%, HEVC −6.3% → −7.7% (PSNR-YUV vs SVT).
- **ME → refinement chain for 64x64:** `search_vector` takes the analysis's per-size
  aggregated full-pel vector (the best 64x64 position in the SVT-style window, open loop on
  the source), and NEW is that vector refined on the reconstruction. Nothing missing there.
- **Forcing larger blocks is not the lever:** `planner.distortion_cap_per_lambda` 0.06 /
  0.03 (more 64x64) → fast check +41.8% / +58.3% (worse everywhere). Bodycam's 32x32 preference
  reflects real prediction differences between the parent's single vector and its children's.
- **HEVC beats SVT on PSNR but trails on VMAF-NEG** (bodycam +40%, low-light +28%). A metric
  divergence that large suggests a perceptual filter/quantisation issue in HEVC (SAO/deblock
  strength, deadzone on flat areas) rather than motion; for the HEVC owner.

**Round 4 (2026-11-06 late night):**
- **NEARMV at list positions 1..3** (`av1.near_count`, drl coding): +35.5% → +35.0% fast check.
- **HEVC opted into exact-filter ranking** (`923ffba`): fast check −3.0% → −4.9% vs SVT;
  official −6.3% PSNR-YUV vs SVT.
- **Bodycam is a prediction-quality gap, not a skip-decision gap.** Frames 30–40 at equal
  base Q: our coefficient *level* bits match SVT's (`coeffs_reverse_2d` 430 vs 412/frame) but
  we code ~2.4× more transform blocks (`coeffs_txb` 1754 vs 733), split more (32x32 29% vs
  3%; partition bits 233 vs 51) and use NEW 4% vs 15%. Already on frames 1–5 we spend +20%
  bits for +0.3 dB. Dropping more residuals (`av1.skip_bias_energy` 0.25 / 1.0 ≈ SVT's
  tx-skip SSE threshold of ~0.35·qindex per sample) wins static (−6%, −15% vs SVT) but
  loses low-light (+52%, +85%) and crowd, and doesn't move bodycam: the residual there is
  real prediction error. Planner λ ×4/×8 and mode-bits weight 0.5/2: no help.
- So the next lever is **better vectors on bodycam**: why our NEW (search vector refined
  on the reconstruction) loses to NEAREST where SVT picks NEW, and why 32x32 children win
  the planner (each child has its own whole-sample vector; check whether the 64x64
  parent's single vector is poor because the analysis 64x64 field is coarse).

**Round 3 (2026-11-06 night):**
- **Ranking with the wrong filter.** The engine ranked candidates by bilinear variance and
  coded them with AV1's 8-tap filter. The SVT light-PD1 flow (`CodecBackend::luma_filter`,
  engine `dfa13b4`: NEW refined on its own, then NEAREST/NEAR/NEW/zero ranked with the
  real filter) took the fast-check mean from +48.7% to +39.8% vs SVT (bodycam −36 points);
  the same flow ranked bilinearly was worse than before. +7.8 M instr/frame. HEVC with
  `HevcLuma` measured −3.0% → −4.9% vs SVT on the fast check (not enabled; nc-hevc's call).
- **Coding tiny residuals makes the picture worse.** Instrumented on bodycam: 16% of coded
  64x64 luma blocks *increased* the error. A residual of mean ~0.2–0.5 per sample gets a
  level-1 DC/low-frequency correction that rounds to scattered +1 samples. The quantiser
  and transforms are fine (round-trip probes never increase error); it is integer
  rounding. Hence the biased skip (`av1.skip_bias_*`, SVT `lpd1_blk_skip_luma_rd`).
  Unconditional 75% bias: static −36 points but low-light +29, crowd +12. Gated to
  prediction error < λ/16 per sample at 60%: mean −4.3, nothing worse than +3.7.
- **Measured and rejected:** dropping only error-increasing residuals at any vector (no
  change); mode-bits weight 0.5/2 in ranking (±, noise); CDEF off (−0.5 dB worse) or
  chroma CDEF off (no change); quantiser rounding 32/64 (worse); a provable zero test
  before the forward transform (never fires).
- **Remaining bodycam gap.** At equal base Q (112), SVT P frames are 46.8 dB at 2.7 kbit,
  ours 45.2 dB at 4.5 kbit, and ours decays to 43.8 by frame 200 while SVT holds 46.
  SVT: 91% skip, 85% 64x64, 13% NEW / 19% NEAR. Ours: 65% skip, 51% 64x64, 3% NEW.
  29% of our area is luma-only coded blocks.

**This round (2026-11-06 evening):**
- **Bodycam/static "decay" was not drift.** P-frame PSNR falls from the key frame's to the base
  quantiser's steady state in both encoders; the gap was P-frame *efficiency*: at equal total rate
  SVT ran a finer quantiser (qindex 128 vs our 153 on static) with fewer P bits (1.7 k vs 2.7 k),
  94% skip area vs our 70%, and 64x64 blocks vs our 32x32.
- **Sub-pel early exit blocked all refinement on clean content** (SVT's `var < 10·area` at
  46–50 dB): we coded only whole-sample vectors where SVT uses (2,−6)/8-pel ones. Fixed by
  `CodecBackend::subpel_skip_variance` (default 0; H.264 keeps 10). See `engine.md`.
- **Luma residual RD check** (`drop_unprofitable_luma_residual`): coefficients priced exactly
  with the current CDFs (`CoeffCdfs::cost`, a `BitCounter` sink over the real writer) against
  the SSE they remove; near-static blocks (|mv| ≤ 1 sample) only. Static −36 points, bodycam
  −120. Measured and rejected: chroma too (worse everywhere, static +11), any vector (dashcam
  +10), λ×2 (dashcam/crowd/low-light much worse), zero-vector only (bodycam worse), gated on
  pre-analysis `is_static` (almost never set on these clips).
- **Planner λ ×2** (`PLAN_LAMBDA_SCALE`): our VLPD0 split low-light into 79% 32x32 where SVT
  keeps 78% 64x64. AV1 −3.2 points, HEVC −3.2 points.
- **A provable all-zero test before the forward transform** (`gain·SAD` bound) never fired on
  real content: rejected, not committed.

**Earlier:**

- **λ calibration.** Scaling the engine λ by ×2 or ×4 is worse overall:

  | λ scale | PSNR-YUV vs SVT | VMAF-NEG vs SVT |
  |---|---|---|
  | ×1 | +57.0% | +42.0% |
  | ×2 | +57.5% | +45.3% |
  | ×4 | +65.2% | +51.6% |

  λ stays at `LAMBDA_PER_STEP_SQUARED = 0.135` per step². (The earlier hypothesis that our λ was 4× too small came from comparing unit conventions, and measurement didn't confirm it.)
- **Static content.** The main AV1 loss was unadapted CDFs. On static_chirla P frames:

  | Bits per P frame | Before CDF adaptation | After |
  |---|---|---|
  | inter_mode | 667 | 35 |
  | ref_frames | 158 | 2 |
  | partition | 807 | 299 |
  | P frame total | 6148 | 4396 (−28%) |

- **The forced static skip was removed** (`ac3cd9d`). See `engine.md`.
- **Rejected after measurement** (details in the `mds3` module docs):
  - SVT's transform-skip score: +2.8%.
  - SVT's block-skip RD with the linear EOB rate: unstable on high motion.
- **XPSNR looks unreliable on near-static clean clips** (bodycam, static). Against openh264 it reads +93% on bodycam while PSNR says −24%. Don't trust XPSNR there until it's investigated.

## Open finding: AV1 Default behind SVT-AV1 / libaom on a noisy still webcam (static-noise agent, 2026-11-14)

Not pursued; for whoever picks it up.

Setup: a still room from a LifeCam webcam, 854x480, 15 fps, demo settings (CBR, 1 s buffer, key every 30 s).
PSNR-Y is against a 17-frame temporal mean of the clip (docs/analysis/static-noise-2026-11-14.md §1). At
300 kbps:

| encoder | kbps | PSNR-Y vs clean |
|---|---:|---:|
| our AV1 Default | 296 | 43.35 |
| our H.264 Default | 298 | 44.66 |
| our HEVC Default | 296 | 44.60 |
| SVT-AV1 M10 `--rtc` | 295 | 44.91 |
| libaom rt cpu-used 10 | 300 | 45.63 |
| libvpx VP9 rt cpu-used 8 | 302 | 44.48 |

- Our AV1 is 1.5-2.3 dB behind SVT/libaom, and behind our own H.264/HEVC on the same clip.
- The noise skip alone recovers only 0.33 dB (43.68), so coding noise is not most of the gap.
- First suspects, not measured here: the steady-state block/transform-size and quantizer choices
  (docs/analysis/steady-state-tools-2026-11-13.md, finding 3) and the cadence's base-frame bursts (64% of
  P bits).
- The private capture is not in the repo. Reproduce with any still indoor webcam clip, or with the synthetic
  still in the analysis note.

## Next steps

1. **Bodycam** (PSNR +122% vs SVT, VMAF-NEG +17%): why our predictions are worse at equal
   Q. Compare the reference chain frame by frame (frames 1–40 diverge slowly). Candidates:
   - NEW choice: SVT uses NEW 4× more; check the NEW vector cost (SVT's `approx_inter_rate`
     ignores most MV bits) and our ref-MV stack's NEAR count (SVT: `near_count` by LPD1 level);
   - 64x64 share: planner on bodycam (SVT 85%, ours 51%);
   - SVT's tx-skip score (`lpd1_should_perform_tx`) before the transform.
2. **Low-light** (+26% PSNR, +23% VMAF-NEG): same analysis on `lowlight_pp22_004`.
3. **Tuning**: `av1.*` and the engine/planner params are registered; the class trade-off
   of `av1.skip_bias_pct` is a good Optuna target (see the tuning agent).
4. **Speed**: `encode_block` self time, `mode_bits`, CDEF, the exact-filter ranking
   (+7.8 M/frame; could reuse the winner's prediction in the backend).

## Gotchas

- **Never touch the shared working tree.** No checkout/restore/reset/stash there; work in your worktree and land on variance-integration with `merge --ff-only` from its worktree (see PROCEDURES). A checkout there wiped another agent's edits once.
- **The results DB keys curves by encoder name.** Sweeping a different nanocodec build overwrites the "nanocodec-av1" curves. Re-sweep the tip build after experiments.
- **`inspect` needs `-D_FORTIFY_SOURCE=0`.**
