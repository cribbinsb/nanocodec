#!/usr/bin/env python3
"""Offline model of the analysis motion search: today's search and candidate policies
(prediction + range sizing + recovery), replayed per 16x16 block on the exhaustive oracle of
`tools/dev/mv_range.py`, as compute against RD cost. Evidence for the analysis + skip
redesign (docs/analysis/analysis-skip-holistic-2026-12-03.md); it changes nothing.

    python3 tools/dev/me_policy.py classes DIR [--json OUT]
    python3 tools/dev/me_policy.py sweep DIR [--json OUT] [--sqrt-lambda 14.7]
    python3 tools/dev/me_policy.py confusion DIR [--trigger 1.25] [--floor 4]

DIR holds `mv_range.py oracle` outputs (`*.oracle.npz`). Per 16x16 block the oracle has the
best whole-sample SAD over +-128 x +-64 per frame of reference distance against the
reconstruction, the SAD of each free candidate (zero, co-located last frame scaled, camera,
left, top, top-right, median, today's vector) and the best SAD within each radius of each
candidate. A policy whose windows are squares around candidates is therefore replayed
exactly in SAD; its vector bits are estimated (`chosen_bits`).

Units. Compute is counted in *positions*: one 16x16 SAD over all rows (256 absolute
differences). Today's SB-level search shares one 64x64 position among its sixteen 16x16s and
reads even rows, so a 64x64 even-row position costs 16 / 2 / 16 = 0.5 per block (`today_cost`).
`IR_PER_POSITION` converts to instructions (derivation at the constant).

RD cost J = SAD + sqrt(lambda) x bits, bits from H.264's mvd bins (`mvd_bins`, quarter-sample
units) against the median of the left, top and top-right vectors; sqrt(lambda) is one pooled
value (`--sqrt-lambda`, H.264 medium at rung 800 has median lambda 217 per macroblock).

Classes (operational, from the oracle): a window is *enough* when its SAD is within
max(2 %, 16) of the oracle's best. *static*: the zero vector is enough. *smooth*: not static,
and some free predictor other than today's (co-located, camera, left, top, top-right, median)
is enough within radius 2. *complex*: the rest.
"""

from __future__ import annotations

import argparse
import itertools
import json
from dataclasses import asdict, dataclass
from pathlib import Path

import numpy as np

#: Oracle candidate columns (`mv_range.CANDIDATES`).
ZERO, COLOCATED, CAMERA, LEFT, TOP, TOP_RIGHT, MEDIAN, TODAY = range(8)
#: Radii of the oracle's `within` columns (`mv_range.RADII`).
RADII = (0, 1, 2, 4, 8, 16, 32, 64, 128)
#: `analysis` column 0: `nc_analysis::motion::SbSearch` as recorded.
STATIC, ONE_POSITION, WINDOW_AT_ZERO, HIERARCHICAL = range(4)
#: "Enough": within this share or this absolute SAD of the oracle's best.
ENOUGH_SHARE, ENOUGH_ABS = 0.02, 16
#: Radius within which a smooth block's free predictor is enough.
SMOOTH_RADIUS = 2
#: Vector units per luma sample (H.264 quarter samples).
QUARTER = 4
#: Pooled sqrt(lambda), SAD per bit: H.264 medium rung 800 records, median lambda 217.
SQRT_LAMBDA = 14.7
#: Instructions per position. Derived from the ME profile of 2026-12-03 (engine-cpu.md
#: "ME kernels"): HEVC faster crowd_mot17_09 720p T0, grid SADs + scans + driver about
#: 3.54 M Ir a frame for 3,600 blocks at the hierarchical path's ~26 positions a block
#: (`today_cost`), about 38 Ir a position. An estimate, to be replaced by a frame_cost
#: calibration; relative comparisons do not depend on it.
IR_PER_POSITION = 38.0
CLASSES = ("static", "smooth", "complex")


