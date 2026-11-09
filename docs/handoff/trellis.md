# Trellis quantisation (RDOQ)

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
  `quant.trellis_chroma` 0.25. `av1-fast` pins `quant.trellis` = 0, so its
  streams are byte-identical to before.
- **HEVC model** landed (c6c94052) and is off by default.
- **H.264 model** is not written. This agent owns it now (see the H.264
  notes below).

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
3. HEVC: a winner-only flag from the RD trial callers, then screen.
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
5. Offer the trait to the VP9 and AV2 agents.
   - VP9 must use its real token contexts: its greedy level RDO with static
     costs was rejected.
   - AV2 has a static-model trim (`coeff_trim.rs`), which this would
     replace.
