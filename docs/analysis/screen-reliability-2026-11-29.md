# Screen reliability: how many clips a verdict needs (2026-11-29)

Owner question: the replay's acceptance screen (`nceval.quick`: 12 dev clips, timed) and the
fast front (10 history clips) can disagree. If two small samples disagree, both mostly measure
sample noise, and accepting on either is overfitting. How reliable are these measurements,
and how big must they be for their verdicts to generalise?

All figures come from stored data. No encodes were run and no AWS was used. A figure gives
its source. Anything not measured is marked **unknown**.

Scratch scripts: `~/nanocodec-data/scratch/screen-reliability/` (scratch, not kept).

**The score.** Every figure below uses the screens' score, dJ + k·dCPU in J-percent at the
rung's front slope k. It is computed per clip:

- on the dev screen, from the `per_clip` tables of `bench/devscreen/results/*.json`;
- on the history, with `tools/bench/fastfront.py`'s `clip_pairs` (every window).

A **typical change** is a stream-changing arm. Its per-clip **σ** is the standard deviation of
the score over the clips. **SE** is σ/√N.

## 1. Summary

1. **On 12 clips, a typical change cannot be told from noise.**
   - **Spread:** the per-clip σ of a stream-changing dev-screen arm has a median of 1.0, and
     it grows with the effect. The median ratio σ/|effect| is 2.5, on the dev screen and on
     the history alike.
   - **Clips needed:** to call a typical change's own effect with 90 % power and 5 % false
     accepts takes about **55 clips** (median). Only 9 % of arms are callable at 12 clips.
   - **The current rule** (score < 0 on both chips) accepts **50 % of null changes**.
2. **Required N, at 90 % power and 5 % one-sided false accept.** σ is the measured spread
   for changes of that size.
   - a 0.2-point effect: about **77 clips**;
   - a 0.3-point effect: about **69 clips**;
   - a 0.5-point effect: about **49 clips**.

   **Stratifying by class does not help.** Within-class variance is 99 % of the total on the
   history and about 100 % on the dev screen. The class mix buys coverage, not precision.
3. **Split-half reliability is low.**
   - **Dev screen** (6 against 6 clips, stratified): the two halves give the same verdict on
     **70 %** of arms. For arms under 0.2 points this falls to **48 %**, a coin toss. At
     0.5 to 1 points it is 90 %.
   - **History** (15 against 15 clips): the sign agrees on **78 %** of (preset, day pair,
     chip) cases. The fast front's ±0.5 call agrees on **66 %**.
4. **Dev screen against fast front: noise plus selection optimism, not a content-class gap.**
   - **The data:** 44 comparisons, the end-of-chain dev checks against the fast front of
     830cb7ee5, vs 11-25 and 0.9.0.
   - **Signs:** they agree on 80 %; noise alone predicts 83 %.
   - **Spread:** the differences scatter no more than their standard errors predict (SD of
     z = 0.84 to 0.87).
   - **Offset:** the dev screen is more favourable on average, by **0.4 to 0.56 points**
     (on c8i: dev −1.59, fast front −1.03).
   - **Where the offset sits:** it is concentrated on the dev set's most volatile clips
     (meva_school, knife_drawn_04, chad, chirla, aboda). Classes do not line up between the
     two sets: crowd and static gain most on dev and least on the fast front.
   - **What this matches:** winner's curse on the clips the chains were selected on.
     Shrinkage estimates that about 46 % of the 82 accepted steps' summed claimed gain is
     selection optimism. That estimate depends on its normal prior.
5. **Recommendation.**
   - **Acceptance screen:**
     - **Size:** 64 dev-pool clips, one per source family, the pool's class mix including
       pan. The same long-window share (5 of 12, so about 26 of 64).
     - **Decision:** on the mean of both chips per clip. Accept only when mean + 1.645·SE
       < 0, with the arm's own paired SE.
     - **Two stages:** run 16 clips first, and stop unless that mean is below 0.
     - **Cost:** about **$0.25 to $0.45 per arm** for a null change and $0.37 to $0.66 for
       a winner (veryslow about 2.5 times that), against $0.07 to $0.13 today. Wall time on
       warm pools stays about 10 to 12 minutes; pool demand is about 4 to 5 times higher.
   - **Fast front:**
     - **Size:** all 30 fast-subset clips at the 150-frame window, plus its 2 long clips.
       About $0.9 per build, against $0.47 today.
     - **Calls:** by interval per codec, not by a fixed ±0.5 per preset. At 10 clips that
       call fires on about **59 % of presets that did not move**.
   - **Do not expect per-rung agreement between the two.** Even when both are correct, at
     today's sizes their signs agree only when the move exceeds about 0.4 points (dev) and
     1.3 to 1.5 points (fast front).
