"""The real-use objective for nceval.tune: CBR ladder curves judged by J_real terms.

`nceval.tune search --objective realuse` searches with the adoption rule's
own measurement (docs/PROCEDURES.md "Adoption rule: J_real") instead of the
fixed-QP proxy, which credits a temporal QP cadence real rate control does
not and has no flicker, worst-frame or key-pulse terms:

  - each trial codes the study's clips in CBR at the target ladder
    (nceval.realuse.LADDER_KBPS scaled per clip; `--real-targets` keeps a
    subset of rungs) for `--frames` frames, with the real-use metric set;
  - the default configuration is the anchor, measured once and cached by
    nceval.cbr like every point;
  - objectives (all minimised): class-balanced Q_full and Q_low (mean BD of
    PSNR-YUV, VMAF NEG and MS-SSIM over the whole overlap and its lower-rate
    half) and the CPU ratio of the fixed-QP instruction probe;
  - constraints (<= 0 when met; Optuna's): every J_real guard: each class's
    Q_full and Q_low within the class guard, worst-1 % BD within
    jreal.WORST_GUARD_PCT, flicker within jreal.FLICKER_GUARD_DB, and no more
    non-compliant buffer points than the anchor.

The periodic-key pulse guard needs a second (periodic-key) pass and is left
to the J_real screen of the selected presets. Points our encoder refuses
are listed on the trial (`refused`), never silently dropped.
"""

from __future__ import annotations

from dataclasses import dataclass
from pathlib import Path

from . import jreal, realuse
from .cbr import Family
from .codecs import Codec
from .config import load_paths
from .gatepolicy import GatePolicy

#: Which J_real summary terms become constraints, with their limits.
GUARDS = (("bd_worst_psnr_y", jreal.WORST_GUARD_PCT),
          ("bd_worst_vmaf_neg", jreal.WORST_GUARD_PCT),
          ("d_flicker_psnr_y", jreal.FLICKER_GUARD_DB))


@dataclass
class RealUseResult:
    """One trial's objectives, constraints and the J_real report behind them."""
    quality_full: float
    quality_low: float
    constraints: list[float]
    summary: dict
    refused: list[str]


class RealUseObjective:
    """Measures configurations against the default in CBR, J_real terms."""

    def __init__(self, binary: Path, codec: Codec, clip_names: list[str], frames: int,
                 target_indices: tuple[int, ...] | None, workers: int, class_guard: float):
        paths = load_paths()
        clips = realuse.main_clips(paths)
        self.clips = [clips[name] for name in clip_names]
        self.codec, self.binary, self.frames = codec, binary, frames
        self.target_indices, self.class_guard = target_indices, class_guard
        self.runner = realuse.Runner(paths, GatePolicy.SAMPLE, workers, over_budget=False)
        self.anchor = self.family("default", {})
        # Once, before any trial: concurrent trials would otherwise all
        # encode the anchor's points into the same files.
        self.runner.measure("real-use anchor", [self.anchor], self.clips, frames,
                            target_indices, budgeted=False)

    def family(self, label: str, overrides: dict[str, float]) -> Family:
        pairs = [f"{name}={value!r}" for name, value in sorted(overrides.items())]
        return Family(f"nanocodec-{self.codec.value}@{label}", self.codec, self.binary,
                      realuse.param_args(pairs), own=True, cqp=False)

    def points(self, overrides: dict[str, float]) -> int:
        """CBR points one trial encodes (the anchor's are cached after the first)."""
        return len(self.runner.points([self.family("count", overrides)], self.clips,
                                      self.frames, self.target_indices))

    def evaluate(self, label: str, overrides: dict[str, float]) -> RealUseResult:
        test = self.family(label, overrides)
        curves = self.runner.measure(f"real-use {label}", [self.anchor, test], self.clips,
                                     self.frames, self.target_indices, budgeted=False)
        per_clip = realuse.compare(curves, self.anchor.name, test.name, self.clips,
                                   min_points=min(jreal.BD_MIN_POINTS,
                                                  len(self.target_indices or (0, 1, 2, 3))))
        summary = jreal.summarise(per_clip)
        full, low = summary["quality"]["balanced"], summary["quality_low"]["balanced"]
        if full is None or low is None:
            missing = sorted(set(summary["quality"]["missing"] + summary["quality_low"]["missing"]))
            raise ValueError(f"no J_real quality on {', '.join(missing)}")
        return RealUseResult(full, low, self.constraints(summary), summary,
                             sorted(self.runner.refused.get(test.name, ())))

    def constraints(self, summary: dict) -> list[float]:
        """Every guard as Optuna wants it: <= 0 when met (a missing term counts as met)."""
        out = [max(summary[term]["classes"].values()) - self.class_guard
               for term in ("quality", "quality_low")]
        out += [(summary[term]["balanced"] or 0.0) - limit for term, limit in GUARDS]
        buffer = summary["compliance"]
        out.append(float(buffer["test_noncompliant"] - buffer["anchor_noncompliant"]))
        return out
