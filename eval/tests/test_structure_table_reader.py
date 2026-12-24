"""The trainer's shipped-table judge reads every tree of the exported structure table
(eval/learned/structure_table.py): 120 quality and 120 cost trees per non-F option, as
structure_model.rs sums them (2026-12-11: a regex read one quality tree and counted the other 119
as cost, so the shipped-table figures of de20933e6 and e28412c52 were not that table's)."""

import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "eval" / "learned"))
from structure_table import read_table, sum_trees  # noqa: E402

WEIGHTS = ROOT / "crates/nc-encoder/src/rate_control/default_controller/structure_model_weights.rs"
#: structure_capture_train.TREES (importing the trainer needs xgboost).
TREES = 120
OPTIONS = 6


def test_the_shipped_table_reads_every_quality_and_cost_tree():
    options = read_table(WEIGHTS)[:OPTIONS]
    assert len(options) == OPTIONS
    assert [(len(q), len(c)) for q, c in options[1:]] == [(TREES, TREES)] * (OPTIONS - 1)


def test_quality_and_cost_trees_stay_apart():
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
    import numpy as np

    (option,) = read_table(table)
    assert (len(option[0]), len(option[1])) == (2, 1)
    x = np.array([[0.0], [np.nan], [1.0]], np.float32)
    assert sum_trees(option[0], x).tolist() == [3.0, 3.0, 5.0]  # NaN takes the default (yes) way
    assert sum_trees(option[1], x).tolist() == [10.0] * 3


def test_scores_match_the_encoders_binary32_bits():
    # The same inputs and bits as structure_model.rs
    # `scores_match_the_trainers_binary32_judge`: a threshold equality (input 22 = -3.834, the first
    # Fd2 quality tree's split, where float64 thresholds took the other branch: Astra review
    # 2026-12-11, finding 3) and the input missing (NaN's default way). A re-exported table changes
    # both pins together.
    import numpy as np
    from structure_table import read_policy

    policy = read_policy(WEIGHTS, "shipped")
    x = np.full((2, 43), np.nan, np.float32)
    x[:, 22] = [np.float32(-3.834), np.nan]
    x[:, 37:] = 0.0
    x[:, 37] = 1.0  # sf_codec_h264
    bits = policy.scores(x, np.full(2, 0.257, np.float32)).view(np.uint32).tolist()
    assert bits == [[0x0, 0xbf194bd6, 0x414c19a2, 0x41081e81, 0x411016ca, 0x40a38a82],
                    [0x0, 0xc021b507, 0x414a94f8, 0x410a83ef, 0x410ff016, 0x40ac3c8e]]


def test_a_threshold_equality_takes_the_no_branch_in_binary32():
    import numpy as np
    from structure_table import Tree

    tree = Tree.from_line("&[Node(0, -3.834e+00, 1, 2, true, 0.0e+00), "
                          "Node(255, 0.0e+00, 0, 0, false, 1.0e+00), Node(255, 0.0e+00, 0, 0, false, 2.0e+00)],")
    x = np.array([[np.float32(-3.834)], [np.float32(-3.835)], [np.nan]], np.float32)
    assert tree.values(x).tolist() == [2.0, 1.0, 1.0]


def test_an_explicit_option_mask_replaces_the_flat_only_list_and_none_admitted_is_no_choice():
    import numpy as np
    from structure_table import read_policy

    policy = read_policy(WEIGHTS, "shipped")
    policy.flat_only = {(0, 0)}  # H.264 veryfast flat only, as e28412c52's default admission
    x = np.full((3, 43), np.nan, np.float32)
    x[:, 37:] = 0.0
    x[:, 37] = 1.0
    k = np.full(3, 0.257, np.float32)
    menu = np.array([[True] * 6, [True] * 6, [False] * 6])
    rung = np.zeros(3, int)
    assert policy.choose(x[:1], k[:1], menu[:1], rung[:1]).tolist() == [0]
    free = policy.choose(x[1:2], k[1:2], menu[1:2], rung[1:2], allowed=0b111110)
    assert free.tolist() == [int(np.argmin(np.where(np.arange(6) > 0, policy.scores(x[1:2], k[1:2])[0], np.inf)))]
    assert policy.choose(x[2:], k[2:], menu[2:], rung[2:]).tolist() == [-1]


def test_a_table_without_a_time_factor_is_scored_without_one():
    # before de20933e6 the binary scored quality + k x cost; a factor of exactly 1 is the same
    import numpy as np
    from structure_table import read_policy

    text = WEIGHTS.read_text()
    start = text.index("pub(super) const TIME_PER_INSTRUCTION:")
    old_form = text[:start]
    policy = read_policy(old_form, "no factor")
    assert policy.time_per_instruction.tolist() == [1.0] * 6 and policy.time_any_codec == 1.0


def test_the_joint_table_has_every_options_trees():
    # its scores: structure_joint.py `rust_check` writes this reader's beside the table, and
    # structure_model.rs `the_joint_table_scores_as_the_trainers_reader` compares the encoder's
    options = read_table(WEIGHTS.with_name("structure_model_delay_weights.rs"))
    assert [len(q) for q, _ in options] == [150] * 6 + [0, 150]
