"""Label quality between two codings of the same job: determinism and timing noise.

- `determinism`: every column except the wall times must be identical (bit for bit,
  NaN in the same places) between two runs of one job; labels that move between
  identical runs cannot be learned.
- `timing_noise`: the spread of wall times between the runs, per coded candidate and
  per superblock: the median and 90th percentile of |log2(ns_a / ns_b)|.
- `label_shift`: for a job run on two builds (one lever toggled), how far the labels move:
  the share of nodes whose chosen slot changes, and the median relative change of the
  costs both builds coded (the label-stability set).
"""

from __future__ import annotations

import numpy as np

from .shard import Shard

TIME_COLUMNS = {("sb", "ns"), ("node", "ns")}
#: Quantiles reported for timing noise.
QUANTILES = (0.5, 0.9)


def determinism(a: Shard, b: Shard) -> list[str]:
    problems = []
    for table, columns in a.tables.items():
        for name, array in columns.items():
            if (table, name) in TIME_COLUMNS:
                continue
            other = b[table][name]
            if array.shape != other.shape or \
                    not np.array_equal(array, other, equal_nan=array.dtype.kind == "f"):
                problems.append(f"{table}.{name} differs between runs")
    return problems


def _log_ratio(x: np.ndarray, y: np.ndarray) -> np.ndarray:
    both = (x > 0) & (y > 0)
    return np.abs(np.log2(x[both].astype(float) / y[both].astype(float)))


def timing_noise(a: Shard, b: Shard) -> dict:
    """|log2| time ratios between the runs at QUANTILES, per candidate and superblock."""
    out = {}
    for table in ("node", "sb"):
        ratios = _log_ratio(a[table]["ns"].ravel(), b[table]["ns"].ravel())
        out[table] = {f"q{int(q * 100)}": float(np.quantile(ratios, q)) if ratios.size else None
                      for q in QUANTILES}
    return out


def label_shift(a: Shard, b: Shard) -> dict:
    """Nodes matched by (frame, x, y, log2, parent position): chosen-slot changes and
    relative cost changes of candidates both coded."""
    def keyed(shard: Shard) -> dict:
        node = shard["node"]
        keys = zip(node["frame"].tolist(), node["x"].tolist(), node["y"].tolist(),
                   node["log2"].tolist())
        return {k: i for i, k in enumerate(keys)}
    ka, kb = keyed(a), keyed(b)
    common = sorted(set(ka) & set(kb))
    ia = np.array([ka[k] for k in common], int)
    ib = np.array([kb[k] for k in common], int)
    if not common:
        return {"common_nodes": 0}
    ca, cb = a["node"]["cost"][ia], b["node"]["cost"][ib]
    both = np.isfinite(ca) & np.isfinite(cb)
    relative = np.abs(ca[both] - cb[both]) / np.maximum(np.abs(ca[both]), 1e-9)
    return {"common_nodes": len(common), "nodes_a": len(ka), "nodes_b": len(kb),
            "chosen_changed": float((a["node"]["chosen"][ia] != b["node"]["chosen"][ib]).mean()),
            "cost_rel_change_median": float(np.median(relative)) if relative.size else None,
            "cost_rel_change_q90": float(np.quantile(relative, 0.9)) if relative.size else None}
