"""The partition planner's cost model against the coded cost of each node's leaf and split
(`tools/dev/planner_capture.py fit`; docs/handoff/planner-fit.md "The planner's ground truth").

Data, per clip (`planner_capture.py record`): the plan table (every square node of every planned
inter superblock with the planner's cost terms) and the truth trials' nodes (each node's leaf
and quad split coded in full, or the split abandoned at the leaf's cost: then the leaf won).

The planner (`partition_plan.rs`) is recomputed from the terms under parameters `p`:

    λ' = λ · lambda_scale
    leaf = min over {search, zero} of (variance + min(mean energy, λ' dc_bits)),
           capped at λ' distortion_cap · area, plus λ' leaf_bits
    split = λ' split_rate_factor split_bits + Σ quadrants' planned costs
    the node is a leaf where bias_scale · bias · leaf <= 1000 split
    (static nodes stay leaves; a forced noise split splits; size limits as recorded)

Truth: per superblock the coded cost of the plan's leaves (each node's coded leaf cost, `cost`
slot 0), against the oracle tree (bottom-up, a node takes the cheaper of its coded leaf and its
quadrants' oracle costs; a split abandoned at its bound counts as the leaf). Reported: the RD
cost of the plan over the oracle's (%), and the coded leaves' work (luma samples coded, the
trial's `cand_work` of each chosen leaf) as the compute side, on the FIT and CHECK halves.

What it cannot see (stated with the result): the trial coded each node in the context of its
own search order, not the plan's; 16x16 splits are often abandoned (their cost is then a lower
bound, so the oracle can only under-credit splitting at 16x16); rate control's response.
"""

from __future__ import annotations

import itertools
from dataclasses import dataclass, replace

import numpy as np

from .gate_forms import half_of

#: `PlanLabel::flags`.
INSIDE, MAY_BE_LEAF, CAN_SPLIT, STATIC, NOISE_SPLIT = 1, 2, 4, 8, 16
#: Candidate slots of the node table: leaf, quad split.
LEAF, SPLIT = 0, 1
#: The bias is per mille.
PER_MILLE = 1000.0


@dataclass(frozen=True)
class Params:
    lambda_scale: float = 2.0
    dc_bits: float = 4.0
    distortion_cap: float = 0.125
    split_rate_factor: float = 2.0
    bias_scale: float = 1.0
    static_leaf: bool = True


#: Each codec's shipped values (engine defaults and the codec's DEFAULT_PARAMS: HEVC
#: `planner.lambda_scale` 2.58125, `split_rate_factor` 2.2625; nc-hevc backend.rs). The fit
#: checks them against the recorded leaf cost before using them.
SHIPPED = {"av1": Params(), "hevc": Params(lambda_scale=2.58125, split_rate_factor=2.2625)}


@dataclass
class Clip:
    clip: str
    content: str
    family: str
    codec: str
    preset: str
    terms: dict[str, np.ndarray]     # plan rows of truth frames
    node_index: dict[tuple, int]     # (frame, x, y, log2) -> plan row
    coded_leaf: np.ndarray           # per plan row: the truth's coded leaf cost (NaN: none)
    leaf_ns: np.ndarray              # per plan row: the truth trial's time coding the leaf
    split_lost: np.ndarray           # per plan row: the split was abandoned (leaf won)
    sb_log2: int
    kids: np.ndarray | None = None   # per plan row its quadrants' rows (`children_of`)


def load(record: dict) -> Clip:
    """One capture record, its plan rows restricted to the frames the truth trial searched."""
    truth_frames = set(np.unique(record["node_frame"]).tolist())
    keep = np.isin(record["plan_frame"], list(truth_frames))
    terms = {k[len("plan_"):]: v[keep] for k, v in record.items() if k.startswith("plan_")}
    key = list(zip(terms["frame"].tolist(), terms["x"].tolist(), terms["y"].tolist(),
                   terms["log2"].tolist()))
    index = {k: i for i, k in enumerate(key)}
    n = len(key)
    coded_leaf = np.full(n, np.nan)
    leaf_ns = np.full(n, np.nan)
    split_lost = np.zeros(n, bool)
    for f, x, y, l, cost, ns, ab in zip(record["node_frame"], record["node_x"],
                                        record["node_y"], record["node_log2"],
                                        record["node_cost"], record["node_ns"],
                                        record["node_abandoned"]):
        i = index.get((int(f), int(x), int(y), int(l)))
        if i is None:
            continue
        if np.isfinite(cost[LEAF]):
            coded_leaf[i] = cost[LEAF]
            leaf_ns[i] = ns[LEAF]
        split_lost[i] = bool(int(ab) & (1 << SPLIT))
    sb_log2 = int(terms["log2"].max()) if n else 6
    return Clip(str(record["clip"]), str(record["content_class"]) or "(none)",
                str(record["family"]), str(record["codec"]), str(record["preset"]), terms,
                index, coded_leaf, leaf_ns, split_lost, sb_log2)


