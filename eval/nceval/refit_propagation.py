"""Re-fit model for layer propagation's forecast (`crates/nc-encoder/src/layer_propagation.rs`)
against the encoder's own measured carried shares (dataset `propagation-shares`, made by
`tools/dev/reuse_calibration.py record`). Registered by `nceval.refit_targets`; run by
`tools/dev/refit.py fit propagation-forecast`.

The forecast of a base cell's carried share over its period is one line on the moving average
of the shares measured over the periods before it (`layers.propagation_memory`,
FORECAST_INTERCEPT, FORECAST_SLOPE). Ground truth is the share the encoder then measured over
that period (the next base frame's `cell_propagation[1]`). Every codec-rung set of the dataset
is pooled: one engine mapping, as the term is shared. The target is the same carried share, so
a history of it correlates with it partly by construction; the whole-pool A/B
(`tools/dev/pool_ab.py`) validates a change of the line, not this fit.
"""

from __future__ import annotations

import math
import sys

import numpy as np

#: The registered names of the fitted values.
MEMORY = "layers.propagation_memory"
INTERCEPT = "layer_propagation.rs:FORECAST_INTERCEPT"
SLOPE = "layer_propagation.rs:FORECAST_SLOPE"
#: Cells sampled per base frame (seeded), as `reuse_calibration.py fit` does.
CELLS_PER_FRAME = 1500
SEED = 20261203


def tools():
    """`tools/dev/reuse_calibration.py` (its `history_pairs` and `MEMORIES`)."""
    from . import refit
    sys.path.insert(0, str(refit.REPO / "tools" / "dev"))
    import reuse_calibration
    return reuse_calibration


def load(target, args, clips: list[dict]) -> dict[str, dict]:
    """Per clip: (history, truth) samples at each memory tried, every set pooled."""
    from . import refit
    rc = tools()
    root = refit.DATASETS[target.datasets[0]].path
    names = {c["name"] for c in clips}
    rng = np.random.default_rng(SEED)
    out: dict[str, dict] = {}
    for path in sorted(root.glob("*/*.npz")):
        rec = dict(np.load(path, allow_pickle=True))
        clip = str(rec["clip"])
        if clip not in names:
            continue
        entry = out.setdefault(clip, {m: ([], []) for m in rc.MEMORIES})
        for memory in rc.MEMORIES:
            for x, y in rc.history_pairs(rec, memory, "next"):
                pick = rng.choice(x.size, min(CELLS_PER_FRAME, x.size), replace=False)
                entry[memory][0].append(x[pick])
                entry[memory][1].append(y[pick])
    return {c: {m: (np.concatenate(x), np.concatenate(y)) for m, (x, y) in d.items() if x}
            for c, d in out.items()}


def evaluate(values: dict, data: dict[str, dict]) -> dict:
    """Mean absolute error of the forecast against the measured share (objective) and its
    Pearson r (shown as the cost column: the fit has no CPU side), per clip."""
    memory = values[MEMORY]
    per_clip = {}
    for clip, by_memory in data.items():
        if memory not in by_memory:
            continue
        x, y = by_memory[memory]
        g = np.clip(values[INTERCEPT] + values[SLOPE] * x, 0, 1)
        r = float(np.corrcoef(g, y)[0, 1]) if g.std() > 0 and y.std() > 0 else math.nan
        per_clip[clip] = (float(np.abs(g - y).mean()), r)
    vals = list(per_clip.values())
    return {"objective": float(np.mean([v[0] for v in vals])) if vals else math.nan,
            "cost": float(np.nanmean([v[1] for v in vals])) if vals else math.nan,
            "per_clip": per_clip}


def fit(target, data: dict[str, dict]) -> list[dict]:
    """The least-squares line at each memory; the best (lowest pooled MAE) first."""
    rc = tools()
    points = []
    for memory in rc.MEMORIES:
        pairs = [d[memory] for d in data.values() if memory in d]
        if not pairs:
            continue
        x = np.concatenate([p[0] for p in pairs]).astype(np.float64)
        y = np.concatenate([p[1] for p in pairs]).astype(np.float64)
        slope, intercept = np.polyfit(x, y, 1)
        mae = float(np.abs(np.clip(intercept + slope * x, 0, 1) - y).mean())
        points.append((mae, {"label": f"memory {memory:g}", "values": {
            MEMORY: memory, INTERCEPT: round(float(intercept), 4),
            SLOPE: round(float(slope), 4)}}))
    return [p for _, p in sorted(points, key=lambda t: t[0])]


def emit(result: dict) -> list[tuple] | str:
    fitted = [p for p in result["points"] if p["kind"] == "fitted"]
    if not fitted:
        return "nothing fitted"
    best = fitted[0]
    check = best["metrics"]["check"]
    return [("engine", "default", best["values"],
             f"{best['label']}: check half MAE {check['objective']:.3f}, mean per-clip r "
             f"{check['cost']:+.3f}; the constants go in layer_propagation.rs, the memory in "
             f"params.rs (one engine value)")]


SHIPPED = [{"label": "shipped (2026-12-03)", "reference": True,
            "values": {MEMORY: 0.5, INTERCEPT: 0.2244, SLOPE: 0.7055}},
           {"label": "the measured share as it is", "values": {MEMORY: 0.5, INTERCEPT: 0.0,
                                                                SLOPE: 1.0}}]
