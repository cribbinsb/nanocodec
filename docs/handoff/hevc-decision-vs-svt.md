# HEVC Fast decision pipeline vs SVT M12 RTC on skip-dominated low-light frames

Design note, 2026-11-08. Analysis only, no code. Question from the
coordinator: what structural change would bring `lowlight_city_night` from
1.30× SVT M12 RTC native CPU to ≤ 1.0×, and at what BD-rate cost?

## What we do per P frame (city, Q42, HEVC Fast, head bf9d72f)

Host callgrind, (31 − 1 frames)/30, P frame ≈ 40.8M instructions
(SVT M12 RTC averages ~28M per frame including its key frame;
`work/hevc-speed/cg-svt-city.log`).

| Stage | Per P frame | Notes |
|---|---|---|
| Planner (`plan_node`) | ~2.5M | Source-variance partition; static nodes kept whole |
| Inter decisions (`choose_inter_mode`) | ~700 CUs, ~3.0K `measure` calls, 7.4M | Prediction-only cost (variance + λ·bits), sub-pel refinement of the winner |
| Residual (`code_residual`) | ~6.8K TU-plane calls, 14M | One per TU per plane of every non-early-merged CU |
| …of which rejected by the SAD bound | ~5.3K | `residual_sad` + bound only |
| …transformed (row pass) | ~1.5K | the column bound then drops most |
| …quantised | ~1.05K | |
| …coded | ~0.5K (≈7.5% of P area) | 80% of P area ends as skip |
| Filters | ~7M | deblock 2.6, SAO decide 3.4 |
| Analysis | ~6M | pre-analysis 2.3, motion 1.6 |
| Syntax | ~5.5M | |

The Jetson samples split the same way: residual 24%, decision 18% (11.5%
in the NEON sub-pel variance kernel), analysis 12%, filters 11%,
planner 9%.

## How SVT M12 RTC handles the same frames

Verified against the pinned anchor source: SVT-AV1 v4.3.0, commit
`e3d63405f9ba8219913a7276c2c47d10e5d022fe` (`tools/anchors/versions.env`).
File references are under `Source/Lib/Codec/`. The settings below are the
`--rtc` path at M12 for an inter (non-I) picture.

1. **Partition from PD0 only, no PD1 depth refinement.**
   - `set_pic_pd0_lvl_rtc` (`enc_mode_config.c`) sets `pic_pd0_lvl` to 7 for
     M10+ inter pictures: the lightest PD0.
   - `svt_aom_sig_deriv_mode_decision_config_rtc` sets
     `pic_block_based_depth_refinement_level = 10`.
   - In `set_block_based_depth_refinement_controls`, level 10 is
     `PD0_DEPTH_PRED_PART_ONLY`, so `svt_aom_sig_deriv_enc_dec_common` sets
     `pred_depth_only`. PD1 evaluates only the partition PD0 predicted.
   - `pic_depth_removal_level` is 6 or 7, which removes small depths on
     low-variance pictures.
2. **TX skipped in the prediction domain (light PD1).**
   - M12 inter pictures run light PD1. `pic_lpd1_lvl` is 5 on low-variance
     pictures, else 8 (levels `LPD1_LVL_3`..`LPD1_LVL_6`, escalated per SB by
     the `use_lpd1_detector` cost and non-zero-coefficient thresholds in
     `set_lpd1_ctrls`).
   - At those levels `set_lpd1_tx_skip_decision_ctrls` uses level 3, or 4
     when the reference SBs were skip and ME distortion is low:
     `skip_tx_score_th` 70/50, `dist_energy_th` 30.
   - `lpd1_should_perform_tx` (`product_coding_loop.c`) then decides from
     prediction distortion/energy whether the inter candidate gets a
     transform at all.
   - For the same "skip-like" SBs, `me_subpel_level` drops to 0 (no MD
     sub-pel), and `lpd1_blk_skip_luma_rd_pct = 90`.
   - This is the structural difference from us: SVT decides "no residual"
     before transforming. We prove it per TU after building the residual.
