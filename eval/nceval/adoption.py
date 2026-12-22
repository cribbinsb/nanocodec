"""The adoption rule: the sized sequential screen's decision, its worst-clip flag and its
operating characteristics.

    python3 -m nceval.adoption [--reps N]     # how often it adopts, by true effect

One rule for every stream-changing adoption (owner, 2026-11-29: "improve the methodology so
it's reliable"; docs/analysis/screen-reliability-2026-11-29.md). The screen
(tools/bench/devscreen.py) codes a candidate against its base on a fresh draw of dev-pool
clips, one per source family, timed on both chips, and gives each clip a score
dJ + k dCPU (percent of J at the rung's front slope k). The two chips share the clip's
quality (our streams are bit-exact across them), so a clip's score is its dJ plus k times
the mean of the chips' dCPU.

The decision weighs those clips against what was believed before them (owner, 2026-12-22:
"you need to include your prior belief, which can include what you expect based on common
sense and other presets"). Until then it asked for proof: a 95 % upper bound below 0, so
"not proven" read as "does not improve", and a likely gain was thrown away.

  - **Prior:** a normal belief about the change's true mean score, fixed at launch with its
    reason (`Prior`): what past changes did (`PAST_CHANGES`, the default), a stated
    expectation (`--prior MEAN,SD --prior-why TEXT`) or the same change's results at other
    presets or codecs (`--prior-from RESULT.json`).
  - **Posterior:** the prior and the clips' mean, each weighted by its precision. One clip
    carrying the mean widens its standard error, so it counts for less; the mean without that
    clip is printed beside it.
  - **Decision:** BETTER ON BALANCE when the posterior mean is below the change's allowance,
    on the chips' average and on each chip. No confidence is asked for: the expected score is
    what adopting costs or gains.
  - **Allowance:** what the change is worth beside its score. 0 for an ordinary one;
    SIMPLICITY_VALUE for one that makes a setting uniform or removes a special case, and its
    negative for one that adds a special case; KEY_SIZE_ALLOWANCE for smaller key frames
    (owner, 2026-11-29 and 2026-11-30).
  - **Stage 1, futility:** after STAGES[0] clips, a candidate stops only when the chance that
    it is worth adopting is below FUTILE_CHANCE.
  - **Worst-clip flag:** any clip whose dJ is worse than WORST_CLIP_DJ_PCT is named for a
    look, whatever the mean says; it never decides.

A bug fix is not judged here at all: it lands on its correctness tests. An arm picked as the
best of several needs a fresh draw as before: the prior shrinks its luck, it does not remove it.
"""

from __future__ import annotations

import argparse
import math
from dataclasses import asdict, dataclass, field

import numpy as np
from scipy import stats

#: Clips per stage: 16 to stop futile candidates cheaply, then 48 more (64 in all: a standard
#: error of about 0.2 points, the reliability doc's section 4).
STAGES = (16, 48)
#: Stage 1 stops a candidate whose chance of being worth adopting is below this.
FUTILE_CHANCE = 0.2
#: The least standard error of a mean (identical streams, or clips that all agree, have none).
LEAST_ERROR = 0.01
#: The central range of the posterior printed beside its mean.
RANGE = 0.9
#: A key-frame-size change is kept up to this score (owner, 2026-11-29).
KEY_SIZE_ALLOWANCE = 0.3
#: What one setting where there were several is worth, in score (owner, 2026-11-30: the
#: shared-first allowance). A unification may cost this much; a new special case must gain it.
SIMPLICITY_VALUE = 0.3
#: A clip whose dJ is worse than this many percent is flagged. Of 5376 per-clip dJ figures
#: in 448 stream-changing dev-screen arms (bench/devscreen/results, 2026-11-29), 0.07 % were
#: above +8 % (0.65 % above +5 %), so at 64 clips about 5 % of arms get a flag (34 % at +5 %:
#: too many to look at); the catastrophes it is meant for lost 23-39 % on one clip.
WORST_CLIP_DJ_PCT = 8.0
IMPROVES, DOES_NOT, NO_VERDICT = "BETTER ON BALANCE", "NOT BETTER ON BALANCE", "NO VERDICT"
#: The normal model's per-clip spread for an effect of a given size (the reliability doc's
#: section 3.1: the spread grows with the effect), (|effect| up to, sigma).
SIGMA_BY_EFFECT = ((0.0, 0.41), (0.2, 0.6), (0.3, 0.85), (0.5, 1.2), (1.0, 1.55))


