#!/usr/bin/env python3
"""Calibrate the offline analysis J against the benchmark's dJ: the same two encoder
configurations (e.g. main and main with a narrowed analysis search) recorded with
`mv_range.py record`, their analysis J computed offline per clip, against the per-clip dJ of
their whole-pool real encodes (`pool_ab` JSON). The factor (benchmark dJ per analysis-J %)
converts the offline front into the benchmark's terms
(docs/analysis/analysis-skip-holistic-2026-12-03.md section 7).

    python3 tools/dev/me_calibrate.py BASE_RECORDS ARM_RECORDS --pool-ab JSON
        [--base-recon DIR] [--arm-recon DIR] [--clip-dir DIR] [--json OUT]

Analysis J of a clip: over every inter frame and every 16x16 block, the whole-sample SAD of
the block at its recorded analysis vector (`leaf_static_analysis_mv`) against that encode's
own reconstruction of the reference, plus sqrt(lambda) x H.264 mvd bins against the median
of its left, top and top-right vectors (`me_policy`). The per-clip change is arm against
base, in %.
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

import numpy as np

sys.path.insert(0, str(Path(__file__).resolve().parent))
import me_closed_loop as cl  # noqa: E402
import me_policy as mp  # noqa: E402

MB = 16
#: Edge replication around the reference (luma samples): beyond any recorded vector.
PAD = 288


def block_sads(src: np.ndarray, ref: np.ndarray, mv: np.ndarray) -> np.ndarray:
    """SAD of every 16x16 of `src` at its vector `mv` [rows, cols, 2] (whole samples) in
    `ref`, edges replicated."""
    rows, cols = mv.shape[:2]
    pad = np.pad(ref.astype(np.int16), PAD, mode="edge")
    y0 = (np.arange(rows) * MB)[:, None] + mv[..., 1] + PAD
    x0 = (np.arange(cols) * MB)[None, :] + mv[..., 0] + PAD
    y0 = np.clip(y0, 0, pad.shape[0] - MB)
    x0 = np.clip(x0, 0, pad.shape[1] - MB)
    r = np.arange(MB)
    blocks = pad[y0[..., None, None] + r[:, None], x0[..., None, None] + r[None, :]]
    cur = src[:rows * MB, :cols * MB].astype(np.int16).reshape(rows, MB, cols, MB) \
        .transpose(0, 2, 1, 3)
    return np.abs(cur - blocks).sum(axis=(2, 3))


def median_predictor(mv: np.ndarray) -> np.ndarray:
    left, top, right = np.zeros_like(mv), np.zeros_like(mv), np.zeros_like(mv)
    left[:, 1:] = mv[:, :-1]
    top[1:] = mv[:-1]
    right[1:, :-1] = mv[:-1, 1:]
    return np.maximum(np.minimum(left, top), np.minimum(np.maximum(left, top), right))


def clip_j(name: str, records: Path, recon: Path, clip_dir: Path, sl: float) -> float:
    rec = dict(np.load(records / f"{name}.npz", allow_pickle=True))
    w, h = int(rec["width"]), int(rec["height"])
    index, key = rec["frame_index"], rec["frame_key"].astype(bool)
    dist = rec["frame_reference_distance"]
    inter = [i for i in range(index.size) if not key[i] and dist[i] > 0]
    frames = sorted({int(index[i]) for i in inter} | {int(index[i] - dist[i]) for i in inter})
    src = cl.read_luma(clip_dir / f"{name}.yuv.zst", w, h, frames)
    rc = cl.read_luma(recon / f"{name}.recon.yuv.zst", w, h, frames)
    rows, cols = h // MB, w // MB
    total = 0.0
    for i in inter:
        f, d = int(index[i]), int(dist[i])
        mv = cl.grid(rec, f, rows, cols, "leaf_static_analysis_mv").astype(np.int64) \
            // mp.QUARTER
        sad = block_sads(src[f], rc[f - d], mv)
        total += float(sad.sum() + sl * mp.vector_bits(mv, median_predictor(mv)).sum())
    return total


def fit(x: np.ndarray, y: np.ndarray) -> dict:
    """Per-clip agreement of analysis dJ `x` with benchmark dJ `y`: the ratio of means (the
    first table's "factor", which hides scatter), the OLS line, Pearson and Spearman
    correlation, and the share of clips where both agree in sign."""
    n = len(x)
    out = {"clips": n, "analysis": float(x.mean()), "bench": float(y.mean()),
           "ratio": float(y.mean() / x.mean()) if x.mean() else float("nan")}
    if n > 2:
        slope, intercept = np.polyfit(x, y, 1)
        rank = lambda v: np.argsort(np.argsort(v))
        out.update(slope=float(slope), intercept=float(intercept),
                   r=float(np.corrcoef(x, y)[0, 1]),
                   spearman=float(np.corrcoef(rank(x), rank(y))[0, 1]))
    else:
        out.update(slope=float("nan"), intercept=float("nan"), r=float("nan"),
                   spearman=float("nan"))
    out["sign_agree"] = float(np.mean(np.sign(x) == np.sign(y)))
    return out


def main(argv: list[str] | None = None) -> None:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawTextHelpFormatter)
    p.add_argument("base_records", type=Path)
    p.add_argument("arm_records", type=Path)
    p.add_argument("--base-recon", type=Path, default=cl.DATASET / "recon")
    p.add_argument("--arm-recon", type=Path, default=cl.DATASET / "recon-narrow")
    p.add_argument("--clip-dir", type=Path, default=cl.CLIP_DIR)
    p.add_argument("--pool-ab", type=Path, required=True)
    p.add_argument("--sqrt-lambda", type=float, default=mp.SQRT_LAMBDA)
    p.add_argument("--json", type=Path)
    a = p.parse_args(argv)
    bench = json.loads(a.pool_ab.read_text())["clips"]
    names = sorted(n.stem for n in a.arm_records.glob("*.npz")
                   if (a.base_records / n.name).exists())
    rows = {}
    for name in names:
        base = clip_j(name, a.base_records, a.base_recon, a.clip_dir, a.sqrt_lambda)
        arm = clip_j(name, a.arm_records, a.arm_recon, a.clip_dir, a.sqrt_lambda)
        line = {"analysis_dj": 100 * (arm / base - 1)}
        if name in bench:
            line.update(bench_dj=bench[name]["dj_pct"], klass=bench[name]["class"])
        rows[name] = line
        print(f"{name}: analysis {line['analysis_dj']:+.2f} %"
              + (f", benchmark {line['bench_dj']:+.2f} %" if "bench_dj" in line else ""),
              flush=True)
    both = {n: r for n, r in rows.items() if "bench_dj" in r}
    groups: dict = {"pooled": list(both.values())}
    for r in both.values():
        groups.setdefault(r["klass"], []).append(r)
    summary = {}
    print("group: clips, mean analysis dJ, mean benchmark dJ, ratio of means, OLS slope, "
          "intercept, Pearson r, Spearman, sign agreement")
    for g, rs in groups.items():
        summary[g] = fit(np.array([r["analysis_dj"] for r in rs]),
                         np.array([r["bench_dj"] for r in rs]))
        f = summary[g]
        print(f"  {g:10s} {f['clips']:4d} {f['analysis']:+7.2f} {f['bench']:+7.2f} "
              f"{f['ratio']:6.2f} {f['slope']:6.2f} {f['intercept']:+6.2f} {f['r']:6.2f} "
              f"{f['spearman']:6.2f} {100 * f['sign_agree']:5.1f} %")
    small = [r for r in both.values() if abs(r["analysis_dj"]) < 5]
    if small:
        f = fit(np.array([r["analysis_dj"] for r in small]),
                np.array([r["bench_dj"] for r in small]))
        summary["|analysis| < 5 %"] = f
        print(f"  |analysis|<5% {f['clips']:4d}: slope {f['slope']:.2f} r {f['r']:.2f} "
              f"Spearman {f['spearman']:.2f}")
    if a.json:
        a.json.write_text(json.dumps({"clips": rows, "summary": summary}, indent=1))


if __name__ == "__main__":
    main()
