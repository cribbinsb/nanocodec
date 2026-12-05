#!/usr/bin/env python3
"""Step 2 of the layer-decision feature study (docs/handoff/layer-decision-model.md, "Feature
study"): which decision-time features say whether L1T3 beats flat, held out by source family.

    python3 eval/learned/layer_study_rank.py STUDY_DIR CODEC-PRESET [...] [--out CSV]

Input: STUDY_DIR/features-ARM-CP.parquet (`tools/dev/layer_study.py features`, the adaptive
arm's capture) and labels-CP.parquet (`layer_study.py labels`, L against F per mini-GOP).
Decision unit: a block of 4 mini-GOPs (step 1 of the handoff); its label is the summed cost
c (negative: layering moves the front forward). Per feature:
- block level: Spearman rho with c and the AUC of separating c < 0 (folded: max(AUC, 1-AUC));
- clip level: the clip's mean feature against its whole-clip cost (mean over rungs);
- stability: rho on each rung separately (the sign agreement) and on each codec/preset;
- mutual information with c (block level, a subsample);
- leak score (with --leak FEATURES_F,FEATURES_L): the standardised mean difference of the
  feature between the forced-flat and forced-L1T3 captures (|SMD| > LEAK_SMD: it measures the
  structure coded, not the content).
Model-based: XGBoost on every non-leaky feature, 5 folds by source family: mean |SHAP| per
feature, and grouped permutation importance per family on the held-out folds.
"""

from __future__ import annotations

import argparse
import hashlib
from pathlib import Path

import numpy as np
import pandas as pd
from scipy.stats import spearmanr
from sklearn.metrics import roc_auc_score

BLOCK = 4
LEAK_SMD = 0.3
ID = ["clip", "rung", "mg", "family", "cls", "cp"]


def family_of(name: str) -> str:
    """The study's feature family (brief: a temporal distance, b residual, c motion vectors,
    d noise/texture, e normalised, f history; plus the current inputs and rate state)."""
    base = name.split("__")[0]
    if base.startswith("rs_"):
        return "rate state (leak-prone)"
    if base.startswith("hist_"):
        return "f structure history"
    if base.startswith("st_"):
        return "current inputs (structure log)"
    if base in ("bpp", "log_pixels", "fps") or base.startswith("rc_"):
        return "g brightness/rate"
    if base.startswith("src_") and base.split("_", 1)[1].startswith(
            ("luma_", "dark", "chroma_sat", "noise_dark", "noise_bright", "noise_rel")):
        return "g brightness/rate"
    b = base.split("_", 1)[1]
    if base.startswith("src_"):
        if b.startswith(("r21", "r41", "lin4", "scsum", "gain_41", "edge_41", "agree_41")):
            return "a temporal-distance growth"
        if "_noise" in b and b.startswith("s"):
            return "e normalised (noise)"
        if "mv_" in b:
            return "c motion vectors (source)"
        if b.startswith(("s1_", "s2_", "s4_")):
            return "a prediction error d=1/2/4 (source)"
        return "d noise/texture (source)"
    if "_step" in b or "_noise" in b or "over_cnoise" in b or "below_step" in b:
        return "e normalised (step/noise)"
    if b.startswith(("res_", "second_", "c_vector", "c_zero", "cell_sad")):
        return "b residual"
    if b.startswith(("mv_", "gm_", "leaf_subpel", "leaf_mv", "sb_mv")):
        return "c motion vectors (coded)"
    if b.startswith(("zero_sad", "best_sad", "sad_gain", "best_over")):
        return "a prediction error (coded)"
    if b.startswith("leaf_"):
        return "b coded modes"
    return "d noise/texture (coded)"


def folds(fam: pd.Series, n: int = 5) -> np.ndarray:
    return fam.map(lambda f: int(hashlib.md5(f.encode()).hexdigest(), 16) % n).values


