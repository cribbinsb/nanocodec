#!/usr/bin/env python3
"""Labels, bounds and the learned model of the temporal-layer decision, from the forced-arm
dataset of `layer_truth.py` (docs/handoff/layer-decision-model.md).

    python3 tools/dev/layer_fit.py bounds DATASET_DIR [--codec h264 --preset veryfast]
        [--real NAME=POOL_AB_JSON ...]

**Label (per mini-GOP window, L1T3 against flat).** A window is frames 4w..4w+3 of a 150-frame
clip coded with one key at frame 0 (the decision is taken at its T0 frame, 4w; window 0 holds
the key). Per clip, rung and arm X: the per-frame PSNR-YUV (6:1:1, dB), VMAF v1 and MS-SSIM
(dB, -10 log10(1 - x)) of the standard scorer, the frame bytes, the encode's instructions
(perf, user space) shared out over its frames by each frame's encode time. With s_m the F
arm's local slope dQ_m / dln R at that rung (the mean of the secants to the neighbouring
rungs of the clip's ladder), the window's contribution to L's rate-equivalent gain is

    g_w = 100 [ mean_m  sum_{f in w} (Q_m,L(f) - Q_m,F(f)) / (N s_m)  -  sum_{f in w} (B_L - B_F) / B_F,total ]

(N = 150 frames): the rung's linearised BD-style gain, additive over windows, so a policy's
realised gain is the sum of the labels of the windows it layers. Its CPU term
cpu_w = 100 sum_{f in w} (I_L(f) - I_F(f)) / I_F,total, and the cost in the inclusion gate's
units is c_w = -g_w + k cpu_w (k the rung's front slope, eval/configs/front_k.json): negative
c_w means layering that window moves the front forward. A clip's figure is the mean over its
rungs. The labels are open loop: every window is coded in a stream whose state follows its own
arm throughout (switch experiments measure the carry-over).
"""

from __future__ import annotations

import argparse
import json
import math
import sys
from pathlib import Path

import numpy as np
import pandas as pd

REPO = Path(__file__).resolve().parents[2]
WINDOW = 4
METRICS = ("psnr_yuv", "vmaf_v1", "msssim_db")


def front_k(codec: str, preset: str) -> float:
    table = json.loads((REPO / "eval" / "configs" / "front_k.json").read_text())
    return float(table["rungs"][codec][preset]["k"])


def frame_metrics(d: pd.DataFrame) -> pd.DataFrame:
    d = d.copy()
    d["psnr_yuv"] = (6 * d.psnr_y + d.psnr_u + d.psnr_v) / 8
    d["msssim_db"] = -10 * np.log10(np.clip(1 - d.ms_ssim, 1e-10, None))
    us = d["r_encode_us"] if "r_encode_us" in d else pd.Series(1.0, index=d.index)
    share = us / us.groupby([d["clip"], d.rung]).transform("sum")
    d["instr"] = d.get("instructions", np.nan) * share
    return d


def slopes(f: pd.DataFrame) -> pd.DataFrame:
    """Per clip and rung, the F arm's dQ_m / dln R (mean of the secants to its neighbours)."""
    g = f.groupby(["clip", "rung"]).agg(R=("bytes", "sum"), **{m: (m, "mean") for m in METRICS})
    out = []
    for clip, c in g.groupby(level=0):
        c = c.droplevel(0).sort_index()
        lr = np.log(c.R.values)
        for i, rung in enumerate(c.index):
            row = {"clip": clip, "rung": rung}
            for m in METRICS:
                q = c[m].values
                sec = [(q[j] - q[i]) / (lr[j] - lr[i]) for j in (i - 1, i + 1)
                       if 0 <= j < len(q) and lr[j] != lr[i]]
                row[f"s_{m}"] = float(np.mean(sec)) if sec else np.nan
            out.append(row)
    return pd.DataFrame(out)


