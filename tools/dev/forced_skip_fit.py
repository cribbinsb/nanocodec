#!/usr/bin/env python3
"""The marginal cost of a skip, fitted on the forced-skip dataset (`tools/dev/forced_skip.py`),
and the skip test's quality predicted from it, against the real change.

    python3 tools/dev/forced_skip_fit.py report [--dataset DIR] [--preset veryfast]
        [--seed refit-2026-12-03] [--json OUT]

What it reports, per preset:

- **Noise floor:** the null arm (a few near-free blocks forced) against the base: the spread of
  a trivial change's per-clip dJ (BD-J, the screens' measure); and the real test-on change's
  repeatability: `on` against the base beside `onnull` against `null` (the same change on a
  trivially different encode). Their correlation is the ceiling of any model of the real
  per-clip change.
- **Additivity:** on the clips coded with it, the union of masks 1 and 2 (twice the density)
  against the sum of the two masks' changes.
- **The marginal-cost model** (`MODELS`): each forced arm's per-clip dJ regressed on the share
  of the picture area forced per property level (applied blocks only, from each forced arm's
  log), the model fitted on one family-hashed half of the pool (`nceval.refit.half_of`) and
  reported on both: per level its cost (dJ % per 1 % of the area forced), and the fit's r
  and error on each half.
- **The owner's hypothesis** (2026-12-03): a static skip (zero candidate) costs nothing where
  the temporal-reuse term would not refine the block now (`refines` false), and something
  where it would. The model's cost per stratum of `moving` x `refines`, with a bootstrap
  interval over clip families.
- **Validation of the quality side:** the test's new accepts in each base encode (the replay
  `skip_model.decide` form `main`, `forced_skip.histograms`) priced by the fitted cost,
  against the real per-clip change of switching the test on (`on` against the base), with the
  open-loop first-order model (`skip_model.bd_offset` of the accepts' error and bits, with and
  without the persistence weight) beside it; Pearson r with and without the dark clip
  (`skip_model.DARK_CLIP`), rank r, per content class, and what the residual correlates with.
"""

from __future__ import annotations

import argparse
import json
import math
import sys
from pathlib import Path

import numpy as np

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "eval"))
sys.path.insert(0, str(REPO / "tools" / "dev"))
sys.path.insert(0, str(REPO / "tools" / "bench"))
import forced_skip  # noqa: E402
import pool_ab  # noqa: E402
import skip_model  # noqa: E402
from nceval import datasets  # noqa: E402
from nceval.refit import CHECK, FIT, half_of  # noqa: E402

#: The forced arms the regression reads (the null arm is the noise floor; u12 the additivity
#: check, read too: it is a forced arm like the others).
FORCED_ARMS = tuple(f"m{k}" for k in range(1, 17)) + ("u12",)
#: Bootstrap resamples of clip families for the cost intervals.
BOOTSTRAP = 400


def levels(name: str) -> int:
    return len(forced_skip.STRATA[name]) + 1


#: The model forms: which property levels carry a cost of their own. `flat`: one cost per
#: block; `main`: one per level of every stratifying property (additive); `hypothesis`: one per
#: cell of moving x refines, plus the SAD ratio's levels.
MODELS = {
    "flat": (),
    "main": tuple(forced_skip.STRATA),
    "hypothesis": (("moving", "refines"), "ratio"),
}


def design_columns(model: str) -> list[tuple]:
    """The model's columns: ("all",) then each (property, level) or ((p1, p2), (l1, l2)) cell
    but the first level of each term (the reference)."""
    columns: list[tuple] = [("all",)]
    for term in MODELS[model]:
        if isinstance(term, tuple):
            cells = [(a, b) for a in range(levels(term[0])) for b in range(levels(term[1]))]
            columns += [(term, cell) for cell in cells[1:]]
        else:
            columns += [(term, level) for level in range(1, levels(term))]
    return columns


