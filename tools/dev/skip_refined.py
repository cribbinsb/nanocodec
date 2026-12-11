#!/usr/bin/env python3
"""The skip test's accepts split by whether the block was already refined: per preset, the
area a form accepts that the full path itself coded residual-free at the skip candidate
("refined": accepting changes nothing to first order) and the rest ("not refined": every
first-order loss is there), with the squared error each adds. Evidence for the owner's
"static skip should only happen on 'fully refined' BG"
(docs/analysis/analysis-skip-holistic-2026-12-03.md section 3).

    python3 tools/dev/skip_refined.py RECORDS --preset veryfast[,medium...] [--form new]

RECORDS: test-off records (`fit_gate.py record --decision static`); the forms and columns are
`skip_model`'s (skip-analysis branch).
"""

from __future__ import annotations

import argparse
import sys
from pathlib import Path

import numpy as np

sys.path.insert(0, str(Path(__file__).resolve().parent))


def split(new: np.ndarray, shipped: np.ndarray, skipped: np.ndarray, area: np.ndarray,
          d_error: np.ndarray) -> dict[str, dict[str, float]]:
    """{refined | not refined: {area_new, error_new, area_shipped, error_shipped}}: area and
    added squared error of the accepts only the form makes, and of the shipped test's."""
    out = {}
    for name, part in (("refined", skipped), ("not refined", ~skipped)):
        line = {}
        for label, sel in (("new", new & ~shipped), ("shipped", shipped)):
            s = sel & part
            line[f"area_{label}"] = float(area[s].sum())
            line[f"error_{label}"] = float(d_error[s].sum())
        out[name] = line
    return out


def main(argv: list[str] | None = None) -> None:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawTextHelpFormatter)
    p.add_argument("records", type=Path)
    p.add_argument("--preset", type=lambda s: s.split(","), required=True)
    p.add_argument("--form", default="new")
    a = p.parse_args(argv)
    import fit_gate
    import skip_model as sm
    for preset in a.preset:
        clips = sorted({c for c, _ in fit_gate.encode_totals(a.records, preset)})
        total: dict = {}
        area_all = 0.0
        for clip in clips:
            rows = sm.candidate_rows(fit_gate.load_records(
                a.records, {"preset": preset, "clip": clip}, sm.COLUMNS))
            area = rows["weight"] * rows["mb"]
            area_all += float(area.sum())
            part = split(sm.accepted(sm.decide(rows, a.form, preset)),
                         sm.accepted(sm.decide(rows, "shipped", preset)), rows["skipped"],
                         area, rows["weight"] * (rows["cand_error"] - rows["error"]))
            for name, line in part.items():
                for k, v in line.items():
                    total.setdefault(name, {}).setdefault(k, 0.0)
                    total[name][k] += v
        for name, line in total.items():
            print(f"{preset} {name}: form-only accepts {100 * line['area_new'] / area_all:.2f} % "
                  f"of area, +{line['error_new']:.3g} SSE; shipped accepts "
                  f"{100 * line['area_shipped'] / area_all:.2f} %, +{line['error_shipped']:.3g}")


if __name__ == "__main__":
    main()
