"""Model-form study for the learned structure choice on the structure-and-size capture's labels
(owner, 2026-12-10: "experiment with the model training / structure to fix this"): every form judged
the same way, with whole source groups held out (the shared folds, size_model/folds.py).

    ~/nanocodec-data/venv-layer-study/bin/python eval/learned/structure_form_study.py CAPTURE_DIR \
        [--cache ROWS.parquet] [--forms a,b,...] [--json OUT]

Judge (the same for every form and the two reference lines): per decision row the form ranks the
options its cell labelled (F and the two sampled options; F and Fd2 on a flat-only preset) and the
row realises the cell's label of its top option: score = quality + k x instruction change, both
against F (%; lower is better). Ranking within the labelled options compares forms on the same
known values; the full-menu choice (which may fall on an option a cell did not label) is reported
beside it as the share of decisions landing on a labelled option. References: always-F (0) and the
oracle (each cell's best labelled option). "Gap closed" = form value / oracle value. Spread: the
value per fold (each fold's held-out rows), its mean and sd across the 5 folds.

Forms:
  abs       per-option quality and instruction trees on absolute labels (against the anchor), F
            included: the form the shipped table had;
  contrast  per-option trees on deltas against F (quality and instructions), F = 0 (the trainer's);
  costtab   quality-delta trees per option, instruction delta from a codec x preset x option median
            table (the k multiply then separates presets exactly);
  costtab_k costtab with the row's k, codec and preset speed as extra tree inputs (quality side);
  joint     one tree model per side over all options, the option one-hot as inputs (shared
            structure across options), deltas against F; cost from the table;
  nn        a small network: shared trunk on the sf_* inputs + codec one-hot + k, one head per option
            for the quality delta (masked loss on the labelled options); cost from the table;
  <form>@dD/mM/eE  depth / min child weight / eta variations.
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

import numpy as np
import pandas as pd
import xgboost as xgb

HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE.parent), str(HERE / "size_model"), str(HERE)]
import structure_capture_train as T  # noqa: E402
from folds import FOLDS  # noqa: E402

OPTS = T.OPTIONS
NON_F = OPTS[1:]


def load(capture: Path, cache: Path | None) -> tuple[pd.DataFrame, list[dict], list[str]]:
    names = __import__("re").findall(r'"(sf_[a-z0-9_]+)"', T.NAMES_SOURCE.read_text())
    cs, _ = T.cells(capture, json.loads((Path.home() / "nanocodec-data/scratch/size-model-refit/layers_offered.json").read_text()))
    if cache and cache.exists() and json.loads(cache.with_suffix(".json").read_text())["cells"] == len(cs):
        d = pd.read_parquet(cache)
        meta = json.loads(cache.with_suffix(".json").read_text())
        for c, extra in zip(cs, meta["extra"]):
            c.update(extra)
    else:
        d = T.rows(cs, names, T.front_k())
        if cache:
            d.to_parquet(cache)
            cache.with_suffix(".json").write_text(json.dumps(
                {"cells": len(cs), "extra": [{"repeat": c.get("repeat", False), "static": c.get("static", float("nan"))}
                                             for c in cs]}))
    d["codec"] = [cs[i]["codec"] for i in d["cell"]]
    d["preset"] = [cs[i]["preset"] for i in d["cell"]]
    speed = {p: i for c, lad in T.LADDER.items() for i, p in enumerate(lad)}
    d["speed_rank"] = d["preset"].map(speed).astype(float)
    return d, cs, names


# ------------------------------------------------------------------------------------- cost table

def cost_table(d: pd.DataFrame, train: np.ndarray) -> dict:
    """Median instruction delta against F per codec x preset x option on the training rows (one
    value per cell, not per decision)."""
    cells = d[train].drop_duplicates("cell")
    out = {}
    for o in NON_F:
        g = cells[cells[f"c:{o}"].notna()].groupby(["codec", "preset"])[f"c:{o}"].median()
        out[o] = g.to_dict()
        out[(o, "codec")] = cells[cells[f"c:{o}"].notna()].groupby("codec")[f"c:{o}"].median().to_dict()
    return out


def table_cost(d: pd.DataFrame, tab: dict) -> np.ndarray:
    out = np.zeros((len(d), len(OPTS)))
    keys = list(zip(d["codec"], d["preset"]))
    for j, o in enumerate(NON_F, start=1):
        out[:, j] = [tab[o].get(k, tab[(o, "codec")].get(k[0], 0.0)) for k in keys]
    return out


def cost_variance_explained(d: pd.DataFrame) -> dict:
    """How much of the per-cell instruction delta's variance the codec x preset x option table
    explains (held out by fold)."""
    out = {}
    for o in NON_F:
        cells = d.drop_duplicates("cell")
        cells = cells[cells[f"c:{o}"].notna()]
        pred = np.zeros(len(cells))
        for k in range(FOLDS):
            tab = cost_table(d, (d["fold"] != k).to_numpy())
            m = (cells["fold"] == k).to_numpy()
            pred[m] = table_cost(cells[m], tab)[:, OPTS.index(o)]
        y = cells[f"c:{o}"].to_numpy()
        out[o] = {"cells": int(len(y)), "r2": float(1 - np.var(y - pred) / np.var(y)), "resid_sd": float(np.std(y - pred)),
                  "sd": float(np.std(y))}
    return out


# ------------------------------------------------------------------------------------- forms

def xgb_params(depth=3, mcw=20, eta=0.08):
    return {**T.PARAMS, "max_depth": depth, "min_child_weight": mcw, "eta": eta}


def fit_trees(x, y, w, params, trees=T.TREES):
    return xgb.train(params, xgb.DMatrix(x, label=y, weight=w, missing=np.nan), trees)


def form_contrast(d, names, train, test, params, cost="trees", extra=()):
    cols = list(names) + list(extra)
    x = d[cols].to_numpy(np.float32)
    w = d["weight"].to_numpy()
    out = np.zeros((test.sum(), len(OPTS)))
    tab = cost_table(d, train) if cost == "table" else None
    tc = table_cost(d[test], tab) if tab else None
    xt = xgb.DMatrix(x[test], missing=np.nan)
    k = d["k"].to_numpy()[test]
    for j, o in enumerate(NON_F, start=1):
        m = train & d[f"q:{o}"].notna().to_numpy()
        q = fit_trees(x[m], d[f"q:{o}"].to_numpy()[m], w[m], params).predict(xt)
        if cost == "trees":
            c = fit_trees(x[m], d[f"c:{o}"].to_numpy()[m], w[m], params).predict(xt)
        else:
            c = tc[:, j]
        out[:, j] = q + k * c
    return out


def form_abs(d, names, train, test, params, extra=()):
    """Absolute per-option labels (against the anchor at the rung): F's own trees too."""
    x = d[list(names) + list(extra)].to_numpy(np.float32)
    w = d["weight"].to_numpy()
    xt = xgb.DMatrix(x[test], missing=np.nan)
    k = d["k"].to_numpy()[test]
    out = np.zeros((test.sum(), len(OPTS)))
    for j, o in enumerate(OPTS):
        qa, ca = d[f"qa:{o}"].to_numpy(), d[f"ca:{o}"].to_numpy()
        m = train & ~np.isnan(qa)
        out[:, j] = fit_trees(x[m], qa[m], w[m], params).predict(xt) + k * fit_trees(x[m], ca[m], w[m], params).predict(xt)
    return out


