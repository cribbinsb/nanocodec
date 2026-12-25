"""The monotone choice of rungs for one change screened at several rungs of a codec's ladder.

Owner rule (2026-11-29, CLAUDE.md "Monotone ladder"): a feature is on over one contiguous
end of the speed ladder, never a checkerboard. A CPU-costing feature runs from some rung to
the slow end, a CPU-saving one from the fast end to some rung. When a dev screen
(tools/bench/devscreen.py) judges one change at several rungs, this says whether the
passing set already has that shape and, if not, gives the nearest assignment that does:

  - each screened rung's score is its worse chip's (dJ + k dCPU), so "on" is never chosen
    on one chip's evidence;
  - the candidates are every on-set that is an end run of the screened rungs in the
    preferred direction (slow end when the change costs CPU on average, fast end when it
    saves CPU), including none and all;
  - the nearest one has the lowest summed score of its "on" rungs; its loss is that sum
    minus the passing set's sum (what the monotone choice gives up against the
    checkerboard, in score points summed over rungs).

Rungs between screened ones take the state of their neighbours when those agree (the
ends-plus-medium screening of the rule); a rung between an "on" and an "off" neighbour is
the switch point, still to bisect.
"""

from __future__ import annotations

from dataclasses import dataclass

#: The speed ladder, fastest first (nc_encoder::presets::Speed::LADDER).
LADDER = ("ultrafast", "veryfast", "faster", "fast", "medium", "slow", "slower", "veryslow")


@dataclass(frozen=True)
class RungResult:
    """One screened rung of a change: its worse chip's score, whether it passed, its mean
    CPU change in percent."""

    rung: str
    score: float
    passed: bool
    dcpu_pct: float


@dataclass(frozen=True)
class Choice:
    """The monotone assignment for one change."""

    rungs: tuple[str, ...]          # the screened rungs, fastest first
    passing: frozenset[str]
    on: frozenset[str]              # the nearest monotone on-set
    toward: str                     # "slow" or "fast": the end the feature runs to
    loss: float                     # summed score given up against the passing set

    @property
    def monotone(self) -> bool:
        return self.on == self.passing

    def describe(self) -> str:
        states = "  ".join(f"{r} {'on' if r in self.on else 'off'}"
                           + ("" if (r in self.on) == (r in self.passing) else "*")
                           for r in self.rungs)
        if self.monotone:
            return f"passing set is monotone (toward the {self.toward} end): {states}"
        return (f"passing set is NOT monotone; nearest monotone (toward the {self.toward} "
                f"end, * = differs from the verdict): {states}; summed score loss "
                f"{self.loss:+.2f}")


def choose(results: list[RungResult]) -> Choice:
    """The nearest monotone assignment of `results` (module doc). Needs two or more rungs."""
    ordered = sorted(results, key=lambda r: LADDER.index(r.rung))
    rungs = tuple(r.rung for r in ordered)
    passing = frozenset(r.rung for r in ordered if r.passed)
    mean_cpu = sum(r.dcpu_pct for r in ordered) / len(ordered)
    toward = "slow" if mean_cpu > 0 else "fast"
    ends = [ordered[i:] for i in range(len(ordered) + 1)] if toward == "slow" else \
        [ordered[:i] for i in range(len(ordered) + 1)]
    passing_sum = sum(r.score for r in ordered if r.passed)
    best = min(ends, key=lambda on: (sum(r.score for r in on),
                                     len(passing.symmetric_difference(x.rung for x in on))))
    on = frozenset(r.rung for r in best)
    return Choice(rungs, passing, on, toward, sum(r.score for r in best) - passing_sum)