def leaf_costs(t: dict[str, np.ndarray], p: Params) -> np.ndarray:
    """The planner's leaf cost of every plan row under `p`."""
    lam = t["lambda"] * p.lambda_scale
    def at(stats):
        return stats[:, 0] + np.minimum(stats[:, 1], lam * p.dc_bits)
    distortion = np.fmin(at(t["search"]), at(t["zero"]))
    distortion = np.minimum(distortion, lam * p.distortion_cap * t["area"])
    return distortion + lam * t["leaf_bits"]


def children_of(c: Clip) -> np.ndarray:
    """Per plan row its four quadrants' rows ([n, 4], -1 where absent)."""
    t = c.terms
    out = np.full((t["log2"].size, 4), -1, np.int64)
    for i, (f, x, y, l) in enumerate(zip(t["frame"].tolist(), t["x"].tolist(), t["y"].tolist(),
                                         t["log2"].tolist())):
        if l == 0:
            continue
        half = 1 << (l - 1)
        for q, (dx, dy) in enumerate(((0, 0), (half, 0), (0, half), (half, half))):
            out[i, q] = c.node_index.get((f, x + dx, y + dy, l - 1), -1)
    return out


def _sum_children(values: np.ndarray, kids: np.ndarray) -> np.ndarray:
    padded = np.append(values, 0.0)
    return padded[np.where(kids >= 0, kids, values.size)].sum(axis=1)


def _top_down(is_leaf: np.ndarray, kids: np.ndarray, log2: np.ndarray, sb_log2: int) -> np.ndarray:
    """Rows that are leaves of the tree whose nodes decide `is_leaf`, from the roots down."""
    active = log2 == sb_log2
    leaves = np.zeros(log2.size, bool)
    for level in range(sb_log2, -1, -1):
        at = active & (log2 == level)
        leaves |= at & is_leaf
        down = kids[at & ~is_leaf].reshape(-1)
        active[down[down >= 0]] = True
    return leaves


def plan_leaves(c: Clip, p: Params) -> tuple[np.ndarray, np.ndarray]:
    """Per plan row, whether the planner under `p` codes it as a leaf of its superblock's
    plan, and whether the oracle does, both boolean masks over plan rows."""
    t = c.terms
    kids = c.kids if c.kids is not None else children_of(c)
    c.kids = kids
    has_kids = (kids >= 0).any(axis=1)
    flags = t["flags"]
    leaf = leaf_costs(t, p)
    lam = t["lambda"] * p.lambda_scale
    may_leaf = ((flags & MAY_BE_LEAF) > 0) & np.isfinite(leaf)
    can_split = ((flags & CAN_SPLIT) > 0) & has_kids
    forced_leaf = may_leaf & (~can_split | (p.static_leaf & ((flags & STATIC) > 0)))
    cost = np.where(may_leaf, leaf, 0.0)
    is_leaf = forced_leaf.copy()
    log2 = t["log2"].astype(int)
    for level in range(int(log2.min()), c.sb_log2 + 1):
        at = log2 == level
        split = lam * p.split_rate_factor * t["split_bits"] + _sum_children(cost, kids)
        choose_leaf = forced_leaf | (may_leaf & ~((flags & NOISE_SPLIT) > 0)
                                     & (p.bias_scale * t["bias"] * leaf <= PER_MILLE * split))
        choose_leaf |= ~can_split & may_leaf
        is_leaf = np.where(at, choose_leaf, is_leaf)
        cost = np.where(at, np.where(choose_leaf, leaf, split), cost)
    planned = _top_down(is_leaf, kids, log2, c.sb_log2)
    # The oracle: the cheaper of a node's coded leaf and its quadrants' oracle costs (a split
    # abandoned at its bound, or with a quadrant uncosted, keeps the leaf).
    own = c.coded_leaf
    best = np.where(np.isfinite(own), own, np.nan)
    o_leaf = np.isfinite(own) & ~has_kids
    for level in range(int(log2.min()), c.sb_log2 + 1):
        at = log2 == level
        padded = np.append(best, 0.0)
        child = padded[np.where(kids >= 0, kids, best.size)]
        split = np.where(np.isnan(child).any(axis=1), np.inf, child.sum(axis=1))
        take_leaf = np.isfinite(own) & (c.split_lost | ~has_kids | (own <= split))
        o_leaf = np.where(at, take_leaf, o_leaf)
        best = np.where(at, np.where(take_leaf, own, np.where(np.isfinite(split), split, np.nan)),
                        best)
    oracle = _top_down(o_leaf, kids, log2, c.sb_log2)
    return planned, oracle