def window_labels(f: pd.DataFrame, x: pd.DataFrame, k: float) -> pd.DataFrame:
    """Per clip, rung and window: g_w, cpu_w and c_w of arm `x` against F (module doc)."""
    key = ["clip", "rung", "frame"]
    m = f.merge(x, on=key, suffixes=("_f", "_x"))
    m = m.merge(slopes(f), on=["clip", "rung"])
    m["window"] = m.frame // WINDOW
    n = m.groupby(["clip", "rung"]).frame.transform("count")
    tot_b = m.groupby(["clip", "rung"]).bytes_f.transform("sum")
    tot_i = m.groupby(["clip", "rung"]).instr_f.transform("sum")
    q = sum((m[f"{q}_x"] - m[f"{q}_f"]) / (n * m[f"s_{q}"]) for q in METRICS) / len(METRICS)
    m["g"] = 100 * (q - (m.bytes_x - m.bytes_f) / tot_b)
    m["cpu"] = 100 * (m.instr_x - m.instr_f) / tot_i
    w = m.groupby(["clip", "rung", "window"]).agg(
        g=("g", "sum"), cpu=("cpu", "sum"), cls=("class_f", "first")).reset_index()
    w["c"] = -w.g + k * w.cpu
    return w


def clip_sum(w: pd.DataFrame, col: str, chosen: pd.Series | None = None) -> pd.Series:
    v = w[col] if chosen is None else w[col] * chosen
    return v.groupby([w["clip"], w.rung]).sum().groupby(level=0).mean()


def bootstrap(v: np.ndarray, n: int = 2000, seed: int = 1) -> tuple[float, float]:
    rng = np.random.default_rng(seed)
    means = [v[rng.integers(0, len(v), len(v))].mean() for _ in range(n)]
    return float(np.percentile(means, 2.5)), float(np.percentile(means, 97.5))


def decisions(path: Path, arm: str, logs: Path | None = None) -> pd.Series | None:
    """Per clip, rung and window: whether arm `arm`'s logged stream layered it (from its frame
    table, else from its rate logs in `logs`/ARM, `layer_truth.py count`)."""
    p = path / f"frames-{arm}.parquet"
    if p.exists():
        d = pd.read_parquet(p, columns=["clip", "rung", "frame", "r_temporal_layer"])
    elif logs is not None and (logs / arm).is_dir():
        parts = []
        for log in sorted((logs / arm).glob("*.rate.csv")):
            _, _, clip, rung = log.name[:-len(".rate.csv")].split("__")
            r = pd.read_csv(log, usecols=["frame", "temporal_layer"])
            parts.append(pd.DataFrame({"clip": clip, "rung": int(rung[3:]), "frame": r.frame,
                                       "r_temporal_layer": r.temporal_layer}))
        d = pd.concat(parts)
    else:
        return None
    d["window"] = d.frame // WINDOW
    return (d.groupby(["clip", "rung", "window"]).r_temporal_layer.max() > 0)


