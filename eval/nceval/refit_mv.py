"""Re-fit models for the analysis motion search against the MV oracle (dataset `mv-oracle`,
`tools/dev/mv_range.py`; docs/analysis/mv-search-range-2026-12-03.md): the zero-vector gates
and the full-pel window's reach. Registered by `nceval.refit_targets`; run by
`tools/dev/refit.py fit analysis-zero-gates` / `analysis-window`.

The objective is a rate-distortion cost over the oracle, per 16x16 block: SAD plus the SAD
lambda times the vector's bits, the engine's H.264 cost model (`mvd_bins`, nc-h264
`partition.rs`; lambda `0.85 x 2^((QP-12)/3)` x `decision.lambda_scale`, nc-h264
`backend.rs:345,1224`, square-rooted for SAD costs as `backend.rs:691` does), against the
same cost at the cheapest of the oracle's best whole-sample vector, zero and today's vector
(the SAD oracle's vector need not be the RD best once its bits count). Reported as % over the oracle's total,
averaged per clip. The cost side is the positions searched per 64x64 superblock, in
full-resolution superblock SADs (a proxy: no measured CPU is attached, so no front slope k
prices it and the fit reports two iso points instead of one priced optimum).

What the records can and cannot say (each limit is printed with the fit):

- The gated statistic is the record build's (a5377117b): the superblock's average zero SAD
  per luma pixel, read in luma units with the gates at 1, 4/3, 2. Today's gates read a level
  SAD per level sample; `motion.rs` re-expresses the old gates exactly at the noise floor as
  X / 2 for X <= 1, X - 1/2 above (`level_of_luma`), so values convert both ways, but the
  statistic itself changed after the capture (the dataset reads stale until re-captured).
- A block's cost on each path: static and one position code the zero vector (the oracle's
  SAD at zero); the window at zero is bounded between the oracle's best within radius 1
  (pessimistic, fitted on) and radius 4 (optimistic, reported) around zero, the window being
  x -4..3, y -1..1; hierarchical is today's vector (the records' H.264 medium run took the
  hierarchical path on every superblock pre-analysis did not call static).
- One position and static cost the same in a whole-sample oracle (the difference is the
  sub-sample refinement at zero, which it does not see), so the fit sets the one-position
  gate equal to the static gate: that gate is under-determined here.
- The gate cell: the records judged the superblock average (H.264 medium's gates were open
  only in the label run's reading); rungs whose `analysis.zero_gate_cell` judges a worst cell
  read a different statistic, so the fit speaks for the superblock reading only.
"""

from __future__ import annotations

from pathlib import Path

import numpy as np

#: The oracle's candidate columns (`mv_range.CANDIDATES`) and radii (`mv_range.RADII`).
ZERO, MEDIAN, TODAY = 0, 6, 7
RADII = (0, 1, 2, 4, 8, 16, 32, 64, 128)
#: `within` where a window was not measured (int32 max).
NOT_MEASURED = np.iinfo(np.int32).max
#: `sb_analysis_search` path codes (`nc_analysis::motion::SbSearch` as recorded).
PATH_STATIC, PATH_HIERARCHICAL = 0, 3
#: The window at zero's pessimistic and optimistic bounds: radius 1 lies inside
#: x -4..3, y -1..1 and radius 4 holds it (`nc_analysis::motion` window, H.264 medium).
WINDOW_LOW, WINDOW_HIGH = RADII.index(1), RADII.index(4)
#: H.264's lambda (nc-h264 backend.rs:345, :1224) and H.264 medium's `decision.lambda_scale`
#: (nc-h264 DEFAULT_PARAMS), for the SAD lambda of the records' encodes.
H264_LAMBDA_AT_QP12 = 0.85
H264_MEDIUM_LAMBDA_SCALE = 0.6625
QP_PER_LAMBDA_DOUBLING = 3.0
LAMBDA_QP_ORIGIN = 12.0
#: Vector units per luma sample of a coded H.264 vector (quarter samples).
QUARTER = 4
#: `mvd_bins` (nc-h264 partition.rs): UEG3 with `uCoff` 9, plus the sign.
MVD_PREFIX_MAX = 9
MVD_SUFFIX_STEP = 8
MVD_SUFFIX_BINS = 4
#: 16x16 blocks of a 64x64 superblock.
MB_PER_SB = 16
#: Positions searched per superblock, in full-resolution 64x64 SADs, at H.264 medium's
#: search (`analysis.window_half_width` 4, `_height` 1, `hme_range_x` 16, `_y` 4): the full-pel
#: window x -4..3, y -1..1 (24 positions); HME's quarter level +-16 x +-4 at 1/16 of the
#: samples plus its two seed centres, and the half level +-4 x +-1 at 1/4.
POSITIONS_ONE = 1.0
POSITIONS_WINDOW = 8.0 * 3.0
POSITIONS_HIERARCHICAL = (33 * 9 + 2) / 16 + 9 * 3 / 4 + POSITIONS_WINDOW
#: The fit's threshold grid, in the records' luma units (0 = gate closed).
GRID = np.arange(0.0, 8.0 + 1e-9, 0.25)
#: Front points printed.
FRONT_SHOWN = 8
#: Parameter names.
STATIC = "analysis.static_sad_per_pixel"
ONE = "analysis.one_position_sad_per_pixel"
HME = "analysis.skip_hme_sad_per_pixel"
RADIUS = "refine_radius"