@dataclass(frozen=True)
class TodaySearch:
    """One preset's analysis search as `nc_analysis::motion` runs it (positions a block)."""
    name: str
    hme_range_x: int = 16
    hme_range_y: int = 4
    level1: bool = True
    window_half_width: int = 4
    window_half_height: int = 1
    #: Extra full-pel positions (neighbour SB vectors, last frame's 32x32): measured 4-15 %
    #: more grid positions (motion.rs); counted as 4 a superblock.
    predictors: int = 4
    #: The zero-vector gates (`analysis.static_sad_per_pixel`, `one_position_...`,
    #: `skip_hme_...`), scene level SAD per level sample; 0 = off (H.264 medium, slow).
    gates: tuple[float, float, float] = (0.0, 0.0, 0.0)

    def hierarchical(self) -> float:
        quarter = (2 * self.hme_range_x + 1) * (2 * self.hme_range_y + 1) * 128 / 256 / 16
        centre = 3 * 128 / 256 / 16
        half = 24 * 512 / 256 / 16 if self.level1 else 0.0
        return quarter + centre + half + self.window_at_zero()

    def window_at_zero(self) -> float:
        window = 2 * self.window_half_width * (2 * self.window_half_height + 1)
        return (window + self.predictors) * 0.5


#: H.264's presets (DEFAULT_PARAMS and presets/h264/*.toml; base frames).
SEARCHES = {
    "veryfast": TodaySearch("veryfast", hme_range_x=8, window_half_width=2,
                            gates=(0.5, 5 / 6, 3.5)),
    "medium": TodaySearch("medium"),
    "slow": TodaySearch("slow"),
}


def today_path(o: dict, search: TodaySearch) -> np.ndarray:
    """Each block's superblock path under `search`'s gates. The records are H.264 medium,
    whose gates are off, so a recorded Static is pre-analysis' all-static superblock; other
    gates are re-applied to the recorded gated scene SAD (`sb/gated_per_pixel`, the
    superblock average at both presets)."""
    path = o["analysis"][..., 0].copy()
    static, one, hme = search.gates
    g = np.nan_to_num(o["gated"], nan=np.inf)
    out = path.copy()
    moving = path != STATIC
    out[moving & (g < hme)] = WINDOW_AT_ZERO
    out[moving & (g < one)] = ONE_POSITION
    out[moving & (g < static)] = STATIC
    return out


def today_sad(o: dict, path: np.ndarray, search: TodaySearch) -> np.ndarray:
    """Today's SAD under `search`: medium's recorded result where the path searches as
    medium does; the zero vector on a bypass; the best within radius 1 of zero (the window
    is -2..1 x -1..1 at veryfast) at a window at zero. Approximate for any preset but
    medium (the HME's smaller range at veryfast is not modelled: optimistic)."""
    medium = o["analysis"][..., 0]
    sad = o["within"][..., TODAY, 0].astype(np.float64)
    changed = path != medium
    bypass = (path == STATIC) | (path == ONE_POSITION)
    sad = np.where(changed & bypass, o["within"][..., ZERO, 0], sad)
    sad = np.where(changed & (path == WINDOW_AT_ZERO), o["within"][..., ZERO, 1], sad)
    return sad


def today_cost(path: np.ndarray, search: TodaySearch) -> np.ndarray:
    """Positions a block of today's search, from the superblock path."""
    cost = np.zeros(path.shape, np.float64)
    cost[path == WINDOW_AT_ZERO] = search.window_at_zero()
    cost[path == HIERARCHICAL] = search.hierarchical()
    return cost