def row_design(bins: dict[str, np.ndarray], model: str) -> np.ndarray:
    """Per block, its 0/1 row of the model's columns."""
    n = next(iter(bins.values())).size
    out = []
    for column in design_columns(model):
        if column == ("all",):
            out.append(np.ones(n))
        elif isinstance(column[0], tuple):
            (a, b), (la, lb) = column
            out.append(((bins[a] == la) & (bins[b] == lb)).astype(float))
        else:
            out.append((bins[column[0]] == column[1]).astype(float))
    return np.stack(out, axis=1)


def cell_bins() -> dict[str, np.ndarray]:
    """Every histogram cell's bin of each property (`forced_skip.cell_index`'s order)."""
    sizes = [levels(name) for name in forced_skip.HISTOGRAM]
    grid = np.indices(sizes).reshape(len(sizes), -1)
    return {name: grid[i].astype(np.int8) for i, name in enumerate(forced_skip.HISTOGRAM)}


def own_quality(rungs: dict) -> dict[str, float]:
    """{arm: BD offset in rate, %} of every arm against the base (`on~null`: onnull against
    null) from the encodes' own logs: squared error summed over every frame and plane against
    stream bytes (`skip_model.bd_offset`), the screens' rungs."""
    totals: dict[str, dict[int, tuple[float, float]]] = {}
    for rung, d in rungs.items():
        if not d["frame_sse"].size:
            continue
        for i, arm in enumerate(str(a) for a in d["log_arms"]):
            totals.setdefault(arm, {})[rung] = (float(np.nansum(d["frame_sse"][i])),
                                                float(np.nansum(d["frame_bytes"][i][:, 1])) * 8)
    out = {}
    pairs = [(arm, "base", arm) for arm in totals if arm != "base"] + [("on~null", "null",
                                                                         "onnull")]
    for name, base, arm in pairs:
        b, c = totals.get(base, {}), totals.get(arm, {})
        common = sorted(set(b) & set(c))
        out[name] = skip_model.bd_offset({r: {"error": b[r][0], "bits": b[r][1],
                                              "d_error": c[r][0] - b[r][0],
                                              "d_bits": c[r][1] - b[r][1]} for r in common})
    return out


def load(dataset: Path, codec: str, preset: str, metric: str = "j") -> dict:
    """Per clip: rungs' encodes (regressors per arm, histograms, frame logs), its real dJ per
    arm, its family and class."""
    quality_path = dataset / f"quality-{codec}-{preset}.json"
    quality = json.loads(quality_path.read_text()) if metric == "j" else {}
    entries = {c["name"]: c for c in pool_ab.pool_clips(150)}
    clips: dict[str, dict] = {}
    for path in sorted((dataset / "encodes").glob(f"{codec}-{preset}-*.npz")):
        with np.load(path, allow_pickle=False) as z:
            data = {k: z[k] for k in z.files}
        clip = str(data["clip"])
        clips.setdefault(clip, {"rungs": {}})["rungs"][int(data["rung"])] = data
    for clip, line in clips.items():
        if metric == "own":
            line["dj"] = own_quality(line["rungs"])
        else:
            line["dj"] = {arm: values.get(clip, math.nan) for arm, values in quality.items()}
        entry = entries.get(clip, {})
        line["family"] = entry.get("family", clip)
        line["class"] = entry.get("content_class", "")
    return clips


def base_error(data: dict) -> float:
    """The base encode's squared error over every frame and plane (NaN without its log)."""
    arms = [str(a) for a in data["log_arms"]]
    if "base" not in arms or not data["frame_sse"].size:
        return math.nan
    return float(np.nansum(data["frame_sse"][arms.index("base")]))


