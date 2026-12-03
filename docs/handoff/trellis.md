# Trellis quantisation (RDOQ)

> Removed 2026-12-03 (dormant-parameter clean-up, `docs/handoff/uniform-settings.md`):
> `h264.split_refine_mv16`, `h264.inter_intra_dc_only`, `h264.subpel_skip_lambda`,
> `h264.skip_pred_sad` (`skip_pred.rs`), `h264.trellis_i16x16` and
> `h264.deblock_beta_offset_qp_from`. Mentions below are history.

Owner: the trellis agent (2026-11-09). Worktree `~/nanocodec-data/worktrees/trellis`,
branch `trellis`, build dir `~/nanocodec-data/targets/trellis`.

## What it is

A shared trellis quantiser in nc-encoder (`crates/nc-encoder/src/trellis.rs`).
Each codec plugs in a rate model.

- **Search.** A dynamic program over scan positions in reverse scan order.
  - Each survivor carries the codec's entropy-context state.
  - Equal states merge, and the cheaper one survives (exact for small
    states). At most `quant.trellis_states` survivors are kept per position
    (a beam, for states that rarely merge).
  - A separate "not started" path carries the all-zero tail. From it any
    position can become the last coded level and pay the codec's end of
    block / last position (`eob_rate`). That path at the end is the empty
    block.
- **Candidates** (`Candidates::around`): the level rounded to the nearest,
  the level below it, and zero while the nearest level is at most 2
  (`ZERO_CANDIDATE_MAX_LEVEL`).
- **Distortion** is computed by the codec in its transform domain and
  converted to sample SSE, the units of λ.
- **The `CoeffRateModel` trait.** It has `State: Clone + PartialEq` and these
  methods:
  - `initial_state`;
  - `eob_rate(pos)`;
  - `level_rates(state, pos, levels, bits)`: all candidates of a position
    in one call, so the contexts are derived once;
  - `advance(state, pos, level)`;
  - `final_rate(state)`, which defaults to 0;
  - `empty_rate()`.

  Methods take `&mut self` so a model can fill lazy cost caches.
- **Registered params** (engine group `quant`; off by default, and
  byte-identical when off):

  | param | default | meaning |
  |---|---|---|
  | `quant.trellis` | 0 | 0 off; 1 runs on the coded block's coefficients |
  | `quant.trellis_lambda_scale` | 1 | multiple of the mode-decision λ |
  | `quant.trellis_chroma` | 0.25 | further λ multiple for chroma (0 = chroma untouched) |
  | `quant.trellis_key` | 1 | 0 leaves key frames to the plain quantiser |
  | `quant.trellis_states` | 4 | survivors per scan position |

  Chroma's λ is also scaled by its step ratio squared (x264/HM practice).
  At the luma λ the trellis crushed chroma: −2.9 dB U on crowd.
- **Bitstreams are unchanged in kind.** Only the levels differ. The AV1
  syntax stress test with the trellis on (key frames too, 4 states) passed
  96/96 streams on aomdec, dav1d and our decoder.

## Per-codec models

- **AV1** (`nc-av1/src/coeff_trellis.rs`).
  - **Contexts.** Exact AV1 §5.11.39 / §8.3.2 contexts from the frame's
    adapted CDFs. The state is the saturated magnitudes of the last three
    anti-diagonals: every coeff_base/coeff_br context reads the next two
    diagonals, and the default scans visit diagonals in order (tested).
    Each diagonal is packed 4 bits per row into a `u128`.
  - **Tested against the coder.** Summed rates equal `CoeffCdfs::cost`.
  - **Hook.** In `code_plane` and `code_luma_tree`, after the forward
    transform; the intra-search level cache is bypassed when the trellis is
    on.
  - **Span.** The search stops at the plain (dead-zone) quantiser's end of
    block. Same quality, −6% of the trellis CPU.
  - **Tree leaves.** Inner leaves of an inter transform tree price
    `all_zero` with the neighbour contexts as they stand, because the
    sibling leaves are not written yet.