def bounds(a) -> None:
    k = front_k(a.codec, a.preset)
    f = frame_metrics(pd.read_parquet(a.dataset / "frames-F.parquet"))
    l = frame_metrics(pd.read_parquet(a.dataset / "frames-L.parquet"))
    w = window_labels(f, l, k)
    w = w[w.window > 0]  # the key's window has no decision
    w.to_parquet(a.dataset / "labels-L-vs-F.parquet")
    cls = w.groupby("clip").cls.first()
    rows = {}
    rows["always flat"] = clip_sum(w, "c", w.c * 0)
    rows["always L1T3"] = clip_sum(w, "c")
    for arm in ("A", "Aold"):
        dec = decisions(a.dataset, arm, a.logs)
        if dec is not None:
            chosen = w.set_index(["clip", "rung", "window"]).index.map(
                lambda i: bool(dec.get(i, False)))
            rows[f"{arm} decisions (open loop)"] = clip_sum(w, "c", pd.Series(chosen, index=w.index).astype(float))
    rows["oracle per clip"] = np.minimum(rows["always L1T3"], 0)
    rows["oracle per window"] = clip_sum(w, "c", (w.c < 0).astype(float))
    gain = {name: clip_sum(w, "g", None) for name in ()}  # placeholder for symmetry
    del gain
    table = pd.DataFrame(rows)
    table["class"] = cls
    print(f"{a.codec} {a.preset}: {table.shape[0]} clips, {len(w)} windows, k {k}; "
          "cost c = -g + k cpu (% , lower better, against always flat)")
    print(f"{'policy':34} {'all':>8} {'95% CI':>18} " + " ".join(
        f"{c[:8]:>8}" for c in sorted(cls.unique())))
    for name in rows:
        v = table[name].values
        lo, hi = bootstrap(v)
        by = table.groupby("class")[name].mean()
        print(f"{name:34} {v.mean():+8.2f} [{lo:+7.2f},{hi:+7.2f}] " +
              " ".join(f"{by[c]:+8.2f}" for c in sorted(cls.unique())))
    for name, path in (x.split("=", 1) for x in a.real):
        real = json.loads(Path(path).read_text())["clips"]
        print(f"real BD-J of {name} vs F (pool_ab): mean {np.mean([v['dj_pct'] for v in real.values()]):+.2f} %")
    # label validation: the summed L labels against pool_ab's BD-J of L against F
    if a.fl_json:
        real = json.loads(Path(a.fl_json).read_text())["clips"]
        g = clip_sum(w, "g")
        both = [c for c in g.index if c in real]
        x = np.array([-g[c] for c in both])
        y = np.array([real[c]["dj_pct"] for c in both])
        agree = np.mean(np.sign(x) == np.sign(y))
        print(f"label check: summed -g vs pool_ab BD-J (L vs F), {len(both)} clips: "
              f"pearson {np.corrcoef(x, y)[0, 1]:.3f}, sign agreement {agree:.3f}, "
              f"means {x.mean():+.2f} / {y.mean():+.2f}")
    table.to_csv(a.dataset / "bounds-per-clip.csv")


# --- the model --------------------------------------------------------------------------------

FEATURES = ["t_camera", "t_compensable", "t_still", "t_repeat", "t_static", "t_still_motion",
            "t_jitter", "inheritance_loss", "t_quantizer", "camera", "compensable", "still",
            "static", "still_motion", "r_qp", "r_buffer_fullness", "r_residual_sigma",
            "r_spatial_hint", "r_temporal_hint", "r_camera_motion", "r_static_fraction",
            "r_level_q", "r_bytes_trend", "bpp", "log_pixels", "fps", "key_distance",
            "layered_now"]


#: Rate control's state and the key distance: they predict where an open-loop label's bits
#: happen to fall between the arms, not what layering does to the content.
RATE_STATE = ["r_qp", "r_buffer_fullness", "r_bytes_trend", "key_distance", "t_quantizer",
              "r_level_q", "layered_now"]


def realised(w: pd.DataFrame, chosen: np.ndarray) -> pd.Series:
    """Per clip, the mean over rungs of the summed cost of the windows `chosen` layers."""
    return (w.c * chosen).groupby([w["clip"], w.rung]).sum().groupby(level=0).mean()


def folds(w: pd.DataFrame, n: int = 5) -> np.ndarray:
    """Fold of each row by source family (hash), never one family on both sides."""
    import hashlib
    fam = w.family.map(lambda f: int(hashlib.md5(f.encode()).hexdigest(), 16) % n)
    return fam.values