def forced_shares(data: dict, model: str, unit: str = "area") -> dict[str, np.ndarray]:
    """{arm: per model column, the forced blocks' share (%) of the encode's area (`unit`
    area), or their first-order error (the skip's error less the base's coding of the block)
    as a share (%) of the base encode's error (`unit` error)}, applied blocks only."""
    features = {k[len("forced_"):]: v for k, v in data.items() if k.startswith("forced_")}
    if not features or not features["frame"].size:
        return {}
    bins = forced_skip.strata(features)
    design = row_design(bins, model)
    arms = [str(a) for a in data["arms"]]
    applied_arms = [str(a) for a in data["applied_arms"]] if data["applied"].size else []
    if unit == "error":
        weight = (features["cand_error"].astype(np.float64)
                  - features["error"].astype(np.float64)) / base_error(data) * 100
    else:
        weight = np.full(features["frame"].size, 100 / float(data["blocks"]))
    out = {}
    for i, arm in enumerate(arms):
        member = data["forced_arms"][:, i].astype(bool)
        if arm in applied_arms:
            member &= data["applied"][:, applied_arms.index(arm)].astype(bool)
        out[arm] = (design[member] * weight[member, None]).sum(axis=0)
    return out


def clip_regressors(clips: dict, model: str, unit: str = "area"
                    ) -> list[tuple[str, str, np.ndarray, float]]:
    """(clip, arm, the rungs' mean forced shares per column, real dJ %) of every forced arm."""
    rows = []
    for clip, line in clips.items():
        per_rung = [forced_shares(d, model, unit) for d in line["rungs"].values()]
        for arm in FORCED_ARMS:
            shares = [s[arm] for s in per_rung if arm in s]
            dj = line["dj"].get(arm, math.nan)
            # The dark clip is set apart (its flat RD curve turns small changes into BD
            # offsets of 40-80 %, 2026-12-03): it would fit the model alone.
            if shares and math.isfinite(dj) and skip_model.DARK_CLIP not in clip:
                rows.append((clip, arm, np.mean(shares, axis=0), dj))
    return rows


def fit_costs(rows, clips: dict, half: set[str] | None) -> np.ndarray:
    """Least-squares costs (dJ % per 1 % of the area) of `rows` in `half` (all with None)."""
    picked = [r for r in rows if half is None or clips[r[0]]["family"] in half]
    x = np.array([r[2] for r in picked])
    y = np.array([r[3] for r in picked])
    beta, *_ = np.linalg.lstsq(x, y, rcond=None)
    return beta


def pearson(a, b) -> float:
    return skip_model.pearson(list(a), list(b))


def model_report(rows, clips: dict, model: str, seed: str) -> dict:
    """The model fitted on FIT and on everything, its fit on each half and its costs."""
    families = {line["family"] for line in clips.values()}
    halves = {h: {f for f in families if half_of(f, seed) == h} for h in (FIT, CHECK)}
    beta = fit_costs(rows, clips, halves[FIT])
    out = {"columns": [str(c) for c in design_columns(model)], "fit_half": beta.tolist()}
    for name, fams in halves.items():
        picked = [r for r in rows if clips[r[0]]["family"] in fams]
        pred = [float(r[2] @ beta) for r in picked]
        real = [r[3] for r in picked]
        out[name] = {"arms": len(picked), "r": pearson(pred, real),
                     "rmse": float(np.sqrt(np.mean((np.array(pred) - real) ** 2)))
                     if picked else math.nan}
    full = fit_costs(rows, clips, None)
    rng = np.random.default_rng(0)
    fam_list = sorted(families)
    boots = []
    by_family: dict[str, list] = {}
    for r in rows:
        by_family.setdefault(clips[r[0]]["family"], []).append(r)
    for _ in range(BOOTSTRAP):
        pick = rng.choice(len(fam_list), len(fam_list))
        sample = [r for i in pick for r in by_family.get(fam_list[i], [])]
        if len(sample) > len(full):
            x = np.array([r[2] for r in sample])
            boots.append(np.linalg.lstsq(x, np.array([r[3] for r in sample]), rcond=None)[0])
    boots = np.array(boots)
    out["all"] = full.tolist()
    out["low"] = np.percentile(boots, 2.5, axis=0).tolist() if boots.size else []
    out["high"] = np.percentile(boots, 97.5, axis=0).tolist() if boots.size else []
    out["boots"] = boots
    return out


def cell_costs(beta: np.ndarray, model: str) -> np.ndarray:
    """The model's cost (dJ % per 1 % of the area) of every histogram cell."""
    return row_design(cell_bins(), model) @ beta


