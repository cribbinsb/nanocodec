#!/usr/bin/env python3
"""Step 3 of the layer-decision feature study (docs/handoff/layer-decision-model.md, "Feature
study"): how well can a complex model with every non-leaky feature decide L1T3 against flat?

    python3 eval/learned/layer_study_ceiling.py STUDY_DIR CODEC-PRESET [...] --rank RANK.csv

Held out by source family (5 folds; one model over the given codec/presets, the codec not an
input). Each model predicts the block's cost c (negative: layer); the policy layers where the
prediction is below zero with layer_fit's hysteresis (the toggle cost). Scored per codec/preset
with layer_fit.policy_cost: open loop and the realised estimate (0.57 x the quality gain, the
CPU in full, 0.5 per change of decision), against always flat, plus the difference to main's
rule (A's own decisions from its capture) with a bootstrap interval over clips.
Targets: the block (4 mini-GOPs); the clip (every block of a clip-rung labelled with the
clip-rung's mean block cost: a slowly varying decision); feature sets: the current inputs
(structure log + context), + source temporal distance, + coded, everything non-leaky.
"""

from __future__ import annotations

import argparse
import sys
from pathlib import Path

import numpy as np
import pandas as pd

REPO = Path(__file__).resolve().parents[2]
sys.path[:0] = [str(REPO / "tools" / "dev"), str(REPO / "eval" / "learned")]
import layer_fit  # noqa: E402
from layer_study_rank import ID, family_of, folds, load  # noqa: E402


def xgb_model(depth=6, n=800):
    import xgboost as xgb
    return xgb.XGBRegressor(n_estimators=n, max_depth=depth, learning_rate=0.03, subsample=0.8,
                            colsample_bytree=0.3, min_child_weight=50, device="cuda",
                            tree_method="hist")


def rf_model():
    from sklearn.ensemble import RandomForestRegressor
    return RandomForestRegressor(n_estimators=300, min_samples_leaf=40, max_features=0.2,
                                 n_jobs=8, random_state=0)


class MLP:
    """A wide MLP (2 x 512, dropout) on standardised, median-filled inputs (GPU)."""

    def __init__(self, epochs=60):
        self.epochs = epochs

    def fit(self, x, y):
        import torch
        self.med = np.nanmedian(x, 0)
        x = np.where(np.isfinite(x), x, self.med)
        self.mu, self.sd = x.mean(0), x.std(0) + 1e-6
        xt = torch.tensor((x - self.mu) / self.sd, dtype=torch.float32, device="cuda")
        yt = torch.tensor(y, dtype=torch.float32, device="cuda")
        d = xt.shape[1]
        self.net = torch.nn.Sequential(
            torch.nn.Linear(d, 512), torch.nn.GELU(), torch.nn.Dropout(0.3),
            torch.nn.Linear(512, 512), torch.nn.GELU(), torch.nn.Dropout(0.3),
            torch.nn.Linear(512, 1)).cuda()
        opt = torch.optim.AdamW(self.net.parameters(), 1e-3, weight_decay=1e-3)
        n = len(xt)
        for _ in range(self.epochs):
            perm = torch.randperm(n, device="cuda")
            for i in range(0, n, 512):
                b = perm[i:i + 512]
                loss = torch.nn.functional.huber_loss(self.net(xt[b])[:, 0], yt[b], delta=5.0)
                opt.zero_grad()
                loss.backward()
                opt.step()
        return self

    def predict(self, x):
        import torch
        x = np.where(np.isfinite(x), x, self.med)
        with torch.no_grad():
            self.net.eval()
            xt = torch.tensor((x - self.mu) / self.sd, dtype=torch.float32, device="cuda")
            return self.net(xt)[:, 0].cpu().numpy()


def predict_folds(d, cols, target, make) -> np.ndarray:
    fold = folds(d.family)
    x = d[cols].astype(np.float32).values
    y = target.astype(np.float32)
    p = np.zeros(len(d))
    for k in range(5):
        m = make()
        m.fit(x[fold != k], y[fold != k])
        p[fold == k] = m.predict(x[fold == k])
    return p