def model(a) -> None:
    from sklearn.ensemble import HistGradientBoostingRegressor
    from sklearn.inspection import permutation_importance
    from sklearn.linear_model import LogisticRegression
    from sklearn.pipeline import make_pipeline
    from sklearn.preprocessing import StandardScaler
    w = pd.read_parquet(a.dataset / "labels-L-vs-F.parquet")
    f = pd.read_parquet(a.dataset / f"features-{a.arm}.parquet")
    if a.block > 1:  # one decision per block of windows, its inputs at the block's start
        w["window"] = (w.window - 1) // a.block * a.block + 1
        w = w.groupby(["clip", "rung", "window"]).agg(
            c=("c", "sum"), g=("g", "sum"), cpu=("cpu", "sum"), cls=("cls", "first")).reset_index()
    w = w.merge(f, on=["clip", "rung", "window"], how="inner")
    features = [c for c in FEATURES if c not in RATE_STATE] if a.content_only else FEATURES
    x = w[features].astype(float).fillna(-1.0).values
    y = w.c.values
    fold = folds(w)
    preds = {"gbdt": np.zeros(len(w)), "logistic": np.zeros(len(w))}
    imp = []
    for k in range(5):
        tr, te = fold != k, fold == k
        g = HistGradientBoostingRegressor(max_depth=4, max_iter=300, learning_rate=0.05,
                                          min_samples_leaf=200)
        g.fit(x[tr], y[tr])
        preds["gbdt"][te] = g.predict(x[te])
        if k == 0:
            pi = permutation_importance(g, x[te], y[te], n_repeats=3, random_state=0,
                                        scoring="neg_mean_squared_error")
            imp = sorted(zip(pi.importances_mean, features), reverse=True)
        lg = make_pipeline(StandardScaler(), LogisticRegression(max_iter=2000))
        lg.fit(x[tr], (y[tr] < 0).astype(int), logisticregression__sample_weight=np.abs(y[tr]))
        preds["logistic"][te] = -lg.decision_function(x[te])
    rows = {"always flat": realised(w, np.zeros(len(w))),
            "always L1T3": realised(w, np.ones(len(w))),
            f"{a.arm} decisions (open loop)": realised(w, w.layered_now.values.astype(float)
                                                       if a.arm == "A" else np.zeros(len(w))),
            "oracle per window": realised(w, (y < 0).astype(float))}
    for name, p in preds.items():
        rows[f"{name} held out"] = realised(w, (p < 0).astype(float))
    table = pd.DataFrame(rows)
    cls = w.groupby("clip").cls.first()
    table["class"] = cls
    names = sorted(cls.unique())
    print(f"held out by source family, 5 folds; {len(w)} windows, {table.shape[0]} clips")
    print(f"{'policy':34} {'all':>8} {'95% CI':>18} " + " ".join(f"{c[:8]:>8}" for c in names))
    for name in rows:
        v = table[name].values
        lo, hi = bootstrap(v)
        by = table.groupby("class")[name].mean()
        print(f"{name:34} {v.mean():+8.2f} [{lo:+7.2f},{hi:+7.2f}] " +
              " ".join(f"{by[c]:+8.2f}" for c in names))
    print("GBDT permutation importance (fold 0, MSE):")
    for v, n in imp[:12]:
        print(f"  {n:22} {v:.4f}")
    table.to_csv(a.dataset / f"model-heldout-{a.arm}.csv")


def main() -> None:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawTextHelpFormatter)
    sub = p.add_subparsers(dest="command", required=True)
    b = sub.add_parser("bounds")
    b.add_argument("dataset", type=Path)
    b.add_argument("--codec", default="h264")
    b.add_argument("--preset", default="veryfast")
    b.add_argument("--real", action="append", default=[])
    b.add_argument("--fl-json")
    b.add_argument("--logs", type=Path)
    m = sub.add_parser("model")
    m.add_argument("dataset", type=Path)
    m.add_argument("--arm", default="A")
    m.add_argument("--block", type=int, default=1, help="windows per decision")
    m.add_argument("--content-only", action="store_true")
    a = p.parse_args()
    {"bounds": bounds, "model": model}[a.command](a)



if __name__ == "__main__":
    main()