- **HEVC** (`nc-hevc/src/residual_trellis.rs`).
  - **State.** The coded sub-blocks (u64 mask, for csbfCtx and the sig
    pattern), plus, for the current sub-block: greater1Ctx, ctxSet, the
    greater-2 flag, the Rice parameter and the level count.
  - **Empty sub-blocks.** A sub-block that ends empty pays
    `coded_sub_block_flag` = 0 and gets back its zeros' sig bits.
  - **Approximations.**
    - The SDH sign saving is not priced (`hide_signs` runs after the
      trellis).
    - Last-position bins are priced without adaptation in between.
    - cbf is not priced (`empty_rate` = 0).
  - **Tested against the coder.** Matches `write_residual` within context
    adaptation (5%).
  - **Hook.** In `code_residual` after shaving, before `hide_signs`. It runs
    on every call, including the RD trials (the HEVC agent's note:
    `code_residual` has no notion of a winner).
- **AV2** (`nc-av2/src/coeff/trellis.rs`).
  - **Contexts.** AVM v1.0.0's: the base and low-range contexts read the
    same five-neighbour template as AV1 (`levels::NEIGHBOURS`), on the next
    two anti-diagonals, and AV2's default scans visit diagonals in order.
    The state is the levels of the last three diagonals, saturated at 5
    (the largest neighbour clip), so it is exact. `levels.rs` now derives
    contexts from a `Neighbours` array, which the coder and the trellis
    share.
  - **Rates.** Every symbol is priced through the coder's own model
    selection (`symbols::Pricer`, a `SymbolCoder` that prices at
    `Writer::price_q9`, the tile's live CDFs, no adaptation). Base and
    low-range models are priced once per block and context for their whole
    alphabet (`CostCache`). The end of block prices `all_zero`, the EOB
    class/extra bits and the luma transform type (which depends on it); a
    type the end of block cannot signal costs infinity.
  - **Approximation.** High-range remainders are coded in a forward pass
    with an adaptive Rice parameter; they are priced at the starting
    average (exact for the first one in a block).
  - **Tested against the coder.** Summed rates equal the writer's estimate
    of `write_typed` exactly without adaptation, within the block's own
    adaptation with it (every size, plane, prediction kind, 4 qindices).
  - **Hook: winner only** (`block_coder::Quantisation`, as HEVC). RD trials
    quantise plainly (dead zone plus `coeff_trim`); the chosen block's
    planes that have levels are coded again with the trellis
    (`choose_inter_coding`, `finish_intra_coding`) before it is written,
    with each transform's contexts updated in coding order. An inter block
    the trellis empties is coded as skipped. Trellising every trial cost
    +17.8% host P instructions and screened J_real +0.2 (proxy-6, λ×0.6).
- **H.264 (CABAC): not started.** It fits the trait directly.
  - **Significance.** The significance map is coded forward:
    - zero = sig(0);
    - non-last level = sig(1) + last(0);
    - last level = sig(1) + last(1), which goes in `eob_rate`.
  - **Levels and state.** Levels are coded in reverse with state
    (numDecodAbsLevelEq1 capped at 3, numDecodAbsLevelGt1 capped at 4).
    This is x264's 8-ish-state trellis, which merges exactly.
  - **Hook point.** `macroblock.rs` after `h264_forward_quantize_mb` /
    `h264_quantize_4x4`. It needs the per-position scale of the
    non-orthonormal 4x4/8x8 integer transform for distortion.
  - **Coordination.** Coordinate with the H.264 agent first.

## Status (2026-11-09)

- **AV1 Default** is adopted and landed: cdd7bfba, on variance-integration.
  `DEFAULT_PARAMS` sets `quant.trellis` 1, `quant.trellis_key` 0,
  `quant.trellis_states` 1, `quant.trellis_lambda_scale` 0.6 and
  `quant.trellis_chroma` 0.25. AV1 `fast` pins `quant.trellis` = 0, so its
  streams are byte-identical to before.
- **HEVC Default** is adopted (a94a1abd): the trellis runs on the coded
  (winning) block only, key frames included, one survivor, luma only.
  HEVC `fast` pins it off, so its streams are byte-identical;
  `hevc-better` inherits it.
- **VP9 Default** is adopted (69ef77a1): P-frame luma, one survivor.
  VP9 `fast` pins it off, so its streams are byte-identical.
- **H.264 Default** is adopted: inter macroblocks' luma, one survivor.
  H.264 has no Fast preset; `h264-balanced` is an alias of Default.
- **AV2 Default** is adopted: the trellis runs on the coded (winning)
  block of P frames only, one survivor, λ×1, chroma 0.25 (see "AV2
  Default" below). AV2 has no Fast preset; `quant.trellis=0` gives the old
  streams byte for byte.
- **The search is cheaper, byte-identical (38a2b8f4).**
  - A dedicated one-survivor path in both searches.
  - Cheaper model state (bytes; VP9 neighbour scan positions in const
    tables).
  - Lazy contexts.
  - HEVC position-entry reuse.
- **Screens now take `--k`** (19109ad8). Default arms run with `--k 0.1`.

### CPU after 38a2b8f4 (P frames, Default settings)

Host is callgrind on tune.COST_CLIPS. Jetson is `ab.py`, crowd 720p,
150 frames, core 3, trellis on vs off.

| codec | host before | host now | Jetson before | Jetson now |
|---|---|---|---|---|
| AV1 (q180) | +12.2% | +10.9% (115.5 → 128.1 M) | +20.2% | +15.0% |
| HEVC (QP36) | +15.6% | +13.9% (111.2 → 126.7 M); key +29% (was +52%) | +23.2% | +22.0% |
| VP9 (q180) | +16.7% (2 survivors) | +6.4% (1 survivor; 148.2 → 157.7 M) | +25.6% | +11.2% |
| H.264 (QP32) | +21% | +18.9% (66.7 → 79.3 M) | +21.2% | +17.7% |

- **The cut is not a third for every codec.** The trellis code itself is
  cheaper, but much of the remaining overhead is the encoder coding
  different levels:
  - residual RD pricing;
  - CDF and context adaptation;
  - CDEF and the residual-drop checks on the new levels.

  A byte-identical change cannot remove that part.
- **VP9 gained most:** moving to one survivor halved its cost, for
  two-thirds of the two-survivor gain.

### VP9 Default (2026-11-09)

| check | result |
|---|---|
| J_real TRAIN, 18 clips, k 0.1 | BETTER: quality −1.3% full / −1.2% low |
| classes (all better) | crowd −2.1%, lowlight −2.0%, bodycam −1.4%, texture −1.1%, pan −0.9%, static −0.5% |
| clips worse | 1/18 (`static_meva_hospital` +0.4%) |
| metrics | NEG −2.2%, VMAF v1 −2.7% |
| guards tripped | none |
| periodic-key pulse | 0.00 dB |
| J (2:1 weighted dCPU 9.6%) | −0.3 |

- **Long GOP** (one key frame, equal rate; YUV per third):

  | clip | 1st third | 2nd third | last third |
  |---|---|---|---|
  | airport | +0.04 dB | +0.07 dB | +0.06 dB |
  | chirla 150 kbps | +0.01 dB | +0.04 dB | −0.02 dB |
  | homes390 300 kbps | −0.05 dB | −0.08 dB | −0.10 dB |

- **Syntax stress** (vpxdec, ffmpeg, ours) passes 64/64 with the new
  default.

### H.264 Default (2026-11-09)

| check | result |
|---|---|
| J_real TRAIN, 18 clips, k 0.1 | BETTER: quality −2.0% (full −2.3%, low −1.7%) |
| clips worse | 0/18 |
| classes (all better) | lowlight −3.5%, static −3.0%, pan −2.9%, crowd −2.8%, texture −1.1%, bodycam −0.7% |
| metrics | NEG −3.4%, VMAF v1 −2.5% |
| guards tripped | none |
| periodic-key pulse | −0.01 dB |
| J (2:1 weighted dCPU 18.1%) | −0.2, a marginal arm like HEVC's |

- **Long GOP** (YUV per third):

  | clip | 1st third | 2nd third | last third |
  |---|---|---|---|
  | airport 600 kbps | +0.04 dB | +0.02 dB | +0.04 dB |
  | homes390 | +0.02 dB | −0.05 dB | 0.00 dB |
  | chirla 150 kbps | −0.24 dB | −0.25 dB | −0.08 dB |

  The chirla loss comes with 2.7% less rate: CBR undershoots, and the
  target is a ceiling.
- **Conformance:** `nanocodec_conformance.sh` (JM, ffmpeg) passes with the
  new default.

### AV2 Default (2026-11-09)

The setting is `quant.trellis` 1, key frames 0, states 1, λ×1, chroma 0.25
(engine default). Anchor: the same binary with `quant.trellis=0`.

| check | result |
|---|---|
| J_real TRAIN, 18 clips, staged, k 0.1 | BETTER: quality −3.3% full / −3.0% low, J −1.9 |
| metrics | PSNR-YUV −2.7%, NEG −4.7%, MS-SSIM −2.4%, VMAF v1 −5.9% |
| clips | 0/18 worse; every class better (bodycam −2.2%, lowlight −4.4%, pan −4.1%) |
| worst-1% | PSNR-Y −1.5%, NEG −3.6% |
| flicker / periodic-key pulse | +0.00 dB / +0.06 dB (guard +0.25) |
| guards tripped | none |
| rebased on 3a44e9ca, staged (proxy-6) | BETTER: quality −3.1% full / −2.5% low, 0/6 worse, J −1.6, pulse +0.01 dB |

- **CPU** (crowd_mot17_09 720p):

  | where | setting | P frames |
  |---|---|---|
  | host callgrind, CBR 600, (20f − 1f)/19 | off → on | 158.3 → 182.0 M (+14.9%) |
  | host callgrind, fixed qindex 165 | off → on | 152.6 → 174.2 M (+14.1%) |
  | Jetson, qindex 181, 150 f (one key), `jetson-timed.sh` | off → on | 30.22 → 33.47 ms/frame (+10.8%) |

  Weighted 2:1 Jetson:host: +12.2% (the screen's dCPU). Rebased on
  3a44e9ca (live-CDF trial estimates, chroma delta-q −16): host +15.6%
  (156.1 → 180.4 M), Jetson +11.4% (30.07 → 33.51 ms/frame), weighted
  +12.8%. Key frames are
  unchanged. The chroma trellis is about 0.5% of it (λ×0.6 host CBR:
  +8.1% with chroma, +7.6% without), so it stays on. Under CBR λ×1 also
  lets rate control pick a qindex about one step finer, which adds work
  everywhere; λ×0.6 picked about two steps coarser.
- **λ.** AV1's λ×0.6 did not pay here: with trimming in the anchor, the
  trellis at λ×0.6 kept levels trimming dropped, rate control went
  coarser and pans lost PSNR (proxy-4 quality −0.9%, worst-1% PSNR-Y +2.9%
  guard; pan_jaad_0117 CBR 300 Y −0.09 dB, λ×0.3 −0.28 dB, λ×1 +0.06 dB,
  λ×1.5 +0.07 dB, λ×2 −0.02 dB, crowd best at λ×1).
- **Every trial vs winner only.** Trellising every RD trial (λ×0.6) cost
  +17.8% host P instructions (+16.3% without chroma) and screened proxy-6
  quality −1.45%, J +0.2 (AMBIGUOUS). Winner only cut the host cost to
  +8.1% at λ×0.6.
- **Long GOP** (one key frame, CBR, equal rate; YUV PSNR vs off per third):

  | clip | 1st third | 2nd third | last third |
  |---|---|---|---|
  | long_bodycam_airport_seg2, 600 kbps, 811 f | +0.08 dB | +0.08 dB | +0.04 dB |
  | static_otw_homes390, 300 kbps, 300 f | −0.01 dB | +0.03 dB | 0.00 dB |
  | long_static_chirla_s024c2, 150 kbps, 1800 f (rate −0.8%) | −0.06 dB | −0.05 dB | −0.12 dB |

  Chirla loses about 0.1 dB at its very low rate (as HEVC's winner-only
  trellis did, −0.16 dB): a static scene's slow refinement drops small
  P-frame levels. A static-content λ (or λ per quantiser) is the obvious
  follow-up.
- **Conformance.** Recon, our decoder, avmdec and dav2d match on 96
  streams with the trellis on every frame (key frames too, 2 survivors,
  chroma 0.25): `debug.random_decisions` 0..7 × 136x104 / 200x120 /
  640x360 × qindex 60/140/200 and CBR 300, 12 frames. (dav2d's yuv muxer
  writes the padded size for 642x362, with the trellis off too.)
- **Byte-identical with the trellis off:** AV2 crowd CBR 600 20 f against
  the base 249eb3ac.

### HEVC Default (2026-11-09)

The setting is `quant.trellis` 1, key frames 1, states 1, chroma 0, λ×1.

- **Winner only.** `code_residual` takes a `Quantisation`: `Plain` in RD
  trials, `Final` for the coded block.
  - An inter luma node outside a parent's trial is final.
  - Luma leaves decided inside a winning split trial, and intra leaves
    decided in a trial, are re-coded as final afterwards (intra leaves in
    coding order).
  - Chroma is always final.

| check | result |
|---|---|
| J_real TRAIN, 18 clips | BETTER: quality −2.4% full / −2.0% low |
| metrics | PSNR-YUV −2.1%, NEG −5.1%, VMAF v1 −4.2%, MS-SSIM 0.0% |
| clips | 3/18 worse, worst `bodycam_bc1` +2.7% |
| worst-1% PSNR-Y | +1.9 (guard +2) |
| flicker | +0.02 dB (guard +0.05) |
| periodic-key pulse | +0.02 dB |
| guards tripped | none |

- **CPU:**

  | where | P frames | key frames |
  |---|---|---|
  | host callgrind (QP36) | +15.6% (114.1 → 131.9 M) | +52% |
  | Jetson (crowd, 150 frames, one key) | +23.2% overall | |

  J ≈ −0.1 at k = 0.1 with 2:1 weighting: a marginal quality arm. It also
  widens the Default/Fast CPU separation.
- **Long GOP** (one key frame, equal rate; YUV per third; Annex B mean
  rate only):

  | clip | 1st third | 2nd third | last third |
  |---|---|---|---|
  | airport 600 kbps | +0.04 dB | +0.07 dB | +0.03 dB |
  | homes390 300 kbps | +0.11 dB | +0.26 dB | +0.27 dB |
  | chirla 150 kbps | +0.33 dB | −0.16 dB | −0.16 dB |

  Chirla's key frame gains and its later P frames lose a little.
- **Conformance:**
  - `nanocodec_conformance.sh` passes with the new default;
  - the HEVC/VP9 syntax stress test passes 128/128 with the trellis on
    everywhere (2 survivors, chroma on).
- **Byte-identical with the trellis off:** HEVC Default, HEVC `fast` and
  `hevc-better`.

### H.264 (first screen, 2026-11-09)

- **Model** (`nc-h264/src/residual_trellis.rs`). Exact CABAC pricing,
  tested to equal `BitCounter`'s price of `write_residual_block` /
  `write_luma_8x8_block`:
  - significance flags are priced at their position;
  - the last level's flags and `coded_block_flag` go in `eob_rate`;
  - levels in reverse order with state (Eq1 capped at 3, Gt1 capped at 4),
    which merges exactly.
- **Hook** (`macroblock::trellis_inter_luma`, called from
  `trellis_inter_residual`). It runs on inter macroblocks' coded luma
  (4x4 and 8x8), after quantisation and the JM elimination and before
  `residual_rd`'s pruning.
  - Coefficients are re-derived from the luma residual.
  - `coded_block_flag` contexts come from the neighbours (left/above MB
    via the `condTermFlag` rule) and the blocks decided so far.
  - It is skipped past the λ-headroom cap.
  - DC blocks, chroma and `Intra_4x4` keep the plain quantiser.
  - Distortion is `(v − l)² · Qstep²`, with `v = |c| · MF / 2^qbits` from
    nc-dsp `H264Quantizer::forward_scale_*` / `step`.
- **Results** (λ×1, one survivor), J_real staged:

  | stage | quality (full / low) | J_real | decision |
  |---|---|---|---|
  | proxy-4 | −2.7% / −2.1% (every clip and metric better) | | |
  | proxy-6 | −2.2% / −1.2% | | |
  | TRAIN | −2.2% / −1.6% | +0.2 (host CPU) | WORSE |

  - CPU: +21% P-frame host instructions (66.7 → 80.9 M at QP32), +21.2%
    Jetson (crowd QP32: 15.61 → 18.92 ms/frame).
  - Fixed-QP crowd: −2.4% at λ×1. λ×0.6 adds bits: the inter rounding of
    1/6 leaves many coefficients whose nearest level is above the plain one.
  - It needs about a third less trellis CPU to pass (H.264's base is cheap,
    so the per-block search cost weighs more).

### VP9 (first screen, 2026-11-09)

- **Forward search.** VP9 tokens take their context from earlier scan
  positions and code `more_coefs` only after a nonzero token, so the model
  runs on `ForwardTrellis` (nc-encoder), the same dynamic program in scan
  order.
- **State and test.** The state is the energy classes of the last 128 scan
  positions (neighbours reach back ≤ 87) plus the `more_coefs` flag.
  Summed rates equal `coeff::cost`.
- **Hook.** `code_residuals` after `trim_levels`, coded blocks only.
- **Results** (λ×1, 2 survivors, luma, P frames):

  | stage | quality (full / low) | J_real (host CPU) | decision |
  |---|---|---|---|
  | proxy-4 | −1.5% / −1.0% | | ambiguous |
  | proxy-6 | −1.5% / −1.3% | +0.3 | ambiguous |

  - CPU: P frames +16.7% host (151.8 → 177.2 M, q180), +25.6% Jetson.
  - With 2:1 weighting J ≈ +0.9, so it is not adopted. TRAIN was stopped.
  - It needs a cheaper search (the trellis runs inside the transform-size
    trials) or more gain before VP9 Default can use it.

Evidence for the adopted AV1 setting, all against the same binary with the
trellis off:

| check | quality | other numbers | J_real (k = 0.1) | decision |
|---|---|---|---|---|
| J_real TRAIN, 18 clips, staged | −2.2% full / −2.2% low | PSNR-YUV −2.4%, NEG −2.2%, MS-SSIM −2.1%, VMAF v1 −2.5%; every class better; worst clip bodycam_bc1 +1.3%; no guard | −0.7 | BETTER |
| J_real VAL, 11 clips, full gate | −2.4% / −2.6% | worse: static_london_bus +3.3%, static_otw_homes390 +1.1% (static class +0.2%); no guard | −1.0 | BETTER |

- **VAL by class:** bodycam −3.4%, crowd −1.7%, lowlight −2.8%,
  pan −4.3%.
- **The VAL periodic-key pass was still running at handoff.** Key frames
  are not trellised, so the key pulse cannot get worse:
  `screen-cache/history-real.jsonl` will have it.
- **CPU, x86:** +15.0% host callgrind instructions per P frame
  (tune.COST_CLIPS, q180, 117.4 → 135.0 M). Key frames are unchanged.
- **CPU, Jetson:** +20.2% (`work/simd2/ab.py`, crowd_mot17_09 720p,
  150 frames, q180, core 3, under `jetson-timed.sh`: 26.80 → 32.21 ms per
  frame).
- **Weighted CPU:** 2:1 Jetson:host gives +18.5%, so J ≈ −0.35 on TRAIN
  and −0.55 on VAL at k = 0.1. The screens were given dCPU 15% (as
  `--dcpu` 2.5 under the hardcoded `K_CPU` = 0.6).
- **Long GOP** (one key frame, CBR, equal rate, YUV PSNR vs off per third):

  | clip | 1st third | 2nd third | last third | P-frame slope |
  |---|---|---|---|---|
  | long_bodycam_airport_seg2, 600 kbps, 811 f | +0.09 dB | +0.07 dB | +0.02 dB | unchanged |
  | long_static_chirla_s024c2, 150 kbps, 1800 f | −0.01 dB | +0.05 dB | +0.07 dB | unchanged |
  | static_otw_homes390, 300 kbps, 300 f | −0.04 dB | −0.05 dB | −0.06 dB | unchanged |

- **Conformance:**
  - `tools/ci/nanocodec_conformance.sh` passes with the new default;
  - the AV1 syntax stress test passes 96/96 with the trellis on every
    frame;
  - with the trellis off, all five codecs encode byte-identically to the
    base at variance-integration 4dabd955.
- **The AV1 Default CPU baseline moved** (+15% host / +20% Jetson P
  frames). The AV2 agent (whose bar is a ratio to our AV1) asked that the
  coordinator know.

## Earlier measurements (the path to the adopted setting)


Default AV1 (trellis on, key frames off, chroma 0.25, λ×1), the real-use
J_real screen against the same binary with the trellis off.

- **CPU.** Host callgrind, tune.COST_CLIPS, q180, per P frame (key frame
  unchanged at 933.8 M):

  | states | M instructions | vs off |
  |---|---|---|
  | off | 117.4 | — |
  | 1 | 135.0 | +15% |
  | 2 | 142.9 | +21.7% |
  | 4 | 154.1 | +31% |

  Chroma trellis is 2.3 M of it.
- **The screen hardcodes `K_CPU` = 0.6** (`jreal.K_CPU`). The Default rule
  is k = 0.1, so `--dcpu` was passed as dCPU / 6 (21.7 → 3.62).
- **Results, states 2:**

  | stage | quality (Q_full / Q_low) | J at k=0.1 | guards | decision |
  |---|---|---|---|---|
  | proxy-4 | −3.0 / −1.8 | −0.2 | none | ambiguous |
  | proxy-6 | −3.4 / −3.1 | −1.1 | none | ambiguous |
  | TRAIN (18 clips) | −2.0 / −1.7 | +0.3 | none | WORSE |

  On TRAIN, PSNR −2.4%, NEG −1.1%, MS-SSIM −2.4%, VMAF v1 −0.9%.
  - The loser is bodycam: NEG +5.4%, bodycam_bc1 NEG +9.4% and worst-1%
    NEG +11.4%.
  - static_otw_homes432 PSNR +4.8% and texture_tunnelflag VMAF +8.6% also
    lost.
  - The gains are on lowlight (−3.8%), pan (−3.5%) and crowd (−2.7%).

  The first screen, with key frames on, tripped the static quality_low
  guard (+5.0%): the trellis on key frames lowers the reference every
  P frame predicts from. Key frames stay off.
- **Long GOP** (one key frame, CBR, our CLI with the recon piped, per
  third):

  | clip | third | λ×1, Y PSNR vs off | λ×0.6, Y PSNR vs off |
  |---|---|---|---|
  | `long_bodycam_airport_seg2`, 600 kbps, 811 f | 1 | −0.07 dB | +0.07 dB |
  | | 2 | −0.11 dB | +0.04 dB |
  | | 3 | −0.15 dB | +0.04 dB |
  | `long_static_chirla_s024c2`, 150 kbps, 1800 f | 1 | +0.03 dB | not run |
  | | 2 | +0.11 dB | not run |
  | | 3 | +0.23 dB | not run |

  At λ×1 airport YUV is −0.08 dB by the last third, at equal rate. At λ×0.6
  the airport YUV gain is +0.05..+0.10 dB. The full λ drops small P-frame
  coefficients that later frames would have predicted from: a mild
  long-GOP drift on moving content. λ×0.6 avoids it.
- **HEVC on crowd** (30 frames, fixed QP, Y-dominant estimate):
  - quality: −1.8% with key frames off, −2.5% with them on;
  - CPU: P frames +31.6%, key frames +124% (the trellis runs inside the RD
    trials).
  - It does not pay at k = 0.1 until it runs on the winner only.

### H.264 levers (h264-default-q, 2026-11-10)

`quant.trellis_chroma` now trellises H.264 chroma AC (`macroblock::trellis_chroma_ac`,
λ x chroma scale x squared step ratio as VP9; H.264 pins it to 0), and
`h264.trellis_i16x16` / `h264.trellis_i4x4` trellis intra macroblocks (Intra_4x4 per
block before its reconstruction, `intra4x4::Intra4x4Rdo`). J_real proxy-6 at k 0.1:
chroma x0.25 / x1 +0.04 / -0.00%, Intra_4x4 -0.04%, I_16x16 (TRAIN) +0.19% (key frames
trellised lose on static and lowlight): none adopted. The Default's trellis λ is now
x1.3 (x0.8 +0.16%, x1.3 -0.27%, x1.6 +0.24%; states 2: 0 for +7.8% CPU).

## Next steps

1. AV1: λ and states are tunable params. A joint search could find a
   better point, e.g. λ×0.6 with 2 states (about +7% more CPU). Static
   clips are the weak class: london_bus and homes390 got worse.
2. AV1 CPU: most of the cost is per position and per survivor:
   - the zero-only positions of large transforms;
   - the context derivation.

   A per-block table of zero costs by `coeff_base` context, or a cheaper
   state layout, would help. Every speed change must stay byte-identical,
   checked with `cmp` on streams.
3. All five Default trellises are adopted (AV1, HEVC, VP9, H.264, AV2),
   and HEVC and H.264 are marginal at k 0.1. More gain more likely comes from:
   - λ/state tuning per codec (a joint search);
   - H.264 chroma and Intra_4x4 (not trellised yet).

   Further byte-identical speed is small, because the remaining overhead
   is mostly the encoder coding different levels.
4. H.264 CABAC model (above). The H.264 agent's notes (handoff 6de7eced):
   - **Coded MB.** It is quantised in `macroblock::transform_macroblock`,
     with no separate RD-trial quantisations. Sites:
     - `h264_forward_quantize_mb`: inter 8x8, with per-8x8 nonzero counts;
     - `h264_quantize_4x4`: inter 4x4;
     - Intra16x16 DC/AC;
     - `transform_chroma`: chroma DC/AC.
   - **Intra_4x4.** It quantises per block in `intra4x4.rs` while
     reconstructing, so the trellis must run per block, before that
     block's reconstruction.
   - **Order.** Put the trellis before the JM elimination
     (`eliminate_sparse_*`), or replace the elimination with it and screen
     both. `residual_rd::prunable_quadrants` follows.
   - **cbf.** The ctxInc comes from `syntax::write_residual`'s `cond_term`.
   - **Scope.** CABAC only: there is no CAVLC path in our encoder.
   - **Tools to reuse.** `cabac::BitCounter` / `BinCosts` (1/256 bit) price
     bins on the live contexts.
   - **Distortion.** It needs the integer transform's per-position norms
     (scale from nc-dsp `H264Quantizer`).
5. AV2: the long static chirla run loses ~0.1 dB; try λ by content or
   quantiser. Its trials still trim (`coeff_trim`) for their RD decisions;
   trimming the trials less might let the final trellis keep more.

## Adoption evidence per codec (moved from `DEFAULT_PARAMS`, 2026-11-15)

The trellis is on, with one survivor and chroma left to the plain
quantiser, through the engine defaults (`quant.trellis` 1,
`quant.trellis_states` 1, `quant.trellis_chroma` 0) since the
shared-vs-specific audit (`docs/analysis/shared-vs-specific-audit-2026-11-15.md`).
The per-codec adoption measurements that sat beside the codecs' own copies:

- **H.264:** Trellis quantisation of inter macroblocks' luma (`quant.*`, on and one survivor by the engine defaults; docs/handoff/trellis.md): J_real staged TRAIN (18 clips) at k 0.1 BETTER, quality -2.0% (full -2.3%, low -1.7%), 0/18 clips worse, every class better (lowlight -3.5%, static -3.0%, pan -2.9%, crowd -2.8%, texture -1.1%, bodycam -0.7%), NEG -3.4%, VMAF v1 -2.5%, no guard; periodic-key pulse -0.01 dB. CPU: P frames +18.9% host (66.7 -> 79.3 M, QP32), Jetson +17.7% (crowd QP32): J -0.2 with 2:1 weighting, a marginal arm. Single-key long GOPs, YUV per third: airport 600 kbps +0.04/+0.02/+0.04 dB, homes390 300 kbps +0.02/-0.05/0.00, chirla 150 kbps -0.24/-0.25/-0.08 at 2.7% less rate (CBR undershoot). Chroma AC keeps the plain quantiser.
- **HEVC:** Trellis quantisation of the coded blocks (`quant.*`, on, key frames included and one survivor by the engine defaults; docs/handoff/trellis.md), luma only: J_real staged TRAIN (18 clips) BETTER, quality -2.4% full / -2.0% low (PSNR-YUV -2.1%, NEG -5.1%, VMAF v1 -4.2%, MS-SSIM 0.0%), 3/18 clips worse (bodycam_bc1 +2.7%), worst-1% PSNR-Y +1.9 (guard +2), no guard; periodic-key pulse +0.02 dB. CPU: P frames +15.6% host (crowd09 / bc1 QP36), key frames +52%; Jetson +23.2% (crowd 150 frames, one key); J ~ -0.1 at k 0.1 (2:1 weighted). Single-key long GOPs at equal rate (YUV per third): airport 600 kbps +0.04/+0.07/+0.03 dB, homes390 300 kbps +0.11/+0.26/+0.27, chirla 150 kbps +0.33/-0.16/-0.16. HEVC Fast keeps it off.
- **VVC:** Trellis quantisation of the coded luma blocks (`trellis.rs`; on by the engine default `quant.trellis`, HEVC Default's arm), at half its λ on key pictures: the full λ saved 5-15% of a key's bits at 0.2-0.4 dB less luma that rate control left unspent, so the copies after each key were the clip's worst frames (VAL worst-1% Y +2.6, a guard); no key trellis lost static (static_cam22 +6% J low at proxy-4). Staged J_real (k 0.1, dCPU +12.5%: host tune cost +23.0%, Jetson user time +7.2% at CBR 300, weighted 1:2): proxy-6 BETTER, J_real -3.0% (full -4.3%, low -4.3%; NEG -5.2%, worst-1% Y -0.9%), 0/6 clips worse. VAL (11 clips): BETTER, J_real -2.4% (full -3.7%, low -3.6%; NEG -5.0%, static -6.4%, worst-1% Y -1.1%), no guard. Long GOP: no drift (chirla +0.3..+0.55 dB). docs/handoff/vvc.md.
- **AV1, AV2:** inherited chroma trellis 0.25 until the 2026-11-15 unification to 0 (pool screens in the audit doc).