def predicted_on(clips: dict, model: str, beta: np.ndarray, unit: str = "area"
                 ) -> dict[str, dict]:
    """Per clip, the test's change predicted three ways: the fitted cost of its new accepts;
    the open-loop first order (their error and bits change, `skip_model.bd_offset`); the same
    weighted by each accept's realised persistence."""
    cost = cell_costs(beta, model)
    out = {}
    for clip, line in clips.items():
        measured, real, first, carried = [], [], {}, {}
        for rung, d in line["rungs"].items():
            if unit == "error":
                measured.append(float(d["hist_new_derror"] @ cost) / base_error(d) * 100)
            else:
                measured.append(float(d["hist_new"] @ cost) / float(d["blocks"]) * 100)
            if "hist_real_new" in d:
                real.append(float(d["hist_real_new_derror"] @ cost) / base_error(d) * 100
                            if unit == "error" else
                            float(d["hist_real_new"] @ cost) / float(d["blocks"]) * 100)
            sse, rate = d["frame_sse"], d["frame_bytes"]
            arms = [str(a) for a in d["log_arms"]]
            if "base" not in arms:
                continue
            error = float(np.nansum(sse[arms.index("base")]))
            bits = float(np.nansum(rate[arms.index("base")][:, 1])) * 8
            d_bits = float(d["hist_new_dbits"].sum())
            first[rung] = {"error": error, "bits": bits, "d_error":
                           float(d["hist_new_derror"].sum()), "d_bits": d_bits}
            carried[rung] = {**first[rung], "d_error": float(d["hist_new_derror_refresh"].sum())}
        out[clip] = {"measured_cost": float(np.mean(measured)),
                     "real_accepts": float(np.mean(real))
                     if len(real) == len(measured) else math.nan,
                     "first_order": skip_model.bd_offset(first),
                     "first_order_refresh": skip_model.bd_offset(carried)}
    return out


def correlations(pairs: list[tuple[str, float, float]]) -> dict:
    light = [p for p in pairs if skip_model.DARK_CLIP not in p[0]]
    return {"clips": len(pairs),
            "r": pearson([p[1] for p in light], [p[2] for p in light]),
            "r_with_dark": pearson([p[1] for p in pairs], [p[2] for p in pairs]),
            "rank_r": skip_model.spearman([p[1] for p in pairs], [p[2] for p in pairs]),
            "mean_real": float(np.mean([p[1] for p in pairs])) if pairs else math.nan,
            "mean_model": float(np.mean([p[2] for p in pairs])) if pairs else math.nan}


