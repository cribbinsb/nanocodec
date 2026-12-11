"""The learned structure choice's tree export (eval/learned/tree_export.py): the Rust rows,
read as `structure_model.rs` reads them, route every input as XGBoost does, at a split's
own float32 value and at NaN."""
import re
import sys
from pathlib import Path

import numpy as np
import pytest

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "learned"))
from tree_export import LEAF, rust_nodes

#: A float32 a six-digit export rounds onto the next float32 (the review's case).
SPLIT = np.float32(1.23456776)


def rust_value(rows: str, x: float) -> np.float32:
    """The leaf `structure_model::leaf_value` reaches for input 0 at `x` (f32 parsing,
    strict less-than, NaN the missing direction)."""
    nodes = [(int(f), np.float32(t), int(y), int(n), m == "true", np.float32(v))
             for f, t, y, n, m, v in re.findall(
                 r"Node\((\d+), ([^,]+), (\d+), (\d+), (true|false), ([^)]+)\)", rows)]
    node = nodes[0]
    while node[0] != LEAF:
        value = np.float32(x)
        yes = node[4] if np.isnan(value) else value < node[1]
        node = nodes[node[2] if yes else node[3]]
    return node[5]


def split_tree(missing_yes: bool) -> dict:
    return {"nodeid": 0, "split": "f0", "split_condition": float(SPLIT), "yes": 1, "no": 2,
            "missing": 1 if missing_yes else 2,
            "children": [{"nodeid": 1, "leaf": -0.25}, {"nodeid": 2, "leaf": 0.123456789}]}


@pytest.mark.parametrize("missing_yes", [True, False])
def test_a_split_sends_its_own_value_and_nan_as_xgboost_does(missing_yes):
    rows = rust_nodes(split_tree(missing_yes))
    assert rust_value(rows, SPLIT) == np.float32(0.123456789)
    assert rust_value(rows, np.nextafter(SPLIT, np.float32(0))) == np.float32(-0.25)
    expected = -0.25 if missing_yes else 0.123456789
    assert rust_value(rows, float("nan")) == np.float32(expected)


def test_the_export_matches_a_fitted_booster_at_its_split_and_at_nan():
    xgb = pytest.importorskip("xgboost")
    x = np.array([[np.nextafter(SPLIT, np.float32(0))], [SPLIT], [np.float32(2.)]],
                 dtype=np.float32)
    booster = xgb.train({"max_depth": 1, "eta": 1, "min_child_weight": 0, "lambda": 0,
                         "base_score": 0.}, xgb.DMatrix(x, label=[0., 1., 1.]), 1)
    import json
    rows = rust_nodes(json.loads(booster.get_dump(dump_format="json")[0]))
    probe = np.array([[SPLIT], [x[0, 0]], [np.nan]], dtype=np.float32)
    expected = booster.predict(xgb.DMatrix(probe, missing=np.nan), output_margin=True)
    assert [rust_value(rows, v) for v in probe[:, 0]] == list(expected.astype(np.float32))