6. **Accepted changes below the detectable size.**
   - **Not significant on their own clips:** 56 of the replay's 82 accepted parameter steps
     fail a one-sided 5 % test with their own paired SE.
   - **Below the 12-clip detectable size** (0.72 points at σ 0.85): 60 of 82.
   - **`rate.startup_temporal_ref=0.18`** was accepted on 22 rungs. Its gain is one clip
     (knife_drawn_04, −5.2; the other 11 clips are near 0). Its per-clip pattern correlates
     at 0.96 across rungs, so the 22 rungs are one test (clip-unit t = −1.2), not 22.
   - **Solid on these clips:** `hevc.scaling_list`, `h264.scaling_list`, the first-key cap
     group, the AV1 key-frame tool group, HEVC subpel and the VP9 veryfast bundle
     (t ≤ −2.5).

## 2. Data used

**Dev screen.** `bench/devscreen/results/*.json`, 138 files.

- After de-duplication (codec, rung, commit, base, parameters; the latest re-judge kept), there
  are 430 arms. 416 have both chips; 846 chip-arms have all 12 per-clip rows.
- Verdicts: 199 IMPROVES, 217 DOES NOT, 14 NO VERDICT.
- The ledger's `devscreen` rows (525) carry only aggregates. They are copies of these files, so
  the files are used.

**History.** The stored fast-history days in `bench/bp4-fasthist-*`, read through the fast
front's cache.

- The days: 11-25 = 93af58229, 11-27 = 66b747e5b, 11-28 = 042fd9eb1 (0.9.0).
- Pairs with 11-25 have 24 clips (that day lacks 6); 11-27 against 11-28 has 30.
- Total: 3 day pairs × 35 presets × 2 chips = 210 cases.

**Fast front.** `bench/fastfront/runs/20261129-092247-042fd9eb1-830cb7ee5-{c8i,c8g}`.

- It has 830cb7ee5 and 0.9.0 re-coded on the pools, with the stored calibration factors
  (c8i 0.947, c8g 1.033).
- The main runs `08d43e377` and `eed4ca3f7` had no scores yet, so they are not used.

**End-of-chain dev checks.** The `chain-*-front-*` and `chain-h264-final-*` result files:
each chain head against a8bb2989e and against 0.9.0, at medium and fast.

- a8bb2989e differs from 93af58229 (11-25) only outside `crates/`: same encoder.
- Every chain head is an ancestor of 830cb7ee5, so the fast front measures a superset of the
  chains. Commits after the chain heads also differ between the two: a caveat on section 6.

**Costs** are from the dev runs' `encodes.jsonl` (CPU-s per arm and chip) at the pool prices
in `fastfront.py` (c8i $0.106/h, c8g $0.125/h, ×1.3 box overhead).

## 3. Clip-to-clip spread

### 3.1 Dev screen (12 clips, one change at a time)

Per-clip σ of the score, median over arms:

| group | chip-arms | σ median | σ IQR | σ of dJ | σ of k·dCPU | median \|score\| |
|---|---|---|---|---|---|---|
| all | 846 | 0.89 | 0.37–1.62 | 0.90 | 0.21 | 0.29 |
| stream-changing | 791 | 1.01 | 0.47–1.66 | 0.95 | 0.22 | 0.32 |
| identical streams | 55 | 0.06 | 0.03–0.12 | 0 | 0.06 | 0.02 |

**σ by codec:**

| AV1 | AV2 | H.264 | HEVC | VP9 | VVC |
|---|---|---|---|---|---|
| 0.73 | 0.78 | 1.09 | 1.35 | 0.65 | 1.09 |