@dataclass(frozen=True)
class Prior:
    """What is believed of a change's true mean score before its clips are coded."""
    mean: float
    sd: float
    why: str

    def __post_init__(self) -> None:
        if not (math.isfinite(self.mean) and math.isfinite(self.sd) and self.sd > 0):
            raise ValueError(f"a prior needs a finite mean and a positive sd: {self}")

    def updated(self, mean: float, standard_error: float) -> tuple[float, float]:
        """The posterior (mean, sd) after clips of this mean and standard error."""
        if not math.isfinite(standard_error):
            return self.mean, self.sd
        weight = self.sd ** 2 / (self.sd ** 2 + standard_error ** 2)
        return self.mean + weight * (mean - self.mean), self.sd * math.sqrt(1 - weight)


#: The true effects of past changes: a normal fitted to the 109 arms' mean scores and standard
#: errors in bench/devscreen/results on 2026-12-22 (maximum likelihood: mean -0.02, sd 0.355).
PAST_CHANGES = Prior(0.0, 0.35, "what past changes did: no gain on average, sd 0.35")
#: How far one change's true score moves from one preset to another (the same arms, 33 pairs of
#: rungs: 0.28 to 0.37 by the estimator), so how loosely one preset's result predicts another's.
RUNG_SPREAD = 0.3


def prior_from(results: list[dict], source: str) -> Prior:
    """The prior that the same change's results elsewhere give: their arms' measured scores as
    one more preset would see them. `results`: devscreen arm results with `chips` and `k`."""
    judged = [list(clip_scores(r["chips"], r["k"]).values()) for r in results if r.get("chips")]
    judged = [scores for scores in judged if len(scores) > 1]
    if not judged:
        raise ValueError(f"{source}: no judged arm to take a prior from")
    # the presets share clips, so their errors do not average out: the mean error is kept
    mean = float(np.mean([np.mean(scores) for scores in judged]))
    error = float(np.mean([standard_error(scores) for scores in judged]))
    predicted, sd = PAST_CHANGES.updated(mean, math.hypot(error, RUNG_SPREAD))
    return Prior(predicted, sd, f"{len(judged)} result(s) elsewhere, mean {mean:+.2f} ({source})")


def allowance_for(stage: dict) -> float:
    """The allowance a screen's stage record asks for (a record from before a field existed
    has none)."""
    if stage.get("special_case"):
        return -SIMPLICITY_VALUE
    return max([0.0] + [KEY_SIZE_ALLOWANCE] * bool(stage.get("key_size"))
               + [SIMPLICITY_VALUE] * bool(stage.get("unify")))


def prior_of(stage: dict) -> Prior:
    """The prior a screen's stage record was launched with."""
    return Prior(**stage["prior"]) if stage.get("prior") else PAST_CHANGES


@dataclass
class Decision:
    """One screen's decision at one look: the clips' figures, the belief they leave, and what
    follows from it."""
    verdict: str
    final: bool
    clips: int
    mean: float
    standard_error: float
    prior: Prior
    posterior: float
    posterior_sd: float
    chance: float
    chip_means: dict[str, float]
    allowance: float
    #: The clip that moves the mean most, and the mean without it.
    influential: tuple[str, float] | None
    flags: list[dict] = field(default_factory=list)

    @property
    def continues(self) -> bool:
        """Whether the screen goes on to its next stage."""
        return not self.final and self.verdict != DOES_NOT

    @property
    def reason(self) -> str:
        reach = float(stats.norm.ppf((1 + RANGE) / 2)) * self.posterior_sd
        text = (f"expected {self.posterior:+.2f} [{self.posterior - reach:+.2f}, "
                f"{self.posterior + reach:+.2f}], {self.chance:.0%} chance below "
                f"{self.allowance:+.2f}; clips {self.mean:+.2f} +- {self.standard_error:.2f}, "
                f"prior {self.prior.mean:+.2f} +- {self.prior.sd:.2f} ({self.prior.why})")
        if len(self.chip_means) > 1:
            text += "; " + ", ".join(f"{s} {m:+.2f}" for s, m in self.chip_means.items())
        if self.influential:
            text += f"; {self.influential[1]:+.2f} without {self.influential[0]}"
        return text

    def as_dict(self) -> dict:
        return {**asdict(self), "reason": self.reason}


def clip_scores(chips: dict[str, dict], k: float) -> dict[str, float]:
    """{clip: score} averaged over the chips, from devscreen's per-chip `per_clip` tables."""
    names = sorted(set.intersection(*(set(c["per_clip"]) for c in chips.values())))
    return {name: float(np.mean([c["per_clip"][name]["dj_pct"] + k * c["per_clip"][name]
                                 ["dcpu_pct"] for c in chips.values()])) for name in names}


def standard_error(scores: list[float]) -> float:
    """The standard error of the clips' mean; infinite below two clips."""
    if len(scores) < 2:
        return math.inf
    return max(LEAST_ERROR, float(np.std(scores, ddof=1)) / math.sqrt(len(scores)))