def form_joint(d, names, train, test, params):
    """One quality model across options (option one-hot as inputs); cost from the table."""
    x = d[names + ["k", "speed_rank"]].to_numpy(np.float32)
    w = d["weight"].to_numpy()
    rows_x, rows_y, rows_w = [], [], []
    for j, o in enumerate(NON_F, start=1):
        m = train & d[f"q:{o}"].notna().to_numpy()
        oh = np.zeros((m.sum(), len(NON_F)), np.float32)
        oh[:, j - 1] = 1
        rows_x.append(np.hstack([x[m], oh])); rows_y.append(d[f"q:{o}"].to_numpy()[m]); rows_w.append(w[m])
    model = fit_trees(np.vstack(rows_x), np.concatenate(rows_y), np.concatenate(rows_w), params, trees=2 * T.TREES)
    tab = cost_table(d, train)
    tc = table_cost(d[test], tab)
    k = d["k"].to_numpy()[test]
    out = np.zeros((test.sum(), len(OPTS)))
    for j in range(1, len(OPTS)):
        oh = np.zeros((test.sum(), len(NON_F)), np.float32)
        oh[:, j - 1] = 1
        out[:, j] = model.predict(xgb.DMatrix(np.hstack([x[test], oh]), missing=np.nan)) + k * tc[:, j]
    return out


