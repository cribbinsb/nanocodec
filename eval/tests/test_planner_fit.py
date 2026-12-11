"""The planner recomputed from its terms, and the oracle tree from coded leaf costs."""

import numpy as np

from nceval import planner_fit as pf


def clip(leaf_cost_parent, child_cost):
    # One 32x32 superblock-root with four 16x16 quadrants, one truth frame.
    xs, ys, ls = [0, 0, 16, 0, 16], [0, 0, 0, 16, 16], [5, 4, 4, 4, 4]
    n = 5
    terms = {"frame": np.zeros(n, int), "x": np.array(xs), "y": np.array(ys),
             "log2": np.array(ls), "flags": np.array([7, 3, 3, 3, 3]),
             "area": np.array([1024.0] + [256.0] * 4),
             "search": np.array([[leaf_cost_parent, 0.0]] + [[child_cost, 0.0]] * 4),
             "zero": np.array([[1e9, 0.0]] * n), "lambda": np.ones(n),
             "leaf_bits": np.zeros(n), "split_bits": np.zeros(n),
             "bias": np.full(n, 1000.0), "leaf_cost": np.full(n, np.nan)}
    record = {"clip": "c", "content_class": "static", "family": "f", "codec": "av1",
              "preset": "medium", "node_frame": np.zeros(n, int), "node_x": np.array(xs),
              "node_y": np.array(ys), "node_log2": np.array(ls),
              "node_cost": np.array([[100.0, 80.0]] + [[20.0, np.nan]] * 4),
              "node_ns": np.array([[1024, 1024]] + [[256, 0]] * 4),
              "node_abandoned": np.zeros(n, int)}
    record.update({f"plan_{k}": v for k, v in terms.items()})
    return pf.load(record)


def test_the_plan_follows_its_costs_and_the_oracle_its_coded_costs():
    p = pf.Params(lambda_scale=1.0, distortion_cap=1e9)
    split_wins = clip(1000.0, 10.0)          # planner: four children at 40 < 1000
    planned, oracle = pf.plan_leaves(split_wins, p)
    assert planned.tolist() == [False, True, True, True, True]
    assert oracle.tolist() == [False, True, True, True, True]  # coded 80 < 100
    leaf_wins = clip(10.0, 1000.0)
    planned, _ = pf.plan_leaves(leaf_wins, p)
    assert planned.tolist() == [True, False, False, False, False]
    m = pf.evaluate([leaf_wins], p)
    assert abs(m["rd_over_oracle_pct"] - 25.0) < 1e-9  # 100 coded against the oracle's 80