def report(a) -> dict:
    clips = load(a.dataset, a.codec, a.preset, a.metric)
    out: dict = {"preset": a.preset, "clips": len(clips), "metric": a.metric, "unit": a.unit}
    dj = lambda arm: {c: line["dj"].get(arm, math.nan) for c, line in clips.items()}
    null = [v for v in dj("null").values() if math.isfinite(v)]
    out["noise"] = {"null_clips": len(null), "null_mean": float(np.mean(null)),
                    "null_sd": float(np.std(null, ddof=1))}
    on, repeat = dj("on"), dj("on~null")
    both = [(c, on[c], repeat[c]) for c in clips if math.isfinite(on[c]) and
            math.isfinite(repeat[c])]
    out["ceiling"] = correlations(both)
    out["ceiling"]["sd_difference"] = float(np.std([p[1] - p[2] for p in both], ddof=1))
    print(f"{a.preset}: {len(clips)} clips. Noise floor: null arm dJ mean "
          f"{out['noise']['null_mean']:+.3f} %, sd {out['noise']['null_sd']:.3f} "
          f"({len(null)} clips)")
    print(f"  real test-on change, repeated on the null encode: r {out['ceiling']['r']:+.3f} "
          f"without the dark clip ({out['ceiling']['r_with_dark']:+.3f} with), rank "
          f"{out['ceiling']['rank_r']:+.3f}; sd of the difference "
          f"{out['ceiling']['sd_difference']:.3f}; mean on {out['ceiling']['mean_real']:+.3f}, "
          f"repeat {out['ceiling']['mean_model']:+.3f} (the ceiling of any model)")
    m1, m2, u = dj("m1"), dj("m2"), dj("u12")
    add = [(c, m1[c] + m2[c], u[c]) for c in clips
           if all(math.isfinite(v) for v in (m1[c], m2[c], u[c]))]
    out["additivity"] = correlations(add)
    if add:
        s = np.array([p[1] for p in add])
        uu = np.array([p[2] for p in add])
        out["additivity"]["slope"] = float((s @ uu) / (s @ s))
        print(f"  additivity: {len(add)} clips, union of m1 and m2 against their sum: slope "
              f"{out['additivity']['slope']:.3f}, r {out['additivity']['r_with_dark']:+.3f}; "
              f"means {s.mean():+.3f} (sum) and {uu.mean():+.3f} (union)")
    out["split"] = rate_and_error(clips)
    for arm, line in out["split"].items():
        print(f"  {arm:7} {line['encodes']:4} encodes: bytes {line['d_bytes_pct']:+.3f} %, error "
              f"{line['d_error_pct']:+.3f} % (mean over encodes, the encodes' own logs)")
    out["models"] = {}
    for model in MODELS:
        rows = clip_regressors(clips, model, a.unit)
        line = model_report(rows, clips, model, a.seed)
        boots = line.pop("boots")
        out["models"][model] = line
        print(f"  model {model}: {len(rows)} forced arms; fit half r {line[FIT]['r']:+.3f} "
              f"rmse {line[FIT]['rmse']:.3f}; check half r {line[CHECK]['r']:+.3f} rmse "
              f"{line[CHECK]['rmse']:.3f}")
        for i, column in enumerate(line["columns"]):
            lo = line["low"][i] if line["low"] else math.nan
            hi = line["high"][i] if line["high"] else math.nan
            print(f"    {column:40} {line['all'][i]:+8.3f} [{lo:+.3f}, {hi:+.3f}]")
        if model == "hypothesis":
            out["hypothesis"] = hypothesis(line, boots)
        beta = np.array(line["fit_half"])
        predicted = predicted_on(clips, model, beta, a.unit)
        out["models"][model]["validation"] = validation(clips, predicted, a.seed, on)
    return out


def rate_and_error(clips: dict) -> dict[str, dict]:
    """Per arm, the mean change against the base of the stream's bytes and of its summed
    squared error, %: whether rate control re-spends what a skip saves (bytes near 0, the
    change all in the error) or keeps it."""
    changes: dict[str, list[tuple[float, float]]] = {}
    for line in clips.values():
        for d in line["rungs"].values():
            if not d["frame_sse"].size:
                continue
            arms = [str(a) for a in d["log_arms"]]
            if "base" not in arms:
                continue
            b = arms.index("base")
            error_b = np.nansum(d["frame_sse"][b])
            bytes_b = np.nansum(d["frame_bytes"][b][:, 1])
            for i, arm in enumerate(arms):
                if arm != "base":
                    changes.setdefault(arm, []).append(
                        (100 * (np.nansum(d["frame_bytes"][i][:, 1]) / bytes_b - 1),
                         100 * (np.nansum(d["frame_sse"][i]) / error_b - 1)))
    return {arm: {"encodes": len(v), "d_bytes_pct": float(np.mean([x[0] for x in v])),
                  "d_error_pct": float(np.mean([x[1] for x in v]))}
            for arm, v in sorted(changes.items())}


def hypothesis(line: dict, boots: np.ndarray) -> dict:
    """The cost of a forced skip at the lowest SAD ratio, per moving x refines cell, with the
    bootstrap interval: the owner's hypothesis is ~0 for (static, not refined)."""
    columns = line["columns"]
    out = {}
    for moving in (0, 1):
        for refines in (0, 1):
            weights = np.zeros(len(columns))
            weights[0] = 1
            name = str((("moving", "refines"), (moving, refines)))
            if name in columns:
                weights[columns.index(name)] = 1
            value = float(np.array(line["all"]) @ weights)
            spread = boots @ weights if boots.size else np.array([math.nan])
            label = f"{'moving' if moving else 'static'}, {'refines' if refines else 'refined'}"
            out[label] = {"cost": value, "low": float(np.percentile(spread, 2.5)),
                          "high": float(np.percentile(spread, 97.5))}
            print(f"    hypothesis: {label:20} cost per 1 % area at SAD ratio <= 1: "
                  f"{value:+.3f} [{out[label]['low']:+.3f}, {out[label]['high']:+.3f}]")
    return out