def form_nn_abs(d, names, train, test, seed=0, hidden=32, epochs=40):
    """Shared trunk + per-option heads for the absolute quality and instruction labels (F included,
    masked loss on the labelled options); score = quality + k x instructions."""
    import torch
    torch.manual_seed(seed)
    codecs = sorted(d["codec"].unique())
    x = d[names].to_numpy(np.float32)
    lo, hi = np.nanpercentile(x[train], 1, 0), np.nanpercentile(x[train], 99, 0)
    x = np.clip(x, lo, hi)
    mu, sd = np.nanmean(x[train], 0), np.nanstd(x[train], 0) + 1e-6
    x = np.nan_to_num((x - mu) / sd)
    oh = np.stack([(d["codec"] == c).to_numpy(np.float32) for c in codecs], 1)
    xk = np.hstack([x, oh, d[["k", "speed_rank"]].to_numpy(np.float32) / [1.0, 5.0]]).astype(np.float32)
    y = np.hstack([d[[f"qa:{o}" for o in OPTS]].to_numpy(np.float32),
                   d[[f"ca:{o}" for o in OPTS]].to_numpy(np.float32) / 10.0])
    mask = ~np.isnan(y)
    y = np.nan_to_num(y)
    w = d["weight"].to_numpy(np.float32)
    net = torch.nn.Sequential(torch.nn.Linear(xk.shape[1], hidden), torch.nn.ReLU(),
                              torch.nn.Linear(hidden, hidden), torch.nn.ReLU(), torch.nn.Linear(hidden, 2 * len(OPTS)))
    opt = torch.optim.Adam(net.parameters(), lr=3e-3, weight_decay=1e-4)
    X, Y, M, W = (torch.tensor(a[train]) for a in (xk, y, mask.astype(np.float32), w))
    W = W / W.mean()
    for _ in range(epochs):
        perm = torch.randperm(len(X))
        for s0 in range(0, len(X), 4096):
            b = perm[s0:s0 + 4096]
            err = (net(X[b]) - Y[b]) * M[b]
            loss = (torch.nn.functional.huber_loss(err, torch.zeros_like(err), delta=5.0, reduction="none").sum(1) * W[b]).mean()
            opt.zero_grad(); loss.backward(); opt.step()
    with torch.no_grad():
        out = net(torch.tensor(xk[test])).numpy()
    return out[:, :len(OPTS)] + d["k"].to_numpy()[test, None] * 10.0 * out[:, len(OPTS):]


def form_nn(d, names, train, test, seed=0, hidden=32, epochs=40):
    """Shared trunk + per-option heads for the quality delta (masked loss); cost from the table."""
    import torch
    torch.manual_seed(seed)
    codecs = sorted(d["codec"].unique())
    x = d[names].to_numpy(np.float32)
    lo, hi = np.nanpercentile(x[train], 1, 0), np.nanpercentile(x[train], 99, 0)
    x = np.clip(x, lo, hi)
    mu, sd = np.nanmean(x[train], 0), np.nanstd(x[train], 0) + 1e-6
    x = np.nan_to_num((x - mu) / sd)
    oh = np.stack([(d["codec"] == c).to_numpy(np.float32) for c in codecs], 1)
    xk = np.hstack([x, oh, d[["k", "speed_rank"]].to_numpy(np.float32) / [1.0, 5.0]]).astype(np.float32)
    y = d[[f"q:{o}" for o in NON_F]].to_numpy(np.float32)
    mask = ~np.isnan(y)
    y = np.nan_to_num(y)
    w = d["weight"].to_numpy(np.float32)
    net = torch.nn.Sequential(torch.nn.Linear(xk.shape[1], hidden), torch.nn.ReLU(),
                              torch.nn.Linear(hidden, hidden), torch.nn.ReLU(), torch.nn.Linear(hidden, len(NON_F)))
    opt = torch.optim.Adam(net.parameters(), lr=3e-3, weight_decay=1e-4)
    X, Y, M, W = (torch.tensor(a[train]) for a in (xk, y, mask.astype(np.float32), w))
    W = W / W.mean()
    n = len(X)
    for _ in range(epochs):
        perm = torch.randperm(n)
        for s in range(0, n, 4096):
            b = perm[s:s + 4096]
            err = (net(X[b]) - Y[b]) * M[b]
            loss = (torch.nn.functional.huber_loss(err, torch.zeros_like(err), delta=5.0, reduction="none").sum(1) * W[b]).mean()
            opt.zero_grad(); loss.backward(); opt.step()
    with torch.no_grad():
        q = net(torch.tensor(xk[test])).numpy()
    tc = table_cost(d[test], cost_table(d, train))
    out = np.zeros((test.sum(), len(OPTS)))
    out[:, 1:] = q + d["k"].to_numpy()[test, None] * tc[:, 1:]
    return out


# ------------------------------------------------------------------------------------- judge

