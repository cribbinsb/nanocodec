"""The adoption rule: the sized sequential screen's decision, its worst-clip flag and its
operating characteristics.

    python3 -m nceval.adoption [--reps N]     # false accepts and power under the normal model

One rule for every stream-changing adoption (owner, 2026-11-29: "improve the methodology so
it's reliable"; docs/analysis/screen-reliability-2026-11-29.md). The screen
(tools/bench/devscreen.py) codes a candidate against its base on a fresh draw of dev-pool
clips, one per source family, timed on both chips, and gives each clip a score
dJ + k dCPU (percent of J at the rung's front slope k). The two chips share the clip's
quality (our streams are bit-exact across them), so a clip's score is its dJ plus k times
the mean of the chips' dCPU.

  - **Stage 1, futility:** after STAGES[0] clips, a candidate whose mean score is not below
    the allowance stops as DOES NOT IMPROVE.
  - **Stage 2, the decision:** after all sum(STAGES) clips, IMPROVES THE FRONT only when the
    one-sided CONFIDENCE upper bound of the mean score (Student t over clips) is below the
    allowance and each chip's own mean score is below it too.
  - **Allowance:** 0; KEY_SIZE_ALLOWANCE for a change that makes key frames smaller
    (owner, 2026-11-29: docs/analysis/remediation-2026-11-28.md); UNIFY_ALLOWANCE for a
    unification move, a change that makes a setting uniform across codecs or monotone along a
    ladder, or removes a special case (owner, 2026-11-30: CLAUDE.md "Shared first";
    docs/analysis/perceptual-feature-audit-2026-11-30.md section 6).
  - **Worst-clip flag:** any clip whose dJ is worse than WORST_CLIP_DJ_PCT is named for a
    look, whatever the mean says; it never decides.

Why these numbers: on 12 clips the per-clip spread is about 2.5 times a typical effect, and
"score < 0 on both chips" accepted half of all null changes. With 16 + 48 clips and this
bound the normal model gives about 4-5 % false accepts and 80-90 % power for 0.2-0.5-point
steps (`operating_characteristics`; the doc's section 7.1).
"""

from __future__ import annotations

import argparse
import math
from dataclasses import dataclass, field

import numpy as np
from scipy import stats

#: Clips per stage: 16 to stop futile candidates cheaply, then 48 more (64 in all: 85-95 %
#: power for 0.2-0.5-point steps at 5 % false accepts, the reliability doc's section 4).
STAGES = (16, 48)
#: The one-sided confidence of the upper bound (5 % false accepts at no effect).
CONFIDENCE = 0.95
#: A key-frame-size change is kept up to this score (owner, 2026-11-29).
KEY_SIZE_ALLOWANCE = 0.3
#: A unification move is kept up to this score (owner, 2026-11-30: the shared-first allowance;
#: one setting where there were several is worth a small measured cost).
UNIFY_ALLOWANCE = 0.3
#: A clip whose dJ is worse than this many percent is flagged. Of 5376 per-clip dJ figures
#: in 448 stream-changing dev-screen arms (bench/devscreen/results, 2026-11-29), 0.07 % were
#: above +8 % (0.65 % above +5 %), so at 64 clips about 5 % of arms get a flag (34 % at +5 %:
#: too many to look at); the catastrophes it is meant for lost 23-39 % on one clip.
WORST_CLIP_DJ_PCT = 8.0
IMPROVES, DOES_NOT, NO_VERDICT = "IMPROVES THE FRONT", "DOES NOT IMPROVE", "NO VERDICT"
#: The normal model's per-clip spread for an effect of a given size (the reliability doc's
#: section 3.1: the spread grows with the effect), (|effect| up to, sigma).
SIGMA_BY_EFFECT = ((0.0, 0.41), (0.2, 0.6), (0.3, 0.85), (0.5, 1.2), (1.0, 1.55))


def allowance_for(stage: dict) -> float:
    """The allowance a screen's stage record asks for: the largest of the key-size and the
    unification allowances it names (a record from before `unify` existed has none)."""
    return max([0.0] + [KEY_SIZE_ALLOWANCE] * bool(stage.get("key_size"))
               + [UNIFY_ALLOWANCE] * bool(stage.get("unify")))


@dataclass
class Decision:
    """One screen's decision at one look."""
    verdict: str
    final: bool
    clips: int
    mean: float
    upper: float
    chip_means: dict[str, float]
    allowance: float
    reason: str
    flags: list[dict] = field(default_factory=list)

    @property
    def continues(self) -> bool:
        """Whether the screen goes on to its next stage."""
        return not self.final and self.verdict != DOES_NOT and self.verdict != NO_VERDICT

    def as_dict(self) -> dict:
        return {"verdict": self.verdict, "final": self.final, "clips": self.clips,
                "mean": self.mean, "upper": self.upper, "chip_means": self.chip_means,
                "allowance": self.allowance, "reason": self.reason, "flags": self.flags}