**σ by rung family:**

| fast (veryfast, faster, fast) | medium | slow (slow, slower, veryslow) |
|---|---|---|
| 0.78 | 1.17 | 0.93 |

The extremes by codec and rung are H.264 medium 1.60, HEVC slow 1.38 and VP9 slow 0.53.

**The spread scales with the effect.**

| \|score\| | 0–0.2 | 0.2–0.5 | 0.5–1 | 1–3 |
|---|---|---|---|---|
| σ median | 0.41 | 0.85 | 1.55 | 2.12 |

**σ/|effect|.** For the 374 stream-changing arms with |score| ≥ 0.02 and both chips averaged
per clip, its median is **2.54** (IQR 1.68 to 3.99).

- By codec it runs from 2.05 (VVC) to 3.09 (AV2).
- By rung family it runs from 2.51 to 2.77.
- Excess kurtosis has a median of 0.6: mildly heavy tails, so a normal model is adequate.

**Timing is not the noise.**

- With identical streams, the paired timing gives a per-clip σ of 0.06 points.
- The two chips give the same sign on 94 % of arms (quality is shared).
- All of the spread is content: the change helps some clips and hurts others.

**A few clips carry most of the spread.** RMS deviation of each clip's score from the arm
median:

| class | clip | RMS deviation |
|---|---|---|
| crowd | meva_school_g336 | 2.67 |
| static | chad_4_109 | 1.92 |
| bodycam | knife_drawn_04 | 1.92 |
| static | chirla_s024c2 | 1.86 |
| drone | rounda c001 | 1.61 |
| drone | rounda c004 | 1.56 |
| crowd | aboda_video11 | 1.16 |
| texture | ducks | 0.87 |
| videocall | two clips | 0.75 and 0.68 |
| lowlight | bdd100 | 0.49 |
| bodycam | mot17_11 | 0.46 |

In a median arm, the single most deviant clip holds 27 % of the absolute deviation.

### 3.2 History (24 to 30 clips, day-to-day moves)

These are moves between days, not single changes: many commits at once.

| group | cases | σ median | σ IQR | median \|score\| |
|---|---|---|---|---|
| all | 210 | 2.88 | 1.94–3.57 | 0.82 |
| 11-25 → 11-27 | 70 | 2.91 | | 0.87 |
| 11-25 → 11-28 | 70 | 3.21 | | 1.03 |
| 11-27 → 11-28 | 70 | 1.65 | | 0.58 |

- **By codec:** σ runs from VVC 1.92 to H.264 3.33.
- **By rung family:** fast 3.20, medium 2.81, slow 2.62.
- **Small net moves still spread widely:** moves under 0.2 points have σ 2.0.
- **σ/|effect|:** median **2.54**, the same as the dev screen.

**Averaging rungs does not average the noise away.**

- The per-clip score averaged over a codec's rungs has σ 2.82, against 2.88 for one rung.
- Averaged over every codec it is still 1.87.
- So a clip's response is shared across rungs and codecs. Rungs are not independent samples.

**The fast front's CPU calibration adds noise the dev screen does not have.**

- **The test:** 0.9.0 re-timed on the pools against its stored history CPU, with identical
  streams, scaled by the calibration factor.
- **Per-clip k·dCPU σ:** 0.52 points on c8i and 1.02 on c8g, against 0.06 for paired
  dev-screen timing.
- **Mean offset:** +0.04 on c8i and −0.29 on c8g. That is a 0.3-point c8g bias on any
  fast-front call.

## 4. Required clip count

**The test.** One-sided, 5 % false accept at no effect, 90 % power at an improvement of δ:

  N = ((1.645 + 1.282) · σ / δ)²

**N by σ and δ:**

| σ | δ = 0.2 | δ = 0.3 | δ = 0.5 |
|---|---|---|---|
| 0.4 | 34 | 15 | 5 |
| 0.6 | 77 | 34 | 12 |
| 0.85 | 155 | 69 | 25 |
| 1.0 | 214 | 95 | 34 |
| 1.2 | 309 | 137 | 49 |
| 2.9 (history day moves) | 1800 | 800 | 288 |