def judge(d: pd.DataFrame, cs: list[dict], pred: np.ndarray) -> dict:
    labels = d[[f"s:{o}" for o in OPTS]].to_numpy().copy()
    labels[:, 0] = 0.0
    labelled = ~np.isnan(labels)
    choice = np.where(labelled, pred, np.inf).argmin(1)
    real = labels[np.arange(len(d)), choice]
    full = np.where(T.offered(d, cs), pred, np.inf).argmin(1)
    oracle = np.nanmin(labels, 1)
    w = d["weight"].to_numpy()
    fold = d["fold"].to_numpy()
    folds = [float(np.average(real[fold == k], weights=w[fold == k])) for k in range(FOLDS)]
    strata = T.strata(d, cs)
    per = {}
    for name, m in strata.items():
        if len(np.unique(d["cell"].to_numpy()[m])) >= 15:
            per[name] = {"value": float(np.average(real[m], weights=w[m])), "oracle": float(np.average(oracle[m], weights=w[m])),
                         "cells": int(len(np.unique(d["cell"].to_numpy()[m])))}
    return {"value": float(np.average(real, weights=w)), "oracle": float(np.average(oracle, weights=w)),
            "fold_mean": float(np.mean(folds)), "fold_sd": float(np.std(folds)),
            "full_menu_on_labelled": float(np.average(labelled[np.arange(len(d)), full], weights=w)),
            "layered_full": {p: float(np.average(np.isin(full[m], [2, 3, 4, 5]), weights=w[m]))
                             for p, m in ((n.removeprefix("preset "), mm) for n, mm in strata.items() if n.startswith("preset "))},
            "strata": per}


def held_out(form, d, names, cs) -> np.ndarray:
    fold = d["fold"].to_numpy()
    pred = np.zeros((len(d), len(OPTS)))
    for k in range(FOLDS):
        pred[fold == k] = form(fold != k, fold == k)
    return pred


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("capture", type=Path)
    ap.add_argument("--cache", type=Path)
    ap.add_argument("--forms", default="abs,contrast,costtab,costtab_k,joint,nn")
    ap.add_argument("--json", type=Path)
    a = ap.parse_args()
    d, cs, names = load(a.capture, a.cache)
    # absolute labels for the `abs` form: option against the anchor (quality) and instructions
    for o in OPTS:
        d[f"qa:{o}"] = np.nan
        d[f"ca:{o}"] = np.nan
    for i, c in enumerate(cs):
        if "qa" in c:
            m = (d["cell"] == i).to_numpy()
            for o, v in c["qa"].items():
                d.loc[m, f"qa:{o}"] = v
                d.loc[m, f"ca:{o}"] = c["ca"][o]
    print(f"{len(cs)} cells, {d['cell'].nunique()} with decisions, {len(d)} rows")
    print("cost table (codec x preset x option median, held out): " + json.dumps(
        {o: {k: round(v, 3) for k, v in s.items()} for o, s in cost_variance_explained(d).items()}))
    forms = {}
    for spec in a.forms.split(","):
        base, _, var = spec.partition("@")
        p = {"depth": 3, "mcw": 20, "eta": 0.08}
        for part in filter(None, var.split("/")):
            p[{"d": "depth", "m": "mcw", "e": "eta"}[part[0]]] = float(part[1:]) if part[0] == "e" else int(part[1:])
        params = xgb_params(**p)
        forms[spec] = {
            "abs": lambda tr, te, params=params: form_abs(d, names, tr, te, params),
            "abs_k": lambda tr, te, params=params: form_abs(d, names, tr, te, params, extra=("k", "speed_rank")),
            "nn_abs": lambda tr, te: form_nn_abs(d, names, tr, te),
            "contrast": lambda tr, te, params=params: form_contrast(d, names, tr, te, params),
            "costtab": lambda tr, te, params=params: form_contrast(d, names, tr, te, params, cost="table"),
            "costtab_k": lambda tr, te, params=params: form_contrast(d, names, tr, te, params, cost="table",
                                                                       extra=("k", "speed_rank")),
            "joint": lambda tr, te, params=params: form_joint(d, names, tr, te, params),
            "nn": lambda tr, te: form_nn(d, names, tr, te),
        }[base]
    results = {"always_F": judge(d, cs, np.where(np.arange(len(OPTS)) == 0, -1.0, 0.0) * np.ones((len(d), 1)))}
    for name, form in forms.items():
        results[name] = judge(d, cs, held_out(form, d, names, cs))
        r = results[name]
        print(f"{name:22s} value {r['value']:+.3f} (folds {r['fold_mean']:+.3f} sd {r['fold_sd']:.3f}) oracle {r['oracle']:+.3f} "
              f"gap closed {r['value'] / r['oracle']:.2f}  full-menu on labelled {r['full_menu_on_labelled']:.2f}", flush=True)
    if a.json:
        a.json.write_text(json.dumps(results, indent=1) + "\n")


if __name__ == "__main__":
    main()
