"""Monotone-in-step size networks (2026-12-10): the refit networks rose with the step on most rows
(the shipped stage 1 on 40 %), which breaks the level solve's and the key retries' inversion. Forms
judged on two held-out folds: unconstrained, a monotonicity penalty, and monotone by construction
(sign-constrained step weights, non-negative later layers); the error tables as refit.py and the
share of rows whose forecast rises anywhere over the encoder's step sweep.

    python3 eval/learned/size_model/monotone_study.py TABLE --part key|stage1
"""

from __future__ import annotations

import argparse
import sys
from pathlib import Path

import numpy as np
import pandas as pd

sys.path.insert(0, str(Path(__file__).resolve().parent))
import refit as R  # noqa: E402
import spec  # noqa: E402

FOLDS_USED = tuple(int(v) for v in __import__("os").environ.get("NC_FOLDS", "0,1").split(","))
SWEEP = np.linspace(0.69, 6.5, 60)


def stats(e):
    a = np.abs(e)
    return f"med {np.median(a):.3f} p90 {np.percentile(a, 90):.2f} >2x {100 * np.mean(e > np.log(2)):4.1f}% bias {np.median(e):+.3f}"


def rises_stage1(predict, X):
    P = []
    H = X[:, spec.S1_NAMES.index("hist0"):spec.S1_NAMES.index("hist0") + 8]
    i_step, i_ratio = spec.S1_NAMES.index("ln_step"), spec.S1_NAMES.index("ln_ref_step_ratio")
    i_below = spec.S1_NAMES.index(f"below_step_{spec.ZS_SHIFTS[0]}")
    for g in SWEEP:
        Xg = X.copy()
        Xg[:, i_ratio] = np.where(X[:, i_ratio] != 0, X[:, i_ratio] + X[:, i_step] - g, 0)
        Xg[:, i_step] = g
        for k, j in enumerate(spec.ZS_SHIFTS):
            Xg[:, i_below + k] = spec.below(H, np.exp(g) / 2 ** j)
        P.append(predict(Xg))
    d = np.diff(np.array(P).T, axis=1)
    return 100 * (d > 1e-6).any(axis=1).mean(), float(d.max())


def rises_key(predict, X):
    P = []
    for g in SWEEP:
        Xg = X.copy()
        Xg[:, 0] = g
        P.append(predict(Xg))
    d = np.diff(np.array(P).T, axis=1)
    return 100 * (d > 1e-6).any(axis=1).mean(), float(d.max())


def forms(kind):
    signs = spec.stage1_signs() if kind == "stage1" else spec.key_signs()
    shift = spec.stage1_coarser if kind == "stage1" else spec.key_coarser
    hidden = (16,) if kind == "stage1" else (64, 32)
    wd = 1e-4 if kind == "stage1" else 1e-3
    weight = float(__import__("os").environ.get("NC_MONOTONE_WEIGHT", 30))
    out = {f"penalty x{weight:g}": lambda: spec.DeepNet(hidden, weight_decay=wd, monotone=shift, monotone_weight=weight),
           "by construction": lambda: spec.DeepNet(hidden, weight_decay=wd, signs=signs)}
    if __import__("os").environ.get("NC_PENALTY_ONLY"):
        out = {k: v for k, v in out.items() if k.startswith("penalty")}
    if kind == "stage1" and not __import__("os").environ.get("NC_PENALTY_ONLY"):
        out["by construction 64x32"] = lambda: spec.DeepNet((64, 32), weight_decay=wd, signs=signs)
    return out


def key_part(table):
    cols = ["cond", "clip", "family", "codec", "preset", "T", "rung", "kbps", "w", "h", "fps", "frame", "type",
            "pkind", "first_step", "first_bits", "forecast", "cell_sd", "source", "set", "kind", "option"]
    d = pd.read_csv(table, usecols=cols, low_memory=False)
    d = d[(d.type == "Key") & (d.pkind != "periodic_key") & d.cell_sd.notna() & (d.cond != "C")].reset_index(drop=True)
    d["px"], d["origin"] = d.w * d.h, "new"
    d["y"] = np.log(d.first_bits.clip(lower=8) / d.px)
    d["fold"] = d["family"].astype(str).map(R.fold_of)
    X, y, w = spec.key_inputs(d), d.y.to_numpy(), R.weights(d)
    small = (d.w * d.h <= 416 * 240).to_numpy()
    stream = ~d.cond.isin(["K", "K2"]).to_numpy()
    test = np.isin(d.fold.to_numpy(), FOLDS_USED)
    for name, make in forms("key").items():
        p = np.full(len(d), np.nan)
        nets = []
        for f in FOLDS_USED:
            m = d.fold.to_numpy() == f
            idx = R.resample(np.where(~m, w, 0), R.KEY_FIT_ROWS, 100 + f)
            net = make().fit(X[idx], y[idx])
            p[m] = net.predict(X[m])
            nets.append(net)
        e = y - p
        share, worst = rises_key(nets[0].predict, X[test][:2000])
        print(f"{name:22s} stream {stats(e[test & stream & ~small])} | all encode {stats(e[test & ~small])} | small "
              f"{stats(e[test & small])} | rows rising {share:.1f}% worst {worst:+.4f}", flush=True)


def stage1_part(table):
    d = R.load(table, coverage=False)
    rows = R.inter_rows(d)
    rows = rows[(rows.origin == R.FITTED).to_numpy()].reset_index(drop=True)
    X1, y, w, fold = spec.stage1_inputs(rows), rows.y.to_numpy(), R.weights(rows), rows.fold.to_numpy()
    for name, make in forms("stage1").items():
        p = np.full(len(rows), np.nan)
        nets = []
        for k in FOLDS_USED:
            idx = R.resample(np.where(fold != k, w, 0), R.FIT_ROWS, seed=k)
            n1 = make().fit(X1[idx], y[idx])
            F = spec.ema_full(rows, n1.predict(X1))
            X2 = spec.stage2_inputs(rows, F, y - F)
            n2 = spec.stage2_net().fit(X2[idx], (y - F)[idx])
            test = fold == k
            sub = rows[test].reset_index(drop=True)
            Ft = spec.ema_full(sub, n1.predict(X1[test]))
            p[test] = Ft + n2.predict(spec.stage2_inputs(sub, Ft, sub.y.to_numpy() - Ft))
            nets.append(n1)
        test = np.isin(fold, FOLDS_USED)
        e = y - p
        ref = test & (rows.pkind == "refinement").to_numpy()
        sample = X1[test][np.random.default_rng(0).choice(test.sum(), 2000, replace=False)]
        share, worst = rises_stage1(nets[0].predict, sample)
        print(f"{name:22s} all {stats(e[test])} | refinement {stats(e[ref])} | rows rising {share:.1f}% worst {worst:+.4f}",
              flush=True)


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("table", type=Path)
    ap.add_argument("--part", choices=("key", "stage1"), required=True)
    a = ap.parse_args()
    (key_part if a.part == "key" else stage1_part)(a.table)


if __name__ == "__main__":
    main()
