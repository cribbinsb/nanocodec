#!/usr/bin/env python3
"""Bounds of the multi-option layer/QP-hierarchy decision (docs/handoff/layer-decision-model.md,
"Options"): how much more is on the table when the decision may pick among joint reference
structure and QP hierarchy designs instead of flat or L1T3 only.

    python3 eval/learned/layer_options_bounds.py STUDY_DIR CODEC-PRESET [...]

Input: STUDY_DIR/labels-CP.parquet with every option arm against F (`layer_study.py labels
--arms L,F0,...`). Per clip (mean over rungs) the whole-clip cost of each fixed option
(c = -g + k cpu, negative: better than F with main's cadence), then the per-clip oracle over
option sets: {F, L} (today's bound), structures at their default QP hierarchy {F, T2, L},
each structure's QP variants alone ({F, F0, F10, F20, Fns}; {T2, T2s}; {L, L3w, L3s}) and all
options; per content class. And per structure: the share of clips where each QP variant is
that structure's best (a variant best almost everywhere is a preset change, not a model output).
"""

from __future__ import annotations

import argparse
from pathlib import Path

import numpy as np
import pandas as pd

SETS = {
    "{F, L1T3} (today)": ["F", "L"],
    "structures, default QP {F, T2, L}": ["F", "T2", "L"],
    "flat QP variants {F, F0, F10, F20, Fns}": ["F", "F0", "F10", "F20", "Fns"],
    "L1T2 variants {F, T2, T2s}": ["F", "T2", "T2s"],
    "L1T3 variants {F, L, L3w, L3s}": ["F", "L", "L3w", "L3s"],
    "all options": ["F", "F0", "F10", "F20", "Fns", "T2", "T2s", "L", "L3w", "L3s"],
}
GROUPS = {"flat": ["F", "F0", "F10", "F20", "Fns"], "L1T2": ["T2", "T2s"],
          "L1T3": ["L", "L3w", "L3s"]}


def main() -> None:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawTextHelpFormatter)
    p.add_argument("study", type=Path)
    p.add_argument("cps", nargs="+")
    a = p.parse_args()
    for cp in a.cps:
        lab = pd.read_parquet(a.study / f"labels-{cp}.parquet")
        lab = lab[lab.mg >= 1]
        per = lab.groupby(["arm", "clip", "rung"]).c.sum().groupby(["arm", "clip"]).mean() \
            .unstack(0)
        per["F"] = 0.0
        cls = lab.groupby("clip").cls.first()
        have = [x for x in per.columns]
        print(f"\n{cp}: {len(per)} clips, arms {sorted(have)}; whole-clip cost vs F (%), "
              "lower better")
        print("fixed options: " + "  ".join(f"{x} {per[x].mean():+.2f}" for x in sorted(have)))
        names = sorted(cls.unique())
        print(f"{'oracle per clip over':44} {'all':>7} " + " ".join(f"{c[:8]:>8}" for c in names))
        for name, arms in SETS.items():
            arms = [x for x in arms if x in per]
            v = per[arms].min(axis=1)
            by = v.groupby(cls).mean()
            print(f"{name:44} {v.mean():+7.2f} " + " ".join(f"{by[c]:+8.2f}" for c in names))
        for g, arms in GROUPS.items():
            arms = [x for x in arms if x in per]
            if len(arms) < 2:
                continue
            best = per[arms].idxmin(axis=1)
            share = best.value_counts(normalize=True).round(2).to_dict()
            print(f"best {g} variant per clip: {share}; by class: " + ", ".join(
                f"{c} {best[cls == c].value_counts().idxmax()}" for c in names))


if __name__ == "__main__":
    main()