def score(d: pd.DataFrame, chosen: np.ndarray, ref: np.ndarray) -> dict:
    """Per codec/preset: open loop, realised and realised minus `ref`'s, 95 % over clips."""
    out = {}
    for cp, g in d.groupby("cp"):
        idx = g.index.values
        k = g.k.iloc[0]
        open_loop, real = layer_fit.policy_cost(g, chosen[idx], k)
        _, real_ref = layer_fit.policy_cost(g, ref[idx], k)
        diff = (real - real_ref).values
        lo, hi = layer_fit.bootstrap(diff)
        out[cp] = (open_loop.mean(), real.mean(), diff.mean(), lo, hi, chosen[idx].mean())
    return out


def main() -> None:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawTextHelpFormatter)
    p.add_argument("study", type=Path)
    p.add_argument("cps", nargs="+")
    p.add_argument("--rank", type=Path, required=True, help="layer_study_rank.py --out CSV")
    p.add_argument("--models", default="xgb,rf,mlp")
    a = p.parse_args()
    parts = []
    for cp in a.cps:
        g = load(a.study, cp, "A")
        codec, preset = cp.split("-", 1)
        g["k"] = layer_fit.front_k(codec, preset)
        parts.append(g)
    d = pd.concat(parts, ignore_index=True).sort_values(["cp", "clip", "rung", "mg"]) \
        .reset_index(drop=True)
    d["window"] = d.mg
    rank = pd.read_csv(a.rank)
    clean = [c for c in rank.feature[~rank.leaky] if c in d]
    sets = {
        "current inputs": [c for c in clean if c.startswith("st_") or c in ("bpp", "log_pixels", "fps")],
    }
    sets["+ source d=1/2/4"] = sets["current inputs"] + [c for c in clean if c.startswith("src_")]
    sets["all non-leaky"] = clean
    # A's own decision for the block: whether its first mini-GOP was layered (the next
    # decision's history)
    a_dec = d.groupby(["cp", "clip", "rung"]).hist_layered_now.shift(-1).fillna(0).values
    flat = np.zeros(len(d))
    rows = {"always flat": flat, "always L1T3": np.ones(len(d)), "A (main's rule)": a_dec,
            "oracle per block": (d.c.values < 0).astype(float)}
    clip_mean = d.groupby(["cp", "clip"]).c.transform("mean").values
    rows["oracle per clip"] = (clip_mean < 0).astype(float)
    cr = d.groupby(["cp", "clip", "rung"]).c.transform("mean").values
    makers = {"xgb": xgb_model, "rf": rf_model, "mlp": MLP}
    for model in a.models.split(","):
        for sname, cols in sets.items():
            if model != "xgb" and sname != "all non-leaky":
                continue
            for tname, target in (("block", d.c.values), ("clip-rung", cr)):
                pr = predict_folds(d, cols, target, makers[model])
                rows[f"{model} {tname}, {sname} ({len(cols)})"] = layer_fit.hysteresis(
                    pr, d, layer_fit.TOGGLE_COST)
                print(f"done {model} {tname} {sname}", flush=True)
    cps = sorted(d.cp.unique())
    print(f"\n{len(d)} blocks; realised = 0.57 x quality + CPU + 0.5/toggle, vs always flat; "
          "diff = realised minus A's, 95 % over clips")
    print(f"{'policy':52} " + " ".join(f"{cp:>40}" for cp in cps))
    for name, chosen in rows.items():
        s = score(d, chosen, a_dec)
        print(f"{name:52} " + " ".join(
            f"open {s[cp][0]:+6.2f} real {s[cp][1]:+6.2f} d {s[cp][2]:+5.2f} [{s[cp][3]:+5.2f},{s[cp][4]:+5.2f}]"
            for cp in cps))


if __name__ == "__main__":
    main()
