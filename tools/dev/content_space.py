#!/usr/bin/env python3
"""The content space: tools/dev/content_stats.py's per-clip statistics, standardised and reduced
by PCA, and the coverage of the benchmark population by the dev pool in it.

    python3 tools/dev/content_space.py report DIR [--png]   # PCA, loadings, coverage, holes

Features (FEATURES) are per-clip medians over the measured windows; heavy-tailed ones (LOG) are
log1p'd; every feature is robust-scaled (median, IQR over all clips measured) before PCA. Distances
are Euclidean over the first COMPONENTS components (scaled by their standard deviation, so each
retained component counts equally) — the space the selection works in.
"""

from __future__ import annotations

import argparse
import json
from pathlib import Path

import numpy as np
import pandas as pd

FEATURES = ["noise_sigma_src", "grad_q", "grad_full", "edge_share", "flat_share", "textured_q",
            "luma_mean", "dark64", "luma_std", "colourfulness", "noise_dark", "noise_rel_grad",
            "blockiness", "s1_zero", "s1_best", "s1_gain", "s1_mv_mean", "s1_mv_zero",
            "s1_mv_edge", "s1_mv_agree", "s1_persist", "s2_best", "s2_gain", "s4_best", "s4_gain",
            "s4_mv_mean", "s4_mv_edge", "err_growth", "static_share", "exact_still_tex",
            "gm_resid", "gm_r2", "gm_zoomrot", "w_gm_mag", "w_gm_smooth", "w_cuts",
            "s1_best_q90", "s1_mv_mean_q90", "gm_resid_q90", "height", "fps"]
LOG = {"noise_sigma_src", "grad_q", "grad_full", "noise_dark", "noise_rel_grad", "s1_zero",
       "s1_best", "s1_mv_mean", "s2_best", "s4_best", "s4_mv_mean", "err_growth", "gm_resid",
       "gm_zoomrot", "w_gm_mag", "w_gm_smooth", "w_cuts", "s1_best_q90", "s1_mv_mean_q90", "gm_resid_q90",
       "height"}
COMPONENTS = 8


def load(d: Path) -> pd.DataFrame:
    clips = pd.read_parquet(d / "clips.parquet").set_index("clip")
    missing = [f for f in FEATURES if f not in clips]
    if missing:
        raise SystemExit(f"clips.parquet lacks {missing}")
    return clips


def standardise(clips: pd.DataFrame) -> pd.DataFrame:
    x = clips[FEATURES].astype(float).copy()
    for f in LOG:
        x[f] = np.log1p(x[f].clip(lower=0))
    x = x.fillna(x.median())
    iqr = (x.quantile(0.75) - x.quantile(0.25)).replace(0, 1.0)
    return ((x - x.median()) / iqr).clip(-6, 6)


def pca(z: pd.DataFrame) -> tuple[np.ndarray, np.ndarray, np.ndarray]:
    """(scores [n, k], explained variance ratios, loadings [k, features])."""
    centred = z.values - z.values.mean(0)
    u, s, vt = np.linalg.svd(centred, full_matrices=False)
    var = s ** 2 / (s ** 2).sum()
    return u * s, var, vt


def space(clips: pd.DataFrame) -> tuple[pd.DataFrame, np.ndarray, np.ndarray]:
    z = standardise(clips)
    scores, var, vt = pca(z)
    k = COMPONENTS
    pcs = pd.DataFrame(scores[:, :k] / scores[:, :k].std(0), index=z.index,
                       columns=[f"pc{i + 1}" for i in range(k)])
    return pcs, var, vt


def describe_loadings(vt: np.ndarray, var: np.ndarray, n: int = 6) -> list[str]:
    out = []
    for i in range(n):
        order = np.argsort(-np.abs(vt[i]))[:5]
        terms = ", ".join(f"{'+' if vt[i, j] > 0 else '-'}{FEATURES[j]}" for j in order)
        out.append(f"PC{i + 1} {100 * var[i]:4.1f} %: {terms}")
    return out


def nearest(a: pd.DataFrame, b: pd.DataFrame, k: int = 3) -> tuple[np.ndarray, np.ndarray]:
    d = np.sqrt(((a.values[:, None, :] - b.values[None, :, :]) ** 2).sum(-1))
    idx = np.argsort(d, 1)[:, :k]
    return np.take_along_axis(d, idx, 1), idx