**Which σ applies.** Since σ grows with the effect (section 3.1), the σ that applies to a
change of size δ is the measured spread at that size:

- 0.2 points: σ ≈ 0.6, so **N ≈ 77**;
- 0.3 points: σ ≈ 0.85, so **N ≈ 69**;
- 0.5 points: σ ≈ 1.2, so **N ≈ 49**.

**A change's own effect.** The same statement, per arm, is N = (2.926 · σ/|effect|)².

- The median arm needs **55 clips**.
- Share of arms callable at 12 clips: **9 %**; at 24: 25 %; at 48: 46 %.
- By size: arms under 0.2 points need 182 clips; 0.2 to 0.5 need 57; 0.5 to 1 need 48;
  above 1 need 16.

**Power of a fixed-N screen,** one-sided 5 % test, σ by size as above:

| N | δ = 0.2 | δ = 0.3 | δ = 0.5 |
|---|---|---|---|
| 12 | 0.31 | 0.34 | 0.42 |
| 24 | 0.50 | 0.53 | 0.65 |
| 48 | 0.75 | 0.79 | 0.89 |
| 64 | 0.85 | 0.88 | 0.95 |
| 80 | 0.91 | 0.93 | 0.98 |

**Today's rule has no false-accept control.**

- It accepts when the score is below 0 on both chips, at 12 clips. Null changes pass 50 % of
  the time; the chips agree 94 %, so requiring both barely lowers that.
- Harmful changes also pass:
  - +0.1 points (σ 0.41): 20 %;
  - +0.2 (σ 0.6): 12 %;
  - +0.3 (σ 0.85): 11 %.

**Stratification (clip classes).**

- **The test:** the ratio of within-class variance to total variance of the per-clip score,
  per case.
- **Result:** a median of 0.99 on the history (30 clips; 3 to 5 per class) and 1.06 on the
  dev screen (2 per class). Class explains essentially none of the clip-to-clip variance.
- **So stratified sampling gives no variance reduction here.** Keep classes in proportion for
  coverage of the content the benchmark weighs, and buy precision only with more clips.
- **A random split shows the same:** random 6/6 splits agree 68 %, against 70 % for
  stratified ones.

## 5. Split-half reliability

**Dev screen.**

- **Method:** all 16 class-stratified 6/6 splits of the 12 clips. Each class pair is split one
  clip per half, and texture and lowlight go to opposite halves. Each half gives the screen's
  verdict (score < 0 on both chips).
- **The halves agree on 70 % of arms.** By the full-set |score|:

  | full-set \|score\| | arms | agreement |
  |---|---|---|
  | < 0.2 | 165 | 0.48 |
  | 0.2–0.5 | 111 | 0.73 |
  | 0.5–1 | 85 | 0.90 |
  | ≥ 1 | 55 | 0.99 |

**History.**

- **Method:** 200 class-stratified 15/15 splits per case.
- **Sign:** the halves agree on **78 %**. By day pair: 11-25 → 11-27 69 %, 11-25 → 11-28
  75 %, 11-27 → 11-28 88 %.
- **The fast front's three-way ±0.5 call:** the halves agree on **66 %**. When both halves
  make a call, 9 % are opposite.
- **Two disjoint random samples, sign agreement:**

  | clips per sample | 6 | 10 | 12 | 15 |
  |---|---|---|---|---|
  | sign agreement | 0.71 | 0.75 | 0.76 | 0.82 |

**The fast-front subset's validation is in-sample.**

- **How it was chosen:** the subset (`eval/clipset/fast-front.json`) was picked by a search
  that minimises its error against the full history on the same three day pairs.
- **On those pairs it looks good:** the chosen 10 against the full set give RMSE 0.40, against
  0.74 for a random 10. Against the other clips: 0.64 and 87 % sign agreement, against 1.24
  and 77 % for a random 10.
- **On new builds it behaves like 10 random clips:** section 6 finds its errors scatter as its
  naive SE predicts. The 0.40 figure is not its accuracy on a new build.

## 6. Dev screen against fast front

**The comparisons.** For each codec, at medium and fast, against 11-25 and 0.9.0, on each
chip, the end-of-chain dev score is compared with the fast-front score of 830cb7ee5. Usable
comparisons:

