"""Read an exported structure table (structure_model_weights.rs) back into its trees, so the trainer
can judge a shipped table on the labels exactly as structure_model.rs scores it.

The table writes each option as `OptionTrees(&[quality trees], &[cost trees])`, one tree per line
(`&[Node(...), ...],`). It is parsed line by line: a regex over the whole block stopped at the
first tree's end and read one quality tree, with the other quality trees counted as cost (found
2026-12-11: the shipped-table figures of de20933e6 and e28412c52 came from that misreading).
No xgboost or numpy import, so tests can use it.
"""

from __future__ import annotations

import math
import re
from pathlib import Path

#: structure_model.rs LEAF: the input index a leaf carries.
LEAF = 255
NODE = re.compile(r"Node\((\d+), ([-0-9.e+]+), (\d+), (\d+), (true|false), ([-0-9.e+]+)\)")

Node = tuple[int, float, int, int, bool, float]
Tree = list[Node]


def read_table(source: str | Path) -> list[tuple[list[Tree], list[Tree]]]:
    """Every option of every tree set, in table order (set 0's first): its quality and cost trees."""
    text = Path(source).read_text() if isinstance(source, Path) else source
    body = text[text.index("pub(super) const SETS"):].split("\n];\n")[0]
    options, lists, current = [], [], None
    for line in body.splitlines():
        token = line.strip()
        if token == "OptionTrees(":
            lists = []
        elif token == "&[":
            current = []
            lists.append(current)
        elif token.startswith("&[Node("):
            current.append([(int(a), float(b), int(c), int(d), e == "true", float(f))
                            for a, b, c, d, e, f in NODE.findall(token)])
        elif token == "),":
            if len(lists) != 2:
                raise ValueError(f"an OptionTrees with {len(lists)} tree lists, not 2")
            options.append((lists[0], lists[1]))
    return options


def leaf_value(tree: Tree, x) -> float:
    """structure_model.rs leaf_value: NaN goes the node's default way."""
    node = tree[0]
    while node[0] != LEAF:
        v = x[node[0]]
        yes = node[4] if math.isnan(v) else v < node[1]
        node = tree[node[2] if yes else node[3]]
    return node[5]


def option_score(trees: tuple[list[Tree], list[Tree]], x, cost_weight: float) -> float:
    """An option's score as structure_model.rs computes it: quality + cost_weight x cost, where
    cost_weight is the rung's k times the codec's time per instruction."""
    quality, cost = trees
    return sum(leaf_value(t, x) for t in quality) + cost_weight * sum(leaf_value(t, x) for t in cost)
