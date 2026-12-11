"""The structure trainer's option specs export what each option was labelled at
(eval/learned/structure_train.py OPTION_SPECS; review of stack v3, finding 4)."""

import ast
from pathlib import Path

TRAINER = Path(__file__).resolve().parents[1] / "learned" / "structure_train.py"


def option_specs() -> dict:
    """OPTION_SPECS read from the trainer's source (importing it needs xgboost)."""
    for node in ast.parse(TRAINER.read_text()).body:
        if isinstance(node, ast.Assign) and any(
                isinstance(t, ast.Name) and t.id == "OPTION_SPECS" for t in node.targets):
            return ast.literal_eval(node.value)
    raise AssertionError("no OPTION_SPECS in structure_train.py")


def test_options_labelled_at_depth_1_and_leaf_2_export_those_values():
    # Labelled 2026-12-09 at depth 1.0 and leaf 2.0. Exported as -1 ("the configured ones")
    # they would name another action: the default leaf is now 2.8, and the inherited depth
    # can exceed 1.
    specs = option_specs()
    for name in ("F10l20", "T2s1", "L3s1"):
        assert (specs[name]["depth"], specs[name]["leaf"]) == (1.0, 2.0), name
