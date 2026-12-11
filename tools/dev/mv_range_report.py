"""The tables of `tools/dev/mv_range.py report`: how far the analysis search needs to reach,
from the oracle records, pooled and per content class. Each table is printed as Markdown and
returned for `--json`.

Terms: `oracle` is the exhaustive search's best whole-sample vector and SAD; a free
predictor is a candidate known before any search (zero, last frame's vector scaled, the camera
model, the left, top and top-right neighbours and their median: `mv_range.CANDIDATES` without
`today`); the best free predictor is the one with the lowest SAD; `today` is the analysis
search's 16x16 vector (its SAD measured by the oracle at that vector, every row). A radius is
"enough" for a block when the best SAD within it is within `ENOUGH` of the oracle's.
"""

from __future__ import annotations

import json

import numpy as np

import mv_range as mr

#: A window is enough when its best SAD is within 2 % of the oracle's (and 16 SAD units, a
#: sample of noise in a 16x16 block).
ENOUGH_SHARE, ENOUGH_ABS = 1.02, 16
#: Distance bins (luma samples), the last open.
BINS = (0, 1, 2, 4, 8, 16, 32, 64, 128)
FREE = [i for i, name in enumerate(mr.CANDIDATES) if name != "today"]
TODAY = mr.CANDIDATES.index("today")
#: A window SAD the oracle never measured (the candidate lies past its window).
UNMEASURED = np.iinfo(np.int32).max


def flat(records: list[dict]) -> dict[str, np.ndarray]:
    """Every block of every record as rows, with its clip's class."""
    out: dict[str, list] = {}
    for rec in records:
        n = rec["best"].size
        for key in ("frame", "distance", "layer", "best", "today_sad", "gated"):
            out.setdefault(key, []).append(rec[key].reshape(n))
        out.setdefault("best_mv", []).append(rec["best_mv"].reshape(n, 2))
        out.setdefault("candidates", []).append(rec["candidates"].reshape(n, -1, 2))
        out.setdefault("within", []).append(rec["within"].reshape(n, len(mr.CANDIDATES), -1))
        out.setdefault("path", []).append(rec["analysis"][..., mr.PATH].reshape(n))
        out.setdefault("class", []).append(np.full(n, str(rec["content_class"])))
        out.setdefault("clip", []).append(np.full(n, str(rec["clip"])))
    return {k: np.concatenate(v) for k, v in out.items()}


def binned(values: np.ndarray, weights: np.ndarray | None = None) -> list[float]:
    """Shares (%) of `values` in each of BINS (a bin holds up to its value)."""
    index = np.searchsorted(np.asarray(BINS), values)
    counts = np.bincount(index, weights=weights, minlength=len(BINS) + 1)
    return list(counts / max(counts.sum(), 1) * 100)


def enough(sad: np.ndarray, best: np.ndarray) -> np.ndarray:
    return sad <= np.maximum(best * ENOUGH_SHARE, best + ENOUGH_ABS)


def tables(rows: dict, name: str) -> dict:
    best, mv = rows["best"].astype(np.float64), rows["best_mv"]
    within = rows["within"].astype(np.float64)
    free = within[:, FREE, 0]
    pick = free.argmin(axis=1)
    pred = rows["candidates"][np.arange(pick.size), np.asarray(FREE)[pick]]
    out = {"blocks": int(best.size)}
    # 1. How far the search must reach, per direction: the oracle vector's distance from
    # the origin where the origin itself is not enough (0 where it is: a far oracle vector
    # that beats it by less is a noise match, not motion).
    zero_sad = within[:, mr.CANDIDATES.index("zero"), 0]
    for ref, origin, sad in (("zero", np.zeros_like(mv), zero_sad),
                             ("best free predictor", pred, free.min(axis=1))):
        apart = np.where(enough(sad, best)[:, None], 0, np.abs(mv - origin))
        out[f"from {ref}"] = {"x": binned(apart[:, 0]), "y": binned(apart[:, 1])}
    # 2. SAD lost against the oracle: within radius r of the best free predictor, and today.
    total = best.sum()
    around = within[np.arange(pick.size), np.asarray(FREE)[pick]]       # [n, radii]
    out["sad lost % by radius around the best free predictor"] = list(
        (around.sum(axis=0) / total - 1) * 100)
    # Today's vector can lie past the oracle's window (a seed carried it there: 0.2 % of one
    # pan clip's blocks); those blocks are left out of today's figures.
    measured = within[:, TODAY, 0] < UNMEASURED
    today = within[measured, TODAY, 0]
    out["today unmeasured %"] = float((~measured).mean() * 100)
    out["sad lost % today"] = float((today.sum() / best[measured].sum() - 1) * 100)
    # 3. Today against the oracle: missed (worse than enough) and by how much.
    best_m = best[measured]
    missed = ~enough(today, best_m)
    out["today misses %"] = float(missed.mean() * 100)
    out["today misses: SAD over the oracle %"] = float(
        ((today - best_m)[missed].sum() / max(best_m[missed].sum(), 1)) * 100)
    # The radius around the best free predictor that is enough, per block.
    ok = enough(around, best[:, None])
    needed = np.where(ok.any(axis=1), ok.argmax(axis=1), len(mr.RADII))
    radii = np.asarray((*mr.RADII, 999))
    out["radius needed around the best free predictor"] = binned(radii[needed])
    hier = rows["path"] == 3
    out["hierarchical blocks %"] = float(hier.mean() * 100)
    out["hierarchical blocks whose radius 2 is enough %"] = float(
        (needed[hier] <= mr.RADII.index(2)).mean() * 100) if hier.any() else float("nan")
    # 4. What predicts "radius 0-2 is enough".
    small = needed <= mr.RADII.index(2)
    cand = rows["candidates"]
    left, top, right = (cand[:, mr.CANDIDATES.index(n)] for n in ("left", "top", "top_right"))
    agree = (np.abs(left - top).max(axis=1) <= 1) & (np.abs(left - right).max(axis=1) <= 1)
    still = rows["gated"] < 1.0
    for label, mask in (("static zero check (gated SAD per pixel < 1)", still),
                        ("neighbours agree within a sample", agree),
                        ("either", still | agree)):
        out[f"radius 2 enough | {label}"] = {
            "coverage %": float(mask.mean() * 100),
            "precision %": float(small[mask].mean() * 100) if mask.any() else float("nan"),
            "recall %": float((small & mask).sum() / max(small.sum(), 1) * 100)}
    print_tables(name, out)
    return out