def report(d: Path, png: bool) -> dict:
    clips = load(d)
    pcs, var, vt = space(clips)
    sets = clips["set"]
    pool, bench = pcs[sets == "pool"], pcs[sets == "benchmark"]
    pp, _ = nearest(pool, pool, 2)
    radius = float(np.quantile(pp[:, 1], 0.9))
    bd, bi = nearest(bench, pool, 3)
    rows = []
    for i, name in enumerate(bench.index):
        rows.append({"clip": name, "history": bool(clips.at[name, "history"]),
                     "class": clips.at[name, "class"], "nn": float(bd[i, 0]),
                     "hole": bool(bd[i, 0] > radius),
                     "neighbours": [(pool.index[j], round(float(bd[i, n]), 2))
                                    for n, j in enumerate(bi[i])]})
    pd_, _ = nearest(pool, bench, 1)
    result = {"clips": sets.value_counts().to_dict(),
              "variance": [round(float(v), 4) for v in var[:COMPONENTS]],
              "loadings": describe_loadings(vt, var), "radius_pool_p90": radius,
              "benchmark": sorted(rows, key=lambda r: -r["nn"]),
              "benchmark_holes": int(sum(r["hole"] for r in rows)),
              "pool_far_from_benchmark": int((pd_[:, 0] > radius).sum()),
              "pool_total": len(pool)}
    pcs.join(clips[["set", "class"]]).to_parquet(d / "space.parquet")
    if png:
        draw(pcs, clips, d / "map-pc12.png")
    return result


def draw(pcs: pd.DataFrame, clips: pd.DataFrame, out: Path) -> None:
    import matplotlib
    matplotlib.use("Agg")
    import matplotlib.pyplot as plt
    fig, ax = plt.subplots(1, 2, figsize=(16, 7))
    styles = {"library": ("#bbbbbb", 6, "library (unused)"), "pool": ("#1f77b4", 14, "dev pool"),
              "benchmark": ("#d62728", 22, "benchmark")}
    for s, (c, size, label) in styles.items():
        m = clips["set"] == s
        ax[0].scatter(pcs.loc[m, "pc1"], pcs.loc[m, "pc2"], s=size, c=c, label=label, alpha=0.7)
    ax[0].legend()
    ax[0].set_title("PC1 / PC2 by set")
    m = clips["set"] != "library"
    for cls in sorted(clips.loc[m, "class"].fillna("?").unique()):
        mm = m & (clips["class"] == cls)
        ax[1].scatter(pcs.loc[mm, "pc1"], pcs.loc[mm, "pc2"], s=14, label=cls,
                      marker="o" if True else "x")
    ax[1].legend(fontsize=7, ncol=2)
    ax[1].set_title("PC1 / PC2 by class (pool and benchmark)")
    fig.tight_layout()
    fig.savefig(out, dpi=110)


def main() -> None:
    p = argparse.ArgumentParser(description=__doc__,
                                formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("cmd", choices=("report",))
    p.add_argument("dir", type=Path)
    p.add_argument("--png", action="store_true")
    p.add_argument("--json", type=Path)
    a = p.parse_args()
    r = report(a.dir, a.png)
    for line in r["loadings"]:
        print(line)
    print(f"variance per component: {r['variance']}")
    print(f"clips: {r['clips']}; pool p90 neighbour distance {r['radius_pool_p90']:.2f}")
    print(f"benchmark clips with no pool clip within it: {r['benchmark_holes']} of "
          f"{len(r['benchmark'])}; pool clips with no benchmark clip within it: "
          f"{r['pool_far_from_benchmark']} of {r['pool_total']}")
    for row in r["benchmark"]:
        print(f"{row['nn']:5.2f} {'HOLE' if row['hole'] else '    '} "
              f"{'H' if row['history'] else ' '} {row['class']:9s} {row['clip'][:50]:50s} "
              f"{row['neighbours'][:2]}")
    if a.json:
        a.json.write_text(json.dumps(r, indent=1, default=str))


if __name__ == "__main__":
    main()