def validation(clips: dict, predicted: dict, seed: str, on: dict) -> dict:
    """Each prediction of the test-on change against the real one, per half and class."""
    out = {}
    for form in ("measured_cost", "real_accepts", "first_order", "first_order_refresh"):
        pairs = [(c, on[c], predicted[c][form]) for c in clips
                 if math.isfinite(on[c]) and math.isfinite(predicted[c][form])]
        line = correlations(pairs)
        line[CHECK] = correlations([p for p in pairs
                                    if half_of(clips[p[0]]["family"], seed) == CHECK])
        line["classes"] = {k: correlations([p for p in pairs if clips[p[0]]["class"] == k])
                           for k in sorted({clips[p[0]]["class"] for p in pairs})}
        residual = [p[1] - line["mean_real"] / max(line["mean_model"], 1e-9) * p[2]
                    for p in pairs] if pairs else []
        line["residual_vs"] = residual_drivers(pairs, residual, clips)
        dark = [p for p in pairs if skip_model.DARK_CLIP in p[0]]
        line["dark"] = {p[0]: {"real": p[1], "model": p[2]} for p in dark}
        out[form] = line
        print(f"    validate {form:20} {line['clips']} clips: r {line['r']:+.3f} without the "
              f"dark clip ({line['r_with_dark']:+.3f} with), rank {line['rank_r']:+.3f}, check "
              f"half r {line[CHECK]['r']:+.3f}; means real {line['mean_real']:+.3f} model "
              f"{line['mean_model']:+.3f}; residual vs " + ", ".join(
                  f"{k} {v:+.2f}" for k, v in line["residual_vs"].items()))
    return out


def residual_drivers(pairs, residual, clips: dict) -> dict:
    """The residual's correlation with each clip property the dataset has."""
    if len(pairs) < 3:
        return {}
    props: dict[str, list] = {"new_share": [], "eligible_share": [], "static_share": []}
    for clip, *_ in pairs:
        rungs = list(clips[clip]["rungs"].values())
        props["new_share"].append(np.mean([d["hist_new"].sum() / d["blocks"] for d in rungs]))
        props["eligible_share"].append(np.mean([d["eligible"] / d["blocks"] for d in rungs]))
        props["static_share"].append(np.mean([1 - d["eligible"] / d["blocks"] for d in rungs]))
    return {k: pearson(v, residual) for k, v in props.items()}


def main(argv: list[str] | None = None) -> None:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawTextHelpFormatter)
    sub = p.add_subparsers(dest="command", required=True)
    r = sub.add_parser("report")
    r.add_argument("--dataset", type=Path, default=datasets.FORCED_SKIP_H264)
    r.add_argument("--codec", default="h264")
    r.add_argument("--preset", default="veryfast")
    r.add_argument("--seed", default="refit-2026-12-03")
    r.add_argument("--metric", choices=("j", "own"), default="j",
                   help="j: the screens' BD-J (GPU scores); own: the encodes' own squared "
                        "error and bytes (PSNR over every plane), no scoring needed")
    r.add_argument("--unit", choices=("area", "error"), default="area",
                   help="the regressors: forced share of the area, or the forced blocks' "
                        "first-order error as a share of the encode's (a closed-loop "
                        "multiplier on the open-loop error)")
    r.add_argument("--json", type=Path)
    a = p.parse_args(argv)
    out = report(a)
    if a.json:
        a.json.write_text(json.dumps(out, indent=1, default=float) + "\n")


if __name__ == "__main__":
    main()