def print_tables(name: str, out: dict) -> None:
    head = " | ".join(f"<={b}" for b in BINS) + " | >128"
    print(f"\n### {name} ({out['blocks']} blocks)\n")
    print(f"| reach needed: the oracle vector where the origin is not enough | {head} |")
    print("|---" * (len(BINS) + 2) + "|")
    for ref in ("zero", "best free predictor"):
        for axis in ("x", "y"):
            shares = " | ".join(f"{v:.1f}" for v in out[f"from {ref}"][axis])
            print(f"| from {ref}, {axis} | {shares} |")
    radius = " | ".join(f"{v:.1f}" for v in out["radius needed around the best free predictor"])
    print(f"| radius needed (best free predictor) | {radius} |")
    lost = ", ".join(f"r {r}: {v:+.1f}" for r, v in zip(
        mr.RADII, out["sad lost % by radius around the best free predictor"]))
    print(f"\nSAD over the oracle's, % of its total: around the best free predictor {lost}; "
          f"today {out['sad lost % today']:+.1f}. Today misses the oracle (by more than "
          f"2 %) on {out['today misses %']:.1f} % of blocks, there by "
          f"{out['today misses: SAD over the oracle %']:.0f} % of their SAD. Hierarchical "
          f"search on {out['hierarchical blocks %']:.1f} % of blocks; of those, radius 2 "
          f"around the best free predictor is enough on "
          f"{out['hierarchical blocks whose radius 2 is enough %']:.1f} %.")
    for key, value in out.items():
        if key.startswith("radius 2 enough |"):
            print(f"- {key[len('radius 2 enough | '):]}: covers {value['coverage %']:.1f} % "
                  f"of blocks, radius 2 enough on {value['precision %']:.1f} % of them "
                  f"(recall {value['recall %']:.1f} %)")


def superblocks(records: list[dict]) -> dict:
    """The 64x64 level: today's HME vector's SAD (the full-pel window's centre) against the
    oracle's best single vector for the superblock, and at zero."""
    best = np.concatenate([r["sb_best"].ravel() for r in records]).astype(np.float64)
    hme = np.concatenate([r["hme_sad"].ravel() for r in records]).astype(np.float64)
    mv = np.concatenate([r["sb_mv"].reshape(-1, 2) for r in records])
    out = {"superblocks": int(best.size),
           "HME centre SAD over the oracle %": float((hme.sum() / best.sum() - 1) * 100),
           "HME centre enough %": float(enough(hme, best).mean() * 100),
           "oracle |x| reach": binned(np.abs(mv[:, 0])), "oracle |y| reach": binned(np.abs(mv[:, 1]))}
    print(f"\n64x64 superblocks ({out['superblocks']}): the HME centre's SAD is "
          f"{out['HME centre SAD over the oracle %']:+.1f} % over the oracle's best single "
          f"vector; enough on {out['HME centre enough %']:.1f} % of superblocks.")
    return out


def report(records: list[dict], a) -> dict:
    if not records:
        raise SystemExit("no oracle records")
    rows = flat(records)
    out = {"pooled": tables(rows, f"pooled, {len(records)} clips")}
    out["superblocks"] = superblocks(records)
    for d in np.unique(rows["distance"]):
        mask = rows["distance"] == d
        out[f"distance {d}"] = tables({k: v[mask] for k, v in rows.items()},
                                      f"reference distance {d}")
    for cls in np.unique(rows["class"]):
        mask = rows["class"] == cls
        clips = len(np.unique(rows["clip"][mask]))
        out[f"class {cls}"] = tables({k: v[mask] for k, v in rows.items()},
                                     f"{cls}, {clips} clips")
    if a.json:
        a.json.write_text(json.dumps(out, indent=1, default=float))
    return out