3. **One TX size and one TX type, no NSQ.**
   - `txs_level = 0` for inter pictures at M10+ gives `TX_MODE_LARGEST`: no
     TX-size search.
   - `txt_level = 0` at M12: no TX-type search.
   - `nsq_geom_level = svt_aom_get_nsq_geom_level_rtc()`, i.e. 3.
   - `pic_disallow_4x4` comes from `svt_aom_get_disallow_4x4_rtc`.
4. **Chroma only when luma is coded.**
   - `set_lpd1_tx_ctrls` level 4 or 6 (light PD1 at these levels) sets
     `zero_y_coeff_exit = 1`: skip the cost calculation and the chroma
     TX/compensation when luma has zero coefficients.
   - It also sets `use_uv_shortcuts_on_y_coeffs = 1`. The chroma detector
     (`chroma_detector_level` 3) is turned off at level 6 for the easiest SBs.
5. **No separate encode pass.** `svt_aom_get_bypass_encdec_rtc` returns 1
   for 8-bit M3+: MD's reconstruction and coefficients are the final ones.
   Our design already works this way (one decision, then one encode).

Net effect: on a frame that is ~80% skip, SVT transforms roughly the
~7.5% coded area once (≈0.5K transform-plane units at our TU sizes) plus
cheap prediction-domain checks for the rest. We run `residual_sad` on every
TU-plane of every CU (6.8K) and row-transform ~1.5K of them.

## Where our extra work is

- **The residual stage is the final encode, not a search.** We already
  code one candidate per CU. The overhead is the per-TU, per-plane zero
  proof on CUs that end as skip (~5.3K bound checks plus ~1.0K transforms
  of blocks that quantise to zero).
- **Exact proofs are exhausted.** The L1 bound, the column bound after
  the row pass, a CU-level SAD bound (<1% pass) and an L2 bound (this
  round; costs more than it saves) all leave about the same work. Removing
  it needs a *decision*, as SVT makes: skip decided in the prediction
  domain, against λ.
- **Decision measurement** (3.0K `measure` calls, sub-pel refinement) is
  spent on CUs that then end as skip with the merge vector.

## Result: skip-first built and rejected (2026-11-08)

The proposal below was built with Mark's requested analysis inputs:
- the pre-analysis static run length (new `BlockStats::static_run`);
- the noise σ and the frame compensable share;
- per-plane SSE limits and a texture guard.

It was built as an engine `try_skip_first` hook with `skip_first.*` params.
It fails J at every setting (6 TRAIN clips, 150f, vs hevc-fast):

| Setting | city / crowd instructions | BD PSNR / VMAF v1 |
|---|---|---|
| static 0.12λ+(2σ)², non-static 0.06λ, texture 0.5 | −5.8% / +2.6% | +6.4% / +4.9% |
| static 0.12λ, non-static 0.1λ | −18.5% / −6.1% | +15.4% / +12.4% |
| static 0.25λ, non-static 0.2λ, texture 0.5 | −22.8% / −5.1% | +31.6% / +32.0% |

**The estimate below (−35%) was wrong.**
- Static CUs are already cheap. Accepting about 65% of CUs as static skip
  saves almost nothing, because the planner and early merge already make
  them cheap.
- City's cost sits in the non-static 20–30% of the area. Skipping those CUs
  with merge[0] gives up motion search and residual, which costs up to 1 dB.
- Every failed test also adds 2–3M per frame (prediction plus variances).

The patch is kept at `work/hevc-struct/skip-first.patch` (byte-identical
with defaults). The next lever is per-CU cost on non-static CUs, not skip
area. Two leads, not started:

1. **Profile the non-static CUs on their own.** Split the city profile by
   CUs that are not static in pre-analysis and count per-CU work:
   candidates measured, sub-pel steps, TU-plane transforms and
   quantisations. Compare with SVT's per-SB budget at M12 (light PD1
   candidate counts from `set_cand_reduction_ctrls`, `nic_level`, no MD
   sub-pel for skip-like SBs). This finds where a coded CU costs us more
   than SVT. It is cheap: one profiling build and two callgrind runs.