def clip_scores(chips: dict[str, dict], k: float) -> dict[str, float]:
    """{clip: score} averaged over the chips, from devscreen's per-chip `per_clip` tables."""
    names = sorted(set.intersection(*(set(c["per_clip"]) for c in chips.values())))
    return {name: float(np.mean([c["per_clip"][name]["dj_pct"] + k * c["per_clip"][name]
                                 ["dcpu_pct"] for c in chips.values()])) for name in names}


def upper_bound(scores: list[float]) -> float:
    """The one-sided CONFIDENCE upper bound of the mean (Student t over clips)."""
    n = len(scores)
    if n < 2:
        return math.inf
    sd = float(np.std(scores, ddof=1))
    return float(np.mean(scores)) + float(stats.t.ppf(CONFIDENCE, n - 1)) * sd / math.sqrt(n)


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
           classes: dict[str, str] | None = None) -> Decision:
    """The rule (module doc) on the clips judged so far; `final` after the last stage.
    `chips`: {series: devscreen chip figures with `per_clip` and `score`}, every chip."""
    scores = clip_scores(chips, k)
    values = list(scores.values())
    mean = float(np.mean(values))
    upper = upper_bound(values)
    chip_means = {s: float(c["score"]) for s, c in chips.items()}
    flags = worst_clips(chips, classes)
    if not final:
        if mean < allowance:
            return Decision("CONTINUE", False, len(values), mean, upper, chip_means, allowance,
                            f"stage-1 mean {mean:+.2f} below {allowance:+.2f}: on to stage 2",
                            flags)
        return Decision(DOES_NOT, False, len(values), mean, upper, chip_means, allowance,
                        f"futile: stage-1 mean {mean:+.2f} not below {allowance:+.2f}", flags)
    if upper >= allowance:
        reason = f"upper bound {upper:+.2f} not below {allowance:+.2f}"
    elif any(m >= allowance for m in chip_means.values()):
        reason = "a chip's mean is not below the allowance: " + ", ".join(
            f"{s} {m:+.2f}" for s, m in chip_means.items())
    else:
        return Decision(IMPROVES, True, len(values), mean, upper, chip_means, allowance,
                        f"upper bound {upper:+.2f} below {allowance:+.2f}, each chip below",
                        flags)
    return Decision(DOES_NOT, True, len(values), mean, upper, chip_means, allowance, reason,
                    flags)


def sigma_for(effect: float) -> float:
    """The normal model's per-clip spread for an effect of this size."""
    return next(s for size, s in reversed(SIGMA_BY_EFFECT) if abs(effect) >= size)


def operating_characteristics(effect: float, sigma: float, reps: int = 20000, seed: int = 1,
                              allowance: float = 0.0) -> dict:
    """The share of `reps` simulated screens accepted, and their mean clips coded, when each
    clip's score is normal(effect, sigma) and the chips agree (their timing spread, 0.06, is
    negligible beside the content's)."""
    rng = np.random.default_rng(seed)
    first, second = STAGES
    scores = rng.normal(effect, sigma, size=(reps, first + second))
    stage1 = scores[:, :first].mean(axis=1) < allowance
    n = first + second
    upper = scores.mean(axis=1) + stats.t.ppf(CONFIDENCE, n - 1) * scores.std(
        axis=1, ddof=1) / math.sqrt(n)
    accepted = stage1 & (upper < allowance) & (scores.mean(axis=1) < allowance)
    return {"effect": effect, "sigma": sigma, "accept": float(accepted.mean()),
            "mean_clips": float(first + second * stage1.mean())}


def main(argv: list[str] | None = None) -> None:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--reps", type=int, default=20000)
    a = ap.parse_args(argv)
    print(f"stages {STAGES}, one-sided {CONFIDENCE:.0%} upper bound below 0; per-clip spread "
          "by effect size as measured (screen-reliability-2026-11-29 3.1)")
    for effect in (0.0, -0.2, -0.3, -0.5, -1.0, 0.2):
        for s in sorted({sigma_for(effect), 1.0}):
            oc = operating_characteristics(effect, s, a.reps)
            print(f"  effect {effect:+.1f}  sigma {s:.2f}: accepted {oc['accept']:6.1%}, "
                  f"mean clips {oc['mean_clips']:.0f}")


if __name__ == "__main__":
    main()