def most_influential(scores: dict[str, float]) -> tuple[str, float] | None:
    """The clip whose removal moves the mean most, and the mean without it."""
    if len(scores) < 2:
        return None
    total, mean = sum(scores.values()), float(np.mean(list(scores.values())))
    name = max(scores, key=lambda n: abs(scores[n] - mean))
    return name, (total - scores[name]) / (len(scores) - 1)


def worst_clips(chips: dict[str, dict], classes: dict[str, str] | None = None) -> list[dict]:
    """The clips whose dJ is worse than WORST_CLIP_DJ_PCT (on any chip: they share quality),
    worst first."""
    worst: dict[str, float] = {}
    for chip in chips.values():
        for name, row in chip["per_clip"].items():
            worst[name] = max(worst.get(name, -math.inf), row["dj_pct"])
    return [{"clip": name, "dj_pct": dj, "class": (classes or {}).get(name)}
            for name, dj in sorted(worst.items(), key=lambda kv: -kv[1])
            if dj > WORST_CLIP_DJ_PCT]


def decide(chips: dict[str, dict], k: float, final: bool, allowance: float = 0.0,
           classes: dict[str, str] | None = None, prior: Prior = PAST_CHANGES) -> Decision:
    """The rule (module doc) on the clips judged so far; `final` after the last stage.
    `chips`: {series: devscreen chip figures with `per_clip`}, every chip."""
    scores = clip_scores(chips, k)
    values = list(scores.values())
    mean, error = float(np.mean(values)), standard_error(values)
    posterior, posterior_sd = prior.updated(mean, error)
    chance = float(stats.norm.cdf((allowance - posterior) / posterior_sd))
    # one average for all: a chip's mean is over the same per-clip scores
    chip_means = {s: float(np.mean(list(clip_scores({s: c}, k).values())))
                  for s, c in chips.items()}
    if final:
        worth = all(prior.updated(m, error)[0] < allowance for m in [mean, *chip_means.values()])
        verdict = IMPROVES if worth else DOES_NOT
    else:
        verdict = DOES_NOT if chance < FUTILE_CHANCE else "CONTINUE"
    return Decision(verdict, final, len(values), mean, error, prior, posterior, posterior_sd,
                    chance, chip_means, allowance, most_influential(scores),
                    worst_clips(chips, classes))


def sigma_for(effect: float) -> float:
    """The normal model's per-clip spread for an effect of this size."""
    return next(s for size, s in reversed(SIGMA_BY_EFFECT) if abs(effect) >= size)


def operating_characteristics(effect: float, sigma: float, reps: int = 20000, seed: int = 1,
                              allowance: float = 0.0, prior: Prior = PAST_CHANGES) -> dict:
    """The share of `reps` simulated screens accepted, and their mean clips coded, when each
    clip's score is normal(effect, sigma) and the chips agree (their timing spread, 0.06, is
    negligible beside the content's)."""
    rng = np.random.default_rng(seed)
    first, second = STAGES
    scores = rng.normal(effect, sigma, size=(reps, first + second))

    def posterior(clips: np.ndarray) -> tuple[np.ndarray, np.ndarray]:
        variance = clips.var(axis=1, ddof=1) / clips.shape[1]
        weight = prior.sd ** 2 / (prior.sd ** 2 + variance)
        return (prior.mean + weight * (clips.mean(axis=1) - prior.mean),
                prior.sd * np.sqrt(1 - weight))

    early, early_sd = posterior(scores[:, :first])
    stage1 = stats.norm.cdf((allowance - early) / early_sd) >= FUTILE_CHANCE
    accepted = stage1 & (posterior(scores)[0] < allowance)
    return {"effect": effect, "sigma": sigma, "accept": float(accepted.mean()),
            "mean_clips": float(first + second * stage1.mean())}


def main(argv: list[str] | None = None) -> None:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--reps", type=int, default=20000)
    a = ap.parse_args(argv)
    print(f"stages {STAGES}, prior {PAST_CHANGES.mean:+.2f} +- {PAST_CHANGES.sd:.2f}; per-clip "
          "spread by effect size as measured (screen-reliability-2026-11-29 3.1)")
    for name, allowance in (("ordinary", 0.0), ("unification", SIMPLICITY_VALUE),
                            ("new special case", -SIMPLICITY_VALUE)):
        print(f" {name}, allowance {allowance:+.1f}:")
        for effect in (0.5, 0.2, 0.0, -0.2, -0.5, -1.0):
            oc = operating_characteristics(effect, max(sigma_for(effect), 1.0), a.reps,
                                           allowance=allowance)
            print(f"  effect {effect:+.1f}  sigma {oc['sigma']:.2f}: accepted "
                  f"{oc['accept']:6.1%}, mean clips {oc['mean_clips']:.0f}")


if __name__ == "__main__":
    main()