def load(study: Path, cp: str, arm: str) -> pd.DataFrame:
    f = pd.read_parquet(study / f"features-{arm}-{cp}.parquet")
    lab = pd.read_parquet(study / f"labels-{cp}.parquet")
    lab = lab[(lab.arm == "L") & (lab.mg >= 1)].copy()
    lab["block"] = (lab.mg - 1) // BLOCK
    blk = lab.groupby(["clip", "rung", "block"]).agg(c=("c", "sum"), g=("g", "sum"),
                                                     cpu=("cpu", "sum")).reset_index()
    blk["mg"] = blk.block * BLOCK + 1
    f = f[(f.mg - 1) % BLOCK == 0]
    d = blk.merge(f, on=["clip", "rung", "mg"], how="inner")
    d["cp"] = cp
    return d


def univariate(d: pd.DataFrame, cols: list[str]) -> pd.DataFrame:
    y = d.c.values
    pos = (y < 0).astype(int)
    clip_y = d.groupby(["clip", "rung"]).c.sum().groupby(level=0).mean()
    clip_x = d.groupby("clip")[cols].mean()
    cy = clip_y.reindex(clip_x.index).values
    rows = []
    rungs = sorted(d.rung.unique())
    for c in cols:
        x = d[c].values.astype(float)
        ok = np.isfinite(x)
        if ok.sum() < 200 or np.nanstd(x) == 0:
            continue
        rho = spearmanr(x[ok], y[ok]).statistic
        try:
            auc = roc_auc_score(pos[ok], x[ok])
        except ValueError:
            auc = np.nan
        xc = clip_x[c].values
        okc = np.isfinite(xc)
        rho_c = spearmanr(xc[okc], cy[okc]).statistic if okc.sum() > 20 else np.nan
        auc_c = roc_auc_score((cy[okc] < 0).astype(int), xc[okc]) if okc.sum() > 20 else np.nan
        per_rung = []
        for r in rungs:
            m = ok & (d.rung.values == r)
            per_rung.append(spearmanr(x[m], y[m]).statistic if m.sum() > 50 else np.nan)
        per_cp = []
        for cp in sorted(d.cp.unique()):
            m = ok & (d.cp.values == cp)
            per_cp.append(spearmanr(x[m], y[m]).statistic if m.sum() > 50 else np.nan)
        rows.append(dict(feature=c, family=family_of(c), rho=rho, auc=max(auc, 1 - auc),
                         rho_clip=rho_c, auc_clip=max(auc_c, 1 - auc_c), cover=ok.mean(),
                         rung_sign=np.mean(np.sign(per_rung) == np.sign(rho)),
                         rho_min_rung=np.nanmin(np.abs(per_rung)),
                         cp_rho=" ".join(f"{v:+.2f}" for v in per_cp)))
    return pd.DataFrame(rows)


def mutual_info(d: pd.DataFrame, cols: list[str], n: int = 6000) -> pd.Series:
    from sklearn.feature_selection import mutual_info_regression
    s = d.sample(min(n, len(d)), random_state=0)
    x = s[cols].astype(float).fillna(s[cols].median()).values
    return pd.Series(mutual_info_regression(x, s.c.values, random_state=0), index=cols)


def leak_scores(study: Path, cps: list[str], cols: list[str]) -> pd.Series:
    """|SMD| of each feature between the forced arms' captures (per-encode means)."""
    out = []
    for cp in cps:
        pf, pl = study / f"features-F-{cp}.parquet", study / f"features-L-{cp}.parquet"
        if not (pf.exists() and pl.exists()):
            continue
        import pyarrow.parquet as pq
        have = set(pq.read_schema(pf).names) & set(pq.read_schema(pl).names)
        use = ["clip", "rung", *[c for c in cols if c in have]]
        f, l = pd.read_parquet(pf, columns=use), pd.read_parquet(pl, columns=use)
        mf, ml = f.groupby(["clip", "rung"]).mean(), l.groupby(["clip", "rung"]).mean()
        both = mf.index.intersection(ml.index)
        d = ml.loc[both] - mf.loc[both]
        sd = pd.concat([mf.loc[both], ml.loc[both]]).std().replace(0, np.nan)
        smd = (d.mean() / sd).abs()
        # a feature one forced arm mostly lacks (measured only under one structure) says which
        # structure runs: leak-prone whatever its values
        smd[d.notna().mean() < 0.5] = np.inf
        out.append(smd)
    return pd.concat(out, axis=1).max(axis=1) if out else pd.Series(np.nan, index=cols)