- **44** in all (VVC fast vs 11-25 lacks c8i; VP9 medium vs 0.9.0, H.264 medium vs 11-25 and
  H.264 fast vs 0.9.0 lack c8g);
- 23 on c8i.

**Both screens are noisy.** The median SE is 0.66 for the dev screen and 0.81 for the fast
front. These cumulative moves are larger than single steps: the per-clip σ is 2.3 to 2.6.

| codec@rung | ref | dev c8i | ff c8i | dev c8g | ff c8g |
|---|---|---|---|---|---|
| hevc@medium | 11-25 | −3.83 | −4.08 | −3.46 | −3.64 |
| hevc@fast | 11-25 | −3.28 | −2.96 | −2.15 | −3.36 |
| hevc@medium | 0.9.0 | −0.44 | −0.25 | −0.23 | +0.18 |
| hevc@fast | 0.9.0 | −2.44 | −1.44 | −2.12 | −2.29 |
| vp9@medium | 11-25 | −1.59 | −0.32 | −2.15 | −1.34 |
| vp9@fast | 11-25 | −0.61 | −0.32 | −0.81 | −1.24 |
| vp9@medium | 0.9.0 | −1.48 | −0.01 | n/a | n/a |
| vp9@fast | 0.9.0 | −2.02 | −1.66 | −1.97 | −2.68 |
| vvc@medium | 11-25 | −1.21 | −1.14 | −1.05 | −1.17 |
| vvc@fast | 11-25 | n/a | n/a | −1.02 | −1.45 |
| vvc@medium | 0.9.0 | −1.23 | −1.92 | −1.12 | −1.99 |
| vvc@fast | 0.9.0 | −1.44 | −1.36 | −1.27 | −1.49 |
| av1@medium | 11-25 | −1.65 | +0.32 | −1.57 | +0.50 |
| av1@fast | 11-25 | −1.06 | +0.05 | −1.18 | −0.66 |
| av1@medium | 0.9.0 | +0.31 | +1.61 | +0.39 | +1.87 |
| av1@fast | 0.9.0 | −0.14 | +0.40 | −0.09 | −0.16 |
| av2@fast | 11-25 | −0.72 | +0.03 | −0.39 | +0.72 |
| av2@medium | 11-25 | −0.68 | +0.25 | −0.41 | +0.80 |
| av2@medium | 0.9.0 | −0.34 | −0.99 | −0.28 | −0.61 |
| av2@fast | 0.9.0 | −0.77 | −0.36 | −0.81 | −0.08 |
| h264@medium | 11-25 | −4.53 | −2.82 | n/a | n/a |
| h264@fast | 11-25 | −5.31 | −4.10 | −5.01 | −3.45 |
| h264@medium | 0.9.0 | −0.70 | −0.79 | −0.96 | −0.83 |
| h264@fast | 0.9.0 | −1.34 | −1.84 | n/a | n/a |

**Noise or systematic?**

- **The individual disagreements are noise.**
  - Sign agreement is 80 %; noise alone, with these SEs and effects, predicts 83 %.
  - z = (dev − ff)/√(SE²dev + SE²ff) has an SD of 0.87 over all 44 and 0.84 on c8i. No
    overdispersion: the screens disagree as much as their stated errors say, and no more.
  - The worst case is AV1 medium vs 11-25 (dev −1.65, ff +0.32, z −1.7 to −1.9). It is inside
    what 44 comparisons produce by chance.
- **The average is shifted toward the dev screen.**
  - The mean difference is −0.41 points (mean z −0.38). On c8i it is −0.56: dev −1.59
    against ff −1.03, so about a third of the dev-measured gain is missing on the fast front.
  - The comparisons share candidates and references, so the effective count is about half of
    23. The shift is about 2 standard errors: suggestive, not proven.
- **The shift sits in five dev clips.** Mean of (dev clip score − fast-front mean) over the
  c8i comparisons:

  | clip | deviation |
  |---|---|
  | meva_school (crowd) | −3.30 |
  | knife_drawn_04 (bodycam) | −2.02 |
  | chad (static) | −1.99 |
  | chirla (static) | −1.69 |
  | aboda (crowd) | −1.19 |
  | the other seven | −0.69 to +1.05 |

  These are the same clips that dominate the dev screen's spread in every arm (section 3.1).
  Without meva_school alone the gap falls from −0.56 to −0.31.
