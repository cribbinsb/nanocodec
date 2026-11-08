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

From reading SVT-AV1's M12 `--rtc` settings. These need re-checking
against the pinned SVT source before any build.

1. **Partition by PD0 only.** At M12 the very-light PD0 (VLPD0) picks the
   partition from ME/variance statistics. Depth refinement around the PD0
   decision is off or ±0 at M12, so there is no per-depth residual work.
2. **Skip/merge first, in the prediction domain.** MD stage 0 ranks
   candidates (NEAREST/NEAR/GLOBALMV first) by SAD/SATD-like cost plus
   rate. On static, low-residual blocks the
   `skip`/`bypass_encdec`-style shortcuts end the CU without any transform.
   That is the analogue of our `early_merge_lambdas`, but on by default and
   tuned against RD cost.
3. **One transform per CU, no TX search.** TX size search, TX type search
   and NSQ shapes are off at M12. Only the single final candidate gets a
   transform, at one size.
4. **Chroma follows luma.** The chroma residual is evaluated only for
   CUs that are coded.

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

## Proposal: skip-first CU decision (prediction-domain, λ-gated)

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

That is about −14M of 40.8M, ≈ −35% host instructions on city. Native CPU
should then land at ≈ 0.85–0.95× SVT, ignoring second-order effects
(deblocking and SAO are unchanged).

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