2. **SVT's transform-skip scoring on coded candidates.** Port the idea of
   `lpd1_should_perform_tx` (prediction distortion/energy score against
   `skip_tx_score_th`), plus `zero_y_coeff_exit` (no chroma transform when
   luma has no coefficients), as a TU-level decision for CUs that are
   coded anyway. It targets the ~1.5K transformed and ~1.05K quantised TU
   planes per frame that mostly end all-zero. It is lossy, so it needs a
   staged screen judged by J. Its reach is limited to the residual stage
   (~14M of 41M on city).

City's remaining gap (1.30× SVT natively) most likely needs both (1) and
(2). Stopped here on 2026-11-08 at the coordinator's request.

## Proposal: skip-first CU decision (prediction-domain, λ-gated; SVT's `lpd1_should_perform_tx` + `zero_y_coeff_exit` analogue)

For each inter CU, before mode decision:

1. Take merge candidate 0 (what a skip CU uses) and its luma and chroma
   prediction SSE. The luma SSE is already cached by the decision for
   full-pel vectors (`prefer_cached_inter`); chroma is one extra variance
   call per plane.
2. Code the CU as skip when every plane's SSE per sample is below
   `k·λ_plane`, using the same RD argument as SVT's stage-0 skip
   (rate of skip ≈ 1 bin vs the cheapest coded alternative). Do it with
   *no* `measure`/sub-pel search and *no* TU loop.
3. Otherwise run the normal path unchanged.

This is `hevc.early_merge_lambdas`, generalised:

- run before mode decision rather than after it;
- not limited to integer merge vectors equal to the decision winner;
- with a per-plane chroma gate in place of the confidence check.

Today's early merge only fires when the decision already picked the merge
vector, so it saves the TU loop but not the decision.

### Expected effect on city

The figures below assume about 75% of P-area CUs take the new path (80%
end skip today):

| Removed work | Per P frame |
|---|---|
| Decision (≈75% of 7.4M) | ≈5.5M |
| TU loop (~5.0K of 6.8K calls; ≈75% of the 14M stage, minus the 0.5K coded TUs that stay) | ≈9M |

That is about −14M of 40.8M, ≈ −35% host instructions on city. **Wrong; see
the result above.** Static CUs were already cheap, and the cost is in the
non-static CUs.

### Expected BD cost

Measured anchors for the trade-off:

| Change | PSNR / VMAF v1 BD | CPU |
|---|---|---|
| `early_merge_lambdas` 0.03 (Fast default) | +1.5% / +1.2% | −1.5% city / −5.8% crowd |
| `early_merge_lambdas` 0.06 | +2.55% / +1.43% | — |

A pre-decision skip at the same λ multiple costs more in principle: it can
also skip CUs whose best vector is not the merge vector. But it removes far
more work, because it also replaces the decision.

Estimate: +1.5–3% BD at the threshold that delivers the CPU above. Under
J = dBD + 0.6·dCPU: +2.5 − 0.6·35 ≈ −18, a clear pass if the CPU estimate
holds even halfway.

The risk is static-class quality (the SAO-off screen lost 4.5% on static),
so the chroma gate and a static-class guard in the screen are essential.

### Cost to build and test

- **Code:** about one day. The HEVC backend gains a pre-decision hook. The
  engine already has one: `try_static_skip`, called for pre-analysis-static
  blocks. Widening its trigger to all inter CUs, or adding a sibling hook,
  is a small engine change, so coordinate with the engine owner.
- **Measurement:** one staged screen at λ multiples {0.02, 0.04, 0.08};
  callgrind on city/crowd; Jetson paired timing on the three native15
  clips.

## Smaller items checked this round (no gain)

- **Exact L2 zero proof for 16/32 TUs:** +9% city instructions;
  reverted (not kept).
- **SAO off on all-skip CTBs:** BD +2.5/+2.7%, J > 0; rejected
  (`work/hevc-struct/sao-skip-ctb.patch`).
- **SAO apply double buffer:** +2.5% instructions. Most CTBs are SAO-off,
  so the per-CTB row copies cost more than the staged whole-row copy;
  rejected (`work/hevc-struct/sao-double-buffer.patch`).
- **Static merge-skip with the exact TU bound:** almost never accepted;
  +0.7% instructions (`work/hevc-struct/hevc-static-skip.patch`).
- **One-frame input buffer:** no native change. The `read()` share in
  gdb samples was a signal artefact.
