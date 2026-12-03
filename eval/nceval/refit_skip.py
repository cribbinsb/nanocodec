"""Re-fit model for the skip test's accept limits against the H.264 skip records (dataset
`skip-records-h264`, `tools/dev/skip_model.py`, `tools/dev/fit_gate.py model`). Registered by
`nceval.refit_targets`; run by `tools/dev/refit.py fit skip-accept`.

The model replays the skip test's form on test-off records of the whole pool and prices each
change in the records' own error and bits, with a skip's error carried to the frames that
keep it (`skip_model.reuse_horizon`), as a first-order BD offset per clip. Its validation is
measured from the same dataset: the records' encodes were also made with the test on
(`encode-totals.json`, set `pool-on`), so the real per-clip change of switching the test on
is known, and the model's prediction of that same change is compared with it, clip by clip.
The dark clip (`skip_model.DARK_CLIP`) is set apart, as skip_model does: PSNR barely sees its
loss, so it dominates a Pearson r without saying anything about the rest.

When that correlation is under the target's `min_r`, the runner refuses the fit: the model's
quality side does not predict real encodes, so no threshold it picks is evidence. With
`--diagnostic` the threshold sweep is still shown, marked refused, and never emitted.
"""

from __future__ import annotations

import json
import math
import sys

import numpy as np

#: The preset whose test-on encodes the dataset holds for every clip (`pool-on/veryfast`).
PRESET = "veryfast"
#: The test-on set of `encode-totals.json` the validation compares with.
ON_SET = "pool-on"
#: How a skip's error is carried to later frames (`skip_model.PROPAGATIONS`) and its weight.
PROPAGATION = ("refresh", 1.0)
#: The Hadamard level's dead-zone multiple: shipped, and the diagnostic sweep.
SHIPPED_THRESHOLD = 1.0
THRESHOLDS = (0.5, 0.75, 1.0, 1.5, 2.0)
THRESHOLD = "static_test:hadamard_dead_zones"


def tools():
    """The tools/dev modules this model drives (fit_gate's loaders, skip_model's replay)."""
    from . import refit
    sys.path.insert(0, str(refit.REPO / "tools" / "dev"))
    import fit_gate
    import skip_model
    return fit_gate, skip_model


def load(target, args, clips: list[dict]) -> dict[str, dict]:
    """Per pool clip: the model's line at each threshold swept (the shipped one alone unless
    `--diagnostic`) and the measured test-on change."""
    from . import refit
    fit_gate, skip_model = tools()
    root = refit.DATASETS[target.datasets[0]].path
    directory = root / "test-off"
    off = fit_gate.encode_totals(directory, PRESET)
    saved = json.loads((root / "encode-totals.json").read_text())[f"{ON_SET}/{PRESET}"]
    on = {(k.rsplit("|", 1)[0], int(k.rsplit("|", 1)[1])): v for k, v in saved.items()}
    measured = skip_model.measured_offsets(off, on)
    thresholds = THRESHOLDS if getattr(args, "diagnostic", False) else (SHIPPED_THRESHOLD,)
    names = {c for c, _ in off}
    out = {}
    for clip in (c["name"] for c in clips if c["name"] in names):
        rows = skip_model.candidate_rows(fit_gate.load_records(
            directory, {"preset": PRESET, "clip": clip}, skip_model.COLUMNS))
        lines = {t: skip_model.per_clip(rows, "new", PRESET, off, against="none",
                                        propagation=PROPAGATION, threshold=t)[clip]
                 for t in thresholds}
        out[clip] = {"lines": lines, "measured": measured.get(clip, math.nan)}
    return out


def pearson(a: list[float], b: list[float]) -> float:
    if len(a) < 3:
        return math.nan
    return float(np.corrcoef(np.asarray(a, float), np.asarray(b, float))[0, 1])


def validate(target, data: dict[str, dict]) -> dict:
    """The model's per-clip change against the real one (test on against off), Pearson r
    without the dark clip as the figure the gate reads."""
    _, skip_model = tools()
    rows = [(c, d["measured"], d["lines"][SHIPPED_THRESHOLD]["dj_pct"])
            for c, d in data.items() if math.isfinite(d["measured"])]
    light = [r for r in rows if skip_model.DARK_CLIP not in r[0]]
    r_light = pearson([r[1] for r in light], [r[2] for r in light])
    r_all = pearson([r[1] for r in rows], [r[2] for r in rows])
    rank = skip_model.spearman([r[1] for r in rows], [r[2] for r in rows])
    mean = lambda i: float(np.mean([r[i] for r in rows])) if rows else math.nan
    return {"r": r_light, "r_with_dark": r_all, "rank_r": rank, "clips": len(rows),
            "detail": f"{len(rows)} clips, H.264 {PRESET}, test on against off: measured "
                      f"{mean(1):+.2f} %, model {mean(2):+.2f} % (propagation "
                      f"{PROPAGATION[0]}); Pearson r {r_light:+.2f} without the dark clip "
                      f"({r_all:+.2f} with it), rank r {rank:+.2f}"}


def evaluate(values: dict, data: dict[str, dict]) -> dict:
    """Mean model dJ % (against nothing skipped) and the share of macroblocks the test
    accepts beyond the static background's (its CPU saving's driver), per clip."""
    t = values[THRESHOLD]
    per_clip = {c: (d["lines"][t]["dj_pct"], d["lines"][t]["new_accept_pct"])
                for c, d in data.items() if t in d["lines"]}
    vals = list(per_clip.values())
    return {"objective": float(np.nanmean([v[0] for v in vals])) if vals else math.nan,
            "cost": float(np.mean([v[1] for v in vals])) if vals else math.nan,
            "per_clip": per_clip}


def fit(target, data: dict[str, dict]) -> list[dict]:
    """The sweep's points (shown only with `--diagnostic`; the gate refuses this target)."""
    swept = sorted({t for d in data.values() for t in d["lines"]} - {SHIPPED_THRESHOLD})
    return [{"label": f"dead zones x{t:g}", "values": {THRESHOLD: t}} for t in swept]


def emit(result: dict) -> str:
    return "the model's quality side does not validate against real encodes"


SHIPPED = [{"label": f"h264 {PRESET} (shipped form)", "reference": True,
            "values": {THRESHOLD: SHIPPED_THRESHOLD}}]