def evaluate(clips: list[Clip], p: Params) -> dict[str, float]:
    """Summed over `clips`: the coded RD cost of the plan's leaves over the oracle's (%), the
    share of rows where a plan leaf has no coded cost (skipped from both sums), and the plan's
    leaf count and its leaves' coding time (the truth trial's wall clock: noisy) over the
    oracle's. Every tree covers the same area, so the coded samples cannot price a plan."""
    plan_cost = oracle_cost = plan_ns = oracle_ns = 0.0
    plan_leaves_n = oracle_leaves_n = 0
    missing = total = 0
    for c in clips:
        planned, oracle = plan_leaves(c, p)
        have = np.isfinite(c.coded_leaf)
        missing += int((planned & ~have).sum())
        total += int(planned.sum())
        plan_cost += float(np.nansum(c.coded_leaf[planned & have]))
        oracle_cost += float(np.nansum(c.coded_leaf[oracle]))
        plan_ns += float(np.nansum(c.leaf_ns[planned & have]))
        oracle_ns += float(np.nansum(c.leaf_ns[oracle]))
        plan_leaves_n += int(planned.sum())
        oracle_leaves_n += int(oracle.sum())
    return {"rd_over_oracle_pct": 100.0 * (plan_cost / oracle_cost - 1.0) if oracle_cost else
            float("nan"), "uncosted_leaves_pct": 100.0 * missing / max(total, 1),
            "leaves_over_oracle": plan_leaves_n / max(oracle_leaves_n, 1),
            "time_over_oracle": plan_ns / oracle_ns if oracle_ns else float("nan")}


#: The fit's grid, as multiples of the shipped value (static rule on/off).
GRID = {"lambda_scale": (0.5, 0.75, 1.0, 1.5, 2.0), "split_rate_factor": (0.5, 1.0, 2.0),
        "bias_scale": (0.9, 1.0, 1.1), "dc_bits": (0.5, 1.0, 2.0)}


def fit(clips: list[Clip], shipped: Params) -> Params:
    """The grid point with the least RD cost over the oracle on `clips`."""
    best, best_rd = shipped, evaluate(clips, shipped)["rd_over_oracle_pct"]
    names = list(GRID)
    for values in itertools.product(*GRID.values(), (True, False)):
        changes = {n: getattr(shipped, n) * v for n, v in zip(names, values[:-1])}
        p = replace(shipped, **changes, static_leaf=values[-1])
        rd = evaluate(clips, p)["rd_over_oracle_pct"]
        if rd < best_rd:
            best, best_rd = p, rd
    return best


def check_shipped(clips: list[Clip], shipped: Params) -> float:
    """Median relative difference of the recomputed leaf cost from the recorded one."""
    diffs = []
    for c in clips:
        got, want = leaf_costs(c.terms, shipped), c.terms["leaf_cost"]
        m = np.isfinite(want) & (want > 0)
        diffs.append(np.abs(got[m] - want[m]) / want[m])
    return float(np.median(np.concatenate(diffs))) if diffs else float("nan")


def report(clips: list[Clip], seed: str) -> list[str]:
    lines = []
    for (codec, preset) in sorted({(c.codec, c.preset) for c in clips}):
        group = [c for c in clips if (c.codec, c.preset) == (codec, preset)]
        shipped = SHIPPED.get(codec, Params())
        halves = {h: [c for c in group if half_of(c.family, seed) == h] for h in ("FIT", "CHECK")}
        lines.append(f"\n{codec} {preset}: {len(group)} clips ({len(halves['FIT'])} FIT); "
                     f"shipped {shipped}; recomputed leaf cost off the recorded by "
                     f"{100 * check_shipped(group, shipped):.2f} % (median)")
        fitted = fit(halves["FIT"], shipped)
        lines.append(f"  fitted on FIT: {fitted}")
        for name, p in (("shipped", shipped), ("fitted", fitted)):
            for half in ("FIT", "CHECK"):
                m = evaluate(halves[half], p)
                lines.append(f"  {name:<8} {half:<5} RD over oracle {m['rd_over_oracle_pct']:6.2f} %"
                             f"  leaves / oracle {m['leaves_over_oracle']:.3f}  leaf time / "
                             f"oracle {m['time_over_oracle']:.3f}  uncosted plan leaves "
                             f"{m['uncosted_leaves_pct']:.1f} %")
        by_content: dict[str, list[Clip]] = {}
        for c in halves["CHECK"]:
            by_content.setdefault(c.content, []).append(c)
        lines.append("  CHECK by content (RD over oracle %: shipped -> fitted):")
        for content, cs in sorted(by_content.items()):
            a, b = evaluate(cs, shipped), evaluate(cs, fitted)
            lines.append(f"    {content:<12} {a['rd_over_oracle_pct']:6.2f} -> "
                         f"{b['rd_over_oracle_pct']:6.2f}   leaves {a['leaves_over_oracle']:.3f}"
                         f" -> {b['leaves_over_oracle']:.3f}")
    return lines
