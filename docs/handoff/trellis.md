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

## Measurements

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

1. AV1: screen λ×0.6 (states 2, key off) on TRAIN, then VAL and the long
   GOP. Adopt it into Default if J_real(k = 0.1) < 0 with no guard.
2. AV1 CPU: most of the cost is per position and per survivor:
   - the zero-only positions of large transforms;
   - the context derivation.

   A per-block table of zero costs by `coeff_base` context, or a cheaper
   state layout, would help. Every speed change must stay byte-identical,
   checked with `cmp` on streams.
3. HEVC: a winner-only flag from the RD trial callers, then screen.
4. H.264 CABAC model (above), with the H.264 agent.
5. Offer the trait to the VP9 and AV2 agents.
   - VP9 must use its real token contexts: its greedy level RDO with static
     costs was rejected.
   - AV2 has a static-model trim (`coeff_trim.rs`), which this would
     replace.
