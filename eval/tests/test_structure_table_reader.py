"""The trainer's shipped-table judge reads every tree of the exported structure table
(eval/learned/structure_table.py): 120 quality and 120 cost trees per non-F option, as
structure_model.rs sums them (2026-12-11: a regex read one quality tree and counted the other 119
as cost, so the shipped-table figures of de20933e6 and e28412c52 were not that table's)."""

import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "eval" / "learned"))
from structure_table import option_score, read_table  # noqa: E402

WEIGHTS = ROOT / "crates/nc-encoder/src/rate_control/default_controller/structure_model_weights.rs"
#: structure_capture_train.TREES (importing the trainer needs xgboost).
TREES = 120
OPTIONS = 6


def test_the_shipped_table_reads_every_quality_and_cost_tree():
    options = read_table(WEIGHTS)[:OPTIONS]
    assert len(options) == OPTIONS
    assert [(len(q), len(c)) for q, c in options[1:]] == [(TREES, TREES)] * (OPTIONS - 1)


def test_quality_and_cost_trees_stay_apart_and_cost_is_weighted():
    table = """pub(super) const SETS: [[OptionTrees; 1]; 1] = [
    [
        OptionTrees(
            &[
                &[Node(255, 0.0e+00, 0, 0, false, 1.0e+00)],
                &[Node(0, 5.0e-01, 1, 2, true, 0.0e+00), Node(255, 0.0e+00, 0, 0, false, 2.0e+00), Node(255, 0.0e+00, 0, 0, false, 4.0e+00)],
            ],
            &[
                &[Node(255, 0.0e+00, 0, 0, false, 1.0e+01)],
            ],
        ),
    ],
];
"""
    (option,) = read_table(table)
    assert (len(option[0]), len(option[1])) == (2, 1)
    assert option_score(option, [0.0], 0.5) == 1.0 + 2.0 + 0.5 * 10.0
    assert option_score(option, [float("nan")], 0.0) == 3.0  # NaN takes the default (yes) way
    assert option_score(option, [1.0], 0.0) == 5.0
