"""Exports an XGBoost tree, as its JSON dump, to the Rust node rows the learned structure
choice reads (`crates/nc-encoder/src/rate_control/default_controller/structure_model.rs`).

Kept apart from the trainer so the export can be checked without XGBoost. A row is
`Node(feature, threshold, yes, no, missing_yes, value)` in breadth-first order, node 0 the
root; the Rust traversal takes `yes` where the input is below the threshold, and NaN the
missing direction, as XGBoost does in float32. Thresholds and leaves are written at float32
round-trip precision: a shorter decimal can land on the next float32 and send the split's
own value the other way.
"""

from __future__ import annotations

import numpy as np

#: The row's feature for a leaf (`structure_model::LEAF`).
LEAF = 255


def rust_f32(value: float) -> str:
    """`value` as the shortest Rust literal that parses to its float32."""
    return np.format_float_scientific(np.float32(value), unique=True, trim="0")


def tree_nodes(tree: dict) -> list[tuple]:
    """One XGBoost JSON tree as (feature, threshold, yes, no, missing_yes, value) rows in
    breadth-first order, node 0 the root, children by their row index."""
    order, i = [tree], 0
    while i < len(order):
        node, i = order[i], i + 1
        if "leaf" not in node:
            children = {child["nodeid"]: child for child in node["children"]}
            order += [children[node["yes"]], children[node["no"]]]
    row = {id(node): k for k, node in enumerate(order)}
    rows = []
    for node in order:
        if "leaf" in node:
            rows.append((LEAF, 0.0, 0, 0, False, float(node["leaf"])))
            continue
        children = {child["nodeid"]: child for child in node["children"]}
        rows.append((int(node["split"].removeprefix("f")), float(node["split_condition"]),
                     row[id(children[node["yes"]])], row[id(children[node["no"]])],
                     node["missing"] == node["yes"], 0.0))
    return rows


def rust_nodes(tree: dict) -> str:
    """The Rust rows of one XGBoost JSON tree."""
    return ", ".join(f"Node({f}, {rust_f32(t)}, {y}, {n}, {str(m).lower()}, {rust_f32(v)})"
                     for f, t, y, n, m, v in tree_nodes(tree))
