"""Network capacity study for the three size-model networks (owner, 2026-12-10: "consider a bigger
network, presumably the cost is minimal"): every form fitted on the same weighted resamples and
judged with whole source groups held out (folds.py), the shipped one-hidden-layer forms beside wider
and deeper ones. Each form's encoder-side cost is reported in multiply-adds per evaluation.

    python3 eval/learned/size_model/capacity_study.py TABLE --part key|stage1|stage2 [--json OUT]

key:    first keys; forms (8,) (16,) (32,) (16,16) (32,32) (64,32), weight decay 1e-4 and 1e-3.
stage1: inter forms (16,) (32,) (64,) (32,32) (64,32) (128,64), stage 2 the shipped (8,).
stage2: stage 1 at --stage1 (default (64,32)), stage 2 forms (8,) (16,) (16,16).
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

import numpy as np
import pandas as pd

sys.path.insert(0, str(Path(__file__).resolve().parent))
import refit as R  # noqa: E402
import spec  # noqa: E402
from folds import FOLDS  # noqa: E402

KEY_FORMS = [(8,), (16,), (32,), (16, 16), (32, 32), (64, 32)]
#: --wide: the key net is evaluated once per key (24 bisection rounds), so larger forms cost little.
KEY_WIDE_FORMS = [(64, 32), (128, 64), (128, 64, 32), (256, 128)]
STAGE1_FORMS = [(16,), (32,), (64,), (32, 32), (64, 32), (128, 64)]
STAGE2_FORMS = [(8,), (16,), (16, 16)]
DECAYS = (1e-4, 1e-3)
WIDE = "--wide" in sys.argv


def stats(e: np.ndarray) -> str:
    a = np.abs(e)
    return (f"med {np.median(a):.3f} p90 {np.percentile(a, 90):.2f} >2x {100 * np.mean(e > np.log(2)):4.1f}% "
            f"bias {np.median(e):+.3f}")


def macs(hidden: tuple[int, ...], inputs: int) -> int:
    sizes = [inputs, *hidden, 1]
    return int(sum(a * b for a, b in zip(sizes, sizes[1:])))


def key_study(table: Path) -> dict:
    cols = ["cond", "clip", "family", "codec", "preset", "T", "rung", "kbps", "w", "h", "fps", "frame", "type",
            "pkind", "first_step", "first_bits", "forecast", "cell_sd", "source", "set", "kind", "option"]
    d = pd.read_csv(table, usecols=cols, low_memory=False)
    d = d[(d.type == "Key") & (d.pkind != "periodic_key") & d.cell_sd.notna() & (d.cond != "C")].reset_index(drop=True)
    d["px"] = d.w * d.h
    d["y"] = np.log(d.first_bits.clip(lower=8) / d.px)
    d["origin"] = "new"
    d["fold"] = d["family"].astype(str).map(R.fold_of)
    X, y, w = spec.key_inputs(d), d.y.to_numpy(), R.weights(d)
    small = (d.w * d.h <= 416 * 240).to_numpy()
    stream = ~d.cond.isin(["K", "K2"]).to_numpy()
    state = d["clip"].astype(str) + "|" + d["codec"] + "|" + d["preset"]
    ls = np.log(d["first_step"].to_numpy())
    groups = [idx for idx in d.groupby(state).indices.values() if len(idx) >= 2]
    out = {}

    def slope_error(p):
        errs = []
        for idx in groups:
            lo, hi = idx[np.argmin(ls[idx])], idx[np.argmax(ls[idx])]
            if ls[hi] - ls[lo] >= 0.5:
                errs.append(((p[hi] - p[lo]) - (y[hi] - y[lo])) / (ls[hi] - ls[lo]))
        return float(np.median(np.abs(errs)))
    ship = spec.load_rs(R.SHIPPED / "key_weights.rs", "KEY_")(X)
    key_forms = KEY_WIDE_FORMS if WIDE else KEY_FORMS
    forms = [("shipped(ref)", None, None)] + [(f"{h} wd{wd:g}", h, wd) for h in key_forms for wd in DECAYS]
    for name, h, wd in forms:
        if h is None:
            p = ship
        else:
            p = np.full(len(d), np.nan)
            for f in range(FOLDS):
                m = d.fold.to_numpy() == f
                idx = R.resample(np.where(~m, w, 0), R.KEY_FIT_ROWS, 100 + f)
                p[m] = spec.DeepNet(h, weight_decay=wd).fit(X[idx], y[idx]).predict(X[m])
        e = y - p
        row = {"stream first keys, encode size": stats(e[stream & ~small]), "all, encode size": stats(e[~small]),
               "small": stats(e[small]), "slope |err|": f"{slope_error(p):.3f}",
               "macs": macs(h, X.shape[1]) if h else macs((8,), X.shape[1])}
        out[name] = row
        print(f"{name:22s} " + " | ".join(f"{k}: {v}" for k, v in row.items()), flush=True)
    return out


def inter_study(table: Path, part: str, stage1_form: tuple[int, ...]) -> dict:
    d = R.load(table, coverage=False)
    rows = R.inter_rows(d)
    rows = rows[(rows.origin == R.FITTED).to_numpy()].reset_index(drop=True)
    X1 = spec.stage1_inputs(rows)
    w, fold, y = R.weights(rows), rows.fold.to_numpy(), rows.y.to_numpy()
    rows["dkind"] = R.dataset_kind(rows)
    rows["size"] = np.where(rows.w * rows.h <= 416 * 240, "small", "encode size")
    forms = ([(h, (8,)) for h in STAGE1_FORMS] if part == "stage1"
             else [(stage1_form, h) for h in STAGE2_FORMS])
    out = {}
    for h1, h2 in forms:
        p = np.full(len(rows), np.nan)
        for k in range(FOLDS):
            train = fold != k
            idx = R.resample(np.where(train, w, 0), R.FIT_ROWS, seed=k)
            n1 = spec.DeepNet(h1).fit(X1[idx], y[idx])
            F = spec.ema_full(rows, n1.predict(X1))
            X2 = spec.stage2_inputs(rows, F, y - F)
            n2 = spec.DeepNet(h2).fit(X2[idx], (y - F)[idx])
            test = fold == k
            sub = rows[test].reset_index(drop=True)
            Ft = spec.ema_full(sub, n1.predict(X1[test]))
            p[test] = Ft + n2.predict(spec.stage2_inputs(sub, Ft, sub.y.to_numpy() - Ft))
        e = y - p
        name = f"stage1 {h1} stage2 {h2}"
        row = {"all": stats(e), "macs stage1": macs(h1, X1.shape[1]), "macs stage2": macs(h2, 12)}
        for col in ("pkind", "codec", "dkind", "size"):
            row[col] = {str(g): stats(e[idx]) for g, idx in rows.groupby(col).indices.items()}
        out[name] = row
        print(f"{name}: all {row['all']} | macs {row['macs stage1']} + {row['macs stage2']} | refinement "
              f"{row['pkind'].get('refinement')} | small {row['size'].get('small')}", flush=True)
    return out


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("table", type=Path)
    ap.add_argument("--part", choices=("key", "stage1", "stage2"), required=True)
    ap.add_argument("--stage1", default="64,32")
    ap.add_argument("--json", type=Path)
    ap.add_argument("--wide", action="store_true")
    a = ap.parse_args()
    if a.part == "key":
        out = key_study(a.table)
    else:
        out = inter_study(a.table, a.part, tuple(int(v) for v in a.stage1.split(",")))
    if a.json:
        a.json.write_text(json.dumps(out, indent=1) + "\n")


if __name__ == "__main__":
    main()