def mvd_bins(a: np.ndarray) -> np.ndarray:
    """H.264 mvd bins of |component| `a` in quarter samples (nc-h264 `partition::mvd_bins`)."""
    a = np.abs(a).astype(np.int64)
    prefix = 9
    long = prefix + 2 * np.floor(np.log2((np.maximum(a - prefix, 0)) // 8 + 1)) + 4 + 1
    return np.where(a == 0, 1, np.where(a < prefix, a + 2, long)).astype(np.float64)


def vector_bits(mv: np.ndarray, pred: np.ndarray) -> np.ndarray:
    d = (mv - pred) * QUARTER
    return mvd_bins(d[..., 0]) + mvd_bins(d[..., 1])


def enough(sad: np.ndarray, best: np.ndarray) -> np.ndarray:
    return sad <= best + np.maximum(ENOUGH_SHARE * best, ENOUGH_ABS)


def radius_index(r: int) -> int:
    return RADII.index(r)


def classify(o: dict) -> np.ndarray:
    """0 static, 1 smooth, 2 complex, per block."""
    best, within = o["best"], o["within"]
    static = enough(within[..., ZERO, 0], best)
    free = within[..., [COLOCATED, CAMERA, LEFT, TOP, TOP_RIGHT, MEDIAN], radius_index(SMOOTH_RADIUS)]
    smooth = ~static & enough(free.min(axis=-1), best)
    return np.where(static, 0, np.where(smooth, 1, 2))


def neighbour_sad(sad: np.ndarray) -> np.ndarray:
    """Median of the left, top and top-right blocks' `sad` (the block's own where absent):
    the expected SAD a block is judged against."""
    left, top, right = sad.copy(), sad.copy(), sad.copy()
    left[..., :, 1:] = sad[..., :, :-1]
    top[..., 1:, :] = sad[..., :-1, :]
    right[..., 1:, :-1] = sad[..., :-1, 1:]
    return np.median(np.stack([left, top, right]), axis=0)


@dataclass(frozen=True)
class Policy:
    """Predict, refine densely, recover where the result is unexpectedly bad.

    1. Free stage: the SAD of each free predictor (`spatial`: with left, top, top-right;
       zero's SAD is pre-analysis', already paid). The best is the prediction p*.
    2. Dense refinement: radius `refine` around p*.
    3. Recovery, where the refined SAD exceeds `trigger` x the expected SAD (the median of
       the neighbours' SADs, at least `floor` per sample): radius `recover` around p*, and
       where still over, `wide` (radius around p*, 0 = today's hierarchical search as the
       last rung).
    """
    refine: int
    recover: int
    trigger: float
    floor: float
    wide: int
    spatial: bool

    def label(self) -> str:
        return (f"r{self.refine}/R{self.recover}/t{self.trigger:g}/f{self.floor:g}/"
                f"w{self.wide}/{'S' if self.spatial else 'T'}")


def free_columns(spatial: bool) -> list[int]:
    return [ZERO, COLOCATED, CAMERA] + ([LEFT, TOP, TOP_RIGHT] if spatial else [])


def window(r: int) -> int:
    return (2 * r + 1) ** 2


def chosen_bits(o: dict, centre: np.ndarray, sad: np.ndarray, r_used: np.ndarray,
                pred: np.ndarray) -> np.ndarray:
    """Estimated bits of the vector a window search returns: the oracle's own vector where the
    window holds it at its SAD; the centre where the window found nothing better; else the
    centre moved by the smallest radius that reaches the window's SAD (along x)."""
    within = o["within_at"]  # [..., radii] of the centre, attached by the caller
    reach = np.argmax(within <= sad[..., None], axis=-1)
    rad = np.asarray(RADII)[reach]
    moved = centre.copy()
    moved[..., 0] = centre[..., 0] + np.sign(o["best_mv"][..., 0] - centre[..., 0]) * rad
    is_best = (np.abs(o["best_mv"] - centre).max(axis=-1) <= r_used) & (sad <= o["best"])
    mv = np.where(is_best[..., None], o["best_mv"], np.where((rad == 0)[..., None], centre, moved))
    return vector_bits(mv, pred)


def run_policy(o: dict, p: Policy, today_fallback: np.ndarray, sl: float) -> dict:
    """Per block: positions, SAD and J of policy `p`."""
    within = o["within"]
    cand = o["candidates"]
    cols = free_columns(p.spatial)
    free = within[..., cols, 0]
    pick = free.argmin(axis=-1)
    centre_col = np.take(np.asarray(cols), pick)
    sel = lambda arr: np.take_along_axis(arr, centre_col[..., None, None], axis=-2)[..., 0, :]
    w_c = sel(within)
    centre = np.take_along_axis(cand, centre_col[..., None, None], axis=-2)[..., 0, :]
    # Distinct free positions beyond zero (pre-analysis' zero SAD is already paid).
    distinct = np.ones(pick.shape)
    others = cand[..., cols[1:], :]
    for i in range(len(cols) - 1):
        same = np.zeros(pick.shape, bool)
        for j in range(i):
            same |= (others[..., i, :] == others[..., j, :]).all(-1)
        same |= (others[..., i, :] == 0).all(-1)
        distinct += ~same
    cost = distinct - 1.0
    sad = w_c[..., radius_index(p.refine)].astype(np.float64)
    cost += window(p.refine) - 1
    r_used = np.full(pick.shape, p.refine)
    expected = np.maximum(neighbour_sad(o["within"][..., TODAY, 0].astype(np.float64)),
                          p.floor * 256)
    bad = sad > p.trigger * expected
    if p.recover > p.refine:
        cost += bad * (window(p.recover) - window(p.refine))
        sad = np.where(bad, w_c[..., radius_index(p.recover)], sad)
        r_used = np.where(bad, p.recover, r_used)
        bad = bad & (sad > p.trigger * expected)
    if p.wide > 0:
        cost += bad * (window(p.wide) - window(max(p.recover, p.refine)))
        sad = np.where(bad, w_c[..., radius_index(p.wide)], sad)
        r_used = np.where(bad, p.wide, r_used)
        fell = np.zeros(pick.shape, bool)
    else:
        cost += bad * today_fallback
        fell = bad & (within[..., TODAY, 0] < sad)
        sad = np.where(fell, within[..., TODAY, 0], sad)
    pred = cand[..., MEDIAN, :]
    o2 = dict(o, within_at=w_c)
    bits = chosen_bits(o2, centre, sad, r_used, pred)
    bits = np.where(fell, vector_bits(cand[..., TODAY, :], pred), bits)
    return {"cost": cost, "sad": sad, "j": sad + sl * bits, "recovered": bad}


def oracle_j(o: dict, sl: float) -> np.ndarray:
    """A reference J: the best of the oracle's vector and every free candidate."""
    pred = o["candidates"][..., MEDIAN, :]
    js = [o["best"] + sl * vector_bits(o["best_mv"], pred)]
    for k in range(len(o["candidates"][0, 0, 0])):
        js.append(o["within"][..., k, 0] + sl * vector_bits(o["candidates"][..., k, :], pred))
    return np.min(np.stack(js), axis=0)


def load(directory: Path):
    for path in sorted(directory.glob("*.oracle.npz")):
        yield load_one(path)


def cadence(o: dict) -> np.ndarray:
    """Per block: 'd1', 'd2', 'd4' (reference distance) with '/top' on the top layer."""
    d = o["distance"]
    top = o["layer"] == o["layer"].max() if o["layer"].max() > 0 else np.zeros(d.shape, bool)
    return np.char.add(np.char.add("d", d.astype(str)), np.where(top, "/top", ""))


class Tally:
    """Sums by group: blocks, cost, SAD and J (and the oracle's)."""

    def __init__(self):
        self.s: dict = {}

    def add(self, group: str, mask: np.ndarray, **values: np.ndarray):
        line = self.s.setdefault(group, {})
        line["blocks"] = line.get("blocks", 0) + int(mask.sum())
        for k, v in values.items():
            line[k] = line.get(k, 0.0) + float(np.where(mask, v, 0).sum())

    def table(self) -> dict:
        return self.s


def groups_of(o: dict, cls: np.ndarray) -> dict[str, np.ndarray]:
    valid = o["valid"]
    out = {"all": valid}
    for i, name in enumerate(CLASSES):
        out[name] = valid & (cls == i)
    for c in np.unique(cadence(o)):
        out[f"cad:{c}"] = valid & (cadence(o) == c)
    return out


def policies(spatial: bool) -> list[Policy]:
    out = []
    for refine, recover, trigger, floor, wide in itertools.product(
            (0, 1, 2), (0, 2, 4), (1.0, 1.25, 1.5, 2.0, 3.0), (1.0, 2.0, 4.0), (0,)):
        if recover > refine or recover == 0:
            out.append(Policy(refine, recover, trigger, floor, wide, spatial))
    return out


def load_one(path: Path) -> dict:
    with np.load(path, allow_pickle=True) as z:
        o = {k: z[k] for k in z.files}
    # A candidate past the oracle's window has no SAD (int32 max): such blocks are left
    # out where it is today's or zero's (0.2 % of one pan clip's blocks, mv_range.py).
    big = np.iinfo(np.int32).max
    o["valid"] = (o["within"][..., TODAY, 0] < big) & (o["within"][..., ZERO, 0] < big) \
        & (o["best"] < big)
    return o


def sweep_one(path: Path, sl: float) -> tuple[dict, dict, dict]:
    """One clip's tallies: today's searches, every policy, and per-clip totals."""
    o = load_one(path)
    pols = policies(False) + policies(True)
    totals = {p.label(): Tally() for p in pols}
    today = {name: Tally() for name in SEARCHES}
    cls = classify(o)
    groups = groups_of(o, cls)
    oj = oracle_j(o, sl)
    pred = o["candidates"][..., MEDIAN, :]
    tj = o["within"][..., TODAY, 0] + sl * vector_bits(o["candidates"][..., TODAY, :], pred)
    path_rec = o["analysis"][..., 0]
    for name, search in SEARCHES.items():
        p_path = today_path(o, search)
        cost = today_cost(p_path, search)
        sad = today_sad(o, p_path, search)
        moved = p_path != path_rec
        j = np.where(moved, sad + sl * vector_bits(np.zeros_like(pred), pred), tj)
        for g, m in groups.items():
            today[name].add(g, m, cost=cost, j=j, oj=oj, sad=sad, osad=o["best"])
    fallback = today_cost(path_rec, SEARCHES["medium"])
    fallback = np.where(fallback == 0, SEARCHES["medium"].hierarchical(), fallback)
    m = groups["all"]
    clip = {"class": str(o["content_class"]), "blocks": int(m.sum()), "oj": float(oj[m].sum()),
            "today": {name: (float(t.s["all"]["cost"]), float(t.s["all"]["j"]))
                      for name, t in today.items()}}
    for p in pols:
        r = run_policy(o, p, fallback, sl)
        for g, mm in groups.items():
            totals[p.label()].add(g, mm, cost=r["cost"], j=r["j"], oj=oj, sad=r["sad"],
                                  osad=o["best"], recovered=r["recovered"])
        clip[p.label()] = (float(r["cost"][m].sum()), float(r["j"][m].sum()))
    return ({k: v.table() for k, v in today.items()},
            {k: v.table() for k, v in totals.items()}, {str(o["clip"]): clip})


def merge(into: dict, part: dict) -> None:
    for name, table in part.items():
        for g, line in table.items():
            dst = into.setdefault(name, {}).setdefault(g, {})
            for k, v in line.items():
                dst[k] = dst.get(k, 0) + v


def sweep(a) -> dict:
    from concurrent.futures import ProcessPoolExecutor
    paths = sorted(a.directory.glob("*.oracle.npz"))
    today: dict = {}
    totals: dict = {}
    per_clip: dict = {}
    with ProcessPoolExecutor(a.workers) as pool:
        for t, p, c in pool.map(sweep_one, paths, [a.sqrt_lambda] * len(paths)):
            merge(today, t)
            merge(totals, p)
            per_clip.update(c)
    out = {"sqrt_lambda": a.sqrt_lambda, "ir_per_position": IR_PER_POSITION,
           "today": today, "policies": totals, "per_clip": per_clip,
           "today_search": {k: asdict(v) for k, v in SEARCHES.items()}}
    print_sweep(out)
    if a.json:
        a.json.write_text(json.dumps(out, indent=1))
    return out


def summary(line: dict) -> tuple[float, float, float]:
    """(positions a block, J over the oracle's in %, SAD over the oracle's in %)."""
    n = max(line["blocks"], 1)
    return (line["cost"] / n, (line["j"] / line["oj"] - 1) * 100,
            (line["sad"] / max(line["osad"], 1) - 1) * 100)


def front(points: dict[str, tuple[float, float]]) -> list[str]:
    """Labels on the lower-left front of (cost, dJ)."""
    keep = []
    for k, (c, j) in sorted(points.items(), key=lambda kv: (kv[1][0], kv[1][1])):
        if not keep or j < points[keep[-1]][1]:
            keep.append(k)
    return keep


def print_sweep(out: dict) -> None:
    print("today (cost a block from the recorded paths; quality is medium's for every row):")
    for name, t in out["today"].items():
        c, j, s = summary(t["all"])
        print(f"  {name:9s} positions {c:6.2f}  J +{j:.2f} %  SAD +{s:.2f} % over oracle")
    pts = {k: summary(v["all"])[:2] for k, v in out["policies"].items()}
    print("policy front (positions a block, J over oracle %):")
    for k in front(pts):
        print(f"  {k:28s} {pts[k][0]:6.2f} {pts[k][1]:+.2f}")


def classes(a) -> dict:
    """The as-is table: share of area, today's cost and distance from the oracle, by class
    and by cadence."""
    sl = a.sqrt_lambda
    t = {name: Tally() for name in SEARCHES}
    for o in load(a.directory):
        cls = classify(o)
        pred = o["candidates"][..., MEDIAN, :]
        oj = oracle_j(o, sl)
        tj = o["within"][..., TODAY, 0] + sl * vector_bits(o["candidates"][..., TODAY, :], pred)
        tsad = o["within"][..., TODAY, 0]
        miss = ~enough(tsad, o["best"])
        far = np.abs(o["best_mv"]).max(-1)
        path = o["analysis"][..., 0]
        cad = cadence(o)
        valid = o["valid"]
        for name, search in SEARCHES.items():
            cost = today_cost(today_path(o, search), search)
            for i, c in enumerate(CLASSES):
                for g in ["all", *np.unique(cad)]:
                    m = valid & (cls == i) & ((cad == g) if g != "all" else True)
                    t[name].add(f"{c}|{g}", m, cost=cost, j=tj, oj=oj, sad=tsad,
                                osad=o["best"], miss=miss, far16=far > 16,
                                hier=path == HIERARCHICAL)
            for g in ["all", *np.unique(cad)]:
                m = valid & ((cad == g) if g != "all" else True)
                t[name].add(f"all|{g}", m, cost=cost, j=tj, oj=oj, sad=tsad, osad=o["best"],
                            miss=miss, far16=far > 16, hier=path == HIERARCHICAL)
    out = {k: v.table() for k, v in t.items()}
    medium = out["medium"]
    total = {g.split("|")[1]: v["blocks"] for g, v in medium.items() if g.startswith("all|")}
    print(f"{'class|cadence':22s} {'area%':>6s} {'pos vf':>7s} {'pos med':>7s} {'hier%':>6s} "
          f"{'dJ%':>6s} {'dSAD%':>6s} {'miss%':>6s} {'far>16%':>7s}")
    for g, v in sorted(medium.items()):
        n = max(v["blocks"], 1)
        cad = g.split("|")[1]
        print(f"{g:22s} {100 * v['blocks'] / max(total[cad], 1):6.1f} "
              f"{out['veryfast'][g]['cost'] / n:7.2f} {v['cost'] / n:7.2f} "
              f"{100 * v['hier'] / n:6.1f} {100 * (v['j'] / v['oj'] - 1):6.2f} "
              f"{100 * (v['sad'] / max(v['osad'], 1) - 1):6.2f} {100 * v['miss'] / n:6.1f} "
              f"{100 * v['far16'] / n:7.1f}")
    if a.json:
        a.json.write_text(json.dumps(out, indent=1))
    return out


def predict_class(o: dict, trigger: float, floor: float, spatial: bool = True) -> np.ndarray:
    """The class a block is predicted to be before any search, from free evidence only:
    static where zero is the best free predictor (pre-analysis' zero SAD against the free
    candidates' SADs); smooth where the best free predictor's SAD is within `trigger` x the
    expected SAD (neighbours' median, at least `floor` per sample); complex otherwise."""
    cols = free_columns(spatial)
    free = o["within"][..., cols, 0].astype(np.float64)
    best = free.min(axis=-1)
    zero = free[..., 0]
    expected = np.maximum(neighbour_sad(o["within"][..., TODAY, 0].astype(np.float64)),
                          floor * 256)
    static = zero <= best + np.maximum(ENOUGH_SHARE * best, ENOUGH_ABS)
    smooth = ~static & (best <= trigger * expected)
    return np.where(static, 0, np.where(smooth, 1, 2))


def confusion(a) -> dict:
    """Predicted (free evidence) against oracle class, share of area, pooled and per cadence;
    and the J lost if each predicted class stopped at its prediction (radius 0)."""
    sl = a.sqrt_lambda
    out: dict = {}
    for o in load(a.directory):
        truth, guess = classify(o), predict_class(o, a.trigger, a.floor)
        oj = oracle_j(o, sl)
        cols = free_columns(True)
        free = o["within"][..., cols, 0]
        pick = np.take(np.asarray(cols), free.argmin(-1))
        cand = np.take_along_axis(o["candidates"], pick[..., None, None], axis=-2)[..., 0, :]
        j0 = free.min(-1) + sl * vector_bits(cand, o["candidates"][..., MEDIAN, :])
        for g in ["all", *np.unique(cadence(o))]:
            m = o["valid"] & ((cadence(o) == g) if g != "all" else True)
            t = out.setdefault(g, {"n": np.zeros((3, 3)), "j0": np.zeros((3, 3)),
                                   "oj": np.zeros((3, 3))})
            for i in range(3):
                for k in range(3):
                    mm = m & (truth == i) & (guess == k)
                    t["n"][i, k] += mm.sum()
                    t["j0"][i, k] += j0[mm].sum()
                    t["oj"][i, k] += oj[mm].sum()
    for g, t in out.items():
        n = t["n"].sum()
        print(f"{g}: rows oracle class, columns predicted (static smooth complex): % of area "
              f"[J at the prediction over oracle %]")
        for i, c in enumerate(CLASSES):
            cells = "  ".join(f"{100 * t['n'][i, k] / n:5.1f} [{100 * (t['j0'][i, k] / max(t['oj'][i, k], 1) - 1):6.1f}]"
                              for k in range(3))
            print(f"  {c:8s} {cells}")
    if a.json:
        a.json.write_text(json.dumps({g: {k: v.tolist() for k, v in t.items()}
                                      for g, t in out.items()}, indent=1))
    return out


def main(argv: list[str] | None = None) -> None:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawTextHelpFormatter)
    sub = p.add_subparsers(dest="command", required=True)
    for name in ("classes", "sweep", "confusion"):
        s = sub.add_parser(name)
        s.add_argument("directory", type=Path)
        s.add_argument("--json", type=Path)
        s.add_argument("--sqrt-lambda", type=float, default=SQRT_LAMBDA)
        s.add_argument("--workers", type=int, default=1)
        if name == "confusion":
            s.add_argument("--trigger", type=float, default=1.25)
            s.add_argument("--floor", type=float, default=4.0)
    a = p.parse_args(argv)
    {"classes": classes, "sweep": sweep, "confusion": confusion}[a.command](a)


if __name__ == "__main__":
    main()