def level_of_luma(x: float) -> float:
    """A gate in the records' luma reading as today's level reading (`motion.rs`)."""
    return x / 2 if x <= 1 else x - 0.5


def luma_of_level(level: float) -> float:
    """`level_of_luma`'s inverse."""
    return 2 * level if level <= 0.5 else level + 0.5


def mvd_bins(d: np.ndarray) -> np.ndarray:
    """Bins of `mvd` components (quarter samples), nc-h264 `mvd_bins`."""
    a = np.abs(d).astype(np.int64)
    suffix = np.floor(np.log2((np.maximum(a - MVD_PREFIX_MAX, 0)) // MVD_SUFFIX_STEP + 1))
    long = MVD_PREFIX_MAX + 2 * suffix + MVD_SUFFIX_BINS + 1
    return np.where(a == 0, 1, np.where(a < MVD_PREFIX_MAX, a + 2, long)).astype(np.float64)


def vector_bits(mv: np.ndarray, pred: np.ndarray) -> np.ndarray:
    """Bits of whole-sample vectors `mv` against predictors `pred` ([..., 2])."""
    d = (mv - pred) * QUARTER
    return mvd_bins(d[..., 0]) + mvd_bins(d[..., 1])


def sad_lambda(qp: float) -> float:
    lam = H264_LAMBDA_AT_QP12 * H264_MEDIUM_LAMBDA_SCALE \
        * 2 ** ((qp - LAMBDA_QP_ORIGIN) / QP_PER_LAMBDA_DOUBLING)
    return float(np.sqrt(lam))


def clip_qp(skip_records: Path, clip: str) -> float | None:
    """The area-weighted mean QP of the clip's H.264 medium rung-800 coding (the skip
    records: same build, rung and frames; the test off), None without a record."""
    path = skip_records / f"h264-{clip}-medium-shipped-800.npz"
    if not path.exists():
        return None
    with np.load(path) as z:
        return float(np.average(z["qp"], weights=z["weight"] * z["area"]))


def clip_data(oracle: dict, lam: float) -> dict:
    """Per 16x16 block of one clip's oracle frames, the costs each path implies."""
    within = oracle["within"].reshape(-1, len(oracle["within"][0, 0, 0]), len(RADII))
    cands = oracle["candidates"].reshape(-1, within.shape[1], 2)
    path = oracle["analysis"][..., 0].reshape(-1)
    gated = oracle["gated"].reshape(-1)
    best = oracle["best"].reshape(-1).astype(np.float64)
    best_mv = oracle["best_mv"].reshape(-1, 2)
    used = np.concatenate([within[:, ZERO, :WINDOW_HIGH + 1], within[:, TODAY, :]], axis=1)
    keep = (path >= PATH_STATIC) & np.isfinite(gated) & (used != NOT_MEASURED).all(axis=1)
    pred = cands[:, MEDIAN]
    zero_bits = vector_bits(np.zeros_like(pred), pred)
    today_bits = vector_bits(cands[:, TODAY], pred)
    within = within.astype(np.float64)
    zero = within[:, ZERO, 0] + lam * zero_bits
    hierarchical = within[:, TODAY, 0] + lam * today_bits
    out = {
        "gated": gated, "fixed": path == PATH_STATIC,
        # The SAD oracle's vector is not the RD best once bits count: the reference is the
        # cheapest of it, zero and today's vector.
        "oracle": np.minimum(best + lam * vector_bits(best_mv, pred),
                             np.minimum(zero, hierarchical)),
        "zero": zero,
        "window": within[:, ZERO, WINDOW_LOW] + lam * zero_bits,
        "window_high": within[:, ZERO, WINDOW_HIGH] + lam * zero_bits,
        "hierarchical": hierarchical,
        "refined": within[:, TODAY, :] + lam * today_bits[:, None],
    }
    return {k: v[keep] for k, v in out.items()}


def load(target, args, clips: list[dict]) -> dict[str, dict]:
    """Every pool clip with an oracle file: its blocks' costs (`clip_data`)."""
    from . import refit
    oracle_dir = refit.DATASETS[target.datasets[0]].path / "oracle"
    skip_records = refit.DATASETS[target.datasets[1]].path / "test-off"
    out = {}
    for clip in clips:
        path = oracle_dir / f"{clip['name']}.oracle.npz"
        qp = clip_qp(skip_records, clip["name"])
        if not path.exists() or qp is None:
            continue
        with np.load(path, allow_pickle=True) as z:
            out[clip["name"]] = clip_data(dict(z), sad_lambda(qp))
    return out


# --- the zero-vector gates ------------------------------------------------------------------

def gate_paths(d: dict, values: dict) -> tuple[np.ndarray, ...]:
    """Masks of static, one position, window at zero and hierarchical blocks under `values`
    (today's level units), in the order `motion.rs` tests the gates."""
    t_static, t_one, t_hme = (luma_of_level(values[k]) for k in (STATIC, ONE, HME))
    g = d["gated"]
    static = d["fixed"] | (g < t_static)
    one = ~static & (g < t_one)
    window = ~static & ~one & (g < t_hme)
    return static, one, window, ~(static | one | window)


def gate_metrics(d: dict, values: dict, window_key: str = "window") -> tuple[float, float]:
    """(% RD cost over the oracle, positions per superblock) of one clip."""
    static, one, window, hier = gate_paths(d, values)
    cost = (d["zero"] * (static | one)).sum() + (d[window_key] * window).sum() \
        + (d["hierarchical"] * hier).sum()
    positions = POSITIONS_ONE * one.sum() + POSITIONS_WINDOW * window.sum() \
        + POSITIONS_HIERARCHICAL * hier.sum()
    return (cost / d["oracle"].sum() - 1) * 100, positions / max(d["gated"].size, 1)


def summarise(per_clip: dict[str, tuple[float, float]]) -> dict:
    values = list(per_clip.values())
    mean = lambda i: float(np.mean([v[i] for v in values])) if values else float("nan")
    return {"objective": mean(0), "cost": mean(1), "per_clip": per_clip}


def evaluate_gates(values: dict, data: dict[str, dict], window_key: str = "window") -> dict:
    return summarise({c: gate_metrics(d, values, window_key) for c, d in data.items()})


def gate_grid(data: dict[str, dict], window_key: str) -> tuple[np.ndarray, np.ndarray,
                                                              np.ndarray]:
    """The mean objective and cost of every (static = one position, skip-HME) pair of GRID
    with static <= skip-HME, by cumulative sums over each clip's blocks sorted by the gated
    statistic. Returns (pairs [n, 2] in luma units, objective [n], cost [n])."""
    s, h = np.meshgrid(GRID, GRID, indexing="ij")
    keep = s <= h
    pairs = np.stack([s[keep], h[keep]], axis=1)
    objective = np.zeros(len(pairs))
    cost = np.zeros(len(pairs))
    for d in data.values():
        free = ~d["fixed"]
        order = np.argsort(d["gated"][free])
        g = d["gated"][free][order]
        sums = {k: np.concatenate([[0.0], np.cumsum(d[k][free][order])])
                for k in ("zero", window_key, "hierarchical")}
        i_s = np.searchsorted(g, pairs[:, 0], side="left")
        i_h = np.searchsorted(g, pairs[:, 1], side="left")
        n = g.size
        total = d["zero"][~free].sum() + sums["zero"][i_s] \
            + sums[window_key][i_h] - sums[window_key][i_s] \
            + sums["hierarchical"][n] - sums["hierarchical"][i_h]
        objective += (total / d["oracle"].sum() - 1) * 100
        cost += (POSITIONS_WINDOW * (i_h - i_s) + POSITIONS_HIERARCHICAL * (n - i_h)) \
            / max(d["gated"].size, 1)
    k = max(len(data), 1)
    return pairs, objective / k, cost / k


def front(objective: np.ndarray, cost: np.ndarray) -> np.ndarray:
    """Indices of the non-dominated points (lower objective and lower cost), by cost."""
    order = np.lexsort((objective, cost))
    out, best = [], np.inf
    for i in order:
        if objective[i] < best - 1e-12:
            out.append(i)
            best = objective[i]
    return np.array(out, dtype=int)


def gate_values(static_luma: float, hme_luma: float) -> dict:
    """A grid pair as parameter values (today's level units; one position = static)."""
    static = level_of_luma(static_luma)
    return {STATIC: static, ONE: static, HME: level_of_luma(hme_luma)}


def iso_points(pairs, objective, cost, reference: tuple[float, float]) -> tuple[int, int]:
    """(best objective at no more cost, least cost at no worse objective) than `reference`."""
    obj_ref, cost_ref = reference
    cheap = np.flatnonzero(cost <= cost_ref + 1e-9)
    good = np.flatnonzero(objective <= obj_ref + 1e-9)
    same_cost = cheap[np.argmin(objective[cheap])] if cheap.size else int(np.argmin(cost))
    same_quality = good[np.argmin(cost[good])] if good.size else int(np.argmin(objective))
    return int(same_cost), int(same_quality)


def fit_gates(target, data: dict[str, dict]) -> list[dict]:
    """The front of (static = one position, skip-HME) settings on the fit half, and its two
    points level with the dataset rung's shipped setting: same cost and same quality. The
    optimistic window bound's points are given in the note (where they differ, the fit is
    under-determined by the oracle)."""
    reference = next(p for p in SHIPPED_GATES if p.get("reference"))
    ref = evaluate_gates(reference["values"], data)
    ref_point = (ref["objective"], ref["cost"])
    points = []
    chosen = {}
    for key in ("window", "window_high"):
        ref_k = evaluate_gates(reference["values"], data, key)
        pairs, objective, cost = gate_grid(data, key)
        chosen[key] = [pairs[i] for i in iso_points(pairs, objective, cost,
                                                    (ref_k["objective"], ref_k["cost"]))]
        if key == "window":
            idx = front(objective, cost)
            shown = idx[np.linspace(0, idx.size - 1, min(FRONT_SHOWN, idx.size)).astype(int)]
            placed = []
            for shipped in SHIPPED_GATES:
                at = evaluate_gates(shipped["values"], data)
                cheaper = np.flatnonzero(cost <= at["cost"] + 1e-9)
                i = cheaper[np.argmin(objective[cheaper])]
                placed.append(f"{shipped['label']} {at['objective']:+.2f} % -> "
                              f"{objective[i]:+.2f} % at {pairs[i][0]:g}/{pairs[i][1]:g}")
            front_note = "shipped against the front at no more cost (fit half): " \
                + "; ".join(placed) + ". Front on the fit half (static/HME luma: % over oracle, positions): " \
                + "; ".join(f"{pairs[i][0]:g}/{pairs[i][1]:g}: {objective[i]:+.2f}, "
                            f"{cost[i]:.1f}" for i in shown)
    agree = all(np.allclose(a, b) for a, b in zip(chosen["window"], chosen["window_high"]))
    bound = "the optimistic window bound gives the same points" if agree else \
        "UNDER-DETERMINED: the optimistic window bound gives " + ", ".join(
            f"{p[0]:g}/{p[1]:g}" for p in chosen["window_high"]) + " (luma) instead"
    for label, pair in zip(("same cost as h264 medium", "same quality as h264 medium"),
                           chosen["window"]):
        points.append({"label": label, "values": gate_values(*pair), "luma": list(pair)})
    points[0]["note"] = f"{front_note}. Reference {ref_point[0]:+.2f} %, {ref_point[1]:.1f}. " \
        f"{bound}. One position fitted equal to static (under-determined: the whole-sample " \
        "oracle cannot price the sub-sample refinement at zero)."
    return points


def emit_gates(result: dict) -> list[tuple] | str:
    fitted = [p for p in result["points"] if p["kind"] == "fitted"]
    lines = []
    for p in fitted:
        check = p["metrics"]["check"]
        lines.append(("h264", "medium", p["values"],
                      f"{p['label']}: check half {check['objective']:+.3f} % over the oracle at "
                      f"{check['cost']:.1f} positions/SB; converted from the records' luma "
                      f"reading ({p['luma'][0]:g}/{p['luma'][1]:g}); the dataset's rung only; H.264 "
                      f"medium's zero_gate_shift_* terms scale these per frame"))
    return lines


#: Today's settings, today's level units. The reference is the dataset's own rung. Rungs with
#: other searches (H.264 veryfast's narrower window and HME, VP9 veryfast's) are costed at
#: H.264 medium's search here; their linear gate shifts are left out.
SHIPPED_GATES = [
    {"label": "h264 medium (the dataset's rung)", "reference": True,
     "values": {STATIC: 0.0, ONE: 0.0, HME: 0.0}},
    {"label": "engine default (cell rungs differ)",
     "values": {STATIC: 0.5, ONE: 5.0 / 6.0, HME: 1.5}},
    # H.264 veryfast pins static and one position to the engine's values over H.264's 0 / 0
    # (presets/h264/veryfast.toml), and skip-HME to 3.5.
    {"label": "h264 veryfast (gates only)", "values": {STATIC: 0.5, ONE: 5.0 / 6.0, HME: 3.5}},
    {"label": "vp9 veryfast (gates only)", "values": {STATIC: 0.5, ONE: 5.0 / 6.0, HME: 7.5}},
]


# --- the window's reach ---------------------------------------------------------------------

#: The refinement radii around today's vector the window target prices.
WINDOW_RADII = (0, 1, 2, 4, 8)


def window_metrics(d: dict, radius: int) -> tuple[float, float]:
    """(% over the oracle, extra positions per superblock) when every searched block's vector
    is refined whole-sample within `radius` of today's (static blocks unchanged)."""
    free = ~d["fixed"]
    cost = d["zero"][~free].sum() + d["refined"][free, RADII.index(radius)].sum()
    # Each searched block adds that many 16x16 positions, 1/MB_PER_SB of a superblock SAD
    # each: per superblock, the positions times the searched share of its blocks.
    extra = ((2 * radius + 1) ** 2 - 1) * free.sum() / max(d["gated"].size, 1)
    return (cost / d["oracle"].sum() - 1) * 100, extra


def evaluate_window(values: dict, data: dict[str, dict]) -> dict:
    return summarise({c: window_metrics(d, int(values[RADIUS])) for c, d in data.items()})


def fit_window(target, data: dict[str, dict]) -> list[dict]:
    """The curve over WINDOW_RADII (a report: it is one-sided, see `emit_window`)."""
    points = [{"label": f"refine radius {r}", "values": {RADIUS: float(r)}}
              for r in WINDOW_RADII[1:]]
    points[0]["note"] = ("one-sided: the oracle holds windows around today's result, not "
                         "around the HME centre, so it prices a wider window but not a "
                         "narrower one; vector bits are today's (a lower bound on the gain)")
    return points


def emit_window(result: dict) -> str:
    return ("report only: no registered parameter maps one to one onto a refinement radius "
            "around the result, and the oracle cannot price a narrower window")


SHIPPED_WINDOW = [{"label": "h264 medium (today's window)", "reference": True,
                   "values": {RADIUS: 0.0}}]