- **Not a class gap.** Classes do not line up between the sets. Mean deviation from the
  screen mean:

  | class | dev | fast front |
  |---|---|---|
  | crowd | −1.69 | +1.24 |
  | static | −1.28 | +0.96 |
  | bodycam | −0.07 | −1.73 |
  | videocall | +1.45 | −0.42 |
  | texture | +1.61 | −0.22 |

  If held-out crowd or static content really responded differently, both sets' clips of that
  class would move together. They move in opposite directions.
- **What the shift matches: selection optimism (winner's curse).**
  - Steps were accepted because their score on these 12 clips was below 0. The volatile clips
    have the most leverage on that score, so accepted steps are, on average, the ones that
    happened to suit those clips.
  - **A size estimate:** empirical-Bayes shrinkage of the 397 parameter arms.
    - Observed score variance is 0.377 and mean SE² is 0.145, so the true-effect SD is 0.48.
    - Shrunk this way, the 82 accepted steps' summed gain falls from −48.7 to −26.5: **46 %
      is expected optimism**.
    - Per rung, the largest expected optimism is HEVC medium (−1.85 of −4.39 claimed) and
      HEVC fast (−1.59 of −3.40).
    - This rests on a normal prior and over-shrinks large real effects. HEVC is where the dev
      screen and the fast front agree best, so treat 46 % as an upper-end estimate.
- **Caveats.**
  - The fast front measured 830cb7ee5, which holds later main commits besides the chain heads.
  - The fast front's CPU adds per-clip noise (section 3.2) and a −0.29 c8g offset.
  - Neither caveat explains a dev-only shift that sits on specific dev clips.

## 7. Recommendation

### 7.1 Acceptance screen (`nceval.quick`)

- **Size: 64 clips** from the dev pool.
  - **The pool:** 187 whole-ladder clips in 151 source families: crowd 36, static 34, pan 32,
    videocall 30, lowlight 22, bodycam 15, texture 13, drone 5.
  - **Selection:** one clip per family, with classes in the pool's proportion. Pan is absent
    from the current set.
  - **Windows:** about 26 long-window clips, as now (5 of 12).
  - **Power:** 85 to 95 % for 0.2 to 0.5-point steps at 5 % false accept (section 4).
  - **Below that:** 48 clips gives 75 to 89 %; 32 gives 60 to 76 %.
- **Decision.**
  - Average the two chips' score per clip; quality is shared and the chips agree 94 %.
  - Accept only when mean + 1.645 · SE < 0, with SE from that arm's own per-clip spread
    (a t quantile for the stage-one look).
  - Keep the per-chip figures as guards, not as the test.
- **Two stages, to keep the cost down.**
  - Code 16 clips first. Stop, as DOES NOT IMPROVE, unless their mean is below 0.
  - Simulated with σ by size: 4.4 % false accept, power 79 % at δ 0.2, 83 % at 0.3 and 92 % at
    0.5.
  - Expected clips: 40 for a null change, 60 for a real gain, 20 for a harmful one.
  - 24 → 64 gives 83 to 94 % power for 44 to 63 clips.
- **Cost per arm, both chips, at today's pool rates.** Today's 12 clips cost $0.07 (veryfast)
  to $0.13 (slow, slower) and $0.30 (veryslow), about $0.006 to $0.011 a clip.

  | design | null change | winner |
  |---|---|---|
  | 16 → 64 | $0.24–0.44 | $0.37–0.66 |
  | 64 fixed | $0.39–0.70 | $0.39–0.70 |
  | veryslow | about 2.5 times these | about 2.5 times these |

- **Wall time.**
  - It stays about 10 to 12 minutes on warm pools: the longest single encode, plus scoring at
    about 1100 frames/s (about 2 min for 64 clips).
  - The cost is pool demand. About 2.7 box-hours per arm and chip at 64 clips, against 0.5
    today, so at the same 80-box cap about a fifth as many arms run at once.
  - Coding a call's base once for all its arms, timed interleaved with each candidate, would
    recover up to half. That needs a change to how devscreen pairs CPU: **not designed here**.
- **Repeats across rungs are one test.**
  - A step screened on several rungs is judged on the clips, not the rungs: average its
    per-clip scores over rungs, then test.
  - Section 3.2 shows a clip's response is shared across rungs (σ 2.82 averaged against 2.88).
    For `startup_temporal_ref` the per-clip pattern correlates at 0.96 across rungs.
- **Re-screening the same arm** after a DOES NOT IMPROVE is a second look and needs the same
  bound. Several arms were screened twice on one rung.

### 7.2 Fast front (monitor)

- **Size:** all 30 fast-subset clips at the 150-frame window, plus the current 2 long clips
  (600-frame, both key intervals).
  - Frame-encodes per family and rung rise from about 3,600 to about 6,600, so the cost rises
    from $0.47 to about **$0.9 per build**, with about 20 minutes wall.
  - The full history configuration (12 long clips of 30) would be about $2.2 per build: not
    needed for a monitor.
- **Calls.** Day moves have σ ≈ 2.9 per clip.
  - **At 10 clips:** SE is 0.92, and the fixed ±0.5 preset call fires on about 59 % of presets
    that did not move.
  - **At 30 clips:** SE is 0.53, still a 35 % false-call rate.
  - **No feasible size makes a per-preset ±0.5 call reliable:** it needs about 290 clips.
  - **So:** call per codec, and only when the interval over clips excludes 0. This is what the
    front gap already does; extend it to the preset rows. Report the c8g calibration offset
    (−0.29) beside the result.
- **Clip choice.** Keep the subset fixed and out of tuning. Stop quoting its in-sample
  validation (RMSE 0.40) as its accuracy.

### 7.3 Agreement between the two

Two independent correct measurements agree on sign 90 % of the time only when the true move
is at least 1.65 SE in each.

| measurement | clips | SE | move needed for 90 % sign agreement |
|---|---|---|---|
| dev screen, typical step (σ 0.85) | 12 | 0.25 | 0.40 |
| dev screen, typical step (σ 0.85) | 64 | 0.11 | 0.18 |
| fast front, cumulative move (σ ≈ 2.5) | 10 | 0.79 | 1.3 |
| fast front, cumulative move (σ ≈ 2.5) | 30 | 0.46 | 0.75 |

The fast front cannot confirm single accepted steps, which are mostly 0.2 to 0.7 points. It
can confirm a chain's total of a point or more.

## 8. Accepted changes below the detectable size

**What counts as accepted.** An arm is counted when it was judged IMPROVES THE FRONT and its
parameters were carried into a later arm's base on the same codec and rung. That gives 82
steps (of 172 IMPROVES arms with parameters). Code-change arms are not counted.

- **Size:** the median score is −0.46. 20 are smaller than 0.3 points and 46 smaller than 0.5.
- **Own test:** 56 of 82 are **not significant** at one-sided 5 % with their own paired SE.
  18 have t > −1.
- **Against the 12-clip detectable size** (0.72 points at σ 0.85): 60 of 82 are below it.
- **Claimed gain against the part that is significant,** summed per codec:

  | codec | steps | claimed | significant part |
  |---|---|---|---|
  | AV1 | 8 | −2.58 | −1.06 (2 steps) |
  | AV2 | 4 | −1.83 | −0.79 (2) |
  | H.264 | 10 | −10.47 | −8.02 (6) |
  | HEVC | 28 | −16.72 | −7.46 (8) |
  | VP9 | 16 | −10.68 | −3.94 (5) |
  | VVC | 16 | −6.44 | −2.03 (3) |

**Per parameter group.** Per-clip score averaged over the rungs it was accepted on; t over the
12 clips.

| t | mean | clips better | rungs | parameters |
|---|---|---|---|---|
| −4.0 | −2.31 | 10/12 | 1 | vp9 veryfast bundle (`vp9.intra_mode_estimate`, `analysis.hme_level1`, `vp9.chroma_delta_q`, ...) |
| −3.6 | −1.19 | 11/12 | 3 | `hevc.scaling_list=1` (fast, faster, medium) |
| −2.8 | −0.52 | 10/12 | 1 | HEVC fast subpel (`decision.subpel_quarter_*`) |
| −2.8 | −0.52 | 7/12 | 2 | AV1 key-frame tools (`av1.keyframe_tx_type_search`, chroma modes, restoration) |
| −2.6 | −1.73 | 11/12 | 3 | `h264.scaling_list=1` |
| −2.5 | −0.39 | 10/12 | 1 | AV2 faster `light.planner.depth_removal_min_quantizer=0.5` |
| −2.5 | −0.67 | 10/12 | 8 | first-key cap group (`rate.key_cap_frames_first=12`, keep loan, refine ...) |
| −2.4 | −1.06 | 9/12 | 3 | HEVC slow end: scaling list + CSF trellis + SSIM-RD |
| −2.1 | −0.07 | 12/12 | 3 | `rate.key_aq_qp=4`: consistent but negligible in size |
| −2.0 | −0.46 | 7/12 | 1 | VP9 fast `structure.unified=1` |
| −2.0 | −0.21 | 8/12 | 8 | `rate.base_mc_aq_qp=4`: small |
| −1.6 | −0.47 to −0.79 | 6 to 7/12 | 1 each | AV1 fast key-frame tools; VP9 veryfast `decision.exact_finalists=2`; AV1 fast `av1.delta_q_res=2` |
| −1.5 | −0.64 | 8/12 | 5 | `rate.first_key_refine_*` group |
| −1.5 | −0.26 | 7/12 | 1 | VP9 faster depth-removal / nonbase quantizer floor |
| −1.4 | −0.44 | 9/12 | 1 (2 screens) | HEVC medium `planner.key_rd_margin=1.3`: 58 % from one clip |
| −1.4 | −0.20 | 9/12 | 1 | HEVC slow `planner.rd_split_deepen_*` |
| −1.3 | −0.17 | 9/12 | 1 (2 screens) | AV1 medium `av1.cdef_key_sets=4` |
| **−1.2** | **−0.52** | **9/12** | **22 (28 screens)** | **`rate.startup_temporal_ref=0.18`: 83 % from knife_drawn_04** |
| −1.2 | −0.66 | 5/12 | 1 | HEVC medium first-key parts off |
| −1.1 | −0.72 | 9/12 | 1 | AV2 medium first-key cap group |
| −1.0 | −0.17 | 6/12 | 1 | AV1 fast `av1.cdef_key_sets=2` |
| −0.8 | −0.33 | 6/12 | 2 | `rate.aq_strength=0.25` (HEVC slow, VVC veryslow) |

**Reading the table.** Rows at t > −1.645 are below what these 12 clips can detect. Each is as
likely to be noise as an effect. Re-screen them on the larger set before building further on
them.

**`rate.startup_temporal_ref=0.18`.** Its whole gain is −5.2 on one 10 fps, 150-frame bodycam
clip. Every other clip is within ±0.44. It may be a real effect on low-frame-rate starts. Its
pool-average size is **unknown**: it depends on how many such clips the pool holds, which a
64-clip screen would measure.

`rate.key_aq_qp=4` is consistent (12/12) but averages −0.07: real here, but too small to
matter.

## 9. Method notes and limits

- **Score.** The score is dJ% + k·dCPU% per clip, with each arm's own k. Means are of these
  percentages; the screens average log ratios. The difference is under 0.01 points at these
  sizes.
- **Normal model.** Power and N use a normal model with σ taken from the arm's size band. The
  per-arm spreads are themselves estimated from 12 clips, so the medians are the robust
  figures.
- **Clips as the unit.** Clips are treated as a random sample from the pool. Generalising to
  the benchmark's held-out content also needs the pool to be representative, which sample size
  cannot fix. The dev pool has 5 drone clips and the dev set no pan.
- **History windows.** History spreads use every window of every clip; the fast front uses the
  150-frame window on 8 clips. Its spread at the 150-frame window alone is **unknown**.
- **Not done.** No encodes and no AWS; the fast-front runs of 08d43e377 and eed4ca3f7 had no
  scores yet when this was written.