def xgb_importance(d: pd.DataFrame, cols: list[str]) -> tuple[pd.Series, pd.Series]:
    import xgboost as xgb
    fold = folds(d.family)
    x = d[cols].astype(np.float32).values
    y = d.c.values.astype(np.float32)
    shap_sum = np.zeros(len(cols))
    fams = pd.Series([family_of(c) for c in cols])
    perm = {f: [] for f in fams.unique()}
    rng = np.random.default_rng(0)
    for k in range(5):
        tr, te = fold != k, fold == k
        m = xgb.XGBRegressor(n_estimators=600, max_depth=6, learning_rate=0.03, subsample=0.8,
                             colsample_bytree=0.3, min_child_weight=50, device="cuda",
                             tree_method="hist")
        m.fit(x[tr], y[tr])
        booster = m.get_booster()
        dm = xgb.DMatrix(x[te])
        contrib = booster.predict(dm, pred_contribs=True)[:, :-1]
        shap_sum += np.abs(contrib).mean(0)
        base = np.mean((m.predict(x[te]) - y[te]) ** 2)
        for f in perm:
            idx = np.nonzero((fams == f).values)[0]
            xp = x[te].copy()
            xp[:, idx] = xp[rng.permutation(len(xp))][:, idx]
            perm[f].append(np.mean((m.predict(xp) - y[te]) ** 2) - base)
    return (pd.Series(shap_sum / 5, index=cols),
            pd.Series({f: np.mean(v) for f, v in perm.items()}))


def main() -> None:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawTextHelpFormatter)
    p.add_argument("study", type=Path)
    p.add_argument("cps", nargs="+")
    p.add_argument("--arm", default="A")
    p.add_argument("--out", type=Path)
    a = p.parse_args()
    d = pd.concat([load(a.study, cp, a.arm) for cp in a.cps], ignore_index=True)
    cols = [c for c in d.columns if c not in ID + ["c", "g", "cpu", "block"]
            and d[c].dtype.kind == "f"]
    print(f"{len(d)} blocks, {d['clip'].nunique()} clips, {len(cols)} features, {a.cps}")
    u = univariate(d, cols)
    leak = leak_scores(a.study, a.cps, list(u.feature))
    u["leak_smd"] = u.feature.map(leak)
    u["leaky"] = (u.leak_smd > LEAK_SMD) | u.family.str.contains("leak") | \
        u.feature.str.startswith("ea_")
    clean = list(u.feature[~u.leaky])
    mi = mutual_info(d, clean)
    u["mi"] = u.feature.map(mi)
    shap, perm = xgb_importance(d, clean)
    u["shap"] = u.feature.map(shap)
    u = u.sort_values("shap", ascending=False)
    if a.out:
        u.to_csv(a.out, index=False)
    pd.set_option("display.width", 250)
    show = ["feature", "family", "shap", "rho", "auc", "rho_clip", "auc_clip", "mi",
            "rung_sign", "leak_smd", "cp_rho"]
    print("\nTop 30 non-leaky features by mean |SHAP| (XGBoost, 5 folds by source family):")
    print(u[~u.leaky].head(30)[show].to_string(index=False, float_format=lambda v: f"{v:.3f}"))
    print("\nEach family's best feature (by clip AUC) and grouped permutation importance:")
    best = u[~u.leaky].sort_values("auc_clip", ascending=False).groupby("family").head(1)
    best["perm"] = best.family.map(perm)
    print(best[["family", "feature", "auc_clip", "rho_clip", "auc", "rho", "shap", "perm"]]
          .to_string(index=False, float_format=lambda v: f"{v:.4f}"))
    print("\nLeak-prone features with the strongest clip AUC (excluded from models):")
    print(u[u.leaky].sort_values("auc_clip", ascending=False).head(10)[
        ["feature", "family", "auc_clip", "leak_smd"]].to_string(index=False))


if __name__ == "__main__":
    main()
