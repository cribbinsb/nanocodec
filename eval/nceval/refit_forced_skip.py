"""Re-fit model for the skip test's quality side from the forced-skip experiment (dataset
`forced-skip-h264`, `tools/dev/forced_skip.py`, `tools/dev/forced_skip_fit.py`). Registered by
`nceval.refit_targets`; run by `tools/dev/refit.py fit skip-cost-forced`.

The marginal cost of a skip is measured in the closed loop: random, separated blocks forced to
the skip in the whole pool's screen encodes, each arm's per-clip BD-J against its base regressed
on the forced blocks' properties (`forced_skip_fit.MODELS`). The skip test's quality is then
predicted per clip as its new accepts in the base encode (the replay of the test's form,
`forced_skip.histograms`) priced by that cost, and validated against the same dataset's real
test-on arm (`on` against the base: the real change, every later frame included).

The cost model is cross-fitted: each clip's prediction comes from a model fitted on the other
half of the pool's families (`CROSS_SEED`), so the validation is out of sample. The dark clip
(`skip_model.DARK_CLIP`) is set apart as skip_model does.

The test's form is an owner-set design (offline-refit inventory 3.3): the model ranks forms and
prices the accept rule it implies, reported to the coordinator; nothing is emitted as a value.
"""

from __future__ import annotations

import math
import sys

import numpy as np

#: The preset whose capture the target reads, and the cost model's form.
PRESET = "veryfast"
MODEL = "main"
#: The fixed family split of the cross-fit (independent of the run's own split seed).
CROSS_SEED = "forced-skip-cross"
#: The parameter this target speaks to (the early test's dead-zone multiple).
PARAMETER = "decision.early_skip"


def tools():
    """tools/dev's forced_skip_fit (the regression) and skip_model (correlations)."""
    from . import refit
    sys.path.insert(0, str(refit.REPO / "tools" / "dev"))
    sys.path.insert(0, str(refit.REPO / "tools" / "bench"))
    import forced_skip_fit
    import skip_model
    return forced_skip_fit, skip_model


def cross_predictions(fit, clips: dict) -> dict[str, float]:
    """Per clip, the measured-cost prediction of the test-on change from the cost model
    fitted on the other half of the families."""
    from . import refit
    rows = fit.clip_regressors(clips, MODEL)
    out: dict[str, float] = {}
    for half in (refit.FIT, refit.CHECK):
        mine = {c for c, line in clips.items()
                if refit.half_of(line["family"], CROSS_SEED) == half}
        others = {clips[c]["family"] for c in clips if c not in mine}
        beta = fit.fit_costs(rows, clips, others)
        predicted = fit.predicted_on({c: clips[c] for c in mine}, MODEL, beta)
        out.update({c: v["measured_cost"] for c, v in predicted.items()})
    return out


def load(target, args, clip_entries: list[dict]) -> dict[str, dict]:
    """Per pool clip: the real test-on change and the cross-fitted prediction."""
    from . import refit
    fit, _ = tools()
    root = refit.DATASETS[target.datasets[0]].path
    clips = fit.load(root, "h264", PRESET, "j")
    names = {c["name"] for c in clip_entries}
    clips = {c: v for c, v in clips.items() if c in names}
    predicted = cross_predictions(fit, clips)
    return {c: {"measured": line["dj"].get("on", math.nan),
                "predicted": predicted.get(c, math.nan),
                "new_share": float(np.mean([d["hist_new"].sum() / d["blocks"] * 100
                                            for d in line["rungs"].values()]))}
            for c, line in clips.items()}


def validate(target, data: dict[str, dict]) -> dict:
    """Pearson r of the cross-fitted prediction against the real change, without the dark
    clip (the figure the gate reads), with it, and the rank r."""
    _, skip_model = tools()
    rows = [(c, d["measured"], d["predicted"]) for c, d in data.items()
            if math.isfinite(d["measured"]) and math.isfinite(d["predicted"])]
    light = [r for r in rows if skip_model.DARK_CLIP not in r[0]]
    r = skip_model.pearson([x[1] for x in light], [x[2] for x in light])
    r_all = skip_model.pearson([x[1] for x in rows], [x[2] for x in rows])
    rank = skip_model.spearman([x[1] for x in rows], [x[2] for x in rows])
    return {"r": r, "r_with_dark": r_all, "rank_r": rank, "clips": len(rows),
            "detail": f"{len(rows)} clips, H.264 {PRESET} (persist.reuse=1), test on against "
                      f"the base (main's form), forced-skip cost cross-fitted: Pearson r "
                      f"{r:+.2f} without the dark clip ({r_all:+.2f} with), rank r {rank:+.2f}"}


def evaluate(values: dict, data: dict[str, dict]) -> dict:
    """Mean predicted dJ % of the shipped form and its new-accept share (no sweep yet)."""
    per_clip = {c: (d["predicted"], d["new_share"]) for c, d in data.items()
                if math.isfinite(d["predicted"])}
    vals = list(per_clip.values())
    return {"objective": float(np.mean([v[0] for v in vals])) if vals else math.nan,
            "cost": float(np.mean([v[1] for v in vals])) if vals else math.nan,
            "per_clip": per_clip}


def fit(target, data: dict[str, dict]) -> list[dict]:
    """No value is fitted: the form is owner-set (see the module doc)."""
    return []


def emit(result: dict) -> str:
    return ("the test's form is owner-set: the implied accept rule goes to the coordinator as "
            "a report (tools/dev/forced_skip_fit.py report), never as a value")


SHIPPED = [{"label": f"h264 {PRESET} (main's form)", "reference": True,
            "values": {PARAMETER: 1.0}}]
